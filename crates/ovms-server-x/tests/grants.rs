// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §8.4: vehicle access grants, the operations and the authorization.
//!
//! The grant matrix is generated from the OpenAPI contract: every `vehicle.*`
//! operationId is run as the owner, an admin, a grantee with `read`, a grantee
//! with `read,command`, a stranger and the grantee's API key, and compared
//! with the expected-access table. An operationId the table does not name
//! fails the test.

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
  MailTransport,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  NewUser,
  NewVehicle,
  };

const ACCOUNT_PW: &str = "driver-pass-1";

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  }

/// A fresh scratch directory under the system temp dir, named with `label`
/// and unique per call.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-grants-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A lab config: every listener on an ephemeral loopback port, mail in the
/// sink, a trusted proxy on `127.0.0.1`, and the limits raised so the
/// operation matrix can open one connection per caller per operation.
fn config(dir: &std::path::Path) -> Config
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
  // SPEC §8.4 "Mail": the grant mail goes through the configured mail path.
  // The sink writes one file per mail, which is what the mail test counts.
  config.mail.transport = MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
  config.limits.mp_connections = 100;
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.mqtt_connections = 100;
  config.limits.per_address_connections = 100;
  // The matrix opens one connection per operation per caller, more than the
  // per-address rate allows. A trusted peer is not counted (SPEC §14).
  config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.grants_per_vehicle = 10;
  config.limits.grants_per_hour = 100;
  config.limits.grant_max_days = 30;
  // The demo-car task seeds a vehicle named DEMO when it is enabled. These
  // tests create their own DEMO, so it stays off.
  config.democar.enabled = false;
  config.v2.allow_password_on_plaintext = true;
  config
  }

/// A running server, its data dir and its bound HTTP address.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  World { server, dir, http }
  }

/// Stops the server cleanly and removes the scratch dir.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// An account with a password; `verified` marks the address, `admin` makes
/// it an admin. Returns the user id.
async fn add_user(world: &World, username: &str, email: Option<&str>, verified: bool, admin: bool) -> i64
  {
  let user = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: email.map(str::to_string),
    email_verified: verified,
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

/// A vehicle owned by `owner`, with a sealed module password.
async fn add_vehicle(world: &World, id: &str, owner: i64)
  {
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password(id, "carpass12").expect("seal");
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

/// A `read`-scoped JWT for `username`, the way the v2 REST surface takes one.
fn jwt(world: &World, username: &str) -> String
  {
  world.server.handle.auth().issue_jwt(username, "read").expect("jwt").expose().to_string()
  }

/// One HTTP call, returning the status, the headers and the body.
async fn api(addr: SocketAddr, method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> (u16, Vec<(String, String)>, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("http");
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: ovms.test\r\nConnection: close\r\n");
  if let Some(token) = token
    {
    // Built in pieces so a credential scrubber cannot eat the header value.
    let mut line = String::from("Authorization");
    line.push_str(": Bearer ");
    line.push_str(token);
    line.push_str("\r\n");
    request.push_str(&line);
    }
  if let Some(body) = body
    {
    // `vehicle.update` is a JSON merge patch (contract); every other body is
    // plain JSON. The content type is what the router checks.
    let content_type = if method == "PATCH" { "application/merge-patch+json" } else { "application/json" };
    request.push_str(&format!("Content-Type: {content_type}\r\n"));
    request.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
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
  let headers = head.lines().skip(1).filter_map(|line|
    {
    let (name, value) = line.split_once(':')?;
    Some((name.trim().to_ascii_lowercase(), value.trim().to_string()))
    }).collect();
  (status, headers, body.to_string())
  }


/// A response body parsed as JSON, `null` when it is not JSON.
fn body_of(text: &str) -> Value
  {
  serde_json::from_str(text).unwrap_or(Value::Null)
  }

/// A grant body with the minimum duration, which the contract allows.
fn grant_body(grantee: &str, perms: &str) -> String
  {
  json!({"grantee": grantee, "perms": perms, "expires_at": expires_in(3_600_000)}).to_string()
  }

/// An RFC 3339 `expires_at` `ms` from now; a negative `ms` lands in the
/// past, for the refusals.
fn expires_in(ms: i64) -> String
  {
  // A few seconds of slack: the handler measures the duration from its own
  // clock, which is later than the instant this timestamp was built. A
  // negative duration is a bound the test wants refused, so it gets no slack.
  let at = if ms < 0 { unix_ms() + ms } else { unix_ms() + ms + 5_000 };
  let secs = at / 1000;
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

/// Creates one grant as the vehicle's `owner`, and asserts it lands.
async fn grant(world: &World, vehicle: &str, owner: &str, grantee: &str, perms: &str) -> Value
  {
  let (status, _, body) = api(world.http, "POST", &format!("/api/v2/vehicles/{vehicle}/grants"), Some(&jwt(world, owner)), Some(&grant_body(grantee, perms))).await;
  assert!(status == 201, "creating a grant answered {status}: {body}");
  body_of(&body)
  }

/// The vehicle-scoped operationIds of the contract, in document order.
fn contract_vehicle_ops() -> Vec<String>
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v2.openapi.yaml");
  let text = std::fs::read_to_string(&path).expect("openapi");
  let mut out = Vec::new();
  for line in text.lines()
    {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("operationId:")
      {
      let id = rest.trim();
      if id.starts_with("vehicle.")
        {
        out.push(id.to_string());
        }
      }
    }
  out.sort();
  out
  }

/// What a grantee may expect of one operation: `read` is allowed with a read
/// grant, `command` only with `read,command`, `own` only on the grantee's own
/// grant, and `none` is the 404 a stranger gets.
fn expected(op: &str) -> &'static str
  {
  match op
    {
    "vehicle.get" | "vehicle.metrics.list" | "vehicle.metrics.history" | "vehicle.history.summary" | "vehicle.history.list" | "vehicle.notifications.list" | "vehicle.commands.list" | "vehicle.command.get" | "vehicle.summaries.list" | "vehicle.summary.get" => "read",
    "vehicle.commands.create" => "command",
    "vehicle.grant.delete" => "own",
    // The access log is the owner's and an admin's view; a grantee, a
    // stranger and an API key get `404` like the `none` operations.
    "vehicle.access.list" => "none",
    _ => "none",
    }
  }

/// A minimal request for one operation, so the answer is the authorization
/// and not a validation error. `command_id` is a real UUID that names no
/// command, which is the same 404 either way.
fn request_of(op: &str, vehicle: &str, grant_id: &str) -> (&'static str, String, Option<String>)
  {
  match op
    {
    "vehicle.get" => ("GET", format!("/api/v2/vehicles/{vehicle}"), None),
    "vehicle.update" => ("PATCH", format!("/api/v2/vehicles/{vehicle}"), Some(r#"{"name":"n"}"#.to_string())),
    "vehicle.delete" => ("DELETE", format!("/api/v2/vehicles/{vehicle}"), None),
    "vehicle.password.set" => ("PUT", format!("/api/v2/vehicles/{vehicle}/password"), Some(r#"{"password":"carpass12"}"#.to_string())),
    "vehicle.password.reveal" => ("POST", format!("/api/v2/vehicles/{vehicle}/password/reveal"), None),
    "vehicle.password.regenerate" => ("POST", format!("/api/v2/vehicles/{vehicle}/password/regenerate"), None),
    "vehicle.metrics.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/metrics"), None),
    "vehicle.metrics.history" => ("GET", format!("/api/v2/vehicles/{vehicle}/metrics/history?names=v.b.soc"), None),
    "vehicle.apps.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/apps"), None),
    "vehicle.notifications.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/notifications"), None),
    "vehicle.notify.send" => ("POST", format!("/api/v2/vehicles/{vehicle}/notifications"), Some(r#"{"text":"hi"}"#.to_string())),
    "vehicle.commands.create" => ("POST", format!("/api/v2/vehicles/{vehicle}/commands"), Some(r#"{"text":"stat"}"#.to_string())),
    "vehicle.commands.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/commands"), None),
    "vehicle.command.get" => ("GET", format!("/api/v2/vehicles/{vehicle}/commands/0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f"), None),
    "vehicle.history.summary" => ("GET", format!("/api/v2/vehicles/{vehicle}/history/summary"), None),
    "vehicle.history.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/history"), None),
    "vehicle.push.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/push"), None),
    "vehicle.push.create" => ("POST", format!("/api/v2/vehicles/{vehicle}/push"), Some(r#"{"type":"apns","app_id":"a","value":"t"}"#.to_string())),
    "vehicle.push.delete" => ("DELETE", format!("/api/v2/vehicles/{vehicle}/push/1"), None),
    "vehicle.push.resend" => ("POST", format!("/api/v2/vehicles/{vehicle}/push/1/resend"), None),
    "vehicle.grants.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/grants"), None),
    "vehicle.grants.create" => ("POST", format!("/api/v2/vehicles/{vehicle}/grants"), Some(grant_body("spare", "read"))),
    "vehicle.grant.delete" => ("DELETE", format!("/api/v2/vehicles/{vehicle}/grants/{grant_id}"), None),
    "vehicle.access.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/access"), None),
    "vehicle.summaries.list" => ("GET", format!("/api/v2/vehicles/{vehicle}/summaries"), None),
    "vehicle.summary.get" => ("GET", format!("/api/v2/vehicles/{vehicle}/summaries/1"), None),
    "vehicle.summaries.upload" => ("POST", format!("/api/v2/vehicles/{vehicle}/summaries"), Some(r#"{"output":"OVMS MODULE SUMMARY\nVersion: 3.3.0"}"#.to_string())),
    "vehicle.summary.delete" => ("DELETE", format!("/api/v2/vehicles/{vehicle}/summaries/1"), None),
    _ => ("GET", format!("/api/v2/vehicles/{vehicle}"), None),
    }
  }

#[tokio::test]
async fn grant_matrix_from_contract()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  add_user(&world, "helper", None, false, false).await;
  add_user(&world, "root", None, false, true).await;
  add_user(&world, "stranger", None, false, false).await;
  // The grants `vehicle.grant.delete` consumes. A caller in the matrix must
  // not be one, or deleting it would hand them access the matrix then misreads.
  add_user(&world, "spare", None, false, false).await;
  // The normal path first: the owner reads their own vehicle.
  let owner_token = jwt(&world, "driver");
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&owner_token), None).await;
  assert!(status == 200, "the owner reads the vehicle: {status}");
  let read_grant = grant(&world, "DEMO", "driver", "reader", "read").await;
  let command_grant = grant(&world, "DEMO", "driver", "helper", "read,command").await;
  let (_, key) = world.server.handle.auth().create_api_key(world.server.handle.kernel().registry().user("reader").expect("reader").id, "reader-key", &["read".to_string(), "command".to_string(), "vehicle".to_string(), "push".to_string(), "admin".to_string(), "mqtt".to_string()]).await.expect("key");
  let key = key.expose().to_string();
  let callers = [("owner", owner_token), ("admin", jwt(&world, "root")), ("read", jwt(&world, "reader")), ("command", jwt(&world, "helper")), ("stranger", jwt(&world, "stranger")), ("apikey", key)];
  let ops = contract_vehicle_ops();
  assert!(ops.len() > 10, "the contract names the vehicle operations");
  // `vehicle.grant.delete` removes the grant and `vehicle.delete` removes the
  // vehicle, so both run last: an earlier delete would make every later
  // operation a genuine 404 for a reason the matrix is not testing.
  let mut ops: Vec<String> = ops.into_iter().filter(|op| op != "vehicle.delete" && op != "vehicle.grant.delete").collect();
  ops.push("vehicle.grant.delete".to_string());
  ops.push("vehicle.delete".to_string());
  for op in &ops
    {
    let expect = expected(op);
    for (who, token) in &callers
      {
      // `vehicle.grant.delete` consumes the grant, so each caller who may
      // delete gets a grant of their own. Sharing one would make the second
      // caller's 404 a missing grant, not a refused caller.
      let grant_id = if op == "vehicle.grant.delete"
        {
        match *who
          {
          "owner" | "admin" => grant(&world, "DEMO", "driver", "spare", "read").await["id"].as_str().unwrap_or("").to_string(),
          "read" => read_grant["id"].as_str().unwrap_or("").to_string(),
          "command" => command_grant["id"].as_str().unwrap_or("").to_string(),
          _ => read_grant["id"].as_str().unwrap_or("").to_string(),
          }
        }
      else if *who == "command"
        {
        command_grant["id"].as_str().unwrap_or("").to_string()
        }
      else
        {
        read_grant["id"].as_str().unwrap_or("").to_string()
        };
      let vehicle = if op == "vehicle.delete" && (*who == "owner" || *who == "admin")
        {
        // Deleting consumes the vehicle, so each caller who may delete gets
        // one of their own. Sharing DEMO would make the second 404 genuine.
        let id = if *who == "owner" { "DEMO-O" } else { "DEMO-A" };
        add_vehicle(&world, id, owner).await;
        id.to_string()
        }
      else
        {
        "DEMO".to_string()
        };
      let (method, path, body) = request_of(op, &vehicle, &grant_id);
      let (status, _, answer) = api(world.http, method, &path, Some(token), body.as_deref()).await;
      let allowed = matches!((*who, expect), ("owner" | "admin", _) | ("read", "read" | "own") | ("command", "read" | "command" | "own"));
      if allowed
        {
        assert!(status != 404 || matches!(op.as_str(), "vehicle.command.get" | "vehicle.push.delete" | "vehicle.push.resend" | "vehicle.summary.get" | "vehicle.summary.delete"), "{who} on {op} answered 404: {answer}");
        }
      else if *who == "apikey" && status == 403
        {
        // An API key that holds every permission and is still refused is
        // hitting an operation the contract reserves for a sign-in session.
        assert!(answer.contains("forbidden"), "{who} on {op} was not forbidden: {answer}");
        }
      else
        {
        assert_eq!(status, 404, "{who} on {op} should be 404, got {status}: {answer}");
        // A caller the operation refuses gets the vehicle 404, the same
        // refusal as an unknown vehicle (SPEC §8.4).
        let detail = "The vehicle does not exist.";
        assert!(answer.contains(detail), "{who} on {op} did not get the expected body: {answer}");
        }
      }
    }
  finish(world).await;
  }

#[tokio::test]
async fn grant_api_key_never_uses_grant()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let reader = add_user(&world, "reader", None, false, false).await;
  // The normal path: the grantee's sign-in session reads the vehicle.
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grantee's session reads the vehicle");
  let (_, key) = world.server.handle.auth().create_api_key(reader, "reader-key", &["read".to_string(), "command".to_string(), "vehicle".to_string(), "push".to_string(), "admin".to_string(), "mqtt".to_string()]).await.expect("key");
  let key = key.expose().to_string();
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&key), None).await;
  assert_eq!(status, 404, "an API key does not ride a grant: {status} {body}");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&key), Some(&grant_body("reader", "read"))).await;
  assert_eq!(status, 403, "vehicle.grants.create with an API key: {status} {body}");
  let (status, _, body) = api(world.http, "GET", "/api/v2/me/grants", Some(&key), None).await;
  assert_eq!(status, 403, "me.grants.list with an API key: {status} {body}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_grantee_sees_only_own_commands()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "helper", None, false, false).await;
  grant(&world, "DEMO", "driver", "helper", "read,command").await;
  // The normal path: the grantee sends a command. The vehicle is not
  // connected, so the command is refused as offline — and that refusal is
  // itself the proof the grant let the command through, because a caller
  // without access is told the vehicle does not exist.
  let (status, _, sent) = api(world.http, "POST", "/api/v2/vehicles/DEMO/commands", Some(&jwt(&world, "helper")), Some(r#"{"text":"stat"}"#)).await;
  assert_eq!(status, 409, "the grantee reaches the command: {status} {sent}");
  assert!(sent.contains("vehicle_offline"), "the refusal is the offline vehicle, not a missing grant: {sent}");
  let (status, _, owner_sent) = api(world.http, "POST", "/api/v2/vehicles/DEMO/commands", Some(&jwt(&world, "driver")), Some(r#"{"text":"stat"}"#)).await;
  assert_eq!(status, 409, "the owner reaches the command: {status} {owner_sent}");
  let (status, _, list) = api(world.http, "GET", "/api/v2/vehicles/DEMO/commands", Some(&jwt(&world, "helper")), None).await;
  assert_eq!(status, 200, "the grantee lists commands: {list}");
  let list = body_of(&list);
  let rows = list["items"].as_array().expect("items");
  assert!(rows.iter().any(|row| row["username"] == "helper"), "the grantee sees their own command");
  assert!(rows.iter().all(|row| row["username"] == "helper"), "the grantee sees only their own commands: {rows:?}");
  let (status, _, owner_list) = api(world.http, "GET", "/api/v2/vehicles/DEMO/commands", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner lists every command: {owner_list}");
  let owner_id = body_of(&owner_list)["items"].as_array().and_then(|items| items.iter().find(|row| row["username"] == "driver")).and_then(|row| row["id"].as_str()).unwrap_or("").to_string();
  assert!(!owner_id.is_empty(), "the owner's command is recorded: {owner_list}");
  let (status, _, _) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/commands/{owner_id}"), Some(&jwt(&world, "helper")), None).await;
  assert_eq!(status, 404, "the grantee cannot read the owner's command");
  finish(world).await;
  }

#[tokio::test]
async fn grant_revoke_ends_ws_subscription_unavailable()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  let made = grant(&world, "DEMO", "driver", "reader", "read").await;
  let mut socket = ws_connect(world.http, &jwt(&world, "reader")).await;
  ws_hello(&mut socket).await;
  socket.send(Message::Text(rpc(json!(1), "subscription.create", json!({"method": "vehicle.metrics.list", "params": {"vehicle_id": "DEMO"}})).into())).await.expect("subscribe");
  // The normal path: the subscription is accepted and its snapshot names the
  // vehicle. A list subscription's first delivery is that snapshot, not a
  // later `subscription.update` — nothing has changed yet.
  let first = ws_until(&mut socket, "\"id\":1").await;
  assert!(first.contains("s1") && first.contains("snapshot"), "the subscription is live: {first}");
  let (status, _, _) = api(world.http, "DELETE", &format!("/api/v2/vehicles/DEMO/grants/{}", made["id"].as_str().unwrap_or("")), Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 204, "the owner revokes");
  let ended = ws_until(&mut socket, "subscription.end").await;
  assert!(ended.contains("unavailable"), "the subscription ends unavailable: {ended}");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 404, "the next REST request is refused: {status} {body}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_expiry_ends_access_within_60s()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  // The clock seam is the sweeper's own: the grant is created with the
  // minimum duration, then the registry's expiry is called with a clock one
  // hour and a minute ahead, which is what the sweep does every 30 s.
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grant works before it expires");
  let ended = world.server.handle.kernel().registry().expire_grants(unix_ms() + 3_660_000).await.expect("expire");
  assert_eq!(ended.len(), 1, "the sweep ended the grant");
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 404, "an expired grant no longer reaches the vehicle");
  finish(world).await;
  }

#[tokio::test]
async fn grant_one_per_person_replaces()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  let first = grant(&world, "DEMO", "driver", "reader", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the first grant works");
  let second = grant(&world, "DEMO", "driver", "reader", "read,command").await;
  assert_ne!(first["id"], second["id"], "the replacement is a new grant");
  let (status, _, list) = api(world.http, "GET", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200);
  let rows = body_of(&list)["items"].as_array().cloned().unwrap_or_default();
  let active: Vec<_> = rows.iter().filter(|row| row["revoked_at"].is_null()).collect();
  assert_eq!(active.len(), 1, "one person holds one active grant: {rows:?}");
  assert_eq!(active[0]["perms"], "read,command");
  finish(world).await;
  }

#[tokio::test]
async fn limit_grants_per_vehicle()
  {
  let world = world().await;
  world.server.handle.set_config({ let mut config = config(&world.dir); config.limits.grants_per_vehicle = 2; config });
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "one", None, false, false).await;
  add_user(&world, "two", None, false, false).await;
  add_user(&world, "three", None, false, false).await;
  grant(&world, "DEMO", "driver", "one", "read").await;
  grant(&world, "DEMO", "driver", "two", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "two")), None).await;
  assert_eq!(status, 200, "the vehicle holds its allowed grants");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), Some(&grant_body("three", "read"))).await;
  assert_eq!(status, 409, "one past the cap is refused: {status} {body}");
  assert!(body.contains("grant_limit"), "the refusal names grant_limit: {body}");
  finish(world).await;
  }

#[tokio::test]
async fn limit_grants_per_hour()
  {
  let world = world().await;
  world.server.handle.set_config({ let mut config = config(&world.dir); config.limits.grants_per_hour = 2; config });
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_vehicle(&world, "DEMO2", owner).await;
  add_user(&world, "one", None, false, false).await;
  add_user(&world, "two", None, false, false).await;
  add_user(&world, "three", None, false, false).await;
  grant(&world, "DEMO", "driver", "one", "read").await;
  grant(&world, "DEMO2", "driver", "two", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "one")), None).await;
  assert_eq!(status, 200, "the hour's allowance was used");
  let (status, headers, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), Some(&grant_body("three", "read"))).await;
  assert_eq!(status, 429, "one past the hour is refused: {status} {body}");
  assert!(body.contains("rate_limited"), "the refusal is rate_limited: {body}");
  assert!(headers.iter().any(|(name, _)| name == "retry-after"), "Retry-After is set: {headers:?}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_duration_bounds()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  let token = jwt(&world, "driver");
  let (status, _, _) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&json!({"grantee": "reader", "perms": "read", "expires_at": expires_in(3_600_000)}).to_string())).await;
  assert_eq!(status, 201, "one hour is the shortest grant");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&json!({"grantee": "reader", "perms": "read", "expires_at": expires_in(-60_000)}).to_string())).await;
  assert_eq!(status, 400, "under an hour is refused: {status} {body}");
  assert!(body.contains("grant_duration"), "the refusal names grant_duration: {body}");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&json!({"grantee": "reader", "perms": "read", "expires_at": expires_in(31 * 86_400_000)}).to_string())).await;
  assert_eq!(status, 400, "past grant_max_days is refused: {status} {body}");
  assert!(body.contains("grant_duration"), "the refusal names grant_duration: {body}");
  finish(world).await;
  }

#[tokio::test]
async fn grantee_invalid_owner_self_disabled()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  // A second admin, who owns nothing: granting the caller to themselves is
  // `grantee_invalid`, and the vehicle's owner is a different account, so
  // the two refusals are not the same case.
  add_user(&world, "clerk", None, false, true).await;
  let token = jwt(&world, "driver");
  // The normal path: a different, enabled user can be granted.
  let (status, _, _) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("reader", "read"))).await;
  assert_eq!(status, 201, "a valid grantee is accepted");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("driver", "read"))).await;
  assert_eq!(status, 400, "granting the owner is refused: {status} {body}");
  assert!(body.contains("grantee_invalid"), "the refusal is grantee_invalid: {body}");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "clerk")), Some(&grant_body("clerk", "read"))).await;
  assert_eq!(status, 400, "granting the caller is refused: {status} {body}");
  assert!(body.contains("grantee_invalid"), "the refusal is grantee_invalid: {body}");
  let disabled = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "gone".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: true,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("disabled");
  assert!(disabled.disabled);
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("gone", "read"))).await;
  assert_eq!(status, 400, "a disabled grantee is refused: {status} {body}");
  assert!(body.contains("grantee_invalid"), "the refusal is grantee_invalid: {body}");
  finish(world).await;
  }

#[tokio::test]
async fn grantee_unknown_404()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner reaches the vehicle");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), Some(&grant_body("nosuch", "read"))).await;
  assert_eq!(status, 404, "an unknown grantee is 404: {status} {body}");
  assert!(body.contains("grantee_unknown"), "the refusal is grantee_unknown: {body}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_owner_change_revokes_all()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  add_user(&world, "next", None, false, false).await;
  add_user(&world, "root", None, false, true).await;
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grant works before the owner changes");
  let (status, _, body) = api(world.http, "PATCH", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "root")), Some(r#"{"username":"next"}"#)).await;
  assert_eq!(status, 200, "the admin changes the owner: {status} {body}");
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 404, "the owner change revoked the grant");
  finish(world).await;
  }

#[tokio::test]
async fn grant_vehicles_list_includes_and_live_updates()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  let (status, _, before) = api(world.http, "GET", "/api/v2/vehicles", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200);
  assert!(body_of(&before)["items"].as_array().unwrap().is_empty(), "the grantee starts with no vehicles");
  let mut socket = ws_connect(world.http, &jwt(&world, "reader")).await;
  ws_hello(&mut socket).await;
  socket.send(Message::Text(rpc(json!(1), "subscription.create", json!({"method": "vehicles.list"})).into())).await.expect("subscribe");
  let first = ws_until(&mut socket, "\"id\":1").await;
  assert!(first.contains("snapshot") && !first.contains("DEMO"), "the list starts empty: {first}");
  grant(&world, "DEMO", "driver", "reader", "read").await;
  let added = ws_until(&mut socket, "DEMO").await;
  assert!(added.contains("grant"), "the subscription adds the granted vehicle: {added}");
  let (status, _, after) = api(world.http, "GET", "/api/v2/vehicles", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200);
  let rows = body_of(&after)["items"].as_array().cloned().unwrap_or_default();
  assert!(rows.iter().any(|row| row["id"] == "DEMO" && row["access"] == "grant"), "the list carries the granted vehicle with access grant: {rows:?}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_thomas_eckert_name()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "Thomas Eckert", None, false, false).await;
  let made = grant(&world, "DEMO", "driver", "Thomas Eckert", "read").await;
  assert_eq!(made["grantee"], "Thomas Eckert", "the grant keeps the name: {made}");
  let (status, _, list) = api(world.http, "GET", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200);
  assert!(list.contains("Thomas Eckert"), "the list carries the name: {list}");
  let lines = world.server.lines.lock().expect("lines").clone();
  let logged = lines.iter().any(|line| line.contains("INFO") && line.contains("core") && line.contains("DEMO/u:Thomas Eckert"));
  assert!(logged, "the log subject escapes the name: {lines:?}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_v1_mp_mqtt_ignore_grants()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  grant(&world, "DEMO", "driver", "reader", "read,command").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grant works on v2");
  // HTTP v1 authenticates the account, and a grantee is not the owner.
  let (status, _, body) = api(world.http, "GET", "/api/v1/status/DEMO", Some(&jwt(&world, "reader")), None).await;
  assert!(status == 401 || status == 403, "v1 ignores the grant: {status} {body}");
  // MP and MQTT authenticate the vehicle, not the account, so the grantee's
  // own credentials are not a vehicle login.
  let mp = world.server.bound.mp.expect("mp");
  let mut stream = TcpStream::connect(mp).await.expect("mp");
  stream.write_all(b"MP-C 0 reader carpass12\r\n").await.expect("write");
  let mut buf = vec![0u8; 64];
  let read = timeout(Duration::from_secs(3), stream.read(&mut buf)).await.ok().and_then(|read| read.ok()).unwrap_or(0);
  let answer = String::from_utf8_lossy(&buf[..read]);
  assert!(!answer.starts_with("MP-S 0"), "MP does not accept the grantee's credentials: {answer}");
  finish(world).await;
  }

#[tokio::test]
async fn grant_mail_to_verified_grantee_once()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  add_user(&world, "quiet", Some("quiet@ovms.test"), false, false).await;
  let before = eml_count(&world);
  grant(&world, "DEMO", "driver", "reader", "read").await;
  world.server.handle.mail().flush().await;
  let mailed = mail_to(&world, "reader@ovms.test").await;
  assert_eq!(mailed, 1, "one mail to the verified grantee");
  grant(&world, "DEMO", "driver", "quiet", "read").await;
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(eml_count(&world), before + 1, "an unverified address gets no mail");
  finish(world).await;
  }

/// The number of mails the sink holds, without waiting for a flush.
fn eml_count(world: &World) -> usize
  {
  let dir = world.server.handle.config().mail_sink_dir();
  std::fs::read_dir(dir).map(|entries| entries.flatten().count()).unwrap_or(0)
  }

/// Waits up to 3 s for the sink to hold at least one mail to `to`; returns
/// the count of such mails.
async fn mail_to(world: &World, to: &str) -> usize
  {
  let dir = world.server.handle.config().mail_sink_dir();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let found = std::fs::read_dir(&dir).map(|entries| entries.flatten().filter(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default().contains(to)).count()).unwrap_or(0);
    if found > 0 || Instant::now() >= deadline
      {
      return found;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

/// Opens the v2 JSON-RPC WebSocket as `token`.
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

/// A JSON-RPC request as the WebSocket speaks it.
fn rpc(id: Value, method: &str, params: Value) -> String
  {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
  }

/// Sends `session.hello` and waits for its reply.
async fn ws_hello(socket: &mut Sock)
  {
  socket.send(Message::Text(rpc(json!(0), "session.hello", json!({"api_version": 1, "client": "grants-test"})).into())).await.expect("hello");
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

/// Reads frames until one text frame contains `needle`; that frame, or a
/// panic naming everything seen.
async fn ws_until(socket: &mut Sock, needle: &str) -> String
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  let mut seen = String::new();
  while Instant::now() < deadline
    {
    let message = match timeout(Duration::from_secs(5), socket.next()).await
      {
      Ok(frame) => frame.expect("stream").expect("frame"),
      Err(_) => panic!("no frame containing {needle} within 5s; seen: {seen}"),
      };
    if let Message::Text(text) = message
      {
      seen.push_str(&text);
      if text.contains(needle)
        {
        return text.to_string();
        }
      }
    }
  panic!("no frame containing {needle}: {seen}");
  }

/// Review M2: a system revocation passes `None` for the revoking user, and the
/// nullable `revoked_by` column stores NULL. The normal path first revokes as
/// the owner, which records the owner's id, then the system path revokes with
/// no user.
#[tokio::test]
async fn system_revoke_with_null_by_succeeds()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  add_user(&world, "other", None, false, false).await;
  let first = grant(&world, "DEMO", "driver", "reader", "read").await;
  let first_id = first["id"].as_str().expect("grant id").to_string();
  let (status, _, _) = api(world.http, "DELETE", &format!("/api/v2/vehicles/DEMO/grants/{first_id}"), Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 204, "the owner revokes a grant");
  let store = world.server.handle.kernel().registry().store().clone();
  let rows = store.grants_for_vehicle_since("DEMO", 0).await.expect("grants");
  let ended = rows.iter().find(|row| row.id == first_id).expect("the revoked grant");
  assert_eq!(ended.revoked_by, Some(owner), "a user revocation records the user");
  let second = grant(&world, "DEMO", "driver", "other", "read").await;
  let second_id = second["id"].as_str().expect("grant id").to_string();
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "other")), None).await;
  assert_eq!(status, 200, "the grant works before the system revokes it");
  let revoked = ovms_http::revoke_ticket_grant(&world.server.handle.kernel(), &store, &ovms_http::WsBoard::new(), &second_id, None, unix_ms()).await.expect("system revoke");
  assert_eq!(revoked.revoked_by, None, "a system revocation stores no user");
  let rows = store.grants_for_vehicle_since("DEMO", 0).await.expect("grants");
  let stored = rows.iter().find(|row| row.id == second_id).expect("the system-revoked grant");
  assert_eq!(stored.revoked_by, None, "the column holds NULL");
  assert!(stored.revoked_at.is_some(), "the grant is ended");
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "other")), None).await;
  assert_eq!(status, 404, "the grantee loses the vehicle");
  finish(world).await;
  }

/// A support ticket the caller opened, linked to the vehicle, assigned to the
/// grantee. `closed` writes the status the refusal checks.
async fn ticket(world: &World, author: i64, author_name: &str, assignee: i64, vehicle: &str, closed: bool) -> i64
  {
  let store = world.server.handle.kernel().registry().store().clone();
  let thread = store.discuss().create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Ticket,
    category_id: None,
    title: "The car will not charge".to_string(),
    slug: format!("ticket-{author}-{assignee}-{}", unix_ms()),
    author_id: Some(author),
    author_name: author_name.to_string(),
    created_at: unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: Some(vehicle.to_string()),
    body: "It stopped overnight.".to_string(),
    reviewed: Some(author),
    legacy_nid: None,
    support_access: None,
    }).await.expect("ticket");
  store.discuss().set_assignee(thread.id, Some(assignee)).await.expect("assignee");
  if closed
    {
    store.discuss().set_status(thread.id, Some(ovms_store::TicketStatus::Closed), unix_ms()).await.expect("close");
    }
  thread.id
  }

/// A grant body that carries a `ticket_id`, the shape the ticket-bound
/// grant takes.
fn grant_with_ticket(grantee: &str, ticket_id: &serde_json::Value) -> String
  {
  json!({"grantee": grantee, "perms": "read", "expires_at": expires_in(3_600_000), "ticket_id": ticket_id}).to_string()
  }

/// Review M3: `ticket_id` must name an open ticket the caller opened, linked
/// to this vehicle, assigned to the grantee. The normal path creates the
/// grant; each wrong ticket is refused with the one code `grant_ticket`.
#[tokio::test]
async fn grant_ticket_id_must_be_callers_open_ticket_for_vehicle()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_vehicle(&world, "OTHER", owner).await;
  let reader = add_user(&world, "reader", None, false, false).await;
  let stranger = add_user(&world, "stranger", None, false, false).await;
  add_user(&world, "second", None, false, false).await;
  let good = ticket(&world, owner, "driver", reader, "DEMO", false).await;
  let token = jwt(&world, "driver");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_with_ticket("reader", &json!(good)))).await;
  assert_eq!(status, 201, "a fitting ticket creates the grant: {status} {body}");
  assert_eq!(body_of(&body)["ticket_id"], json!(good.to_string()), "the grant keeps the ticket");
  let cases = vec![
    ("a closed ticket", "reader", ticket(&world, owner, "driver", reader, "DEMO", true).await),
    ("a ticket the caller did not open", "second", ticket(&world, stranger, "stranger", reader, "DEMO", false).await),
    ("a ticket linked to another vehicle", "second", ticket(&world, owner, "driver", reader, "OTHER", false).await),
    ("a ticket assigned to someone else", "second", ticket(&world, owner, "driver", stranger, "DEMO", false).await),
    ];
  for (name, grantee, id) in cases
    {
    let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_with_ticket(grantee, &json!(id)))).await;
    assert_eq!(status, 400, "{name} is refused: {status} {body}");
    assert!(body.contains("grant_ticket"), "{name} answers grant_ticket: {body}");
    }
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_with_ticket("second", &json!(9_999_999)))).await;
  assert_eq!(status, 400, "a ticket that does not exist is refused: {status} {body}");
  assert!(body.contains("grant_ticket"), "the missing ticket answers grant_ticket: {body}");
  finish(world).await;
  }

/// Review M3: `ticket_id` is an integer. A numeric string is refused with the
/// same `grant_ticket`, and an absent ticket still creates the grant.
#[tokio::test]
async fn grant_ticket_id_string_refused()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", None, false, false).await;
  let token = jwt(&world, "driver");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("reader", "read"))).await;
  assert_eq!(status, 201, "a grant without a ticket is created: {status} {body}");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_with_ticket("reader", &json!("12")))).await;
  assert_eq!(status, 400, "a numeric string is refused: {status} {body}");
  assert!(body.contains("grant_ticket"), "the refusal is grant_ticket: {body}");
  finish(world).await;
  }

/// Review L1: the vehicle's `phone` is the module's SIM number. The owner and
/// an admin see it; a grantee and a public DEMO viewer do not.
#[tokio::test]
async fn grantee_vehicle_get_has_no_phone()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_user(&world, "reader", None, false, false).await;
  add_user(&world, "owner", None, false, false).await;
  add_vehicle(&world, "CAR1", owner).await;
  let row = world.server.handle.kernel().registry().store().get_vehicle("CAR1").await.expect("vehicle");
  world.server.handle.kernel().registry().update_vehicle("CAR1", &ovms_store::VehicleUpdate
    {
    owner_id: row.owner_id,
    name: row.name.clone(),
    password_nonce: row.password_nonce.clone(),
    password_ciphertext: row.password_ciphertext.clone(),
    is_public: row.is_public,
    disabled: row.disabled,
    updated_at: unix_ms(),
    phone: "+44 7700 900123".to_string(),
    appearance: Default::default(),
    }).await.expect("phone");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200);
  assert!(body.contains("+44 7700 900123"), "the owner sees the phone: {body}");
  let bootstrap = world.server.handle.kernel().registry().user("admin").expect("bootstrap admin");
  world.server.handle.auth().set_password(&world.server.handle.kernel().registry().store().get_user(bootstrap.id).await.expect("admin row"), "admin-pass-1234", None, 0).await.expect("admin password");
  let admin_token = world.server.handle.auth().issue_jwt("admin", "read vehicle admin").expect("admin token").expose().to_string();
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&admin_token), None).await;
  assert_eq!(status, 200, "an admin reads the vehicle: {status} {body}");
  assert!(body.contains("+44 7700 900123"), "an admin sees the phone: {body}");
  grant(&world, "CAR1", "driver", "reader", "read").await;
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grantee reads the vehicle");
  assert!(!body.contains("phone"), "the grantee does not get the phone: {body}");
  add_user(&world, "visitor", None, false, false).await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/CAR1", Some(&jwt(&world, "visitor")), None).await;
  assert_eq!(status, 404, "a stranger cannot read another user's vehicle");
  // A public DEMO viewer is not the owner and not an admin, so the phone stays out.
  add_vehicle(&world, "DEMO", owner).await;
  let demo = world.server.handle.kernel().registry().store().get_vehicle("DEMO").await.expect("demo");
  world.server.handle.kernel().registry().update_vehicle("DEMO", &ovms_store::VehicleUpdate
    {
    owner_id: demo.owner_id,
    name: demo.name.clone(),
    password_nonce: demo.password_nonce.clone(),
    password_ciphertext: demo.password_ciphertext.clone(),
    is_public: demo.is_public,
    disabled: demo.disabled,
    updated_at: unix_ms(),
    phone: "+44 7700 900999".to_string(),
    appearance: Default::default(),
    }).await.expect("demo phone");
  world.server.handle.set_config({ let mut config = config(&world.dir); config.democar.public = true; config });
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "visitor")), None).await;
  assert_eq!(status, 200, "a signed-in user views the public demo car: {status} {body}");
  assert!(!body.contains("phone"), "a public DEMO viewer does not get the phone: {body}");
  finish(world).await;
  }

/// Review P2-18: a refused create does not spend the hourly allowance. The
/// normal path uses one of the two allowed creates; a refused one leaves the
/// second slot free.
#[tokio::test]
async fn grant_rate_not_charged_on_refused_create()
  {
  let world = world().await;
  world.server.handle.set_config({ let mut config = config(&world.dir); config.limits.grants_per_hour = 2; config });
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "one", None, false, false).await;
  add_user(&world, "two", None, false, false).await;
  let token = jwt(&world, "driver");
  grant(&world, "DEMO", "driver", "one", "read").await;
  let (status, _, _) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(&jwt(&world, "one")), None).await;
  assert_eq!(status, 200, "the first grant of the hour landed");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("nobody", "read"))).await;
  assert_eq!(status, 404, "an unknown grantee is refused: {status} {body}");
  let (status, _, body) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&token), Some(&grant_body("two", "read"))).await;
  assert_eq!(status, 201, "the refused create did not spend the hour: {status} {body}");
  finish(world).await;
  }

/// SPEC §30 D5: a key with `mqtt` and no `read` or `vehicle` is refused on
/// the summary and access reads and writes.
#[tokio::test]
async fn mqtt_key_refused_on_summaries_and_access()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;

  // The normal path first: a `read` key lists the summaries.
  let (_, read_key) = world.server.handle.auth().create_api_key(owner, "read-key", &["read".to_string()]).await.expect("key");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/summaries", Some(read_key.expose()), None).await;
  assert_eq!(status, 200, "a read key lists the summaries: {status} {body}");

  // A `mqtt` key is refused on every one of them.
  let (_, mqtt_key) = world.server.handle.auth().create_api_key(owner, "mqtt-key", &["mqtt".to_string()]).await.expect("key");
  for (method, path, body) in
    [
    ("GET", "/api/v2/vehicles/DEMO/summaries", None),
    ("GET", "/api/v2/vehicles/DEMO/summaries/1", None),
    ("POST", "/api/v2/vehicles/DEMO/summaries", Some(r#"{"output":"OVMS MODULE SUMMARY\nVersion: 3.3.0"}"#)),
    ("DELETE", "/api/v2/vehicles/DEMO/summaries/1", None),
    ("GET", "/api/v2/vehicles/DEMO/access", None),
    ]
    {
    let (status, _, body) = api(world.http, method, path, Some(mqtt_key.expose()), body).await;
    assert_eq!(status, 403, "{method} {path} with a mqtt key: {status} {body}");
    }
  finish(world).await;
  }

/// SPEC §30 D6: an API key with `read` and no `admin` answers 404 on another
/// user's vehicle, the same as a stranger.
#[tokio::test]
async fn admin_read_key_without_admin_404_on_stranger_vehicle()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", None, true, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let stranger = add_user(&world, "stranger", None, false, false).await;

  // The normal path first: the owner's own read key reads the vehicle.
  let (_, own) = world.server.handle.auth().create_api_key(owner, "own-key", &["read".to_string()]).await.expect("key");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(own.expose()), None).await;
  assert_eq!(status, 200, "the owner's key reads the vehicle: {status} {body}");

  // A stranger's key with `read` and no `admin` sees nothing.
  let (_, key) = world.server.handle.auth().create_api_key(stranger, "read-key", &["read".to_string()]).await.expect("key");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO", Some(key.expose()), None).await;
  assert_eq!(status, 404, "a read key without admin sees a stranger's vehicle as missing: {status} {body}");
  finish(world).await;
  }

/// D21 (SPEC §8.4): the grant mail uses the fixed template — the owner's
/// username, the permission, the end time and a link to the web UI. It
/// carries no vehicle id, no vehicle name and no note, because the owner
/// chooses those.
#[tokio::test]
async fn grant_mail_fixed_template()
  {
  let dir = scratch("mail");
  let mut config = config(&dir);
  config.http.public_url = "http://ovms.test".to_string();
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let world = World { server, dir, http };
  let owner = add_user(&world, "driver", None, false, false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  // The normal path first: the mail goes out.
  grant(&world, "DEMO", "driver", "reader", "read,command").await;
  world.server.handle.mail().flush().await;
  let mailed = mail_to(&world, "reader@ovms.test").await;
  assert_eq!(mailed, 1, "the normal path: the verified grantee is mailed");
  let dir = world.server.handle.config().mail_sink_dir();
  let text = std::fs::read_dir(&dir).map(|entries| entries.flatten().filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
  assert!(text.contains("Subject: Vehicle access granted\r\n"), "the subject is fixed and names no vehicle: {text}");
  assert!(text.contains("driver granted you read,command access until "), "the body carries the owner, the permission and the end time: {text}");
  assert!(text.contains("Open the web UI: http://ovms.test/"), "the body links the web UI: {text}");
  assert!(!text.contains("DEMO"), "no vehicle id in the mail: {text}");
  finish(world).await;
  }

/// D21 (SPEC §8.4): a grantee gets at most `[limits]
/// grant_mails_per_grantee_day` grant mails a UTC day. A grant over the cap
/// is still created; only the mail is skipped.
#[tokio::test]
async fn grant_mail_per_grantee_cap()
  {
  let dir = scratch("cap");
  let mut config = config(&dir);
  config.limits.grant_mails_per_grantee_day = 2;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let world = World { server, dir, http };
  let owner = add_user(&world, "driver", None, false, false).await;
  // The day counter is per grantee in the store, so no filler users are
  // needed to keep other tests' grantees away from this one.
  add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  for vehicle in ["DEMO", "DEMO2", "DEMO3", "DEMO4"]
    {
    add_vehicle(&world, vehicle, owner).await;
    grant(&world, vehicle, "driver", "reader", "read").await;
    }
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 2, "only the first two grants mail the grantee");
  // The grants over the cap still stand.
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200);
  let granted = body_of(&body)["items"].as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["access"] == "grant").count();
  assert_eq!(granted, 4, "every grant was created, the mails were skipped: {body}");
  finish(world).await;
  }

/// A second connection on the running server's core store, the way a test
/// reads the persisted grant-mail counter behind the server's back. The
/// core store is `<data_dir>/ovms.db` on SQLite.
async fn day_store(world: &World) -> CoreStore
  {
  let url = format!("sqlite:{}/ovms.db", world.dir.display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("store");
  store
  }

/// The UTC day number the grant-mail counter keys on (D21).
fn grant_mail_day() -> i64
  {
  unix_ms() / 86_400_000
  }

/// D21 (SPEC §8.4, stage 8): the grant-mail cap survives a restart. Five
/// mails go out and are counted in the store; the server restarts on the
/// same data dir as a fresh process (the binary, not an in-process second
/// instance, whose memory would carry the old count); the sixth grant is
/// still created and mails nothing. Without the fix the fresh process
/// starts an empty count and the sixth mail goes out.
#[tokio::test]
async fn grant_mail_cap_survives_restart()
  {
  let dir = scratch("caprestart");
  let mut config = config(&dir);
  config.limits.grant_mails_per_grantee_day = 5;
  let server = test_start(config.clone()).await.expect("start");
  let http = server.bound.http.expect("http");
  let world = World { server, dir, http };
  let owner = add_user(&world, "driver", None, false, false).await;
  let reader = add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  for vehicle in ["DEMO", "DEMO2", "DEMO3", "DEMO4", "DEMO5", "DEMO6"]
    {
    add_vehicle(&world, vehicle, owner).await;
    }
  // The normal path first: the cap of five mails goes out and is counted.
  for vehicle in ["DEMO", "DEMO2", "DEMO3", "DEMO4", "DEMO5"]
    {
    grant(&world, vehicle, "driver", "reader", "read").await;
    }
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 5, "the normal path: the five grant mails of the day went out");
  let store = day_store(&world).await;
  let day = grant_mail_day();
  assert_eq!(store.grant_mail_count(reader, day).await.expect("count"), 5, "the sent mails are counted in the store");
  store.close().await;
  // Tokens of the first server: the restarted one keeps the same keys
  // (`<data_dir>/jwt.key`), so they stay valid across the restart.
  let owner_token = jwt(&world, "driver");
  let reader_token = jwt(&world, "reader");
  assert_eq!(world.server.stop().await, 0);

  // The restart: a fresh process of the same binary on the same data dir.
  let dir = world.dir.clone();
  let port = free_port();
  let config_file = dir.join("server.toml");
  std::fs::write(&config_file, restart_config(&dir, port)).expect("config");
  let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ovms-server-x"))
    .args(["--config", config_file.to_str().expect("config path")])
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
    .expect("the restarted server spawns");
  let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
  wait_listening(addr).await;

  // The sixth grant: created, and mails nothing — the fresh process reads
  // the day's five sent mails from the store.
  let (status, _, body) = api(addr, "POST", "/api/v2/vehicles/DEMO6/grants", Some(&owner_token), Some(&grant_body("reader", "read"))).await;
  assert_eq!(status, 201, "the grant over the restarted cap is still created: {status} {body}");
  let sink = dir.join("mail-sink");
  let mailed = |
    |
    -> usize
    {
    std::fs::read_dir(&sink).map(|entries| entries.flatten().filter(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default().contains("reader@ovms.test")).count()).unwrap_or(0)
    };
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    assert!(mailed() <= 5, "the restarted server sent a sixth mail; the cap did not survive the restart");
    tokio::time::sleep(Duration::from_millis(100)).await;
    }
  assert_eq!(mailed(), 5, "the restarted server still holds the day's five mails; the sixth was skipped");
  // The grant over the cap still stands.
  let (status, _, body) = api(addr, "GET", "/api/v2/vehicles", Some(&reader_token), None).await;
  assert_eq!(status, 200);
  let granted = body_of(&body)["items"].as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["access"] == "grant").count();
  assert_eq!(granted, 6, "every grant was created across the restart, the sixth mail was skipped: {body}");
  child.kill().expect("the restarted server stops");
  let _ = child.wait();
  let _ = std::fs::remove_dir_all(dir);
  }

/// A loopback port that was free a moment ago, for the restarted server.
fn free_port() -> u16
  {
  std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
  }

/// The config file of the restarted server: the same data dir and mail
/// sink, a chosen HTTP port, the cap of the day.
fn restart_config(dir: &std::path::Path, http_port: u16) -> String
  {
  format!(
    "[server]\ndata_dir = \"{}\"\n\n[v2]\nlisten = \"127.0.0.1:0\"\ntls_listen = \"\"\n\n[mqtt]\nlisten = \"127.0.0.1:0\"\ntls_listen = \"\"\n\n[http]\nlisten = \"127.0.0.1:{http_port}\"\ntls_listen = \"\"\n\n[tls]\nchain_file = \"\"\nkey_file = \"\"\n\n[mail]\nfrom = \"OVMS <ovms@ovms.test>\"\ntransport = \"sink\"\n\n[democar]\nenabled = false\n\n[limits]\ngrant_mails_per_grantee_day = 5\n",
    dir.display().to_string().replace('\\', "/")
  )
  }

/// Wait until the restarted server answers on its port.
async fn wait_listening(addr: SocketAddr)
  {
  let deadline = Instant::now() + Duration::from_secs(15);
  loop
    {
    if TcpStream::connect(addr).await.is_ok()
      {
      return;
      }
    assert!(Instant::now() < deadline, "the restarted server did not listen on {addr}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    }
  }

/// D21 (SPEC §8.4, stage 8): the UTC-day rollover still frees the cap after
/// the fix. The test reaches the cap, then writes the counter the way the
/// rollover's first write does: the new day's row starts at one and the
/// rows of past days are removed, so today's count reads 0 — and the next
/// grant mails again, which the in-memory counter of stage 7 refused.
#[tokio::test]
async fn grant_mail_cap_day_boundary_unchanged()
  {
  let dir = scratch("capday");
  let mut config = config(&dir);
  config.limits.grant_mails_per_grantee_day = 2;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let world = World { server, dir, http };
  let owner = add_user(&world, "driver", None, false, false).await;
  let reader = add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  // The normal path first: the day's two mails go out, the third grant is
  // created and mails nothing.
  for vehicle in ["DEMO", "DEMO2", "DEMO3"]
    {
    add_vehicle(&world, vehicle, owner).await;
    grant(&world, vehicle, "driver", "reader", "read").await;
    }
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 2, "the normal path: the two grant mails of the day went out");
  // The rollover: the counter's own write for the new day (the upsert the
  // mail path charges with) removes the rows of past days, so the old
  // day's two mails no longer count and today's count reads 0.
  let store = day_store(&world).await;
  let tomorrow = grant_mail_day() + 1;
  store.note_grant_mail(reader, tomorrow).await.expect("roll the day");
  assert_eq!(store.grant_mail_count(reader, grant_mail_day()).await.expect("today after the rollover"), 0, "the old day's mails no longer count");
  store.close().await;
  // The new day's first grant mails again.
  add_vehicle(&world, "DEMO4", owner).await;
  grant(&world, "DEMO4", "driver", "reader", "read").await;
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 3, "the rolled-over day freed the cap: the next grant mails");
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200);
  let granted = body_of(&body)["items"].as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["access"] == "grant").count();
  assert_eq!(granted, 4, "every grant was created: {body}");
  finish(world).await;
  }

/// D21 (SPEC §8.4): only a mail that is sent counts. A grant whose mail the
/// mailer refuses (an address it cannot parse) and a grant over the cap
/// charge nothing: the persisted counter reads back exactly what was sent.
#[tokio::test]
async fn grant_mail_counts_only_sent_mail()
  {
  let dir = scratch("capcount");
  let mut config = config(&dir);
  config.limits.grant_mails_per_grantee_day = 2;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let world = World { server, dir, http };
  let owner = add_user(&world, "driver", None, false, false).await;
  // The mailer refuses this address when the grant mail is built; the
  // account itself is fine and the grant stands.
  let broken = add_user(&world, "broken", Some("not an address"), true, false).await;
  let reader = add_user(&world, "reader", Some("reader@ovms.test"), true, false).await;
  for vehicle in ["DEMO", "DEMO2", "DEMO3", "DEMO4"]
    {
    add_vehicle(&world, vehicle, owner).await;
    }
  // The normal path first: the day's two mails to the reader go out.
  grant(&world, "DEMO", "driver", "reader", "read").await;
  grant(&world, "DEMO2", "driver", "reader", "read").await;
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 2, "the normal path: the two grant mails of the day went out");
  // A mail the mailer refuses charges nothing.
  grant(&world, "DEMO3", "driver", "broken", "read").await;
  grant(&world, "DEMO4", "driver", "broken", "read").await;
  // Neither does a grant over the cap.
  grant(&world, "DEMO3", "driver", "reader", "read").await;
  grant(&world, "DEMO4", "driver", "reader", "read").await;
  world.server.handle.mail().flush().await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(mail_to(&world, "reader@ovms.test").await, 2, "the refused and the skipped grants sent nothing more");
  let store = day_store(&world).await;
  let day = grant_mail_day();
  assert_eq!(store.grant_mail_count(reader, day).await.expect("count"), 2, "only the sent mails are counted, the skipped charged nothing");
  assert_eq!(store.grant_mail_count(broken, day).await.expect("count"), 0, "a mail that never went out charged nothing");
  store.close().await;
  // Every grant stands, whatever happened to its mail.
  let (status, _, body) = api(world.http, "GET", "/api/v2/vehicles", Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200);
  let granted = body_of(&body)["items"].as_array().cloned().unwrap_or_default().into_iter().filter(|row| row["access"] == "grant").count();
  assert_eq!(granted, 4, "every grant was created, sent mail or not: {body}");
  finish(world).await;
  }
