// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Round A5-3: one account removal against the real server. `user.delete`
//! closes every live session of the account on every interface, and
//! `vehicle.delete` removes the vehicle's history rows and closes its
//! sessions while the owner's other vehicle is untouched. Each named test
//! asserts the normal path first.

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
  HistoryBackend,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  HistoryFilter,
  NewHistory,
  NewUser,
  NewVehicle,
  };
use ovms_v2::
  {
  digest_b64,
  Channel,
  };

const VEHICLE_PW: &str = "carpass12";
const ACCOUNT_PW: &str = "driver-pass-1";
const ADMIN_PW: &str = "admin-pass-01";

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  mqtt: SocketAddr,
  admin: String,
  }

/// A fresh temporary directory for one server's data, labelled by the test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-user-delete-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A config with every listener enabled and the limits raised.
fn config(dir: &Path, history: HistoryBackend) -> Config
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
  config.history.backend = history;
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
  config.v2.allow_password_on_plaintext = true;
  config
  }

/// A server with every listener, the admin with a cleared
/// `must_change_password`, and the users `driver` (DEMO) and `other`
/// (OTHERCAR), each with the account password.
async fn world(label: &str, history: HistoryBackend) -> World
  {
  let dir = scratch(label);
  let server = test_start(config(&dir, history)).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  let mqtt = server.bound.mqtt.expect("mqtt");
  let kernel = server.handle.kernel();
  // A fresh admin user with a cleared `must_change_password` calls the
  // admin operations through HTTP.
  let boss = kernel.registry().create_user(&NewUser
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
    }).await.expect("boss");
  server.handle.auth().set_password(&boss, ADMIN_PW, None, 0).await.expect("boss password");
  let driver = kernel.registry().create_user(&NewUser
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
  server.handle.auth().set_password(&driver, ACCOUNT_PW, None, 0).await.expect("driver password");
  let other = kernel.registry().create_user(&NewUser
    {
    username: "other".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("other");
  server.handle.auth().set_password(&other, ACCOUNT_PW, None, 0).await.expect("other password");
  provision_vehicle(&server, "DEMO", driver.id).await;
  provision_vehicle(&server, "OTHERCAR", driver.id).await;
  provision_vehicle(&server, "OTHERCAR2", other.id).await;
  // The admin signs in through HTTP, the way `user.delete` is called.
  let body = format!(r#"{{"username":"boss","password":"{ADMIN_PW}"}}"#);
  let response = http_call(http, &format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await;
  let token = response.lines().find_map(|line|
    {
    let trimmed = line.trim();
    trimmed.strip_prefix("{\"access_token\":\"").map(|rest| rest.split('"').next().unwrap_or("").to_string())
    })
    .filter(|token| !token.is_empty())
    .unwrap_or_else(|| panic!("admin login: {response}"));
  World
    {
    server,
    dir,
    http,
    mp,
    mqtt,
    admin: token,
    }
  }

/// A vehicle owned by `owner`, sealed with the standard vehicle password.
async fn provision_vehicle(server: &Running, vehicle: &str, owner: i64)
  {
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password(vehicle, VEHICLE_PW).expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle.to_string(),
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

/// Stops the server cleanly and deletes the data dir.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// The admin deletes a user through the contract operation. Returns the status.
async fn delete_user(world: &World, username: &str) -> u16
  {
  let response = http_call(world.http, &format!("DELETE /api/v2/users/{username} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", world.admin)).await;
  response.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

/// One raw HTTP/1.1 exchange; the whole answer as text.
async fn http_call(addr: SocketAddr, head: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(format!("{head}\r\n").as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let _ = timeout(Duration::from_secs(10), stream.read_to_end(&mut buf)).await.expect("read");
  String::from_utf8_lossy(&buf).into_owned()
  }

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

/// A raw TCP link to a listener, framed by `Channel` once logged in.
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
  /// Raw bytes out, before any channel encryption.
  async fn send(&mut self, bytes: &[u8])
    {
    self.write.write_all(bytes).await.expect("write");
    }

  /// One encoded frame out.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.send(&bytes).await;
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

  /// One decoded frame in, as `(code, payload)`.
  async fn frame(&mut self) -> (u8, String)
    {
    let raw = self.line().await.expect("frame");
    let channel = self.channel.as_mut().expect("channel");
    let frame = channel.decode(&raw).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }

  /// The module answers a ping while the session is alive.
  async fn alive(&mut self)
    {
    self.say(b'A', b"").await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "no ping reply");
      let (code, _) = self.frame().await;
      if code == b'a'
        {
        return;
        }
      }
    }

  /// The session was closed by the server: the read ends.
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

/// One MP login, module (`MP-C`) or app (`MP-A`), with the channel set up.
async fn mp_login(addr: SocketAddr, kind: &str, username: &str, secret: &str, vehicle: &str, vehicle_password: &str) -> Link
  {
  let mut link = connect(addr).await;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  if kind == "MP-C"
    {
    let digest = digest_b64(vehicle_password, &token).expect("digest");
    link.send(format!("{kind} 0 {token} {digest} {vehicle}\r\n").as_bytes()).await;
    let welcome = link.line().await.expect("welcome");
    let text = String::from_utf8_lossy(&welcome);
    let mut parts = text.split_whitespace();
    assert_eq!(parts.next(), Some("MP-S"));
    assert_eq!(parts.next(), Some("0"));
    let server_token = parts.next().expect("server token").to_string();
    link.channel = Some(Channel::encrypted(vehicle_password, &server_token, &token).expect("channel"));
    }
  else
    {
    link.send(format!("{kind} 1 {username} {secret} {vehicle}\r\n").as_bytes()).await;
    let welcome = link.line().await.expect("welcome");
    let text = String::from_utf8_lossy(&welcome);
    assert!(text.starts_with(&format!("MP-S 1 {username} ")), "{text}");
    link.channel = Some(Channel::plain());
    }
  link
  }

/// A raw MQTT 3.1.1 client signed in with the account password.
struct Mqtt
  {
  stream: TcpStream,
  }

impl Mqtt
  {
  /// A raw MQTT 3.1.1 connect with the account password.
  async fn login(addr: SocketAddr, id: &str, user: &str, pass: &str) -> Self
    {
    let mut stream = TcpStream::connect(addr).await.expect("mqtt");
    stream.set_nodelay(true).unwrap();
    let packet = connect_packet(id, user, pass, None);
    stream.write_all(&packet).await.expect("connect");
    let (kind, body) = read_packet(&mut stream).await.expect("connack");
    assert_eq!(kind, 0x20, "connack {body:?}");
    assert_eq!(body.get(1).copied(), Some(0));
    Self
      {
      stream,
      }
    }

  /// The session is alive: the PINGREQ is answered.
  async fn ping(&mut self) -> bool
    {
    self.stream.write_all(&wrap(0xc0, &[])).await.expect("ping");
    let (kind, _) = read_packet(&mut self.stream).await.expect("pingresp");
    kind == 0xd0
    }

  /// The broker closed the connection: the read ends, or a disconnect arrives.
  async fn gone(&mut self) -> bool
    {
    match timeout(Duration::from_secs(3), read_packet(&mut self.stream)).await
      {
      Ok(Err(_)) | Err(_) => true,
      Ok(Ok((kind, _))) => kind == 0xe0,
      }
    }
  }

/// The length-prefixed UTF-8 string of the MQTT wire format.
fn mqtt_str(text: &str) -> Vec<u8>
  {
  let mut out = vec![(text.len() >> 8) as u8, text.len() as u8];
  out.extend(text.as_bytes());
  out
  }

/// One MQTT packet: the fixed header with its varint remaining length.
fn wrap(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  let mut left = body.len();
  loop
    {
    let mut byte = (left & 0x7f) as u8;
    left >>= 7;
    if left > 0
      {
      byte |= 0x80;
      }
    out.push(byte);
    if left == 0
      {
      break;
      }
    }
  out.extend_from_slice(body);
  out
  }

/// An MQTT CONNECT packet with user and password, optional will.
fn connect_packet(id: &str, user: &str, pass: &str, will: Option<(&str, &str)>) -> Vec<u8>
  {
  let mut flags = 0x02 | 0x80 | 0x40;
  let mut payload = mqtt_str(id);
  if let Some((topic, body)) = will
    {
    flags |= 0x04 | 0x08;
    payload.extend(mqtt_str(topic));
    payload.extend(mqtt_str(body));
    }
  payload.extend(mqtt_str(user));
  payload.extend(mqtt_str(pass));
  let mut body = mqtt_str("MQTT");
  body.push(4);
  body.push(flags);
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend(payload);
  wrap(0x10, &body)
  }

/// One MQTT packet in, as `(kind, body)`.
async fn read_packet(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)>
  {
  let mut hdr = [0u8; 1];
  stream.read_exact(&mut hdr).await?;
  let mut value = 0usize;
  let mut shift = 0;
  for _ in 0..4
    {
    let mut byte = [0u8; 1];
    stream.read_exact(&mut byte).await?;
    value += ((byte[0] & 0x7f) as usize) << shift;
    if byte[0] & 0x80 == 0
      {
      break;
      }
    shift += 7;
    }
  let mut body = vec![0u8; value];
  if value > 0
    {
    stream.read_exact(&mut body).await?;
    }
  Ok((hdr[0], body))
  }

/// A v2 WebSocket upgrade authenticated by the bearer token.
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

/// One JSON-RPC request as text.
fn rpc(id: Value, method: &str, params: Value) -> String
  {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
  }

/// The `session.hello` that completes a socket upgraded with a bearer token.
async fn ws_hello(socket: &mut Sock)
  {
  // The socket authenticated at the upgrade with its `Authorization`
  // header, so the hello carries no token.
  socket.send(Message::Text(rpc(json!(0), "session.hello", json!({"api_version": 1, "client": "user-delete-test"})).into())).await.expect("hello");
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "no hello reply");
    let message = timeout(Duration::from_secs(3), socket.next()).await.expect("time").expect("stream").expect("frame");
    match message
      {
      Message::Text(text) =>
        {
        let reply: Value = serde_json::from_str(&text).expect("json");
        if reply.get("id").and_then(Value::as_i64) == Some(0)
          {
          assert_eq!(reply["result"]["api_version"], 1, "{reply}");
          return;
          }
        }
      Message::Ping(_) | Message::Pong(_) => continue,
      other => panic!("unexpected {other:?}"),
      }
    }
  }

/// The socket closes with `code` (the server speaks first).
async fn ws_closed_with(socket: &mut Sock, code: u16)
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "no close {code}");
    let message = timeout(Duration::from_secs(3), socket.next()).await.expect("time");
    let Some(message) = message
    else
      {
      panic!("socket ended without a close frame");
      };
    let message = message.expect("frame");
    if let Message::Close(frame) = message
      {
      let got = frame.map(|frame| u16::from(frame.code)).unwrap_or(0);
      assert_eq!(got, code, "close code");
      return;
      }
    }
  }

/// The socket stays open: nothing arrives within the window.
async fn ws_stays_open(socket: &mut Sock)
  {
  let result = timeout(Duration::from_millis(500), socket.next()).await;
  match result
    {
    Err(_) => (),
    Ok(None) => panic!("socket closed"),
    Ok(Some(Ok(Message::Ping(payload)))) =>
      {
      socket.send(Message::Pong(payload)).await.expect("pong");
      }
    Ok(Some(Ok(Message::Pong(_)))) =>
      {}
    Ok(Some(Ok(_))) =>
      {}
    Ok(Some(Err(err))) => panic!("read: {err}"),
    }
  }

/// SPEC §9.1 step 4: `user.delete` closes every live session of the user
/// and of their vehicles on every interface — the MP module and app, the
/// MQTT client, the v2 WebSocket with 4401, and the v1 cookie — while a
/// second user's sessions stay open.
#[tokio::test]
async fn user_delete_closes_live_sessions_everywhere()
  {
  let world = world("sessions", HistoryBackend::None).await;
  let driver_jwt = world.server.handle.auth().issue_jwt("driver", "read").expect("jwt").expose().to_string();
  let other_jwt = world.server.handle.auth().issue_jwt("other", "read").expect("jwt").expose().to_string();
  // The normal path first: every session of both users is open.
  let mut module = mp_login(world.mp, "MP-C", "driver", "", "DEMO", VEHICLE_PW).await;
  module.alive().await;
  let mut app = mp_login(world.mp, "MP-A", "driver", ACCOUNT_PW, "DEMO", "").await;
  app.alive().await;
  let mut mqtt_client = Mqtt::login(world.mqtt, "mq-driver", "driver", ACCOUNT_PW).await;
  assert!(mqtt_client.ping().await, "the MQTT client is up");
  let mut socket = ws_connect(world.http, &driver_jwt).await;
  ws_hello(&mut socket).await;
  let v1_login = http_call(world.http, &format!("GET /api/cookie?username=driver&password={ACCOUNT_PW} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")).await;
  assert!(v1_login.starts_with("HTTP/1.1 200"), "{v1_login}");
  let v1_cookie = v1_login.lines().find_map(|line|
    {
    let (name, value) = line.split_once(':')?;
    if !name.eq_ignore_ascii_case("set-cookie")
      {
      return None;
      }
    value.trim().split(';').next().unwrap_or("").trim().split_once('=').map(|(name, value)| format!("{name}={value}"))
    })
    .unwrap_or_else(|| panic!("no v1 cookie in {v1_login}"));
  let other_app = mp_login(world.mp, "MP-A", "other", ACCOUNT_PW, "OTHERCAR2", "").await;
  let mut other_mqtt = Mqtt::login(world.mqtt, "mq-other", "other", ACCOUNT_PW).await;
  assert!(other_mqtt.ping().await, "the other MQTT client is up");
  let mut other_socket = ws_connect(world.http, &other_jwt).await;
  ws_hello(&mut other_socket).await;

  assert_eq!(delete_user(&world, "driver").await, 204, "the delete answers 204");
  // The MP module and app close.
  module.closed().await;
  app.closed().await;
  // The MQTT client is dropped.
  assert!(mqtt_client.gone().await, "the MQTT client is closed");
  // The v2 WebSocket closes with 4401.
  ws_closed_with(&mut socket, 4401).await;
  // The v1 cookie is refused.
  let after = http_call(world.http, &format!("GET /api/vehicles HTTP/1.1\r\nHost: localhost\r\nCookie: {v1_cookie}\r\nConnection: close\r\n\r\n")).await;
  assert!(after.starts_with("HTTP/1.1 401"), "{after}");
  // A second user's sessions stay open.
  let mut other_app = other_app;
  other_app.alive().await;
  assert!(other_mqtt.ping().await, "the other MQTT client stays up");
  ws_stays_open(&mut other_socket).await;
  finish(world).await;
  }

/// The vehicle's history rows as the query sees them.
async fn rows(kernel: &ovms_core::Core, vehicle: &str, now: i64) -> usize
  {
  kernel.history().query(&HistoryFilter
    {
    vehicle_id: vehicle.to_string(),
    record_type: None,
    from: None,
    to: None,
    now,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query").len()
  }

/// SPEC §7.5 §25 decision 8: `vehicle.delete` deletes the vehicle's history
/// rows (failure logged at ERROR, the answer still 204), closes the
/// vehicle's sessions, and purges `ovms/<u>/<vehicle>/` from the live
/// store; the owner's other vehicle is untouched.
#[tokio::test]
async fn vehicle_delete_removes_history_and_sessions()
  {
  let world = world("vehicle", HistoryBackend::Sqlite).await;
  let kernel = world.server.handle.kernel();
  let now = unix_ms();
  for (vehicle, number) in [("DEMO", 1), ("DEMO", 2), ("OTHERCAR", 1)]
    {
    kernel.history().append(&NewHistory
      {
      vehicle_id: vehicle.to_string(),
      record_type: "D".to_string(),
      record_number: number,
      timestamp: now,
      lifetime: 86_400,
      expires_at: now + 86_400_000,
      data: "1,2,3".to_string(),
      subtype: None,
      }).await.expect("history row");
    }
  assert!(kernel.apply(ovms_core::Change::Metric
    {
    username: "driver".to_string(),
    vehicle: "DEMO".to_string(),
    path: "v/b/soc".to_string(),
    value: "80".to_string(),
    source: ovms_core::Source::Server,
    updated: now,
    }).is_ok(), "the DEMO metric is held");
  assert!(kernel.apply(ovms_core::Change::Metric
    {
    username: "driver".to_string(),
    vehicle: "OTHERCAR".to_string(),
    path: "v/b/soc".to_string(),
    value: "60".to_string(),
    source: ovms_core::Source::Server,
    updated: now,
    }).is_ok(), "the OTHERCAR metric is held");
  assert_eq!(rows(&kernel, "DEMO", now).await, 2, "the DEMO rows are there");
  assert_eq!(rows(&kernel, "OTHERCAR", now).await, 1, "the OTHERCAR row is there");
  // The normal path first: the module sessions of both vehicles are open.
  let mut module = mp_login(world.mp, "MP-C", "driver", "", "DEMO", VEHICLE_PW).await;
  module.alive().await;
  let mut other_module = mp_login(world.mp, "MP-C", "driver", "", "OTHERCAR", VEHICLE_PW).await;
  other_module.alive().await;

  let response = http_call(world.http, &format!("DELETE /api/v2/vehicles/DEMO HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", world.admin)).await;
  assert!(response.starts_with("HTTP/1.1 204"), "{response}");
  // The vehicle's history rows are gone; the other vehicle's row stays.
  assert_eq!(rows(&kernel, "DEMO", now).await, 0, "the DEMO history rows are gone");
  assert_eq!(rows(&kernel, "OTHERCAR", now).await, 1, "the OTHERCAR history row stays");
  // The live metrics of DEMO are purged; OTHERCAR stays.
  assert!(kernel.live().metrics("driver", "DEMO").is_empty(), "the DEMO live metrics are gone");
  assert!(!kernel.live().contains("ovms/driver/DEMO/metric/v/b/soc"), "the DEMO topic is purged");
  assert!(kernel.live().contains("ovms/driver/OTHERCAR/metric/v/b/soc"), "the OTHERCAR metric stays");
  // The DEMO module session closed; the OTHERCAR module session stays open.
  module.closed().await;
  other_module.alive().await;
  finish(world).await;
  }

/// R2-3: a session that authenticates while a removal runs. The login parks
/// on the seat hold after its registry reads and before the seat insert;
/// the removal closes the seats it can see and deletes the account; the
/// released login then finds the account gone under the directory lock and
/// cancels its seat instead of staying attached until its next frame or its
/// idle timeout (SPEC §9.1 step 4). The normal path first: a seat inserted
/// before the removal is closed by the cascade itself.
#[tokio::test]
async fn seat_inserted_during_removal_is_cancelled()
  {
  let world = world("seat-race", HistoryBackend::None).await;
  // Normal path: the module seat is in before the removal, so the cascade
  // closes it.
  let mut module = mp_login(world.mp, "MP-C", "driver", "", "DEMO", VEHICLE_PW).await;
  module.alive().await;
  // Park a module and an app login between the registry read and the seat
  // insert.
  world.server.handle.hold_seats(true);
  let mut parked_module = mp_login(world.mp, "MP-C", "driver", "", "DEMO", VEHICLE_PW).await;
  let mut parked_app = mp_login(world.mp, "MP-A", "other", ACCOUNT_PW, "OTHERCAR2", "").await;
  assert_eq!(delete_user(&world, "driver").await, 204, "driver is gone while the logins are parked");
  module.closed().await;
  assert_eq!(delete_user(&world, "other").await, 204, "other is gone while the app is parked");
  world.server.handle.release_seats();
  // The parked logins find no account: their seats are cancelled at once.
  parked_module.closed().await;
  parked_app.closed().await;
  finish(world).await;
  }

/// R2-4: no state survives a removal. A history record queued before the
/// cascade but written after it is dropped by the writer when the registry
/// no longer knows the vehicle, and it is not counted: the removal already
/// deleted the vehicle's rows (SPEC §9.1 step 5), so the record is neither
/// a refusal nor a lost record (SPEC §7.1). The normal path first: a record
/// queued and written while the vehicle exists lands.
#[tokio::test]
async fn history_for_removed_vehicle_is_dropped()
  {
  let world = world("history-race", HistoryBackend::Sqlite).await;
  let kernel = world.server.handle.kernel();
  let now = unix_ms();
  let mut module = mp_login(world.mp, "MP-C", "driver", "", "DEMO", VEHICLE_PW).await;
  module.alive().await;
  module.say(b'H', b"batch,1,86400,kept").await;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if rows(&kernel, "DEMO", now).await == 1
      {
      break;
      }
    assert!(Instant::now() < deadline, "the normal record never landed");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // Park the writer, queue one more record, then remove the account.
  kernel.pause_history_writes(true);
  module.say(b'H', b"batch,2,86400,queued").await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert_eq!(rows(&kernel, "DEMO", now).await, 1, "the parked writer has not written the second record");
  assert_eq!(delete_user(&world, "driver").await, 204, "the removal runs");
  assert_eq!(rows(&kernel, "DEMO", now).await, 0, "step 5 deleted the rows");
  // Release the writer: the queued record is dropped, not written, and not
  // counted.
  kernel.pause_history_writes(false);
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(rows(&kernel, "DEMO", now).await, 0, "the queued record was dropped with its vehicle");
  assert_eq!(kernel.history_dropped(), 0, "the removal drop is not a lost record");
  finish(world).await;
  }
