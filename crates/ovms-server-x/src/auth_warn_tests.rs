// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §13: every HTTP v1, HTTP v2, and `/api/v2/ws` authentication failure
//! answers exactly one WARN line that carries the peer, and a request with
//! no credential at all stays quiet. The line shape is strict, so fail2ban
//! can match it: `<ts> WARN http #<id>@<peer>/http <subject> authentication failed`.

use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  };
use std::time::Duration;

use futures_util::
  {
  SinkExt,
  StreamExt,
  };
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::
  {
  connect_async,
  WebSocketStream,
  };

use ovms_store::
  {
  unix_ms,
  NewUser,
  };

use crate::
  {
  test_start,
  Config,
  Running,
  };

const PASS: &str = "correct-horse";
const WRONG: &str = "wrong-horse-9";
const BAD_TOKEN: &str = "this-is-not-a-jwt";

struct Lab
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  }

/// A fresh per-test data directory, unique per call within one test run.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-auth-warn-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A config with only the plain HTTP listener open and every limit raised
/// high enough that only the behaviour under test binds.
fn base(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen.clear();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.totp_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// Start a server (with the caller's config tweaks) and create the account
/// `alice` with password `PASS`.
async fn boot(label: &str, tune: impl FnOnce(&mut Config)) -> Lab
  {
  let dir = scratch(label);
  let mut config = base(&dir);
  tune(&mut config);
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let alice = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "alice".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("alice");
  server.handle.auth().set_password(&alice, PASS, None, 0).await.expect("alice password");
  Lab
    {
    server,
    dir,
    http,
    }
  }

/// Stop the server cleanly and remove the scratch directory.
async fn finish(lab: Lab)
  {
  assert_eq!(lab.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(lab.dir);
  }

/// A snapshot of the captured log lines.
fn lines(lab: &Lab) -> Vec<String>
  {
  lab.server.lines.lock().expect("lines").clone()
  }

/// The WARN lines for one interface (`http`, `ws`, or `mqtt`), which is the
/// fail2ban-matchable shape and nothing else.
fn failed_lines(lab: &Lab, target: &str) -> Vec<String>
  {
  let marker = format!(" WARN {target} ");
  lines(lab).into_iter().filter(|line| line.contains(&marker) && line.ends_with(" authentication failed")).collect()
  }

/// The strict SPEC §13 line shape for HTTP v1/v2: interface id, peer, and
/// the fixed tail, so fail2ban can match it.
fn assert_http_shape(line: &str)
  {
  assert!(line.contains(" WARN http #"), "{line}");
  assert!(line.contains("@127.0.0.1:"), "{line}");
  assert!(line.contains("/http "), "{line}");
  assert!(line.ends_with(" authentication failed"), "{line}");
  }

/// The same line shape as `assert_http_shape`, with `ws` as the interface.
fn assert_ws_shape(line: &str)
  {
  assert!(line.contains(" WARN ws #"), "{line}");
  assert!(line.contains("@127.0.0.1:"), "{line}");
  assert!(line.contains("/http "), "{line}");
  assert!(line.ends_with(" authentication failed"), "{line}");
  }

/// The WARN is written before the answer goes out, but poll anyway so the
/// assertion never races the log drain.
async fn wait_failed(lab: &Lab, target: &str, count: usize)
  {
  let deadline = Instant::now() + Duration::from_secs(4);
  loop
    {
    if failed_lines(lab, target).len() >= count
      {
      return;
      }
    assert!(Instant::now() < deadline, "only {} {} lines: {:?}", failed_lines(lab, target).len(), target, failed_lines(lab, target));
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// No credential material (password, token, cookie value) ever appears in
/// the captured log.
fn assert_no_secrets(lab: &Lab, secrets: &[&str])
  {
  let text = lines(lab).join("\n");
  for secret in secrets
    {
    assert!(!text.contains(secret), "the log carries {secret}");
    }
  }

/// One raw HTTP/1.1 request over the plain listener; the server closes.
async fn http_call(addr: SocketAddr, request: &str) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(4);
  loop
    {
    let mut byte = [0u8; 1];
    let got = tokio::time::timeout_at(deadline, stream.read(&mut byte)).await.expect("read").expect("io");
    assert!(got > 0, "connection closed before an answer");
    buf.extend_from_slice(&byte);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      let head = String::from_utf8_lossy(&buf).into_owned();
      let length = head.lines().find_map(|line|
        {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length")
          {
          value.trim().parse::<usize>().ok()
          }
        else
          {
          None
          }
        }).unwrap_or(0);
      let head_len = buf.windows(4).position(|window| window == b"\r\n\r\n").expect("head") + 4;
      if buf.len() >= head_len + length
        {
        break;
        }
      }
    }
  let text = String::from_utf8_lossy(&buf).into_owned();
  let status = text.split_whitespace().nth(1).unwrap_or("0").parse::<u16>().unwrap_or(0);
  let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
  (status, body)
  }

/// A v2 password login for `alice`; returns (status, body text).
async fn v2_login(lab: &Lab, password: &str) -> (u16, String)
  {
  let body = format!(r#"{{"username":"alice","password":"{password}"}}"#);
  let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", lab.http, body.len());
  http_call(lab.http, &request).await
  }

/// `GET /api/v2/me` with an optional `Authorization` header.
async fn v2_get_me(lab: &Lab, authorization: Option<&str>) -> (u16, String)
  {
  let header = authorization.map(|value| format!("Authorization: {value}\r\n")).unwrap_or_default();
  let request = format!("GET /api/v2/me HTTP/1.1\r\nHost: {}\r\n{header}Connection: close\r\n\r\n", lab.http);
  http_call(lab.http, &request).await
  }

/// `GET /api/vehicles` with the v1 query pair and optional session cookie.
async fn v1_vehicles(lab: &Lab, query: &str, cookie: Option<&str>) -> (u16, String)
  {
  let cookie_header = cookie.map(|value| format!("Cookie: ovmsapisession={value}\r\n")).unwrap_or_default();
  let request = format!("GET /api/vehicles{query} HTTP/1.1\r\nHost: {}\r\n{cookie_header}Connection: close\r\n\r\n", lab.http);
  http_call(lab.http, &request).await
  }

/// A WebSocket on `/api/v2/ws` with the JSON-RPC subprotocol, not yet greeted.
async fn open_api_ws(addr: SocketAddr) -> WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>
  {
  let mut request = format!("ws://{addr}/api/v2/ws").into_client_request().expect("request");
  request.headers_mut().insert("sec-websocket-protocol", HeaderValue::from_static("ovms.jsonrpc.v1"));
  connect_async(request).await.expect("upgrade").0
  }

/// Send `session.hello` and return the first text frame the server answers.
async fn ws_hello(ws: &mut WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>, token: Option<&str>) -> String
  {
  let params = match token
    {
    Some(token) => format!(r#""api_version":1,"token":"{token}""#),
    None => "\"api_version\":1".to_string(),
    };
  let frame = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"session.hello","params":{{{params}}}}}"#);
  ws.send(Message::text(frame)).await.expect("hello");
  match tokio::time::timeout(Duration::from_secs(4), ws.next()).await
    {
    Ok(Some(Ok(Message::Text(text)))) => text.to_string(),
    other => panic!("expected the hello answer, got {other:?}"),
    }
  }

/// Read on until the server closes, and give back the close code (`0` when
/// the server stays open or drops without one).
async fn ws_close_code(ws: &mut WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>) -> u16
  {
  loop
    {
    match tokio::time::timeout(Duration::from_secs(4), ws.next()).await
      {
      Ok(Some(Ok(Message::Close(frame)))) => return frame.map(|frame| u16::from(frame.code)).unwrap_or(0),
      Ok(Some(Ok(_))) => {}
      Ok(Some(Err(_))) | Ok(None) | Err(_) => return 0,
      }
    }
  }

#[tokio::test]
async fn auth_warn_v1_stale_cookie_with_good_pair_quiet()
  {
  let lab = boot("v1-cookie-pair", |_| {}).await;
  // The pair decides: the made-up cookie is refused, but the good pair lets
  // the request in and nothing is logged against the user.
  let query = format!("?username=alice&password={PASS}");
  let (status, body) = v1_vehicles(&lab, &query, Some("made-up-cookie")).await;
  assert_eq!(status, 200, "{body}");
  assert!(failed_lines(&lab, "http").is_empty(), "a good pair must not warn: {:?}", failed_lines(&lab, "http"));
  // The same made-up cookie with no pair to fall back on is a refused
  // credential: exactly one WARN.
  let (status, body) = v1_vehicles(&lab, "", Some("made-up-cookie")).await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body, "Authentication failed\n", "{body}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert_http_shape(&failed[0]);
  assert_no_secrets(&lab, &["made-up-cookie"]);
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_v2_login_wrong_password()
  {
  let lab = boot("v2-login", |_| {}).await;
  let (status, _) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "the normal path ran");
  assert!(failed_lines(&lab, "http").is_empty(), "a good login must not warn: {:?}", failed_lines(&lab, "http"));
  let (status, body) = v2_login(&lab, WRONG).await;
  assert_eq!(status, 401, "{body}");
  assert!(body.contains("invalid_credentials"), "{body}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert_http_shape(&failed[0]);
  assert_no_secrets(&lab, &[PASS, WRONG]);
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_v2_bad_bearer()
  {
  let lab = boot("v2-bearer", |_| {}).await;
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let token = serde_json::from_str::<serde_json::Value>(&body).expect("body").get("access_token").and_then(serde_json::Value::as_str).expect("token").to_string();
  let (status, body) = v2_get_me(&lab, Some(&format!("Bearer {token}"))).await;
  assert_eq!(status, 200, "{body}");
  assert!(failed_lines(&lab, "http").is_empty(), "a good bearer must not warn");
  let (status, body) = v2_get_me(&lab, Some(&format!("Bearer {BAD_TOKEN}"))).await;
  assert_eq!(status, 401, "{body}");
  assert!(body.contains("invalid_token"), "{body}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert_http_shape(&failed[0]);
  assert_no_secrets(&lab, &[BAD_TOKEN]);
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_v1_wrong_password()
  {
  let lab = boot("v1-password", |_| {}).await;
  let query = format!("?username=alice&password={PASS}");
  let (status, body) = v1_vehicles(&lab, &query, None).await;
  assert_eq!(status, 200, "{body}");
  assert!(failed_lines(&lab, "http").is_empty(), "a good v1 pair must not warn");
  let wrong = format!("?username=alice&password={WRONG}");
  let (status, body) = v1_vehicles(&lab, &wrong, None).await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body, "Authentication failed\n", "{body}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert_http_shape(&failed[0]);
  assert_no_secrets(&lab, &[WRONG]);
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_ws_hello_bad_token()
  {
  let lab = boot("ws-hello", |_| {}).await;
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let token = serde_json::from_str::<serde_json::Value>(&body).expect("body").get("access_token").and_then(serde_json::Value::as_str).expect("token").to_string();
  let mut ws = open_api_ws(lab.http).await;
  let answer = ws_hello(&mut ws, Some(&token)).await;
  assert!(answer.contains("\"result\""), "{answer}");
  assert!(failed_lines(&lab, "ws").is_empty(), "a good hello must not warn");
  ws.close(None).await.expect("close");
  let mut ws = open_api_ws(lab.http).await;
  let answer = ws_hello(&mut ws, Some(BAD_TOKEN)).await;
  assert!(answer.contains("invalid_token"), "{answer}");
  let close = ws_close_code(&mut ws).await;
  assert_eq!(close, 4401, "a bad hello token must close 4401");
  wait_failed(&lab, "ws", 1).await;
  let failed = failed_lines(&lab, "ws");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert_ws_shape(&failed[0]);
  assert_no_secrets(&lab, &[BAD_TOKEN]);
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_none_without_credentials()
  {
  let lab = boot("none", |_| {}).await;
  // The normal path first: the server is up and a good login logs nothing.
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  assert!(failed_lines(&lab, "http").is_empty() && failed_lines(&lab, "ws").is_empty());
  let (status, body) = v2_get_me(&lab, None).await;
  assert_eq!(status, 401, "{body}");
  assert!(body.contains("unauthenticated"), "{body}");
  let (status, body) = v1_vehicles(&lab, "", None).await;
  assert_eq!(status, 401, "{body}");
  let mut ws = open_api_ws(lab.http).await;
  let answer = ws_hello(&mut ws, None).await;
  assert!(answer.contains("unauthenticated"), "{answer}");
  let close = ws_close_code(&mut ws).await;
  assert_eq!(close, 4401, "a credential-less hello must close 4401");
  assert!(failed_lines(&lab, "http").is_empty(), "no credential, no WARN: {:?}", failed_lines(&lab, "http"));
  assert!(failed_lines(&lab, "ws").is_empty(), "no credential, no WARN: {:?}", failed_lines(&lab, "ws"));
  finish(lab).await;
  }

#[tokio::test]
async fn auth_warn_peer_is_forwarded_client()
  {
  let lab = boot("forwarded", |config|
    {
    config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
    }).await;
  let body = format!(r#"{{"username":"alice","password":"{WRONG}"}}"#);
  let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: {}\r\nX-Forwarded-For: 203.0.113.9\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", lab.http, body.len());
  let (status, answer) = http_call(lab.http, &request).await;
  assert_eq!(status, 401, "{answer}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert!(failed[0].contains("@203.0.113.9:"), "{}", failed[0]);
  assert!(!failed[0].contains("@127.0.0.1:"), "{}", failed[0]);
  finish(lab).await;

  // Without a trusted proxy the header is ignored, and the peer stays local.
  let lab = boot("unforwarded", |_| {}).await;
  let (status, answer) = http_call(lab.http, &request).await;
  assert_eq!(status, 401, "{answer}");
  wait_failed(&lab, "http", 1).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 1, "{failed:?}");
  assert!(failed[0].contains("@127.0.0.1:"), "{}", failed[0]);
  assert!(!failed[0].contains("203.0.113.9"), "{}", failed[0]);
  let text = lines(&lab).join("\n");
  assert!(!text.contains("203.0.113.9"), "the untrusted header leaked into the log");
  finish(lab).await;
  }

// --- MQTT (round A4-2) ---

/// The bytes of an MQTT 3.1.1 CONNECT with username and password.
fn connect_packet(username: &str, password: &str) -> Vec<u8>
  {
  let client_id = "loadgen-warn-1";
  let mut payload = Vec::new();
  payload.extend_from_slice(&(client_id.len() as u16).to_be_bytes());
  payload.extend_from_slice(client_id.as_bytes());
  payload.extend_from_slice(&(username.len() as u16).to_be_bytes());
  payload.extend_from_slice(username.as_bytes());
  payload.extend_from_slice(&(password.len() as u16).to_be_bytes());
  payload.extend_from_slice(password.as_bytes());
  let mut body = Vec::new();
  body.extend_from_slice(&4u16.to_be_bytes());
  body.extend_from_slice(b"MQTT");
  body.push(4); // protocol level 4 = MQTT 3.1.1
  body.push(0xC2); // clean session, username and password present
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend_from_slice(&payload);
  let mut packet = vec![0x10, body.len() as u8];
  packet.extend_from_slice(&body);
  packet
  }

/// One MQTT 3.1.1 CONNECT; returns the CONNACK return code.
async fn mqtt_connack(addr: SocketAddr, username: &str, password: &str) -> u8
  {
  let mut stream = TcpStream::connect(addr).await.expect("mqtt connect");
  stream.write_all(&connect_packet(username, password)).await.expect("mqtt write");
  let mut ack = [0u8; 4];
  tokio::time::timeout(Duration::from_secs(4), stream.read_exact(&mut ack)).await.expect("connack timeout").expect("connack io");
  assert_eq!(ack[0], 0x20, "expected a CONNACK");
  ack[3]
  }

/// The MQTT answer, so a bad password is a CONNACK 4 and the right one is
/// CONNACK 0 with no authentication-failure line. The capture cannot see
/// the broker's WARN today (see the ignored test below).
#[tokio::test]
async fn mqtt_auth_failure_answers_4_not_0()
  {
  let lab = boot("mqtt-warn", |config|
    {
    config.mqtt.listen = "127.0.0.1:0".to_string();
    }).await;
  let mqtt = lab.server.bound.mqtt.expect("mqtt");
  assert_eq!(mqtt_connack(mqtt, "alice", PASS).await, 0, "the right password is CONNACK 0");
  assert!(failed_lines(&lab, "mqtt").is_empty(), "a good login stays quiet");
  assert_eq!(mqtt_connack(mqtt, "alice", WRONG).await, 4, "a wrong password is CONNACK 4 (BadUserNamePassword)");
  finish(lab).await;
  }

/// The SPEC §13 line for MQTT: exactly one
/// `WARN mqtt #<id>@<peer>/mqtt authentication failed`.
///
/// The MQTT auth handshake runs on rmqtt's own executor
/// (`third_party/rmqtt/src/v3.rs:174`, `_handshake(...).spawn(&exec)`),
/// outside the server's `log::scope` task-local
/// (`crates/ovms-server-x/src/log.rs:163`). The authenticate hook therefore
/// runs inside the connection span stored by `Inner::spans`
/// (`broker.rs:731`), the way the `connected` line already does
/// (`hooks.rs:333`), so the WARN carries the peer (SPEC §13).
#[tokio::test]
async fn mqtt_auth_failure_warns_once_with_peer()
  {
  let lab = boot("mqtt-warn-line", |config|
    {
    config.mqtt.listen = "127.0.0.1:0".to_string();
    }).await;
  let mqtt = lab.server.bound.mqtt.expect("mqtt");
  assert_eq!(mqtt_connack(mqtt, "alice", PASS).await, 0);
  assert!(failed_lines(&lab, "mqtt").is_empty());
  assert_eq!(mqtt_connack(mqtt, "alice", WRONG).await, 4);
  wait_failed(&lab, "mqtt", 1).await;
  assert_eq!(failed_lines(&lab, "mqtt").len(), 1, "exactly one WARN for the one failure");
  let line = &failed_lines(&lab, "mqtt")[0];
  assert!(line.contains(" WARN mqtt #"), "{line}");
  assert!(line.contains("@127.0.0.1:"), "{line}");
  assert!(line.contains("/mqtt "), "{line}");
  assert!(line.ends_with(" authentication failed"), "{line}");
  finish(lab).await;
  }

// --- Recent re-authentication (round A5-1, SPEC §9.2) ---

/// One authenticated POST against the v2 API; returns (status, body text).
async fn v2_post(lab: &Lab, path: &str, body: &str, authorization: Option<&str>) -> (u16, String)
  {
  let header = authorization.map(|value| format!("Authorization: {value}\r\n")).unwrap_or_default();
  let request = format!("POST {path} HTTP/1.1\r\nHost: {}\r\n{header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", lab.http, body.len());
  http_call(lab.http, &request).await
  }

/// Sends one JSON-RPC call and returns the answer frame with that id.
async fn ws_call(ws: &mut WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>, id: u64, method: &str, params: &str) -> String
  {
  let frame = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
  ws.send(Message::text(frame)).await.expect("send");
  let wanted = format!(r#""id":{id}"#);
  loop
    {
    match tokio::time::timeout(Duration::from_secs(4), ws.next()).await
      {
      Ok(Some(Ok(Message::Text(text)))) if text.contains(&wanted) => return text.to_string(),
      Ok(Some(Ok(_))) =>
        {}
      other => panic!("expected the answer to {method}, got {other:?}"),
      }
    }
  }

/// A wrong `auth.reauth` credential is an authentication failure exactly
/// like a wrong `auth.login`: the same 401 code, exactly one WARN line with
/// the peer per failure, and the fifth wrong try inside the same minute is
/// throttled with 429, which warns nothing.
#[tokio::test]
async fn reauth_wrong_password_warns_and_throttles()
  {
  let lab = boot("reauth-warn", |config|
    {
    // Four failures fill the minute; the fifth wrong try is refused.
    config.limits.login_failures_per_minute = 4;
    }).await;
  // The normal path first: the right password re-authenticates, and no
  // WARN is written.
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let access = serde_json::from_str::<serde_json::Value>(&body).expect("pair")["access_token"].as_str().expect("token").to_string();
  let (status, body) = v2_post(&lab, "/api/v2/auth/reauth", &format!(r#"{{"password":"{PASS}"}}"#), Some(&format!("Bearer {access}"))).await;
  assert_eq!(status, 200, "{body}");
  assert!(failed_lines(&lab, "http").is_empty(), "a good reauth must not warn: {:?}", failed_lines(&lab, "http"));
  // Four wrong tries: 401 invalid_credentials each, one WARN each.
  for index in 0..4
    {
    let wrong = format!("{WRONG}-{index}");
    let (status, body) = v2_post(&lab, "/api/v2/auth/reauth", &format!(r#"{{"password":"{wrong}"}}"#), Some(&format!("Bearer {access}"))).await;
    assert_eq!(status, 401, "{body}");
    assert!(body.contains("invalid_credentials"), "{body}");
    }
  wait_failed(&lab, "http", 4).await;
  let failed = failed_lines(&lab, "http");
  assert_eq!(failed.len(), 4, "{failed:?}");
  for line in &failed
    {
    assert_http_shape(line);
    }
  assert_no_secrets(&lab, &[WRONG]);
  // The fifth wrong try is throttled, like login: 429, and no further WARN.
  let (status, body) = v2_post(&lab, "/api/v2/auth/reauth", &format!(r#"{{"password":"{WRONG}-5"}}"#), Some(&format!("Bearer {access}"))).await;
  assert_eq!(status, 429, "{body}");
  assert!(body.contains("rate_limited"), "{body}");
  assert_eq!(failed_lines(&lab, "http").len(), 4, "the throttled answer warns nothing");
  finish(lab).await;
  }

/// Over WebSocket, an aged token refuses a guarded call with `-32000`,
/// status 403 `reauth_required`. After `session.reauth` with the fresh
/// token `auth.reauth` minted, the same call succeeds.
#[tokio::test]
async fn reauth_ws_session_reauth_carries_auth_time()
  {
  let lab = boot("ws-reauth", |_| {}).await;
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let pair: serde_json::Value = serde_json::from_str(&body).expect("pair");
  let access = pair["access_token"].as_str().expect("token").to_string();
  let refresh = pair["refresh_token"].as_str().expect("refresh").to_string();
  // The normal path first: a fresh token creates a key over WebSocket.
  let mut ws = open_api_ws(lab.http).await;
  let hello = ws_hello(&mut ws, Some(&access)).await;
  assert!(hello.contains("\"result\""), "{hello}");
  let answer = ws_call(&mut ws, 2, "me.keys.create", r#"{"body":{"name":"ws","permissions":["read"]}}"#).await;
  assert!(answer.contains("\"result\""), "{answer}");
  ws.close(None).await.expect("close");
  // Age the family's `auth_time` by 601 s, through the store row, and
  // refresh: the new access token carries the old `auth_time`.
  let core = lab.server.handle.core();
  let family = core.refresh_family(&ovms_auth::sha256(refresh.as_bytes())).await.expect("family");
  core.set_refresh_family_auth_time(&family, unix_ms() / 1000 - 601).await.expect("age");
  let (status, body) = v2_post(&lab, "/api/v2/auth/refresh", &format!(r#"{{"refresh_token":"{refresh}"}}"#), None).await;
  assert_eq!(status, 200, "{body}");
  let aged = serde_json::from_str::<serde_json::Value>(&body).expect("pair")["access_token"].as_str().expect("token").to_string();
  // The aged socket is refused: -32000 with status 403 reauth_required.
  let mut ws = open_api_ws(lab.http).await;
  let hello = ws_hello(&mut ws, Some(&aged)).await;
  assert!(hello.contains("\"result\""), "{hello}");
  let answer = ws_call(&mut ws, 3, "me.keys.create", r#"{"body":{"name":"ws","permissions":["read"]}}"#).await;
  assert!(answer.contains("-32000"), "{answer}");
  assert!(answer.contains("\"status\":403"), "{answer}");
  assert!(answer.contains("reauth_required"), "{answer}");
  // `auth.reauth` mints a fresh token; `session.reauth` carries its
  // `auth_time` into the socket, and the call succeeds.
  let (status, body) = v2_post(&lab, "/api/v2/auth/reauth", &format!(r#"{{"password":"{PASS}"}}"#), Some(&format!("Bearer {aged}"))).await;
  assert_eq!(status, 200, "{body}");
  let fresh = serde_json::from_str::<serde_json::Value>(&body).expect("body")["access_token"].as_str().expect("token").to_string();
  let answer = ws_call(&mut ws, 4, "session.reauth", &format!(r#"{{"token":"{fresh}"}}"#)).await;
  assert!(answer.contains("\"result\""), "{answer}");
  let answer = ws_call(&mut ws, 5, "me.keys.create", r#"{"body":{"name":"ws-2","permissions":["read"]}}"#).await;
  assert!(answer.contains("\"result\""), "{answer}");
  ws.close(None).await.expect("close");
  finish(lab).await;
  }

// --- Sign-in sessions (round A5-2, SPEC §9.2) ---

/// One authenticated v2 request; returns (status, body text). The body is
/// already-encoded JSON, or `None` for a request without one.
async fn v2_request(lab: &Lab, method: &str, path: &str, body: Option<&str>, authorization: Option<&str>) -> (u16, String)
  {
  let header = authorization.map(|value| format!("Authorization: {value}\r\n")).unwrap_or_default();
  let entity = match body
    {
    Some(body) => format!("Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()),
    None => "\r\n".to_string(),
    };
  let request = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n{header}{entity}Connection: close\r\n\r\n", lab.http);
  http_call(lab.http, &request).await
  }

/// The first JSON array out of a v2 answer body.
fn items_of(body: &str) -> Vec<serde_json::Value>
  {
  serde_json::from_str::<serde_json::Value>(body).expect("body")["items"].as_array().expect("items").clone()
  }

/// A JSON string value, for comparing session-kind fields in `/me/sessions`.
fn value(text: &str) -> serde_json::Value
  {
  serde_json::Value::String(text.to_string())
  }

/// `me.sessions.delete` closes the deleted session's WebSocket connections
/// with 4401 at once, and the user's other sessions stay open.
#[tokio::test]
async fn sessions_delete_closes_websockets_4401()
  {
  let lab = boot("sessions-ws", |_| {}).await;
  // Two token sign-ins: two families of the same account.
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let first = serde_json::from_str::<serde_json::Value>(&body).expect("pair")["access_token"].as_str().expect("token").to_string();
  let (status, body) = v2_login(&lab, PASS).await;
  assert_eq!(status, 200, "{body}");
  let second = serde_json::from_str::<serde_json::Value>(&body).expect("pair")["access_token"].as_str().expect("token").to_string();
  // The normal path first: both sockets are open and answer.
  let mut doomed = open_api_ws(lab.http).await;
  let hello = ws_hello(&mut doomed, Some(&first)).await;
  assert!(hello.contains("\"result\""), "{hello}");
  let mut kept = open_api_ws(lab.http).await;
  let hello = ws_hello(&mut kept, Some(&second)).await;
  assert!(hello.contains("\"result\""), "{hello}");
  // The list names the family of the first sign-in; delete it with the
  // second session.
  let (status, body) = v2_request(&lab, "GET", "/api/v2/me/sessions", None, Some(&format!("Bearer {second}"))).await;
  assert_eq!(status, 200, "{body}");
  let items = items_of(&body);
  assert_eq!(items.len(), 2, "{items:?}");
  let doomed_id = items.iter().find(|row| row["kind"] == value("token") && row["current"] == serde_json::Value::Bool(false)).expect("the other family")["id"].as_str().expect("id").to_string();
  let (status, body) = v2_request(&lab, "DELETE", &format!("/api/v2/me/sessions/{doomed_id}"), None, Some(&format!("Bearer {second}"))).await;
  assert_eq!(status, 204, "{body}");
  // The deleted session's socket closes with 4401.
  let close = ws_close_code(&mut doomed).await;
  assert_eq!(close, 4401, "the deleted session's socket must close 4401");
  // The other session's socket stays open and answers.
  let answer = ws_call(&mut kept, 9, "session.ping", "{}").await;
  assert!(answer.contains("\"result\""), "{answer}");
  kept.close(None).await.expect("close");
  finish(lab).await;
  }

// --- Review 2, R2-5 / R2-6: the `$S$` replacement is compare-and-set ---

/// The Drupal `$S$` vector from `AuthDrupal.pm`; its password is
/// `test-secret-1`.
const DRUPAL: &str = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";

/// An HTTP call with its own deadline, for a request the test knows is slow
/// (the compare-and-set waiting out the store's busy timeout).
async fn http_call_deadline(addr: SocketAddr, request: &str, seconds: u64) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(seconds);
  loop
    {
    let mut byte = [0u8; 1];
    let got = tokio::time::timeout_at(deadline, stream.read(&mut byte)).await.expect("read").expect("io");
    assert!(got > 0, "connection closed before an answer");
    buf.extend_from_slice(&byte);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      let head = String::from_utf8_lossy(&buf).into_owned();
      let length = head.lines().find_map(|line|
        {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length")
          {
          value.trim().parse::<usize>().ok()
          }
        else
          {
          None
          }
        }).unwrap_or(0);
      let head_len = buf.windows(4).position(|window| window == b"\r\n\r\n").expect("head") + 4;
      if buf.len() >= head_len + length
        {
        break;
        }
      }
    }
  let text = String::from_utf8_lossy(&buf).into_owned();
  let status = text.split_whitespace().nth(1).unwrap_or("0").parse::<u16>().unwrap_or(0);
  let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
  (status, body)
  }

/// The full response text of an HTTP call, headers included.
async fn http_call_raw(addr: SocketAddr, request: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(4);
  loop
    {
    let mut byte = [0u8; 1];
    let got = tokio::time::timeout_at(deadline, stream.read(&mut byte)).await.expect("read").expect("io");
    assert!(got > 0, "connection closed before an answer");
    buf.extend_from_slice(&byte);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      let head = String::from_utf8_lossy(&buf).into_owned();
      let length = head.lines().find_map(|line|
        {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length")
          {
          value.trim().parse::<usize>().ok()
          }
        else
          {
          None
          }
        }).unwrap_or(0);
      let head_len = buf.windows(4).position(|window| window == b"\r\n\r\n").expect("head") + 4;
      if buf.len() >= head_len + length
        {
        break;
        }
      }
    }
  String::from_utf8_lossy(&buf).into_owned()
  }

/// A v2 sign-in for a named account.
async fn v2_login_user(lab: &Lab, username: &str, password: &str) -> (u16, String)
  {
  let body = format!(r#"{{"username":"{username}","password":"{password}"}}"#);
  let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", lab.http, body.len());
  http_call(lab.http, &request).await
  }

/// A v2 cookie sign-in; the bare cookie value out of `Set-Cookie`.
async fn v2_login_cookie(lab: &Lab, username: &str, password: &str) -> String
  {
  let body = format!(r#"{{"username":"{username}","password":"{password}","session":true}}"#);
  let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", lab.http, body.len());
  let raw = http_call_raw(lab.http, &request).await;
  let line = raw.lines().find(|line| line.to_ascii_lowercase().starts_with("set-cookie:")).expect("set-cookie");
  let value = line.split_once(':').expect("header").1.trim();
  let pair = value.split(';').next().expect("pair");
  pair.strip_prefix("ovms_session=").expect("session cookie").to_string()
  }

/// A cookie `auth.reauth` over REST, with the Origin a cookie write needs.
async fn reauth_cookie(lab: &Lab, cookie: &str, password: &str) -> (u16, String)
  {
  let body = format!(r#"{{"password":"{password}"}}"#);
  let host = lab.http.to_string();
  let request = format!("POST /api/v2/auth/reauth HTTP/1.1\r\nHost: {host}\r\nCookie: ovms_session={cookie}\r\nOrigin: http://{host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
  http_call(lab.http, &request).await
  }

/// A WebSocket opened with a session cookie instead of a token.
async fn open_api_ws_cookie(addr: SocketAddr, cookie: &str) -> WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>
  {
  let mut request = format!("ws://{addr}/api/v2/ws").into_client_request().expect("request");
  request.headers_mut().insert("sec-websocket-protocol", HeaderValue::from_static("ovms.jsonrpc.v1"));
  request.headers_mut().insert("cookie", HeaderValue::from_str(&format!("ovms_session={cookie}")).expect("cookie header"));
  connect_async(request).await.expect("upgrade").0
  }

/// SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-6): the replacement is a
/// compare-and-set on the password-hash column only. The normal path first:
/// a `$S$` account signs in and the stored hash is Argon2id afterwards. Then
/// the race, pinned with the rehash pause: between the password check and
/// the write, a concurrent change sets a new password and disables the
/// account, written straight to the store behind the registry's back. The
/// write must not land, one WARN line goes out, the login still succeeds,
/// and the disable is not undone in the store or in the registry cache.
#[tokio::test]
async fn drupal_replacement_is_compare_and_set()
  {
  let lab = boot("rehash-cas", |_| {}).await;
  let core = lab.server.handle.core();
  let handle = lab.server.handle.kernel();
  let registry = handle.registry();
  // The normal path: a `$S$` account signs in and the stored hash is
  // Argon2id afterwards.
  let normal = registry.create_user(&NewUser
    {
    username: "cas-normal".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some(DRUPAL.to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("normal");
  // The normal path: the login replaces the hash.
  let (status, body) = v2_login_user(&lab, "cas-normal", "test-secret-1").await;
  assert_eq!(status, 200, "{body}");
  let stored = core.get_user(normal.id).await.expect("row").password_hash.expect("hash");
  assert!(stored.starts_with("$argon2id$"), "the stored hash is Argon2id now: {stored}");
  // The race: a second `$S$` account, its login parked between the check
  // and the write.
  let race = registry.create_user(&NewUser
    {
    username: "cas-race".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some(DRUPAL.to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("race");
  let pause = ovms_auth::RehashPause::default();
  lab.server.handle.auth().set_rehash_pause(Some(pause.clone()));
  let http = lab.http;
  let login = tokio::spawn(async move
    {
    let body = r#"{"username":"cas-race","password":"test-secret-1"}"#;
    let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: {http}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    http_call(http, &request).await
    });
  let waited = tokio::time::timeout(Duration::from_secs(5), async
    {
    while !pause.arrived.load(Ordering::Acquire)
      {
      tokio::time::sleep(Duration::from_millis(2)).await;
      }
    }).await;
  assert!(waited.is_ok(), "the login reached the pause");
  // The concurrent change, written straight to the store: a new password
  // and a disable, the things a blind whole-row write would undo.
  let row = core.get_user(race.id).await.expect("row");
  let concurrent = ovms_store::UserUpdate
    {
    email: row.email.clone(),
    email_verified: row.email_verified,
    email_proven: None,
    password_hash: Some("argon2id-from-the-concurrent-change".to_string()),
    must_change_password: row.must_change_password,
    disabled: true,
    is_admin: row.is_admin,
    updated_at: unix_ms(),
    last_login_at: row.last_login_at,
    };
  core.update_user(race.id, &concurrent).await.expect("concurrent change");
  pause.release.notify_one();
  // The login still succeeds (SPEC §9.1).
  let (status, body) = tokio::time::timeout(Duration::from_secs(10), login).await.expect("login join").expect("task");
  assert_eq!(status, 200, "{body}");
  // The concurrent hash is still there, and the account stays disabled in
  // the store and in the registry cache.
  let stored = core.get_user(race.id).await.expect("row");
  assert_eq!(stored.password_hash.as_deref(), Some("argon2id-from-the-concurrent-change"), "the checked hash was not overwritten");
  assert!(stored.disabled, "the concurrent disable stands in the store");
  let cached = lab.server.handle.kernel().registry().user("cas-race").expect("cached");
  assert!(cached.disabled, "the concurrent disable stands in the registry");
  // Exactly one WARN line for the skipped write.
  let warned = lines(&lab).into_iter().filter(|line| line.contains("password rehash skipped for user cas-race")).count();
  assert_eq!(warned, 1, "one WARN for the skipped write, got {warned}");
  finish(lab).await;
  }

/// SPEC §9.1 (review 2, R2-6): a failed compare-and-set write never fails
/// the login. The store is made to error — the server's pool is closed
/// while the login sits between the check and the write — and a v1 login
/// (which writes nothing to the store after the check) still answers 200
/// with one WARN line. A test-side pool proves the stored hash untouched.
#[tokio::test]
async fn drupal_replacement_store_error_still_logs_in()
  {
  let lab = boot("rehash-err", |_| {}).await;
  let handle = lab.server.handle.kernel();
  let registry = handle.registry();
  let legacy = registry.create_user(&NewUser
    {
    username: "cas-err".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some(DRUPAL.to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("legacy");
  // A test-side pool on the same file answers for the store once the
  // server's pool is gone.
  let (probe, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &format!("sqlite:{}", lab.dir.join("ovms.db").display()), "").await.expect("probe store");
  let pause = ovms_auth::RehashPause::default();
  lab.server.handle.auth().set_rehash_pause(Some(pause.clone()));
  let http = lab.http;
  let login = tokio::spawn(async move
    {
    let request = format!("GET /api/cookie?username=cas-err&password=test-secret-1 HTTP/1.1\r\nHost: {http}\r\nConnection: close\r\n\r\n");
    http_call_deadline(http, &request, 30).await
    });
  let waited = tokio::time::timeout(Duration::from_secs(5), async
    {
    while !pause.arrived.load(Ordering::Acquire)
      {
      tokio::time::sleep(Duration::from_millis(2)).await;
      }
    }).await;
  assert!(waited.is_ok(), "the login reached the pause");
  // The store dies underneath the login: its compare-and-set errors.
  lab.server.handle.core().close().await;
  pause.release.notify_one();
  // The login still succeeds (SPEC §9.1): the v1 session lives in memory.
  let (status, body) = tokio::time::timeout(Duration::from_secs(30), login).await.expect("login join").expect("task");
  assert_eq!(status, 200, "{body}");
  assert_eq!(body, "Login ok\n");
  // One WARN for the failed write, and the `$S$` hash is untouched.
  let warned = lines(&lab).into_iter().filter(|line| line.contains("password rehash write failed for user cas-err")).count();
  assert_eq!(warned, 1, "one WARN for the failed write, got {warned}");
  let stored = probe.get_user(legacy.id).await.expect("row").password_hash.expect("hash");
  assert_eq!(stored, DRUPAL, "nothing was written");
  finish(lab).await;
  }

/// SPEC §9.2 (review 2, R2-11): after `auth.reauth` on a cookie session, a
/// WebSocket of that same session sees the new `auth_time` at once — no
/// 30 s cache delay. The contract says a cookie socket reads `auth_time`
/// from its session.
#[tokio::test]
async fn cookie_ws_sees_new_auth_time_at_once()
  {
  let lab = boot("ws-cookie-reauth", |_| {}).await;
  let cookie = v2_login_cookie(&lab, "alice", PASS).await;
  // The normal path first: the fresh cookie session creates a key over WS.
  let mut ws = open_api_ws_cookie(lab.http, &cookie).await;
  let hello = ws_hello(&mut ws, None).await;
  assert!(hello.contains("\"result\""), "{hello}");
  let answer = ws_call(&mut ws, 2, "me.keys.create", r#"{"body":{"name":"ws","permissions":["read"]}}"#).await;
  assert!(answer.contains("\"result\""), "{answer}");
  ws.close(None).await.expect("close");
  // Age the session's `auth_time` — through the service, so the in-memory
  // session cache (SPEC §9.2, E1) moves with the store row — then
  // reconnect: the socket's caller carries the aged value, and the guarded
  // operation refuses.
  lab.server.handle.auth().set_session_auth_time(&cookie, unix_ms() / 1000 - 601).await.expect("age");
  let mut ws = open_api_ws_cookie(lab.http, &cookie).await;
  let hello = ws_hello(&mut ws, None).await;
  assert!(hello.contains("\"result\""), "{hello}");
  let answer = ws_call(&mut ws, 3, "me.keys.create", r#"{"body":{"name":"ws","permissions":["read"]}}"#).await;
  assert!(answer.contains("reauth_required"), "{answer}");
  // `auth.reauth` over REST, then the same call over the socket answers at
  // once — no wait for the 30 s check.
  let (status, body) = reauth_cookie(&lab, &cookie, PASS).await;
  assert_eq!(status, 200, "{body}");
  let answer = ws_call(&mut ws, 4, "me.keys.create", r#"{"body":{"name":"ws-2","permissions":["read"]}}"#).await;
  assert!(answer.contains("\"result\""), "{answer}");
  ws.close(None).await.expect("close");
  finish(lab).await;
  }
