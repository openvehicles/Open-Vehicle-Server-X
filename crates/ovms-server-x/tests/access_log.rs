// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §8.4 "Access log": the `view` rows of the allow-listed reads, the
//! `command` rows of a non-owner's commands, and `vehicle.access.list` with
//! its append-mode subscription. The coalescing rules: one row per access
//! period, `last_at` written at most once a minute, no write per WebSocket
//! update, a flush at shutdown.

use std::net::SocketAddr;
use std::path::
  {
  Path,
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
  Engine,
  NewUser,
  NewVehicle,
  };

const ACCOUNT_PW: &str = "driver-pass-1";
const VEHICLE_PW: &str = "carpass12";

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct World
  {
  server: Running,
  dir: PathBuf,
  config: Config,
  http: SocketAddr,
  mp: SocketAddr,
  }

/// A fresh scratch directory for one test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-access-log-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Loopback-only listeners on port 0, generous limits, plaintext v2 logins.
fn config(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.mp_connections = 100;
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.mqtt_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.grants_per_vehicle = 10;
  config.limits.grants_per_hour = 100;
  config.limits.grant_max_days = 30;
  config.v2.allow_password_on_plaintext = true;
  config
  }

/// A running server with its scratch directory and bound HTTP/MP addresses.
async fn world(label: &str) -> World
  {
  let dir = scratch(label);
  let config = config(&dir);
  let server = test_start(config.clone()).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  World { server, dir, config, http, mp }
  }

/// Stops the server (asserting a clean exit) and removes the scratch directory.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// Creates a user with the shared account password and returns its id.
async fn add_user(world: &World, username: &str, admin: bool) -> i64
  {
  let user = world.server.handle.kernel().registry().create_user(&NewUser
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
  world.server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  user.id
  }

/// Creates a vehicle owned by `owner`, sealed with the shared vehicle password.
async fn add_vehicle(world: &World, id: &str, owner: i64)
  {
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password(id, VEHICLE_PW).expect("seal");
  world.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

/// A bearer JWT for `username`.
fn jwt(world: &World, username: &str) -> String
  {
  world.server.handle.auth().issue_jwt(username, "read").expect("jwt").expose().to_string()
  }

/// One HTTP call, returning the status and the body.
async fn api(addr: SocketAddr, method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("http");
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: ovms.test\r\nConnection: close\r\n");
  if let Some(token) = token
    {
    request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
  if let Some(body) = body
    {
    request.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    }
  else
    {
    request.push_str("\r\n");
    }
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await.expect("time").expect("read");
  let text = String::from_utf8_lossy(&raw).into_owned();
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
  let status = head.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, body.to_string())
  }

/// The body parsed as JSON, `null` when it is not JSON.
fn body_of(text: &str) -> Value
  {
  serde_json::from_str(text).unwrap_or(Value::Null)
  }

/// A grant body with a duration the contract allows (see grants.rs).
fn grant_body(grantee: &str, perms: &str) -> String
  {
  json!({"grantee": grantee, "perms": perms, "expires_at": expires_in(3_600_000)}).to_string()
  }

/// An RFC 3339 stamp `ms` in the future.
fn expires_in(ms: i64) -> String
  {
  // A few seconds of slack: the handler measures the duration from its own
  // clock, which is later than the instant this timestamp was built.
  let at = unix_ms() + ms + 5_000;
  rfc3339(at)
  }

/// Milliseconds since the epoch to an RFC 3339 UTC stamp (whole seconds).
fn rfc3339(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let (year, month, day) = civil(days);
  let time = secs.rem_euclid(86_400);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
  }

/// Like `rfc3339`, with the milliseconds kept, so a `from` between two rows
/// a few milliseconds apart filters between them.
fn rfc3339_ms(ms: i64) -> String
  {
  let millis = ms.rem_euclid(1000);
  let base = rfc3339(ms - millis);
  base.trim_end_matches('Z').to_string() + &format!(".{millis:03}Z")
  }

/// Days since the Unix epoch to a civil date (Howard Hinnant).
fn civil(days: i64) -> (i64, i64, i64)
  {
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  (y + i64::from(m <= 2), m as i64, d as i64)
  }

/// Creates a grant through the API and returns the created row.
async fn grant(world: &World, vehicle: &str, owner: &str, grantee: &str, perms: &str) -> Value
  {
  let (status, body) = api(world.http, "POST", &format!("/api/v2/vehicles/{vehicle}/grants"), Some(&jwt(world, owner)), Some(&grant_body(grantee, perms))).await;
  assert!(status == 201, "creating a grant answered {status}: {body}");
  body_of(&body)
  }

/// The `view` rows of the list answer.
fn view_rows(body: &Value) -> Vec<&Value>
  {
  body["items"].as_array().expect("items").iter().filter(|row| row["kind"] == "view").collect()
  }

// --- The module link, as ws_v2.rs drives it: metrics push the subscription ---

struct Link
  {
  /// The welcome line is read in `module`; the frames the module receives
  /// afterwards (the command's `c`) are never read. The half stays open so
  /// the uplink stays attached.
  #[allow(dead_code)]
  read: Option<BufReader<OwnedReadHalf>>,
  write: OwnedWriteHalf,
  channel: ovms_v2::Channel,
  }

/// A module uplink over MP: logs in with the vehicle password and reads the
/// welcome line; later frames are left unread so the uplink stays attached.
async fn module(addr: SocketAddr, vehicle: &str) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("mp");
  stream.set_nodelay(true).unwrap();
  let (read, mut write) = stream.into_split();
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = ovms_v2::digest_b64(VEHICLE_PW, &token).expect("digest");
  let line = format!("MP-C 0 {token} {digest} {vehicle}\r\n");
  write.write_all(line.as_bytes()).await.expect("login");
  let mut read = BufReader::new(read);
  let mut buf = Vec::new();
  timeout(Duration::from_secs(3), read.read_until(b'\n', &mut buf)).await.expect("time").expect("welcome");
  let text = String::from_utf8_lossy(&buf);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"), "{text}");
  assert_eq!(parts.next(), Some("0"), "{text}");
  let server_token = parts.next().expect("server token").to_string();
  Link
    {
    read: Some(read),
    write,
    channel: ovms_v2::Channel::encrypted(VEHICLE_PW, &server_token, &token).expect("channel"),
    }
  }

impl Link
  {
  /// Sends one encrypted frame.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.encode(code, payload).expect("encode");
    self.write.write_all(&bytes).await.expect("write");
    }
  }

// --- The WebSocket client ---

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

/// The JSON-RPC request text for one call.
fn rpc(id: Value, method: &str, params: Value) -> String
  {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
  }

/// Sends `session.hello` and waits for its successful reply.
async fn ws_hello(socket: &mut Sock)
  {
  socket.send(Message::Text(rpc(json!(0), "session.hello", json!({"api_version": 1, "client": "access-log-test"})).into())).await.expect("hello");
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    assert!(Instant::now() < deadline, "no hello reply");
    let message = timeout(Duration::from_secs(5), socket.next()).await.expect("time").expect("stream").expect("frame");
    match message
      {
      Message::Text(text) =>
        {
        let reply: Value = serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}"));
        if reply.get("id").and_then(Value::as_i64) == Some(0)
          {
          assert!(reply.get("result").is_some(), "hello refused: {reply}");
          return;
          }
        }
      Message::Ping(_) | Message::Pong(_) => continue,
      other => panic!("unexpected hello frame: {other:?}"),
      }
    }
  }

/// Sends one call and returns the `result` of the reply with the same id.
async fn ws_call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  socket.send(Message::Text(rpc(json!(id), method, params).into())).await.expect("send");
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    assert!(Instant::now() < deadline, "no reply to {method}");
    let message = timeout(Duration::from_secs(5), socket.next()).await.expect("time").expect("stream").expect("frame");
    if let Message::Text(text) = message
      {
      let reply: Value = serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}"));
      if reply.get("id").and_then(Value::as_i64) == Some(id)
        {
        assert!(reply.get("result").is_some(), "{method} refused: {reply}");
        return reply["result"].clone();
        }
      }
    }
  }

/// The next `subscription.update` of `sub`.
async fn ws_update(socket: &mut Sock, sub: &str) -> Value
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    assert!(Instant::now() < deadline, "no update for {sub}");
    let message = timeout(Duration::from_secs(5), socket.next()).await.expect("time").expect("stream").expect("frame");
    if let Message::Text(text) = message
      {
      let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
      if value["method"] == "subscription.update" && value["params"]["subscription"] == json!(sub)
        {
        return value;
        }
      }
    }
  }

/// The changes of one `subscription.update` that carry `kind`.
fn changes_of<'a>(update: &'a Value, kind: &str) -> Vec<&'a Value>
  {
  update["params"]["changes"].as_array().expect("changes").iter().filter(|change| change.get(kind).is_some()).collect()
  }

#[tokio::test]
async fn access_log_grantee_view_coalesced_one_row()
  {
  let world = world("coalesced").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", false).await;
  // The normal path first: the grantee's session reads the vehicle.
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let reader = jwt(&world, "reader");
  for _ in 0..5
    {
    let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&reader), None).await;
    assert_eq!(status, 200, "the grantee reads the vehicle: {body}");
    }
  for _ in 0..5
    {
    let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&reader), None).await;
    assert_eq!(status, 200, "the grantee reads the metrics: {body}");
    }
  // The rows are coalesced in memory; one flush writes them.
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner lists the access log: {body}");
  let body = body_of(&body);
  let views = view_rows(&body);
  assert_eq!(views.len(), 1, "ten reads within a minute are one row: {body}");
  assert_eq!(views[0]["actor"], json!("reader"), "{body}");
  assert_eq!(views[0]["actor_kind"], json!("grant"), "{body}");
  let detail = views[0]["detail"].as_str().unwrap_or("");
  assert!(detail.contains("status") && detail.contains("metrics"), "detail lists both ops: {detail}");
  // The row is the only store write the period needed, bar the flush.
  assert_eq!(body["next_cursor"], json!(Value::Null));
  finish(world).await;
  }

#[tokio::test]
async fn access_log_new_row_after_30_minutes()
  {
  let world = world("period").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  // The clock seam is the coalescer's own: the reads are recorded with
  // timestamps 10 minutes and 31 minutes apart, which is what the server
  // does with its own clock.
  let kernel = world.server.handle.kernel();
  let actor = ovms_core::AccessActor
    {
    id: Some(1),
    name: "reader".to_string(),
    kind: "grant",
    grant_id: Some("0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f".to_string()),
    };
  let now = unix_ms();
  kernel.access_log().record_view("DEMO", &actor, "status", now).await;
  kernel.access_log().record_view("DEMO", &actor, "metrics", now + 600_000).await;
  // The row's `last_at` is now + 10 minutes, so a read 31 minutes after
  // *that* is what starts the new row.
  kernel.access_log().record_view("DEMO", &actor, "status", now + 600_000 + 1_800_001).await;
  kernel.access_log().flush().await;
  let rows = kernel.access_log().stored("DEMO").await;
  let views: Vec<_> = rows.iter().filter(|row| row.kind == "view").collect();
  assert_eq!(views.len(), 2, "a read more than 30 minutes after last_at starts a new row: {views:?}");
  // Newest `last_at` first: the new period, then the open one.
  assert_eq!(views[0].detail, "status", "the new period starts with its own read");
  assert_eq!(views[0].started_at, now + 600_000 + 1_800_001, "the new row starts at its first read");
  let detail = views[1].detail.clone();
  assert!(detail.contains("status") && detail.contains("metrics"), "the open row keeps both ops: {detail}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_ws_updates_do_not_write_per_update()
  {
  let world = world("updates").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", false).await;
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let reader = jwt(&world, "reader");
  // The normal path first: the grantee's session reads, then subscribes.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&reader), None).await;
  assert_eq!(status, 200, "the grantee reads the metrics: {body}");
  let mut socket = ws_connect(world.http, &reader).await;
  ws_hello(&mut socket).await;
  let created = ws_call(&mut socket, 1, "subscription.create", json!({"method": "vehicle.metrics.list", "params": {"vehicle_id": "DEMO"}, "credit": 32, "min_interval_ms": 50})).await;
  let sub = created["subscription"].as_str().expect("subscription").to_string();
  assert!(created["snapshot"].is_object(), "the subscription is live: {created}");
  // The subscription start coalesced with the REST read: still one write.
  let writes = world.server.handle.kernel().access_log().writes();
  assert!(writes >= 1, "the first read wrote the period row");
  // The module streams metrics; every update wakes the subscription, and
  // every refresh reads the vehicle again.
  let mut module = module(world.mp, "DEMO").await;
  for value in 1..=10
    {
    module.say(b'S', format!("80,M,{value},10,charging").as_bytes()).await;
    let update = ws_update(&mut socket, &sub).await;
    assert!(update["params"]["changes"].as_array().expect("changes").iter().any(|change| change.to_string().contains(&value.to_string())), "the update carries the metric: {update}");
    }
  // No update caused a write: the period row is coalesced in memory.
  assert_eq!(world.server.handle.kernel().access_log().writes(), writes, "the update stream wrote nothing");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_admin_view_recorded()
  {
  let world = world("admin-view").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "root", true).await;
  // The normal path first: the admin reaches the vehicle.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "root")), None).await;
  assert_eq!(status, 200, "the admin reads the vehicle: {body}");
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner lists the access log: {body}");
  let body = body_of(&body);
  let views = view_rows(&body);
  assert_eq!(views.len(), 1, "the admin read is one row: {body}");
  assert_eq!(views[0]["actor"], json!("root"), "{body}");
  assert_eq!(views[0]["actor_kind"], json!("admin"), "{body}");
  assert!(views[0].get("grant_id").is_none(), "an admin row has no grant: {views:?}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_owner_reads_not_recorded()
  {
  let world = world("owner-reads").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  // The normal path first: the owner's own reads work.
  for _ in 0..3
    {
    let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "driver")), None).await;
    assert_eq!(status, 200, "the owner reads the vehicle: {body}");
    }
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner reads the metrics: {body}");
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner lists the access log: {body}");
  let body = body_of(&body);
  assert!(view_rows(&body).is_empty(), "the owner's own reads are not logged: {body}");
  assert_eq!(body["items"].as_array().expect("items").len(), 0, "no row at all: {body}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_command_by_grantee_redacted()
  {
  let world = world("command").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "helper", false).await;
  grant(&world, "DEMO", "driver", "helper", "read,command").await;
  // The normal path first: the module is up, so the command is queued and
  // delivered; the answer carries the command id.
  let _module = module(world.mp, "DEMO").await;
  let (status, sent) = api(world.http, "POST", "/api/v2/vehicles/DEMO/commands", Some(&jwt(&world, "helper")), Some(r#"{"text":"config set abc 1 mysecret"}"#)).await;
  assert_eq!(status, 202, "the grantee sends the command: {sent}");
  let command_id = body_of(&sent)["id"].as_str().expect("command id").to_string();
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner lists the access log: {body}");
  let body = body_of(&body);
  let commands: Vec<&Value> = body["items"].as_array().expect("items").iter().filter(|row| row["kind"] == "command").collect();
  assert_eq!(commands.len(), 1, "one command row: {body}");
  assert_eq!(commands[0]["actor"], json!("helper"), "{body}");
  assert_eq!(commands[0]["actor_kind"], json!("grant"), "{body}");
  // Redacted exactly as `command_audit` redacts the command (SPEC §7.4).
  assert_eq!(commands[0]["detail"], json!("config set abc 1 ***"), "{body}");
  assert_eq!(commands[0]["command_id"], json!(command_id), "{body}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_list_owner_admin_only_paged()
  {
  let world = world("paged").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", false).await;
  add_user(&world, "root", true).await;
  add_user(&world, "stranger", false).await;
  grant(&world, "DEMO", "driver", "reader", "read").await;
  // Three rows, each a moment apart, so the order is the `last_at` order.
  let _ = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "root")), None).await;
  tokio::time::sleep(Duration::from_millis(5)).await;
  let between = unix_ms();
  tokio::time::sleep(Duration::from_millis(5)).await;
  let _ = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&jwt(&world, "reader")), None).await;
  world.server.handle.kernel().access_log().flush().await;
  // A grantee and a stranger cannot tell the log exists.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 404, "a grantee is refused: {body}");
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "stranger")), None).await;
  assert_eq!(status, 404, "a stranger is refused: {body}");
  assert!(body.contains("The vehicle does not exist."), "{body}");
  // The admin reads it like the owner.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "root")), None).await;
  assert_eq!(status, 200, "the admin lists the access log: {body}");
  let all = body_of(&body);
  let items = all["items"].as_array().expect("items");
  assert_eq!(items.len(), 3, "the grant row and the two view rows: {all}");
  assert_eq!(items[0]["kind"], json!("view"), "newest last_at first: {all}");
  assert_eq!(items[0]["actor"], json!("reader"), "{all}");
  assert_eq!(items[1]["actor"], json!("root"), "{all}");
  assert_eq!(items[2]["kind"], json!("grant.created"), "{all}");
  // One page of two, then the rest through the cursor.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access?limit=2", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "{body}");
  let page = body_of(&body);
  assert_eq!(page["items"].as_array().expect("items").len(), 2, "{page}");
  let cursor = page["next_cursor"].as_str().expect("cursor").to_string();
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/access?limit=2&cursor={cursor}"), Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "{body}");
  let page = body_of(&body);
  assert_eq!(page["items"].as_array().expect("items").len(), 1, "{page}");
  assert_eq!(page["next_cursor"], json!(Value::Null), "{page}");
  // `from` keeps only the rows from that time on.
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/access?from={}", rfc3339_ms(between)), Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "{body}");
  let rest = body_of(&body);
  let items = rest["items"].as_array().expect("items");
  assert_eq!(items.len(), 1, "only the last read is at or after `from`: {rest}");
  assert_eq!(items[0]["actor"], json!("reader"), "{rest}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_subscription_appends_and_updates()
  {
  let world = world("subscription").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", false).await;
  grant(&world, "DEMO", "driver", "reader", "read").await;
  // The normal path first: the owner's subscription is live.
  let mut socket = ws_connect(world.http, &jwt(&world, "driver")).await;
  ws_hello(&mut socket).await;
  let created = ws_call(&mut socket, 1, "subscription.create", json!({"method": "vehicle.access.list", "params": {"vehicle_id": "DEMO"}, "credit": 32, "min_interval_ms": 50})).await;
  let sub = created["subscription"].as_str().expect("subscription").to_string();
  assert!(created["snapshot"].is_object(), "the subscription is live: {created}");
  assert!(view_rows(&created["snapshot"]).is_empty(), "the snapshot is what the list would answer: {created}");
  // A new row arrives as `add`.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grantee reads the metrics: {body}");
  let add = ws_update(&mut socket, &sub).await;
  let added = changes_of(&add, "add");
  assert_eq!(added.len(), 1, "one row added: {add}");
  assert_eq!(added[0]["add"]["row"]["kind"], json!("view"), "{add}");
  assert_eq!(added[0]["add"]["row"]["actor"], json!("reader"), "{add}");
  let id = added[0]["add"]["row"]["id"].as_str().expect("id").to_string();
  // A coalesced read goes on: the same row re-sent as `replace`.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grantee reads the vehicle: {body}");
  world.server.handle.kernel().access_log().flush().await;
  let replace = ws_update(&mut socket, &sub).await;
  let replaced = changes_of(&replace, "replace");
  assert_eq!(replaced.len(), 1, "one row replaced: {replace}");
  // A `replace` of a keyed row carries the key and the changed members.
  assert_eq!(replaced[0]["replace"]["key"], json!(id), "the same row id: {replace}");
  let detail = replaced[0]["replace"]["patch"]["detail"].as_str().unwrap_or("");
  assert!(detail.contains("status") && detail.contains("metrics"), "the detail went on: {detail}");
  finish(world).await;
  }

#[tokio::test]
async fn access_log_flush_on_shutdown()
  {
  let world = world("shutdown").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", false).await;
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let reader = jwt(&world, "reader");
  // The normal path first: two reads, the second coalesced in memory.
  let before = unix_ms();
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&reader), None).await;
  assert_eq!(status, 200, "the grantee reads the metrics: {body}");
  let writes = world.server.handle.kernel().access_log().writes();
  assert!(writes >= 1, "the first read wrote the period row");
  // The second read happens after this moment; the flush has not run, so
  // the stored `last_at` is still the first read's.
  let mid = unix_ms();
  tokio::time::sleep(Duration::from_millis(5)).await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&reader), None).await;
  assert_eq!(status, 200, "the grantee reads the vehicle: {body}");
  // The shutdown flushes what is still in memory, before the store closes.
  assert_eq!(world.server.stop().await, 0);
  let (store, _) = ovms_store::CoreStore::connect(Engine::Sqlite, &world.config.core_db_url(), "").await.expect("reopen");
  let rows = store.list_access("DEMO", 0, None, 0).await.expect("list");
  let views: Vec<_> = rows.iter().filter(|row| row.kind == "view").collect();
  assert_eq!(views.len(), 1, "one period row after the shutdown flush: {rows:?}");
  let detail = views[0].detail.clone();
  assert!(detail.contains("status") && detail.contains("metrics"), "the shutdown flush wrote the coalesced detail: {detail}");
  assert!(views[0].last_at >= mid, "the shutdown flush advanced last_at to the second read: {}", views[0].last_at);
  assert!(views[0].started_at >= before && views[0].started_at <= mid, "the row started at the first read: {}", views[0].started_at);
  let _ = store.close().await;
  let _ = std::fs::remove_dir_all(&world.dir);
  }

/// SPEC §25 decision 3: an admin's `vehicle.password.reveal` on another
/// user's vehicle writes one access-log row of kind `admin`, `detail` the
/// operation. The admin's own vehicle is not logged.
#[tokio::test]
async fn access_log_admin_password_reveal_recorded()
  {
  let world = world("admin-reveal").await;
  let owner = add_user(&world, "owner", false).await;
  add_vehicle(&world, "THEIRS", owner).await;
  let admin = add_user(&world, "boss", true).await;
  add_vehicle(&world, "MINE", admin).await;
  let token = world.server.handle.auth().issue_jwt("boss", "admin vehicle").expect("jwt").expose().to_string();
  // The normal path: the reveal of another user's vehicle answers 200.
  let (status, body) = api(world.http, "POST", "/api/v2/vehicles/THEIRS/password/reveal", Some(&token), Some("")).await;
  assert_eq!(status, 200, "the admin reveals the password: {body}");
  assert!(body.contains("vehicle_password"), "{body}");
  let rows = world.server.handle.kernel().registry().store().list_access("THEIRS", 0, None, 0).await.expect("list");
  let admin_rows: Vec<_> = rows.iter().filter(|row| row.kind == "admin").collect();
  assert_eq!(admin_rows.len(), 1, "one admin row: {rows:?}");
  assert_eq!(admin_rows[0].detail, "vehicle.password.reveal");
  assert_eq!(admin_rows[0].actor_name, "boss");
  // The admin's own vehicle is not logged.
  let (status, body) = api(world.http, "POST", "/api/v2/vehicles/MINE/password/reveal", Some(&token), Some("")).await;
  assert_eq!(status, 200, "the admin reveals their own password: {body}");
  let own = world.server.handle.kernel().registry().store().list_access("MINE", 0, None, 0).await.expect("list");
  assert!(own.iter().all(|row| row.kind != "admin"), "the admin's own vehicle is not logged: {own:?}");
  finish(world).await;
  }

