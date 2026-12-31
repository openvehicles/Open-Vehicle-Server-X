// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 round f1: SEC0-1, SEC0-2, SEC0-3 and SEC0-7a.
//!
//! The MQTT subscribe refusal, the MP and MQTT mail registrations, the
//! confirmation budget, and the username-first identifier lookup.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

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
  MailTransport,
  Running,
  };
use ovms_store::
  {
  unix_ms,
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

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  mqtt: SocketAddr,
  }

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

struct Mqtt
  {
  stream: TcpStream,
  }

/// A fresh temporary data directory, unique per call.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-sec0-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline config with all listeners on ephemeral ports and mail through
/// the sink.
fn config(dir: &std::path::Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.server.public_name = "ovms.test".to_string();
  config.http.public_url = "http://ovms.test".to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.mail.transport = MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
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
  config
  }

/// A running server with MP, HTTP and MQTT bound.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  World
    {
    http: server.bound.http.expect("http"),
    mp: server.bound.mp.expect("mp"),
    mqtt: server.bound.mqtt.expect("mqtt"),
    server,
    dir,
    }
  }

/// Stops the server cleanly and removes the data directory.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// Creates the account user (email verified when an address is given) with
/// the shared password, and returns its id.
async fn add_user(world: &World, username: &str, email: Option<&str>) -> i64
  {
  let user = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: email.map(|text| text.to_string()),
    email_verified: email.is_some(),
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  world.server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  user.id
  }

/// Creates a public vehicle owned by `owner` with the shared vehicle
/// password.
async fn add_vehicle(world: &World, owner_id: i64, vehicle_id: &str)
  {
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password(vehicle_id, VEHICLE_PW).expect("seal");
  world.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle_id.to_string(),
    owner_id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: true,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

/// The confirmation link the sink captured for `to`. The mailer writes the
/// sink on its worker, so a test flushes first; this still waits a moment
/// for the file to appear.
async fn confirmation_link(world: &World, to: &str) -> Option<String>
  {
  let dir = world.server.handle.config().mail_sink_dir();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if let Ok(entries) = std::fs::read_dir(&dir)
      {
      for entry in entries.flatten()
        {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if text.contains(to)
          && let Some(start) = text.find("http")
          {
          let link = text[start..].split_whitespace().next().unwrap_or("").trim().to_string();
          if link.contains("verify") || link.contains("reset")
            {
            return Some(link);
            }
          }
        }
      }
    if Instant::now() >= deadline
      {
      return None;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

/// The count of the mail the sink has written, for asserting that nothing
/// more arrived.
fn eml_count(world: &World) -> usize
  {
  let dir = world.server.handle.config().mail_sink_dir();
  std::fs::read_dir(dir).map(|entries| entries.flatten().count()).unwrap_or(0)
  }

/// An encrypted scheme-0 login of the given client kind on `vehicle`, with
/// the channel installed.
async fn scheme0(addr: SocketAddr, kind: &str, vehicle: &str) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  let mut link = Link
    {
    read: BufReader::new(read),
    write,
    channel: None,
    };
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(VEHICLE_PW, &token).expect("digest");
  let line = format!("{kind} 0 {token} {digest} {vehicle}\r\n");
  link.write.write_all(line.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  timeout(Duration::from_secs(3), link.read.read_until(b'\n', &mut buf)).await.expect("time").expect("welcome");
  let text = String::from_utf8_lossy(&buf);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(VEHICLE_PW, &server_token, &token).expect("channel"));
  link
  }

impl Link
  {
  /// Encodes and sends one record through the session channel.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.write.write_all(&bytes).await.expect("write");
    }

  /// Decodes the next line into a (code, payload) frame, `None` on EOF or
  /// after 400 ms of silence.
  async fn frame(&mut self) -> Option<(u8, String)>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_millis(400), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) | Err(_) => None,
      Ok(Ok(_)) =>
        {
        let frame = self.channel.as_mut().expect("channel").decode(&buf).expect("decode");
        Some((frame.code, String::from_utf8_lossy(&frame.payload).into_owned()))
        }
      Ok(Err(err)) => panic!("read: {err}"),
      }
    }

  /// Keeps reading frames until one with `code` arrives, and returns its payload.
  async fn until(&mut self, code: u8) -> String
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "waiting for {}", code as char);
      let (got, payload) = self.frame().await.expect("frame");
      if got == code
        {
        return payload;
        }
      }
    }

  /// Reads frames until the login burst ends with `T`.
  async fn burst(&mut self)
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "login burst");
      let (code, _) = self.frame().await.expect("burst");
      if code == b'T'
        {
        return;
        }
      }
    }
  }

impl Mqtt
  {
  /// An MQTT 3.1.1 CONNECT with user/password; asserts the CONNACK.
  async fn login(addr: SocketAddr, id: &str, user: &str, pass: &str) -> Self
    {
    let mut stream = TcpStream::connect(addr).await.expect("mqtt");
    stream.set_nodelay(true).unwrap();
    stream.write_all(&connect_packet(id, user, pass)).await.expect("connect");
    let (kind, body) = read_packet(&mut stream).await.expect("connack");
    assert_eq!(kind, 0x20, "connack {body:?}");
    assert_eq!(body.get(1).copied(), Some(0), "connack {body:?}");
    Self
      {
      stream,
      }
    }

  /// Sends SUBSCRIBE; whether the SUBACK granted it.
  async fn subscribe(&mut self, filter: &str) -> bool
    {
    let mut body = vec![0, 1];
    body.extend(mqtt_str(filter));
    body.push(1);
    self.stream.write_all(&wrap(0x82, &body)).await.expect("subscribe");
    let (kind, body) = read_packet(&mut self.stream).await.expect("suback");
    kind == 0x90 && body.get(2).copied().is_some_and(|code| code == 0 || code == 1)
    }

  /// A QoS 0 PUBLISH.
  async fn publish(&mut self, topic: &str, payload: &str)
    {
    let mut body = mqtt_str(topic);
    body.extend_from_slice(payload.as_bytes());
    self.stream.write_all(&wrap(0x30, &body)).await.expect("publish");
    }
  }

/// An MQTT string: two big-endian length bytes plus the UTF-8 bytes.
fn mqtt_str(text: &str) -> Vec<u8>
  {
  let mut out = vec![(text.len() >> 8) as u8, text.len() as u8];
  out.extend(text.as_bytes());
  out
  }

/// An MQTT packet: the kind byte and the variable-length body header.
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

/// A CONNECT packet with user/password.
fn connect_packet(id: &str, user: &str, pass: &str) -> Vec<u8>
  {
  let mut payload = mqtt_str(id);
  payload.extend(mqtt_str(user));
  payload.extend(mqtt_str(pass));
  let mut body = mqtt_str("MQTT");
  body.push(4);
  body.push(0x02 | 0x80 | 0x40);
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend(payload);
  wrap(0x10, &body)
  }

/// One MQTT packet from the stream: the kind byte and its body.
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

/// One raw HTTP request, returning the status, the lowercase headers and
/// the body.
async fn api(addr: SocketAddr, method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> (u16, Vec<(String, String)>, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("http");
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: ovms.test\r\nConnection: close\r\n");
  if let Some(token) = token
    {
    request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
  if let Some(body) = body
    {
    request.push_str("Content-Type: application/json\r\n");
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

/// Stage 5 SEC0-1: registering the username `+` is refused, and a principal
/// whose filter carries a literal `+` at the user level is refused it — after
/// proving that same principal can subscribe its own tree.
#[tokio::test]
async fn mqtt_user_plus_cannot_subscribe_all_users()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  // The normal path first: the principal subscribes its own tree.
  let mut client = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW).await;
  assert!(client.subscribe("ovms/driver/#").await, "the principal's own tree is allowed");
  // A literal `+` at the user level matches every user's tree.
  assert!(!client.subscribe("ovms/+/DEMO/metric/#").await, "a user-level + is refused");
  assert!(!client.subscribe("ovms/#").await, "a user-level # is refused");
  // A name that merely contains `+` still works: the encoded form is a
  // literal level, not a wildcard.
  assert!(client.subscribe("ovms/driver/DEMO/metric/v/b/%2Bsoc").await, "%2B stays a literal");
  // The username `+` itself is refused at the single validation function, so
  // no creating path can store it.
  let refused = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "+".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await;
  assert!(refused.is_err(), "the username + is refused");
  finish(world).await;
  }

/// An admin account gets only its own tree over MQTT: `#`, a user-level
/// wildcard and another user's tree are refused (owner, 2026-12-19).
#[tokio::test]
async fn mqtt_admin_cannot_subscribe_other_users()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let admin = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "boss".to_string(),
    email: Some("boss@ovms.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  world.server.handle.auth().set_password(&admin, ACCOUNT_PW, None, 0).await.expect("password");
  let mut client = Mqtt::login(world.mqtt, "boss-phone", "boss", ACCOUNT_PW).await;
  assert!(client.subscribe("ovms/boss/#").await, "the admin's own tree is allowed");
  assert!(!client.subscribe("#").await, "# is refused for an admin");
  assert!(!client.subscribe("ovms/#").await, "a user-level # is refused for an admin");
  assert!(!client.subscribe("ovms/+/DEMO/metric/#").await, "a user-level + is refused for an admin");
  assert!(!client.subscribe("ovms/driver/#").await, "another user's tree is refused for an admin");
  assert!(!client.subscribe("$SYS/#").await, "$SYS is refused for an admin");
  finish(world).await;
  }

/// Stage 5 SEC0-2: a non-mail push type over MP is delivered, then a mail
/// registration is stored unverified and delivers nothing until the link is
/// taken.
#[tokio::test]
async fn mp_push_mail_registration_unverified_until_confirmed()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO").await;
  app.burst().await;
  // The normal path: a non-mail push type registers from the app and a
  // notification the module sends reaches that app.
  app.say(b'p', b"app1,apns,production,phone-token-1").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let mut module = scheme0(world.mp, "MP-C", "DEMO").await;
  module.say(b'P', b"Acharge done").await;
  assert_eq!(app.until(b'P').await, "Acharge done");
  // The mail registration: stored, unverified, and a confirmation goes out.
  app.say(b'p', b"app2,Mail,simple,alerts@ovms.test").await;
  world.server.handle.mail().flush().await;
  let link = confirmation_link(&world, "alerts@ovms.test").await.expect("confirmation mail");
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  let mail = rows.iter().find(|row| row.token == "alerts@ovms.test").expect("stored");
  assert!(!mail.verified, "a mail registration arrives unverified");
  assert!(mail.push_type.eq_ignore_ascii_case("mail"));
  // Delivery stays gated until the link is taken.
  let before = eml_count(&world);
  module.say(b'P', b"Asecond note").await;
  tokio::time::sleep(Duration::from_millis(400)).await;
  assert_eq!(eml_count(&world), before, "nothing is mailed before the link is taken");
  let token = link.split("token=").nth(1).unwrap_or("").trim().to_string();
  let (status, _, _) = api(world.http, "POST", "/api/v2/push/email/verify", None, Some(&format!("{{\"token\":\"{token}\"}}"))).await;
  assert_eq!(status, 204, "the link verifies the row");
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  assert!(rows.iter().any(|row| row.token == "alerts@ovms.test" && row.verified));
  finish(world).await;
  }

/// Stage 5 SEC0-2: the same rule over MQTT. The registration is stored
/// unverified and the confirmation mail is the one the REST path sends.
#[tokio::test]
async fn mqtt_push_mail_registration_unverified()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW).await;
  module.publish("ovms/driver/DEMO/client/module-1/push", "mail,email,notes@ovms.test").await;
  world.server.handle.mail().flush().await;
  let link = confirmation_link(&world, "notes@ovms.test").await.expect("confirmation mail");
  assert!(link.contains("verify-target?token="), "the link is the REST one");
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  let mail = rows.iter().find(|row| row.token == "notes@ovms.test").expect("stored");
  assert!(!mail.verified, "stored unverified");
  assert_eq!(mail.push_type, "mail");
  finish(world).await;
  }

/// Stage 5 SEC0-3: the 10th confirmation mail goes out and the 11th is a 429
/// with Retry-After. The row is stored either way.
#[tokio::test]
async fn limit_push_confirm_per_hour()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let token = world.server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let bearer = token.expose().to_string();
  for index in 1..=10
    {
    let body = format!("{{\"type\":\"mail\",\"value\":\"box{index}@ovms.test\"}}");
    let (status, _, _) = api(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&bearer), Some(&body)).await;
    assert_eq!(status, 201, "mail {index} is created");
    }
  assert!(confirmation_link(&world, "box10@ovms.test").await.is_some(), "the 10th mail goes out");
  let (status, headers, _) = api(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&bearer), Some("{\"type\":\"mail\",\"value\":\"box11@ovms.test\"}")).await;
  assert_eq!(status, 429, "the 11th is refused");
  assert!(headers.iter().any(|(name, _)| name == "retry-after"), "Retry-After is set");
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  assert!(rows.iter().any(|row| row.token == "box11@ovms.test" && !row.verified), "the 11th row is stored unverified");
  finish(world).await;
  }

/// Stage 5 SEC0-3: the resend gate keys on the vehicle and the address, so
/// deleting and recreating the same address does not reset it.
#[tokio::test]
async fn resend_gate_keys_on_vehicle_and_address()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let token = world.server.handle.auth().issue_jwt("driver", "read").expect("jwt");
  let bearer = token.expose().to_string();
  let body = "{\"type\":\"mail\",\"value\":\"same@ovms.test\"}";
  let (status, _, created) = api(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&bearer), Some(body)).await;
  assert_eq!(status, 201, "the normal path creates the row");
  let id = created.split("\"id\":\"").nth(1).and_then(|rest| rest.split('"').next()).expect("id").to_string();
  let (status, _, _) = api(world.http, "POST", &format!("/api/v2/vehicles/DEMO/push/{id}/resend"), Some(&bearer), None).await;
  assert_eq!(status, 204, "the first resend goes out");
  let (status, _, _) = api(world.http, "POST", &format!("/api/v2/vehicles/DEMO/push/{id}/resend"), Some(&bearer), None).await;
  assert_eq!(status, 204, "the second resend goes out");
  let (status, _, _) = api(world.http, "POST", &format!("/api/v2/vehicles/DEMO/push/{id}/resend"), Some(&bearer), None).await;
  assert_eq!(status, 204, "the third resend goes out");
  let (status, _, _) = api(world.http, "DELETE", &format!("/api/v2/vehicles/DEMO/push/{id}"), Some(&bearer), None).await;
  assert_eq!(status, 204, "the row is deleted");
  let (status, _, created) = api(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&bearer), Some(body)).await;
  assert_eq!(status, 201, "the same address is recreated");
  let new_id = created.split("\"id\":\"").nth(1).and_then(|rest| rest.split('"').next()).expect("id").to_string();
  let (status, headers, _) = api(world.http, "POST", &format!("/api/v2/vehicles/DEMO/push/{new_id}/resend"), Some(&bearer), None).await;
  assert_eq!(status, 429, "the gate survived the new row");
  assert!(headers.iter().any(|(name, _)| name == "retry-after"));
  finish(world).await;
  }

/// Stage 5 SEC0-7a: a user named `jo@x.com` requests a password reset by
/// username. The username is tried before the email, so the mail goes to
/// that user's own address.
#[tokio::test]
async fn lookup_identifier_username_with_at_sign()
  {
  let world = world().await;
  add_user(&world, "jo@x.com", Some("jo@elsewhere.test")).await;
  let found = world.server.handle.kernel().registry().user("jo@x.com");
  assert!(found.is_some(), "the username with an @ sign was stored");
  let (status, _, _) = api(world.http, "POST", "/api/v2/auth/password-reset", None, Some("{\"identifier\":\"jo@x.com\"}")).await;
  assert_eq!(status, 204, "the request is accepted");
  let mail = world.server.handle.mail();
  mail.flush().await;
  assert!(confirmation_link(&world, "jo@elsewhere.test").await.is_some(), "the mail went to the username's own address");
  finish(world).await;
  }

/// SPEC §33.1: MP `p` registration of the same `app_id` overwrites the
/// HTTP row and sets `sid`, `api_key_id`, `types`, `name` and `via` back
/// to null. The HTTP registration is the normal path first.
#[tokio::test]
async fn mp_registration_clears_the_http_fields()
  {
  let world = world().await;
  let owner = add_user(&world, "driver", Some("driver@ovms.test")).await;
  add_vehicle(&world, owner, "DEMO").await;
  let (status, _, login) = api(world.http, "POST", "/api/v2/auth/login", None, Some("{\"username\":\"driver\",\"password\":\"driver-pass-1\"}")).await;
  assert_eq!(status, 200, "the owner signs in");
  let bearer = login.split("\"access_token\":\"").nth(1).and_then(|rest| rest.split('"').next()).expect("access").to_string();
  let body = "{\"type\":\"expo\",\"value\":\"ExponentPushToken[aaaabbbbccccdddd]\",\"app_id\":\"app1\",\"name\":\"Phone\",\"types\":[\"alert\"]}";
  let (status, _, created) = api(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&bearer), Some(body)).await;
  assert_eq!(status, 201, "the HTTP registration lands: {created}");
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  assert_eq!(rows.len(), 1);
  let id = rows[0].id;
  assert_eq!(rows[0].via.as_deref(), Some("http-v2"));
  assert_eq!(rows[0].name.as_deref(), Some("Phone"));
  assert_eq!(rows[0].types.as_deref(), Some("alert"));
  assert!(rows[0].sid.is_some(), "the HTTP row carries the session");
  let mut app = scheme0(world.mp, "MP-A", "DEMO").await;
  app.burst().await;
  app.say(b'p', b"app1,expo,simple,ExponentPushToken[eeeeffff00001111]").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("rows");
  assert_eq!(rows.len(), 1, "one row for the app id");
  assert_eq!(rows[0].id, id, "the same app_id keeps the row");
  assert_eq!(rows[0].sid, None);
  assert_eq!(rows[0].api_key_id, None);
  assert_eq!(rows[0].types, None);
  assert_eq!(rows[0].name, None);
  assert_eq!(rows[0].via, None);
  finish(world).await;
  }
