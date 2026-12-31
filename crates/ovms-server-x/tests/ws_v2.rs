// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `GET /api/v2/ws` against a running server. SPEC §8.4.

use std::net::SocketAddr;
use std::path::
  {
  PathBuf,
  };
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
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::
  {
  connect_async,
  MaybeTlsStream,
  WebSocketStream,
  };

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
  NewVehicle,
  UserUpdate,
  };
use ovms_v2::
  {
  digest_b64,
  Channel,
  };

const VEHICLE_PW: &str = "carpass12";
const ACCOUNT_PW: &str = "driver-pass-1";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  token: String,
  }

/// A fresh temporary directory for one server's data, labelled by the test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-ws-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP and MP config with the limits raised and a short ping interval.
fn config(dir: &std::path::Path) -> Config
  {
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
  config.limits.mp_connections = 100;
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.ws_ping_seconds = 1;
  config.limits.ws_idle_seconds = 30;
  config
  }

/// A server with `driver` (DEMO) and a bearer token for the driver.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  World
    {
    server,
    dir,
    http,
    mp,
    token: token.expose().to_string(),
    }
  }

/// Stops the server cleanly and deletes the data dir.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// One JSON-RPC request as text.
fn rpc(id: Value, method: &str, params: Value) -> String
  {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
  }

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A v2 WebSocket upgrade, optionally authenticated by the bearer token.
async fn connect(addr: SocketAddr, token: Option<&str>) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  if let Some(token) = token
    {
    request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
    }
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  assert_eq!(response.headers().get("sec-websocket-protocol").and_then(|value| value.to_str().ok()), Some("ovms.jsonrpc.v1"));
  assert!(response.headers().get("sec-websocket-extensions").is_none());
  socket
  }

/// One text frame out.
async fn send_text(socket: &mut Sock, text: &str)
  {
  socket.send(Message::Text(text.to_string().into())).await.expect("send");
  }

/// The next text frame as JSON, skipping ping and pong control frames.
async fn next_json(socket: &mut Sock) -> Value
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "no json");
    let message = timeout(Duration::from_secs(3), socket.next()).await.expect("time").expect("stream").expect("frame");
    match message
      {
      Message::Text(text) => return serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}")),
      Message::Ping(_) | Message::Pong(_) => continue,
      Message::Close(frame) => panic!("closed {frame:?}"),
      other => panic!("unexpected {other:?}"),
      }
    }
  }

/// The `session.hello`, with the token in the params when given; answers the reply.
async fn hello(socket: &mut Sock, token: Option<&str>) -> Value
  {
  let mut params = json!({"api_version": 1, "client": "ws-v2-test"});
  if let Some(token) = token
    {
    params["token"] = json!(token);
    }
  send_text(socket, &rpc(json!(0), "session.hello", params)).await;
  let reply = next_json(socket).await;
  assert_eq!(reply["id"], 0, "{reply}");
  assert_eq!(reply["result"]["api_version"], 1, "{reply}");
  assert_eq!(reply["result"]["server"]["name"], "ovms-server-x", "{reply}");
  reply
  }

/// One JSON-RPC call; the reply with the same id, skipping others.
async fn call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  send_text(socket, &rpc(json!(id), method, params)).await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let reply = next_json(socket).await;
    if reply.get("id").and_then(Value::as_i64) == Some(id)
      {
      return reply;
      }
    assert!(tokio::time::Instant::now() < deadline, "waiting for {id}, last {reply}");
    }
  }

/// The JSON-RPC error code of a reply.
fn error_code(reply: &Value) -> i64
  {
  reply["error"]["code"].as_i64().unwrap_or_else(|| panic!("{reply}"))
  }

/// One raw HTTP/1.1 exchange; the whole answer as text.
async fn http(addr: SocketAddr, head: &str, body: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let request = if body.is_empty()
    {
    format!("{head}\r\nConnection: close\r\n\r\n")
    }
  else
    {
    format!("{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    };
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  stream.read_to_end(&mut buf).await.expect("read");
  String::from_utf8_lossy(&buf).into_owned()
  }

/// The status code of a raw answer.
fn status_of(response: &str) -> u16
  {
  response.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

/// The `ovms_session` value of a login answer's `Set-Cookie`.
fn cookie_of(response: &str) -> String
  {
  response.lines().find_map(|line|
    {
    let rest = line.split_once(':')?;
    if !rest.0.eq_ignore_ascii_case("set-cookie")
      {
      return None;
      }
    let value = rest.1.trim();
    let pair = value.split(';').next().unwrap_or("").trim();
    pair.strip_prefix("ovms_session=").map(str::to_string)
    }).expect("cookie")
  }

/// A hand-written upgrade request with extra headers; the stream on a 101,
/// the whole answer as text otherwise.
async fn upgrade_raw(addr: SocketAddr, extra: &str) -> Result<TcpStream, String>
  {
  let mut stream = TcpStream::connect(addr).await.map_err(|err| err.to_string())?;
  let host = addr.to_string();
  let request = format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n");
  stream.write_all(request.as_bytes()).await.map_err(|err| err.to_string())?;
  let headers = read_headers(&mut stream).await;
  if status_of(&headers) == 101
    {
    Ok(stream)
    }
  else
    {
    Err(headers)
    }
  }

/// The headers and the problem+json body of a refused upgrade.
async fn read_problem(stream: &mut TcpStream) -> (String, String)
  {
  let headers = read_headers(stream).await;
  let length = headers.lines().find_map(|line|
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
  let mut body = vec![0u8; length];
  if length > 0
    {
    timeout(Duration::from_secs(2), stream.read_exact(&mut body)).await.expect("time").expect("body");
    }
  (headers, String::from_utf8(body).expect("body"))
  }

/// Bytes in until the blank line that ends the headers.
async fn read_headers(stream: &mut TcpStream) -> String
  {
  let mut buf = Vec::new();
  let mut byte = [0u8; 1];
  loop
    {
    timeout(Duration::from_secs(2), stream.read_exact(&mut byte)).await.expect("time").expect("read");
    buf.push(byte[0]);
    if buf.ends_with(b"\r\n\r\n")
      {
      break;
      }
    assert!(buf.len() < 8192, "headers grew");
    }
  String::from_utf8(buf).expect("headers")
  }

/// One masked client frame (opcode, payload) as the wire format.
fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8>
  {
  let mut out = vec![0x80 | opcode];
  let len = payload.len();
  if len < 126
    {
    out.push(0x80 | len as u8);
    }
  else if len <= 65535
    {
    out.push(0x80 | 126);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    }
  else
    {
    out.push(0x80 | 127);
    out.extend_from_slice(&(len as u64).to_be_bytes());
    }
  let mask = [0x11u8, 0x22, 0x33, 0x44];
  out.extend_from_slice(&mask);
  for (index, byte) in payload.iter().enumerate()
    {
    out.push(byte ^ mask[index % 4]);
    }
  out
  }

/// One unmasked server frame in, as `(opcode, payload)`.
async fn server_frame(stream: &mut TcpStream) -> (u8, Vec<u8>)
  {
  let mut head = [0u8; 2];
  timeout(Duration::from_secs(3), stream.read_exact(&mut head)).await.expect("time").expect("head");
  let opcode = head[0] & 0x0f;
  let mut len = (head[1] & 0x7f) as usize;
  if len == 126
    {
    let mut ext = [0u8; 2];
    stream.read_exact(&mut ext).await.expect("len");
    len = u16::from_be_bytes(ext) as usize;
    }
  else if len == 127
    {
    let mut ext = [0u8; 8];
    stream.read_exact(&mut ext).await.expect("len");
    len = u64::from_be_bytes(ext) as usize;
    }
  let mut payload = vec![0u8; len];
  if len > 0
    {
    stream.read_exact(&mut payload).await.expect("payload");
    }
  (opcode, payload)
  }

/// The close code of a close frame payload, 0 when absent.
fn close_code(payload: &[u8]) -> u16
  {
  if payload.len() < 2
    {
    return 0;
    }
  u16::from_be_bytes([payload[0], payload[1]])
  }

/// Waits for the close frame and asserts its code.
async fn expect_close(stream: &mut TcpStream, code: u16)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "waiting for close {code}");
    let (opcode, payload) = server_frame(stream).await;
    if opcode == 8
      {
      assert_eq!(close_code(&payload), code, "{payload:?}");
      return;
      }
    }
  }

/// The `jti` claim of a JWT, decoded from the payload.
fn jwt_jti(token: &str) -> String
  {
  let payload = token.split('.').nth(1).expect("payload");
  let bytes = b64url(payload);
  let value: Value = serde_json::from_slice(&bytes).expect("claims");
  value["jti"].as_str().expect("jti").to_string()
  }

/// Base64url (with padding) decoded by hand.
fn b64url(text: &str) -> Vec<u8>
  {
  fn val(byte: u8) -> u8
    {
    match byte
      {
      b'A'..=b'Z' => byte - b'A',
      b'a'..=b'z' => byte - b'a' + 26,
      b'0'..=b'9' => byte - b'0' + 52,
      b'+' | b'-' => 62,
      b'/' | b'_' => 63,
      _ => 0,
      }
    }
  let mut padded = text.to_string();
  while !padded.len().is_multiple_of(4)
    {
    padded.push('=');
    }
  let bytes = padded.as_bytes();
  let mut out = Vec::new();
  let mut index = 0;
  while index + 1 < bytes.len()
    {
    let a = val(bytes[index]);
    let b = val(bytes[index + 1]);
    let c = bytes.get(index + 2).copied().unwrap_or(b'=');
    let d = bytes.get(index + 3).copied().unwrap_or(b'=');
    out.push((a << 2) | (b >> 4));
    if c != b'='
      {
      out.push((b << 4) | (val(c) >> 2));
      }
    if d != b'='
      {
      out.push((val(c) << 6) | val(d));
      }
    index += 4;
    }
  out
  }

struct Link
  {
  read: Option<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
  write: tokio::net::tcp::OwnedWriteHalf,
  channel: Channel,
  }

/// A module session on MP, logged in and encrypted against the server token.
async fn module(addr: SocketAddr) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("mp");
  let (read, mut write) = stream.into_split();
  let token = "t0001abcdefghijklmnop";
  let digest = digest_b64(VEHICLE_PW, token).expect("digest");
  let line = format!("MP-C 0 {token} {digest} DEMO\r\n");
  write.write_all(line.as_bytes()).await.expect("login");
  let mut read = tokio::io::BufReader::new(read);
  let mut buf = Vec::new();
  timeout(Duration::from_secs(3), tokio::io::AsyncBufReadExt::read_until(&mut read, b'\n', &mut buf)).await.expect("time").expect("welcome");
  let text = String::from_utf8_lossy(&buf);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token");
  Link
    {
    read: Some(read),
    write,
    channel: Channel::encrypted(VEHICLE_PW, server_token, token).expect("channel"),
    }
  }

impl Link
  {
  /// One encoded frame out.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.encode(code, payload).expect("encode");
    self.write.write_all(&bytes).await.expect("write");
    }

  /// Reads nothing from here on: a spawned task drains the socket.
  fn discard(&mut self)
    {
    let mut read = self.read.take().expect("read");
    tokio::spawn(async move
      {
      let mut buf = [0u8; 2048];
      while read.read(&mut buf).await.unwrap_or(0) > 0
        {
        }
      });
    }

  /// One decoded frame in, as `(code, payload)`.
  async fn frame(&mut self) -> (u8, String)
    {
    let mut buf = Vec::new();
    let read = self.read.as_mut().expect("read");
    timeout(Duration::from_secs(3), tokio::io::AsyncBufReadExt::read_until(read, b'\n', &mut buf)).await.expect("time").expect("frame");
    let frame = self.channel.decode(&buf).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }

  /// The first frame with the code, skipping the rest.
  async fn until(&mut self, code: u8) -> String
    {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(tokio::time::Instant::now() < deadline, "waiting for {}", code as char);
      let (got, payload) = self.frame().await;
      if got == code
        {
        return payload;
        }
      }
    }
  }

/// Applies a list change set to a snapshot, reset included.
fn apply_list(snapshot: &Value, changes: &[Value]) -> Value
  {
  if changes.len() == 1
    && let Some(reset) = changes[0].get("reset").and_then(|item| item.get("snapshot"))
    {
    return reset.clone();
    }
  let mut current = snapshot.clone();
  let items = current.get_mut("items").and_then(Value::as_array_mut).expect("items");
  for change in changes
    {
    if let Some(key) = change.get("delete").and_then(|item| item.get("key")).and_then(Value::as_str)
      {
      items.retain(|item| item.get("name").and_then(Value::as_str) != Some(key));
      }
    else if let Some(replace) = change.get("replace")
      {
      let key = replace.get("key").and_then(Value::as_str).unwrap_or("");
      if let Some(slot) = items.iter_mut().find(|item| item.get("name").and_then(Value::as_str) == Some(key))
        {
        if let Some(row) = replace.get("row")
          {
          *slot = row.clone();
          }
        else if let Some(patch) = replace.get("patch")
          {
          *slot = merge(slot, patch);
          }
        }
      }
    else if let Some(row) = change.get("add").and_then(|item| item.get("row"))
      {
      items.push(row.clone());
      }
    }
  current
  }

/// A JSON merge patch, RFC 7386, applied by hand.
fn merge(doc: &Value, patch: &Value) -> Value
  {
  let (Some(doc), Some(patch)) = (doc.as_object(), patch.as_object())
  else
    {
    return patch.clone();
    };
  let mut out = doc.clone();
  for (key, value) in patch
    {
    if value.is_null()
      {
      out.remove(key);
      }
    else if value.is_object() && out.get(key).is_some_and(Value::is_object)
      {
      let merged = merge(&out[key], value);
      out.insert(key.clone(), merged);
      }
    else
      {
      out.insert(key.clone(), value.clone());
      }
    }
  Value::Object(out)
  }

#[tokio::test]
async fn upgrade_and_frame_rules()
  {
  let world = world().await;
  let missing = upgrade_raw(world.http, "").await.expect_err("missing protocol");
  assert_eq!(status_of(&missing), 400, "{missing}");
  let host = world.http.to_string();
  let mut bare = TcpStream::connect(world.http).await.expect("connect");
  bare.write_all(format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).await.expect("write");
  let (headers, body) = read_problem(&mut bare).await;
  assert_eq!(status_of(&headers), 426, "{headers}{body}");
  assert!(headers.to_ascii_lowercase().contains("content-type: application/problem+json"), "{headers}");
  assert!(body.contains("\"code\":\"upgrade_required\""), "{body}");
  let mut bad_headers = TcpStream::connect(world.http).await.expect("connect");
  bad_headers.write_all(format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: ovms.jsonrpc.v1\r\n\r\n").as_bytes()).await.expect("write");
  let (headers, body) = read_problem(&mut bad_headers).await;
  assert_eq!(status_of(&headers), 400, "{headers}{body}");
  assert!(headers.to_ascii_lowercase().contains("content-type: application/problem+json"), "{headers}");
  assert!(body.contains("\"code\":\"validation\""), "{body}");
  let mut bad_version = TcpStream::connect(world.http).await.expect("connect");
  let request = format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 12\r\nSec-WebSocket-Protocol: ovms.jsonrpc.v1\r\n\r\n");
  bad_version.write_all(request.as_bytes()).await.expect("write");
  let (headers, body) = read_problem(&mut bad_version).await;
  assert_eq!(status_of(&headers), 426, "{headers}{body}");
  assert!(body.contains("\"code\":\"upgrade_required\""), "{body}");
  let bad_auth = upgrade_raw(world.http, "Sec-WebSocket-Protocol: ovms.jsonrpc.v1\r\nAuthorization: Bearer not-a-token\r\n").await.expect_err("auth");
  assert_eq!(status_of(&bad_auth), 401, "{bad_auth}");
  let origin = upgrade_raw(world.http, "Sec-WebSocket-Protocol: ovms.jsonrpc.v1\r\nOrigin: https://evil.example\r\n").await.expect_err("origin");
  assert_eq!(status_of(&origin), 403, "{origin}");
  let mut offered = upgrade_raw(world.http, "Sec-WebSocket-Protocol: ovms.jsonrpc.v1\r\nSec-WebSocket-Extensions: permessage-deflate\r\n").await.expect("upgrade");
  let host = world.http.to_string();
  let again = format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: ovms.jsonrpc.v1\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n");
  let mut check = TcpStream::connect(world.http).await.expect("connect");
  check.write_all(again.as_bytes()).await.expect("write");
  let headers = read_headers(&mut check).await;
  assert_eq!(status_of(&headers), 101, "{headers}");
  assert!(headers.to_ascii_lowercase().contains("sec-websocket-protocol: ovms.jsonrpc.v1"), "{headers}");
  assert!(!headers.to_ascii_lowercase().contains("permessage-deflate"), "{headers}");
  drop(check);
  offered.write_all(&client_frame(2, b"\x00\x01")).await.expect("binary");
  expect_close(&mut offered, 1003).await;
  let mut utf = upgrade_raw(world.http, "Sec-WebSocket-Protocol: ovms.jsonrpc.v1\r\n").await.expect("upgrade");
  utf.write_all(&client_frame(1, &[0xff, 0xfe])).await.expect("utf8");
  expect_close(&mut utf, 1007).await;
  finish(world).await;
  }

#[tokio::test]
async fn jsonrpc_session_and_subscriptions()
  {
  let world = world().await;
  let mut authed = connect(world.http, Some(&world.token)).await;
  send_text(&mut authed, &rpc(json!(1), "session.hello", json!({"api_version": 1, "token": world.token}))).await;
  let rejected = next_json(&mut authed).await;
  assert_eq!(error_code(&rejected), -32602, "{rejected}");
  let greeted = hello(&mut authed, None).await;
  assert!(greeted["result"]["limits"]["concurrent_calls"].as_u64().unwrap_or(0) >= 1, "{greeted}");
  let second = call(&mut authed, 2, "session.hello", json!({"api_version": 1})).await;
  assert_eq!(error_code(&second), -32600, "{second}");
  send_text(&mut authed, r#"[{"jsonrpc":"2.0","id":3,"method":"session.ping","params":{}}]"#).await;
  let batch = next_json(&mut authed).await;
  assert!(batch["id"].is_null(), "{batch}");
  assert_eq!(error_code(&batch), -32600, "{batch}");
  send_text(&mut authed, r#"{"jsonrpc":"2.0","id":"","method":"session.ping","params":{}}"#).await;
  let bad_id = next_json(&mut authed).await;
  assert!(bad_id["id"].is_null(), "{bad_id}");
  assert_eq!(error_code(&bad_id), -32600, "{bad_id}");
  send_text(&mut authed, r#"{"jsonrpc":"2.0","id":"params","method":"session.ping","params":[]}"#).await;
  let bad_params = next_json(&mut authed).await;
  assert_eq!(error_code(&bad_params), -32602, "{bad_params}");
  send_text(&mut authed, r#"{"jsonrpc":"2.0","method":"me.get","params":{}}"#).await;
  let ping = call(&mut authed, 4, "session.ping", json!({})).await;
  assert_eq!(ping["result"], json!({}), "{ping}");
  let rest_only = call(&mut authed, 5, "auth.login", json!({"body": {"username": "driver", "password": ACCOUNT_PW}})).await;
  assert_eq!(error_code(&rest_only), -32601, "{rest_only}");
  let huge = "x".repeat(70_000);
  let too_big = call(&mut authed, 6, "me.update", json!({"body": {"email": huge}})).await;
  assert_eq!(error_code(&too_big), -32000, "{too_big}");
  assert_eq!(too_big["error"]["data"]["status"], 413, "{too_big}");
  let mut burst = Vec::new();
  for id in 20..25
    {
    burst.push(Message::Text(rpc(json!(id), "me.get", json!({})).into()));
    }
  authed.send_all(&mut futures_util::stream::iter(burst.into_iter().map(Ok))).await.expect("burst");
  let mut replies = Vec::new();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  while replies.len() < 5 && tokio::time::Instant::now() < deadline
    {
    replies.push(next_json(&mut authed).await);
    }
  assert!(replies.iter().any(|reply| reply["error"]["data"]["status"] == 429), "{replies:?}");
  send_text(&mut authed, &rpc(json!("dup"), "me.get", json!({}))).await;
  let first = next_json(&mut authed).await;
  assert_eq!(first["id"], "dup", "{first}");
  assert!(first.get("error").is_none(), "the first use of an id must succeed: {first}");
  send_text(&mut authed, &rpc(json!("dup"), "me.get", json!({}))).await;
  let second = next_json(&mut authed).await;
  assert_eq!(second["id"], "dup", "{second}");
  assert_eq!(error_code(&second), -32600, "a repeated id is refused: {second}");
  let paged = call(&mut authed, 7, "subscription.create", json!({"method": "vehicles.list", "params": {"limit": 1}})).await;
  assert_eq!(error_code(&paged), -32602, "{paged}");
  let missing = call(&mut authed, 8, "subscription.create", json!({"method": "me.update", "params": {}})).await;
  assert_eq!(error_code(&missing), -32601, "{missing}");
  let created = call(&mut authed, 9, "subscription.create", json!({"method": "me.get", "params": {}, "credit": 1, "min_interval_ms": 50})).await;
  assert_eq!(created["result"]["version"], 1, "{created}");
  let sub = created["result"]["subscription"].as_str().unwrap().to_string();
  assert_eq!(created["result"]["snapshot"]["username"], "driver", "{created}");
  let cancelled = call(&mut authed, 11, "subscription.cancel", json!({"subscription": sub})).await;
  assert_eq!(cancelled["result"], json!({}), "{cancelled}");
  let fresh = server_token_again(&world).await;
  let mut plain = connect(world.http, None).await;
  let greeted = hello(&mut plain, Some(&fresh)).await;
  assert_eq!(greeted["result"]["api_version"], 1);
  let me = call(&mut plain, 2, "me.get", json!({})).await;
  assert_eq!(me["result"]["username"], "driver", "{me}");
  let again = world.server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let rebound = call(&mut plain, 3, "session.reauth", json!({"token": again.expose()})).await;
  assert_eq!(rebound["result"], json!({}), "{rebound}");
  world.server.handle.auth().revoke_jti(&jwt_jti(again.expose()));
  let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "socket stayed open after revocation");
    let message = timeout(Duration::from_secs(35), plain.next()).await.expect("time").expect("stream").expect("frame");
    if let Message::Close(Some(frame)) = message
      {
      assert_eq!(u16::from(frame.code), 4401, "{frame:?}");
      break;
      }
    }
  finish(world).await;
  }

/// A fresh bearer token for the driver, after a re-authentication.
async fn server_token_again(world: &World) -> String
  {
  world.server.handle.auth().issue_jwt("driver", "read").expect("jwt").expose().to_string()
  }

#[tokio::test]
async fn metrics_follow_the_module_and_match_a_fresh_snapshot()
  {
  let world = world().await;
  let mut module = module(world.mp).await;
  let mut socket = connect(world.http, Some(&world.token)).await;
  hello(&mut socket, None).await;
  let created = call(&mut socket, 2, "subscription.create", json!(
    {
    "method": "vehicle.metrics.list",
    "params": {"vehicle_id": "DEMO"},
    "credit": 1,
    "min_interval_ms": 50,
    })).await;
  let sub = created["result"]["subscription"].as_str().unwrap().to_string();
  let mut snapshot = created["result"]["snapshot"].clone();
  let apps = call(&mut socket, 3, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
  let interfaces: Vec<&str> = apps["result"]["items"].as_array().unwrap().iter().filter_map(|item| item["interface"].as_str()).collect();
  assert!(interfaces.contains(&"ws-v2"), "{apps}");
  module.discard();
  module.say(b'S', b"80,M,240,10,charging").await;
  let first = wait_update(&mut socket, &sub).await;
  assert_eq!(first["params"]["version"], 2, "{first}");
  snapshot = apply_list(&snapshot, first["params"]["changes"].as_array().unwrap());
  module.say(b'S', b"70,M,240,10,charging").await;
  let early = timeout(Duration::from_millis(400), next_json(&mut socket)).await;
  if let Ok(value) = early
    {
    assert!(value["method"] != "subscription.update" || value["params"]["subscription"] != sub, "update while out of credit: {value}");
    }
  send_text(&mut socket, &json!({"jsonrpc": "2.0", "method": "subscription.ack", "params": {"subscription": sub, "version": 2}}).to_string()).await;
  let second = wait_update(&mut socket, &sub).await;
  assert_eq!(second["params"]["version"], 3, "{second}");
  snapshot = apply_list(&snapshot, second["params"]["changes"].as_array().unwrap());
  let fresh = call(&mut socket, 4, "vehicle.metrics.list", json!({"vehicle_id": "DEMO"})).await;
  assert_eq!(snapshot, fresh["result"], "applied {snapshot} fresh {}", fresh["result"]);
  assert!(snapshot["items"].as_array().unwrap().iter().any(|item| item["name"] == "v.b.soc" && item["value"] == "70"), "{snapshot}");
  finish(world).await;
  }

/// The next `subscription.update` of `sub`, skipping other frames.
async fn wait_update(socket: &mut Sock, sub: &str) -> Value
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "no update for {sub}");
    let value = next_json(socket).await;
    if value["method"] == "subscription.update" && value["params"]["subscription"] == sub
      {
      return value;
      }
    }
  }

#[tokio::test]
async fn command_monitor_ends_when_the_module_answers()
  {
  let world = world().await;
  let mut module = module(world.mp).await;
  let mut socket = connect(world.http, Some(&world.token)).await;
  hello(&mut socket, None).await;
  let (tx, rx) = tokio::sync::oneshot::channel();
  let reply = tokio::spawn(async move
    {
    let payload = module.until(b'C').await;
    module.say(b'c', b"7,0,ovmsx").await;
    let _ = tx.send(payload);
    });
  let created = call(&mut socket, 2, "vehicle.commands.create", json!(
    {
    "vehicle_id": "DEMO",
    "monitor": true,
    "body": {"code": 7, "params": "stat"},
    })).await;
  assert!(created.get("result").is_some(), "{created}");
  let sub = created["result"]["monitor"]["subscription"].as_str().expect("monitor").to_string();
  assert_eq!(created["result"]["monitor"]["version"], 1, "{created}");
  assert_eq!(created["result"]["state"], "pending", "{created}");
  let sent = rx.await.expect("module");
  assert_eq!(sent, "7,stat");
  reply.await.expect("reply");
  let update = wait_update(&mut socket, &sub).await;
  assert_eq!(update["params"]["version"], 2, "{update}");
  let ended = wait_end(&mut socket, &sub).await;
  assert_eq!(ended["params"]["reason"], "completed", "{ended}");
  let id = created["result"]["id"].as_str().unwrap();
  let got = call(&mut socket, 3, "vehicle.command.get", json!({"vehicle_id": "DEMO", "command_id": id})).await;
  assert_eq!(got["result"]["state"], "completed", "{got}");
  assert_eq!(got["result"]["output"], "ovmsx", "{got}");
  finish(world).await;
  }

/// SPEC §33.8: the named form over the WebSocket, with its monitor. The
/// server turns the name into a code command; the answer and the stored
/// command show the code and the parameters, never the name.
#[tokio::test]
async fn named_command_over_websocket_with_monitor()
  {
  let world = world().await;
  let mut module = module(world.mp).await;
  let mut socket = connect(world.http, Some(&world.token)).await;
  hello(&mut socket, None).await;
  let (tx, rx) = tokio::sync::oneshot::channel();
  let reply = tokio::spawn(async move
    {
    let payload = module.until(b'C').await;
    module.say(b'c', b"15,0,ok").await;
    let _ = tx.send(payload);
    });
  let created = call(&mut socket, 2, "vehicle.commands.create", json!(
    {
    "vehicle_id": "DEMO",
    "monitor": true,
    "body": {"name": "set_charge_current", "args": {"amps": 20}},
    })).await;
  assert!(created.get("result").is_some(), "{created}");
  let result = &created["result"];
  assert_eq!(result["code"], 15, "{created}");
  assert_eq!(result["params"], "20", "{created}");
  assert!(result.get("name").is_none(), "{created}");
  let sub = result["monitor"]["subscription"].as_str().expect("monitor").to_string();
  assert_eq!(result["monitor"]["version"], 1, "{created}");
  assert_eq!(result["state"], "pending", "{created}");
  let sent = rx.await.expect("module");
  assert_eq!(sent, "15,20");
  reply.await.expect("reply");
  let update = wait_update(&mut socket, &sub).await;
  assert_eq!(update["params"]["version"], 2, "{update}");
  let ended = wait_end(&mut socket, &sub).await;
  assert_eq!(ended["params"]["reason"], "completed", "{ended}");
  finish(world).await;
  }

/// The next `subscription.end` of `sub`, skipping other frames.
async fn wait_end(socket: &mut Sock, sub: &str) -> Value
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "no end for {sub}");
    let value = next_json(socket).await;
    if value["method"] == "subscription.end" && value["params"]["subscription"] == sub
      {
      return value;
      }
    }
  }

#[tokio::test]
async fn cookie_slides_once_a_day_and_password_change_keeps_the_api_key()
  {
  let world = world().await;
  let login = http(world.http, "POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json", &json!({"username": "driver", "password": ACCOUNT_PW, "session": true}).to_string()).await;
  assert_eq!(status_of(&login), 200, "{login}");
  let cookie = cookie_of(&login);
  let other = http(world.http, "POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json", &json!({"username": "driver", "password": ACCOUNT_PW, "session": true}).to_string()).await;
  let other_cookie = cookie_of(&other);
  let user = world.server.handle.kernel().registry().user("driver").expect("user");
  let (_id, key) = world.server.handle.auth().create_api_key(user.id, "phone", &["read".to_string()]).await.expect("key");
  let quiet = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&quiet), 200, "{quiet}");
  assert!(!quiet.to_ascii_lowercase().contains("set-cookie"), "{quiet}");
  age_sessions(&world).await;
  let slid = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&slid), 200, "{slid}");
  assert!(slid.contains(&format!("ovms_session={cookie}")), "{slid}");
  assert!(slid.to_ascii_lowercase().contains("max-age=2592000"), "{slid}");
  let mut doomed = connect_cookie(world.http, &other_cookie).await;
  hello(&mut doomed, None).await;
  let changed = http(world.http, &format!("PUT /api/v2/me/password HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nContent-Type: application/json\r\nCookie: ovms_session={cookie}"), &json!({"current_password": ACCOUNT_PW, "new_password": "driver-pass-2"}).to_string()).await;
  assert_eq!(status_of(&changed), 204, "{changed}");
  let kept = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&kept), 200, "{kept}");
  let dropped = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={other_cookie}"), "").await;
  assert_eq!(status_of(&dropped), 401, "{dropped}");
  let keyed = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", key.expose()), "").await;
  assert_eq!(status_of(&keyed), 200, "{keyed}");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "cookie socket stayed open");
    let message = timeout(Duration::from_secs(35), doomed.next()).await.expect("time").expect("stream").expect("frame");
    if let Message::Close(Some(frame)) = message
      {
      assert_eq!(u16::from(frame.code), 4401, "{frame:?}");
      break;
      }
    }
  finish(world).await;
  }

/// A v2 WebSocket upgrade authenticated by the session cookie.
async fn connect_cookie(addr: SocketAddr, cookie: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Cookie", format!("ovms_session={cookie}").parse().unwrap());
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  socket
  }

/// Backdates every session row in the store by two days.
async fn age_session(dir: &std::path::Path)
  {
  let path = dir.join("ovms.db");
  let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&path).busy_timeout(Duration::from_secs(5));
  let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(options).await.expect("sqlite");
  sqlx::query("UPDATE sessions SET created_at = created_at - 172800000, last_used_at = created_at - 172800000").execute(&pool).await.expect("age");
  pool.close().await;
  }

/// Ages the sessions in the store and drops the in-memory session cache
/// (SPEC §9.2, E1), so the backdated rows are seen on the next request.
async fn age_sessions(lab: &World)
  {
  age_session(&lab.dir).await;
  lab.server.handle.auth().forget_cached_sessions();
  }

#[tokio::test]
async fn offline_command_is_listed_after_restart()
  {
  let dir = scratch("audit");
  let mut config = config(&dir);
  let server = test_start(config.clone()).await.expect("start");
  let addr = server.bound.http.expect("http");
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let bearer = token.expose();
  let refused = http(addr, &format!("POST /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {bearer}"), &json!({"text": "stat"}).to_string()).await;
  assert_eq!(status_of(&refused), 409, "{refused}");
  let listed = http(addr, &format!("GET /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {bearer}"), "").await;
  assert_eq!(status_of(&listed), 200, "{listed}");
  assert!(listed.contains("\"state\":\"failed\""), "{listed}");
  assert!(listed.contains("offline"), "{listed}");
  let id = listed.split("\"id\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();
  assert_eq!(server.stop().await, 0);
  config.v2.listen = "127.0.0.1:0".to_string();
  let server = test_start(config).await.expect("restart");
  let addr = server.bound.http.expect("http");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let listed = http(addr, &format!("GET /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", token.expose()), "").await;
  assert!(listed.contains(&id), "{listed}");
  assert!(listed.contains("\"state\":\"failed\""), "{listed}");
  let one = http(addr, &format!("GET /api/v2/vehicles/DEMO/commands/{id} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", token.expose()), "").await;
  assert_eq!(status_of(&one), 200, "{one}");
  assert!(one.contains(&id), "{one}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn hello_without_a_credential_closes()
  {
  let world = world().await;
  let mut socket = connect(world.http, None).await;
  send_text(&mut socket, &rpc(json!(1), "session.hello", json!({"api_version": 1}))).await;
  let reply = next_json(&mut socket).await;
  assert_eq!(reply["error"]["code"], -32000, "{reply}");
  let frame = timeout(Duration::from_secs(2), socket.next()).await.expect("time").expect("stream").expect("frame");
  match frame
    {
    Message::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 4401, "{frame:?}"),
    other => panic!("expected close, got {other:?}"),
    }
  finish(world).await;
  }

/// SPEC §9.2 (REST and WS share the handler): `me.totp.setup`,
/// `me.totp.confirm` and `me.passkeys.create` need a recent re-authentication
/// over the WebSocket too. A fresh access token passes the gate; a token
/// whose `auth_time` is older than the window answers 403 `reauth_required`.
#[tokio::test]
async fn totp_setup_confirm_and_passkey_create_need_recent_reauth_ws()
  {
  let world = world().await;
  // The normal path: a fresh access token carries a current `auth_time`.
  let fresh = world.server.handle.auth().issue_jwt_for("driver", "read", None, Some(unix_ms() / 1000)).expect("fresh token").expose().to_string();
  let mut socket = connect(world.http, Some(&fresh)).await;
  hello(&mut socket, None).await;
  let reply = call(&mut socket, 1, "me.totp.setup", json!({})).await;
  assert!(reply.get("result").is_some(), "the fresh session enrols: {reply}");
  // The passkey gate: passkeys are off in this lab, so getting past the
  // re-authentication gate shows as the feature answer, never reauth_required.
  let reply = call(&mut socket, 2, "me.passkeys.create", json!({"body": {}})).await;
  assert_eq!(reply["error"]["data"]["status"], 404, "past the re-auth gate: {reply}");
  assert_eq!(reply["error"]["data"]["problem"]["code"], "feature_disabled", "{reply}");
  // The aged token: all three refuse with 403 `reauth_required`.
  let aged = world.server.handle.auth().issue_jwt_for("driver", "read", None, Some(unix_ms() / 1000 - 601)).expect("aged token").expose().to_string();
  let mut old = connect(world.http, Some(&aged)).await;
  hello(&mut old, None).await;
  for (id, method) in [(3, "me.totp.setup"), (4, "me.totp.confirm"), (5, "me.passkeys.create")]
    {
    let reply = call(&mut old, id, method, json!({"body": {}})).await;
    assert_eq!(reply["error"]["data"]["status"], 403, "{method}: {reply}");
    assert_eq!(reply["error"]["data"]["problem"]["code"], "reauth_required", "{method}: {reply}");
    }
  finish(world).await;
  }

#[tokio::test]
async fn websocket_accepts_an_integer_limit()
  {
  let world = world().await;
  let mut socket = connect(world.http, Some(&world.token)).await;
  hello(&mut socket, None).await;
  let reply = call(&mut socket, 2, "vehicles.list", json!({"limit": 1})).await;
  assert!(reply.get("result").is_some(), "{reply}");
  assert!(reply["result"]["items"].as_array().unwrap().len() <= 1, "{reply}");
  finish(world).await;
  }

#[tokio::test]
async fn demotion_strips_admin_on_the_socket()
  {
  let dir = scratch("demote");
  let server = test_start(config(&dir)).await.expect("start");
  let http_addr = server.bound.http.expect("http");
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "boss".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  let (_id, secret) = server.handle.auth().create_api_key(user.id, "admin", &["admin".to_string(), "read".to_string()]).await.expect("key");
  let token = secret.expose().to_string();
  let mut socket = connect(http_addr, Some(&token)).await;
  hello(&mut socket, None).await;
  let listed = call(&mut socket, 2, "users.list", json!({})).await;
  assert!(listed.get("result").is_some(), "{listed}");
  server.handle.kernel().registry().update_user(user.id, &UserUpdate
    {
    email: None,
    email_verified: false,
    email_proven: None,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: None,
    }).await.expect("demote");
  let again = call(&mut socket, 3, "users.list", json!({})).await;
  assert_eq!(again["error"]["data"]["status"], 403, "{again}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn monitor_of_a_finished_command_returns_the_final_state()
  {
  let dir = scratch("monitor");
  let mut cfg = config(&dir);
  cfg.democar.enabled = true;
  let server = test_start(cfg).await.expect("start");
  let http = server.bound.http.expect("http");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  loop
    {
    if server.handle.kernel().registry().vehicle("DEMO").is_some()
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "demo car did not register");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "boss".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let token = server.handle.auth().issue_jwt("boss", "admin").expect("jwt");
  let mut socket = connect(http, Some(token.expose())).await;
  hello(&mut socket, None).await;
  let reply = call(&mut socket, 2, "vehicle.commands.create", json!({"vehicle_id": "DEMO", "monitor": true, "body": {"text": "stat"}})).await;
  let result = &reply["result"];
  assert!(reply.get("error").is_none(), "{reply}");
  let state = result["state"].as_str().unwrap_or("");
  if result.get("monitor").is_none()
    {
    assert_ne!(state, "pending", "{reply}");
    assert!(result["output"].as_str().unwrap_or("").contains("SOC"), "{reply}");
    }
  else
    {
    assert!(result["monitor"]["subscription"].as_str().is_some(), "{reply}");
    let id = result["id"].as_str().expect("command id");
    let parsed = uuid::Uuid::parse_str(id).expect("uuid");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop
      {
      let view = server.handle.kernel().commands().load(parsed).await.expect("load").expect("command");
      if view.state != ovms_core::CommandState::Pending
        {
        assert_eq!(view.state, ovms_core::CommandState::Completed, "{view:?}");
        break;
        }
      assert!(tokio::time::Instant::now() < deadline, "command stayed pending");
      tokio::time::sleep(Duration::from_millis(20)).await;
      }
    }
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn disabled_demo_is_hidden_like_any_other_vehicle()
  {
  let dir = scratch("demo-off");
  let mut cfg = config(&dir);
  cfg.democar.enabled = true;
  cfg.democar.public = true;
  let server = test_start(cfg).await.expect("start");
  let http_addr = server.bound.http.expect("http");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  loop
    {
    if server.handle.kernel().registry().vehicle("DEMO").is_some()
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "demo car did not register");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let owner = server.handle.kernel().registry().user("demo").expect("owner");
  let patch = UserUpdate
    {
    email: None,
    email_verified: false,
    email_proven: None,
    password_hash: None,
    must_change_password: false,
    disabled: true,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: None,
    };
  // The retention sweep can still hold the sqlite writer for a moment after
  // listen returns. A fresh connection's journal pragma does not wait on that.
  let mut disable = server.handle.kernel().registry().update_user(owner.id, &patch).await;
  for _ in 0..40
    {
    if disable.is_ok() || !format!("{disable:?}").contains("database is locked")
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    disable = server.handle.kernel().registry().update_user(owner.id, &patch).await;
    }
  disable.expect("disable");
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "viewer".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("viewer");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let token = server.handle.auth().issue_jwt("viewer", "read").expect("jwt");
  let response = http(http_addr, &format!("GET /api/v2/vehicles/DEMO HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", token.expose()), "").await;
  assert_eq!(status_of(&response), 404, "{response}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn metrics_subscription_snapshot_is_not_paged()
  {
  let world = world().await;
  for index in 0..150
    {
    let name = format!("z.a.{index:03}");
    let path = ovms_core::metric_name_to_path(&name).expect("path");
    world.server.handle.kernel().apply(ovms_core::Change::Metric
      {
      username: "driver".to_string(),
      vehicle: "DEMO".to_string(),
      path,
      value: index.to_string(),
      source: ovms_core::Source::Server,
      updated: unix_ms(),
      }).expect("metric");
    }
  let mut socket = connect(world.http, Some(&world.token)).await;
  hello(&mut socket, None).await;
  let created = call(&mut socket, 2, "subscription.create", json!(
    {
    "method": "vehicle.metrics.list",
    "params": {"vehicle_id": "DEMO"},
    "credit": 4,
    "min_interval_ms": 50,
    })).await;
  let items = created["result"]["snapshot"]["items"].as_array().expect("items");
  assert_eq!(items.len(), 150, "snapshot was paged: {created}");
  assert!(created["result"]["snapshot"]["next_cursor"].is_null(), "{created}");
  assert!(items.iter().any(|item| item["name"] == "z.a.149"), "a name past the old page is missing");
  let sub = created["result"]["subscription"].as_str().unwrap().to_string();
  let path = ovms_core::metric_name_to_path("z.a.149").expect("path");
  world.server.handle.kernel().apply(ovms_core::Change::Metric
    {
    username: "driver".to_string(),
    vehicle: "DEMO".to_string(),
    path,
    value: "changed".to_string(),
    source: ovms_core::Source::Server,
    updated: unix_ms(),
    }).expect("change");
  let update = wait_update(&mut socket, &sub).await;
  assert!(update.to_string().contains("changed"), "{update}");
  finish(world).await;
  }

#[tokio::test]
async fn vehicle_move_ends_old_owner_subscriptions()
  {
  let dir = scratch("move");
  let mut cfg = config(&dir);
  cfg.mqtt.listen = "127.0.0.1:0".to_string();
  let server = test_start(cfg).await.expect("start");
  let http_addr = server.bound.http.expect("http");
  let mp_addr = server.bound.mp.expect("mp");
  let mqtt_addr = server.bound.mqtt.expect("mqtt");
  let driver = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("driver");
  server.handle.auth().set_password(&driver, ACCOUNT_PW, None, 0).await.expect("password");
  let bob = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "bob".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("bob");
  let _ = bob;
  server.handle.kernel().registry().create_user(&NewUser
    {
    username: "root".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: driver.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let admin = server.handle.auth().issue_jwt("root", "write").expect("admin jwt");

  let mut socket = connect(http_addr, Some(token.expose())).await;
  hello(&mut socket, None).await;
  let created = call(&mut socket, 2, "subscription.create", json!({"method": "vehicle.get", "params": {"vehicle_id": "DEMO"}})).await;
  assert!(created.get("result").is_some(), "{created}");
  let sub = created["result"]["subscription"].as_str().unwrap().to_string();

  let mut app = TcpStream::connect(mp_addr).await.expect("mp");
  app.write_all(format!("MP-A 1 driver {ACCOUNT_PW} DEMO\r\n").as_bytes()).await.expect("mp write");
  let mut line = [0u8; 64];
  let n = timeout(Duration::from_secs(2), app.read(&mut line)).await.expect("mp time").expect("mp read");
  assert!(n > 0, "mp app did not answer");

  let mut module = TcpStream::connect(mqtt_addr).await.expect("mqtt");
  module.write_all(&mqtt_connect("phone", "driver", ACCOUNT_PW)).await.expect("connect");
  let mut ack = [0u8; 4];
  timeout(Duration::from_secs(2), module.read_exact(&mut ack)).await.expect("connack time").expect("connack");
  assert_eq!(ack[0], 0x20, "connack {ack:?}");
  assert_eq!(ack[3], 0x00, "connack {ack:?}");
  module.write_all(&mqtt_subscribe("ovms/driver/DEMO/#")).await.expect("subscribe");
  let mut suback = [0u8; 5];
  timeout(Duration::from_secs(2), module.read_exact(&mut suback)).await.expect("suback time").expect("suback");

  let body = json!({"username": "bob"}).to_string();
  let head = format!("PATCH /api/v2/vehicles/DEMO HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Type: application/merge-patch+json", admin.expose());
  let started = tokio::time::Instant::now();
  let response = http(http_addr, &head, &body).await;
  assert_eq!(status_of(&response), 200, "{response}");
  let ended = wait_end(&mut socket, &sub).await;
  assert!(started.elapsed() < Duration::from_secs(1), "subscription.end took {:?}", started.elapsed());
  assert_eq!(ended["params"]["reason"], "unavailable", "{ended}");

  let mqtt_gone = timeout(Duration::from_secs(1), async
    {
    let mut buf = [0u8; 8];
    loop
      {
      match module.read(&mut buf).await
        {
        Ok(0) | Err(_) => break,
        Ok(_) => continue,
        }
      }
    }).await;
  assert!(mqtt_gone.is_ok(), "the old owner's MQTT session stayed up");
  let mp_gone = timeout(Duration::from_secs(1), async
    {
    let mut buf = [0u8; 8];
    loop
      {
      match app.read(&mut buf).await
        {
        Ok(0) | Err(_) => break,
        Ok(_) => continue,
        }
      }
    }).await;
  assert!(mp_gone.is_ok(), "the old owner's MP app session stayed up");

  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The length-prefixed UTF-8 string of the MQTT wire format.
fn mqtt_str(text: &str) -> Vec<u8>
  {
  let bytes = text.as_bytes();
  let mut out = vec![(bytes.len() >> 8) as u8, (bytes.len() & 0xff) as u8];
  out.extend_from_slice(bytes);
  out
  }

/// One MQTT packet; the body length fits one length byte here.
fn mqtt_packet(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind, body.len() as u8];
  out.extend_from_slice(body);
  out
  }

/// An MQTT CONNECT packet with user and password.
fn mqtt_connect(id: &str, user: &str, pass: &str) -> Vec<u8>
  {
  let mut body = mqtt_str("MQTT");
  body.push(4);
  body.push(0xc2);
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend(mqtt_str(id));
  body.extend(mqtt_str(user));
  body.extend(mqtt_str(pass));
  mqtt_packet(0x10, &body)
  }

/// An MQTT SUBSCRIBE packet for one topic, QoS 0.
fn mqtt_subscribe(topic: &str) -> Vec<u8>
  {
  let mut body = vec![0x00, 0x01];
  body.extend(mqtt_str(topic));
  body.push(0);
  mqtt_packet(0x82, &body)
  }

/// SPEC (device checkpoint 7c9da30, §8.4): the `Origin` of an upgrade may be
/// the origin of `http.public_url` or the request's own scheme and Host,
/// compared without regard to case. Any other origin is refused.
#[tokio::test]
async fn ws_origin_accepts_own_host_and_public_url()
  {
  let dir = scratch("origin");
  let mut config = config(&dir);
  config.http.public_url = "https://ovms.test".to_string();
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt").expose().to_string();

  // The request's own origin is accepted even though `public_url` is set.
  let own = format!("http://{http}");
  let socket = connect_origin(http, Some(&token), &own).await;
  drop(socket);
  // The public_url origin is accepted, in any case.
  let public = connect_origin(http, Some(&token), "HTTPS://OVMS.TEST").await;
  drop(public);
  // A foreign origin is refused with 403 before the upgrade.
  let refused = connect_origin(http, Some(&token), "https://evil.example").await;
  assert!(refused.is_err(), "a foreign origin must not upgrade");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// An upgrade with a set `Origin`; the error carries the refused answer.
async fn connect_origin(addr: SocketAddr, token: Option<&str>, origin: &str) -> Result<Sock, tokio_tungstenite::tungstenite::Error>
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Origin", origin.parse().unwrap());
  if let Some(token) = token
    {
    request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
    }
  let (socket, response) = connect_async(request).await?;
  assert_eq!(response.status(), 101);
  Ok(socket)
  }

/// SPEC §25 decision 20: `?client=web` makes the socket a `web` peer —
/// `client_name` `OVMS web UI`, the server version, the `User-Agent` kept —
/// still counted as an app connection; `current` marks the caller's own row;
/// and the peer leaves the app list at once when the socket closes.
#[tokio::test]
async fn ws_close_removes_app_peer_at_once()
  {
  let world = world().await;
  // The browser socket: `?client=web`, with a User-Agent to read.
  let mut browser = connect_query(world.http, Some(&world.token), "client=web", "Mozilla/5.0 (Macintosh) Safari/605.1.15").await;
  hello(&mut browser, None).await;
  // The vehicle page's live metric stream makes the socket an app peer.
  let created = call(&mut browser, 1, "subscription.create", json!(
    {
    "method": "vehicle.metrics.list",
    "params": {"vehicle_id": "DEMO"},
    "credit": 4,
    "min_interval_ms": 50,
    })).await;
  assert!(created["result"].is_object(), "{created}");
  let listed = call(&mut browser, 2, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
  let rows = listed["result"]["items"].as_array().expect("items").clone();
  assert_eq!(rows.len(), 1, "{listed}");
  assert_eq!(rows[0]["kind"], "web", "{rows:?}");
  assert_eq!(rows[0]["client_name"], "OVMS web UI", "{rows:?}");
  assert_eq!(rows[0]["current"], true, "{rows:?}");
  assert!(rows[0]["user_agent"].as_str().is_some_and(|agent| agent.contains("Safari")), "{rows:?}");
  assert!(rows[0]["address"].as_str().is_some_and(|value| !value.is_empty()), "{rows:?}");
  // A second socket sees the same peer, without `current`.
  let mut watcher = connect(world.http, Some(&world.token)).await;
  hello(&mut watcher, None).await;
  let seen = call(&mut watcher, 3, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
  let seen_rows = seen["result"]["items"].as_array().expect("items").clone();
  assert_eq!(seen_rows.len(), 1, "{seen}");
  assert!(seen_rows[0].get("current").is_none(), "{seen}");

  // The browser goes away: the peer leaves the app list at once.
  drop(browser);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let seen = call(&mut watcher, 4, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
    if seen["result"]["items"].as_array().is_some_and(|items| items.is_empty())
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "the closed socket's peer lingers: {seen}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  finish(world).await;
  }

/// SPEC §7.2 (owner, 2026-12-19): only the vehicle page's live streams make
/// a socket an app peer. A vehicle list or a single-row subscription does
/// not, and cancelling the stream removes the peer at once, so a module
/// stops seeing the browser as soon as its page is left.
#[tokio::test]
async fn only_the_vehicle_page_stream_is_an_app_peer()
  {
  let world = world().await;
  let mut browser = connect_query(world.http, Some(&world.token), "client=web", "Mozilla/5.0 (Macintosh) Safari/605.1.15").await;
  hello(&mut browser, None).await;
  let mut watcher = connect(world.http, Some(&world.token)).await;
  hello(&mut watcher, None).await;
  let mut next: i64 = 10;
  let mut peers = |count: usize, why: &'static str| -> (i64, usize, &'static str)
    {
    next += 1;
    (next, count, why)
    };
  for (id, method, params) in [(1, "vehicles.list", json!({})), (4, "vehicle.get", json!({"vehicle_id": "DEMO"}))]
    {
    let created = call(&mut browser, id, "subscription.create", json!({"method": method, "params": params, "credit": 4, "min_interval_ms": 50})).await;
    assert!(created["result"].is_object(), "{created}");
    }
  let (id, count, why) = peers(0, "a list or row subscription is not an app peer");
  let seen = call(&mut watcher, id, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
  assert_eq!(seen["result"]["items"].as_array().map(Vec::len), Some(count), "{why}: {seen}");
  let created = call(&mut browser, 2, "subscription.create", json!({"method": "vehicle.metrics.list", "params": {"vehicle_id": "DEMO"}, "credit": 4, "min_interval_ms": 50})).await;
  let sub = created["result"]["subscription"].as_str().expect("subscription").to_string();
  let (id, count, why) = peers(1, "the metric stream is an app peer");
  let seen = call(&mut watcher, id, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
  assert_eq!(seen["result"]["items"].as_array().map(Vec::len), Some(count), "{why}: {seen}");
  // Leaving the page cancels the stream: the peer goes at once, while the
  // list subscription stays open.
  let cancel = call(&mut browser, 3, "subscription.cancel", json!({"subscription": sub})).await;
  assert!(cancel.get("error").is_none(), "{cancel}");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let (id, _, _) = peers(0, "");
    let seen = call(&mut watcher, id, "vehicle.apps.list", json!({"vehicle_id": "DEMO"})).await;
    if seen["result"]["items"].as_array().is_some_and(|items| items.is_empty())
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "the peer outlives its stream: {seen}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  finish(world).await;
  }

/// An upgrade with a query string and a `User-Agent`, as the web UI sends.
async fn connect_query(addr: SocketAddr, token: Option<&str>, query: &str, agent: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws?{query}");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("User-Agent", agent.parse().unwrap());
  if let Some(token) = token
    {
    request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
    }
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  socket
  }

/// SPEC §8.4, decision D22: a vehicle-scoped subscription ends when the
/// caller loses access, and nothing follows the end. The normal path first:
/// the grantee subscribes and receives the snapshot. Then the grant is
/// revoked and the subscription ends with `unavailable`.
#[tokio::test]
async fn subscription_ends_after_access_lost_without_notice()
  {
  // The access sweep runs on the ping tick; a short interval makes the test
  // see the end without waiting the default 30 seconds.
  ovms_http::set_access_recheck_seconds(1);
  let world = world().await;
  let kernel = world.server.handle.kernel();
  let registry = kernel.registry();
  let owner = registry.user("driver").expect("owner");
  let guest = registry.create_user(&NewUser
    {
    username: "guest".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("guest");
  let grant = registry.create_grant(&ovms_store::NewGrant
    {
    id: "g-d22".to_string(),
    vehicle_key: "demo".to_string(),
    grantee_id: guest.id,
    perms: "read".to_string(),
    created_by: Some(owner.id),
    created_at: unix_ms(),
    expires_at: unix_ms() + 3_600_000,
    ticket_id: None,
    note: None,
    }).await.expect("grant");
  let token = world.server.handle.auth().issue_jwt("guest", "read").expect("jwt");
  let mut socket = connect(world.http, Some(token.expose())).await;
  hello(&mut socket, None).await;
  // The normal path: the grant lets the subscription open. The snapshot rides
  // in the reply.
  let opened = call(&mut socket, 1, "subscription.create", json!({"method": "vehicle.metrics.list", "params": {"vehicle_id": "DEMO"}})).await;
  assert!(opened.get("error").is_none(), "the grant lets the subscription open: {opened}");
  assert!(opened["result"]["snapshot"].is_object(), "the snapshot arrives: {opened}");
  // The grant is revoked. The subscription ends, and nothing follows.
  registry.revoke_grant(&grant.id, Some(owner.id), unix_ms()).await.expect("revoke");
  let ended = next_json(&mut socket).await;
  assert_eq!(ended["method"], "subscription.end", "the lost grant ends the subscription: {ended}");
  assert_eq!(ended["params"]["reason"], "unavailable", "the reason is unavailable: {ended}");
  let after = timeout(Duration::from_millis(600), next_json(&mut socket)).await;
  assert!(after.is_err(), "nothing follows the end: {after:?}");
  }

/// SPEC §8.4, decision D22: removing the admin flag ends a foreign
/// subscription the same way a grant revocation does. The normal path first:
/// the admin subscribes to a vehicle they do not own and the snapshot
/// arrives. Then the flag is removed and the subscription ends.
#[tokio::test]
async fn admin_demotion_ends_foreign_subscriptions()
  {
  ovms_http::set_access_recheck_seconds(1);
  let world = world().await;
  let kernel = world.server.handle.kernel();
  let registry = kernel.registry();
  let admin = registry.create_user(&NewUser
    {
    username: "root".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  let token = world.server.handle.auth().issue_jwt("root", "read").expect("jwt");
  let mut socket = connect(world.http, Some(token.expose())).await;
  hello(&mut socket, None).await;
  // The normal path: an admin may subscribe to a vehicle they do not own.
  let opened = call(&mut socket, 1, "subscription.create", json!({"method": "vehicle.metrics.list", "params": {"vehicle_id": "DEMO"}})).await;
  assert!(opened.get("error").is_none(), "an admin may subscribe to a foreign vehicle: {opened}");
  assert!(opened["result"]["snapshot"].is_object(), "the snapshot arrives: {opened}");
  // The admin flag is removed. The foreign subscription ends.
  let row = registry.store().get_user(admin.id).await.expect("row");
  registry.update_user(admin.id, &UserUpdate
    {
    email: row.email.clone(),
    email_verified: row.email_verified,
    email_proven: None,
    password_hash: row.password_hash.clone(),
    must_change_password: row.must_change_password,
    disabled: row.disabled,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: row.last_login_at,
    }).await.expect("demote");
  let ended = next_json(&mut socket).await;
  assert_eq!(ended["method"], "subscription.end", "losing the admin flag ends the foreign subscription: {ended}");
  assert_eq!(ended["params"]["reason"], "unavailable", "the reason is unavailable: {ended}");
  }

/// SPEC §33.9: over the WebSocket the `me.appdata.set` dispatch takes the
/// PUT route's cap — `appdata_bytes` plus 1 KiB — in place of the generic
/// 64 KiB body cap of section 14, so a full-size document goes through.
/// The delete ends the version line: a new document of the same key starts
/// at version 1 again.
#[tokio::test]
async fn appdata_websocket_takes_a_full_size_document()
  {
  let world = world().await;
  // A token session, as the store is sign-in sessions only (SPEC §33.9).
  let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json";
  let response = http(world.http, head, &json!({"username": "driver", "password": ACCOUNT_PW}).to_string()).await;
  assert_eq!(status_of(&response), 200, "{response}");
  let pair: Value = serde_json::from_str(response.split("\r\n\r\n").nth(1).expect("login body")).expect("token pair");
  let token = pair["access_token"].as_str().expect("access token").to_string();
  let mut socket = connect(world.http, Some(&token)).await;
  hello(&mut socket, None).await;
  // The serialised `data` is exactly `appdata_bytes` (65,536): the body is
  // over the generic 64 KiB cap, and under `appdata_bytes` plus 1 KiB.
  let data = "x".repeat(65_534);
  let created = call(&mut socket, 2, "me.appdata.set", json!({"key": "panels", "body": {"version": 0, "data": data}})).await;
  assert!(created.get("error").is_none(), "a full-size document is taken: {created}");
  assert_eq!(created["result"]["version"], 1, "{created}");
  // The document is stored in full.
  let got = call(&mut socket, 3, "me.appdata.get", json!({"key": "panels"})).await;
  assert_eq!(got["result"]["data"].as_str().map(str::len), Some(65_534), "{got}");
  // The delete ends the version line: the remembered version is dead, and
  // a new document of the same key starts at version 1 again.
  let deleted = call(&mut socket, 4, "me.appdata.delete", json!({"key": "panels"})).await;
  assert!(deleted.get("error").is_none(), "{deleted}");
  let remembered = call(&mut socket, 5, "me.appdata.set", json!({"key": "panels", "body": {"version": 1, "data": "small"}})).await;
  assert_eq!(remembered["error"]["data"]["problem"]["code"], "appdata_conflict", "a remembered version is refused: {remembered}");
  let fresh = call(&mut socket, 6, "me.appdata.set", json!({"key": "panels", "body": {"version": 0, "data": "small"}})).await;
  assert!(fresh.get("error").is_none(), "version 0 creates again: {fresh}");
  assert_eq!(fresh["result"]["version"], 1, "{fresh}");
  finish(world).await;
  }
