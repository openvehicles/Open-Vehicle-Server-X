// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `vehicles.list` subscriptions follow the catalog: a vehicle created,
//! deleted or moved after the subscription started reaches the subscriber as
//! `add` or `delete` (SPEC §8.4, `docs/api/ws-v2.asyncapi.yaml`).

use std::net::SocketAddr;
use std::path::PathBuf;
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
  };

const ACCOUNT_PW: &str = "pass-1234567";
const VEHICLE_PW: &str = "carpass12";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  driver: String,
  admin: String,
  bob: String,
  }

/// A fresh temporary directory for one server's data, labelled by the test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-ws-veh-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP-only config with the limits raised.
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
  config.limits.ws_ping_seconds = 30;
  config.limits.ws_idle_seconds = 30;
  config
  }

/// A user with the standard password; `admin` sets the admin flag.
async fn user(server: &Running, name: &str, admin: bool) -> i64
  {
  let user = server.handle.kernel().registry().create_user(&NewUser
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
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  user.id
  }

/// A vehicle owned by `owner`, sealed with the standard vehicle password.
async fn vehicle(server: &Running, id: &str, owner_id: i64)
  {
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password(id, VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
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

/// A server with `driver`, `bob` and admin `root`, each as a bearer token,
/// and `DEMO` owned by the driver.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  let driver = user(&server, "driver", false).await;
  let _bob = user(&server, "bob", false).await;
  let _root = user(&server, "root", true).await;
  vehicle(&server, "DEMO", driver).await;
  let driver_token = token(&server, "driver", "write");
  let admin_token = token(&server, "root", "write");
  let bob_token = token(&server, "bob", "write");
  World
    {
    server,
    dir,
    http,
    driver: driver_token,
    admin: admin_token,
    bob: bob_token,
    }
  }

/// A bearer token for the account with the given permissions.
fn token(server: &Running, name: &str, permit: &str) -> String
  {
  server.handle.auth().issue_jwt(name, permit).expect("jwt").expose().to_string()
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

/// The `session.hello`, with the token in the params when given.
async fn hello(socket: &mut Sock, token: Option<&str>) -> Value
  {
  let mut params = json!({"api_version": 1, "client": "ws-veh-test"});
  if let Some(token) = token
    {
    params["token"] = json!(token);
    }
  send_text(socket, &rpc(json!(0), "session.hello", params)).await;
  let reply = next_json(socket).await;
  assert_eq!(reply["id"], 0, "{reply}");
  reply
  }

/// One JSON-RPC call; the reply with the same id, skipping others.
async fn call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  send_text(socket, &rpc(json!(id), method, params)).await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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

/// Subscribes to `vehicles.list` and returns `(subscription, snapshot)`.
async fn subscribe(socket: &mut Sock, id: i64) -> (String, Value)
  {
  let created = call(socket, id, "subscription.create", json!({"method": "vehicles.list", "params": {}})).await;
  assert!(created.get("result").is_some(), "{created}");
  let sub = created["result"]["subscription"].as_str().unwrap().to_string();
  (sub, created["result"]["snapshot"].clone())
  }

/// The next `subscription.update` of `sub`, within `seconds`.
async fn wait_update(socket: &mut Sock, sub: &str, seconds: u64) -> Value
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "no update for {sub}");
    let value = next_json(socket).await;
    if value["method"] == "subscription.update" && value["params"]["subscription"] == *sub
      {
      return value;
      }
    }
  }

/// Asserts no `subscription.update` of `sub` mentions `key` within `ms`.
async fn wait_silence(socket: &mut Sock, sub: &str, key: &str, ms: u64)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
  while tokio::time::Instant::now() < deadline
    {
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    let value = match timeout(left, next_json(socket)).await
      {
      Err(_) => return,
      Ok(value) => value,
      };
    if value["method"] == "subscription.update" && value["params"]["subscription"] == *sub
      {
      let text = value["params"]["changes"].to_string();
      assert!(!text.contains(key), "a stranger's vehicle reached the subscriber: {value}");
      }
    }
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

/// The update's change records, empty when there are none.
fn changes_of(update: &Value) -> Vec<Value>
  {
  update["params"]["changes"].as_array().cloned().unwrap_or_default()
  }

/// Asserts the update is exactly one `add` of `key`.
fn one_add(update: &Value, key: &str)
  {
  let adds: Vec<Value> = changes_of(update).into_iter().filter(|change| change.get("add").is_some()).collect();
  assert_eq!(adds.len(), 1, "{update}");
  assert_eq!(adds[0]["add"]["key"], key, "{update}");
  assert_eq!(adds[0]["add"]["row"]["id"], key, "{update}");
  }

/// Asserts the update is exactly one `delete` of `key`.
fn one_delete(update: &Value, key: &str)
  {
  let deletes: Vec<Value> = changes_of(update).into_iter().filter(|change| change.get("delete").is_some()).collect();
  assert_eq!(deletes.len(), 1, "{update}");
  assert_eq!(deletes[0]["delete"]["key"], key, "{update}");
  }

/// `vehicles.create` over REST; the status code only.
async fn create_rest(world: &World, token: &str, body: Value) -> u16
  {
  let head = format!("POST /api/v2/vehicles HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json");
  let answer = http(world.http, &head, &body.to_string()).await;
  status_of(&answer)
  }

#[tokio::test]
async fn ws_vehicles_list_adds_vehicle_created_after_subscribe()
  {
  let world = world().await;
  let mut socket = connect(world.http, Some(&world.driver)).await;
  hello(&mut socket, None).await;
  let (sub, snapshot) = subscribe(&mut socket, 1).await;
  // The normal path first: the snapshot holds the vehicle that existed.
  assert!(snapshot["items"].as_array().expect("items").iter().any(|item| item["id"] == "DEMO"), "{snapshot}");
  assert_eq!(create_rest(&world, &world.driver, json!({"id": "CAR2"})).await, 201);
  let update = wait_update(&mut socket, &sub, 2).await;
  one_add(&update, "CAR2");
  finish(world).await;
  }

#[tokio::test]
async fn ws_vehicles_list_admin_create_for_user_adds()
  {
  let world = world().await;
  let mut socket = connect(world.http, Some(&world.driver)).await;
  hello(&mut socket, None).await;
  let (sub, snapshot) = subscribe(&mut socket, 1).await;
  assert!(snapshot["items"].as_array().expect("items").iter().any(|item| item["id"] == "DEMO"), "{snapshot}");
  assert_eq!(create_rest(&world, &world.admin, json!({"id": "FORB", "username": "driver"})).await, 201);
  let update = wait_update(&mut socket, &sub, 2).await;
  one_add(&update, "FORB");
  finish(world).await;
  }

#[tokio::test]
async fn ws_vehicles_list_delete_and_owner_change()
  {
  let world = world().await;
  let mut driver_sock = connect(world.http, Some(&world.driver)).await;
  hello(&mut driver_sock, None).await;
  let (driver_sub, _) = subscribe(&mut driver_sock, 1).await;
  let mut bob_sock = connect(world.http, Some(&world.bob)).await;
  hello(&mut bob_sock, None).await;
  let (bob_sub, _) = subscribe(&mut bob_sock, 1).await;

  // Delete: the owner's list loses the row and the subscription lives on.
  let head = format!("DELETE /api/v2/vehicles/DEMO HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", world.admin);
  let answer = http(world.http, &head, "").await;
  assert_eq!(status_of(&answer), 204, "{answer}");
  let update = wait_update(&mut driver_sock, &driver_sub, 2).await;
  one_delete(&update, "DEMO");

  // The normal path again: a create still reaches both watchers of nobody.
  assert_eq!(create_rest(&world, &world.admin, json!({"id": "MOVE1", "username": "driver"})).await, 201);
  let update = wait_update(&mut driver_sock, &driver_sub, 2).await;
  one_add(&update, "MOVE1");
  wait_silence(&mut bob_sock, &bob_sub, "MOVE1", 400).await;

  // Owner change: the old owner's list loses the row, the new owner's gains it.
  let head = format!("PATCH /api/v2/vehicles/MOVE1 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Type: application/merge-patch+json", world.admin);
  let answer = http(world.http, &head, &json!({"username": "bob"}).to_string()).await;
  assert_eq!(status_of(&answer), 200, "{answer}");
  let update = wait_update(&mut driver_sock, &driver_sub, 2).await;
  one_delete(&update, "MOVE1");
  let update = wait_update(&mut bob_sock, &bob_sub, 2).await;
  one_add(&update, "MOVE1");
  finish(world).await;
  }

#[tokio::test]
async fn ws_vehicles_list_other_user_vehicle_not_sent()
  {
  let world = world().await;
  let mut socket = connect(world.http, Some(&world.driver)).await;
  hello(&mut socket, None).await;
  let (sub, snapshot) = subscribe(&mut socket, 1).await;
  assert!(snapshot["items"].as_array().expect("items").iter().any(|item| item["id"] == "DEMO"), "{snapshot}");
  // The normal path first: the driver's own create is delivered.
  assert_eq!(create_rest(&world, &world.driver, json!({"id": "CAR2"})).await, 201);
  let update = wait_update(&mut socket, &sub, 2).await;
  one_add(&update, "CAR2");
  // A stranger's vehicle never reaches the subscriber.
  assert_eq!(create_rest(&world, &world.bob, json!({"id": "BOB2"})).await, 201);
  wait_silence(&mut socket, &sub, "BOB2", 1200).await;
  finish(world).await;
  }

/// SPEC §33.14: a new appearance reaches the open list and the open vehicle
/// page of another client at once, and not only when the module reports.
#[tokio::test]
async fn appearance_reaches_open_subscriptions()
  {
  let world = world().await;
  let mut viewer = connect(world.http, Some(&world.driver)).await;
  hello(&mut viewer, None).await;
  let (list, snapshot) = subscribe(&mut viewer, 1).await;
  let row = snapshot["items"].as_array().expect("items").iter().find(|item| item["id"] == "DEMO").expect("DEMO").clone();
  assert_eq!(row["appearance"], json!({"model": null, "paint": null, "wheels": null}), "{row}");
  let created = call(&mut viewer, 2, "subscription.create", json!({"method": "vehicle.get", "params": {"vehicle_id": "DEMO"}})).await;
  let page = created["result"]["subscription"].as_str().expect("subscription").to_string();

  let mut editor = connect(world.http, Some(&world.driver)).await;
  hello(&mut editor, None).await;
  let saved = call(&mut editor, 1, "vehicle.update", json!({"vehicle_id": "DEMO", "body": {"appearance": {"paint": "#1f5fd0"}}})).await;
  assert_eq!(saved["result"]["appearance"]["paint"], "#1f5fd0", "{saved}");

  let mut waiting = vec![list, page];
  while !waiting.is_empty()
    {
    let update = next_json(&mut viewer).await;
    if update["method"] == "subscription.update" && update["params"]["changes"].to_string().contains("#1f5fd0")
      {
      waiting.retain(|sub| update["params"]["subscription"] != **sub);
      }
    }
  finish(world).await;
  }
