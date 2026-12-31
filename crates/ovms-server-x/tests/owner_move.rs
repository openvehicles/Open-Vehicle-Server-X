// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Round A16, SPEC §25 decision 22: a change of owner keeps the car.
//! The live metrics and records, the persisted records and vehicle state
//! (`ptoken`, `last_update`, `phone`, `disconnected_at`), the history rows
//! and the push registrations stay; the MQTT retained state under
//! `ovms/<old>/<v>/` moves to `ovms/<new>/<v>/`; the module's MP and MQTT
//! sessions and the old owner's app sessions for the vehicle close, and
//! the module reconnects by itself.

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

use ovms_store::
  {
  unix_ms,
  HistoryFilter,
  NewHistory,
  NewPush,
  NewUser,
  NewVehicle,
  };
use ovms_v2::
  {
  digest_b64,
  Channel,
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

use ovms_server_x::
  {
  test_start,
  Config,
  CoreBackend,
  HistoryBackend,
  Running,
  };

const VEHICLE_PW: &str = "carpass12";
const ACCOUNT_PW: &str = "driver-pass-1";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  mqtt: SocketAddr,
  /// The admin bearer token.
  admin: String,
  bob_id: i64,
  }

/// A fresh temporary data directory, unique per call.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-owner-move-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline config with MP, HTTP and MQTT on ephemeral ports and a 1 s
/// persist flush, so the moved state is visible at once.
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
  config.history.backend = HistoryBackend::Sqlite;
  // The write-behind flush is fast, so the persisted state is ready at once.
  config.metrics.persist_interval_seconds = 1;
  config.limits.mp_connections = 100;
  config.limits.mqtt_connections = 100;
  config.limits.http_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.v2.allow_password_on_plaintext = true;
  config
  }

/// Creates the account user (admin when asked) with the shared password,
/// and returns its id.
async fn user(server: &Running, name: &str, admin: bool) -> i64
  {
  let created = server.handle.kernel().registry().create_user(&NewUser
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
  server.handle.auth().set_password(&created, ACCOUNT_PW, None, 0).await.expect("password");
  created.id
  }

/// Starts the server with `driver` owning `DEMO`, a `bob` account, and an
/// admin JWT in `World::admin`; `limits` tweaks the config first.
async fn world(label: &str, limits: impl FnOnce(&mut Config)) -> World
  {
  let dir = scratch(label);
  let mut cfg = config(&dir);
  limits(&mut cfg);
  let server = test_start(cfg).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  let mqtt = server.bound.mqtt.expect("mqtt");
  let boss = user(&server, "boss", true).await;
  let driver_id = user(&server, "driver", false).await;
  let bob_id = user(&server, "bob", false).await;
  let _ = boss;
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: driver_id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  let admin = server.handle.auth().issue_jwt("boss", "write").expect("jwt").expose().to_string();
  World
    {
    server,
    dir,
    http,
    mp,
    mqtt,
    admin,
    bob_id,
    }
  }

/// Stops the server cleanly and removes the data directory.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// The admin merge-patch of `PATCH /api/v2/vehicles/DEMO`, returning the
/// status code.
async fn patch(world: &World, body: &str) -> u16
  {
  let head = format!("PATCH /api/v2/vehicles/DEMO HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Type: application/merge-patch+json", world.admin);
  let mut stream = TcpStream::connect(world.http).await.expect("connect");
  let request = format!("{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let _ = timeout(Duration::from_secs(10), stream.read_to_end(&mut buf)).await.expect("read");
  let text = String::from_utf8_lossy(&buf).into_owned();
  text.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

/// The store row, through the registry's store.
async fn row(world: &World) -> ovms_store::Vehicle
  {
  world.server.handle.kernel().registry().store().get_vehicle("DEMO").await.expect("row")
  }

/// Waits until the write-behind flush has written the vehicle state.
async fn flushed(world: &World) -> ovms_store::Vehicle
  {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop
    {
    if let Ok(saved) = world.server.handle.kernel().registry().store().get_vehicle("DEMO").await
      && saved.last_update.is_some()
      {
      return saved;
      }
    assert!(Instant::now() < deadline, "the flush never wrote the vehicle state");
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

/// A raw TCP connection to `addr`, split into a `Link`.
async fn connect(addr: SocketAddr) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  Link
    {
    read: BufReader::new(read),
    write,
    channel: None,
    }
  }

impl Link
  {
  /// Writes raw bytes to the socket, with no channel encoding.
  async fn send(&mut self, bytes: &[u8])
    {
    self.write.write_all(bytes).await.expect("write");
    }

  /// Encodes and sends one record through the session channel.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.send(&bytes).await;
    }

  /// One line from the peer, `None` at EOF; fails after 3 s.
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

  /// Decodes the next line into a (code, payload) frame.
  async fn frame(&mut self) -> (u8, String)
    {
    let raw = self.line().await.expect("frame");
    let channel = self.channel.as_mut().expect("channel");
    let frame = channel.decode(&raw).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }

  /// Keeps reading frames until one with `code` arrives, and returns its payload.
  #[allow(dead_code)]
  async fn until(&mut self, code: u8) -> String
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "waiting for {}", code as char);
      let (got, payload) = self.frame().await;
      if got == code
        {
        return payload;
        }
      }
    }

  /// The peer closed the connection: the read ends.
  async fn closed(&mut self)
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut buf = [0u8; 64];
    loop
      {
      assert!(Instant::now() < deadline, "the session never closed");
      match self.read.read(&mut buf).await
        {
        Ok(0) => return,
        Ok(_) => continue,
        Err(_) => return,
        }
      }
    }
  }

/// The module's encrypted `MP-C 0` login.
async fn module(addr: SocketAddr) -> Link
  {
  let mut link = connect(addr).await;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(VEHICLE_PW, &token).expect("digest");
  link.send(format!("MP-C 0 {token} {digest} DEMO\r\n").as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(VEHICLE_PW, &server_token, &token).expect("channel"));
  link
  }

/// The old owner's plain `MP-A 1` app login.
async fn app(addr: SocketAddr, username: &str) -> Link
  {
  let mut link = connect(addr).await;
  link.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1"), "app login: {}", String::from_utf8_lossy(&welcome));
  link.channel = Some(Channel::plain());
  link
  }

/// An MQTT string: two big-endian length bytes plus the UTF-8 bytes.
fn mqtt_str(text: &str) -> Vec<u8>
  {
  let bytes = text.as_bytes();
  let mut out = vec![(bytes.len() >> 8) as u8, (bytes.len() & 0xff) as u8];
  out.extend_from_slice(bytes);
  out
  }

/// An MQTT packet: the kind byte and a single-byte body length.
fn mqtt_packet(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind, body.len() as u8];
  out.extend_from_slice(body);
  out
  }

/// A CONNECT packet with user/password.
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

/// A SUBSCRIBE packet for `topic` at QoS 0.
fn mqtt_subscribe(topic: &str) -> Vec<u8>
  {
  let mut body = vec![0x00, 0x01];
  body.extend(mqtt_str(topic));
  body.push(0);
  mqtt_packet(0x82, &body)
  }

/// A QoS 0 retained publish.
fn mqtt_publish_retained(topic: &str, payload: &str) -> Vec<u8>
  {
  let mut body = mqtt_str(topic);
  body.extend_from_slice(payload.as_bytes());
  mqtt_packet(0x31, &body)
  }

/// An MQTT client signed in as `user`, subscribed to `topic`.
async fn mqtt_client(addr: SocketAddr, id: &str, username: &str, topic: &str) -> Link
  {
  let mut link = connect(addr).await;
  link.send(&mqtt_connect(id, username, ACCOUNT_PW)).await;
  let mut ack = [0u8; 4];
  timeout(Duration::from_secs(3), link.read.read_exact(&mut ack)).await.expect("connack").expect("connack");
  assert_eq!(ack[0], 0x20, "connack {ack:?}");
  assert_eq!(ack[3], 0x00, "connack {ack:?}");
  if !topic.is_empty()
    {
    link.send(&mqtt_subscribe(topic)).await;
    let mut suback = [0u8; 5];
    timeout(Duration::from_secs(3), link.read.read_exact(&mut suback)).await.expect("suback").expect("suback");
    assert_eq!(suback[0], 0x90, "suback {suback:?}");
    }
  link
  }

/// Waits until the live store holds the metric under `username`.
async fn wait_metric(world: &World, username: &str, name: &str, value: &str)
  {
  let path = format!("ovms/{username}/DEMO/metric/{}", name.replace('.', "/"));
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if world.server.handle.kernel().live().contains(&path)
      {
      let items = world.server.handle.kernel().live().metrics(username, "DEMO");
      let found = items.iter().any(|item|
        {
        item.topic == path
          && match &item.entry
            {
            ovms_core::LiveWrite::Metric(entry) => entry.value == value,
            _ => false,
            }
        });
      if found
        {
        return;
        }
      }
    assert!(Instant::now() < deadline, "metric {path} = {value:?} missing");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// SPEC §25 decision 22: an owner change keeps the car — the live metrics
/// and records, the persisted records and state (`ptoken`, `last_update`,
/// `phone`, `disconnected_at`), the history rows and the push
/// registrations — on SQLite and on MariaDB, and after a restart.
#[tokio::test]
async fn owner_change_keeps_metrics_records_and_state()
  {
  keep_case().await;
  keep_case_mysql().await;
  }

/// The SQLite half: the whole scenario on the built-in stores.
async fn keep_case()
  {
  let world = world("keep", |_| {}).await;
  scenario(&world).await;
  // After a restart the loaded state is the new owner's: the Status tab
  // shows the car, not "No module data yet".
  assert_eq!(world.server.stop().await, 0);
  let dir = world.dir.clone();
  let server = test_start(config(&dir)).await.expect("restart");
  let items = server.handle.kernel().live().metrics("bob", "DEMO");
  assert!(items.iter().any(|item| item.topic.ends_with("/metric/v/b/soc")), "the loaded live metrics are the new owner's: {items:?}");
  let reloaded = server.handle.kernel().registry().store().get_vehicle("DEMO").await.expect("row");
  assert_eq!(reloaded.owner_id, world.bob_id);
  assert_eq!(reloaded.ptoken, "round-a16");
  assert!(reloaded.last_update.is_some(), "the loaded last_update keeps the car visible");
  assert_eq!(reloaded.phone, "+1 555");
  assert!(reloaded.disconnected_at.is_some(), "the loaded end of the module session");
  let filter = HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("t".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    };
  let history = server.handle.kernel().history().query(&filter).await.expect("history");
  assert_eq!(history.len(), 1, "the history rows survived the move and the restart");
  let push = server.handle.kernel().registry().store().list_push("DEMO").await.expect("push");
  assert_eq!(push.len(), 1, "the push registration survived the move and the restart");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The MariaDB half: the same scenario with the CoreStore on MariaDB
/// (`config/local-mariadb.toml`, throwaway `ovms_test_*` database), also
/// across a restart.
async fn keep_case_mysql()
  {
  let Some(target) = mysql_target()
    else
      {
      if mysql_required()
        {
        panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
        }
      eprintln!("owner-move: MariaDB half skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
      return;
      };
  let gate = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name("ownermove");
  create_db(&admin, &name).await;
  let mysql = |config: &mut Config|
    {
    config.core_db.backend = CoreBackend::Mysql;
    config.core_db.url = format!("mysql://{}@{}:{}/{}?ssl-mode=REQUIRED", encode(&target.user), target.host, target.port, name);
    config.core_db.password_file = target.password_file.clone();
    };
  let world = world("keep-mysql", mysql).await;
  scenario(&world).await;
  // The restart reads the moved car back from MariaDB.
  assert_eq!(world.server.stop().await, 0);
  let dir = world.dir.clone();
  let mut restart = config(&dir);
  mysql(&mut restart);
  let server = test_start(restart).await.expect("restart on MariaDB");
  let reloaded = server.handle.kernel().registry().store().get_vehicle("DEMO").await.expect("row");
  assert_eq!(reloaded.owner_id, world.bob_id);
  assert_eq!(reloaded.ptoken, "round-a16");
  assert!(reloaded.last_update.is_some(), "the loaded last_update keeps the car visible");
  assert_eq!(reloaded.phone, "+1 555");
  let items = server.handle.kernel().live().metrics("bob", "DEMO");
  assert!(items.iter().any(|item| item.topic.ends_with("/metric/v/b/soc")), "the loaded live metrics are the new owner's: {items:?}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  drop_db(&admin, &name).await;
  drop(gate);
  }

/// The shared owner-change scenario: the module's session, records and
/// paranoid token, a history row and a push registration for the new
/// owner, then the admin move; asserts what stayed and what moved.
async fn scenario(world: &World)
  {
  // The module has been connected for minutes: a record, the paranoid
  // token, a history row and a push registration exist.
  let mut module = module(world.mp).await;
  assert_eq!(module.frame().await.0, b'Z');
  module.say(b'S', b"80,M,240,10,charging").await;
  module.say(b'E', b"Tround-a16").await;
  wait_metric(world, "driver", "v.b.soc", "80").await;
  let now = unix_ms();
  world.server.handle.kernel().history().append(&NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "t".to_string(),
    record_number: 1,
    timestamp: now,
    lifetime: 86_400,
    expires_at: now + 86_400,
    data: "5".to_string(),
    subtype: None,
    }).await.expect("history row");
  world.server.handle.kernel().registry().store().upsert_push(&NewPush
    {
    vehicle_id: "DEMO".to_string(),
    app_id: "app".to_string(),
    push_type: "apns".to_string(),
    key_type: "token".to_string(),
    token: "device-token".to_string(),
    at: now,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await.expect("push row");
  // Stage 5 SEC0-6: an owner change drops every push registration that does
  // not belong to the new owner. This row is bob's, so it survives.
  let bob_row = world.server.handle.kernel().registry().store().list_push("DEMO").await.expect("push").pop().expect("row");
  world.server.handle.kernel().registry().store().set_push_user(bob_row.id, world.bob_id).await.expect("give the row to bob");
  // The phone is part of the patch (SPEC §9.1: a merge-patch member).
  assert_eq!(patch(world, r#"{"username":"bob","phone":"+1 555"}"#).await, 200, "the admin moved the vehicle");

  // The live metrics and records are the new owner's now.
  wait_metric(world, "bob", "v.b.soc", "80").await;
  assert!(world.server.handle.kernel().live().metrics("driver", "DEMO").is_empty(), "the old prefix holds nothing of the vehicle");
  let cached = world.server.handle.kernel().registry().vehicle("DEMO").expect("cached");
  assert_eq!(cached.owner_username, "bob");

  // The module session closed, so the end of the session is recorded. The
  // close unwinds on the session task, so it lands a moment later.
  module.closed().await;
  let deadline = Instant::now() + Duration::from_secs(3);
  while world.server.handle.kernel().hubs().disconnected_at("bob", "DEMO").is_none()
    {
    assert!(Instant::now() < deadline, "the module session end is kept live");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }

  // The persisted state: the row keeps `ptoken`, `last_update` and the
  // records, and takes the patch's `phone`. The owner changed.
  let saved = flushed(world).await;
  assert_eq!(saved.owner_id, world.bob_id);
  assert_eq!(saved.ptoken, "round-a16", "the paranoid token stayed");
  assert!(saved.last_update.is_some(), "the last record time stayed");
  assert_eq!(saved.phone, "+1 555");
  let loaded = world.server.handle.kernel().registry().store().load_vehicle_records().await.expect("records");
  assert!(loaded.iter().any(|record| record.vehicle_id.eq_ignore_ascii_case("DEMO") && record.msg.starts_with("80,M,240,10,charging,")), "the persisted record stayed: {loaded:?}");
  let filter = HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("t".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    };
  assert_eq!(world.server.handle.kernel().history().query(&filter).await.expect("history").len(), 1, "the history rows stayed");
  let kept = world.server.handle.kernel().registry().store().list_push("DEMO").await.expect("push");
  assert_eq!(kept.len(), 1, "the new owner's push registration stayed");
  assert_eq!(kept[0].user_id, world.bob_id, "the registration that stayed is the new owner's");
  let _ = row(world).await;
  }

/// SPEC §25 decision 22 (§7.1): the move takes everything under
/// `ovms/<old>/<v>/` — metrics, presence and the vehicle's other retained
/// topics — to `ovms/<new>/<v>/`; the old prefix holds nothing of the
/// vehicle afterwards. A retained topic that no longer fits the new
/// owner's limits is dropped and counted in `entries_refused`; nothing is
/// purged, and the owner's own user-level topics stay.
#[tokio::test]
async fn owner_change_moves_retained_mqtt_state()
  {
  // One retained topic per user: `bob` already holds one at the user
  // level, so the vehicle's own retained topic cannot fit after the move.
  let world = world("retained", |config| config.limits.retained_topics_per_user = 1).await;
  let mut driver = mqtt_client(world.mqtt, "driver-client", "driver", "").await;
  driver.send(&mqtt_publish_retained("ovms/driver/DEMO/metric/v/b/soc", "77")).await;
  driver.send(&mqtt_publish_retained("ovms/driver/DEMO/status/note", "1")).await;
  wait_metric(&world, "driver", "v.b.soc", "77").await;
  let vehicle_topic = world.server.handle.kernel().live().contains("ovms/driver/DEMO/status/note");
  assert!(vehicle_topic, "the vehicle's retained topic was admitted");
  let mut bob = mqtt_client(world.mqtt, "bob-client", "bob", "").await;
  bob.send(&mqtt_publish_retained("ovms/bob/note", "n")).await;
  let deadline = Instant::now() + Duration::from_secs(3);
  while !world.server.handle.kernel().live().contains("ovms/bob/note")
    {
    assert!(Instant::now() < deadline, "the user-level topic was never retained");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let refused_before = world.server.handle.kernel().live().refused();

  assert_eq!(patch(&world, r#"{"username":"bob"}"#).await, 200, "the admin moved the vehicle");

  // The metric moved with the vehicle; the retained topic that no longer
  // fits `bob`'s limit was dropped and counted in `entries_refused`.
  wait_metric(&world, "bob", "v.b.soc", "77").await;
  assert!(!world.server.handle.kernel().live().contains("ovms/driver/DEMO/metric/v/b/soc"), "the old prefix is empty");
  assert!(!world.server.handle.kernel().live().contains("ovms/driver/DEMO/status/note"), "the old prefix is empty");
  assert!(!world.server.handle.kernel().live().contains("ovms/bob/DEMO/status/note"), "the topic that does not fit is dropped");
  assert!(world.server.handle.kernel().live().contains("ovms/bob/note"), "nothing was purged: the user-level topic stayed");
  assert_eq!(world.server.handle.kernel().live().refused(), refused_before + 1, "the drop counted in entries_refused");

  // A fresh MQTT client of the new owner sees the moved retained state,
  // and the old prefix delivers nothing.
  let mut reader = mqtt_client(world.mqtt, "bob-reader", "bob", "ovms/bob/DEMO/#").await;
  let metric_topic = "ovms/bob/DEMO/metric/v/b/soc";
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while !buf.windows(metric_topic.len()).any(|part| part == metric_topic.as_bytes())
    {
    assert!(Instant::now() < deadline, "the metric is retained under the new prefix: {buf:?}");
    let mut chunk = [0u8; 512];
    match timeout(Duration::from_millis(300), reader.read.read(&mut chunk)).await
      {
      Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
      Ok(Ok(got)) => buf.extend_from_slice(&chunk[..got]),
      }
    }
  let text = String::from_utf8_lossy(&buf).into_owned();
  assert!(text.contains(metric_topic), "the metric is retained under the new prefix: {text:?}");
  assert!(!text.contains("status/note"), "the dropped topic is not retained: {text:?}");
  let mut old = mqtt_client(world.mqtt, "old-reader", "driver", "ovms/driver/DEMO/#").await;
  let mut nothing = [0u8; 64];
  let quiet = timeout(Duration::from_millis(500), old.read.read(&mut nothing)).await;
  assert!(matches!(quiet, Err(_) | Ok(Ok(0))), "the old prefix delivers nothing: {nothing:?}");
  finish(world).await;
  }

/// SPEC §25 decision 22: the module's MP and MQTT sessions close (its topic
/// prefix and credentials' user change) and the old owner's app sessions
/// for the vehicle close; the module reconnects by itself, under the new
/// owner, with the vehicle password it has.
#[tokio::test]
async fn owner_change_closes_module_and_old_owner_apps()
  {
  let world = world("close", |_| {}).await;
  // The module on MP, the old owner's app on MP, the old owner's MQTT
  // session subscribed to the vehicle.
  let mut car = module(world.mp).await;
  assert_eq!(car.frame().await.0, b'Z');
  let mut application = app(world.mp, "driver").await;
  let _ = application.frame().await;
  let mut mqtt = mqtt_client(world.mqtt, "old-app", "driver", "ovms/driver/DEMO/#").await;
  car.say(b'S', b"42,M,0,0,off").await;
  wait_metric(&world, "driver", "v.b.soc", "42").await;

  assert_eq!(patch(&world, r#"{"username":"bob"}"#).await, 200, "the admin moved the vehicle");

  // Every old-owner session for the vehicle is gone.
  car.closed().await;
  application.closed().await;
  mqtt.closed().await;

  // The module reconnects by itself: the vehicle password still works, and
  // the next record lands under the new owner.
  let mut again = module(world.mp).await;
  assert_eq!(again.frame().await.0, b'Z');
  again.say(b'S', b"43,M,0,0,off").await;
  wait_metric(&world, "bob", "v.b.soc", "43").await;
  assert!(world.server.handle.kernel().live().metrics("driver", "DEMO").is_empty());

  // The old owner cannot open a new app session for the vehicle any more:
  // the login is refused and the connection closes without a welcome.
  let mut refused = connect(world.mp).await;
  refused.send(format!("MP-A 1 driver {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let answer = refused.line().await;
  assert!(answer.is_none() || !String::from_utf8_lossy(&answer.expect("line")).starts_with("MP-S 1"), "the app login is refused");
  finish(world).await;
  }

// --- The MariaDB gate, as `import_perl.rs` drives it ---

/// A process-wide lock so the throwaway MariaDB databases of parallel test
/// binaries do not collide.
fn mysql_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

/// Whether the MariaDB half must run (`OVMS_TEST_MYSQL_REQUIRED=1`).
fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1")
    || std::env::var("OVMS_REQUIRE_MYSQL").ok().as_deref() == Some("1")
  }

struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// The MariaDB target, from the environment or `config/local-mariadb.toml`;
/// `None` when neither names one.
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = workspace_root().join("config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// The workspace root, two levels above this crate's manifest directory.
fn workspace_root() -> PathBuf
  {
  PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
  }

/// A password-file path, resolved against the workspace root when relative.
fn resolve_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute()
    {
    path.display().to_string()
    }
  else
    {
    workspace_root().join(path).display().to_string()
    }
  }

/// Splits a `mysql://user@host:port/db` URL into a target; the password
/// always comes from `password_file`.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  if user.contains(':')
    {
    return None;
    }
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

/// Percent-encodes a value for a `mysql://` URL.
fn encode(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
      {
      out.push(char::from(byte));
      }
    else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// A small admin pool on the target server, TLS required.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(&target.database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// A unique throwaway `ovms_test_*` database name.
fn db_name(label: &str) -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis();
  format!("ovms_test_{label}_{stamp:x}_{}", std::process::id())
  }

/// Creates the throwaway database, `utf8mb4` binary collation.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

/// Drops the throwaway database.
async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }
