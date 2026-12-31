// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Loopback broker, hand-rolled MQTT 3.1.1 and 5, and a small lab.

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::sync::OnceLock;
use std::time::Duration;

use argon2::
  {
  Algorithm,
  Argon2,
  Params,
  PasswordHasher,
  Version,
  };
use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  MEMORY_KIB,
  PARALLELISM,
  TIME_COST,
  };
use ovms_core::
  {
  Core,
  CoreLimits,
  };
use ovms_mqtt::
  {
  Broker,
  Limits,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  KeyFormat,
  NewApiKey,
  NewUser,
  NewVehicle,
  };
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;

pub const PASS: &str = "correct-horse";

/// The Argon2 arena pool the whole test process may retain: one 19 MiB
/// buffer per hashing permit (SPEC §9.2), bounded by the largest permit
/// count the labs declare (`wide()` uses 4). The RSS-growth tests add this
/// on top of their scenario budget, because the pool is fixed by design
/// (review 1, R1-3) and warm buffers are reused, not re-allocated.
pub const ARENA_SLACK_KIB: usize = 4 * ovms_auth::ARENA_BLOCK_KIB;

/// How often a memory test repeats its scenario before it fails.
pub const RSS_TRIES: usize = 5;

/// The CONNACK code of a bad username or password, per protocol version.
pub fn code_bad(v5: bool) -> u8
  {
  if v5 { 0x86 } else { 0x04 }
  }

/// The CONNACK code of server-unavailable, per protocol version.
pub fn code_down(v5: bool) -> u8
  {
  if v5 { 0x88 } else { 0x03 }
  }

/// The CONNACK code of an unacceptable client id, per protocol version.
pub fn code_id(v5: bool) -> u8
  {
  if v5 { 0x85 } else { 0x02 }
  }

/// The SUBACK code of a refused subscribe, per protocol version.
pub fn code_sub(v5: bool) -> u8
  {
  if v5 { 0x87 } else { 0x80 }
  }

/// Wide auth limits, so no test is throttled unless it says so.
pub fn wide() -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 8,
      wait: Duration::from_secs(30),
      },
    login: LoginLimits
      {
      failures_per_minute: 1_000,
      per_ip_per_minute: 1_000,
      ..Default::default()
      },
    ..Default::default()
    }
  }

/// The test lab: store, kernel, auth service, broker, and the two accounts
/// alice (CAR1) and bob (CAR2) in a temp directory.
pub struct Lab
  {
  pub auth: Auth,
  pub core: Core,
  pub store: CoreStore,
  pub broker: Broker,
  dir: PathBuf,
  pub alice: i64,
  }

impl Drop for Lab
  {
  /// Remove the temp directory (the store files with it).
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

impl Lab
  {
  /// A lab with the given auth limits and standard broker limits.
  pub async fn open(auth: AuthLimits) -> Self
    {
    Self::open_both(auth, Limits::from_config(64, 30, 60)).await
    }

  /// A lab with both limit sets (the broker-limit tests).
  pub async fn open_both(auth_limits: AuthLimits, broker_limits: Limits) -> Self
    {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ovms-mqtt-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp");
    let url = format!("sqlite:{}", dir.join("core.db").display());
    let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
    let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
    let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), auth_limits).await.expect("auth");
    let hash = password_hash();
    let alice = core.registry().create_user(&NewUser
      {
      username: "alice".to_string(),
      email: None,
      email_verified: false,
      password_hash: Some(hash.clone()),
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("alice");
    let bob = core.registry().create_user(&NewUser
      {
      username: "bob".to_string(),
      email: None,
      email_verified: false,
      password_hash: Some(hash),
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("bob");
    seal_vehicle(&auth, &core, "CAR1", alice.id).await;
    seal_vehicle(&auth, &core, "CAR2", bob.id).await;
    let broker = Broker::open(core.clone(), auth.clone(), broker_limits).await.expect("broker");
    Self
      {
      auth,
      core,
      store,
      broker,
      dir,
      alice: alice.id,
      }
    }

  /// Bind the broker on a fresh loopback port.
  pub async fn listen(&self) -> SocketAddr
    {
    self.broker.listen_tcp().await.expect("listen")
    }

  /// How many broker log lines contain `needle`.
  pub fn count(&self, needle: &str) -> usize
    {
    self.broker.lines().iter().filter(|line| line.contains(needle)).count()
    }
  }

/// Create a vehicle with the sealed test password, owned by `owner`.
async fn seal_vehicle(auth: &Auth, core: &Core, id: &str, owner: i64)
  {
  let (nonce, cipher) = auth.seal_vehicle_password(id, "vehicle-secret").expect("seal");
  core.registry().create_vehicle(&NewVehicle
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

/// The Argon2id hash of `PASS`, computed once for the process.
fn password_hash() -> String
  {
  static HASH: OnceLock<String> = OnceLock::new();
  HASH.get_or_init(||
    {
    let params = Params::new(MEMORY_KIB, TIME_COST, PARALLELISM, None).expect("params");
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let salt = argon2::password_hash::SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    argon.hash_password(PASS.as_bytes(), &salt).expect("hash").to_string()
    }).clone()
  }

/// A throwaway CA and leaf certificate for the TLS listener tests.
pub struct DevCa
  {
  pub chain: String,
  pub key: String,
  pub ca: String,
  }

/// Generate the dev CA (localhost leaf signed by an unconstrained CA).
pub fn dev_ca() -> DevCa
  {
  use rcgen::
    {
    BasicConstraints,
    CertificateParams,
    DnType,
    IsCa,
    Issuer,
    KeyPair,
    };
  let ca_key = KeyPair::generate().expect("ca key");
  let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
  ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
  ca_params.distinguished_name.push(DnType::CommonName, "ovms-dev-ca");
  let ca_cert = ca_params.self_signed(&ca_key).expect("ca");
  let ca = ca_cert.pem();
  let issuer = Issuer::new(ca_params, ca_key);
  let leaf_key = KeyPair::generate().expect("leaf key");
  let mut leaf = CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]).expect("leaf");
  leaf.distinguished_name.push(DnType::CommonName, "localhost");
  let leaf_cert = leaf.signed_by(&leaf_key, &issuer).expect("sign");
  DevCa
    {
    chain: format!("{}{}", leaf_cert.pem(), ca),
    key: leaf_key.serialize_pem(),
    ca,
    }
  }

/// What a read produced: a packet, a closed connection, or a timeout.
#[derive(Debug)]
pub enum Got
  {
  Packet(u8, Vec<u8>),
  Closed,
  Wait,
  }

/// The plaintext or TLS socket a client talks over.
enum Sock
  {
  Plain(TcpStream),
  Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
  }

/// A hand-rolled MQTT client: connects, sends packets, and decodes what
/// comes back. `code` is the CONNACK reason.
pub struct Client
  {
  sock: Sock,
  v5: bool,
  pub code: u8,
  pid: u16,
  }

impl Client
  {
  /// Dial, CONNECT with the given credentials, and store the CONNACK code.
  pub async fn login(addr: SocketAddr, v5: bool, id: &str, user: Option<&str>, pass: Option<&str>) -> Self
    {
    let stream = dial(addr).await;
    let mut client = Self
      {
      sock: Sock::Plain(stream),
      v5,
      code: 0xff,
      pid: 1,
      };
    client.handshake(id, user, pass).await;
    client
    }

  /// A client over an existing plaintext socket (a socket the test made
  /// itself, e.g. with a small receive buffer).
  pub async fn from_plain(stream: TcpStream, v5: bool, id: &str, user: Option<&str>, pass: Option<&str>) -> Self
    {
    let mut client = Self
      {
      sock: Sock::Plain(stream),
      v5,
      code: 0xff,
      pid: 1,
      };
    client.handshake(id, user, pass).await;
    client
    }

  /// Dial, TLS-connect with the CA pinned, then CONNECT.
  pub async fn login_tls(addr: SocketAddr, ca_pem: &str, v5: bool, id: &str, user: &str, pass: &str) -> Self
    {
    let stream = dial(addr).await;
    let connector = tls_connector(ca_pem);
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("name");
    let tls = connector.connect(name, stream).await.expect("tls");
    let mut client = Self
      {
      sock: Sock::Tls(Box::new(tls)),
      v5,
      code: 0xff,
      pid: 1,
      };
    client.handshake(id, Some(user), Some(pass)).await;
    client
    }

  /// Send the CONNECT and wait for the CONNACK, storing its code.
  async fn handshake(&mut self, id: &str, user: Option<&str>, pass: Option<&str>)
    {
    let packet = connect_packet(self.v5, id, user, pass);
    self.write(&packet).await;
    match self.within(Duration::from_secs(60)).await
      {
      Got::Packet(0x20, body) if body.len() >= 2 => self.code = body[1],
      other => panic!("connack for {id}: {}", describe(&other)),
      }
    }

  /// Subscribe at QoS 0 and return the SUBACK code.
  pub async fn subscribe(&mut self, filter: &str) -> u8
    {
    self.subscribe_qos(filter, 0).await
    }

  /// Subscribe at a chosen QoS and return the SUBACK code.
  pub async fn subscribe_qos(&mut self, filter: &str, qos: u8) -> u8
    {
    let pid = self.pid;
    self.pid = self.pid.wrapping_add(1).max(1);
    let packet = subscribe_packet_qos(self.v5, pid, filter, qos);
    self.write(&packet).await;
    match self.within(Duration::from_secs(5)).await
      {
      Got::Packet(0x90, body) => suback_code(&body, self.v5),
      other => panic!("suback {filter}: {}", describe(&other)),
      }
    }

  /// A QoS 0, non-retained publish.
  pub async fn publish(&mut self, topic: &str, payload: &[u8])
    {
    self.publish_at(topic, payload, false).await;
    }

  /// A QoS 0 publish with the retain flag chosen.
  pub async fn publish_at(&mut self, topic: &str, payload: &[u8], retain: bool)
    {
    let packet = publish_packet(self.v5, topic, payload, retain);
    self.write(&packet).await;
    }

  /// MQTT 5 publish carrying one user property of `bytes` length.
  pub async fn publish_user_property(&mut self, topic: &str, payload: &[u8], bytes: usize)
    {
    let packet = publish_with_user_property(topic, payload, bytes);
    self.write(&packet).await;
    }

  /// Send an UNSUBSCRIBE and wait out the UNSUBACK.
  pub async fn unsubscribe(&mut self, filter: &str)
    {
    let pid = self.pid;
    self.pid = self.pid.wrapping_add(1).max(1);
    let mut body = pid.to_be_bytes().to_vec();
    if self.v5
      {
      body.push(0);
      }
    body.extend(enc(filter));
    self.write(&frame(0xA2, &body)).await;
    let _ = self.within(Duration::from_secs(5)).await;
    }

  /// A QoS 1 publish; the caller reads the PUBACK itself when it cares.
  pub async fn publish_qos1(&mut self, topic: &str, payload: &[u8])
    {
    let pid = self.pid;
    self.pid = self.pid.wrapping_add(1).max(1);
    let mut body = enc(topic);
    body.extend(pid.to_be_bytes());
    if self.v5
      {
      body.push(0);
      }
    body.extend(payload);
    self.write(&frame(0x32, &body)).await;
    }

  /// CONNECT with a will, 60 s keepalive.
  pub async fn login_will(addr: SocketAddr, v5: bool, id: &str, user: &str, pass: &str, will_topic: &str, will_body: &str) -> Self
    {
    self::Client::login_will_keep(addr, v5, id, user, pass, will_topic, will_body, 60).await
    }

  /// CONNECT with a will and a chosen keepalive.
  #[allow(clippy::too_many_arguments)]
  pub async fn login_will_keep(addr: SocketAddr, v5: bool, id: &str, user: &str, pass: &str, will_topic: &str, will_body: &str, keep: u16) -> Self
    {
    let stream = dial(addr).await;
    let mut client = Self
      {
      sock: Sock::Plain(stream),
      v5,
      code: 0xff,
      pid: 1,
      };
    let packet = connect_will_keep(v5, id, user, pass, will_topic, will_body, keep);
    client.write(&packet).await;
    match client.within(Duration::from_secs(60)).await
      {
      Got::Packet(0x20, body) if body.len() >= 2 => client.code = body[1],
      other => panic!("connack for {id}: {}", describe(&other)),
      }
    client
    }

  /// The next PUBLISH within `limit`, skipping any other packet.
  pub async fn next_publish(&mut self, limit: Duration) -> Option<Incoming>
    {
    let deadline = tokio::time::Instant::now() + limit;
    loop
      {
      let left = deadline.saturating_duration_since(tokio::time::Instant::now());
      if left.is_zero()
        {
        return None;
        }
      match self.within(left).await
        {
        Got::Packet(kind, body) if kind & 0xf0 == 0x30 => return decode_publish(self.v5, kind, &body),
        Got::Packet(_, _) => continue,
        _ => return None,
        }
      }
    }

  /// Send a clean DISCONNECT (v5 carries reason 0).
  pub async fn disconnect(&mut self)
    {
    if self.v5
      {
      self.write(&[0xe0, 0x01, 0x00]).await;
      }
    else
      {
      self.write(&[0xe0, 0x00]).await;
      }
    }

  /// The raw plaintext socket, for the half-open tests.
  pub fn plain(&mut self) -> &mut TcpStream
    {
    match &mut self.sock
      {
      Sock::Plain(stream) => stream,
      Sock::Tls(_) => panic!("expected a plaintext client"),
      }
    }

  /// PINGREQ and whether the PINGRESP came back.
  pub async fn ping(&mut self) -> bool
    {
    self.write(&[0xc0, 0x00]).await;
    matches!(self.within(Duration::from_secs(3)).await, Got::Packet(0xd0, _))
    }

  /// Write raw bytes to the socket.
  pub async fn push(&mut self, bytes: &[u8])
    {
    self.write(bytes).await;
    }

  /// One SUBSCRIBE carrying many filters, and the SUBACK codes.
  pub async fn subscribe_many(&mut self, filters: &[String]) -> Vec<u8>
    {
    let pid = self.pid;
    self.pid = self.pid.wrapping_add(1).max(1);
    let mut body = pid.to_be_bytes().to_vec();
    if self.v5
      {
      body.push(0);
      }
    for filter in filters
      {
      body.extend(enc(filter));
      body.push(0);
      }
    self.write(&frame(0x82, &body)).await;
    match self.within(Duration::from_secs(5)).await
      {
      Got::Packet(0x90, body) => suback_codes(&body, self.v5),
      other => panic!("suback: {}", describe(&other)),
      }
    }

  /// Write a hand-built CONNECT and return the CONNACK body.
  pub async fn connected(addr: SocketAddr, v5: bool, id: &str, packet: &[u8]) -> (Self, Vec<u8>)
    {
    let stream = dial(addr).await;
    let mut client = Self
      {
      sock: Sock::Plain(stream),
      v5,
      code: 0xff,
      pid: 1,
      };
    client.write(packet).await;
    let body = match client.within(Duration::from_secs(60)).await
      {
      Got::Packet(0x20, body) if body.len() >= 2 =>
        {
        client.code = body[1];
        body
        }
      other => panic!("connack for {id}: {}", describe(&other)),
      };
    (client, body)
    }

  /// The next packet whatever it is, as a `Got`.
  pub async fn within(&mut self, limit: Duration) -> Got
    {
    match tokio::time::timeout(limit, self.read_packet()).await
      {
      Ok(Ok(Some((kind, body)))) => Got::Packet(kind, body),
      Ok(Ok(None)) => Got::Closed,
      Ok(Err(_)) => Got::Closed,
      Err(_) => Got::Wait,
      }
    }

  /// The topic of the next publish within `limit`.
  pub async fn topic_within(&mut self, limit: Duration) -> Option<String>
    {
    self.next_publish(limit).await.map(|message| message.topic)
    }

  /// The payload of the first publish on `topic` within `limit`.
  pub async fn topic_payload_within(&mut self, limit: Duration, topic: &str) -> Option<Vec<u8>>
    {
    let deadline = tokio::time::Instant::now() + limit;
    loop
      {
      let left = deadline.saturating_duration_since(tokio::time::Instant::now());
      if left.is_zero()
        {
        return None;
        }
      match self.next_publish(left).await
        {
        Some(message) if message.topic == topic => return Some(message.payload),
        Some(_) => continue,
        None => return None,
        }
      }
    }

  /// Write bytes on this client's socket; a failed write fails the test.
  async fn write(&mut self, bytes: &[u8])
    {
    let result = match &mut self.sock
      {
      Sock::Plain(stream) => stream.write_all(bytes).await,
      Sock::Tls(stream) => stream.write_all(bytes).await,
      };
    result.expect("write");
    }

  /// Read exactly `buf.len()` bytes.
  async fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()>
    {
    match &mut self.sock
      {
      Sock::Plain(stream) => stream.read_exact(buf).await.map(|_| ()),
      Sock::Tls(stream) => stream.read_exact(buf).await.map(|_| ()),
      }
    }

  /// Read one full packet: header byte, varint length, body. `Ok(None)`
  /// for a clean close.
  async fn read_packet(&mut self) -> io::Result<Option<(u8, Vec<u8>)>>
    {
    let mut hdr = [0u8; 1];
    if let Err(err) = self.read_exact(&mut hdr).await
      {
      if closed(&err)
        {
        return Ok(None);
        }
      return Err(err);
      }
    let len = read_varint(self).await?;
    let mut body = vec![0u8; len];
    if len > 0
      {
      self.read_exact(&mut body).await?;
      }
    Ok(Some((hdr[0], body)))
    }
  }

/// Whether an I/O error means the peer closed.
fn closed(err: &io::Error) -> bool
  {
  matches!(err.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe)
  }

/// The remaining-length varint of an incoming packet.
async fn read_varint(client: &mut Client) -> io::Result<usize>
  {
  let mut value = 0usize;
  let mut shift = 0;
  for _ in 0..4
    {
    let mut byte = [0u8; 1];
    client.read_exact(&mut byte).await?;
    value += ((byte[0] & 0x7f) as usize) << shift;
    if byte[0] & 0x80 == 0
      {
      return Ok(value);
      }
    shift += 7;
    }
  Err(io::Error::new(io::ErrorKind::InvalidData, "varint"))
  }

/// A `Got` as an assertion message.
pub fn describe(got: &Got) -> String
  {
  match got
    {
    Got::Packet(kind, body) => format!("packet {kind:#x} {body:02x?}"),
    Got::Closed => "closed".to_string(),
    Got::Wait => "timeout".to_string(),
    }
  }

/// Connect with retries (the listener may still be starting), nodelay on.
pub async fn dial(addr: SocketAddr) -> TcpStream
  {
  let mut last = String::new();
  for _ in 0..50
    {
    match TcpStream::connect(addr).await
      {
      Ok(stream) =>
        {
        stream.set_nodelay(true).expect("nodelay");
        return stream;
        }
      Err(err) =>
        {
        last = err.to_string();
        tokio::time::sleep(Duration::from_millis(20)).await;
        }
      }
    }
  panic!("dial {addr}: {last}");
  }

/// A CONNECT packet, 60 s keepalive, clean session, with the given
/// credentials.
pub fn connect_packet(v5: bool, id: &str, user: Option<&str>, pass: Option<&str>) -> Vec<u8>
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

/// A raw SUBSCRIBE packet.
fn subscribe_packet_qos(v5: bool, pid: u16, filter: &str, qos: u8) -> Vec<u8>
  {
  let mut body = pid.to_be_bytes().to_vec();
  if v5
    {
    body.push(0);
    }
  body.extend(enc(filter));
  body.push(qos);
  frame(0x82, &body)
  }

/// A raw QoS 0 PUBLISH packet with the retain flag chosen.
fn publish_packet(v5: bool, topic: &str, payload: &[u8], retain: bool) -> Vec<u8>
  {
  let mut body = enc(topic);
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  let kind = 0x30 | u8::from(retain);
  frame(kind, &body)
  }

/// A QoS 0 PUBLISH carrying user properties totalling `bytes`.
fn publish_with_user_property(topic: &str, payload: &[u8], bytes: usize) -> Vec<u8>
  {
  // An MQTT string is at most 65,535 bytes, so one property cannot carry the
  // whole weight. Several do, and the queue counts all of them.
  let mut properties = Vec::new();
  let mut left = bytes;
  let mut index = 0u32;
  while left > 0
    {
    let take = left.min(60_000);
    properties.push(0x26);
    properties.extend(enc(&format!("k{index}")));
    properties.extend(enc(&"v".repeat(take)));
    left -= take;
    index += 1;
    }
  let mut body = enc(topic);
  body.extend(varint(properties.len()));
  body.extend(properties);
  body.extend(payload);
  frame(0x30, &body)
  }

/// A CONNECT packet with a will and a chosen keepalive.
pub fn connect_will_keep(v5: bool, id: &str, user: &str, pass: &str, will_topic: &str, will_body: &str, keep: u16) -> Vec<u8>
  {
  let flags = 0x02 | 0x04 | 0x20 | 0x40 | 0x80;
  let mut body = enc("MQTT");
  body.push(if v5 { 5 } else { 4 });
  body.push(flags);
  body.extend(keep.to_be_bytes());
  if v5
    {
    body.push(0);
    }
  body.extend(enc(id));
  if v5
    {
    body.push(0);
    }
  body.extend(enc(will_topic));
  body.extend(enc(will_body));
  body.extend(enc(user));
  body.extend(enc(pass));
  frame(0x10, &body)
  }

/// A decoded PUBLISH the test client received.
pub struct Incoming
  {
  pub retain: bool,
  pub topic: String,
  pub payload: Vec<u8>,
  }

/// Decode a PUBLISH body into topic and payload, QoS and v5 properties
/// stepped over.
fn decode_publish(v5: bool, header: u8, body: &[u8]) -> Option<Incoming>
  {
  if body.len() < 2
    {
    return None;
    }
  let tlen = u16::from_be_bytes([body[0], body[1]]) as usize;
  if body.len() < 2 + tlen
    {
    return None;
    }
  let topic = String::from_utf8_lossy(&body[2..2 + tlen]).into_owned();
  let mut index = 2 + tlen;
  let qos = (header >> 1) & 0x03;
  if qos > 0
    {
    index += 2;
    }
  if v5
    {
    let (len, used) = take_varint(&body[index..]);
    index += used + len;
    }
  if index > body.len()
    {
    return None;
    }
  Some(Incoming
    {
    retain: header & 0x01 == 1,
    topic,
    payload: body[index..].to_vec(),
    })
  }

/// A full packet: fixed header, varint length, body.
fn frame(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  out.extend(varint(body.len()));
  out.extend(body);
  out
  }

/// An MQTT string: 2-byte length prefix plus UTF-8 bytes.
fn enc(text: &str) -> Vec<u8>
  {
  let bytes = text.as_bytes();
  let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
  out.extend(bytes);
  out
  }

/// An MQTT remaining-length varint.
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

/// The first code of a SUBACK body.
fn suback_code(body: &[u8], v5: bool) -> u8
  {
  suback_codes(body, v5).first().copied().unwrap_or(0xff)
  }

/// All codes of a SUBACK body, v3 or v5 shape.
fn suback_codes(body: &[u8], v5: bool) -> Vec<u8>
  {
  if !v5
    {
    return body.get(2..).unwrap_or_default().to_vec();
    }
  if body.len() < 3
    {
    return Vec::new();
    }
  let (len, used) = take_varint(&body[2..]);
  body.get(2 + used + len..).unwrap_or_default().to_vec()
  }

/// The varint at the start of `bytes`: `(value, bytes consumed)`.
fn take_varint(bytes: &[u8]) -> (usize, usize)
  {
  let mut n = 0usize;
  let mut shift = 0;
  for (i, byte) in bytes.iter().take(4).enumerate()
    {
    n += ((byte & 0x7f) as usize) << shift;
    if byte & 0x80 == 0
      {
      return (n, i + 1);
      }
    shift += 7;
    }
  (0, 1)
  }

/// A TLS client connector trusting the given CA.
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

/// SHA-256, as raw bytes, for API-key hashes.
pub fn sha256(bytes: &[u8]) -> Vec<u8>
  {
  use sha2::Digest;
  sha2::Sha256::digest(bytes).to_vec()
  }

/// A subscriber that does not read stops the broker's write once this window fills.
pub fn connect_small(addr: SocketAddr) -> TcpStream
  {
  #[cfg(not(unix))]
    {
    let std_stream = std::net::TcpStream::connect(addr).expect("connect");
    std_stream.set_nonblocking(true).expect("nonblocking");
    tokio::net::TcpStream::from_std(std_stream).expect("tokio")
    }
  #[cfg(unix)]
    {
    use std::os::unix::io::FromRawFd;
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    assert!(fd >= 0, "socket {}", std::io::Error::last_os_error());
    let size: libc::c_int = 2048;
    let rc = unsafe
      {
      libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, &size as *const libc::c_int as *const libc::c_void, std::mem::size_of_val(&size) as libc::socklen_t)
      };
    assert_eq!(rc, 0, "recv buffer {}", std::io::Error::last_os_error());
    let std::net::SocketAddr::V4(v4) = addr
    else
      {
      panic!("mqtt test listen is ipv4");
      };
    let raw = libc::sockaddr_in
      {
      sin_family: libc::AF_INET as libc::sa_family_t,
      sin_port: v4.port().to_be(),
      sin_addr: libc::in_addr
        {
        s_addr: u32::from_ne_bytes(v4.ip().octets()),
        },
      sin_zero: [0; 8],
      #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd"))]
      sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
      };
    let rc = unsafe { libc::connect(fd, &raw as *const libc::sockaddr_in as *const libc::sockaddr, std::mem::size_of_val(&raw) as libc::socklen_t) };
    assert_eq!(rc, 0, "connect {}", std::io::Error::last_os_error());
    let std_stream = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    std_stream.set_nonblocking(true).expect("nonblocking");
    tokio::net::TcpStream::from_std(std_stream).expect("tokio")
    }
  }

/// The RSS of this process, in KiB, as `ps` reports it.
pub fn rss_kb() -> u64
  {
  let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().expect("ps");
  String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("0").parse().unwrap_or(0)
  }

/// Store a legacy-format (`v3`) API key with the `mqtt` permission.
pub async fn legacy_v3(lab: &Lab, user_id: i64, token: &str)
  {
  lab.store.create_api_key(&NewApiKey
    {
    id: format!("legacy{user_id}"),
    user_id,
    name: "legacy".to_string(),
    format: KeyFormat::Legacy,
    secret_hash: sha256(token.as_bytes()),
    permissions: vec!["mqtt".to_string()],
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: None,
    legacy_purpose: None,
    legacy_tail: None,
    }).await.expect("legacy key");
  }
