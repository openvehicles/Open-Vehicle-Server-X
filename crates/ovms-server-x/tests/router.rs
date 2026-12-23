// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Command router across MP, MQTT, REST, and the WebSocket monitor.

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
const VIEWER_PW: &str = "viewer-pass-1";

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
  }

/// A fresh temporary data directory, unique per call.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-router-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline config with all listeners on ephemeral ports and the rate
/// limits raised for the tests.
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

/// The standard world: the `driver` account, the public `DEMO` vehicle, and
/// a read JWT for the REST and WebSocket clients.
async fn world() -> World
  {
  let dir = scratch("live");
  let server = test_start(config(&dir)).await.expect("start");
  server.handle.set_config(config(&dir));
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

/// A raw TCP connection to `addr`, split into a `Link`.
async fn connect_mp(addr: SocketAddr) -> Link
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

    /// One line from the peer, `None` at EOF or after 3 s.
  async fn line(&mut self) -> Option<Vec<u8>>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) => None,
      Ok(Ok(_)) => Some(buf),
      Ok(Err(err)) => panic!("read: {err}"),
      Err(_) => None,
      }
    }

  /// The server closed the session: the read returns, or nothing arrives.
  async fn gone(&mut self) -> bool
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) | Err(_) => true,
      Ok(Ok(_)) => false,
      Ok(Err(_)) => true,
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

  /// Asserts the peer stays silent for 300 ms.
  async fn quiet(&mut self)
    {
    let mut buf = [0u8; 8];
    let result = timeout(Duration::from_millis(300), self.read.get_mut().peek(&mut buf)).await;
    assert!(result.is_err(), "unexpected bytes {result:?}");
    }
  }

/// An encrypted scheme-0 login of the given client kind, with the channel
/// installed.
async fn scheme0(addr: SocketAddr, kind: &str, vehicle: &str, password: &str) -> Link
  {
  let mut link = connect_mp(addr).await;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).expect("digest");
  let line = format!("{kind} 0 {token} {digest} {vehicle}\r\n");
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

/// Reads frames until the login burst ends with `T`.
async fn burst(link: &mut Link)
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(Instant::now() < deadline, "login burst did not end");
    let (code, _) = link.frame().await;
    if code == b'T'
      {
      return;
      }
    }
  }

impl Mqtt
  {
  /// The vehicle module client, subscribed to the server's command topics
  /// with the `connected` will set.
  async fn module(addr: SocketAddr) -> Self
    {
    let mut link = Self::login(addr, "DEMO", "driver", ACCOUNT_PW, Some("ovms/driver/DEMO")).await;
    assert!(link.subscribe("ovms/driver/DEMO/client/+/command/+").await);
    link
    }

  /// An MQTT 3.1.1 CONNECT with an optional will prefix; asserts the CONNACK.
  async fn login(addr: SocketAddr, id: &str, user: &str, pass: &str, will_prefix: Option<&str>) -> Self
    {
    let mut stream = TcpStream::connect(addr).await.expect("mqtt");
    stream.set_nodelay(true).unwrap();
    let will = will_prefix.map(|prefix| (format!("{prefix}/metric/s/v3/connected"), "no".to_string()));
    let packet = connect_packet(id, user, pass, will.as_ref().map(|(topic, body)| (topic.as_str(), body.as_str())));
    stream.write_all(&packet).await.expect("connect");
    let (kind, body) = read_packet(&mut stream).await.expect("connack");
    assert_eq!(kind, 0x20, "connack {body:?}");
    assert_eq!(body.get(1).copied(), Some(0));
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
    let packet = wrap(0x82, &body);
    self.stream.write_all(&packet).await.expect("subscribe");
    let (kind, body) = read_packet(&mut self.stream).await.expect("suback");
    kind == 0x90 && body.get(2).copied().is_some_and(|code| code == 0 || code == 1)
    }

  /// A QoS 0 PUBLISH.
  async fn publish(&mut self, topic: &str, payload: &str)
    {
    let mut body = mqtt_str(topic);
    body.extend_from_slice(payload.as_bytes());
    let packet = wrap(0x30, &body);
    self.stream.write_all(&packet).await.expect("publish");
    }

  /// The next server command for `DEMO`, as (id, payload, qos1).
  async fn command(&mut self) -> (String, String, bool)
    {
    self.server_command("DEMO").await
    }

  /// The next server command for `vehicle`, as (id, payload, qos1).
  async fn server_command(&mut self, vehicle: &str) -> (String, String, bool)
    {
    let prefix = format!("ovms/driver/{vehicle}/client/ovms-server-x/command/");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "no command");
      let Some((topic, payload, qos1)) = self.one_publish(deadline).await
      else
        {
        continue;
        };
      if let Some(id) = topic.strip_prefix(&prefix)
        {
        return (id.to_string(), payload, qos1);
        }
      }
    }

  /// One PUBLISH packet, or `None` on timeout or a non-PUBLISH kind.
  async fn one_publish(&mut self, deadline: Instant) -> Option<(String, String, bool)>
    {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero()
      {
      return None;
      }
    let Ok(Ok((kind, body))) = timeout(left, read_packet(&mut self.stream)).await
    else
      {
      return None;
      };
    if (kind & 0xf0) != 0x30
      {
      return None;
      }
    let (topic, payload) = decode_publish(kind, &body)?;
    Some((topic, payload, (kind & 0x06) != 0))
    }

  /// The first publish within `wait`, as (topic, payload).
  async fn within(&mut self, wait: Duration) -> Option<(String, String)>
    {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline
      {
      if let Some((topic, payload, _)) = self.one_publish(deadline).await
        {
        return Some((topic, payload));
        }
      }
    None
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

/// Splits a PUBLISH body into topic and payload, skipping the packet id of
/// QoS > 0; `None` when the body is malformed.
fn decode_publish(kind: u8, body: &[u8]) -> Option<(String, String)>
  {
  if body.len() < 2
    {
    return None;
    }
  let len = u16::from_be_bytes([body[0], body[1]]) as usize;
  let topic = std::str::from_utf8(body.get(2..2 + len)?).ok()?.to_string();
  let mut at = 2 + len;
  if (kind & 0x06) != 0
    {
    at += 2;
    }
  let payload = std::str::from_utf8(body.get(at..)?).ok()?.to_string();
  Some((topic, payload))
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

type Sock = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A WebSocket JSON-RPC client signed in with the bearer token.
async fn ws(addr: SocketAddr, token: &str) -> Sock
  {
  let url = format!("ws://{addr}/api/v2/ws");
  let mut request = url.into_client_request().expect("request");
  request.headers_mut().insert("Sec-WebSocket-Protocol", "ovms.jsonrpc.v1".parse().unwrap());
  request.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
  let (socket, response) = connect_async(request).await.expect("upgrade");
  assert_eq!(response.status(), 101);
  socket
  }

/// Sends one WebSocket text message.
async fn send_text(socket: &mut Sock, text: &str)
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

/// One JSON-RPC call: sends the request and returns the reply with the
/// same id, skipping anything else in between.
async fn call(socket: &mut Sock, id: i64, method: &str, params: Value) -> Value
  {
  let text = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
  send_text(socket, &text).await;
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

/// The `session.hello` handshake, asserting the result.
async fn hello(socket: &mut Sock)
  {
  let reply = call(socket, 1, "session.hello", json!({"api_version": 1, "client": "router-test"})).await;
  assert!(reply.get("result").is_some(), "{reply}");
  }

/// One raw HTTP request, returning the full response text.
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

/// The status code of a raw HTTP response, `0` when it cannot be parsed.
fn status_of(response: &str) -> u16
  {
  response.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

#[tokio::test]
async fn router_mp_app_to_mqtt_module()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  let mut other = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut other).await;
  app.say(b'C', b"11").await;
  let (id, payload, qos1) = module.command().await;
  assert_eq!(payload, "charge start");
  assert!(qos1, "server command was not QoS 1");
  module.publish(&format!("ovms/driver/DEMO/client/ovms-server-x/response/{id}"), "started").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "11,0,started");
  other.quiet().await;
  finish(world).await;
  }

#[tokio::test]
async fn router_ws_monitor_mqtt_uplink_completes()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut socket = ws(world.http, &world.token).await;
  hello(&mut socket).await;
  let created = call(&mut socket, 2, "vehicle.commands.create", json!(
    {
    "vehicle_id": "DEMO",
    "monitor": true,
    "body": {"text": "stat"},
    })).await;
  assert!(created.get("result").is_some(), "{created}");
  let sub = created["result"]["monitor"]["subscription"].as_str().expect("monitor").to_string();
  let (id, payload, _) = module.command().await;
  assert_eq!(payload, "stat");
  assert_eq!(created["result"]["id"], id);
  module.publish(&format!("ovms/driver/DEMO/client/ovms-server-x/response/{id}"), "SOC 80").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  let mut ended = false;
  while Instant::now() < deadline
    {
    let value = next_json(&mut socket).await;
    if value["method"] == "subscription.end" && value["params"]["subscription"] == sub
      {
      assert_eq!(value["params"]["reason"], "completed", "{value}");
      ended = true;
      break;
      }
    }
  assert!(ended, "the monitor did not end");
  let got = call(&mut socket, 3, "vehicle.command.get", json!({"vehicle_id": "DEMO", "command_id": id})).await;
  assert_eq!(got["result"]["state"], "completed", "{got}");
  assert_eq!(got["result"]["output"], "SOC 80", "{got}");
  finish(world).await;
  }

#[tokio::test]
async fn router_rest_command_mqtt_uplink()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let body = json!({"text": "stat"}).to_string();
  let created = http(world.http, &format!("POST /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {}", world.token), &body).await;
  assert_eq!(status_of(&created), 202, "{created}");
  let (id, payload, qos1) = module.command().await;
  assert_eq!(payload, "stat");
  assert!(qos1);
  assert!(created.contains(&id), "{created}");
  module.publish(&format!("ovms/driver/DEMO/client/ovms-server-x/response/{id}"), "SOC 81").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let got = http(world.http, &format!("GET /api/v2/vehicles/DEMO/commands/{id} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}", world.token), "").await;
    if got.contains("\"state\":\"completed\"") && got.contains("SOC 81")
      {
      break;
      }
    assert!(Instant::now() < deadline, "{got}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn router_offline_answers_at_once_all_paths()
  {
  let world = world().await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  let started = Instant::now();
  app.say(b'C', b"4,ping").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "4,1");
  assert!(started.elapsed() < Duration::from_secs(1));
  let body = json!({"text": "stat"}).to_string();
  let rest = http(world.http, &format!("POST /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {}", world.token), &body).await;
  assert_eq!(status_of(&rest), 409, "{rest}");
  assert!(rest.contains("vehicle_offline"), "{rest}");
  let mut socket = ws(world.http, &world.token).await;
  hello(&mut socket).await;
  let ws_reply = call(&mut socket, 2, "vehicle.commands.create", json!({"vehicle_id": "DEMO", "body": {"text": "stat"}})).await;
  assert!(ws_reply.to_string().contains("vehicle_offline"), "{ws_reply}");
  let mut mqtt = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None).await;
  assert!(mqtt.subscribe("ovms/driver/DEMO/client/phone/response/off").await);
  let started = Instant::now();
  mqtt.publish("ovms/driver/DEMO/client/phone/command/off", "stat").await;
  let deadline = Instant::now() + Duration::from_secs(2);
  let mut saw = false;
  while Instant::now() < deadline
    {
    let Ok(Ok((kind, body))) = timeout(Duration::from_millis(400), read_packet(&mut mqtt.stream)).await
    else
      {
      continue;
      };
    if (kind & 0xf0) != 0x30
      {
      continue;
      }
    if let Some((topic, payload)) = decode_publish(kind, &body)
      && topic == "ovms/driver/DEMO/client/phone/response/off"
      {
      assert_eq!(payload, "ERROR: vehicle offline");
      assert_eq!(kind & 0x01, 0, "retained");
      saw = true;
      break;
      }
    }
  assert!(saw);
  assert!(started.elapsed() < Duration::from_secs(1));
  finish(world).await;
  }

#[tokio::test]
async fn router_viewer_cannot_command_any_path()
  {
  let world = world().await;
  let viewer = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "viewer".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("viewer");
  world.server.handle.auth().set_password(&viewer, VIEWER_PW, None, 0).await.expect("password");
  let token = world.server.handle.auth().issue_jwt("viewer", "read").expect("jwt");
  let bearer = token.expose();
  let body = json!({"text": "stat"}).to_string();
  let rest = http(world.http, &format!("POST /api/v2/vehicles/DEMO/commands HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {bearer}"), &body).await;
  let status = status_of(&rest);
  assert!(status == 403 || status == 404, "{rest}");
  let mut socket = ws(world.http, bearer).await;
  hello(&mut socket).await;
  let ws_reply = call(&mut socket, 2, "vehicle.commands.create", json!({"vehicle_id": "DEMO", "body": {"text": "stat"}})).await;
  let text = ws_reply.to_string();
  assert!(text.contains("404") || text.contains("403") || text.contains("not found") || text.contains("forbidden"), "{ws_reply}");
  let mut module = Mqtt::module(world.mqtt).await;
  let mut stranger = Mqtt::login(world.mqtt, "viewer-phone", "viewer", VIEWER_PW, None).await;
  stranger.publish("ovms/driver/DEMO/client/viewer/command/1", "stat").await;
  let early = timeout(Duration::from_millis(400), module.command()).await;
  assert!(early.is_err(), "a viewer's publish reached the module");
  let mut mp = connect_mp(world.mp).await;
  let line = format!("MP-A 1 viewer {VIEWER_PW} DEMO\r\n");
  mp.send(line.as_bytes()).await;
  let welcome = mp.line().await;
  let opened = welcome.as_deref().is_some_and(|bytes| String::from_utf8_lossy(bytes).contains("MP-S"));
  assert!(!opened, "a viewer opened an MP session on someone else's vehicle");
  finish(world).await;
  }

/// The response body parsed as JSON, `Null` when it is not JSON.
fn json_body(response: &str) -> Value
  {
  let at = response.find("\r\n\r\n").map(|index| index + 4).unwrap_or(0);
  serde_json::from_str(&response[at..]).unwrap_or(Value::Null)
  }

/// Whether `secret` appears in the blob.
fn leaked(blob: &str, secret: &str) -> bool
  {
  blob.contains(secret)
  }

/// Asserts a command secret is absent from one surface (list, log, audit…).
fn deny_secret(label: &str, blob: &str, secret: &str)
  {
  assert!(!leaked(blob, secret), "{label} leaked a command secret");
  }

/// A REST call with the bearer token, returning the full response text.
async fn rest(world: &World, method: &str, path: &str, token: &str, body: &str) -> String
  {
  let head = if body.is_empty()
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}")
    }
  else
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}")
    };
  http(world.http, &head, body).await
  }

/// Creates another public vehicle owned by `owner` with the shared
/// vehicle password.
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
    is_public: true,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  }

/// The audit rows of the vehicle, read from a second side connection to
/// the SQLite store.
async fn audit_rows(world: &World, vehicle: &str) -> Vec<ovms_store::AuditRecord>
  {
  let config = world.server.handle.config();
  let (store, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &config.core_db_url(), "").await.expect("audit store");
  store.list_audit(vehicle).await.expect("audit")
  }

/// Replaces the kernel's command timeout at runtime.
fn command_timeout(world: &World, timeout: Duration)
  {
  let mut limits = world.server.handle.kernel().limits();
  limits.command_timeout = timeout;
  world.server.handle.kernel().set_limits(limits);
  }

/// The module's response publish for command `id`.
async fn answer(module: &mut Mqtt, vehicle: &str, id: &str, output: &str)
  {
  module.publish(&format!("ovms/driver/{vehicle}/client/ovms-server-x/response/{id}"), output).await;
  }

#[tokio::test]
async fn r3_1_redaction_every_path_lock_config_set_unvalet_multiline()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  let mut socket = ws(world.http, &world.token).await;
  hello(&mut socket).await;
  let cases =
    &[
    ("lock lockpin1111", "lockpin1111"),
    ("config set foo hunter22", "hunter22"),
    ("unvalet unvalet5555", "unvalet5555"),
    ("  LOCK lockpin2222", "lockpin2222"),
    ("config  set foo hunter22b", "hunter22b"),
    ("lock lockpin3333", "lockpin3333"),
    ("stat\nlock lockpin9876", "lockpin9876"),
    ("stat\rlock lockpin4444", "lockpin4444"),
    ];
  app.say(b'C', format!("7,{}", cases[0].0).as_bytes()).await;
  let (id, _, _) = module.command().await;
  answer(&mut module, "DEMO", &id, "ok").await;
  let (id, _, _) = {
    let body = json!({"text": cases[1].0}).to_string();
    let created = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &body).await;
    assert_eq!(status_of(&created), 202);
    deny_secret("rest create", &created, cases[1].1);
    let id = json_body(&created)["id"].as_str().expect("id").to_string();
    module.server_command("DEMO").await;
    (id, (), ())
    };
  answer(&mut module, "DEMO", &id, "ok").await;
  let body = json!({"code": 7, "params": cases[2].0}).to_string();
  let created = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &body).await;
  assert_eq!(status_of(&created), 202);
  deny_secret("rest code", &created, cases[2].1);
  let id = json_body(&created)["id"].as_str().expect("id").to_string();
  let _ = module.server_command("DEMO").await;
  answer(&mut module, "DEMO", &id, "ok").await;
  let created = call(&mut socket, 2, "vehicle.commands.create", json!({"vehicle_id": "DEMO", "monitor": true, "body": {"text": cases[3].0}})).await;
  deny_secret("ws create", &created.to_string(), cases[3].1);
  let id = created["result"]["id"].as_str().expect("id").to_string();
  let _ = module.server_command("DEMO").await;
  answer(&mut module, "DEMO", &id, "ok").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  let mut monitor = String::new();
  while Instant::now() < deadline
    {
    let value = next_json(&mut socket).await;
    let text = value.to_string();
    deny_secret("monitor", &text, cases[3].1);
    monitor.push_str(&text);
    if value["method"] == "subscription.end"
      {
      break;
      }
    }
  assert!(monitor.contains("subscription.end"), "monitor did not end");
  let created = call(&mut socket, 3, "vehicle.commands.create", json!({"vehicle_id": "DEMO", "body": {"code": 7, "params": cases[4].0}})).await;
  deny_secret("ws code", &created.to_string(), cases[4].1);
  let id = created["result"]["id"].as_str().expect("id").to_string();
  let _ = module.server_command("DEMO").await;
  answer(&mut module, "DEMO", &id, "ok").await;
  let mut phone = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None).await;
  assert!(phone.subscribe("ovms/driver/DEMO/client/phone/response/+").await);
  phone.publish("ovms/driver/DEMO/client/phone/command/redact", cases[5].0).await;
  let forwarded = module.within(Duration::from_secs(2)).await;
  assert!(forwarded.is_some(), "mqtt app command was not delivered");
  module.publish("ovms/driver/DEMO/client/phone/response/redact", "ok").await;
  phone.publish("ovms/driver/DEMO/client/phone/command/multi", cases[7].0).await;
  assert!(module.within(Duration::from_secs(2)).await.is_some());
  module.publish("ovms/driver/DEMO/client/phone/response/multi", "ok").await;
  app.say(b'C', format!("7,{}", cases[6].0).as_bytes()).await;
  let (id, _, _) = module.server_command("DEMO").await;
  answer(&mut module, "DEMO", &id, "ok").await;
  let body = json!({"code": 20, "params": "codepin9999"}).to_string();
  let created = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &body).await;
  deny_secret("code 20", &created, "codepin9999");
  let id = json_body(&created)["id"].as_str().expect("id").to_string();
  let _ = module.server_command("DEMO").await;
  answer(&mut module, "DEMO", &id, "ok").await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let listed = rest(&world, "GET", "/api/v2/vehicles/DEMO/commands", &world.token, "").await;
  let got = call(&mut socket, 4, "vehicle.command.get", json!({"vehicle_id": "DEMO", "command_id": id})).await;
  let lines = world.server.lines.lock().expect("lines").join("\n");
  let audits = audit_rows(&world, "DEMO").await;
  let audit_blob = audits.iter().map(|row| format!("{} {:?} {:?}", row.text, row.params, row.output)).collect::<Vec<_>>().join("\n");
  for (_, secret) in cases
    {
    deny_secret("list", &listed, secret);
    deny_secret("ws get", &got.to_string(), secret);
    deny_secret("log", &lines, secret);
    deny_secret("audit", &audit_blob, secret);
    }
  deny_secret("list", &listed, "codepin9999");
  deny_secret("log", &lines, "codepin9999");
  deny_secret("audit", &audit_blob, "codepin9999");
  assert!(listed.contains("lock ***"), "{listed}");
  assert!(listed.contains("config set foo ***"), "{listed}");
  assert!(listed.contains("unvalet ***"), "{listed}");
  assert!(listed.contains("LOCK ***"), "{listed}");
  assert!(audit_blob.contains("lock ***"));
  assert!(audit_blob.contains("config set foo ***"));
  assert!(lines.contains("command ") && lines.contains("***"));
  finish(world).await;
  }

#[tokio::test]
async fn r3_2_mp_reply_code_mismatch_dropped()
  {
  let world = world().await;
  let mut module = scheme0(world.mp, "MP-C", "DEMO", VEHICLE_PW).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  app.say(b'C', b"11").await;
  let inbound = module.until(b'C').await;
  assert_eq!(inbound, "11");
  module.say(b'c', b"12,0,nope").await;
  module.say(b'c', b"11,0,yes").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "11,0,yes");
  // SPEC §7.4 (section 25 decision 18, `ApiV2.pm:1130-1134`): the queue is
  // empty now, so a late `c11` is unsolicited and reaches the app instead
  // of being dropped (gap G-UNSOLICITED).
  module.say(b'c', b"11,0,late").await;
  assert_eq!(app.until(b'c').await, "11,0,late");
  app.say(b'C', b"7,stat").await;
  let inbound = module.until(b'C').await;
  assert!(inbound.starts_with('7'), "{inbound}");
  module.say(b'c', b"12,0,still-late").await;
  module.say(b'c', b"7,0,ok").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "7,0,ok");
  app.quiet().await;
  finish(world).await;
  }

#[tokio::test]
async fn r3_3_mp_reply_delivered_once()
  {
  let world = world().await;
  let mut limits = world.server.handle.kernel().limits();
  limits.commands_per_minute_per_vehicle = 1000;
  limits.commands_per_minute_per_principal = 1000;
  world.server.handle.kernel().set_limits(limits);
  let mut module = scheme0(world.mp, "MP-C", "DEMO", VEHICLE_PW).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  for index in 0..50
    {
    app.say(b'C', b"7,stat").await;
    let inbound = module.until(b'C').await;
    assert!(inbound.starts_with('7'), "{index} {inbound}");
    module.say(b'c', b"7,0,ok").await;
    let reply = app.until(b'c').await;
    assert_eq!(reply, "7,0,ok", "{index}");
    app.quiet().await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn r3_4_overlong_ids_refused_not_passed_through()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None).await;
  assert!(app.subscribe("ovms/driver/DEMO/client/+/response/+").await);
  let long_id = "i".repeat(65);
  let long_cid = "c".repeat(129);
  app.publish(&format!("ovms/driver/DEMO/client/p/command/{long_id}"), "lock 4321").await;
  let reply = app.within(Duration::from_secs(2)).await.expect("invalid id reply");
  assert_eq!(reply.1, "ERROR: invalid id");
  assert!(module.within(Duration::from_millis(300)).await.is_none(), "an over-long id reached the module");
  app.publish(&format!("ovms/driver/DEMO/client/{long_cid}/command/x"), "lock 4321").await;
  let reply = app.within(Duration::from_secs(2)).await.expect("invalid cid reply");
  assert_eq!(reply.1, "ERROR: invalid id");
  app.publish("ovms/driver/DEMO/client/p/command/a:b", "lock 4321").await;
  assert!(app.within(Duration::from_millis(400)).await.is_none(), "a colon id was answered");
  app.publish("ovms/driver/DEMO/client/p/command/a b", "lock 4321").await;
  assert!(app.within(Duration::from_millis(400)).await.is_none(), "a topic with a space was answered");
  assert!(module.within(Duration::from_millis(200)).await.is_none(), "a refused id reached the module");
  let audits = audit_rows(&world, "DEMO").await;
  assert!(audits.iter().all(|row| !row.text.contains("4321")), "an invalid id was audited");
  finish(world).await;
  }

#[tokio::test]
async fn r3_5_forbidden_flood_does_not_evict_other_pending()
  {
  let world = world().await;
  command_timeout(&world, Duration::from_secs(120));
  let owner = world.server.handle.kernel().registry().user("driver").expect("owner");
  add_vehicle(&world, "FLOW", owner.id).await;
  let mut module = Mqtt::login(world.mqtt, "FLOW", "driver", ACCOUNT_PW, Some("ovms/driver/FLOW")).await;
  assert!(module.subscribe("ovms/driver/FLOW/client/+/command/+").await);
  tokio::time::sleep(Duration::from_millis(100)).await;
  let created = rest(&world, "POST", "/api/v2/vehicles/FLOW/commands", &world.token, &json!({"text": "stat"}).to_string()).await;
  assert_eq!(status_of(&created), 202, "{created}");
  let id = json_body(&created)["id"].as_str().expect("id").to_string();
  let (sent, payload, _) = module.server_command("FLOW").await;
  assert_eq!(sent, id);
  assert_eq!(payload, "stat");
  let viewer = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "viewer".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("viewer");
  world.server.handle.auth().set_password(&viewer, VIEWER_PW, None, 0).await.expect("password");
  let mut flood = Mqtt::login(world.mqtt, "vphone", "viewer", VIEWER_PW, None).await;
  for index in 0..1500
    {
    flood.publish(&format!("ovms/viewer/V{index}/client/x/command/{index}"), "stat").await;
    }
  tokio::time::sleep(Duration::from_secs(2)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/FLOW/commands/{id}"), &world.token, "").await;
  assert_eq!(status_of(&got), 200, "{got}");
  assert!(got.contains("\"state\":\"pending\""), "{got}");
  let audits = audit_rows(&world, "FLOW").await;
  assert!(audits.is_empty(), "the flood wrote audit rows on FLOW: {audits:?}");
  finish(world).await;
  }

#[tokio::test]
async fn r3_6_mqtt_key_without_command_forbidden()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let owner = world.server.handle.kernel().registry().user("driver").expect("owner");
  let (_id, mqtt_only) = world.server.handle.auth().create_api_key(owner.id, "mqtt-only", &["mqtt".to_string()]).await.expect("key");
  let (_id, both) = world.server.handle.auth().create_api_key(owner.id, "mqtt-command", &["mqtt".to_string(), "command".to_string()]).await.expect("key");
  let mut denied = Mqtt::login(world.mqtt, "key-mqtt", "driver", mqtt_only.expose(), None).await;
  assert!(denied.subscribe("ovms/driver/DEMO/client/key-mqtt/response/k1").await);
  denied.publish("ovms/driver/DEMO/client/key-mqtt/command/k1", "stat").await;
  let reply = denied.within(Duration::from_secs(2)).await.expect("forbidden reply");
  assert_eq!(reply.1, "ERROR: forbidden");
  assert!(module.within(Duration::from_millis(300)).await.is_none(), "a key without command reached the module");
  let mut allowed = Mqtt::login(world.mqtt, "key-both", "driver", both.expose(), None).await;
  assert!(allowed.subscribe("ovms/driver/DEMO/client/key-both/response/k2").await);
  allowed.publish("ovms/driver/DEMO/client/key-both/command/k2", "stat").await;
  let forwarded = module.within(Duration::from_secs(2)).await.expect("command key was dropped");
  assert!(forwarded.0.contains("/command/k2"), "{}", forwarded.0);
  assert_eq!(forwarded.1, "stat");
  module.publish("ovms/driver/DEMO/client/key-both/response/k2", "ok").await;
  let reply = allowed.within(Duration::from_secs(2)).await.expect("command reply");
  assert_eq!(reply.1, "ok");
  finish(world).await;
  }

#[tokio::test]
async fn r3_7_mqtt_code_command_error_output_is_failed()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  app.say(b'C', b"18").await;
  let (id, payload, _) = module.command().await;
  assert_eq!(payload, "wakeup");
  answer(&mut module, "DEMO", &id, "Error: vehicle could not be woken").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "18,1,Error: vehicle could not be woken");
  app.say(b'C', b"7,Error: nope").await;
  let (id, payload, _) = module.command().await;
  assert_eq!(payload, "Error: nope");
  answer(&mut module, "DEMO", &id, "Error: nope").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "7,0,Error: nope");
  app.say(b'C', b"49,AT").await;
  let (id, payload, _) = module.command().await;
  assert_eq!(payload, "cellular cmd AT");
  answer(&mut module, "DEMO", &id, "+CSQ ERROR").await;
  let reply = app.until(b'c').await;
  assert_eq!(reply, "49,1,+CSQ ERROR");
  finish(world).await;
  }

#[tokio::test]
async fn r3_8_stale_uplink_token_ignored()
  {
  let world = world().await;
  let mut first = Mqtt::login(world.mqtt, "mod-a", "driver", ACCOUNT_PW, Some("ovms/driver/DEMO")).await;
  assert!(first.subscribe("ovms/driver/DEMO/client/+/command/+").await);
  tokio::time::sleep(Duration::from_millis(100)).await;
  let created = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "stat"}).to_string()).await;
  let id = json_body(&created)["id"].as_str().expect("id").to_string();
  let (sent, _, _) = first.server_command("DEMO").await;
  assert_eq!(sent, id);
  let mut second = Mqtt::login(world.mqtt, "mod-b", "driver", ACCOUNT_PW, Some("ovms/driver/DEMO")).await;
  assert!(second.subscribe("ovms/driver/DEMO/client/+/command/+").await);
  tokio::time::sleep(Duration::from_millis(100)).await;
  answer(&mut first, "DEMO", &id, "stale").await;
  tokio::time::sleep(Duration::from_millis(250)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{id}"), &world.token, "").await;
  assert!(got.contains("\"state\":\"pending\""), "{got}");
  answer(&mut second, "DEMO", &id, "current").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{id}"), &world.token, "").await;
    if got.contains("\"state\":\"completed\"") && got.contains("current")
      {
      break;
      }
    assert!(Instant::now() < deadline, "{got}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn r3_9_waiting_promoted_when_mqtt_attaches()
  {
  let world = world().await;
  let mut module = scheme0(world.mp, "MP-C", "DEMO", VEHICLE_PW).await;
  let first = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "first"}).to_string()).await;
  let first_id = json_body(&first)["id"].as_str().expect("id").to_string();
  let inbound = module.until(b'C').await;
  assert_eq!(inbound, "7,first");
  let second = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "second"}).to_string()).await;
  let second_id = json_body(&second)["id"].as_str().expect("id").to_string();
  module.quiet().await;
  let mut watch = Mqtt::login(world.mqtt, "watch", "driver", ACCOUNT_PW, None).await;
  assert!(watch.subscribe("ovms/driver/DEMO/client/+/command/+").await);
  let mut mqtt = Mqtt::login(world.mqtt, "mod", "driver", ACCOUNT_PW, Some("ovms/driver/DEMO")).await;
  assert!(mqtt.subscribe("ovms/driver/DEMO/client/+/command/+").await);
  let (id, payload, _) = watch.server_command("DEMO").await;
  assert_eq!(id, second_id);
  assert_eq!(payload, "second");
  module.say(b'c', b"7,0,one").await;
  answer(&mut mqtt, "DEMO", &second_id, "two").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{first_id}"), &world.token, "").await;
    let other = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{second_id}"), &world.token, "").await;
    if got.contains("one") && other.contains("two")
      {
      break;
      }
    assert!(Instant::now() < deadline, "{got} {other}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn r3_10_duplicate_id_and_expiry_audit()
  {
  let world = world().await;
  command_timeout(&world, Duration::from_secs(1));
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None).await;
  assert!(app.subscribe("ovms/driver/DEMO/client/phone/response/+").await);
  app.publish("ovms/driver/DEMO/client/phone/command/same", "stat").await;
  let forwarded = module.within(Duration::from_secs(2)).await.expect("first");
  assert!(forwarded.0.ends_with("/command/same"));
  app.publish("ovms/driver/DEMO/client/phone/command/same", "stat").await;
  let reply = app.within(Duration::from_secs(2)).await.expect("duplicate");
  assert_eq!(reply.1, "ERROR: duplicate id");
  module.publish("ovms/driver/DEMO/client/phone/response/same", "ok").await;
  let reply = app.within(Duration::from_secs(2)).await.expect("first result");
  assert_eq!(reply.1, "ok");
  app.publish("ovms/driver/DEMO/client/phone/command/later", "stat").await;
  let reply = app.within(Duration::from_secs(2)).await.expect("expired");
  assert_eq!(reply.1, "ERROR: expired");
  tokio::time::sleep(Duration::from_millis(200)).await;
  let audits = audit_rows(&world, "DEMO").await;
  assert!(audits.iter().any(|row| row.output.as_deref() == Some("expired")), "{audits:?}");
  finish(world).await;
  }

#[tokio::test]
async fn r3_11_command_view_and_log_are_bounded()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = Mqtt::login(world.mqtt, "phone", "driver", ACCOUNT_PW, None).await;
  let text = "q".repeat(600);
  let tail = "q".repeat(200);
  app.publish("ovms/driver/DEMO/client/phone/command/long", &text).await;
  assert!(module.within(Duration::from_secs(2)).await.is_some());
  let output = "z".repeat(600);
  module.publish("ovms/driver/DEMO/client/phone/response/long", &output).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let listed = rest(&world, "GET", "/api/v2/vehicles/DEMO/commands", &world.token, "").await;
  assert!(!listed.contains(&"q".repeat(513)), "the command view kept more than 512 characters");
  assert!(listed.contains(&"q".repeat(512)));
  // Output keeps up to 65,000 bytes (9555100), so 600 characters stay whole.
  assert!(listed.contains(&output), "the command output was cut");
  let lines = world.server.lines.lock().expect("lines").join("\n");
  assert!(!lines.contains(&tail), "a log line kept the uncut command");
  finish(world).await;
  }

#[tokio::test]
async fn r3_12_local_codes_and_empty_params()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  let code30 = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"code": 30}).to_string()).await;
  assert_eq!(status_of(&code30), 400, "{code30}");
  assert!(code30.contains("Codes 30"));
  let empty = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"code": 20, "params": "  "}).to_string()).await;
  assert_eq!(status_of(&empty), 400, "{empty}");
  app.say(b'C', b"30").await;
  let reply = app.until(b'c').await;
  assert!(reply.starts_with("30,"), "{reply}");
  assert!(module.within(Duration::from_millis(300)).await.is_none(), "code 30 was published");
  let blank = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "   "}).to_string()).await;
  assert_eq!(status_of(&blank), 202, "{blank}");
  assert!(blank.contains("\"state\":\"failed\"") || blank.contains("\"result\":1"), "{blank}");
  assert!(module.within(Duration::from_millis(200)).await.is_none(), "empty text was published");
  finish(world).await;
  }

#[tokio::test]
async fn r3_13_mp_reply_ignored_without_mp_head()
  {
  let world = world().await;
  let mut module = scheme0(world.mp, "MP-C", "DEMO", VEHICLE_PW).await;
  let mut mqtt = Mqtt::module(world.mqtt).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let created = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "stat"}).to_string()).await;
  let id = json_body(&created)["id"].as_str().expect("id").to_string();
  let (sent, _, _) = mqtt.command().await;
  assert_eq!(sent, id);
  module.say(b'c', b"7,0,spoof").await;
  tokio::time::sleep(Duration::from_millis(250)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{id}"), &world.token, "").await;
  assert!(got.contains("\"state\":\"pending\""), "{got}");
  answer(&mut mqtt, "DEMO", &id, "real").await;
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{id}"), &world.token, "").await;
    if got.contains("real") && !got.contains("spoof")
      {
      break;
      }
    assert!(Instant::now() < deadline, "{got}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  finish(world).await;
  }

#[tokio::test]
async fn r3_14_vehicle_session_audits_owner()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let mut app = scheme0(world.mp, "MP-A", "DEMO", VEHICLE_PW).await;
  burst(&mut app).await;
  app.say(b'C', b"7,stat").await;
  let (id, _, _) = module.command().await;
  answer(&mut module, "DEMO", &id, "ok").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{id}"), &world.token, "").await;
  assert!(got.contains("\"username\":\"driver\""), "{got}");
  let audits = audit_rows(&world, "DEMO").await;
  assert!(audits.iter().any(|row| row.username.as_deref() == Some("driver")), "{audits:?}");
  finish(world).await;
  }

#[tokio::test]
async fn r3_15_forbidden_on_own_tree()
  {
  let world = world().await;
  let mut module = Mqtt::module(world.mqtt).await;
  let viewer = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "viewer".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("viewer");
  world.server.handle.auth().set_password(&viewer, VIEWER_PW, None, 0).await.expect("password");
  let mut phone = Mqtt::login(world.mqtt, "vphone", "viewer", VIEWER_PW, None).await;
  assert!(phone.subscribe("ovms/viewer/NOCAR/client/phone/response/1").await);
  phone.publish("ovms/viewer/NOCAR/client/phone/command/1", "stat").await;
  let reply = phone.within(Duration::from_secs(2)).await.expect("forbidden");
  assert_eq!(reply.1, "ERROR: forbidden");
  phone.publish("ovms/driver/DEMO/client/phone/command/1", "stat").await;
  assert!(module.within(Duration::from_millis(300)).await.is_none(), "a cross-user command reached the module");
  finish(world).await;
  }

#[tokio::test]
async fn r3_17_timeout_starts_at_delivery()
  {
  let world = world().await;
  command_timeout(&world, Duration::from_secs(3));
  let mut module = scheme0(world.mp, "MP-C", "DEMO", VEHICLE_PW).await;
  let first = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "first"}).to_string()).await;
  let first_id = json_body(&first)["id"].as_str().expect("id").to_string();
  assert_eq!(module.until(b'C').await, "7,first");
  let second = rest(&world, "POST", "/api/v2/vehicles/DEMO/commands", &world.token, &json!({"text": "second"}).to_string()).await;
  let second_id = json_body(&second)["id"].as_str().expect("id").to_string();
  tokio::time::sleep(Duration::from_secs(2)).await;
  module.say(b'c', b"7,0,one").await;
  assert_eq!(module.until(b'C').await, "7,second");
  tokio::time::sleep(Duration::from_secs(2)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{second_id}"), &world.token, "").await;
  assert!(got.contains("\"state\":\"pending\""), "{got}");
  let _ = first_id;
  tokio::time::sleep(Duration::from_secs(3)).await;
  let got = rest(&world, "GET", &format!("/api/v2/vehicles/DEMO/commands/{second_id}"), &world.token, "").await;
  assert!(got.contains("\"state\":\"expired\""), "{got}");
  finish(world).await;
  }

/// The admin vehicle flow: an admin creates a vehicle for another user, the
/// server generates the password, and the password never appears in the log.
#[tokio::test]
async fn admin_creates_vehicle_with_owner()
  {
  let world = world().await;
  let admin = make_admin(&world).await;
  let body = json!({"id": "NEWH1", "username": "driver", "name": "The new one"}).to_string();
  let created = rest(&world, "POST", "/api/v2/vehicles", &admin, &body).await;
  assert_eq!(status_of(&created), 201, "{created}");
  // Round A9: the create answer carries the password once, whoever the
  // owner is, so the creator can type it into the module.
  let shown = json_body(&created);
  let generated = shown["vehicle_password"].as_str().expect("the create answer carries the password").to_string();
  assert!(generated.len() >= 8, "the generated password is too short: {generated}");
  assert_eq!(shown["id"], "NEWH1", "{shown}");
  assert_eq!(shown["username"], "driver", "{shown}");
  let reveal = rest(&world, "POST", "/api/v2/vehicles/NEWH1/password/reveal", &world.token, "").await;
  assert_eq!(status_of(&reveal), 200, "{reveal}");
  let password = json_body(&reveal)["vehicle_password"].as_str().expect("password").to_string();
  assert!(password.len() >= 8, "the generated password is too short");
  let logged = world.server.lines.lock().unwrap().join("\n");
  assert!(!logged.contains(&password), "the generated password was logged");
  let mut module = scheme0(world.mp, "MP-C", "NEWH1", &password).await;
  let _ = module.line().await;
  finish(world).await;
  }

/// Revoking an API key closes the live sessions that used it, on MP, MQTT
/// and HTTP, at once.
#[tokio::test]
async fn admin_revokes_key_closes_mp_mqtt_http()
  {
  let world = world().await;
  let admin = make_admin(&world).await;
  let user = world.server.handle.kernel().registry().user("driver").expect("driver");
  let (id, token) = world.server.handle.auth().create_api_key(user.id, "phone", &["v2".to_string(), "vehicle".to_string(), "mqtt".to_string(), "read".to_string()]).await.expect("key");
  let key = token.expose().to_string();
  let mut mp = app_key(world.mp, &key).await;
  let mut mqtt = Mqtt::login(world.mqtt, "keyphone", "driver", &key, None).await;
  assert!(mqtt.subscribe("ovms/driver/DEMO/metric/#").await);
  let http = rest(&world, "GET", "/api/v2/me", &key, "").await;
  assert_eq!(status_of(&http), 200, "{http}");
  let deleted = rest(&world, "DELETE", &format!("/api/v2/users/driver/keys/{id}"), &admin, "").await;
  assert_eq!(status_of(&deleted), 204, "{deleted}");
  assert!(mp.gone().await, "the MP session stayed open after the key was revoked");
  assert!(mqtt.gone().await, "the MQTT session stayed open after the key was revoked");
  let again = rest(&world, "GET", "/api/v2/me", &key, "").await;
  assert_eq!(status_of(&again), 401, "the revoked key still worked over HTTP: {again}");
  finish(world).await;
  }

/// Revoking a cookie session closes the live sessions that hold it, on MP,
/// MQTT and HTTP, at once. This is the user's own logout, not an admin
/// action (review 4, F7).
#[tokio::test]
async fn user_logout_closes_mp_mqtt_http()
  {
  let world = world().await;
  let login = json!({"username": "driver", "password": ACCOUNT_PW, "session": true}).to_string();
  let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json";
  let signed = http(world.http, head, &login).await;
  assert_eq!(status_of(&signed), 200, "{signed}");
  let cookie = cookie_of(&signed);
  let mut mp = app_cookie(world.mp, &cookie).await;
  let mut mqtt = Mqtt::login(world.mqtt, "webphone", "driver", &format!("cookie:{cookie}"), None).await;
  assert!(mqtt.subscribe("ovms/driver/DEMO/metric/#").await);
  let page = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&page), 200, "{page}");
  let logout = http(world.http, &format!("POST /api/v2/auth/logout HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&logout), 204, "{logout}");
  assert!(mp.gone().await, "the MP session stayed open after the session was revoked");
  assert!(mqtt.gone().await, "the MQTT session stayed open after the session was revoked");
  let again = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&again), 401, "the revoked session still worked over HTTP: {again}");
  finish(world).await;
  }

/// Review 4, F7: an admin disabling the account closes the live sessions
/// that hold it, on MP, MQTT and HTTP, at once. The user's own logout is
/// `user_logout_closes_mp_mqtt_http`.
#[tokio::test]
async fn admin_disable_closes_sessions_mp_mqtt_http()
  {
  let world = world().await;
  let admin = make_admin(&world).await;
  let login = json!({"username": "driver", "password": ACCOUNT_PW, "session": true}).to_string();
  let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json";
  let signed = http(world.http, head, &login).await;
  assert_eq!(status_of(&signed), 200, "{signed}");
  let cookie = cookie_of(&signed);
  let mut mp = app_cookie(world.mp, &cookie).await;
  let mut mqtt = Mqtt::login(world.mqtt, "webphone", "driver", &format!("cookie:{cookie}"), None).await;
  assert!(mqtt.subscribe("ovms/driver/DEMO/metric/#").await);
  let page = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&page), 200, "{page}");
  let head = format!("PATCH /api/v2/users/driver HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/merge-patch+json\r\nAuthorization: Bearer {admin}");
  let disabled = http(world.http, &head, &json!({"disabled": true}).to_string()).await;
  assert_eq!(status_of(&disabled), 200, "{disabled}");
  assert!(mp.gone().await, "the MP session stayed open after the admin disabled the account");
  assert!(mqtt.gone().await, "the MQTT session stayed open after the admin disabled the account");
  let again = http(world.http, &format!("GET /api/v2/me HTTP/1.1\r\nHost: localhost\r\nCookie: ovms_session={cookie}"), "").await;
  assert_eq!(status_of(&again), 401, "the disabled account's session still worked over HTTP: {again}");
  finish(world).await;
  }

/// Creates the `root` admin account and issues its JWT with the admin scopes.
async fn make_admin(world: &World) -> String
  {
  let admin = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "root".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin");
  world.server.handle.auth().set_password(&admin, "root-pass-1234", None, 0).await.expect("password");
  world.server.handle.auth().issue_jwt("root", "read command vehicle push admin").expect("jwt").expose().to_string()
  }

/// A plaintext `MP-A 1` app login with an API key.
async fn app_key(addr: SocketAddr, key: &str) -> Link
  {
  let mut link = connect_mp(addr).await;
  link.send(format!("MP-A 1 driver {key} *\r\n").as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1 "), "key login refused: {}", String::from_utf8_lossy(&welcome));
  link.channel = Some(Channel::plain());
  link.until(b'T').await;
  link
  }

/// A plaintext `MP-A 1` app login with a session cookie.
async fn app_cookie(addr: SocketAddr, cookie: &str) -> Link
  {
  let mut link = connect_mp(addr).await;
  link.send(format!("MP-A 1 driver cookie:{cookie} *\r\n").as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  assert!(String::from_utf8_lossy(&welcome).starts_with("MP-S 1 "), "cookie login refused: {}", String::from_utf8_lossy(&welcome));
  link.channel = Some(Channel::plain());
  link.until(b'T').await;
  link
  }

/// The session cookie value of a `Set-Cookie` response header.
fn cookie_of(response: &str) -> String
  {
  let line = response.lines().find(|line| line.to_ascii_lowercase().starts_with("set-cookie:")).expect("set-cookie");
  let value = line.split_once('=').expect("cookie").1;
  value.split(';').next().expect("value").trim().to_string()
  }
