// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Vehicle passwords the owner can set and see. SPEC §8.4, §9.1, §9.2, §16
//! (round A9): `vehicles.create` takes an optional `password` and always
//! answers with `vehicle_password`; `vehicle.password.set` replaces it and
//! closes the module sessions; reveal and regenerate are the owner's or an
//! admin's; no vehicle other than `DEMO` is ever owned by the demo-car owner.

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
use tokio::time::
  {
  timeout,
  timeout_at,
  Instant,
  };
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
  };
use ovms_v2::digest_b64;

const ACCOUNT_PW: &str = "driver-pass-1";
const ADMIN_PW: &str = "admin-pass-01";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  admin: String,
  driver: String,
  }

/// A fresh temporary directory for one server's data, labelled by the test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-vehpw-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP and MP config with the limits raised.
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
  config.limits.per_address_per_second = 1000;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.ws_ping_seconds = 30;
  config.limits.ws_idle_seconds = 30;
  config
  }

/// A user with the given password; `admin` sets the admin flag.
async fn make_user(server: &Running, username: &str, password: &str, admin: bool)
  {
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, password, None, 0).await.expect("password");
  }

/// A server with an admin (`boss`) and a driver, both as bearer tokens.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  make_user(&server, "boss", ADMIN_PW, true).await;
  make_user(&server, "driver", ACCOUNT_PW, false).await;
  let admin = server.handle.auth().issue_jwt("boss", "read vehicle admin").expect("admin token").expose().to_string();
  let driver = server.handle.auth().issue_jwt("driver", "read vehicle").expect("driver token").expose().to_string();
  World
    {
    server,
    dir,
    http,
    mp,
    admin,
    driver,
    }
  }

/// Stops the server cleanly and deletes the data dir.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

// --- REST helpers -----------------------------------------------------------

/// One JSON request with a bearer token; the whole answer as text.
async fn rest(addr: SocketAddr, method: &str, path: &str, token: &str, body: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let head = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json");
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

/// The answer body as JSON, `{}` when absent.
fn body_of(response: &str) -> Value
  {
  let (_, body) = response.split_once("\r\n\r\n").unwrap_or(("", "{}"));
  serde_json::from_str(body).unwrap_or_else(|err| panic!("{err}: {body}"))
  }

/// The problem `code` of a refusal.
fn code_of(response: &str) -> String
  {
  body_of(response)["code"].as_str().unwrap_or_default().to_string()
  }

/// The JSON pointer of a validation refusal's first error.
fn pointer_of(response: &str) -> String
  {
  body_of(response)["errors"][0]["pointer"].as_str().unwrap_or_default().to_string()
  }

/// `vehicles.create` as the driver or an admin.
async fn create_vehicle(addr: SocketAddr, token: &str, body: Value) -> String
  {
  rest(addr, "POST", "/api/v2/vehicles", token, &body.to_string()).await
  }

/// `vehicle.update` takes `application/merge-patch+json`.
async fn patch_vehicle(addr: SocketAddr, token: &str, path: &str, body: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let head = format!("PATCH {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/merge-patch+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
  stream.write_all(head.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  stream.read_to_end(&mut buf).await.expect("read");
  String::from_utf8_lossy(&buf).into_owned()
  }

// --- WebSocket helpers ------------------------------------------------------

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
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "no json");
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

/// The `session.hello`, with the token in the params when given.
async fn hello(socket: &mut Sock, token: Option<&str>)
  {
  let mut params = json!({"api_version": 1, "client": "vehpw-test"});
  if let Some(token) = token
    {
    params["token"] = json!(token);
    }
  send_text(socket, &json!({"jsonrpc": "2.0", "id": 0, "method": "session.hello", "params": params}).to_string()).await;
  let reply = next_json(socket).await;
  assert_eq!(reply["id"], 0, "{reply}");
  assert_eq!(reply["result"]["api_version"], 1, "{reply}");
  }

/// One JSON-RPC call; the reply with the same id, skipping others.
async fn call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  send_text(socket, &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()).await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let reply = next_json(socket).await;
    if reply.get("id").and_then(Value::as_i64) == Some(id)
      {
      return reply;
      }
    assert!(Instant::now() < deadline, "waiting for {id}, last {reply}");
    }
  }

// --- MP module helpers ------------------------------------------------------

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  }

/// A raw MP link, before the login line.
async fn mp_connect(addr: SocketAddr) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  Link
    {
    read: BufReader::new(read),
    write,
    }
  }

impl Link
  {
  /// Raw bytes out.
  async fn send(&mut self, bytes: &[u8])
    {
    self.write.write_all(bytes).await.expect("write");
    }

  /// One line in, `None` at end of stream.
  async fn line(&mut self) -> Option<Vec<u8>>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) => None,
      Ok(Ok(_)) => Some(buf),
      Ok(Err(err)) => panic!("read: {err}"),
      Err(_) => panic!("read timeout"),
      }
    }

  /// The session is closed by the server: end of stream, not silence.
  async fn closed(&mut self)
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "session stayed open");
      let mut buf = Vec::new();
      match timeout_at(deadline, self.read.read_until(b'\n', &mut buf)).await
        {
        Ok(Ok(0)) => return,
        Ok(Ok(_)) => continue,
        Ok(Err(err)) => panic!("read: {err}"),
        Err(_) => panic!("session stayed open"),
        }
      }
    }
  }

/// One module login attempt. `true` when the server accepted the password.
async fn mp_login(addr: SocketAddr, vehicle: &str, password: &str) -> (Link, bool)
  {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let mut link = mp_connect(addr).await;
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).expect("digest");
  link.send(format!("MP-C 0 {token} {digest} {vehicle}\r\n").as_bytes()).await;
  let Some(welcome) = link.line().await
    else
    {
    return (link, false);
    };
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  if parts.next() != Some("MP-S") || parts.next() != Some("0")
    {
    return (link, false);
    }
  (link, true)
  }

// --- tests ------------------------------------------------------------------

/// The owner chooses the password at creation, and the module logs in with
/// it over MP.
#[tokio::test]
async fn create_vehicle_with_own_password_and_module_logs_in()
  {
  let world = world().await;
  let created = create_vehicle(world.http, &world.driver, json!({"id": "RALLY", "password": "RALLY"})).await;
  assert_eq!(status_of(&created), 201, "{created}");
  let shown = body_of(&created);
  assert_eq!(shown["vehicle_password"], "RALLY", "{shown}");
  let (module, ok) = mp_login(world.mp, "RALLY", "RALLY").await;
  assert!(ok, "the module logs in with the chosen password");
  drop(module);
  finish(world).await;
  }

/// An admin creates a vehicle for another user: the answer carries the
/// generated password, and a module logs in with it.
#[tokio::test]
async fn create_vehicle_answer_includes_generated_password_for_any_owner()
  {
  let world = world().await;
  make_user(&world.server, "bob", "bob-pass-001", false).await;
  let created = create_vehicle(world.http, &world.admin, json!({"id": "BOB1", "username": "bob"})).await;
  assert_eq!(status_of(&created), 201, "{created}");
  let password = body_of(&created)["vehicle_password"].as_str().expect("the answer carries the password").to_string();
  assert!(password.len() >= 8, "the generated password is at least 8 characters: {password}");
  let (module, ok) = mp_login(world.mp, "BOB1", &password).await;
  assert!(ok, "the module logs in with the generated password");
  drop(module);
  finish(world).await;
  }

/// The person-set rules: 1 to 255 printable ASCII characters, 0x21-0x7E,
/// no spaces. Every refusal is `400` `validation` with pointer `/password`,
/// and the normal path comes first.
#[tokio::test]
async fn vehicle_password_rules()
  {
  let world = world().await;
  let good = create_vehicle(world.http, &world.driver, json!({"id": "RULE1", "password": "x"})).await;
  assert_eq!(status_of(&good), 201, "one printable character is a fine password: {good}");
  let long = "x".repeat(256);
  for (label, password) in
    [
    ("empty", ""),
    ("256 characters", long.as_str()),
    ("a space", "a b"),
    ("a non-ASCII byte", "caf\u{e9}"),
    ]
    {
    let refused = create_vehicle(world.http, &world.driver, json!({"id": "RULE2", "password": password})).await;
    assert_eq!(status_of(&refused), 400, "{label}: {refused}");
    assert_eq!(code_of(&refused), "validation", "{label}: {refused}");
    assert_eq!(pointer_of(&refused), "/password", "{label}: {refused}");
    }
  // The same rules on `vehicle.password.set`.
  let fresh = world.server.handle.auth().issue_jwt_for("driver", "read vehicle", None, Some(unix_ms() / 1000)).expect("fresh").expose().to_string();
  let refused = rest(world.http, "PUT", "/api/v2/vehicles/RULE1/password", &fresh, &json!({"password": "a b"}).to_string()).await;
  assert_eq!(status_of(&refused), 400, "{refused}");
  assert_eq!(pointer_of(&refused), "/password", "{refused}");
  finish(world).await;
  }

/// `vehicle.password.set` on REST and WS: the fresh session sets it, the
/// module's live MP session is closed, the old password stops working and
/// the new one works; an aged session answers `403 reauth_required`.
#[tokio::test]
async fn vehicle_password_set_closes_module_sessions_and_needs_reauth()
  {
  let world = world().await;
  let created = create_vehicle(world.http, &world.driver, json!({"id": "SET1", "password": "old-pass-1"})).await;
  assert_eq!(status_of(&created), 201, "{created}");
  // The normal path, over REST: a fresh session sets the password.
  let fresh = world.server.handle.auth().issue_jwt_for("driver", "read vehicle", None, Some(unix_ms() / 1000)).expect("fresh").expose().to_string();
  // The module sits on its live session while the password is replaced.
  let (mut module, ok) = mp_login(world.mp, "SET1", "old-pass-1").await;
  assert!(ok, "the module logs in with the old password");
  let set = rest(world.http, "PUT", "/api/v2/vehicles/SET1/password", &fresh, &json!({"password": "new-pass-2"}).to_string()).await;
  assert_eq!(status_of(&set), 204, "{set}");
  module.closed().await;
  let (again, ok) = mp_login(world.mp, "SET1", "old-pass-1").await;
  assert!(!ok, "the old password is refused after the set");
  drop(again);
  let (module, ok) = mp_login(world.mp, "SET1", "new-pass-2").await;
  assert!(ok, "the new password is accepted");
  drop(module);
  // A stale session over REST answers `reauth_required`.
  let aged = world.server.handle.auth().issue_jwt_for("driver", "read vehicle", None, Some(unix_ms() / 1000 - 601)).expect("aged").expose().to_string();
  let refused = rest(world.http, "PUT", "/api/v2/vehicles/SET1/password", &aged, &json!({"password": "new-pass-3"}).to_string()).await;
  assert_eq!(status_of(&refused), 403, "{refused}");
  assert_eq!(code_of(&refused), "reauth_required", "{refused}");
  // The same over the WebSocket: fresh passes, aged refuses.
  let mut socket = connect(world.http, Some(&fresh)).await;
  hello(&mut socket, None).await;
  let reply = call(&mut socket, 1, "vehicle.password.set", json!({"vehicle_id": "SET1", "body": {"password": "new-pass-3"}})).await;
  assert!(reply.get("result").is_some() && reply["result"].is_null(), "204 answers a null result: {reply}");
  let mut aged_socket = connect(world.http, Some(&aged)).await;
  hello(&mut aged_socket, None).await;
  let reply = call(&mut aged_socket, 2, "vehicle.password.set", json!({"vehicle_id": "SET1", "body": {"password": "new-pass-4"}})).await;
  assert_eq!(reply["error"]["data"]["status"], 403, "{reply}");
  assert_eq!(reply["error"]["data"]["problem"]["code"], "reauth_required", "{reply}");
  finish(world).await;
  }

/// Reveal and regenerate are the owner's or an admin's. An admin API key
/// without the `admin` permission cannot act on another user's vehicle, and
/// a non-owner who is not an admin cannot either.
#[tokio::test]
async fn admin_can_reveal_and_regenerate_other_users_vehicle()
  {
  let world = world().await;
  let created = create_vehicle(world.http, &world.driver, json!({"id": "ADM1", "password": "first-pass-1"})).await;
  assert_eq!(status_of(&created), 201, "{created}");
  // The admin reveals, and the revealed password logs a module in.
  let reveal = rest(world.http, "POST", "/api/v2/vehicles/ADM1/password/reveal", &world.admin, "").await;
  assert_eq!(status_of(&reveal), 200, "{reveal}");
  let password = body_of(&reveal)["vehicle_password"].as_str().expect("password").to_string();
  assert_eq!(password, "first-pass-1", "{reveal}");
  let (module, ok) = mp_login(world.mp, "ADM1", &password).await;
  assert!(ok, "the revealed password logs the module in");
  drop(module);
  // The admin regenerates: the answer carries the new password, the module
  // sessions are closed and the old password stops working.
  let regen = rest(world.http, "POST", "/api/v2/vehicles/ADM1/password/regenerate", &world.admin, "").await;
  assert_eq!(status_of(&regen), 200, "{regen}");
  let fresh_password = body_of(&regen)["vehicle_password"].as_str().expect("password").to_string();
  assert_ne!(fresh_password, "first-pass-1");
  let (again, ok) = mp_login(world.mp, "ADM1", "first-pass-1").await;
  assert!(!ok, "the old password is refused after the regenerate");
  drop(again);
  let (module, ok) = mp_login(world.mp, "ADM1", &fresh_password).await;
  assert!(ok, "the regenerated password is accepted");
  drop(module);
  // An admin user's API key without the `admin` permission cannot act on
  // another user's vehicle.
  let admin_user = world.server.handle.kernel().registry().user("boss").expect("admin");
  let (_key_id, key) = world.server.handle.auth().create_api_key(admin_user.id, "vehicle-only", &["vehicle".to_string()]).await.expect("key");
  let refused = rest(world.http, "POST", "/api/v2/vehicles/ADM1/password/reveal", key.expose(), "").await;
  assert_eq!(status_of(&refused), 403, "{refused}");
  assert_eq!(code_of(&refused), "forbidden", "{refused}");
  // A non-owner who is not an admin cannot tell the vehicle exists. The
  // admin's own vehicle is not the driver's.
  let owned = create_vehicle(world.http, &world.admin, json!({"id": "BOSSCAR", "username": "boss"})).await;
  assert_eq!(status_of(&owned), 201, "{owned}");
  let stranger = rest(world.http, "POST", "/api/v2/vehicles/BOSSCAR/password/reveal", &world.driver, "").await;
  assert_eq!(status_of(&stranger), 404, "{stranger}");
  assert_eq!(code_of(&stranger), "not_found", "{stranger}");
  finish(world).await;
  }

/// No vehicle other than `DEMO` is ever owned by the demo-car owner, for
/// admins too: `vehicles.create` and `vehicle.update` answer `409
/// owner_reserved`.
#[tokio::test]
async fn demo_owner_cannot_own_other_vehicles()
  {
  let world = world().await;
  // The normal path first: an admin moves a vehicle to the driver.
  let created = create_vehicle(world.http, &world.admin, json!({"id": "OWN1", "username": "driver"})).await;
  assert_eq!(status_of(&created), 201, "{created}");
  let moved = patch_vehicle(world.http, &world.admin, "/api/v2/vehicles/OWN1", "{\"username\": \"driver\"}").await;
  assert_eq!(status_of(&moved), 200, "{moved}");
  // Create with the demo-car owner as the new owner is refused.
  let refused = create_vehicle(world.http, &world.admin, json!({"id": "OWN2", "username": "demo"})).await;
  assert_eq!(status_of(&refused), 409, "{refused}");
  assert_eq!(code_of(&refused), "owner_reserved", "{refused}");
  // So is an update that moves an existing vehicle to that owner.
  let refused = patch_vehicle(world.http, &world.admin, "/api/v2/vehicles/OWN1", "{\"username\": \"demo\"}").await;
  assert_eq!(status_of(&refused), 409, "{refused}");
  assert_eq!(code_of(&refused), "owner_reserved", "{refused}");
  // The vehicle was not touched by the refused update.
  let shown = rest(world.http, "GET", "/api/v2/vehicles/OWN1", &world.admin, "").await;
  assert_eq!(body_of(&shown)["username"], "driver", "{shown}");
  finish(world).await;
  }
