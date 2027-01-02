// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Demo car over MP and the WebSocket metrics subscription. SPEC §16.
//!
//! A new DEMO vehicle has the public password `DEMO`.
//! The owner cannot log in, and `vehicle.password.reveal` names who reads it.

use std::net::SocketAddr;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use futures_util::
  {
  SinkExt,
  StreamExt,
  };
use serde_json::
  {
  json,
  Value,
  };
use tokio::io::
  {
  AsyncBufReadExt,
  AsyncReadExt,
  AsyncWriteExt,
  BufReader,
  };
use tokio::net::
  {
  tcp::
    {
    OwnedReadHalf,
    OwnedWriteHalf,
    },
  TcpStream,
  };
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::
  {
  connect_async,
  MaybeTlsStream,
  WebSocketStream,
  };

use ovms_core::
  {
  metric_name_to_path,
  LiveWrite,
  Source,
  };
use ovms_democar::set_test_ambient;
use ovms_server_x::
  {
  test_start,
  Config,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  NewUser,
  };
use ovms_v2::
  {
  digest_b64,
  Channel,
  };

#[tokio::test]
async fn demo_car_reaches_an_mp_app_and_a_metrics_subscription()
  {
  set_test_ambient(Some(27));
  let dir = std::env::temp_dir().join(format!("ovms-democar-live-{}-{}", std::process::id(), unix_ms()));
  std::fs::create_dir_all(&dir).unwrap();
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.democar.enabled = true;
  config.democar.public = true;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  let server = test_start(config.clone()).await.expect("start");
  let first = server.handle.auth().vehicle_secret("DEMO").await.expect("secret").expect("password");
  assert!(first.as_str() == "DEMO", "every app signs in with this password");
  let mp = server.bound.mp.expect("mp");
  let http = server.bound.http.expect("http");
  let mut link = scheme0(mp, &first).await;
  let mut saw_s = None;
  let mut saw_l = None;
  let mut saw_z = None;
  loop
    {
    let (code, payload) = link.frame().await;
    match code
      {
      b'Z' => saw_z = Some(payload),
      b'S' => saw_s = Some(payload),
      b'L' => saw_l = Some(payload),
      b'T' => break,
      _ =>
        {
        }
      }
    }
  let status = saw_s.expect("S record");
  let location = saw_l.expect("L record");
  assert_eq!(saw_z.as_deref(), Some("1"), "presence {saw_z:?}");
  assert!(status.starts_with("60.0,K,230,32.0,charging,standard,"), "{status}");
  assert!(location.starts_with("22.281020,114.158760,"), "{location}");
  eprintln!("mp Z {}", saw_z.unwrap_or_default());
  eprintln!("mp S {status}");
  eprintln!("mp L {location}");
  let (soc, source) = metric(&server, "v.b.soc").expect("soc");
  assert_eq!(soc, "60.0");
  assert_eq!(source, Source::Democar);
  let reader = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "reader".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("reader");
  server.handle.auth().set_password(&reader, "reader-pass-1", None, 0).await.expect("password");
  let token = server.handle.auth().issue_jwt("reader", "read").expect("jwt");
  let bearer = token.expose();
  let vehicle = http_call(http, "GET", "/api/v2/vehicles/DEMO", bearer, "").await;
  assert_eq!(status_of(&vehicle), 200, "{vehicle}");
  let metrics = http_call(http, "GET", "/api/v2/vehicles/DEMO/metrics", bearer, "").await;
  assert_eq!(status_of(&metrics), 200, "{metrics}");
  assert!(metrics.contains("\"name\":\"v.b.soc\""), "{metrics}");
  assert!(metrics.contains("\"value\":\"60.0\""), "{metrics}");
  let refused = http_call(http, "POST", "/api/v2/vehicles/DEMO/commands", bearer, &json!({"text": "stat"}).to_string()).await;
  assert_eq!(status_of(&refused), 404, "{refused}");
  let listed = http_call(http, "GET", "/api/v2/vehicles/DEMO/commands", bearer, "").await;
  assert_eq!(status_of(&listed), 404, "{listed}");
  let mut socket = ws_connect(http, bearer).await;
  let hello = rpc(&mut socket, 1, "session.hello", json!({"api_version": 1, "client": "democar-test"})).await;
  assert_eq!(hello["result"]["api_version"], 1, "{hello}");
  let created = rpc(&mut socket, 2, "subscription.create", json!(
    {
    "method": "vehicle.metrics.list",
    "params": {"vehicle_id": "DEMO"},
    "credit": 4,
    "min_interval_ms": 50,
    })).await;
  let snapshot = &created["result"]["snapshot"];
  assert!(snapshot["items"].as_array().unwrap().iter().any(|item| item["name"] == "v.b.soc" && item["value"] == "60.0"), "{snapshot}");
  assert!(snapshot["items"].as_array().unwrap().iter().any(|item| item["name"] == "v.e.temp" && item["value"] == "27.0"), "{snapshot}");
  let position = rpc(&mut socket, 3, "vehicle.metrics.list", json!({"vehicle_id": "DEMO", "prefix": "v.p."})).await;
  let rows = position["result"]["items"].as_array().unwrap();
  assert!(rows.iter().any(|item| item["name"] == "v.p.latitude" && item["value"] == "22.281020"), "{position}");
  assert!(rows.iter().any(|item| item["name"] == "v.p.longitude" && item["value"] == "114.158760"), "{position}");
  eprintln!("ws v.b.soc 60.0");
  eprintln!("ws v.e.temp 27");
  eprintln!("ws v.p.latitude 22.281020");
  eprintln!("ws v.p.longitude 114.158760");
  let owner = server.handle.kernel().registry().user("demo").expect("owner");
  assert!(!owner.disabled);
  assert!(!owner.is_admin);
  let login = http_call(http, "POST", "/api/v2/auth/login", "", &json!({"username": "demo", "password": "not-a-password"}).to_string()).await;
  assert_eq!(status_of(&login), 401, "{login}");
  assert!(login.contains("invalid_credentials"), "{login}");
  drop(socket);
  drop(link);
  assert_eq!(server.stop().await, 0);
  let server = test_start(config).await.expect("restart");
  let second = server.handle.auth().vehicle_secret("DEMO").await.expect("secret").expect("password");
  assert!(first.as_str() == second.as_str(), "vehicle password changed across restart");
  assert_eq!(server.stop().await, 0);
  set_test_ambient(None);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The live metric `name` of the demo vehicle from the in-memory LiveStore,
/// with the source that wrote it.
fn metric(server: &Running, name: &str) -> Option<(String, Source)>
  {
  let path = metric_name_to_path(name)?;
  let suffix = format!("/metric/{path}");
  for item in server.handle.kernel().live().metrics("demo", "DEMO")
    {
    if item.topic.ends_with(&suffix)
      && let LiveWrite::Metric(entry) = item.entry
      {
      return Some((entry.value, entry.source));
      }
    }
  None
  }

/// SPEC §8.1, §16: every viewer of the demo car signs in as DEMO and holds a
/// seat of the one demo owner, so the account cap does not apply to them.
#[tokio::test]
async fn demo_car_viewers_have_no_account_cap()
  {
  set_test_ambient(Some(27));
  let dir = std::env::temp_dir().join(format!("ovms-democar-cap-{}-{}", std::process::id(), unix_ms()));
  std::fs::create_dir_all(&dir).unwrap();
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.democar.enabled = true;
  config.limits.connections_per_account = 1;
  let server = test_start(config).await.expect("start");
  let secret = server.handle.auth().vehicle_secret("DEMO").await.expect("secret").expect("password");
  let mp = server.bound.mp.expect("mp");
  let mut viewers = Vec::new();
  for _ in 0..4
    {
    let mut link = scheme0(mp, &secret).await;
    // A refused session ends with a busy line in place of the first record.
    while link.frame().await.0 != b'T'
      {
      }
    viewers.push(link);
    }
  drop(viewers);
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §16: an app drives the demo car over MP. Every command answers, the
/// changed metric is there, a long answer is one MP line, a list has all its
/// lines, and free text of an app reaches nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_mp_app_commands_the_demo_car()
  {
  set_test_ambient(Some(27));
  let dir = std::env::temp_dir().join(format!("ovms-democar-app-{}-{}", std::process::id(), unix_ms()));
  std::fs::create_dir_all(&dir).unwrap();
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.democar.enabled = true;
  let server = test_start(config).await.expect("start");
  let secret = server.handle.auth().vehicle_secret("DEMO").await.expect("secret").expect("password");
  let mp = server.bound.mp.expect("mp");
  let mut app = scheme0(mp, &secret).await;
  while app.frame().await.0 != b'T'
    {
    }
  for (command, answer, metric, value) in
    [
    ("12", "12,0", "v.c.state", "stopped"), ("11", "11,0", "v.c.state", "charging"), ("10,1", "10,0", "v.c.mode", "storage"), ("15,16", "15,0", "v.c.climit", "16"),
    ("16,3,20", "16,0", "v.c.climit", "20"), ("17,1,3600", "17,0", "v.c.timermode", "yes"), ("17,0,0", "17,0", "v.c.timermode", "no"), ("18", "18,0", "v.e.awake", "yes"),
    ("22,1234", "22,0", "v.e.locked", "no"), ("20,1234", "20,0", "v.e.locked", "yes"), ("21,1234", "21,0", "v.e.valet", "yes"), ("23,1234", "23,0", "v.e.valet", "no"),
    ("24,0", "24,0", "v.e.awake", "yes"), ("25", "25,0", "v.e.cooling", "yes"), ("26,1", "26,0", "v.e.hvac", "yes"), ("26,0", "26,0", "v.e.hvac", "no"),
    ("15,99", "15,1,The current is 6 to 32 A", "v.c.climit", "20"), ("40", "40,2", "v.type", "DEMO"),
    ]
    {
    assert_eq!(app.ask(command).await, answer, "{command}");
    assert_eq!(self::metric(&server, metric).expect("metric").0, value, "{command}");
    }
  let listed = app.ask("7,metrics list v.b.c.voltage").await;
  assert!(listed.starts_with("7,0,v.b.c.voltage ") && listed.contains('\r') && listed.contains(';'), "{listed}");
  for (code, last) in [("1", "1,0,15,32,1"), ("3", "3,0,15,32,")]
    {
    app.send(code).await;
    for index in 0..32
      {
      let line = app.answer().await;
      assert!(line.starts_with(&format!("{code},0,{index},32,")), "{line}");
      assert!(index != 15 || line == last, "{line}");
      }
    }
  // An app of the demo car sends no notifications: every phone would get it.
  let mut other = scheme0(mp, &secret).await;
  while other.frame().await.0 != b'T'
    {
    }
  app.put(b'P', "PAYour car is stolen").await;
  app.send("18").await;
  app.send("21,1").await;
  let mut heard = Vec::new();
  while heard.is_empty()
    {
    let (code, payload) = other.frame().await;
    if code == b'P'
      {
      heard.push(payload);
      }
    }
  assert_eq!(heard, ["IValet mode enabled"], "only what the car says");
  // One address has sixty a minute. A refusal says so.
  let mut refused = 0;
  for _ in 0..45
    {
    refused += usize::from(other.ask("18").await == "18,1,Too many commands. Wait a minute.");
    }
  assert!((3..=20).contains(&refused), "{refused}");
  drop((app, other));
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The decrypted MP link to the demo vehicle.
struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Channel,
  }

/// An MP-A 0 (app protocol) link, logged in with the vehicle password.
async fn scheme0(addr: SocketAddr, password: &str) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, mut write) = stream.into_split();
  let mut read = BufReader::new(read);
  // The server refuses a client token that it has seen before.
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).expect("digest");
  write.write_all(format!("MP-A 0 {token} {digest} DEMO\r\n").as_bytes()).await.expect("write");
  let mut line = String::new();
  timeout(Duration::from_secs(3), read.read_line(&mut line)).await.expect("time").expect("read");
  let mut parts = line.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"), "{line}");
  assert_eq!(parts.next(), Some("0"), "{line}");
  let server_token = parts.next().expect("server token");
  let channel = Channel::encrypted(password, server_token, &token).expect("channel");
  Link
    {
    read,
    write,
    channel,
    }
  }

impl Link
  {
  async fn send(&mut self, command: &str)
    {
    self.put(b'C', command).await;
    }

  async fn put(&mut self, code: u8, payload: &str)
    {
    let line = self.channel.encode(code, payload.as_bytes()).expect("encode");
    self.write.write_all(&line).await.expect("write");
    }

  /// The next answer to a command; other records pass by.
  async fn answer(&mut self) -> String
    {
    loop
      {
      let (code, payload) = self.frame().await;
      if code == b'c'
        {
        return payload;
        }
      }
    }

  async fn ask(&mut self, command: &str) -> String
    {
    self.send(command).await;
    self.answer().await
    }

  /// The next decrypted frame as its code and text payload.
  async fn frame(&mut self) -> (u8, String)
    {
    let mut buf = Vec::new();
    let n = timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await.expect("time").expect("read");
    assert!(n > 0, "closed");
    let frame = self.channel.decode(&buf).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }
  }

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A WebSocket client on `/api/v2/ws` carrying the JSON-RPC subprotocol and
/// the bearer token.
async fn ws_connect(addr: SocketAddr, token: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  socket
  }

/// Sends one call and returns the reply with the same id (result or error).
async fn rpc(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  let text = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
  socket.send(Message::Text(text.into())).await.expect("send");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "waiting for {id}");
    let message = timeout(Duration::from_secs(3), socket.next()).await.expect("time").expect("stream").expect("frame");
    match message
      {
      Message::Text(body) =>
        {
        let value: Value = serde_json::from_str(&body).unwrap_or_else(|err| panic!("{err}: {body}"));
        if value.get("id").and_then(Value::as_i64) == Some(id)
          {
          return value;
          }
        }
      Message::Ping(_) | Message::Pong(_) => continue,
      other => panic!("unexpected {other:?}"),
      }
    }
  }

/// One raw HTTP/1.1 call over a fresh connection; the whole response text.
async fn http_call(addr: SocketAddr, method: &str, path: &str, token: &str, body: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let request = if body.is_empty()
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n")
    }
  else
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    };
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = String::new();
  timeout(Duration::from_secs(3), stream.read_to_string(&mut buf)).await.expect("time").expect("read");
  buf
  }

/// The status code of a raw response text.
fn status_of(response: &str) -> u16
  {
  response.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }
