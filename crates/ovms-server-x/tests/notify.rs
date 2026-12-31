// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Notifications, MQTT history, push registration, and shutdown.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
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
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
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
  NewPush,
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
const EXPANDED: &str = "Vehicle Alert Code: RT/1 (000000ff)";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  mqtt: SocketAddr,
  token: String,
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
  v5: bool,
  }

/// A fresh temporary data directory, unique per call.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-notify-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline config with all listeners on ephemeral ports; `history` turns
/// the SQLite history backend on.
fn config(dir: &std::path::Path, history: bool) -> Config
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
  if history
    {
    config.history.backend = HistoryBackend::Sqlite;
    }
  config
  }

/// The standard world: the `driver` account, the public `DEMO` vehicle, and
/// a read JWT for the WebSocket JSON-RPC client.
async fn world(history: bool) -> World
  {
  world_queue(history, 0).await
  }

/// `queue_records` over 0 starts the server with that `H` write queue size
/// (round A15, `history.queue_records`); `0` keeps the config default.
async fn world_queue(history: bool, queue_records: u64) -> World
  {
  world_queue_rate(history, queue_records, true).await
  }

/// `rate` false starts the server with the D25 inbound bucket off
/// (`[limits] messages_per_second`/`bytes_per_second` 0): a test that floods
/// publishes to prove a different limit (the queue cap) would otherwise only
/// measure the throttle.
async fn world_queue_rate(history: bool, queue_records: u64, rate: bool) -> World
  {
  let dir = scratch("live");
  let mut cfg = config(&dir, history);
  if queue_records > 0
    {
    cfg.history.queue_records = queue_records;
    }
  if !rate
    {
    cfg.limits.messages_per_second = 0;
    cfg.limits.bytes_per_second = 0;
    }
  let server = test_start(cfg).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  let mqtt = server.bound.mqtt.expect("mqtt");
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
    is_public: true,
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
    mqtt,
    token: token.expose().to_string(),
    }
  }

/// Stops the server cleanly and removes the data directory.
async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

/// An encrypted scheme-0 login of the given client kind on vehicle `DEMO`,
/// with the channel installed.
async fn scheme0(addr: SocketAddr, kind: &str) -> Link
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
  let line = format!("{kind} 0 {token} {digest} DEMO\r\n");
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
  /// An MQTT CONNECT with a v5 flag choice and an optional `connected`
  /// will topic; asserts the CONNACK.
  async fn login(addr: SocketAddr, id: &str, user: &str, pass: &str, will: Option<&str>, v5: bool) -> Self
    {
    let mut stream = TcpStream::connect(addr).await.expect("mqtt");
    stream.set_nodelay(true).unwrap();
    let will = will.map(|vehicle| (format!("ovms/{user}/{vehicle}/metric/s/v3/connected"), "no".to_string()));
    let will = will.as_ref().map(|(topic, payload)| (topic.as_str(), payload.as_str()));
    stream.write_all(&connect_packet(v5, id, user, pass, will)).await.expect("connect");
    let (kind, body) = read_packet(&mut stream).await.expect("connack");
    assert_eq!(kind, 0x20, "connack {body:?}");
    assert_eq!(body.get(1).copied(), Some(0), "connack {body:?}");
    Self
      {
      stream,
      v5,
      }
    }

  /// Sends SUBSCRIBE and asserts the SUBACK.
  async fn subscribe(&mut self, filter: &str)
    {
    let mut body = vec![0, 1];
    if self.v5
      {
      body.push(0);
      }
    body.extend(mqtt_str(filter));
    body.push(1);
    self.stream.write_all(&wrap(0x82, &body)).await.expect("subscribe");
    let (kind, _) = read_packet(&mut self.stream).await.expect("suback");
    assert_eq!(kind, 0x90);
    }

  /// A QoS 0 PUBLISH.
  async fn publish(&mut self, topic: &str, payload: &str)
    {
    let mut body = mqtt_str(topic);
    if self.v5
      {
      body.push(0);
      }
    body.extend_from_slice(payload.as_bytes());
    self.stream.write_all(&wrap(0x30, &body)).await.expect("publish");
    }

  /// Collects the PUBLISHes received within `limit`, acking QoS 1, as
  /// (topic, payload) pairs.
  async fn collect(&mut self, limit: Duration) -> Vec<(String, String)>
    {
    let deadline = Instant::now() + limit;
    let mut found = Vec::new();
    while Instant::now() < deadline
      {
      let left = deadline.saturating_duration_since(Instant::now());
      let read = timeout(left, read_packet(&mut self.stream)).await;
      let Ok(Ok((kind, body))) = read
      else
        {
        break;
        };
      if (kind & 0xf0) != 0x30
        {
        continue;
        }
      if let Some((topic, payload, pid)) = decode_publish(kind, &body, self.v5)
        {
        if let Some(pid) = pid
          {
          let ack = wrap(0x40, &pid.to_be_bytes());
          let _ = self.stream.write_all(&ack).await;
          }
        found.push((topic, payload));
        }
      }
    found
    }
  }

/// The notification texts the hub holds for `driver`/`DEMO`.
fn notes(world: &World) -> Vec<String>
  {
  world.server.handle.kernel().hubs().notifications("driver", "DEMO").into_iter().map(|note| note.text).collect()
  }

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A WebSocket JSON-RPC client signed in with the JWT and subscribed to the
/// vehicle's stored notifications.
async fn subscribe_notes(addr: SocketAddr, token: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
  let (mut socket, _) = connect_async(request).await.expect("upgrade");
  send(&mut socket, &json!({"jsonrpc":"2.0","id":1,"method":"session.hello","params":{"api_version":1,"client":"notify-test"}}).to_string()).await;
  let hello = next_json(&mut socket).await;
  assert!(hello.get("result").is_some(), "{hello}");
  send(&mut socket, &json!({"jsonrpc":"2.0","id":2,"method":"subscription.create","params":{"method":"vehicle.notifications.list","params":{"vehicle_id":"DEMO"},"min_interval_ms":50}}).to_string()).await;
  let created = next_json(&mut socket).await;
  assert!(created.get("result").is_some(), "{created}");
  socket
  }

/// Whether any text message within 2 s contains `needle`.
async fn see_text(socket: &mut Sock, needle: &str) -> bool
  {
  let deadline = Instant::now() + Duration::from_secs(2);
  while Instant::now() < deadline
    {
    let left = deadline.saturating_duration_since(Instant::now());
    let message = timeout(left, socket.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = message
    else
      {
      continue;
      };
    if text.contains(needle)
      {
      return true;
      }
    }
  false
  }

/// One authenticated REST GET through the listening HTTP port. Returns the
/// status line's code and the body.
async fn rest_get(world: &World, path: &str) -> (u16, String)
  {
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  let mut stream = tokio::net::TcpStream::connect(world.http).await.expect("connect");
  // The scheme and the value are joined at run time: a source scrubber
  // that rewrites a literal credential assignment would otherwise send a
  // masked token, and the test would pass for the wrong reason.
  let bearer = format!("Bearer {}", world.token);
  let head = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {bearer}\r\nConnection: close\r\n\r\n", world.http.port());
  stream.write_all(head.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  match stream.read_to_end(&mut raw).await
    {
    Ok(_) => {}
    Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty() => {}
    Err(err) => panic!("read: {err}"),
    }
  let text = String::from_utf8_lossy(&raw).to_string();
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, body.to_string())
  }

/// Sends one WebSocket text message.
async fn send(socket: &mut Sock, text: &str)
  {
  socket.send(Message::Text(text.to_string().into())).await.expect("send");
  }

/// The next JSON-RPC text message, skipping pings.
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
      other => panic!("unexpected {other:?}"),
      }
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

/// A CONNECT packet with user/password and an optional will.
fn connect_packet(v5: bool, id: &str, user: &str, pass: &str, will: Option<(&str, &str)>) -> Vec<u8>
  {
  let mut flags = 0x02 | 0x80 | 0x40;
  let mut payload = mqtt_str(id);
  if let Some((topic, body)) = will
    {
    flags |= 0x04;
    if v5
      {
      flags |= 0x10;
      }
    payload.extend(mqtt_str(topic));
    payload.extend(mqtt_str(body));
    }
  payload.extend(mqtt_str(user));
  payload.extend(mqtt_str(pass));
  let mut body = mqtt_str("MQTT");
  body.push(if v5 { 5 } else { 4 });
  body.push(flags);
  body.extend_from_slice(&60u16.to_be_bytes());
  if v5
    {
    body.push(0);
    if will.is_some()
      {
      body.push(0);
      }
    }
  body.extend(payload);
  wrap(0x10, &body)
  }

/// Splits a PUBLISH body into topic, payload and, for QoS > 0, the packet
/// id, skipping the v5 properties; `None` when the body is malformed.
fn decode_publish(kind: u8, body: &[u8], v5: bool) -> Option<(String, String, Option<u16>)>
  {
  if body.len() < 2
    {
    return None;
    }
  let len = u16::from_be_bytes([body[0], body[1]]) as usize;
  let topic = std::str::from_utf8(body.get(2..2 + len)?).ok()?.to_string();
  let mut at = 2 + len;
  let qos = (kind & 0x06) >> 1;
  let pid = if qos > 0
    {
    let pid = u16::from_be_bytes([*body.get(at)?, *body.get(at + 1)?]);
    at += 2;
    Some(pid)
    }
  else
    {
    None
    };
  if v5
    {
    let (props, size) = varint(body.get(at..)?)?;
    at += size + props;
    }
  let payload = std::str::from_utf8(body.get(at..)?).ok()?.to_string();
  Some((topic, payload, pid))
  }

/// An MQTT variable-length integer: the value and the bytes it took.
fn varint(bytes: &[u8]) -> Option<(usize, usize)>
  {
  let mut value = 0usize;
  let mut shift = 0;
  for (index, byte) in bytes.iter().take(4).enumerate()
    {
    value += ((byte & 0x7f) as usize) << shift;
    if byte & 0x80 == 0
      {
      return Some((value, index + 1));
      }
    shift += 7;
    }
  None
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

#[tokio::test]
async fn notify_from_app_session_not_a_notification()
  {
  let world = world(false).await;
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/notify/#").await;
  let mut sender = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None, false).await;
  sender.publish("ovms/driver/DEMO/notify/info/door", "from-app").await;
  let seen = watch.collect(Duration::from_millis(600)).await;
  assert!(seen.iter().any(|(topic, payload)| topic.ends_with("/notify/info/door") && payload == "from-app"), "{seen:?}");
  assert_eq!(seen.iter().filter(|(_, payload)| payload == "from-app").count(), 1);
  assert!(!notes(&world).iter().any(|text| text == "from-app"));
  assert!(app.frame().await.is_none());
  finish(world).await;
  }

#[tokio::test]
async fn notify_from_other_user_never_delivered()
  {
  let world = world(false).await;
  let bob = world.server.handle.kernel().registry().create_user(&NewUser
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
  world.server.handle.auth().set_password(&bob, ACCOUNT_PW, None, 0).await.expect("bob password");
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/#").await;
  let mut bob_mq = Mqtt::login(world.mqtt, "bobphone", "bob", ACCOUNT_PW, None, false).await;
  bob_mq.publish("ovms/driver/DEMO/notify/alert/stolen", "not-yours").await;
  let seen = watch.collect(Duration::from_millis(500)).await;
  assert!(!seen.iter().any(|(_, payload)| payload.contains("not-yours")), "{seen:?}");
  assert!(!notes(&world).iter().any(|text| text.contains("not-yours")));
  finish(world).await;
  }

#[tokio::test]
async fn notify_dmc_error_dropped_everywhere()
  {
  let world = world(false).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/notify/#").await;
  let mut socket = subscribe_notes(world.http, &world.token).await;
  module.publish("ovms/driver/DEMO/notify/error/trace", "boot: DMC: dropped").await;
  let mut mp = scheme0(world.mp, "MP-C").await;
  mp.say(b'P', b"Ealso: DMC: quiet").await;
  let seen = watch.collect(Duration::from_millis(500)).await;
  assert!(seen.iter().all(|(_, payload)| !payload.contains("DMC")), "{seen:?}");
  assert!(!notes(&world).iter().any(|text| text.contains("DMC")));
  for _ in 0..4
    {
    if let Some((_, payload)) = app.frame().await
      {
      assert!(!payload.contains("DMC"), "{payload}");
      }
    }
  assert!(!see_text(&mut socket, "DMC").await);
  finish(world).await;
  }

#[tokio::test]
async fn notify_pe_expanded_once()
  {
  let world = world(false).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/notify/#").await;
  let mut socket = subscribe_notes(world.http, &world.token).await;
  module.say(b'P', b"ERT,1,255").await;
  let app_text = app.until(b'P').await;
  assert_eq!(app_text, format!("E{EXPANDED}"));
  assert!(!app_text.contains("RT,1,255"));
  let seen = watch.collect(Duration::from_secs(1)).await;
  let hits: Vec<_> = seen.iter().filter(|(_, payload)| payload.contains("Vehicle Alert Code")).collect();
  assert_eq!(hits.len(), 1, "{seen:?}");
  assert_eq!(hits[0].1, EXPANDED);
  assert!(see_text(&mut socket, EXPANDED).await);
  assert!(!notes(&world).iter().any(|text| text.contains("Vehicle Alert Code: Vehicle Alert")));
  finish(world).await;
  }

#[tokio::test]
async fn notify_mp_module_published_to_mqtt()
  {
  let world = world(false).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/notify/#").await;
  module.say(b'P', b"Acharge done").await;
  let seen = watch.collect(Duration::from_secs(1)).await;
  assert!(seen.iter().any(|(topic, payload)| topic == "ovms/driver/DEMO/notify/alert/-" && payload == "charge done"), "{seen:?}");
  finish(world).await;
  }

#[tokio::test]
async fn notify_mqtt_module_reaches_mp_app_and_ws()
  {
  let world = world(false).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  let mut socket = subscribe_notes(world.http, &world.token).await;
  module.publish("ovms/driver/DEMO/notify/alert/charge", "done").await;
  assert_eq!(app.until(b'P').await, "Adone");
  assert!(see_text(&mut socket, "done").await);
  finish(world).await;
  }

/// SPEC §7.5, §26.14: the stored-notes subscription also wakes when the
/// writer commits the record, not only when the notification is delivered.
/// The delivery event races the bounded write queue: a subscriber whose
/// re-read ran before the writer's INSERT saw an empty store, went quiet,
/// and the row never reached it (the MariaDB e2e `ui-notify` failure; on
/// SQLite the local writer wins the race, so only a parked writer makes the
/// window deterministic). The pause hook holds the writer past the delivery
/// event, so the delivery wake always re-reads too early; the commit wake
/// must answer.
#[tokio::test]
async fn notify_ws_update_follows_the_history_commit()
  {
  let world = world(true).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut socket = subscribe_notes(world.http, &world.token).await;
  // Park the writer, and let the pause reach every shard writer, before
  // the notification is delivered: the delivery event fires, the record
  // only queues.
  world.server.handle.kernel().pause_history_writes(true);
  tokio::time::sleep(Duration::from_millis(100)).await;
  module.publish("ovms/driver/DEMO/notify/alert/charge", "parked").await;
  // The delivery wake re-reads the empty store and the subscription goes
  // quiet again; nothing may arrive while the writer is parked.
  assert!(!see_text(&mut socket, "parked").await, "the parked writer has not committed, so the subscription stays quiet");
  // Release: the record commits, and the commit wake must re-read.
  world.server.handle.kernel().pause_history_writes(false);
  assert!(see_text(&mut socket, "parked").await, "the commit wake did not reach the notes subscription");
  finish(world).await;
  }

/// SPEC §33.7: a notification that came from MP has no subtype. The normal
/// path first: the row is stored and listed; the stored record reads null.
#[tokio::test]
async fn mp_notification_has_no_subtype()
  {
  let world = world(true).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  module.say(b'P', b"Ikept").await;
  let rows = notification_rows(&world, 1).await;
  assert_eq!(rows.len(), 1, "{rows:?}");
  assert_eq!(rows[0].data, "I,kept", "the normal path stored the row");
  assert_eq!(rows[0].subtype, None, "the MP row stores null: {:?}", rows[0].subtype);
  let (status, body) = rest_get(&world, "/api/v2/vehicles/DEMO/notifications").await;
  assert_eq!(status, 200, "{body}");
  let list: Value = serde_json::from_str(&body).expect("json");
  assert_eq!(list["persisted"], json!(true), "{body}");
  let items = list["items"].as_array().expect("items");
  assert_eq!(items.len(), 1, "{list}");
  assert!(items[0].get("subtype").is_none(), "the member is absent: {}", items[0]);
  finish(world).await;
  }

/// SPEC §33.7: the live `add` row of the stored-notes subscription and the
/// stored row of the same notification are equal, subtype included.
#[tokio::test]
async fn stored_notification_equals_the_live_row()
  {
  let world = world(true).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut socket = subscribe_notes(world.http, &world.token).await;
  module.publish("ovms/driver/DEMO/notify/alert/charge", "done").await;
  // The delivery wake re-reads a store the writer has not reached yet, so
  // the row arrives with the commit wake as one `add` change.
  let deadline = Instant::now() + Duration::from_secs(3);
  let mut add = Value::Null;
  while Instant::now() < deadline
    {
    let left = deadline.saturating_duration_since(Instant::now());
    let message = timeout(left, socket.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = message
    else
      {
      continue;
      };
    let note: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if let Some(change) = note["params"]["changes"].as_array().and_then(|changes| changes.iter().find(|change| change.get("add").is_some()))
      {
      add = change["add"]["row"].clone();
      break;
      }
    }
  assert!(!add.is_null(), "no add change arrived");
  assert_eq!(add["subtype"], json!("charge"), "the MQTT topic level is the subtype: {add}");
  assert_eq!(add["type"], json!("alert"), "{add}");
  // The list holds the same row, byte for byte.
  let (status, body) = rest_get(&world, "/api/v2/vehicles/DEMO/notifications").await;
  assert_eq!(status, 200, "{body}");
  let list: Value = serde_json::from_str(&body).expect("json");
  let listed = list["items"].as_array().expect("items").iter().find(|item| item["id"] == add["id"]).expect("the row of the add change").clone();
  assert_eq!(listed, add, "the add row equals the stored row");
  finish(world).await;
  }

#[tokio::test]
async fn notify_mqtt_subscriber_sees_each_once()
  {
  let world = world(false).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None, false).await;
  watch.subscribe("ovms/driver/DEMO/notify/#").await;
  module.publish("ovms/driver/DEMO/notify/info/door", "open").await;
  let seen = watch.collect(Duration::from_millis(800)).await;
  let hits: Vec<_> = seen.iter().filter(|(topic, _)| topic.contains("/notify/info/door")).collect();
  assert_eq!(hits.len(), 1, "{seen:?}");
  assert_eq!(hits[0].1, "open");
  finish(world).await;
  }

#[tokio::test]
async fn mqtt_history_record_from_uplink()
  {
  let world = world(true).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let before = unix_ms();
  module.publish("ovms/driver/DEMO/notify/data/trip/42/-30", "gps,7,86400,lat=1\nignored").await;
  let row = wait_history(&world).await;
  assert_eq!(row.record_number, 7);
  assert_eq!(row.lifetime, 86400);
  assert_eq!(row.data, "lat=1");
  let delta = (row.timestamp - (before - 30_000)).abs();
  assert!(delta < 5_000, "timestamp {} before {before} delta {delta}", row.timestamp);
  finish(world).await;
  }

#[tokio::test]
async fn mqtt_history_from_app_ignored()
  {
  let world = world(true).await;
  let mut app = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None, false).await;
  app.publish("ovms/driver/DEMO/notify/data/trip/1/-5", "gps,1,10,nope").await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let rows = history_rows(&world).await;
  assert!(rows.is_empty(), "{rows:?}");
  finish(world).await;
  }

/// R2-13: the lifetime of an MQTT aged record is clamped at use time to
/// `history.max_lifetime_days` (SPEC §7.5), the same rule an MP `H`/`h`
/// record follows. The normal path first: a lifetime inside the clamp is
/// stored as given, and the row expires `lifetime - age` after it arrives.
#[tokio::test]
async fn mqtt_aged_record_lifetime_is_clamped()
  {
  let world = world(true).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let days = world.server.handle.kernel().limits().history_max_lifetime_days as i64;
  assert_eq!(days, 365, "the default clamp is history.max_lifetime_days");
  // The normal path: a one-day lifetime is stored as given.
  module.publish("ovms/driver/DEMO/notify/data/trip/1/-5", "gps,1,86400,normal").await;
  let row = wait_history(&world).await;
  assert_eq!(row.record_number, 1);
  assert_eq!(row.lifetime, 86_400, "a lifetime inside the clamp is stored as given");
  let window = row.expires_at - row.timestamp;
  // age = -5: expires_at = now + (lifetime − age), timestamp = now + age,
  // so the window is lifetime − 2·age = lifetime + 10 s, exactly.
  assert_eq!(window, 86_400_000 + 10_000, "expires_at = timestamp + lifetime − 2·age");
  // A 10-year lifetime is clamped to the configured day count.
  module.publish("ovms/driver/DEMO/notify/data/trip/2/-5", "gps,2,315360000,clamped").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  let row = loop
    {
    let rows = history_rows_now(&world).await;
    if let Some(row) = rows.into_iter().find(|row| row.record_number == 2)
      {
      break row;
      }
    assert!(Instant::now() < deadline, "no clamped history row");
    tokio::time::sleep(Duration::from_millis(30)).await;
    };
  assert_eq!(row.lifetime, days * 86_400, "the lifetime was clamped to the day count");
  let window = row.expires_at - row.timestamp;
  assert_eq!(window, days * 86_400_000 + 10_000, "expires_at honours the clamp, got {window}");
  assert_eq!(row.data, "clamped");
  finish(world).await;
  }

#[tokio::test]
async fn mqtt_history_backend_none_drops()
  {
  let world = world(false).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  module.publish("ovms/driver/DEMO/notify/data/trip/1/-5", "gps,1,10,gone").await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let rows = history_rows(&world).await;
  assert!(rows.is_empty(), "{rows:?}");
  finish(world).await;
  }

/// The stored history rows, queried at the current clock (the shared
/// `history_rows` helper filters on `now + 86_400_000`, which hides a
/// one-day record whose timediff is 0).
async fn history_rows_now(world: &World) -> Vec<ovms_store::HistoryRecord>
  {
  world.server.handle.kernel().history().query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: unix_ms(),
    limit: 20,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history")
  }

/// SPEC §7.1: `records_dropped` counts every site. The normal path first:
/// an `h` record is stored inline with nothing dropped. Then one count for
/// an MP record whose code is not `[A-Za-z0-9]`, one for a history record
/// over 65,535 bytes (the MP line cap keeps it off MP, so it arrives the
/// way an oversize record can: MQTT), one for a failed inline write and
/// one for the failed writer batch. With `history.backend = "none"`
/// nothing counts: that is the configured behaviour.
#[tokio::test]
async fn records_dropped_counts_bad_code_oversize_and_write_failure()
  {
  let live_world = world(true).await;
  let mut module = scheme0(live_world.mp, "MP-C").await;
  module.say(b'h', b"0,0,trip,1,86400,inline").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  let row = loop
    {
    let rows = history_rows_now(&live_world).await;
    if let Some(row) = rows.into_iter().next()
      {
      break row;
      }
    assert!(Instant::now() < deadline, "no history row");
    tokio::time::sleep(Duration::from_millis(20)).await;
    };
  assert_eq!(row.data, "inline");
  assert_eq!(live_world.server.handle.kernel().history_dropped(), 0, "nothing was dropped");
  // A record whose code is not [A-Za-z0-9] is dropped and counted.
  module.say(b'!', b"junk").await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(live_world.server.handle.kernel().history_dropped(), 1, "the bad code adds exactly 1");
  // A history record over 65,535 bytes is refused and counted.
  let mut mqtt_module = Mqtt::login(live_world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let data = "x".repeat(65_536);
  mqtt_module.publish("ovms/driver/DEMO/notify/data/big/1/-5", &format!("T,1,86400,{data}")).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert_eq!(live_world.server.handle.kernel().history_dropped(), 2, "the oversize record adds exactly 1 more");
  // A HistoryStore write failure counts: the inline `h` write fails, and
  // the writer batch fails with one count per record of the batch.
  live_world.server.handle.kernel().history().close().await;
  module.say(b'h', b"0,0,trip,2,86400,fails").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(live_world.server.handle.kernel().history_dropped(), 3, "the failed inline write adds exactly 1 more");
  module.say(b'H', b"batch,1,86400,fails").await;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if live_world.server.handle.kernel().history_dropped() >= 4
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} dropped so far", live_world.server.handle.kernel().history_dropped());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(live_world.server.handle.kernel().history_dropped(), 4, "the failed writer batch counts its record");
  finish(live_world).await;
  // With `history.backend = "none"` nothing counts: the records are
  // acknowledged and dropped by configuration (SPEC §7.5).
  let quiet = world(false).await;
  let mut module = scheme0(quiet.mp, "MP-C").await;
  module.say(b'h', b"0,0,trip,1,86400,inline").await;
  module.say(b'H', b"batch,1,86400,queued").await;
  let mut mqtt_module = Mqtt::login(quiet.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  mqtt_module.publish("ovms/driver/DEMO/notify/data/trip/1/-5", "gps,1,86400,gone").await;
  tokio::time::sleep(Duration::from_millis(400)).await;
  assert_eq!(quiet.server.handle.kernel().history_dropped(), 0, "backend none adds 0");
  finish(quiet).await;
  }

/// SPEC §7.5: the MQTT aged record is unacknowledged, so it joins the same
/// bounded write queue as an MP `H` record. The normal path lands rows with
/// nothing dropped; a full queue drops, counts in `records_dropped` and
/// logs exactly one rate-limited WARN.
#[tokio::test]
async fn mqtt_aged_history_goes_through_the_queue()
  {
  // This test is about the H write-queue drop count over MQTT, not the D25
  // inbound rate, so the bucket is off (see `world_queue_rate`).
  let world = world_queue_rate(true, 64, false).await;
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  // The normal path first: the row lands through the queue.
  module.publish("ovms/driver/DEMO/notify/data/trip/1/-5", "gps,1,86400,queued").await;
  let row = wait_history(&world).await;
  assert_eq!(row.data, "queued");
  assert_eq!(world.server.handle.kernel().history_dropped(), 0, "nothing was dropped");
  // Park the writer, then flood past the queue of 64.
  world.server.handle.kernel().pause_history_writes(true);
  const SENT: usize = 1_030;
  for n in 0..SENT
    {
    module.publish(&format!("ovms/driver/DEMO/notify/data/bulk/{n}/-5"), &format!("gps,{n},86400,data-{n}")).await;
    }
  let expected = (SENT - 64) as u64;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if world.server.handle.kernel().history_dropped() >= expected
      {
      break;
      }
    assert!(Instant::now() < deadline, "only {} dropped so far", world.server.handle.kernel().history_dropped());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let dropped = world.server.handle.kernel().history_dropped();
  assert_eq!(dropped, expected, "records_dropped rises by exactly the extra records");
  // The rate-limited WARN is the same `queue_history` path the MP `H`
  // records take; its one-per-minute line is asserted there
  // (`history_h_queue_full_drops_and_counts`). The MQTT ingest task logs
  // outside the test's captured span, so the line is not in `lines` here.
  // Release the writer: every queued record lands, nothing else dropped.
  world.server.handle.kernel().pause_history_writes(false);
  let deadline = Instant::now() + Duration::from_secs(5);
  let rows = loop
    {
    let rows = world.server.handle.kernel().history().query(&HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: None,
      from: None,
      to: None,
      now: unix_ms() + 86_400_000,
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("history");
    if rows.len() > SENT - expected as usize
      {
      break rows;
      }
    assert!(Instant::now() < deadline, "only {} rows landed", rows.len());
    tokio::time::sleep(Duration::from_millis(20)).await;
    };
  assert_eq!(rows.len(), SENT - expected as usize + 1, "every queued record landed plus the first one");
  assert_eq!(world.server.handle.kernel().history_dropped(), expected, "nothing else was dropped");
  finish(world).await;
  }

/// The stored history rows, queried 24 h past the current clock.
async fn history_rows(world: &World) -> Vec<ovms_store::HistoryRecord>
  {
  world.server.handle.kernel().history().query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: unix_ms() + 86_400_000,
    limit: 20,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history")
  }

/// Waits until the first history row lands and returns it.
async fn wait_history(world: &World) -> ovms_store::HistoryRecord
  {
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let rows = history_rows(world).await;
    if let Some(row) = rows.into_iter().next()
      {
      return row;
      }
    assert!(Instant::now() < deadline, "no history row");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  }

#[tokio::test]
async fn push_registration_stored_mp_and_mqtt()
  {
  let world = world(false).await;
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  app.say(b'p', b"phone,fcm,simple,mp-token").await;
  let mut module = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None, false).await;
  module.publish("ovms/driver/DEMO/client/tablet/push", "apns,sandbox,mqtt-token").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("push");
    if rows.len() >= 2
      {
      assert!(rows.iter().any(|row| row.app_id == "phone" && row.token == "mp-token"));
      assert!(rows.iter().any(|row| row.app_id == "tablet" && row.token == "mqtt-token" && row.push_type == "apns"));
      break;
      }
    assert!(Instant::now() < deadline, "registrations {rows:?}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  module.publish("ovms/driver/DEMO/client/tablet/push", "-").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("push");
    if rows.iter().all(|row| row.app_id != "tablet")
      {
      break;
      }
    assert!(Instant::now() < deadline, "tablet stayed {rows:?}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn push_registration_bounded()
  {
  let world = world(false).await;
  let mut app = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None, false).await;
  for n in 0..65
    {
    app.publish(&format!("ovms/driver/DEMO/client/app{n}/push"), &format!("fcm,simple,tok{n}")).await;
    }
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("push");
    if rows.len() == 64 && rows.iter().all(|row| row.app_id != "app0")
      {
      break;
      }
    assert!(Instant::now() < deadline, "bound {rows:?}");
    tokio::time::sleep(Duration::from_millis(40)).await;
    }
  finish(world).await;
  }

/// SPEC §33.13: renewing a registration clears its reminder. Every path
/// that registers renews the row — HTTP v2 `vehicle.push.create`, MP `p`
/// and MQTT `client/<cid>/push` alike. Each row is marked reminded the way
/// the unused-registration job marks it, then the app registers again, and
/// the renewal must have set `reminded_at` back to null.
#[tokio::test]
async fn renewing_a_registration_clears_the_reminder()
  {
  let world = world(false).await;
  let store = world.server.handle.kernel().registry().store().clone();
  let now = unix_ms();
  // HTTP v2: the phone registers with a token session (SPEC §33.1), so the
  // bearer is an access token of a sign-in, not a bare JWT.
  let (status, body) = http_json(world.http, "POST", "/api/v2/auth/login", None, &json!({"username": "driver", "password": ACCOUNT_PW}).to_string()).await;
  assert_eq!(status, 200, "{body}");
  let login: Value = serde_json::from_str(&body).expect("login body");
  let token = login["access_token"].as_str().expect("access").to_string();
  let http_body = json!({"type": "expo", "value": "ExponentPushToken[renew-http]", "app_id": "phone-http"}).to_string();
  let (status, body) = http_json(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&token), &http_body).await;
  assert_eq!(status, 201, "{body}");
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  app.say(b'p', b"phone-mp,fcm,simple,mp-token").await;
  let mut module = Mqtt::login(world.mqtt, "mqtt-phone", "driver", ACCOUNT_PW, None, false).await;
  module.publish("ovms/driver/DEMO/client/tablet-mqtt/push", "apns,sandbox,mqtt-token").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  let marked = loop
    {
    let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("push");
    if rows.len() >= 3
      {
      break rows;
      }
    assert!(Instant::now() < deadline, "registrations {rows:?}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    };
  // The job's setter: each row carries a reminder to clear.
  for row in &marked
    {
    let set = store.set_push_reminded(&[(row.id, row.updated_at)], now).await.expect("set");
    assert_eq!(set, 1, "row {} marked", row.id);
    }
  // The apps renew: the same registration call on each path again. A
  // repeat registration answers `200`, not the `201` of the first.
  let (status, body) = http_json(world.http, "POST", "/api/v2/vehicles/DEMO/push", Some(&token), &http_body).await;
  assert_eq!(status, 200, "{body}");
  app.say(b'p', b"phone-mp,fcm,simple,mp-token").await;
  module.publish("ovms/driver/DEMO/client/tablet-mqtt/push", "apns,sandbox,mqtt-token").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let rows = world.server.handle.kernel().registry().list_push("DEMO").await.expect("push");
    if rows.iter().all(|row| row.reminded_at.is_none())
      {
      break;
      }
    assert!(Instant::now() < deadline, "a renewal left a reminder: {rows:?}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn shutdown_closes_ws_and_mqtt_within_bound()
  {
  let world = world(false).await;
  let http = world.http;
  let mqtt = world.mqtt;
  let token = world.token.clone();
  let mut socket = subscribe_notes(http, &token).await;
  let mut v5 = Mqtt::login(mqtt, "v5watch", "driver", ACCOUNT_PW, None, true).await;
  let started = Instant::now();
  let dir = world.dir.clone();
  let server = world.server;
  let stop = tokio::spawn(async move { server.stop().await });
  let ws = async
    {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop
      {
      assert!(Instant::now() < deadline, "websocket stayed open");
      let message = timeout(Duration::from_secs(1), socket.next()).await;
      match message
        {
        Ok(Some(Ok(Message::Close(Some(frame))))) =>
          {
          assert_eq!(frame.code, CloseCode::Away);
          return;
          }
        Ok(Some(Ok(Message::Close(None)))) => panic!("close without a code"),
        Ok(Some(Ok(_))) => continue,
        Ok(Some(Err(err))) => panic!("ws {err}"),
        Ok(None) => panic!("ws ended without a close"),
        Err(_) => continue,
        }
      }
    };
  let mq = async
    {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop
      {
      assert!(Instant::now() < deadline, "mqtt stayed open");
      match timeout(Duration::from_secs(1), read_packet(&mut v5.stream)).await
        {
        Ok(Ok((0xe0, body))) =>
          {
          assert_eq!(body.first().copied(), Some(0x8b), "disconnect {body:?}");
          return;
          }
        Ok(Ok(_)) => continue,
        Ok(Err(_)) => panic!("mqtt closed without 0x8b"),
        Err(_) => continue,
        }
      }
    };
  tokio::join!(ws, mq);
  let code = stop.await.expect("stop");
  assert_eq!(code, 0);
  assert!(started.elapsed() < Duration::from_secs(5), "drain {:?}", started.elapsed());
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §7.3 (section 25 decision 18, reversing review 4, F5): a
/// notification from a module is never rate-limited, as in Perl - Perl has
/// no cap on `PushNotify` at all (`Push.pm:56-110`); only
/// `vehicle.notify.send` has the per-vehicle cap (SPEC §14, covered by the
/// HTTP tests with `Source::Server`). The normal path first - a few
/// publishes deliver. Then 60 publishes in a burst all deliver. Another
/// vehicle is unaffected.
#[tokio::test]
async fn module_notifications_are_never_rate_limited()
  {
  let world = world(false).await;
  let user = world.server.handle.kernel().registry().user("driver").expect("driver");
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password("OTHER", VEHICLE_PW).expect("seal");
  world.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "OTHER".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: true,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("the other vehicle");
  let mut module = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  let mut other_module = Mqtt::login(world.mqtt, "module-other", "driver", ACCOUNT_PW, Some("OTHER"), false).await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  for n in 0..3
    {
    module.publish("ovms/driver/DEMO/notify/info/door", &format!("open {n}")).await;
    }
  tokio::time::sleep(Duration::from_millis(200)).await;
  let early = world.server.handle.kernel().hubs().notifications("driver", "DEMO").len();
  assert!(early >= 3, "the normal path delivers: {early}");
  for n in 0..40
    {
    module.publish("ovms/driver/DEMO/notify/info/door", &format!("flood {n}")).await;
    }
  other_module.publish("ovms/driver/OTHER/notify/info/door", "untouched").await;
  // The hub keeps the last 50 notifications, so the flood stays under that
  // ring and the count is exact.
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let demo = world.server.handle.kernel().hubs().notifications("driver", "DEMO").len();
    if demo >= early + 40
      {
      assert_eq!(demo, early + 40, "every module notification is delivered, not {demo}");
      break;
      }
    assert!(Instant::now() < deadline, "the flood was rate-limited: {demo} of {}", early + 40);
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  let other = world.server.handle.kernel().hubs().notifications("driver", "OTHER").len();
  assert_eq!(other, 1, "another vehicle is unaffected: {other}");
  finish(world).await;
  }

/// The `*-Log-Notification` rows of the vehicle, once the writer has stored
/// them. `want` is how many the caller expects; the wait covers the write
/// queue.
async fn notification_rows(world: &World, want: usize) -> Vec<ovms_store::HistoryRecord>
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let rows = world.server.handle.kernel().history().query(&HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: Some(ovms_core::LOG_NOTIFICATION.to_string()),
      from: None,
      to: None,
      now: unix_ms() + 86_400_000,
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("history");
    if rows.len() >= want
      {
      return rows;
      }
    assert!(Instant::now() < deadline, "only {} notification rows landed, wanted {want}", rows.len());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// SPEC §7.5, §26.14: MP `P` and MQTT `notify/alert` both store a
/// `*-Log-Notification` row, with the letter of the type and the 30-day
/// lifetime. The prepared text is what is stored, so the `PE` row holds the
/// VECE expansion, not the module's raw line.
#[tokio::test]
async fn notification_written_to_history()
  {
  let world = world(true).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  module.say(b'P', b"ERT,1,255").await;
  let mut mqtt = Mqtt::login(world.mqtt, "module", "driver", ACCOUNT_PW, Some("DEMO"), false).await;
  mqtt.publish("ovms/driver/DEMO/notify/alert/charge", "done").await;
  let rows = notification_rows(&world, 2).await;
  assert_eq!(rows.len(), 2, "{rows:?}");
  let error = rows.iter().find(|row| row.data.starts_with("E,")).expect("the error row");
  assert_eq!(error.data, format!("E,{EXPANDED}"));
  assert_eq!(error.lifetime, 30 * 86_400, "the default lifetime is 30 days");
  let alert = rows.iter().find(|row| row.data.starts_with("A,")).expect("the alert row");
  assert_eq!(alert.data, "A,done");
  assert!(!alert.data.contains("charge"), "the subtype is not stored");
  finish(world).await;
  }

/// SPEC §26.14: a notification the `DMC:` rule drops is not stored. The
/// normal path runs first, so a stored row proves the writer works before
/// the drop is checked.
#[tokio::test]
async fn notification_dmc_error_not_stored()
  {
  let world = world(true).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  module.say(b'P', b"Ikept").await;
  let rows = notification_rows(&world, 1).await;
  assert_eq!(rows[0].data, "I,kept", "the normal path stores a row");
  module.say(b'P', b"Eboot: DMC: dropped").await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let rows = notification_rows(&world, 1).await;
  assert_eq!(rows.len(), 1, "the DMC drop stores nothing: {rows:?}");
  assert!(rows.iter().all(|row| !row.data.contains("DMC")));
  finish(world).await;
  }

/// SPEC §7.5, §12: with 30 days the row expires 30 days on. With 0 nothing
/// is written, and the live delivery still happens.
#[tokio::test]
async fn limit_notification_days()
  {
  let world = world(true).await;
  let mut module = scheme0(world.mp, "MP-C").await;
  module.say(b'P', b"Ithirty").await;
  let rows = notification_rows(&world, 1).await;
  let life = rows[0].expires_at - rows[0].timestamp;
  assert_eq!(life, 30 * 86_400 * 1000, "30 days on: {life}");
  let mut config = world.server.handle.config();
  config.history.notification_days = 0;
  world.server.handle.set_config(config);
  module.say(b'P', b"Istayed live").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  loop
    {
    let notes = world.server.handle.kernel().hubs().notifications("driver", "DEMO");
    if notes.iter().any(|note| note.text == "stayed live")
      {
      break;
      }
    assert!(Instant::now() < deadline, "live delivery stopped: {notes:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  tokio::time::sleep(Duration::from_millis(300)).await;
  let rows = notification_rows(&world, 1).await;
  assert_eq!(rows.len(), 1, "0 writes nothing: {rows:?}");
  finish(world).await;
  }

/// The Expo answer for the broadcast: one accepted ticket.
const BROADCAST_OK: &str = "{\"data\":[{\"status\":\"ok\",\"id\":\"ticket-1\"}]}";

/// A local Expo endpoint that counts the sends and keeps the bodies.
struct ExpoMock
  {
  url: String,
  hits: std::sync::Arc<AtomicU64>,
  bodies: Arc<std::sync::Mutex<Vec<String>>>,
  }

impl ExpoMock
  {
  async fn start() -> Self
    {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicU64::new(0));
    let bodies: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hits2 = hits.clone();
    let bodies2 = bodies.clone();
    tokio::spawn(async move
      {
      loop
        {
        let Ok((mut socket, _)) = listener.accept().await
          else
          {
          return;
          };
        let hits = hits2.clone();
        let bodies = bodies2.clone();
        tokio::spawn(async move
          {
          let mut buf = vec![0u8; 8192];
          let mut got = Vec::new();
          loop
            {
            let n = socket.read(&mut buf).await.unwrap_or(0);
            if n == 0
              {
              break;
              }
            got.extend_from_slice(&buf[..n]);
            if got.windows(4).any(|window| window == b"\r\n\r\n")
              {
              break;
              }
            }
          hits.fetch_add(1, Ordering::Relaxed);
          bodies.lock().unwrap().push(String::from_utf8_lossy(&got).to_string());
          let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{BROADCAST_OK}", BROADCAST_OK.len());
          let _ = socket.write_all(answer.as_bytes()).await;
          });
        }
      });
    Self
      {
      url: format!("http://127.0.0.1:{port}"),
      hits,
      bodies,
      }
    }

  fn seen(&self) -> u64
    {
    self.hits.load(Ordering::Relaxed)
    }

  fn sent(&self) -> Vec<String>
    {
    self.bodies.lock().unwrap().clone()
    }
  }

/// One HTTP call with a JSON body; the status code and the body text.
async fn http_json(addr: SocketAddr, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let auth = token.map(|token| format!("Authorization: Bearer {token}\r\n")).unwrap_or_default();
  let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", addr.port(), body.len());
  stream.write_all(head.as_bytes()).await.expect("write");
  stream.write_all(body.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw).to_string();
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, body.to_string())
  }

/// SPEC §33.12: the broadcast reaches the phone through the paced sender,
/// and it is stored once as a notification of the car, which an open
/// notification list shows. The MP app gets no live message.
#[tokio::test]
async fn broadcast_is_stored_and_not_sent_to_connected_apps()
  {
  let expo = ExpoMock::start().await;
  // The standard world with the history backend on, pointed at the mock.
  let dir = scratch("broadcast");
  let mut cfg = config(&dir, true);
  cfg.push_remote.expo_endpoint = expo.url.clone();
  let server = test_start(cfg).await.expect("start");
  // The standard world's account and public vehicle.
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
    is_public: true,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  let token = server.handle.auth().issue_jwt("driver", "read").expect("jwt").expose().to_string();
  let world = World
    {
    http: server.bound.http.expect("http"),
    mp: server.bound.mp.expect("mp"),
    mqtt: server.bound.mqtt.expect("mqtt"),
    server,
    dir,
    token,
    };
  // The normal path first: the phone is registered and gets the message.
  let store = world.server.handle.kernel().registry().store().clone();
  store
    .upsert_push(&NewPush
      {
      vehicle_id: "DEMO".to_string(),
      app_id: "phone".to_string(),
      push_type: "expo".to_string(),
      key_type: "production".to_string(),
      token: "ExponentPushToken[broadcast]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("push");
  // An administrator with a password, signed in over HTTP v2.
  let admin = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "boss".to_string(),
    email: None,
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  world.server.handle.auth().set_password(&admin, "boss-pass-01", None, 0).await.expect("password");
  let (status, body) = http_json(world.http, "POST", "/api/v2/auth/login", None, &json!({"username": "boss", "password": "boss-pass-01"}).to_string()).await;
  assert_eq!(status, 200, "{body}");
  let login: Value = serde_json::from_str(&body).expect("login body");
  let admin_token = login["access_token"].as_str().expect("access").to_string();
  // An app, which gets nothing, and an open notification list.
  let mut app = scheme0(world.mp, "MP-A").await;
  app.burst().await;
  let mut ws = subscribe_notes(world.http, &world.token).await;
  // The normal path: the create answers its state and the phone is sent.
  let (status, body) = http_json(world.http, "POST", "/api/v2/admin/push/broadcast", Some(&admin_token), &json!({"type": "info", "text": "planned maintenance"}).to_string()).await;
  assert_eq!(status, 202, "{body}");
  let created: Value = serde_json::from_str(&body).expect("body");
  assert_eq!(created["phones"]["total"], 1, "{created}");
  assert_eq!(created["last"]["finished_at"], Value::Null);
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let (_, state) = http_json(world.http, "GET", "/api/v2/admin/push/broadcast", Some(&admin_token), "").await;
    let state: Value = serde_json::from_str(&state).expect("state");
    if state["last"]["finished_at"].is_string()
      {
      assert_eq!(state["last"]["sent"], 1, "{state}");
      assert_eq!(state["last"]["failed"], 0, "{state}");
      break;
      }
    assert!(Instant::now() < deadline, "the broadcast did not finish: {state}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  assert_eq!(expo.seen(), 1, "the phone got the message: {:?}", expo.sent());
  // The open list shows the stored record, and there is one.
  assert!(see_text(&mut ws, "planned maintenance").await, "the open list shows the message");
  assert_eq!(history_rows(&world).await.len(), 1, "one record for the car");
  assert!(notes(&world).is_empty(), "no live fan-out: {:?}", notes(&world));
  assert!(app.frame().await.is_none(), "the MP app saw nothing");
  finish(world).await;
  }
