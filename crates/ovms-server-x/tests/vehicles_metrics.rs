// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §33.5: the vehicle list's VIN and car type, the `metrics` parameter
//! of `vehicles.list` and the `names` parameter of `vehicle.metrics.list`,
//! on REST and over the WebSocket subscription. The VIN comes from the live
//! metrics or, after a restart, from the persisted ones (SPEC §7.6); a
//! public viewer of the demo car gets no VIN; a grantee's list with
//! `metrics` lands in the owner's access log; a list subscription never
//! attaches an app peer.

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
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;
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

use ovms_core::metric_name_to_path;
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
  };

const ACCOUNT_PW: &str = "pass-1234567";
const VEHICLE_PW: &str = "carpass12";
const DEMO_VIN: &str = "VF1DEMO0000000001";
const DEMO_TYPE: &str = "NL";

struct World
  {
  server: Running,
  dir: PathBuf,
  config: Config,
  http: SocketAddr,
  }

/// A fresh temporary directory for one server's data, labelled by the test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-veh-metrics-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP-only config with the limits raised.
fn config(dir: &Path) -> Config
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
  config.limits.ws_ping_seconds = 30;
  config.limits.ws_idle_seconds = 30;
  config.limits.grants_per_vehicle = 10;
  config.limits.grants_per_hour = 100;
  config.limits.grant_max_days = 30;
  config
  }

/// A server, its data directory, its config and its HTTP address. `demo`
/// turns the public demo car on (SPEC §16).
async fn world(label: &str, demo: bool) -> World
  {
  let dir = scratch(label);
  let mut config = config(&dir);
  if demo
    {
    config.democar.enabled = true;
    config.democar.public = true;
    }
  let server = test_start(config.clone()).await.expect("start");
  let http = server.bound.http.expect("http");
  World
    {
    server,
    dir,
    config,
    http,
    }
  }

/// A user with the standard password; `admin` sets the admin flag.
async fn user(world: &World, name: &str, admin: bool) -> i64
  {
  let user = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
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

/// A vehicle owned by `owner`, sealed with the standard vehicle password.
async fn vehicle(world: &World, id: &str, owner_id: i64)
  {
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password(id, VEHICLE_PW).expect("seal");
  world.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

/// A bearer JWT for the account.
fn jwt(world: &World, name: &str) -> String
  {
  world.server.handle.auth().issue_jwt(name, "read").expect("jwt").expose().to_string()
  }

/// One live metric of the vehicle, written the way an uplink writes it.
fn set_metric(world: &World, vehicle: &str, name: &str, value: &str)
  {
  let owner = world.server.handle.kernel().registry().vehicle(vehicle).expect("vehicle").owner_username;
  world.server.handle.kernel().apply(ovms_core::Change::Metric
    {
    username: owner,
    vehicle: vehicle.to_string(),
    path: metric_name_to_path(name).expect("path"),
    value: value.to_string(),
    source: ovms_core::Source::Server,
    updated: unix_ms(),
    }).expect("metric");
  }

/// Stops the server cleanly and deletes the data dir.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// One HTTP call, returning the status and the body.
async fn api(addr: SocketAddr, method: &str, path: &str, token: Option<&str>) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("http");
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: ovms.test\r\nConnection: close\r\n");
  if let Some(token) = token
    {
    request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
  request.push_str("\r\n");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await.expect("time").expect("read");
  let text = String::from_utf8_lossy(&raw).into_owned();
  let (_, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
  let status = text.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, body.to_string())
  }

/// The body parsed as JSON, `null` when it is not JSON.
fn body_of(text: &str) -> Value
  {
  serde_json::from_str(text).unwrap_or(Value::Null)
  }

/// The row of `items` with the vehicle id.
fn row_of<'a>(body: &'a Value, id: &str) -> &'a Value
  {
  body["items"].as_array().expect("items").iter().find(|item| item["id"] == id).unwrap_or_else(|| panic!("no row {id}: {body}"))
  }

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A v2 WebSocket upgrade, authenticated by the bearer token.
async fn connect(addr: SocketAddr, token: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  socket
  }

/// One JSON-RPC request as text.
fn rpc(id: i64, method: &str, params: Value) -> String
  {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
  }

/// The next text frame as JSON, skipping ping and pong control frames.
async fn next_json(socket: &mut Sock) -> Value
  {
  loop
    {
    let message = timeout(Duration::from_secs(5), socket.next()).await.expect("time").expect("stream").expect("frame");
    match message
      {
      Message::Text(text) => return serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}")),
      Message::Ping(_) | Message::Pong(_) => continue,
      Message::Close(frame) => panic!("closed {frame:?}"),
      other => panic!("unexpected {other:?}"),
      }
    }
  }

/// The `session.hello`.
async fn hello(socket: &mut Sock)
  {
  send(socket, &rpc(0, "session.hello", json!({"api_version": 1, "client": "veh-metrics-test"}))).await;
  let reply = next_json(socket).await;
  assert_eq!(reply["id"], 0, "{reply}");
  }

/// One text frame out.
async fn send(socket: &mut Sock, text: &str)
  {
  socket.send(Message::Text(text.to_string().into())).await.expect("send");
  }

/// One JSON-RPC call; the reply with the same id, skipping others.
async fn call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  send(socket, &rpc(id, method, params)).await;
  let deadline = Instant::now() + Duration::from_secs(5);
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

/// Subscribes and returns `(subscription, snapshot)`.
async fn subscribe(socket: &mut Sock, id: i64, method: &str, params: Value) -> (String, Value)
  {
  let created = call(socket, id, "subscription.create", json!({"method": method, "params": params, "credit": 16, "min_interval_ms": 50})).await;
  let sub = created["result"]["subscription"].as_str().unwrap_or_else(|| panic!("no subscription: {created}")).to_string();
  (sub, created["result"]["snapshot"].clone())
  }

/// The next `subscription.update` of `sub`, within `seconds`.
async fn wait_update(socket: &mut Sock, sub: &str, seconds: u64) -> Value
  {
  let deadline = Instant::now() + Duration::from_secs(seconds);
  loop
    {
    assert!(Instant::now() < deadline, "no update for {sub}");
    let value = next_json(socket).await;
    if value["method"] == "subscription.update" && value["params"]["subscription"] == *sub
      {
      return value;
      }
    }
  }

/// Asserts no `subscription.update` of `sub` mentions `text` within `ms`.
async fn wait_silence(socket: &mut Sock, sub: &str, text: &str, ms: u64)
  {
  let deadline = Instant::now() + Duration::from_millis(ms);
  while Instant::now() < deadline
    {
    let left = deadline.saturating_duration_since(Instant::now());
    let value = match timeout(left, next_json(socket)).await
      {
      Err(_) => return,
      Ok(value) => value,
      };
    if value["method"] == "subscription.update" && value["params"]["subscription"] == *sub
      {
      assert!(!value["params"].to_string().contains(text), "the filtered metric reached the subscriber: {value}");
      }
    }
  }

/// The `view` rows of the access log answer.
fn view_rows(body: &Value) -> Vec<&Value>
  {
  body["items"].as_array().expect("items").iter().filter(|row| row["kind"] == "view").collect()
  }

/// An RFC 3339 stamp `ms` in the future, for a grant's `expires_at`.
fn expires_in(ms: i64) -> String
  {
  // A few seconds of slack: the handler measures the duration from its own
  // clock, which is later than the instant this timestamp was built.
  let at = unix_ms() + ms + 5_000;
  let secs = at.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let (year, month, day) = civil(days);
  let time = secs.rem_euclid(86_400);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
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

/// A `read` grant of `vehicle` to `grantee`, created through the API.
async fn grant(world: &World, vehicle: &str, owner: &str, grantee: &str)
  {
  let body = json!({"grantee": grantee, "perms": "read", "expires_at": expires_in(3 * 3_600_000)}).to_string();
  let mut stream = TcpStream::connect(world.http).await.expect("http");
  let request = format!("POST /api/v2/vehicles/{vehicle}/grants HTTP/1.1\r\nHost: ovms.test\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", jwt(world, owner), body.len());
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await.expect("time").expect("read");
  let text = String::from_utf8_lossy(&raw).into_owned();
  let status = text.split_whitespace().nth(1).unwrap_or("0").parse::<u16>().unwrap_or(0);
  assert_eq!(status, 201, "the grant was created: {text}");
  }

/// SPEC §33.5: `vin` and `vehicle_type` come from the persisted metrics
/// after a restart, and are `null` for a vehicle without them.
#[tokio::test]
async fn vehicle_has_vin_and_type()
  {
  let world = world("vin", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  vehicle(&world, "CAR2", driver).await;
  set_metric(&world, "CAR1", "v.vin", "VF1AAAA0000000001");
  set_metric(&world, "CAR1", "v.type", DEMO_TYPE);
  let token = jwt(&world, "driver");
  // The normal path first: the live metrics reach the row.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["vin"], json!("VF1AAAA0000000001"), "{body}");
  assert_eq!(body_of(&body)["vehicle_type"], json!(DEMO_TYPE), "{body}");
  // A restart: the persisted records feed the live store (SPEC §7.6) and
  // the row shows the same values.
  assert_eq!(world.server.stop().await, 0);
  let server = test_start(world.config.clone()).await.expect("restart");
  let http = server.bound.http.expect("http");
  let (status, body) = api(http, "GET", "/api/v2/vehicles/CAR1", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["vin"], json!("VF1AAAA0000000001"), "the persisted VIN survives the restart: {body}");
  assert_eq!(body_of(&body)["vehicle_type"], json!(DEMO_TYPE), "the persisted type survives the restart: {body}");
  // A vehicle without the metrics answers `null`, the member present.
  let (status, body) = api(http, "GET", "/api/v2/vehicles/CAR2", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["vin"], json!(Value::Null), "{body}");
  assert_eq!(body_of(&body)["vehicle_type"], json!(Value::Null), "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// SPEC §33.5: a public viewer of the demo car gets `vehicle_type` but the
/// member `vin` is left out; an admin gets both.
#[tokio::test]
async fn public_demo_viewer_gets_no_vin()
  {
  let world = world("demo-vin", true).await;
  let _reader = user(&world, "reader", false).await;
  let _root = user(&world, "root", true).await;
  let reader = jwt(&world, "reader");
  let admin = jwt(&world, "root");
  // The demo car sends its own VIN and type at times, which can replace the
  // ones set here. The test then sets them again.
  let mut seen = false;
  for _ in 0..50
    {
    set_metric(&world, "DEMO", "v.vin", DEMO_VIN);
    set_metric(&world, "DEMO", "v.type", DEMO_TYPE);
    let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&reader)).await;
    assert_eq!(status, 200, "the public viewer reads the demo car: {body}");
    let public = body_of(&body);
    assert!(public.get("vin").is_none(), "the public viewer gets no vin member: {public}");
    assert!(public.get("vehicle_type").is_some(), "the public viewer gets the type: {public}");
    let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&admin)).await;
    assert_eq!(status, 200, "{body}");
    let full = body_of(&body);
    assert!(full["vin"].is_string(), "the administrator gets the vin: {full}");
    seen = public["vehicle_type"] == json!(DEMO_TYPE) && full["vehicle_type"] == json!(DEMO_TYPE) && full["vin"] == json!(DEMO_VIN);
    if seen
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  assert!(seen, "the VIN and the type set here are read back");
  finish(world).await;
  }

/// SPEC §33.5: `vehicles.list?metrics=` carries the asked metrics in the
/// order asked, leaves the missing ones out, counts a name asked once, and
/// changes no row without the parameter.
#[tokio::test]
async fn vehicles_list_metrics_exact_names()
  {
  let world = world("exact", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  vehicle(&world, "CAR2", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  set_metric(&world, "CAR1", "v.p.odometer", "12345");
  set_metric(&world, "CAR1", "v.e.temp", "20");
  let token = jwt(&world, "driver");
  let path = "/api/v2/vehicles?metrics=v.p.odometer,v.b.soc,v.does.not.exist";
  let (status, body) = api(world.http, "GET", path, Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  let body = body_of(&body);
  let metrics = row_of(&body, "CAR1")["metrics"].as_array().expect("metrics");
  assert_eq!(metrics.len(), 2, "the missing metric is left out: {body}");
  assert_eq!(metrics[0]["name"], json!("v.p.odometer"), "the order asked: {body}");
  assert_eq!(metrics[0]["value"], json!("12345"), "{body}");
  assert_eq!(metrics[1]["name"], json!("v.b.soc"), "{body}");
  assert_eq!(metrics[1]["value"], json!("86.5"), "{body}");
  assert!(metrics[0].get("source").is_none(), "no source in a list row: {body}");
  assert!(metrics[0].get("updated").is_some() && metrics[0].get("stale").is_some(), "{body}");
  // The row without any of the asked metrics carries an empty array.
  assert_eq!(row_of(&body, "CAR2")["metrics"], json!([]), "{body}");
  // A name asked twice counts once, at its first place.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles?metrics=v.b.soc,v.b.soc", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  let parsed = body_of(&body);
  let metrics = row_of(&parsed, "CAR1")["metrics"].as_array().expect("metrics");
  assert_eq!(metrics.len(), 1, "{body}");
  // Without the parameter the rows have no `metrics` member.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  let body = body_of(&body);
  assert!(row_of(&body, "CAR1").get("metrics").is_none(), "no metrics without the parameter: {body}");
  finish(world).await;
  }

/// SPEC §33.5: one `vehicles.list` subscription with `metrics` over 30 cars
/// is live: a metric change arrives as one row update.
#[tokio::test]
async fn vehicles_list_metrics_subscription_is_live()
  {
  let world = world("live", false).await;
  let driver = user(&world, "driver", false).await;
  for index in 1..=30
    {
    let id = format!("CAR{index:02}");
    vehicle(&world, &id, driver).await;
    set_metric(&world, &id, "v.b.soc", &format!("{index}"));
    }
  let token = jwt(&world, "driver");
  let mut socket = connect(world.http, &token).await;
  hello(&mut socket).await;
  let (sub, snapshot) = subscribe(&mut socket, 1, "vehicles.list", json!({"metrics": "v.b.soc"})).await;
  let items = snapshot["items"].as_array().expect("items");
  assert_eq!(items.len(), 30, "the whole fleet in one snapshot: {snapshot}");
  for item in items
    {
    assert_eq!(item["metrics"][0]["name"], json!("v.b.soc"), "{item}");
    }
  set_metric(&world, "CAR17", "v.b.soc", "99.5");
  let update = wait_update(&mut socket, &sub, 3).await;
  let changes = update["params"]["changes"].as_array().expect("changes");
  assert_eq!(changes.len(), 1, "one change, one row: {update}");
  assert_eq!(changes[0]["replace"]["key"], json!("CAR17"), "{update}");
  assert!(changes[0]["replace"].to_string().contains("99.5"), "the new value reached the subscriber: {update}");
  finish(world).await;
  }

/// SPEC §33.5: a grantee's `vehicles.list` with `metrics` writes the `view`
/// entry with detail `metrics`; without the parameter nothing is written.
#[tokio::test]
async fn vehicles_list_metrics_by_a_grantee_is_in_the_access_log()
  {
  let world = world("log", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  user(&world, "reader", false).await;
  grant(&world, "CAR1", "driver", "reader").await;
  let reader = jwt(&world, "reader");
  let owner = jwt(&world, "driver");
  // The grantee reads the list without `metrics`: nothing is logged.
  let (status, _) = api(world.http, "GET", "/api/v2/vehicles", Some(&reader)).await;
  assert_eq!(status, 200);
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1/access", Some(&owner)).await;
  assert_eq!(status, 200, "{body}");
    let parsed = body_of(&body);
  assert!(view_rows(&parsed).is_empty(), "a plain list is not a metrics read: {body}");
  // The same list with `metrics` is: one `view` row for the grantee.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles?metrics=v.b.soc", Some(&reader)).await;
  assert_eq!(status, 200, "{body}");
  world.server.handle.kernel().access_log().flush().await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1/access", Some(&owner)).await;
  assert_eq!(status, 200, "{body}");
  let parsed = body_of(&body);
  let views = view_rows(&parsed);
  assert_eq!(views.len(), 1, "one access period: {body}");
  assert_eq!(views[0]["actor"], json!("reader"), "{body}");
  assert_eq!(views[0]["actor_kind"], json!("grant"), "{body}");
  assert!(views[0]["detail"].as_str().unwrap_or("").contains("metrics"), "detail names the metrics read: {body}");
  finish(world).await;
  }

/// SPEC §33.5: a `vehicles.list` subscription, with and without `metrics`,
/// attaches no app peer to its vehicles.
#[tokio::test]
async fn vehicles_list_subscription_adds_no_app_peer()
  {
  let world = world("peer", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  let token = jwt(&world, "driver");
  let mut socket = connect(world.http, &token).await;
  hello(&mut socket).await;
  let (sub, snapshot) = subscribe(&mut socket, 1, "vehicles.list", json!({"metrics": "v.b.soc"})).await;
  assert_eq!(row_of(&snapshot, "CAR1")["connection"]["app_count"], json!(0), "{snapshot}");
  // The subscription is live, and still no peer after the update.
  set_metric(&world, "CAR1", "v.b.soc", "90");
  wait_update(&mut socket, &sub, 3).await;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["connection"]["app_count"], json!(0), "the list subscription kept the car idle: {body}");
  // The same without the `metrics` parameter.
  let (plain, _) = subscribe(&mut socket, 2, "vehicles.list", json!({})).await;
  let _ = plain;
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["connection"]["app_count"], json!(0), "{body}");
  finish(world).await;
  }

/// SPEC §33.5: `vehicle.metrics.list?names=` keeps exactly the asked
/// metrics on REST and in the subscription, and refuses `prefix` with it.
#[tokio::test]
async fn metrics_list_names_filter()
  {
  let world = world("names", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  set_metric(&world, "CAR1", "v.e.temp", "20");
  set_metric(&world, "CAR1", "v.p.odometer", "1234");
  let token = jwt(&world, "driver");
  // REST: only the metrics that exist, sorted by name, missing left out.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1/metrics?names=v.e.temp,v.b.soc,v.missing", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  let parsed = body_of(&body);
  let names: Vec<&str> = parsed["items"].as_array().expect("items").iter().filter_map(|item| item["name"].as_str()).collect();
  assert_eq!(names, vec!["v.b.soc", "v.e.temp"], "{body}");
  // `names` with `prefix` is refused, on REST.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1/metrics?names=v.b.soc&prefix=v.", Some(&token)).await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body_of(&body)["code"], json!("validation"), "{body}");
  assert_eq!(body_of(&body)["errors"][0]["pointer"], json!("/params/names"), "{body}");
  // Over the WebSocket: a call and a subscription, both filtered.
  let mut socket = connect(world.http, &token).await;
  hello(&mut socket).await;
  let reply = call(&mut socket, 2, "vehicle.metrics.list", json!({"vehicle_id": "CAR1", "names": "v.e.temp,v.b.soc,v.missing"})).await;
  let names: Vec<&str> = reply["result"]["items"].as_array().expect("items").iter().filter_map(|item| item["name"].as_str()).collect();
  assert_eq!(names, vec!["v.b.soc", "v.e.temp"], "{reply}");
  let reply = call(&mut socket, 3, "vehicle.metrics.list", json!({"vehicle_id": "CAR1", "names": "v.b.soc", "prefix": "v."})).await;
  assert_eq!(reply["error"]["data"]["problem"]["code"], json!("validation"), "{reply}");
  assert_eq!(reply["error"]["data"]["problem"]["errors"][0]["pointer"], json!("/params/names"), "{reply}");
  let (sub, snapshot) = subscribe(&mut socket, 4, "vehicle.metrics.list", json!({"vehicle_id": "CAR1", "names": "v.b.soc"})).await;
  let names: Vec<&str> = snapshot["items"].as_array().expect("items").iter().filter_map(|item| item["name"].as_str()).collect();
  assert_eq!(names, vec!["v.b.soc"], "{snapshot}");
  // A change of a metric that was not asked never reaches the subscriber.
  set_metric(&world, "CAR1", "v.e.temp", "25");
  wait_silence(&mut socket, &sub, "v.e.temp", 400).await;
  // A change of an asked metric does.
  set_metric(&world, "CAR1", "v.b.soc", "90");
  let update = wait_update(&mut socket, &sub, 3).await;
  assert!(update["params"].to_string().contains("90"), "{update}");
  finish(world).await;
  }

/// SPEC §33.5: more names than `limits.list_metrics_max` (16) on
/// `vehicles.list?metrics=` is `400`; 16 names pass.
#[tokio::test]
async fn limit_list_metrics_max()
  {
  let world = world("limit-metrics", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  let token = jwt(&world, "driver");
  // The normal path first: 16 names pass.
  let names: Vec<String> = (0..16).map(|index| format!("z.a.{index:02}")).collect();
  let path = format!("/api/v2/vehicles?metrics={}", names.join(","));
  let (status, body) = api(world.http, "GET", &path, Some(&token)).await;
  assert_eq!(status, 200, "16 names are accepted: {body}");
  // One more is refused with the parameter's pointer.
  let names: Vec<String> = (0..17).map(|index| format!("z.a.{index:02}")).collect();
  let path = format!("/api/v2/vehicles?metrics={}", names.join(","));
  let (status, body) = api(world.http, "GET", &path, Some(&token)).await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body_of(&body)["code"], json!("validation"), "{body}");
  assert_eq!(body_of(&body)["errors"][0]["pointer"], json!("/params/metrics"), "{body}");
  finish(world).await;
  }

/// SPEC §33.5: more names than `limits.metric_names_max` (64) on
/// `vehicle.metrics.list?names=` is `400`; 64 names pass.
#[tokio::test]
async fn limit_metric_names_max()
  {
  let world = world("limit-names", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  let token = jwt(&world, "driver");
  // The normal path first: 64 names pass, `v.b.soc` among them.
  let names: Vec<String> = (0..63).map(|index| format!("z.a.{index:02}")).collect();
  let path = format!("/api/v2/vehicles/CAR1/metrics?names={},v.b.soc", names.join(","));
  let (status, body) = api(world.http, "GET", &path, Some(&token)).await;
  assert_eq!(status, 200, "64 names are accepted: {body}");
  let parsed = body_of(&body);
  let names: Vec<&str> = parsed["items"].as_array().expect("items").iter().filter_map(|item| item["name"].as_str()).collect();
  assert_eq!(names, vec!["v.b.soc"], "only the metrics that exist: {body}");
  // One more is refused with the parameter's pointer.
  let names: Vec<String> = (0..64).map(|index| format!("z.a.{index:02}")).collect();
  let path = format!("/api/v2/vehicles/CAR1/metrics?names={},v.b.soc", names.join(","));
  let (status, body) = api(world.http, "GET", &path, Some(&token)).await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body_of(&body)["code"], json!("validation"), "{body}");
  assert_eq!(body_of(&body)["errors"][0]["pointer"], json!("/params/names"), "{body}");
  finish(world).await;
  }

/// SPEC §33.5: a name that starts with `v2.` (the internal metrics) is
/// refused on both parameters, with the parameter's pointer.
#[tokio::test]
async fn metrics_names_refuse_v2_names()
  {
  let world = world("v2-names", false).await;
  let driver = user(&world, "driver", false).await;
  vehicle(&world, "CAR1", driver).await;
  set_metric(&world, "CAR1", "v.b.soc", "86.5");
  let token = jwt(&world, "driver");
  // The normal path first: a real name passes.
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1/metrics?names=v.b.soc", Some(&token)).await;
  assert_eq!(status, 200, "{body}");
  // The internal metrics of both parameters are refused.
  for (path, pointer) in
    [
    ("/api/v2/vehicles/CAR1/metrics?names=v.b.soc,v2.S.1", "/params/names"),
    ("/api/v2/vehicles?metrics=v2.S.1", "/params/metrics"),
    ("/api/v2/vehicles?metrics=v.b.soc,v2.x", "/params/metrics"),
    ]
    {
    let (status, body) = api(world.http, "GET", path, Some(&token)).await;
    assert_eq!(status, 400, "{path}: {body}");
    assert_eq!(body_of(&body)["code"], json!("validation"), "{path}: {body}");
    assert_eq!(body_of(&body)["errors"][0]["pointer"], json!(pointer), "{path}: {body}");
    }
  finish(world).await;
  }
