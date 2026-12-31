// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MP sessions against the real server: module metrics, Android, iOS, OVMS-X, batch, replay, throttle.

use std::net::SocketAddr;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::path::
  {
  Path,
  PathBuf,
  };
use std::time::Duration;

use ovms_core::
  {
  LiveItem,
  LiveWrite,
  UplinkKind,
  };
use ovms_store::
  {
  unix_ms,
  NewHistory,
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
  timeout_at,
  Instant,
  };

use ovms_server_x::
  {
  test_start,
  Config,
  HistoryBackend,
  Running,
  };

const VEHICLE_PW: &str = "carpass12";
const ACCOUNT_PW: &str = "driver-pass-1";

struct World
  {
  server: Running,
  dir: PathBuf,
  username: String,
  addr: SocketAddr,
  }

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

/// A fresh temporary data directory, unique per call, for one server instance.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-mp-{label}-{}-{}", std::process::id(), n));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline test config: every listener off except MP on an ephemeral
/// port, and the rate limits raised so only a test that wants a trip sets
/// them lower.
fn config(dir: &Path) -> Config
  {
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
  config.limits.mp_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 5;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// Creates the account user and seals the vehicle password for `vehicle`;
/// returns the username.
async fn provision(server: &Running, vehicle: &str, password: &str, disabled: bool) -> String
  {
  let auth = server.handle.auth();
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&NewUser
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
  auth.set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  seal(server, vehicle, password, user.id, disabled).await;
  user.username
  }

/// Creates the vehicle row with its password sealed under the data key.
async fn seal(server: &Running, vehicle: &str, password: &str, owner: i64, disabled: bool)
  {
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password(vehicle, password).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled,
    // SPEC §7.5, §30 D2: the MP history floor is this instant. The history
    // fixtures date their rows from 1970, so the vehicle has to predate them.
    created_at: 0,
      phone: String::new(),
    }).await.expect("vehicle");
  }

#[tokio::test]
async fn device_logins_spend_only_failures()
  {
  let dir = scratch("ip-limit");
  let mut config = config(&dir);
  config.limits.login_per_minute = 10;
  // SPEC §9.2, §30 D26: the device logins trip their own bucket.
  config.limits.device_login_per_minute = 10;
  config.limits.login_failures_per_minute = 100;
  config.limits.per_address_per_second = 1000;
  let server = test_start(config).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  for _ in 0..20
    {
    let link = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
    drop(link);
    }
  let before = server.lines.lock().expect("lines").iter().filter(|line| line.contains("server unavailable")).count();
  for n in 0..10
    {
    let mut bad = connect(addr).await;
    let token = format!("b{n:04}abcdefghijklmnopqr");
    bad.send(format!("MP-C 0 {token} AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").as_bytes()).await;
    assert!(bad.line().await.is_none(), "failure {n}");
    }
  let mid = server.lines.lock().expect("lines").iter().filter(|line| line.contains("server unavailable")).count();
  assert_eq!(mid, before, "ten failures stay under the per-IP limit");
  let mut blocked = connect(addr).await;
  blocked.send(b"MP-C 0 b0010abcdefghijklmnopqr AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  // SPEC §30 D26: the tripped budget answers one plaintext busy line
  // before the close.
  let line = blocked.line().await.expect("the busy line answers a tripped per-IP limit");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  let after = server.lines.lock().expect("lines").iter().filter(|line| line.contains("server unavailable")).count();
  assert!(after > before, "the eleventh failure trips the per-IP limit");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// A server with HTTP and MP bound, the `bob` account, and the `BOB`
/// vehicle; returns `(server, dir, mp addr, http addr)`.
async fn bob_and_vehicle() -> (Running, PathBuf, SocketAddr, SocketAddr)
  {
  let dir = scratch("key-space");
  let mut cfg = config(&dir);
  cfg.http.listen = "127.0.0.1:0".to_string();
  let server = test_start(cfg).await.expect("start");
  let mp = server.bound.mp.expect("mp");
  let http = server.bound.http.expect("http");
  let user = server.handle.kernel().registry().create_user(&NewUser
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
    }).await.expect("user");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  seal(&server, "BOB", VEHICLE_PW, user.id, false).await;
  (server, dir, mp, http)
  }

/// The status code of a raw HTTP response, `0` when it cannot be parsed.
fn http_status(response: &str) -> u16
  {
  response.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

#[tokio::test]
async fn device_success_does_not_clear_user_throttle()
  {
  let (server, dir, mp, http) = bob_and_vehicle().await;
  for n in 0..4
    {
    let body = http_login(http, "bob", "not-the-password").await;
    assert_eq!(http_status(&body), 401, "miss {n}: {body}");
    }
  let _module = scheme0(mp, "MP-C", "BOB", VEHICLE_PW, "").await;
  let body = http_login(http, "bob", "not-the-password").await;
  assert_eq!(http_status(&body), 401, "fifth miss: {body}");
  let body = http_login(http, "bob", "not-the-password").await;
  assert_eq!(http_status(&body), 429, "sixth miss: {body}");
  assert!(body.contains("rate_limited"), "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn user_failures_do_not_block_vehicle_login()
  {
  let (server, dir, mp, http) = bob_and_vehicle().await;
  for n in 0..5
    {
    let body = http_login(http, "bob", "not-the-password").await;
    assert_eq!(http_status(&body), 401, "miss {n}: {body}");
    }
  let _module = scheme0(mp, "MP-C", "BOB", VEHICLE_PW, "").await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The shared world: a server with the `DEMO` vehicle plus `THROT` (for the
/// login-throttle notifications) and `DISAB` (disabled), and the owner
/// username for reading the live store.
async fn world() -> World
  {
  let dir = scratch("session");
  let server = test_start(config(&dir)).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let owner = server.handle.kernel().registry().user(&username).expect("owner").id;
  seal(&server, "THROT", VEHICLE_PW, owner, false).await;
  seal(&server, "DISAB", VEHICLE_PW, owner, true).await;
  World
    {
    server,
    dir,
    username,
    addr,
    }
  }

/// Stops the server cleanly and removes the data directory.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// The stored value of the live metric named by its dotted name, if any.
fn metric(items: &[LiveItem], name: &str) -> Option<String>
  {
  let path = name.replace('.', "/");
  let suffix = format!("/metric/{path}");
  items.iter().find_map(|item|
    {
    if !item.topic.ends_with(&suffix)
      {
      return None;
      }
    match &item.entry
      {
      LiveWrite::Metric(entry) => Some(entry.value.clone()),
      LiveWrite::Retained(_) => None,
      }
    })
  }

/// Polls the live store until the metric holds `value` (or fails after 2 s).
async fn wait_metric(world: &World, name: &str, value: &str)
  {
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let items = world.server.handle.kernel().live().metrics(&world.username, "DEMO");
    if metric(&items, name).as_deref() == Some(value)
      {
      return;
      }
    assert!(Instant::now() < deadline, "metric {name} = {value:?} missing in {items:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// A raw TCP connection to `addr`, split into the buffered read and write
/// halves of a `Link`.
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

  /// Asserts the peer stays silent for 400 ms with an empty read buffer.
  async fn quiet(&mut self)
    {
    assert!(self.read.buffer().is_empty(), "buffered {}", String::from_utf8_lossy(self.read.buffer()));
    let mut buf = [0u8; 8];
    let result = timeout(Duration::from_millis(400), self.read.get_mut().peek(&mut buf)).await;
    assert!(result.is_err(), "unexpected bytes {result:?}");
    }

  /// Waits for the peer to close the connection (EOF) within 3 s.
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

/// An encrypted scheme-0 login of the given client kind, with the optional
/// extra login token appended; performs the handshake and installs the
/// session channel.
async fn scheme0(addr: SocketAddr, kind: &str, vehicle: &str, password: &str, extra: &str) -> Link
  {
  let mut link = connect(addr).await;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).expect("digest");
  let tail = if extra.is_empty()
    {
    String::new()
    }
  else
    {
    format!(" {extra}")
    };
  let line = format!("{kind} 0 {token} {digest} {vehicle}{tail}\r\n");
  link.send(line.as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(password, &server_token, &token).expect("channel"));
  link
  }

/// A plaintext `MP-A 1` app login with the account password.
async fn app_plain(addr: SocketAddr, vehicle: &str) -> Link
  {
  let mut link = connect(addr).await;
  let line = format!("MP-A 1 driver {ACCOUNT_PW} {vehicle}\r\n");
  link.send(line.as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  assert!(text.starts_with("MP-S 1 driver "), "{text}");
  assert!(text.split_whitespace().any(|part| part == "DEMO"), "{text}");
  link.channel = Some(Channel::plain());
  link
  }

/// Reads frames until the login burst ends with `T`, returning them.
async fn burst(link: &mut Link) -> Vec<(u8, String)>
  {
  let mut lines = Vec::new();
  loop
    {
    let (code, payload) = link.frame().await;
    let done = code == b'T';
    lines.push((code, payload));
    if done
      {
      return lines;
      }
    }
  }

/// The login burst must start with `Z` and end with `T`, with `F` records
/// ordered before the `S` ones in between.
fn assert_login_order(lines: &[(u8, String)])
  {
  assert!(lines.len() >= 2, "{lines:?}");
  assert_eq!(lines[0].0, b'Z');
  assert!(lines[0].1 == "0" || lines[0].1 == "1", "{}", lines[0].1);
  assert_eq!(lines.last().unwrap().0, b'T');
  let records: Vec<u8> = lines[1..lines.len() - 1].iter().map(|line| line.0).collect();
  let mut expected = records.clone();
  expected.sort_by_key(|code|
    {
    let rank = match *code
      {
      b'F' => 0u8,
      b'S' => 1,
      _ => 2,
      };
    (rank, *code)
    });
  assert_eq!(records, expected, "{lines:?}");
  }

/// One command round trip: the app's `C`, the module's inbound `C`, the
/// module's `c` reply, and the app's `c`.
async fn command(module: &mut Link, app: &mut Link, marker: &str)
  {
  app.say(b'C', b"7,stat").await;
  let payload = module.until(b'C').await;
  assert_eq!(payload, "7,stat");
  let reply_line = format!("7,0,{marker}");
  module.say(b'c', reply_line.as_bytes()).await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, reply_line);
  }

#[tokio::test]
async fn group_csv_reaches_a_subscriber()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut app).await;
  app.say(b'G', b"DEMOCARS").await;
  // `ovms_democar.pl:358`. Only the group id is split off.
  module.say(b'g', b"DEMOCARS,$soc,$speed,90,0,1,120,$lat,$lon").await;
  let got = app.until(b'g').await;
  assert_eq!(got, "DEMO,DEMOCARS,$soc,$speed,90,0,1,120,$lat,$lon");
  finish(world).await;
  }

#[tokio::test]
async fn module_android_ios_ovmsx_batch_replay_and_throttle()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  let peers = module.frame().await;
  assert_eq!(peers, (b'Z', "0".to_string()));
  // Plaintext from fixtures/module-scheme30.txt. The captured ciphertext used a fixed
  // server token and the 7-character password `carpass`, so the live lines are re-encrypted.
  module.say(b'S', b"80,M,240,10,charging").await;
  module.say(b'L', b"1.2,3.4").await;
  // SPEC §8.1: an `EM` whose inner code is server-owned (`Z`) is dropped
  // and counted, as the plain ingest drops it; nothing is stored or relayed.
  module.say(b'E', b"MZ-secret").await;
  module.say(b'R', b"relay-me").await;
  wait_metric(&world, "v.b.soc", "80").await;
  wait_metric(&world, "v.p.latitude", "1.2").await;
  wait_metric(&world, "v2.S.1", "M").await;
  wait_metric(&world, "v.c.state", "charging").await;
  wait_metric(&world, "v2.R", "relay-me").await;
  wait_metric(&world, "s.v2.connected", "yes").await;
  let stored = world.server.handle.kernel().live().metrics(&world.username, "DEMO");
  assert!(metric(&stored, "v2.E").is_none());

  let temp = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.until(b'Z').await, "1");
  drop(temp);
  assert_eq!(module.until(b'Z').await, "0");

  let mut android = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let android_burst = burst(&mut android).await;
  assert_login_order(&android_burst);
  // SPEC §7.1 (Perl parity): the record renders in the module's own units,
  // so the `M` the module sent comes back (`ApiV2.pm:1228-1231`).
  assert!(android_burst.iter().any(|line| line.0 == b'S' && line.1.starts_with("80,M,240,10,charging")), "{android_burst:?}");
  assert!(android_burst.iter().any(|line| line.0 == b'L' && line.1.starts_with("1.2,3.4")));
  assert!(android_burst.iter().any(|line| line.0 == b'R' && line.1 == "relay-me"));
  android.say(b'A', b"").await;
  assert_eq!(android.until(b'a').await, "");

  let mut bystander = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut bystander).await;
  command(&mut module, &mut android, "android").await;
  bystander.quiet().await;

  // iOS appends an optional image token (`ovmsAppDelegate.m` login line).
  let mut ios = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "car.png").await;
  let ios_burst = burst(&mut ios).await;
  assert_login_order(&ios_burst);
  command(&mut module, &mut ios, "ios").await;
  bystander.quiet().await;

  let mut plain = app_plain(world.addr, "DEMO").await;
  let plain_burst = burst(&mut plain).await;
  assert_login_order(&plain_burst);
  command(&mut module, &mut plain, "tcp").await;

  let mut ws = websocket(world.addr).await;
  let ws_burst = ws_burst(&mut ws).await;
  assert_eq!(ws_burst[0].0, b'Z');
  assert_eq!(ws_burst.last().unwrap().0, b'T');
  ws_send(&mut ws, true, "C7,stat").await;
  assert_eq!(module.until(b'C').await, "7,stat");
  module.say(b'c', b"7,0,ovmsx").await;
  let reply = ws_until(&mut ws, b'c').await;
  assert_eq!(reply, "7,0,ovmsx");
  ws_send(&mut ws, false, "A").await;
  assert_eq!(ws_until(&mut ws, b'a').await, "");
  bystander.quiet().await;

  let mut batch = scheme0(world.addr, "MP-B", "DEMO", VEHICLE_PW, "").await;
  let batch_lines = burst(&mut batch).await;
  assert_login_order(&batch_lines);
  assert_eq!(batch_lines[0].1, "1");
  let mut extra = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut extra).await;
  batch.quiet().await;
  drop(extra);

  let mut second = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  module.closed().await;
  let _ = second.frame().await;

  let mut replay = connect(world.addr).await;
  let token = "replay-token-abcdefgh";
  let digest = digest_b64(VEHICLE_PW, token).unwrap();
  replay.send(format!("MP-C 0 {token} {digest} DEMO\r\n").as_bytes()).await;
  assert!(replay.line().await.is_some(), "first use of the token");
  let mut again = connect(world.addr).await;
  again.send(format!("MP-C 0 {token} {digest} DEMO\r\n").as_bytes()).await;
  assert!(again.line().await.is_none(), "replayed token produced a welcome");

  let notes_before = world.server.handle.kernel().hubs().notifications(&world.username, "THROT").len();
  for _ in 0..5
    {
    let mut bad = connect(world.addr).await;
    bad.send(b"MP-C 0 throttletokenabcdefgh AAAAAAAAAAAAAAAAAAAAAA THROT\r\n").await;
    assert!(bad.line().await.is_none());
    }
  let mut blocked = connect(world.addr).await;
  blocked.send(b"MP-C 0 throttletokenabcdefgh AAAAAAAAAAAAAAAAAAAAAA THROT\r\n").await;
  // SPEC §30 D26: the back-off answers one plaintext busy line before the
  // close, so the firmware retries instead of counting a wrong password.
  let line = blocked.line().await.expect("the back-off answers the busy line");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  let notes = world.server.handle.kernel().hubs().notifications(&world.username, "THROT");
  assert_eq!(notes.len(), notes_before + 1);
  assert_eq!(notes.last().unwrap().text, "Vehicle authentication failed (127.0.0.1)");
  let logged = world.server.lines.lock().expect("lines").clone();
  assert!(logged.iter().any(|line| line.contains("server unavailable")));
  assert!(logged.iter().any(|line| line.contains("replayed client token")));

  let mut disabled = connect(world.addr).await;
  let token = "disabled-token-abcdefgh";
  let digest = digest_b64(VEHICLE_PW, token).unwrap();
  disabled.send(format!("MP-C 0 {token} {digest} DISAB\r\n").as_bytes()).await;
  assert!(disabled.line().await.is_none());

  let mut odd = connect(world.addr).await;
  odd.send(b"HELLO\r\n").await;
  assert!(odd.line().await.is_none());

  finish(world).await;
  }

struct Ws
  {
  stream: TcpStream,
  buf: Vec<u8>,
  }

/// Upgrades to a WebSocket on `/apiv2`, signs the app in, and returns the
/// client with any post-101 bytes buffered.
async fn websocket(addr: SocketAddr) -> Ws
  {
  let mut stream = TcpStream::connect(addr).await.expect("ws connect");
  stream.set_nodelay(true).unwrap();
  let request = "GET /apiv2 HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
  stream.write_all(request.as_bytes()).await.unwrap();
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "websocket upgrade {buf:?}");
    let mut tmp = [0u8; 1024];
    let n = timeout_at(deadline, stream.read(&mut tmp)).await.unwrap().unwrap();
    assert!(n > 0, "upgrade closed");
    buf.extend_from_slice(&tmp[..n]);
    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
      {
      let header = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
      assert!(header.starts_with("http/1.1 101"), "{header}");
      buf.drain(..pos + 4);
      break;
      }
    }
  let mut ws = Ws
    {
    stream,
    buf,
    };
  ws_send(&mut ws, true, &format!("MP-A 1 driver {ACCOUNT_PW} DEMO")).await;
  let welcome = ws_text(&mut ws).await;
  assert!(welcome.starts_with("MP-S 1 driver "), "{welcome}");
  ws
  }

/// Text frames until the login burst ends with `T`, as (code, payload).
async fn ws_burst(ws: &mut Ws) -> Vec<(u8, String)>
  {
  let mut lines = Vec::new();
  loop
    {
    let text = ws_text(ws).await;
    let code = text.as_bytes()[0];
    let payload = text[1..].to_string();
    let done = code == b'T';
    lines.push((code, payload));
    if done
      {
      return lines;
      }
    }
  }

/// Keeps reading frames until one with `want` arrives, and returns its payload.
async fn ws_until(ws: &mut Ws, want: u8) -> String
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "ws waiting for {}", want as char);
    let text = ws_text(ws).await;
    if text.as_bytes().first() == Some(&want)
      {
      return text[1..].to_string();
      }
    }
  }

/// Sends one masked WebSocket frame, text or binary.
async fn ws_send(ws: &mut Ws, text: bool, payload: &str)
  {
  let mask = [9u8, 8, 7, 6];
  let mut frame = Vec::new();
  frame.push(if text { 0x81 } else { 0x82 });
  let len = payload.len();
  if len < 126
    {
    frame.push(0x80 | len as u8);
    }
  else
    {
    frame.push(0x80 | 126);
    frame.extend_from_slice(&(len as u16).to_be_bytes());
    }
  frame.extend_from_slice(&mask);
  for (index, byte) in payload.bytes().enumerate()
    {
    frame.push(byte ^ mask[index % 4]);
    }
  ws.stream.write_all(&frame).await.unwrap();
  }

/// The next text frame from the stream, buffering partial reads.
async fn ws_text(ws: &mut Ws) -> String
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if let Some(text) = take_frame(&mut ws.buf)
      {
      return text;
      }
    assert!(Instant::now() < deadline, "websocket frame");
    let mut tmp = [0u8; 1024];
    let n = timeout_at(deadline, ws.stream.read(&mut tmp)).await.expect("ws timeout").expect("ws read");
    assert!(n > 0, "websocket closed");
    ws.buf.extend_from_slice(&tmp[..n]);
    }
  }

/// Pops one complete frame off the front of `buf`, or `None` while it is
/// incomplete; non-text/binary opcodes yield `None` and are dropped.
fn take_frame(buf: &mut Vec<u8>) -> Option<String>
  {
  if buf.len() < 2
    {
    return None;
    }
  let opcode = buf[0] & 0x0f;
  let masked = buf[1] & 0x80 != 0;
  let mut len = (buf[1] & 0x7f) as usize;
  let mut start = 2;
  if len == 126
    {
    if buf.len() < 4
      {
      return None;
      }
    len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    start = 4;
    }
  let mask_len = if masked { 4 } else { 0 };
  if buf.len() < start + mask_len + len
    {
    return None;
    }
  let mut data = buf[start + mask_len..start + mask_len + len].to_vec();
  if masked
    {
    let mask = buf[start..start + 4].to_vec();
    for (index, byte) in data.iter_mut().enumerate()
      {
      *byte ^= mask[index % 4];
      }
    }
  buf.drain(..start + mask_len + len);
  if opcode == 0x1 || opcode == 0x2
    {
    Some(String::from_utf8_lossy(&data).into_owned())
    }
  else
    {
    None
    }
  }

/// The body of the idle-limit tests: signs `role` in with the one-second
/// idle cap applied by `seconds_field`, and expects the server to close.
async fn expect_idle_close(role: &str, seconds_field: fn(&mut Config))
  {
  let dir = scratch(role);
  let mut cfg = config(&dir);
  seconds_field(&mut cfg);
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let token = format!("idle-{role}-token-abcdefgh");
  let line = match role
    {
    "app" => format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n"),
    "batch" =>
      {
      let digest = digest_b64(VEHICLE_PW, &token).unwrap();
      format!("MP-B 0 {token} {digest} DEMO\r\n")
      }
    _ =>
      {
      let digest = digest_b64(VEHICLE_PW, &token).unwrap();
      format!("MP-C 0 {token} {digest} DEMO\r\n")
      }
    };
  stream.write_all(line.as_bytes()).await.unwrap();
  let mut got = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(4);
  loop
    {
    let mut tmp = [0u8; 512];
    match timeout_at(deadline, stream.read(&mut tmp)).await
      {
      Ok(Ok(0)) => break,
      Ok(Ok(n)) => got.extend_from_slice(&tmp[..n]),
      other => panic!("idle {role} stayed open: {other:?} {got:?}"),
      }
    }
  let text = String::from_utf8_lossy(&got);
  assert!(text.contains("MP-S"), "{text}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn limit_mp_idle_module_seconds()
  {
  expect_idle_close("module", |cfg| cfg.limits.mp_idle_module_seconds = 1).await;
  }

#[tokio::test]
async fn limit_mp_idle_app_seconds()
  {
  expect_idle_close("app", |cfg| cfg.limits.mp_idle_app_seconds = 1).await;
  }

#[tokio::test]
async fn limit_mp_idle_batch_seconds()
  {
  expect_idle_close("batch", |cfg| cfg.limits.mp_idle_batch_seconds = 1).await;
  }

/// Extracts the Android 19-character `YYYY-MM-DD hh:mm:ss` stamp field of a
/// `C32` row, asserting its shape.
fn android_stamp(line: &str) -> String
  {
  let fields: Vec<&str> = line.split(',').collect();
  assert!(fields.len() > 5, "{line}");
  let stamp = fields[5];
  let bytes = stamp.as_bytes();
  assert_eq!(bytes.len(), 19, "{stamp}");
  assert_eq!(&bytes[4..5], b"-");
  assert_eq!(&bytes[7..8], b"-");
  assert_eq!(&bytes[10..11], b" ");
  assert_eq!(&bytes[13..14], b":");
  assert_eq!(&bytes[16..17], b":");
  stamp.to_string()
  }

/// Inserts one history row for `DEMO` through the kernel.
async fn remember(world: &World, kind: &str, number: i64, at: i64, data: &str)
  {
  world.server.handle.kernel().record_history(&NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: kind.to_string(),
    record_number: number,
    timestamp: at,
    lifetime: 86_400,
    expires_at: unix_ms() + 86_400_000 * 10,
    data: data.to_string(),
    subtype: None,
    }).await.expect("history");
  }

#[tokio::test]
async fn history_commands_match_perl_dates()
  {
  let dir = scratch("history");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.limits.commands_per_minute_per_vehicle = 5;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  let day = 86_400_000;
  remember(&world, "*-OVM-Utilisation", 1, 0, "old").await;
  remember(&world, "*-OVM-Utilisation", 1, day, "a").await;
  remember(&world, "*-OVM-Utilisation", 2, day + 3_600_000, "b").await;
  remember(&world, "*-OVM-Utilisation", 1, day * 2, "c").await;
  remember(&world, "trip", 9, day, "zz").await;
  let mut app = app_plain(world.addr, "DEMO").await;
  let _ = burst(&mut app).await;
  app.say(b'C', b"30").await;
  assert_eq!(app.until(b'c').await, "30,0,1,3,1970-01-03,c");
  assert_eq!(app.until(b'c').await, "30,0,2,3,1970-01-02,a,b");
  assert_eq!(app.until(b'c').await, "30,0,3,3,1970-01-01,old");
  app.say(b'C', b"31").await;
  assert_eq!(app.until(b'c').await, "31,0,1,2,*-OVM-Utilisation,2,3,126,1970-01-02 00:00:00,1970-01-03 00:00:00");
  assert_eq!(app.until(b'c').await, "31,0,2,2,trip,1,1,30,1970-01-02 00:00:00,1970-01-02 00:00:00");
  app.say(b'C', b"32,trip").await;
  let row = app.until(b'c').await;
  assert_eq!(android_stamp(&row), "1970-01-02 00:00:00");
  assert_eq!(row, "32,0,1,1,trip,1970-01-02 00:00:00,9,zz");
  app.say(b'C', b"32,trip,1970-01-03").await;
  assert_eq!(app.until(b'c').await, "32,1,No historical data available");
  app.say(b'C', b"31,1970-01-02").await;
  assert_eq!(app.until(b'c').await, "31,0,1,1,*-OVM-Utilisation,2,2,84,1970-01-02 01:00:00,1970-01-03 00:00:00");
  let user = world.server.handle.kernel().registry().user(&world.username).expect("user");
  let (_id, secret) = world.server.handle.auth().create_api_key(user.id, "reader", &["v2".to_string()]).await.expect("key");
  let mut keyed = connect(world.addr).await;
  keyed.send(format!("MP-A 1 {} {} DEMO\r\n", world.username, secret.expose()).as_bytes()).await;
  let welcome = keyed.line().await.expect("welcome");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1 "));
  keyed.channel = Some(Channel::plain());
  let _ = burst(&mut keyed).await;
  keyed.say(b'C', b"32,trip").await;
  assert_eq!(keyed.until(b'c').await, "32,1");
  app.say(b'C', b"30").await;
  assert_eq!(app.until(b'c').await, "30,1");
  finish(world).await;
  }

#[tokio::test]
async fn scoped_key_does_not_forward()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  let user = world.server.handle.kernel().registry().user(&world.username).expect("user");
  let (_id, secret) = world.server.handle.auth().create_api_key(user.id, "phone", &["v2".to_string()]).await.expect("key");
  let mut app = connect(world.addr).await;
  app.send(format!("MP-A 1 {} {} DEMO\r\n", world.username, secret.expose()).as_bytes()).await;
  let welcome = app.line().await.expect("welcome");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1 "));
  app.channel = Some(Channel::plain());
  let _ = burst(&mut app).await;
  assert_eq!(module.until(b'Z').await, "1");
  app.say(b'C', b"5,stat").await;
  assert_eq!(app.until(b'c').await, "5,1");
  module.quiet().await;
  app.say(b'Q', b"hi").await;
  module.quiet().await;
  app.say(b'C', b"nope").await;
  module.quiet().await;
  finish(world).await;
  }

#[tokio::test]
async fn groups_replay_per_vehicle_and_batch_does_not_subscribe()
  {
  let world = world().await;
  let mut demo = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(demo.frame().await.0, b'Z');
  let mut throt = scheme0(world.addr, "MP-C", "THROT", VEHICLE_PW, "").await;
  assert_eq!(throt.frame().await.0, b'Z');
  demo.say(b'g', b"DRIVE,from-demo").await;
  throt.say(b'g', b"DRIVE,from-throt").await;
  tokio::time::sleep(Duration::from_millis(50)).await;
  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut app).await;
  app.say(b'G', b"drive,tail").await;
  let mut replay = vec![app.until(b'g').await, app.until(b'g').await];
  replay.sort();
  assert_eq!(replay, vec!["DEMO,DRIVE,from-demo".to_string(), "THROT,DRIVE,from-throt".to_string()]);
  let mut batch = scheme0(world.addr, "MP-B", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut batch).await;
  batch.say(b'G', b"DRIVE").await;
  let mut batch_replay = vec![batch.until(b'g').await, batch.until(b'g').await];
  batch_replay.sort();
  assert_eq!(batch_replay, replay);
  demo.say(b'g', b"DRIVE,later").await;
  assert_eq!(app.until(b'g').await, "DEMO,DRIVE,later");
  batch.quiet().await;
  drop(demo);
  tokio::time::sleep(Duration::from_millis(50)).await;
  app.say(b'G', b"DRIVE").await;
  assert_eq!(app.until(b'g').await, "THROT,DRIVE,from-throt");
  finish(world).await;
  }

#[tokio::test]
async fn hub_closed_and_close_vehicle_end_sessions()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut app).await;
  world.server.handle.kernel().hubs().remove(&world.username, "DEMO");
  app.closed().await;
  let logged = world.server.lines.lock().expect("lines").clone();
  assert!(logged.iter().any(|line| line.contains("hub closed")), "{logged:?}");
  world.server.handle.kernel().close_vehicle("DEMO");
  module.closed().await;
  finish(world).await;
  }

#[tokio::test]
async fn invalid_vehicle_id_closes_and_mixed_case_still_authenticates()
  {
  let world = world().await;
  let mut invalid = connect(world.addr).await;
  invalid.send(b"MP-C 0 tokendigestnotused AAAAAAAAAAAAAAAAAAAAAA bad id\r\n").await;
  assert!(invalid.line().await.is_none(), "illegal vehicle id produced a welcome");
  let _mixed = scheme0(world.addr, "MP-C", "demo", VEHICLE_PW, "").await;
  finish(world).await;
  }

/// One masked WebSocket text frame carrying `payload`.
fn masked_text(payload: &str) -> Vec<u8>
  {
  let mask = [1u8, 2, 3, 4];
  let mut frame = vec![0x81];
  let len = payload.len();
  if len < 126
    {
    frame.push(0x80 | len as u8);
    }
  else
    {
    frame.push(0x80 | 126);
    frame.extend_from_slice(&(len as u16).to_be_bytes());
    }
  frame.extend_from_slice(&mask);
  for (index, byte) in payload.bytes().enumerate()
    {
    frame.push(byte ^ mask[index % 4]);
    }
  frame
  }

/// A raw `/apiv2` WebSocket upgrade on a bare TCP stream, returning before
/// anything is sent over it.
async fn apiv2_upgrade(addr: SocketAddr) -> TcpStream
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(b"GET /apiv2 HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.expect("upgrade");
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    assert!(Instant::now() < deadline, "upgrade");
    let mut tmp = [0u8; 512];
    let n = timeout_at(deadline, stream.read(&mut tmp)).await.expect("upgrade read").expect("upgrade io");
    assert!(n > 0);
    buf.extend_from_slice(&tmp[..n]);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      break;
      }
    }
  stream
  }

/// A raw `POST /api/v2/auth/login`, returning the full response text.
async fn http_login(addr: SocketAddr, username: &str, password: &str) -> String
  {
  let body = format!(r#"{{"username":"{username}","password":"{password}"}}"#);
  let request = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
  let mut stream = TcpStream::connect(addr).await.expect("http");
  stream.write_all(request.as_bytes()).await.expect("post");
  let mut buf = Vec::new();
  let _ = timeout(Duration::from_secs(15), stream.read_to_end(&mut buf)).await.expect("login body");
  String::from_utf8_lossy(&buf).into_owned()
  }

#[tokio::test]
async fn null_hash_rejects_ovms_unknown_user()
  {
  let dir = scratch("null-hash");
  let mut cfg = config(&dir);
  cfg.http.listen = "127.0.0.1:0".to_string();
  cfg.v2.allow_password_on_plaintext = true;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let http = server.bound.http.expect("http");
  server.handle.kernel().registry().create_user(&NewUser
    {
    username: "demo".to_string(),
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
  let body = http_login(http, "demo", "ovms-unknown-user").await;
  assert!(body.contains("401"), "{body}");
  assert!(body.contains("invalid_credentials"), "{body}");
  let mut plain = connect(addr).await;
  plain.send(b"MP-A 1 demo ovms-unknown-user DEMO\r\n").await;
  let welcome = plain.line().await;
  assert!(welcome.is_none(), "MP-A 1 accepted a user with no password hash: {}", String::from_utf8_lossy(welcome.as_deref().unwrap_or_default()));
  let mut ws = apiv2_upgrade(addr).await;
  ws.write_all(&masked_text("MP-A 1 demo ovms-unknown-user DEMO")).await.expect("frame");
  let mut got = Vec::new();
  let _ = timeout(Duration::from_secs(15), ws.read_to_end(&mut got)).await.expect("apiv2");
  let text = String::from_utf8_lossy(&got);
  assert!(!text.contains("MP-S"), "{text}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn scheme0_history_commands_use_android_dates()
  {
  let dir = scratch("scheme0-history");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.limits.commands_per_minute_per_vehicle = 20;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  remember(&world, "trip", 9, 86_400_000, "zz").await;
  for kind in ["MP-A", "MP-B"]
    {
    let mut link = scheme0(world.addr, kind, "DEMO", VEHICLE_PW, "").await;
    let _ = burst(&mut link).await;
    link.say(b'C', b"32,trip").await;
    let row = link.until(b'c').await;
    assert_eq!(android_stamp(&row), "1970-01-02 00:00:00", "{kind} {row}");
    assert!(row.starts_with("32,0,"), "{kind} {row}");
    }
  finish(world).await;
  }

#[tokio::test]
async fn history_commands_keep_the_newest_rows()
  {
  let dir = scratch("history-newest");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.limits.commands_per_minute_per_vehicle = 20;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  // SPEC §7.4: `C32` returns every matching row up to 10,000 (section 25
  // decision 18; Perl had no cap). One row over the cap: the oldest is
  // what goes.
  for number in 1..=10_001
    {
    remember(&world, "trip", number, number * 1_000, &format!("row{number}")).await;
    }
  let mut app = app_plain(world.addr, "DEMO").await;
  let _ = burst(&mut app).await;
  app.say(b'C', b"32,trip").await;
  let first = app.until(b'c').await;
  assert!(first.contains(",2,row2"), "oldest row was kept: {first}");
  assert!(!first.contains("row1"), "{first}");
  finish(world).await;
  }

#[tokio::test]
async fn apiv2_flood_closes_and_drops_the_peer()
  {
  let dir = scratch("apiv2-flood");
  let mut cfg = config(&dir);
  cfg.limits.write_seconds = 1;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut ws = apiv2_upgrade(addr).await;
  let login = format!("MP-A 1 {username} {ACCOUNT_PW} DEMO");
  ws.write_all(&masked_text(&login)).await.expect("login");
  for _ in 0..20_000
    {
    if ws.write_all(&masked_text("A")).await.is_err()
      {
      break;
      }
    }
  let mut got = [0u8; 8];
  let result = timeout(Duration::from_secs(5), ws.read(&mut got)).await;
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "socket stayed open: {result:?}");
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    if server.handle.kernel().app_peer_count(&username, "DEMO") == 0
      {
      break;
      }
    assert!(Instant::now() < deadline, "peer was not removed");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

#[tokio::test]
async fn demo_module_login_is_refused()
  {
  let dir = scratch("demo-module");
  let mut cfg = config(&dir);
  cfg.democar.enabled = true;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    if server.handle.kernel().registry().vehicle("DEMO").is_some()
      {
      break;
      }
    assert!(Instant::now() < deadline, "demo car did not register DEMO");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let mut link = connect(addr).await;
  link.send(b"MP-C 0 t0001abcdefghijklmnop aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa DEMO\r\n").await;
  assert!(link.line().await.is_none(), "a module logged in as the demo car");
  let logged = server.lines.lock().expect("lines").clone();
  assert!(logged.iter().any(|line| line.contains("the demo car owns DEMO")), "{logged:?}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §6 (round A3f-1): the registry holds the sealed vehicle password,
/// so an MP module login reads no store row. The normal path first: the
/// module logs in with the right password; the wrong one is refused. After
/// `vehicle password regenerate` the registry copy is current: the new
/// password works and the old one is refused.
#[tokio::test]
async fn mp_module_login_reads_no_store_row()
  {
  let dir = scratch("module-registry");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  module.say(b'S', b"0,12.3").await;
  // The wrong password is refused.
  let mut bad = connect(addr).await;
  bad.send(b"MP-C 0 t0002abcdefghijklmnop aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa DEMO\r\n").await;
  bad.closed().await;
  // The whole login makes no store read: the sealed password is in the
  // registry (SPEC §6).
  let before = server.handle.auth().store_reads();
  let _module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  let reads = server.handle.auth().store_reads() - before;
  assert_eq!(reads, 0, "an MP module login must not read the store, not {reads} times");
  // A regenerate updates the registry copy: the new password works.
  let caller = ovms_auth::Caller
    {
    principal: ovms_core::Principal::User
      {
      username: "driver".to_string(),
      },
    credential_id: "password:1".to_string(),
    interactive: true,
    must_change_password: false,
    permissions: Vec::new(),
    issued_at: None,
    auth_time: None,
    sid: None,
    };
  let secret = server.handle.auth().regenerate_vehicle_password(&caller, "DEMO", ovms_core::Interface::HttpV2).await.expect("regenerate");
  let mut fresh = scheme0(addr, "MP-C", "DEMO", secret.expose(), "").await;
  fresh.say(b'S', b"0,12.3").await;
  // The old password is refused.
  let mut stale = connect(addr).await;
  stale.send(format!("MP-C 0 t0003abcdefghijklmnop {} DEMO\r\n", ovms_v2::digest_b64(VEHICLE_PW, "t0003abcdefghijklmnop").expect("digest")).as_bytes()).await;
  stale.closed().await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §7.5: an `h` record is written inline and acknowledged after the
/// row exists; `H` records go through the write queue and land without an
/// ack.
#[tokio::test]
async fn history_h_records_batched()
  {
  let dir = scratch("history-queue");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  // SPEC §8.1, D25: this test is about write-queue batching, not the inbound
  // rate, so the per-session bucket is off (0 = no cap): the 120 `H` records
  // would otherwise only measure the throttle.
  cfg.limits.messages_per_second = 0;
  cfg.limits.bytes_per_second = 0;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  // The acknowledged `h` record: the ack comes only after the row exists.
  module.say(b'h', b"0,0,trip,1,86400,inline").await;
  assert_eq!(module.until(b'h').await, "0");
  let rows = server.handle.kernel().history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("trip".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 1, "the acknowledged record is stored before the ack");
  assert_eq!(rows[0].data, "inline");
  // The unacknowledged `H` records: 120 through the write queue.
  for n in 1..=120
    {
    module.say(b'H', format!("bulk,{n},86400,data-{n}").as_bytes()).await;
    }
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = server.handle.kernel().history().query(&ovms_store::HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: Some("bulk".to_string()),
      from: None,
      to: None,
      now: unix_ms(),
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("query");
    if rows.len() >= 120
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} bulk rows landed", rows.len());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(server.handle.kernel().history_dropped(), 0, "nothing was dropped");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §7.5: a full write queue drops the record, counts it in
/// `records_dropped`, and logs exactly one rate-limited WARN per minute.
/// The writer test hook parks the writer, so the count is exact: the
/// configured queue in it, the rest dropped. The queue size is this test's
/// config (`history.queue_records`, round A15).
#[tokio::test]
async fn history_h_queue_full_drops_and_counts()
  {
  let dir = scratch("history-full");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.history.queue_records = 64;
  // SPEC §8.1, D25: this test is about the full-queue drop count, not the
  // inbound rate, so the per-session bucket is off (0 = no cap): the 1_030
  // `H` records would otherwise only measure the throttle.
  cfg.limits.messages_per_second = 0;
  cfg.limits.bytes_per_second = 0;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  // Park the writer before any record exists, so the queue fills.
  server.handle.kernel().pause_history_writes(true);
  const SENT: usize = 1_030;
  for n in 1..=SENT
    {
    module.say(b'H', format!("bulk,{n},86400,data-{n}").as_bytes()).await;
    }
  let expected = (SENT - 64) as u64;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if server.handle.kernel().history_dropped() >= expected
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} dropped so far", server.handle.kernel().history_dropped());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let dropped = server.handle.kernel().history_dropped();
  assert_eq!(dropped, expected, "records_dropped rises by exactly the extra records");
  // One line per minute: the burst logs exactly one WARN.
  let warned = server.lines.lock().expect("lines").iter().filter(|line| line.contains(" WARN history ") && line.contains("queue full")).count();
  assert_eq!(warned, 1, "one rate-limited WARN per minute, not {warned}");
  // Release the writer: every queued record lands.
  server.handle.kernel().pause_history_writes(false);
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = server.handle.kernel().history().query(&ovms_store::HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: Some("bulk".to_string()),
      from: None,
      to: None,
      now: unix_ms(),
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("query");
    if rows.len() >= SENT - expected as usize
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} rows landed", rows.len());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(server.handle.kernel().history_dropped(), expected, "nothing else was dropped");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Round A15, SPEC §7.5: at shutdown the writer drains the queue for
/// `history.drain_seconds`; what is left then is counted in
/// `records_dropped` and logged with its count. The parked writer cannot
/// drain, so the queue's records are the loss.
#[tokio::test]
async fn shutdown_counts_the_records_the_drain_could_not_take()
  {
  let dir = scratch("history-drain");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.history.queue_records = 64;
  cfg.history.drain_seconds = 1;
  let server = test_start(cfg).await.expect("start");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let addr = server.bound.mp.expect("mp");
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  server.handle.kernel().pause_history_writes(true);
  // The pause must reach every shard writer before the records come, or a
  // writer caught mid-recv writes its record first (round A15: eight
  // concurrent shard writers).
  tokio::time::sleep(Duration::from_millis(100)).await;
  for n in 1..=10
    {
    module.say(b'H', format!("bulk,{n},86400,data-{n}").as_bytes()).await;
    }
  // The queue has taken the records: none dropped while nothing is written.
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if server.handle.kernel().history_rate_totals().0 >= 10
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} queued", server.handle.kernel().history_rate_totals().0);
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(server.handle.kernel().history_dropped(), 0, "the queue took every record");
  // What the server received and has not written is what the drain will
  // count as lost (the pause holds; the connection's own pre-park records
  // were written before it landed).
  let kernel = server.handle.kernel().clone();
  let (arrivals, _, written, dropped) = server.handle.kernel().history_rate_totals();
  assert_eq!(dropped, 0, "nothing dropped before the shutdown");
  assert_eq!(server.stop().await, 0);
  assert_eq!(kernel.history_dropped(), arrivals - written, "the drain counted what it could not take ({arrivals} arrived, {written} written)");
  // The WARN with the count ("the history writer did not drain in time; 10
  // records lost") is emitted by the writer task, which runs outside the
  // test's captured log scope, so `lines` cannot hold it; the soak run's
  // WARN/ERROR grep shows the line. The count itself is the assertion.
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §8.1: on the MP port, an HTTP request that is not a valid `/apiv2`
/// WebSocket upgrade gets one error answer and the connection is closed (no
/// keep-alive), and the 15 s first-line deadline covers the whole
/// pre-upgrade exchange up to the `101`. The normal path first: a real
/// upgrade works and stays open. `http_header_seconds` is raised above the
/// 15 s so the close of the slow exchange can only be the pre-upgrade
/// deadline, not hyper's own header timeout.
#[tokio::test]
async fn mp_port_http_non_upgrade_closes()
  {
  let dir = scratch("apiv2-close");
  let mut cfg = config(&dir);
  cfg.limits.http_header_seconds = 60;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  // The normal path: the upgrade answers 101 and the socket stays open;
  // `websocket` signs in over it and asserts the welcome.
  let _ws = websocket(addr).await;
  // A `GET /apiv2` without upgrade headers: one answer, then EOF.
  let mut plain = connect(addr).await;
  plain.send(b"GET /apiv2 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await;
  let mut answer = Vec::new();
  let _ = timeout(Duration::from_secs(5), plain.read.read_to_end(&mut answer)).await.expect("answer");
  let text = String::from_utf8_lossy(&answer);
  assert!(text.starts_with("HTTP/1.1 4"), "one error answer: {text}");
  assert!(text.to_ascii_lowercase().contains("connection: close"), "no keep-alive: {text}");
  // A slow pre-upgrade exchange is closed by the one first-line deadline:
  // the first line arrives at once, the rest of the headers dribble in well
  // inside hyper's per-section timeout, and the socket closes at the 15 s
  // total. At 12 s the socket is still open.
  let mut slow = connect(addr).await;
  slow.send(b"GET /apiv2 HTTP/1.1\r\n").await;
  let started = Instant::now();
  for part in ["Host: 127.0.0.1\r\n", "X-Dribble: 1\r\n", "X-Dribble: 2\r\n", "X-Dribble: 3\r\n", "X-Dribble: 4\r\n"]
    {
    tokio::time::sleep(Duration::from_secs(2)).await;
    slow.send(part.as_bytes()).await;
    }
  assert!(started.elapsed() < Duration::from_secs(14), "closed too early: {:?}", started.elapsed());
  tokio::time::sleep(Duration::from_secs(2)).await;
  let mut buf = Vec::new();
  let _ = timeout(Duration::from_secs(10), slow.read.read_to_end(&mut buf)).await.expect("slow close");
  let waited = started.elapsed();
  assert!(waited >= Duration::from_secs(14) && waited < Duration::from_secs(25), "closed by the 15 s deadline, after {waited:?}");
  assert!(buf.is_empty() || String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 4"), "{}", String::from_utf8_lossy(&buf));
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §9.2: the failed-login throttle is keyed by (account, source
/// address) only, and there is no account-wide block. The source is the
/// PROXY header of the trusted loopback peer. The normal path first: one
/// bad login from A slows nothing. Then 20 bad logins from A: A is
/// throttled, while the right credential from source B logs in at once —
/// for the vehicle key (the MP module) and for the account key (`MP-A 1`)
/// alike. From A the right credential is refused while the block lasts.
#[tokio::test]
async fn throttle_is_per_account_and_source_mp()
  {
  let dir = scratch("throttle-key");
  let mut cfg = config(&dir);
  cfg.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  // The normal path: one bad digest from A slows nothing.
  let mut bad = proxied(addr, "198.51.100.1").await;
  bad.send(b"MP-C 0 n00001abcdefghijklmnop AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  assert!(bad.line().await.is_none(), "a bad digest is refused");
  let good = scheme0_from(proxied(addr, "198.51.100.1").await, "MP-C", "DEMO", VEHICLE_PW).await;
  drop(good);
  // 20 bad logins for the vehicle from source A. The first five close
  // silently; then the back-off is in force and answers the busy line
  // (SPEC §30 D26).
  for index in 0..5
    {
    let mut bad = proxied(addr, "198.51.100.7").await;
    bad.send(format!("MP-C 0 n{:04}abcdefghijklmnop AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n", index + 10).as_bytes()).await;
    assert!(bad.line().await.is_none(), "failure {index}");
    }
  let mut throttled = proxied(addr, "198.51.100.7").await;
  throttled.send(b"MP-C 0 n0015abcdefghijklmnop AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  let line = throttled.line().await.expect("the back-off answers the busy line");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  // The right digest from source B logs in at once: no account-wide block.
  let good = scheme0_from(proxied(addr, "198.51.100.8").await, "MP-C", "DEMO", VEHICLE_PW).await;
  drop(good);
  // From A the right digest is still refused while the block lasts, with
  // the busy line the throttle answers (SPEC §30 D26).
  let mut blocked = proxied(addr, "198.51.100.7").await;
  let digest = digest_b64(VEHICLE_PW, "n9999abcdefghijklmnop").expect("digest");
  blocked.send(b"MP-C 0 n9999abcdefghijklmnop ").await;
  blocked.send(format!("{digest} DEMO\r\n").as_bytes()).await;
  let line = blocked.line().await.expect("A is still throttled");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  // The same shape for the account key, `MP-A 1` with the password.
  for index in 0..20
    {
    let mut bad = proxied(addr, "198.51.100.9").await;
    bad.send(format!("MP-A 1 {username} not-the-password DEMO\r\n").as_bytes()).await;
    assert!(bad.line().await.is_none(), "app failure {index}");
    }
  let mut good = proxied(addr, "198.51.100.10").await;
  good.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let welcome = good.line().await.expect("the app signs in from B at once");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1"), "{}", String::from_utf8_lossy(&welcome));
  let mut blocked = proxied(addr, "198.51.100.9").await;
  blocked.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  assert!(blocked.line().await.is_none(), "A is still throttled");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// A connection whose PROXY header names `source` as the client address.
async fn proxied(addr: SocketAddr, source: &str) -> Link
  {
  let mut link = connect(addr).await;
  link.send(format!("PROXY TCP4 {source} 127.0.0.1 40000 6867\r\n").as_bytes()).await;
  link
  }

/// A scheme-0 login on a link whose first line is already sent.
async fn scheme0_from(mut link: Link, kind: &str, vehicle: &str, password: &str) -> Link
  {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("k{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).expect("digest");
  link.send(format!("{kind} 0 {token} {digest} {vehicle}\r\n").as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(password, &server_token, &token).expect("channel"));
  link
  }

/// SPEC §7.4 (Perl `ApiV2.pm:1019-1136`): a `c` reply to a queued command
/// goes to the requester only; with no command waiting the line is
/// unsolicited and goes to every app and batch session of the vehicle.
/// The firmware relies on it: the USSD text arrives as a second `c41`
/// (`ovms_server_v2.cpp:2224-2228`).
#[tokio::test]
async fn unsolicited_c_reply_reaches_all_apps()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut app).await;
  let mut second = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut second).await;
  let mut batch = scheme0(world.addr, "MP-B", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut batch).await;
  // The normal path first: the reply to a queued command reaches the
  // requester only, and nobody else sees a `c`.
  command(&mut module, &mut app, "asked").await;
  second.quiet().await;
  batch.quiet().await;
  // The unsolicited path: the queue is empty, so the line goes to every
  // app and batch client, and no command record is made.
  module.say(b'c', b"41,0,USSD text").await;
  assert_eq!(app.until(b'c').await, "41,0,USSD text");
  assert_eq!(second.until(b'c').await, "41,0,USSD text");
  assert_eq!(batch.until(b'c').await, "41,0,USSD text");
  finish(world).await;
  }

/// SPEC §7.4 (Perl `ApiV2.pm:1130-1134`): a reply that arrives after the
/// command timeout has no waiting command any more, so it is relayed to
/// every app and batch session like any unsolicited `c`. The timeout is
/// shrunk to 1 s so the test does not wait the 30 s default.
#[tokio::test]
async fn late_c_reply_after_timeout_reaches_apps()
  {
  let dir = scratch("late-c");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  cfg.limits.command_timeout_seconds = 1;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut app).await;
  let mut second = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut second).await;
  // The normal path first: a reply inside the window goes to the requester
  // only.
  command(&mut module, &mut app, "quick").await;
  second.quiet().await;
  // A command that outlives the timeout: the app is told `expired`…
  app.say(b'C', b"8,script").await;
  assert_eq!(module.until(b'C').await, "8,script");
  assert_eq!(app.until(b'c').await, "8,1,expired");
  // …and the late reply still arrives, to every app session.
  module.say(b'c', b"8,0,script output").await;
  assert_eq!(app.until(b'c').await, "8,0,script output");
  assert_eq!(second.until(b'c').await, "8,0,script output");
  finish(world).await;
  }

/// SPEC §7.5 (`ApiV2.pm:1229-1231`): every stored module record is also a
/// history row - type = the record code, number 0, the raw payload - so
/// `C32,D` answers (Android's 12 V battery screen reads it,
/// `AuxBatteryData.kt:70-84`). The normal upsert first: a second write
/// with the same key replaces the row, as Perl's `DbSaveHistorical` does.
#[tokio::test]
async fn c32_d_reads_the_message_log()
  {
  let dir = scratch("log-history");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  module.say(b'D', b"12,3600,80,100").await;
  // A second apart, so the two rows carry different seconds.
  tokio::time::sleep(Duration::from_millis(1100)).await;
  module.say(b'D', b"12,3601,79,101").await;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = world.server.handle.kernel().history().query(&ovms_store::HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: Some("D".to_string()),
      from: None,
      to: None,
      now: unix_ms(),
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("query");
    if rows.len() >= 2
      {
      assert_eq!(rows.len(), 2, "{rows:?}");
      assert_eq!(rows[0].record_number, 0, "the log row is number 0: {rows:?}");
      assert_eq!(rows[0].data, "12,3600,80,100");
      assert_eq!(rows[1].data, "12,3601,79,101");
      break;
      }
    assert!(Instant::now() < deadline, "only {} log rows landed", rows.len());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // The app reads the log with `C32,D`.
  let mut app = app_plain(world.addr, "DEMO").await;
  let _ = burst(&mut app).await;
  app.say(b'C', b"32,D").await;
  let first = app.until(b'c').await;
  let fields: Vec<&str> = first.split(',').collect();
  assert_eq!(fields[0], "32");
  assert_eq!(fields[1], "0");
  assert_eq!(fields[2], "1");
  assert_eq!(fields[3], "2");
  assert_eq!(fields[4], "D");
  assert_eq!(fields[6], "0");
  assert_eq!(fields[7..].join(","), "12,3600,80,100");
  let stamp = fields[5];
  assert_eq!(stamp.len(), 19, "{stamp}");
  assert_eq!(&stamp.as_bytes()[4..5], b"-");
  assert_eq!(&stamp.as_bytes()[10..11], b" ");
  let second_row = app.until(b'c').await;
  assert!(second_row.ends_with(",0,12,3601,79,101"), "{second_row}");
  // SPEC §7.5: a second write with the same key replaces data and expiry,
  // as Perl's `DbSaveHistorical` upsert does - two records of one code in
  // the same second are one row.
  for data in ["first", "second"]
    {
    world.server.handle.kernel().record_history(&NewHistory
      {
      vehicle_id: "DEMO".to_string(),
      record_type: "D".to_string(),
      record_number: 0,
      timestamp: 50_000,
      lifetime: 86_400,
      expires_at: unix_ms() + 86_400_000 * 10,
      data: data.to_string(),
      subtype: None,
      }).await.expect("history");
    }
  let rows = world.server.handle.kernel().history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("D".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  let same_second: Vec<_> = rows.iter().filter(|row| row.timestamp == 50_000).collect();
  assert_eq!(same_second.len(), 1, "one row per key: {rows:?}");
  assert_eq!(same_second[0].data, "second", "the later write replaced the row");
  finish(world).await;
  }

/// SPEC §7.5 (`DbDBI.pm:94-137,395-417`): the server counts every MP line
/// it receives and sends per vehicle and client type, and once a minute
/// adds each counter to the four `*-OVM-Utilisation` rows of the current
/// UTC day, added on duplicate, kept 90 days (owner 2026-12-17). A batch
/// client is not counted (`DbDBI.pm:117-131` flushes only `C` and `A`).
#[tokio::test]
async fn utilisation_records_written_and_kept_90_days()
  {
  let dir = scratch("utilisation");
  let mut cfg = config(&dir);
  cfg.history.backend = HistoryBackend::Sqlite;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let world = World
    {
    server,
    dir,
    username,
    addr,
    };
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  module.say(b'S', b"80,K,240,10,charging").await;
  let kernel = world.server.handle.kernel();
  let written = kernel.flush_utilisation().await;
  assert_eq!(written, 4, "one counter key (the module), four rows: {written}");
  let (day, expires) = ovms_core::utilisation_window(unix_ms());
  let rows = kernel.history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("*-OVM-Utilisation".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 4, "{rows:?}");
  for row in &rows
    {
    assert_eq!(row.timestamp, day, "{row:?}");
    assert_eq!(row.expires_at, expires, "the row is kept 90 days from its UTC day: {row:?}");
    }
  let number = |rows: &[ovms_store::HistoryRecord], want: i64| rows.iter().find(|row| row.record_number == want).expect("row").data.clone();
  // Record 0 = bytes the module received (the welcome); record 1 = bytes
  // the module sent (its login line and the S record). No app connected,
  // so records 2 and 3 are the zero rows Perl writes too.
  assert!(number(&rows, 0).parse::<i64>().unwrap() > 0, "{rows:?}");
  let module_sent = number(&rows, 1).parse::<i64>().unwrap();
  assert!(module_sent > 0, "{rows:?}");
  assert_eq!(number(&rows, 2), "0", "{rows:?}");
  assert_eq!(number(&rows, 3), "0", "{rows:?}");
  // A batch client's traffic is not counted; the module's next line adds
  // to the same day's row instead of replacing it.
  let mut batch = scheme0(world.addr, "MP-B", "DEMO", VEHICLE_PW, "").await;
  let _ = burst(&mut batch).await;
  module.say(b'S', b"81,K,241,10,charging").await;
  kernel.flush_utilisation().await;
  let rows = kernel.history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("*-OVM-Utilisation".to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 4, "still one row per record number: {rows:?}");
  assert!(number(&rows, 1).parse::<i64>().unwrap() > module_sent, "the flush adds: {rows:?}");
  assert_eq!(number(&rows, 2), "0", "the batch client is not counted: {rows:?}");
  assert_eq!(number(&rows, 3), "0", "the batch client is not counted: {rows:?}");
  finish(world).await;
  }

/// SPEC §8.1 (`ApiV2.pm:481-497`): the first failed `MP-C` digest sends the
/// owner `Vehicle authentication failed (<host>)`, and the next successful
/// login sends `Vehicle authentication successful (<host>)`. A clean first
/// login sends nothing.
#[tokio::test]
async fn auth_alert_carries_host_ip()
  {
  let world = world().await;
  // The normal path: a good first login sends no alert.
  let _module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  let notifications = || world.server.handle.kernel().hubs().notifications(&world.username, "DEMO");
  assert!(notifications().is_empty(), "{:?}", notifications());
  // A bad digest: the failure alert carries the peer address.
  let mut bad = connect(world.addr).await;
  bad.send(b"MP-C 0 badauthtokenabcdefgh AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  assert!(bad.line().await.is_none());
  let notes = notifications();
  assert_eq!(notes.len(), 1, "{notes:?}");
  assert_eq!(notes[0].text, "Vehicle authentication failed (127.0.0.1)");
  // The next good login: the success alert carries the address too.
  let _module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  let notes = notifications();
  assert_eq!(notes.len(), 2, "{notes:?}");
  assert_eq!(notes[1].text, "Vehicle authentication successful (127.0.0.1)");
  finish(world).await;
  }

/// SPEC §7.6 (Perl parity, `DbDBI.pm:453`, `ApiV2.pm:680-698`): the records
/// a module sends are persisted — written at once when the module drops,
/// and again at shutdown — and a fresh process loads them, so a login shows
/// the last known car with a real `T`.
#[tokio::test]
async fn persist_writes_on_module_drop_and_shutdown()
  {
  let dir = scratch("persist-drop");
  let mut cfg = config(&dir);
  cfg.metrics.persist_interval_seconds = 3600;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let url = format!("sqlite:{}/ovms.db", dir.display());

  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  module.say(b'S', b"42,K,0,0,stopped").await;
  module.say(b'L', b"1.5,2.5").await;
  wait_live(server.handle.kernel().live(), "v.b.soc", "42").await;
  let kernel = server.handle.kernel();

  // The interval is an hour, so only the module drop can have written these.
  drop(module);
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let (rows, _) = read_rows(&url).await;
    if rows.len() == 2
      {
      break;
      }
    assert!(Instant::now() < deadline, "rows after the module drop: {rows:?}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  let (rows, state) = read_rows(&url).await;
  let status = rows.iter().find(|row| row.code == 'S').expect("S row");
  // The stored text is what an app would receive at login: the full
  // render from the store, in the module's units (SPEC §7.6).
  assert!(status.msg.starts_with("42,K,0,0,stopped,"), "{}", status.msg);
  assert!(!status.paranoid);
  assert!(rows.iter().any(|row| row.code == 'L' && row.msg.starts_with("1.5,2.5,")), "{rows:?}");
  assert!(state.last_update.is_some(), "last_update {state:?}");

  // A live record the interval has not reached yet lands with the shutdown
  // flush, and the store then holds it for the next process.
  let mut again = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(again.frame().await.0, b'Z');
  again.say(b'S', b"77,K,0,0,stopped").await;
  wait_live(kernel.live(), "v.b.soc", "77").await;
  assert_eq!(server.stop().await, 0);
  let (rows, state) = read_rows(&url).await;
  let status = rows.iter().find(|row| row.code == 'S').expect("S row after shutdown");
  assert!(status.msg.starts_with("77,K,0,0,stopped,"), "{rows:?}");
  assert!(state.last_update.is_some());
  let _ = std::fs::remove_dir_all(dir);

  // Silence the unused binding the wait helper needs the server for.
  let _ = username;
  }

/// Reads the persisted vehicle records and state from a second, side
/// connection to the SQLite store, as another process would.
async fn read_rows(url: &str) -> (Vec<ovms_store::VehicleRecordRow>, ovms_store::Vehicle)
  {
  let (store, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, url, "").await.expect("side read");
  let rows = store.load_vehicle_records().await.expect("rows");
  let state = store.get_vehicle("DEMO").await.expect("vehicle");
  store.close().await;
  (rows, state)
  }

/// Polls the live store until the metric holds `value` (or fails after 2 s).
async fn wait_live(live: &ovms_core::LiveStore, name: &str, value: &str)
  {
  let path = ovms_core::metric_name_to_path(name).expect("path");
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    if live.metric("driver", "DEMO", &path).map(|entry| entry.value).as_deref() == Some(value)
      {
      return;
      }
    assert!(Instant::now() < deadline, "metric {name} never reached {value}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// SPEC §8.1 (Perl parity, `ApiV2.pm:684-692,984-1016`): paranoid mode is
/// relayed unread. `ET<token>` reaches the apps at once and sets the
/// vehicle's token; every `EM<code><data>` is stored in the slot of its
/// code and relayed; an app that logs in later gets `ET` once and the
/// stored `EM` records; a plain record of the same code replaces the slot.
#[tokio::test]
async fn paranoid_e_messages_relayed_unread()
  {
  let world = world().await;
  let mut module = scheme0(world.addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  module.say(b'S', b"10,K,0,0,stopped").await;
  wait_metric(&world, "v.b.soc", "10").await;

  // The plain S record first, then paranoid mode takes the slot over.
  module.say(b'E', b"TBERT-TOKEN-0001").await;
  module.say(b'E', b"MSencrypted-soc").await;
  let kernel = world.server.handle.kernel();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if let Some(slot) = kernel.paranoid_record("DEMO", b'S')
      {
      assert_eq!(slot.msg, "encrypted-soc");
      assert_eq!(slot.ptoken, "BERT-TOKEN-0001");
      break;
      }
    assert!(Instant::now() < deadline, "no paranoid S slot; token {:?}", kernel.paranoid_token("DEMO"));
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(kernel.paranoid_token("DEMO"), "BERT-TOKEN-0001");

  let mut app = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let login = burst(&mut app).await;
  assert_login_order(&login);
  assert!(login.iter().any(|line| line.0 == b'E' && line.1 == "TBERT-TOKEN-0001"), "{login:?}");
  assert!(login.iter().any(|line| line.0 == b'E' && line.1 == "MSencrypted-soc"), "{login:?}");
  assert!(login.iter().all(|line| line.0 != b'S'), "the paranoid slot replaces the plain record: {login:?}");
  app.quiet().await;

  // A live `EM` is relayed to the connected app at once, with `f` after `F`
  // and `T0`, like a plain record.
  module.say(b'E', b"MFOpaque-Firmware").await;
  let mut seen = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while !seen.iter().any(|(code, _)| *code == b'T')
    {
    assert!(Instant::now() < deadline, "no T0 after the paranoid F: {seen:?}");
    seen.push(app.frame().await);
    }
  assert!(seen.iter().any(|(code, payload)| *code == b'E' && payload == "MFOpaque-Firmware"), "{seen:?}");
  assert!(seen.iter().any(|(code, payload)| *code == b'f' && payload.as_str() == crate_version()), "{seen:?}");
  assert!(seen.iter().any(|(code, payload)| *code == b'T' && payload == "0"), "{seen:?}");

  // A new token invalidates the records that carry the old one: they stay
  // stored but are never replayed.
  module.say(b'E', b"TNEWTOKEN-000000002").await;
  module.say(b'E', b"MLnew-code").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if let Some(slot) = kernel.paranoid_record("DEMO", b'L')
      {
      assert_eq!(slot.msg, "new-code");
      assert_eq!(slot.ptoken, "NEWTOKEN-000000002");
      break;
      }
    assert!(Instant::now() < deadline, "no paranoid L slot");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert!(kernel.paranoid_record("DEMO", b'S').is_none(), "the old-token S slot is invalid now");
  let mut second = scheme0(world.addr, "MP-A", "DEMO", VEHICLE_PW, "").await;
  let replay = burst(&mut second).await;
  assert!(replay.iter().any(|line| line.0 == b'E' && line.1 == "TNEWTOKEN-000000002"), "{replay:?}");
  assert!(replay.iter().any(|line| line.0 == b'E' && line.1 == "MLnew-code"), "{replay:?}");
  assert!(replay.iter().all(|line| line.0 != b'E' || !line.1.contains("encrypted-soc")), "{replay:?}");

  // A plain record of the code replaces the paranoid slot again.
  module.say(b'S', b"11,K,0,0,stopped").await;
  wait_metric(&world, "v.b.soc", "11").await;
  assert!(kernel.paranoid_record("DEMO", b'S').is_none(), "the plain record cleared the slot");
  assert!(kernel.paranoid_record("DEMO", b'L').is_some(), "the L slot stays");
  finish(world).await;
  }

/// The server version string, for the `f` firmware reply.
fn crate_version() -> String
  {
  ovms_server_x::VERSION.to_string()
  }

/// SPEC §9.1 (reversed 2026-12-17, gaps G-USERNAME, G-NAME): the username
/// rule is Drupal 7's `user_validate_name`, and the Perl server looked the
/// owner up by the name Drupal stored (`AuthDrupal.pm:61-90`), so a name
/// with an `@` signs in on `MP-A 1`; the welcome carries the name as it is
/// (`ApiV2.pm` builds `MP-S 1 <user> …` from the account row). A
/// case-insensitive name matches like any other.
#[tokio::test]
async fn mp_app_login_with_at_username()
  {
  let dir = scratch("at-user");
  let server = test_start(config(&dir)).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let auth = server.handle.auth();
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&NewUser
    {
    username: "a@b.c".to_string(),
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
  auth.set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  seal(&server, "ATCAR", VEHICLE_PW, user.id, false).await;
  for name in ["a@b.c", "A@B.C"]
    {
    let mut link = connect(addr).await;
    link.send(format!("MP-A 1 {name} {ACCOUNT_PW} ATCAR\r\n").as_bytes()).await;
    let line = link.line().await.expect("welcome");
    let welcome = String::from_utf8_lossy(&line);
    assert!(welcome.starts_with("MP-S 1 a@b.c "), "the welcome carries the canonical name: {welcome}");
    assert!(welcome.split_whitespace().any(|part| part == "ATCAR"), "{welcome}");
    }
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Creates the account user named `username` and the vehicle, like
/// `provision` but with an explicit name.
async fn provision_named(server: &Running, username: &str, vehicle: &str, password: &str)
  {
  let auth = server.handle.auth();
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&NewUser
    {
    username: username.to_string(),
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
  auth.set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  seal(server, vehicle, password, user.id, false).await;
  }

/// A plaintext `MP-A 1` app login as the named account user.
async fn app_plain_user(addr: SocketAddr, username: &str, vehicle: &str) -> Link
  {
  let mut link = connect(addr).await;
  let line = format!("MP-A 1 {username} {ACCOUNT_PW} {vehicle}\r\n");
  link.send(line.as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  assert!(text.starts_with(&format!("MP-S 1 {username} ")), "{text}");
  assert!(text.split_whitespace().any(|part| part == vehicle), "{text}");
  link.channel = Some(Channel::plain());
  link
  }

/// SPEC §30 D26: when the login throttle answers "server unavailable", an
/// `MP-C` login gets one plaintext line `MP-S 1 busy` and then the close, so
/// the module firmware retries in 60 s instead of counting a silent close as
/// a wrong password. The normal path first: a good login gets its welcome.
#[tokio::test]
async fn throttled_device_login_gets_busy_line()
  {
  let dir = scratch("busy");
  let mut config = config(&dir);
  config.limits.login_per_minute = 3;
  // SPEC §9.2, §30 D26: the device logins trip their own bucket.
  config.limits.device_login_per_minute = 3;
  config.limits.login_failures_per_minute = 100;
  config.limits.per_address_per_second = 1000;
  let server = test_start(config).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let good = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  drop(good);
  // Spend the per-address login budget with bad digests (device failures
  // charge it); each of them still closes silently.
  for n in 0..3
    {
    let mut bad = connect(addr).await;
    let token = format!("b{n:04}abcdefghijklmnopqr");
    bad.send(format!("MP-C 0 {token} AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").as_bytes()).await;
    assert!(bad.line().await.is_none(), "failure {n} closes silently");
    }
  // Over the budget: one plaintext busy line, then the close.
  let mut throttled = connect(addr).await;
  throttled.send(b"MP-C 0 b0003abcdefghijklmnopqr AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  let line = throttled.line().await.expect("the busy line answers a tripped budget");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  assert!(throttled.line().await.is_none(), "the server closes after the busy line");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §30 D26, the other side: wrong credentials (a bad digest) keep the
/// silent close, as Perl does (`ApiV2.pm:460-470`), so the firmware's
/// three-strike stop stays a credential matter. The normal path first: the
/// right digest gets a welcome.
#[tokio::test]
async fn wrong_digest_login_closes_silently()
  {
  let dir = scratch("wrong-digest");
  let server = test_start(config(&dir)).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let good = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  drop(good);
  let mut bad = connect(addr).await;
  bad.send(b"MP-C 0 t9999abcdefghijklmnop AAAAAAAAAAAAAAAAAAAAAA DEMO\r\n").await;
  assert!(bad.line().await.is_none(), "a wrong digest closes with no line");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §30 D3 (review CON-1): a group message that carries CR/LF is
/// refused, so a module cannot forge protocol lines in another user's
/// plaintext `MP-A 1` session. The normal path first: bob's app subscribes
/// to the group, alice's module sends a normal message, bob gets exactly
/// one `g` line.
#[tokio::test]
async fn forged_group_line_reaches_no_other_session()
  {
  let dir = scratch("forged");
  let server = test_start(config(&dir)).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision_named(&server, "alice", "SEC6A", VEHICLE_PW).await;
  provision_named(&server, "bob", "SEC6B", "bobpass12").await;
  let mut bob = app_plain_user(addr, "bob", "SEC6B").await;
  bob.say(b'G', b"INJ").await;
  let mut alice = scheme0(addr, "MP-C", "SEC6A", VEHICLE_PW, "").await;
  alice.say(b'g', b"INJ,hello from alice \xE2\x80\x93 SoC 82 %").await;
  let got = bob.until(b'g').await;
  assert_eq!(got, "SEC6A,INJ,hello from alice \u{2013} SoC 82 %");
  // The forged message: CR/LF inside the group text would split into
  // apparent `P` and `c` lines on bob's plaintext stream.
  alice.say(b'g', b"INJ,hi\r\nPIFORGED ALERT\r\nc41,0,forged").await;
  let mut buf = Vec::new();
  let quiet = timeout(Duration::from_millis(400), bob.read.read_until(b'\n', &mut buf)).await;
  assert!(quiet.is_err(), "bob received an extra line: {:?}", String::from_utf8_lossy(&buf));
  // Alice's module session is still up.
  alice.say(b'A', b"").await;
  alice.until(b'a').await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §30 E3: at most `[limits] push_registrations_per_minute` `p` lines
/// per MP session per minute; a registration over the limit is dropped,
/// while another session is unaffected. The normal path first: the first
/// registrations of both sessions land.
#[tokio::test]
async fn push_registration_rate_limited()
  {
  let dir = scratch("push-rate");
  let mut config = config(&dir);
  config.limits.push_registrations_per_minute = 2;
  let server = test_start(config).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut app1 = app_plain(addr, "DEMO").await;
  app1.say(b'p', b"a1,fcm,simple,token-a1").await;
  app1.say(b'p', b"a2,fcm,simple,token-a2").await;
  let mut app2 = app_plain(addr, "DEMO").await;
  app2.say(b'p', b"b1,fcm,simple,token-b1").await;
  // app1 is over its own limit; app2 is not.
  app1.say(b'p', b"a3,fcm,simple,token-a3").await;
  let kernel = server.handle.kernel();
  let deadline = Instant::now() + Duration::from_secs(3);
  let ids = loop
    {
    let rows = kernel.registry().list_push("DEMO").await.expect("push rows");
    let ids: Vec<String> = rows.iter().map(|row| row.app_id.clone()).collect();
    // Wait for every registration under the limit (the sessions run as
    // separate tasks, so they land in any order), then give a3 the same
    // time to land if the limit failed.
    if ["a1", "a2", "b1"].iter().all(|id| ids.iter().any(|item| item == id))
      {
      tokio::time::sleep(Duration::from_millis(200)).await;
      let rows = kernel.registry().list_push("DEMO").await.expect("push rows");
      break rows.iter().map(|row| row.app_id.clone()).collect::<Vec<String>>();
      }
    assert!(Instant::now() < deadline, "the registrations did not land: {ids:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    };
  let mut sorted = ids.clone();
  sorted.sort();
  assert_eq!(sorted, vec!["a1", "a2", "b1"], "the registration over the limit is dropped: {ids:?}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §14, decision E2: the per-account connection cap, checked at the
/// seat insert. The normal path first: under the cap a login is welcomed.
/// Over it the new connection is refused the way a full server is, and the
/// existing ones stay. A module login does not count toward the owner's app
/// cap.
#[tokio::test]
async fn per_account_connection_cap()
  {
  let dir = scratch("cap");
  let mut config = config(&dir);
  config.limits.connections_per_account = 2;
  let server = test_start(config).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  // The normal path: two app logins are welcomed.
  let mut first = connect(addr).await;
  first.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let welcome = first.line().await.expect("the first login is welcomed");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1"), "under the cap the first login is accepted");
  let mut second = connect(addr).await;
  second.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let welcome = second.line().await.expect("the second login is welcomed");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1"), "under the cap the second login is accepted");
  // Over the cap: the new connection is refused and the existing ones stay.
  let mut third = connect(addr).await;
  third.send(format!("MP-A 1 {username} {ACCOUNT_PW} DEMO\r\n").as_bytes()).await;
  let line = third.line().await.expect("over the cap the new connection gets the busy line");
  assert_eq!(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']), "MP-S 1 busy");
  first.channel = Some(ovms_v2::Channel::plain());
  first.send(b"Z\r\n").await;
  let echo = first.frame().await;
  assert_eq!(echo.0, b'Z', "the existing connection still answers");
  // A module login does not count toward the owner's app cap, and is itself
  // uncapped by it.
  let module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  drop(module);
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §8.1, decision D25: a flooding session is throttled and another
/// session's history is kept. The normal path first: under the rate a
/// history line is stored. Then one session floods and is paused, while the
/// other session's record is still stored.
#[tokio::test]
async fn flooding_module_throttled_other_history_kept()
  {
  let dir = scratch("flood");
  let mut config = config(&dir);
  config.limits.messages_per_second = 2;
  config.limits.bytes_per_second = 0;
  config.history.backend = HistoryBackend::Sqlite;
  let server = test_start(config).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let owner = server.handle.kernel().registry().user(&username).expect("owner").id;
  seal(&server, "QUIET", VEHICLE_PW, owner, false).await;
  // The normal path: under the rate a history line is stored.
  let mut quiet = scheme0(addr, "MP-C", "QUIET", VEHICLE_PW, "").await;
  quiet.say(b'D', b"*-OVM-DebugCrash,0,86400,0,quiet").await;
  let kernel = server.handle.kernel();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let rows = kernel.history().query(&ovms_store::HistoryFilter
      {
      vehicle_id: "QUIET".to_string(),
      record_type: None,
      from: None,
      to: None,
      now: unix_ms(),
      limit: 10,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("quiet rows");
    if !rows.is_empty()
      {
      break;
      }
    assert!(Instant::now() < deadline, "the quiet record did not land");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // The flooder sends far over its rate. The server stops reading until the
  // tokens return, so the flood is paced, not dropped, and the other
  // vehicle's record is untouched.
  let mut flood = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  let started = Instant::now();
  for index in 0..6
    {
    flood.say(b'A', format!("ping-{index}").as_bytes()).await;
    }
  let mut seen = 0;
  let deadline = Instant::now() + Duration::from_secs(8);
  while seen < 6 && Instant::now() < deadline
    {
    if timeout(Duration::from_millis(200), flood.frame()).await.is_ok()
      {
      seen += 1;
      }
    }
  assert!(started.elapsed() >= Duration::from_millis(1500), "the flood is paced, not swallowed at once: {:?}", started.elapsed());
  let quiet_rows = kernel.history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "QUIET".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: unix_ms(),
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("quiet rows");
  assert_eq!(quiet_rows.len(), 1, "the other vehicle's history is kept: {quiet_rows:?}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Stage 8 (SPEC §7.6): at shutdown the module sessions are closed first —
/// the same close path a disconnect takes — and the final flush starts only
/// after every module session has ended. The settle is driven directly (no
/// signal), so the ordering is the test's own to observe: the module sees
/// the close as the disconnect it is, each session's cleanup runs before
/// the flush's own log line, and the uplink goes down with the close.
#[tokio::test]
async fn shutdown_closes_module_sessions_before_final_flush()
  {
  let dir = scratch("shutdown-order");
  let mut cfg = config(&dir);
  cfg.metrics.persist_interval_seconds = 3600;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  // The normal path first: the session is up and the module is online.
  let kernel = server.handle.kernel();
  assert_eq!(kernel.hubs().presence(&username, "DEMO").uplink, UplinkKind::Mp);
  // The settle runs exactly what the signal path runs at the end of serve.
  let handle = server.handle.clone();
  let settle = tokio::spawn(async move
    {
    handle.shutdown_settle().await;
    });
  // The close reaches the module as the disconnect it is: the socket ends.
  module.closed().await;
  settle.await.expect("settle");
  // Every module session ended before the flush started: each "session
  // ended" line is in the log before the flush's own line.
  let logged = server.lines.lock().expect("lines").clone();
  let ended: Vec<usize> = logged.iter().enumerate().filter(|(_, line)| line.contains("session ended")).map(|(index, _)| index).collect();
  let flush = logged.iter().position(|line| line.contains("shutdown flush")).expect("the shutdown flush ran");
  assert!(!ended.is_empty(), "the module session ended: {logged:?}");
  assert!(ended.iter().all(|index| *index < flush), "a session ended after the flush started: {logged:?}");
  // The uplink went down with the close, the way a disconnect takes it
  // down; without the close the session would have outlived the flush.
  assert_eq!(kernel.hubs().presence(&username, "DEMO").uplink, UplinkKind::None);
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Stage 8 (SPEC §7.6): a record the module delivered while its session was
/// still open when the shutdown began is persisted. The close settles the
/// session's pending records into the dirty set before the final flush
/// takes it; without the close the flush would run while the session was
/// still open and the last values could be lost. The interval is an hour,
/// so only the shutdown flush can have written the rows.
#[tokio::test]
async fn shutdown_persists_last_moment_module_records()
  {
  let dir = scratch("shutdown-persist");
  let mut cfg = config(&dir);
  cfg.metrics.persist_interval_seconds = 3600;
  let server = test_start(cfg).await.expect("start");
  let addr = server.bound.mp.expect("mp");
  let username = provision(&server, "DEMO", VEHICLE_PW, false).await;
  let url = format!("sqlite:{}/ovms.db", dir.display());
  let mut module = scheme0(addr, "MP-C", "DEMO", VEHICLE_PW, "").await;
  assert_eq!(module.frame().await.0, b'Z');
  // The records the module holds at the moment the shutdown begins.
  module.say(b'S', b"42,K,0,0,stopped").await;
  module.say(b'L', b"1.5,2.5").await;
  wait_live(server.handle.kernel().live(), "v.b.soc", "42").await;
  wait_live(server.handle.kernel().live(), "v.p.latitude", "1.5").await;
  let handle = server.handle.clone();
  let settle = tokio::spawn(async move
    {
    handle.shutdown_settle().await;
    });
  // The close reaches the module as the disconnect it is.
  module.closed().await;
  settle.await.expect("settle");
  let (rows, state) = read_rows(&url).await;
  let status = rows.iter().find(|row| row.code == 'S').expect("S row after the shutdown flush");
  assert!(status.msg.starts_with("42,K,0,0,stopped,"), "{rows:?}");
  assert!(rows.iter().any(|row| row.code == 'L' && row.msg.starts_with("1.5,2.5,")), "{rows:?}");
  assert!(state.last_update.is_some(), "last_update {state:?}");
  assert_eq!(server.handle.kernel().hubs().presence(&username, "DEMO").uplink, UplinkKind::None);
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

