// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `GET /mqtt` on the HTTP listeners. Binary frames are the MQTT byte stream.

use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use futures_util::
  {
  SinkExt,
  StreamExt,
  };
use tokio::io::
  {
  AsyncRead,
  AsyncReadExt,
  AsyncWrite,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;
use tokio::time::
  {
  timeout,
  Instant,
  };
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Response;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::
  {
  Error as WsError,
  Message,
  };
use tokio_tungstenite::
  {
  client_async,
  connect_async,
  MaybeTlsStream,
  WebSocketStream,
  };

use ovms_auth::COOKIE;
use ovms_core::UplinkKind;
use ovms_store::
  {
  unix_ms,
  NewUser,
  NewVehicle,
  User,
  };

use crate::
  {
  test_start,
  Config,
  Running,
  };

const PASS: &str = "correct-horse";
const MAX_MESSAGE: usize = 256 * 1024 + 64;

/// Test server state: the running server, its scratch directory, every
/// bound listener, the TLS chain (PEM text) and the user `alice` with
/// vehicles `CAR1` (hers) and `CAR2` (bob's, owner `bob`).
struct Lab
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  https: Option<SocketAddr>,
  mqtt: Option<SocketAddr>,
  mqtt_tls: Option<SocketAddr>,
  pem: String,
  alice: User,
  }

/// A fresh per-test data directory, unique per call within one test run.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-mqtt-ws-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Write a self-signed localhost chain/key pair into `dir` (0600 on Unix);
/// returns their paths.
fn write_cert(dir: &Path) -> (String, String)
  {
  let signed = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("cert");
  let chain = dir.join("chain.pem");
  let key = dir.join("key.pem");
  std::fs::write(&chain, signed.cert.pem()).unwrap();
  std::fs::write(&key, signed.signing_key.serialize_pem()).unwrap();
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(&chain, mode.clone()).unwrap();
    std::fs::set_permissions(&key, mode).unwrap();
    }
  (chain.display().to_string(), key.display().to_string())
  }

/// A config with the v2 MP and HTTP listeners on ephemeral ports, TLS
/// material configured, and every limit raised high enough that only the
/// behaviour under test binds.
fn base(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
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

/// Start a server with TLS enabled, users `alice` and `bob` (both password
/// `PASS`), and vehicles `CAR1`/`CAR2` sealed for them.
async fn boot(label: &str, tune: impl FnOnce(&mut Config)) -> Lab
  {
  let dir = scratch(label);
  let (chain, key) = write_cert(&dir);
  let pem = std::fs::read_to_string(&chain).expect("pem");
  let mut config = base(&dir);
  config.tls.chain_file = chain;
  config.tls.key_file = key;
  tune(&mut config);
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let https = server.bound.https;
  let mqtt = server.bound.mqtt;
  let mqtt_tls = server.bound.mqtt_tls;
  let alice = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "alice".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("alice");
  let bob = server.handle.kernel().registry().create_user(&NewUser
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
  server.handle.auth().set_password(&alice, PASS, None, 0).await.expect("alice password");
  server.handle.auth().set_password(&bob, PASS, None, 0).await.expect("bob password");
  seal(&server, "CAR1", alice.id).await;
  seal(&server, "CAR2", bob.id).await;
  Lab
    {
    server,
    dir,
    http,
    https,
    mqtt,
    mqtt_tls,
    pem,
    alice,
    }
  }

/// Create a vehicle owned by `owner`, with its module password sealed under
/// the data key.
async fn seal(server: &Running, id: &str, owner: i64)
  {
  let (nonce, cipher) = server.handle.auth().seal_vehicle_password(id, "vehicle-secret").expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: cipher,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  }

/// Stop the server cleanly and remove the scratch directory.
async fn finish(lab: Lab)
  {
  assert_eq!(lab.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(lab.dir);
  }

/// Open the HTTPS listener alongside the plain HTTP one.
fn enable_https(config: &mut Config)
  {
  config.http.tls_listen = "127.0.0.1:0".to_string();
  }

/// A TLS connector that trusts the server's own self-signed chain.
#[allow(deprecated)]
fn tls_connector(pem: &str) -> tokio_rustls::TlsConnector
  {
  let mut roots = rustls::RootCertStore::empty();
  for cert in rustls_pemfile::certs(&mut pem.as_bytes())
    {
    roots.add(cert.expect("pem")).expect("root");
    }
  let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
  let config = rustls::ClientConfig::builder_with_provider(provider)
    .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
    .expect("tls versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
  tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
  }

/// Set the subprotocol and extra headers on a WebSocket upgrade request.
fn decorate(req: &mut tokio_tungstenite::tungstenite::handshake::client::Request, protocol: Option<&str>, extra: &[(&str, &str)])
  {
  use tokio_tungstenite::tungstenite::http::
    {
    HeaderName,
    HeaderValue,
    };
  if let Some(protocol) = protocol
    {
    req.headers_mut().insert(HeaderName::from_static("sec-websocket-protocol"), HeaderValue::from_str(protocol).unwrap());
    }
  for (name, value) in extra
    {
    let key = HeaderName::from_bytes(name.as_bytes()).unwrap();
    req.headers_mut().insert(key, HeaderValue::from_str(value).unwrap());
    }
  }

/// Open `GET /mqtt` over plain HTTP; `Err` carries the handshake refusal.
async fn open_ws(addr: SocketAddr, protocol: Option<&str>, extra: &[(&str, &str)]) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), WsError>
  {
  let mut req = format!("ws://{addr}/mqtt").into_client_request().expect("request");
  decorate(&mut req, protocol, extra);
  connect_async(req).await
  }

/// Open `GET /mqtt` over HTTPS, pinning the self-signed chain.
async fn open_wss(addr: SocketAddr, pem: &str, protocol: Option<&str>, extra: &[(&str, &str)]) -> Result<(WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>, Response), WsError>
  {
  let tcp = TcpStream::connect(addr).await.expect("tcp");
  let name = rustls::pki_types::ServerName::try_from("localhost").expect("name");
  let stream = tls_connector(pem).connect(name, tcp).await.expect("tls");
  let mut req = format!("wss://{addr}/mqtt").into_client_request().expect("request");
  decorate(&mut req, protocol, extra);
  client_async(req, stream).await
  }

/// (status, body) out of a WebSocket handshake refusal; panics on non-HTTP errors.
fn http_error(err: WsError) -> (u16, String)
  {
  match err
    {
    WsError::Http(response) =>
      {
      let status = response.status().as_u16();
      let body = response.body().as_ref().map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
      (status, body)
      }
    other => panic!("expected an HTTP refusal, got {other}"),
    }
  }

/// The subprotocol the server answered the upgrade with, if any.
fn protocol_of(response: &Response) -> Option<&str>
  {
  response.headers().get("sec-websocket-protocol").and_then(|value| value.to_str().ok())
  }

/// A WebSocket carrying the MQTT byte stream, with a reassembly buffer so
/// packets split across, or bundled into, single frames still parse.
struct Pipe<S>
  {
  ws: WebSocketStream<S>,
  buf: Vec<u8>,
  }

impl<S> Pipe<S>
where
  S: AsyncRead + AsyncWrite + Unpin,
  {
  fn new(ws: WebSocketStream<S>) -> Self
    {
    Self
      {
      ws,
      buf: Vec::new(),
      }
    }

  /// Send the raw MQTT bytes as one binary WebSocket frame.
  async fn send(&mut self, bytes: &[u8])
    {
    self.ws.send(Message::binary(bytes.to_vec())).await.expect("send");
    }

  /// Send a text frame, which the bridge must refuse.
  async fn text(&mut self, text: &str)
    {
    self.ws.send(Message::text(text.to_string())).await.expect("text");
    }

  /// The next whole MQTT packet; panics if the server closes instead.
  async fn packet(&mut self) -> (u8, Vec<u8>)
    {
    match self.take().await
      {
      Ok(packet) => packet,
      Err(frame) => panic!("closed {frame:?}"),
      }
    }

  /// The next whole MQTT packet, or `Err` with the close code if the
  /// server closed the bridge.
  async fn take(&mut self) -> Result<(u8, Vec<u8>), Option<CloseCode>>
    {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop
      {
      if let Some(pkt) = take_packet(&mut self.buf)
        {
        return Ok(pkt);
        }
      assert!(Instant::now() < deadline, "no mqtt packet");
      let message = match timeout(Duration::from_secs(8), self.ws.next()).await
        {
        Ok(Some(Ok(message))) => message,
        Ok(Some(Err(_))) | Ok(None) | Err(_) => return Err(None),
        };
      match message
        {
        Message::Binary(bytes) => self.buf.extend_from_slice(&bytes),
        Message::Ping(_) | Message::Pong(_) => {}
        Message::Close(frame) => return Err(frame.map(|frame| frame.code)),
        other => panic!("unexpected {other:?}"),
        }
      }
    }

  /// Read on until the server sends a close frame; its code comes back.
  async fn close_code(&mut self) -> u16
    {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop
      {
      assert!(Instant::now() < deadline, "no close");
      let message = timeout(Duration::from_secs(5), self.ws.next()).await.expect("time").expect("stream").expect("frame");
      match message
        {
        Message::Close(Some(frame)) => return u16::from(frame.code),
        Message::Ping(_) | Message::Pong(_) => {}
        other => panic!("unexpected {other:?}"),
        }
      }
    }
  }

/// Cut one whole MQTT packet (fixed header + varint length + body) out of
/// the buffer, or `None` while the bytes are still partial.
fn take_packet(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)>
  {
  if buf.is_empty()
    {
    return None;
    }
  let kind = buf[0];
  let (len, used) = varint_at(&buf[1..])?;
  let start = 1 + used;
  if buf.len() < start + len
    {
    return None;
    }
  let body = buf[start..start + len].to_vec();
  buf.drain(..start + len);
  Some((kind, body))
  }

/// An MQTT remaining-length varint at the start of `bytes`: (value, bytes used).
fn varint_at(bytes: &[u8]) -> Option<(usize, usize)>
  {
  let mut n = 0usize;
  let mut shift = 0;
  for (i, byte) in bytes.iter().take(4).enumerate()
    {
    n += ((byte & 0x7f) as usize) << shift;
    if byte & 0x80 == 0
      {
      return Some((n, i + 1));
      }
    shift += 7;
    }
  None
  }

/// A complete MQTT packet: fixed header, varint remaining length, body.
fn frame(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  out.extend(varint(body.len()));
  out.extend(body);
  out
  }

/// An MQTT remaining-length varint encoding of `n`.
fn varint(mut n: usize) -> Vec<u8>
  {
  let mut out = Vec::new();
  loop
    {
    let mut byte = (n % 128) as u8;
    n /= 128;
    if n > 0
      {
      byte |= 0x80;
      }
    out.push(byte);
    if n == 0
      {
      break;
      }
    }
  out
  }

/// An MQTT length-prefixed UTF-8 string field.
fn enc(text: &str) -> Vec<u8>
  {
  let bytes = text.as_bytes();
  let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
  out.extend(bytes);
  out
  }

/// An MQTT 3.1.1/5 CONNECT with a clean session and optional credentials.
fn connect_packet(v5: bool, id: &str, user: Option<&str>, pass: Option<&str>) -> Vec<u8>
  {
  let mut flags = 0x02u8;
  let mut payload = enc(id);
  if let Some(user) = user
    {
    flags |= 0x80;
    payload.extend(enc(user));
    }
  if let Some(pass) = pass
    {
    flags |= 0x40;
    payload.extend(enc(pass));
    }
  let mut body = enc("MQTT");
  body.push(if v5 { 5 } else { 4 });
  body.push(flags);
  body.extend(60u16.to_be_bytes());
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  frame(0x10, &body)
  }

/// A CONNECT with a will on `will_topic` (QoS 1, retain), authenticating as
/// `alice` — the vehicle-facing uplink announcement.
fn connect_will(id: &str, will_topic: &str, will_body: &str) -> Vec<u8>
  {
  let flags = 0x02 | 0x04 | 0x20 | 0x40 | 0x80;
  let mut body = enc("MQTT");
  body.push(4);
  body.push(flags);
  body.extend(60u16.to_be_bytes());
  body.extend(enc(id));
  body.extend(enc(will_topic));
  body.extend(enc(will_body));
  body.extend(enc("alice"));
  body.extend(enc(PASS));
  frame(0x10, &body)
  }

/// A SUBSCRIBE for one filter, packet id 1.
fn subscribe_packet(v5: bool, filter: &str) -> Vec<u8>
  {
  let mut body = 1u16.to_be_bytes().to_vec();
  if v5
    {
    body.push(0);
    }
  body.extend(enc(filter));
  body.push(0);
  frame(0x82, &body)
  }

/// A QoS 0 PUBLISH.
fn publish_packet(v5: bool, topic: &str, payload: &[u8]) -> Vec<u8>
  {
  let mut body = enc(topic);
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  frame(0x30, &body)
  }

/// The CONNACK return code out of a CONNACK body.
fn connack_code(body: &[u8]) -> u8
  {
  body.get(1).copied().unwrap_or(0xff)
  }

/// The first reason code out of a SUBACK body (protocol 3.1.1 or 5 layout).
fn suback_code(body: &[u8], v5: bool) -> u8
  {
  if !v5
    {
    return body.get(2).copied().unwrap_or(0xff);
    }
  if body.len() < 3
    {
    return 0xff;
    }
  let (len, used) = varint_at(&body[2..]).unwrap_or((0, 1));
  body.get(2 + used + len).copied().unwrap_or(0xff)
  }

/// The topic out of a PUBLISH body.
fn topic_of(body: &[u8]) -> String
  {
  if body.len() < 2
    {
    return String::new();
    }
  let n = u16::from_be_bytes([body[0], body[1]]) as usize;
  let end = 2 + n;
  if end > body.len()
    {
    return String::new();
    }
  String::from_utf8_lossy(&body[2..end]).into_owned()
  }

/// CONNECT as `alice` and return the CONNACK code.
async fn login<S>(pipe: &mut Pipe<S>, v5: bool, id: &str) -> u8
where
  S: AsyncRead + AsyncWrite + Unpin,
  {
  pipe.send(&connect_packet(v5, id, Some("alice"), Some(PASS))).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x20, "connack");
  connack_code(&body)
  }

/// Poll the live store until the metric `path` reads `value`.
async fn wait_metric(lab: &Lab, path: &str, value: &str)
  {
  let deadline = Instant::now() + Duration::from_secs(8);
  loop
    {
    let found = lab.server.handle.kernel().live().metric("alice", "CAR1", path).map(|entry| entry.value);
    if found.as_deref() == Some(value)
      {
      return;
      }
    assert!(Instant::now() < deadline, "metric {path} is {found:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// Wait for the first captured log line matching `pred`.
async fn wait_line(lines: &Arc<Mutex<Vec<String>>>, pred: impl Fn(&str) -> bool) -> String
  {
  let deadline = Instant::now() + Duration::from_secs(8);
  loop
    {
    if let Some(line) = lines.lock().expect("lines").iter().find(|line| pred(line)).cloned()
      {
      return line;
      }
    assert!(Instant::now() < deadline, "log line missing: {:?}", lines.lock().expect("lines"));
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// One end-to-end round trip: connect as `alice`, subscribe to her metric
/// tree, publish one metric, and wait until the live store holds it.
async fn round<S>(ws: WebSocketStream<S>, lab: &Lab, v5: bool, id: &str, path: &str, value: &str)
where
  S: AsyncRead + AsyncWrite + Unpin,
  {
  let mut pipe = Pipe::new(ws);
  assert_eq!(login(&mut pipe, v5, id).await, 0);
  pipe.send(&subscribe_packet(v5, "ovms/alice/CAR1/metric/#")).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x90, "suback");
  assert_eq!(suback_code(&body, v5), 0);
  pipe.send(&publish_packet(v5, &format!("ovms/alice/CAR1/metric/{path}"), value.as_bytes())).await;
  wait_metric(lab, path, value).await;
  }

#[tokio::test]
async fn mqtt_ws_v311_and_v5_connect_publish_subscribe()
  {
  let lab = boot("both", enable_https).await;
  let https = lab.https.expect("https");
  let (ws, response) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("http v3");
  assert_eq!(response.status().as_u16(), 101);
  assert_eq!(protocol_of(&response), Some("mqtt"));
  round(ws, &lab, false, "ws3", "v/b/a", "1").await;
  let (ws, response) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("http v5");
  assert_eq!(protocol_of(&response), Some("mqtt"));
  round(ws, &lab, true, "ws5", "v/b/b", "2").await;
  let (ws, response) = open_wss(https, &lab.pem, Some("mqtt"), &[]).await.expect("https v3");
  assert_eq!(response.status().as_u16(), 101);
  assert_eq!(protocol_of(&response), Some("mqtt"));
  round(ws, &lab, false, "wss3", "v/b/c", "3").await;
  let (ws, _) = open_wss(https, &lab.pem, Some("mqtt"), &[]).await.expect("https v5");
  round(ws, &lab, true, "wss5", "v/b/d", "4").await;
  let wss = wait_line(&lab.server.lines, |line| line.contains("/mqtt-wss") && line.contains(" connected ")).await;
  let ws = wait_line(&lab.server.lines, |line| line.contains("/mqtt-ws") && line.contains(" connected ") && !line.contains("/mqtt-wss")).await;
  assert!(wss.contains("/mqtt-wss"), "{wss}");
  assert!(ws.contains("/mqtt-ws") && !ws.contains("/mqtt-wss"), "{ws}");
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_packet_split_across_messages()
  {
  let lab = boot("split", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  let packet = connect_packet(false, "split", Some("alice"), Some(PASS));
  let mid = packet.len() / 2;
  pipe.send(&packet[..mid]).await;
  pipe.send(&packet[mid..]).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x20);
  assert_eq!(connack_code(&body), 0);
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_many_packets_in_one_message()
  {
  let lab = boot("many", |_| {}).await;
  let (reader, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("reader");
  let mut reader = Pipe::new(reader);
  assert_eq!(login(&mut reader, false, "reader").await, 0);
  reader.send(&subscribe_packet(false, "ovms/alice/CAR1/metric/#")).await;
  let (kind, body) = reader.packet().await;
  assert_eq!(kind, 0x90);
  assert_eq!(suback_code(&body, false), 0);
  let (writer, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("writer");
  let mut writer = Pipe::new(writer);
  assert_eq!(login(&mut writer, false, "writer").await, 0);
  let mut blob = publish_packet(false, "ovms/alice/CAR1/metric/v/b/one", b"1");
  blob.extend(publish_packet(false, "ovms/alice/CAR1/metric/v/b/two", b"2"));
  writer.send(&blob).await;
  let mut topics = Vec::new();
  while topics.len() < 2
    {
    let (kind, body) = reader.packet().await;
    if kind & 0xf0 == 0x30
      {
      topics.push(topic_of(&body));
      }
    }
  topics.sort();
  assert_eq!(topics, vec!["ovms/alice/CAR1/metric/v/b/one".to_string(), "ovms/alice/CAR1/metric/v/b/two".to_string()]);
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_requires_subprotocol()
  {
  let lab = boot("proto", |_| {}).await;
  let missing = open_ws(lab.http, None, &[]).await.expect_err("missing");
  let (status, body) = http_error(missing);
  assert_eq!(status, 400, "{body}");
  assert!(body.contains("validation"), "{body}");
  assert!(body.contains("mqtt"), "{body}");
  let other = open_ws(lab.http, Some("mqttv3.1"), &[]).await.expect_err("mqttv3.1");
  let (status, body) = http_error(other);
  assert_eq!(status, 400, "{body}");
  assert!(body.contains("validation"), "{body}");
  let (ws, response) = open_ws(lab.http, Some("mqttv3.1, mqtt"), &[]).await.expect("mqtt also offered");
  assert_eq!(response.status().as_u16(), 101);
  assert_eq!(protocol_of(&response), Some("mqtt"));
  drop(ws);
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_text_frame_closes()
  {
  let lab = boot("text", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  pipe.text("hello").await;
  assert_eq!(pipe.close_code().await, u16::from(CloseCode::Unsupported));
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_oversize_message_closes_1009()
  {
  let lab = boot("over", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  pipe.send(&vec![0u8; MAX_MESSAGE + 1]).await;
  assert_eq!(pipe.close_code().await, u16::from(CloseCode::Size));
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_forwarded_for_only_from_trusted_proxy()
  {
  let lab = boot("xff", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[("X-Forwarded-For", "203.0.113.9")]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  assert_eq!(login(&mut pipe, false, "xff").await, 0);
  let line = wait_line(&lab.server.lines, |line| line.contains("/mqtt-ws") && line.contains(" connected ")).await;
  assert!(line.contains("@127.0.0.1:"), "{line}");
  assert!(!line.contains("203.0.113.9"), "{line}");
  let blob = lab.server.lines.lock().expect("lines").join("\n");
  assert!(!blob.contains("203.0.113.9"), "spoofed address was recorded");
  drop(pipe);
  finish(lab).await;

  let trusted = boot("xff-trust", |config| config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()]).await;
  let (ws, _) = open_ws(trusted.http, Some("mqtt"), &[("X-Forwarded-For", "203.0.113.9")]).await.expect("trusted");
  let mut pipe = Pipe::new(ws);
  assert_eq!(login(&mut pipe, false, "xff2").await, 0);
  let line = wait_line(&trusted.server.lines, |line| line.contains("/mqtt-ws") && line.contains(" connected ")).await;
  assert!(line.contains("203.0.113.9"), "{line}");
  assert!(line.contains("/mqtt-ws"), "{line}");
  drop(pipe);
  finish(trusted).await;
  }

#[tokio::test]
async fn mqtt_ws_no_cookie_auth()
  {
  let lab = boot("cookie", |_| {}).await;
  let secret = lab.server.handle.auth().open_session(&lab.alice, "127.0.0.1", "mqtt-ws-tests").await.expect("session");
  let cookie = format!("{COOKIE}={}", secret.expose());
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[("Cookie", cookie.as_str())]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  pipe.send(&connect_packet(false, "cookie", Some("alice"), None)).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x20);
  assert_eq!(connack_code(&body), 0x04);
  finish(lab).await;
  }

#[tokio::test]
async fn limit_mqtt_connections_includes_ws()
  {
  let lab = boot("cap", |config|
    {
    config.limits.mqtt_connections = 2;
    config.mqtt.listen = "127.0.0.1:0".to_string();
    config.mqtt.tls_listen = "127.0.0.1:0".to_string();
    }).await;
  let mqtt = lab.mqtt.expect("mqtt");
  let mqtt_tls = lab.mqtt_tls.expect("mqtt tls");
  let held_tcp = TcpStream::connect(mqtt).await.expect("tcp");
  let held_tls = TcpStream::connect(mqtt_tls).await.expect("tls");
  tokio::time::sleep(Duration::from_millis(50)).await;
  let refused = open_ws(lab.http, Some("mqtt"), &[]).await.expect_err("capped");
  let (status, body) = http_error(refused);
  assert_eq!(status, 503, "{body}");
  assert!(body.contains("unavailable"), "{body}");
  drop(held_tcp);
  drop(held_tls);
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_acl_same_as_tcp()
  {
  let lab = boot("acl", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  assert_eq!(login(&mut pipe, false, "acl").await, 0);
  pipe.send(&subscribe_packet(false, "ovms/bob/#")).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x90);
  assert_eq!(suback_code(&body, false), 0x80);
  pipe.send(&publish_packet(false, "ovms/bob/CAR2/metric/v/b/soc", b"9")).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(lab.server.handle.kernel().live().metric("bob", "CAR2", "v/b/soc").is_none());
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_uplink_by_will()
  {
  let lab = boot("uplink", |_| {}).await;
  let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
  let mut pipe = Pipe::new(ws);
  pipe.send(&connect_will("mod-ws", "ovms/alice/CAR1/metric/s/v3/connected", "no")).await;
  let (kind, body) = pipe.packet().await;
  assert_eq!(kind, 0x20);
  assert_eq!(connack_code(&body), 0);
  let deadline = Instant::now() + Duration::from_secs(8);
  loop
    {
    if lab.server.handle.kernel().hubs().active("alice", "CAR1") == UplinkKind::Mqtt
      {
      break;
      }
    assert!(Instant::now() < deadline, "not an mqtt uplink");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  finish(lab).await;
  }

const MQTT_PACKET: usize = 256 * 1024;

/// A QoS 0 PUBLISH whose payload is sized so the whole packet hits a target length.
fn publish_sized(v5: bool, topic: &str, payload: &[u8]) -> Vec<u8>
  {
  let mut body = enc(topic);
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  frame(0x30, &body)
  }

/// Read a CONNACK off a raw TCP MQTT stream and return its code.
async fn tcp_connack(stream: &mut TcpStream) -> u8
  {
  let mut kind = [0u8; 1];
  timeout(Duration::from_secs(3), stream.read_exact(&mut kind)).await.expect("time").expect("kind");
  assert_eq!(kind[0], 0x20);
  let mut value = 0usize;
  let mut shift = 0;
  for _ in 0..4
    {
    let mut byte = [0u8; 1];
    stream.read_exact(&mut byte).await.expect("varint");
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
    stream.read_exact(&mut body).await.expect("body");
    }
  connack_code(&body)
  }

/// True when a raw TCP connection is closed (EOF or error) rather than held.
async fn tcp_refused(addr: SocketAddr) -> bool
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let mut buf = [0u8; 8];
  matches!(timeout(Duration::from_secs(2), stream.read(&mut buf)).await, Ok(Ok(0)) | Ok(Err(_)))
  }

/// Assert a connection is still open (a peek times out rather than EOFs).
async fn tcp_open(stream: &TcpStream)
  {
  let mut buf = [0u8; 1];
  let result = timeout(Duration::from_millis(200), stream.peek(&mut buf)).await;
  assert!(result.is_err(), "connection closed: {result:?}");
  }

/// Open the real MQTT listener for the limit tests that compare `/mqtt`
/// against the TCP listener's own caps.
fn mqtt_listen(config: &mut Config)
  {
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.limits.pre_auth_per_listener = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  }

#[tokio::test]
async fn limit_mqtt_packet_256k()
  {
  let lab = boot("packet", |_| {}).await;
  let topic = "ovms/alice/n";
  for v5 in [false, true]
    {
    let (ws, _) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("upgrade");
    let mut pipe = Pipe::new(ws);
    assert_eq!(login(&mut pipe, v5, &format!("ws{v5}")).await, 0);
    let overhead = enc(topic).len() + usize::from(v5);
    pipe.send(&publish_sized(v5, topic, &vec![b'x'; MQTT_PACKET - overhead])).await;
    pipe.send(&[0xc0, 0x00]).await;
    match pipe.take().await
      {
      Ok((0xd0, _)) => {}
      other => panic!("v5={v5} just under on /mqtt: {other:?}"),
      }
    let mut over = vec![0x30u8];
    over.extend(varint(MQTT_PACKET + 1));
    pipe.send(&over).await;
    match pipe.take().await
      {
      Ok((0xe0, body)) if v5 => assert!(body.first() == Some(&0x95), "v5 {body:02x?}"),
      Err(_) if !v5 => {}
      other => panic!("v5={v5} just over on /mqtt: {other:?}"),
      }
    }
  finish(lab).await;
  }

#[tokio::test]
async fn limit_mqtt_preauth_512()
  {
  assert_eq!(Config::default().limits.pre_auth_per_listener, 512);
  let lab = boot("preauth", |config|
    {
    mqtt_listen(config);
    config.limits.pre_auth_per_listener = 1;
    }).await;
  let addr = lab.mqtt.expect("mqtt");
  let mut held = TcpStream::connect(addr).await.expect("held");
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(tcp_refused(addr).await, "the second half-open connection was accepted");
  held.write_all(&connect_packet(true, "held", Some("alice"), Some(PASS))).await.expect("connect");
  assert_eq!(tcp_connack(&mut held).await, 0);
  let mut next = TcpStream::connect(addr).await.expect("next");
  next.write_all(&connect_packet(true, "next", Some("alice"), Some(PASS))).await.expect("connect");
  assert_eq!(tcp_connack(&mut next).await, 0, "CONNACK did not release the pre-auth slot");
  drop(held);
  drop(next);
  finish(lab).await;
  }

#[tokio::test]
async fn limit_mqtt_per_address_64_and_20_per_s()
  {
  let defaults = Config::default();
  assert_eq!(defaults.limits.per_address_connections, 64);
  assert_eq!(defaults.limits.per_address_per_second, 20);
  let lab = boot("addr-cap", |config|
    {
    mqtt_listen(config);
    config.limits.per_address_connections = 1;
    }).await;
  let addr = lab.mqtt.expect("mqtt");
  let held = TcpStream::connect(addr).await.expect("held");
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(tcp_refused(addr).await, "a second connection from the same address was accepted");
  drop(held);
  let mut next = TcpStream::connect(addr).await.expect("after cap");
  next.write_all(&connect_packet(true, "after-cap", Some("alice"), Some(PASS))).await.expect("connect");
  assert_eq!(tcp_connack(&mut next).await, 0, "dropping the held connection did not release the per-address cap");
  drop(next);
  finish(lab).await;

  let lab = boot("addr-rate", |config|
    {
    mqtt_listen(config);
    config.limits.per_address_per_second = 1;
    }).await;
  let addr = lab.mqtt.expect("mqtt");
  let held = TcpStream::connect(addr).await.expect("held");
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(tcp_refused(addr).await, "a second new connection in the same second was accepted");
  drop(held);
  assert!(tcp_refused(addr).await, "the per-second cap released as soon as the socket closed");
  tokio::time::sleep(Duration::from_millis(1100)).await;
  let mut next = TcpStream::connect(addr).await.expect("after rate");
  next.write_all(&connect_packet(true, "after-rate", Some("alice"), Some(PASS))).await.expect("connect");
  assert_eq!(tcp_connack(&mut next).await, 0, "a new second did not allow another connection");
  drop(next);
  finish(lab).await;

  let lab = boot("addr-exempt", |config|
    {
    mqtt_listen(config);
    config.limits.per_address_connections = 1;
    config.limits.per_address_per_second = 0;
    config.limits.exempt_cidrs = vec!["127.0.0.1/32".to_string()];
    }).await;
  let addr = lab.mqtt.expect("mqtt");
  let first = TcpStream::connect(addr).await.expect("first");
  let second = TcpStream::connect(addr).await.expect("second");
  tokio::time::sleep(Duration::from_millis(40)).await;
  tcp_open(&first).await;
  tcp_open(&second).await;
  drop(first);
  drop(second);
  finish(lab).await;
  }

#[tokio::test]
async fn mqtt_ws_not_counted_in_ws_connections()
  {
  let lab = boot("ws-cap", |config|
    {
    config.limits.ws_connections = 0;
    config.limits.mqtt_connections = 4;
    }).await;
  let (ws, response) = open_ws(lab.http, Some("mqtt"), &[]).await.expect("/mqtt must not use the WebSocket cap");
  assert_eq!(response.status().as_u16(), 101);
  drop(ws);
  finish(lab).await;
  }
