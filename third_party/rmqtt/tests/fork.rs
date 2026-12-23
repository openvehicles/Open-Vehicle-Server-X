//! Wire tests for the embedding patch. A real broker is driven through
//! `Dispatcher::mqtt` on loopback. The codec client reads CONNACK and
//! DISCONNECT bytes off the socket.

use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use bytestring::ByteString;
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{timeout, Instant};
use tokio_util::codec::Framed;

use rmqtt::codec::types::QoS;
use rmqtt::codec::v5::UserProperties;
use rmqtt::codec::{v3, v5, MqttCodec, MqttPacket};
use rmqtt::context::ServerContext;
use rmqtt::hook::{Handler, HookResult, Parameter, ReturnType, Type};
use rmqtt::net::{Builder, Dispatcher, MqttStream};
use rmqtt::types::{AuthResult, PublishAclResult};

const KEEP_ALIVE: u16 = 60;

struct Tune
  {
  max_mqueue_len: usize,
  max_session_expiry: Duration,
  }

struct Broker
  {
  scx: ServerContext,
  addr: SocketAddr,
  }

struct Gate;

#[async_trait]
impl Handler for Gate
  {
  async fn hook(&self, param: &Parameter, acc: Option<HookResult>) -> ReturnType
    {
    match param
      {
      Parameter::ClientAuthenticate(connect) =>
        {
        let user = connect.username().map(|u| u.to_string()).unwrap_or_default();
        let auth = match user.as_str()
          {
          "unavail" => AuthResult::ServerUnavailable,
          "badid" => AuthResult::IdentifierRejected,
          "" => AuthResult::NotAuthorized,
          _ => AuthResult::Allow(false, None),
          };
        (false, Some(HookResult::AuthResult(auth)))
        }
      Parameter::MessagePublishCheckAcl(_, publish) =>
        {
        if &*publish.topic == "acl/disconnect"
          {
          let denied = PublishAclResult::rejected(true, Some(ByteString::from_static("denied")));
          (false, Some(HookResult::PublishAclResult(denied)))
          }
        else
          {
          (false, Some(HookResult::PublishAclResult(PublishAclResult::allow())))
          }
        }
      _ => (true, acc),
      }
    }
  }

impl Broker
  {
  async fn start(tune: Tune) -> Self
    {
    let scx = ServerContext::new()
      .busy_check_enable(false)
      .task_exec_workers(4)
      .task_exec_queue_max(256)
      .build()
      .await;
    let reg = scx.extends.hook_mgr().register();
    reg.add(Type::ClientAuthenticate, Box::new(Gate)).await;
    reg.add(Type::MessagePublishCheckAcl, Box::new(Gate)).await;
    reg.start().await;

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut builder = Builder::new();
    builder.laddr = addr;
    builder.allow_anonymous = false;
    builder.max_handshaking_limit = 4;
    builder.max_connections = 64;
    builder.max_mqueue_len = tune.max_mqueue_len;
    builder.max_session_expiry_interval = tune.max_session_expiry;
    builder.nodelay = true;
    builder.send_timeout = Duration::from_secs(2);
    let cfg = Arc::new(builder);
    let accept_scx = scx.clone();
    tokio::spawn(async move {
      loop
        {
        let Ok((sock, peer)) = listener.accept().await else { break };
        let _ = sock.set_nodelay(true);
        let scx = accept_scx.clone();
        let cfg = cfg.clone();
        tokio::spawn(async move {
          let _ = handoff(scx, sock, peer, cfg).await;
        });
        }
    });
    Self { scx, addr }
    }
  }

async fn handoff(scx: ServerContext, io: TcpStream, peer: SocketAddr, cfg: Arc<Builder>) -> rmqtt::Result<()>
  {
  match Dispatcher::new(io, peer, None, cfg).mqtt().await?
    {
    MqttStream::V3(sink) => rmqtt::v3::process(scx, sink, 1).await,
    MqttStream::V5(sink) => rmqtt::v5::process(scx, sink, 1).await,
    }
  }

fn qos0_drops(scx: &ServerContext) -> usize
  {
  scx.qos0_mqueue_drops.load(Ordering::Relaxed)
  }

async fn wait_for(mut pred: impl FnMut() -> bool, label: &str)
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !pred()
    {
    if Instant::now() >= deadline
      {
      panic!("timed out waiting for {label}");
      }
    tokio::time::sleep(Duration::from_millis(5)).await;
    }
  }

struct V5<Io>
  {
  io: Framed<Io, MqttCodec>,
  next_id: AtomicUsize,
  }

struct V3<Io>
  {
  io: Framed<Io, MqttCodec>,
  next_id: AtomicUsize,
  }

fn packet_id(n: u16) -> NonZeroU16
  {
  NonZeroU16::new(n).expect("packet id")
  }

impl<Io> V5<Io>
where
  Io: AsyncRead + AsyncWrite + Unpin,
  {
  fn new(io: Io) -> Self
    {
    let codec = MqttCodec::V5(v5::Codec::new(1024 * 1024, 1024 * 1024));
    Self { io: Framed::new(io, codec), next_id: AtomicUsize::new(1) }
    }

  async fn send(&mut self, packet: v5::Packet) -> Result<(), String>
    {
    self.io.send(MqttPacket::V5(packet)).await.map_err(|e| format!("encode: {e}"))
    }

  async fn next(&mut self) -> Result<v5::Packet, String>
    {
    let (pkt, _) = self
      .io
      .next()
      .await
      .ok_or_else(|| "eof".to_string())?
      .map_err(|e| format!("decode: {e}"))?;
    match pkt
      {
      MqttPacket::V5(p) => Ok(p),
      other => Err(format!("unexpected {other:?}")),
      }
    }

  async fn connect(
    addr: SocketAddr,
    client_id: &str,
    username: &str,
    clean_start: bool,
    session_expiry: u32,
    ) -> Result<(Self, v5::ConnectAck), String>
  where
    Io: From<TcpStream>,
    {
    let sock = TcpStream::connect(addr).await.map_err(|e| format!("connect: {e}"))?;
    sock.set_nodelay(true).map_err(|e| format!("nodelay: {e}"))?;
    let mut client = Self::new(Io::from(sock));
    let mut connect = v5::Connect::default();
    connect.clean_start = clean_start;
    connect.keep_alive = KEEP_ALIVE;
    connect.session_expiry_interval_secs = session_expiry;
    connect.client_id = ByteString::from(client_id);
    connect.username = Some(ByteString::from(username));
    connect.password = Some(Bytes::from_static(b"pw"));
    client.send(v5::Packet::Connect(Box::new(connect))).await?;
    match client.next().await?
      {
      v5::Packet::ConnectAck(ack) => Ok((client, *ack)),
      other => Err(format!("expected connack, got {other:?}")),
      }
    }

  async fn subscribe(&mut self, filter: &str, qos: QoS, pid: u16) -> Result<(), String>
    {
    let mut opts = v5::SubscriptionOptions::default();
    opts.qos = qos;
    let sub = v5::Subscribe
      {
      packet_id: packet_id(pid),
      id: None,
      user_properties: Vec::new(),
      topic_filters: vec![(ByteString::from(filter), opts)],
      };
    self.send(v5::Packet::Subscribe(sub)).await?;
    match self.next().await?
      {
      v5::Packet::SubscribeAck(ack) =>
        {
        let granted = matches!(
          ack.status.first(),
          Some(
            v5::SubscribeAckReason::GrantedQos0
              | v5::SubscribeAckReason::GrantedQos1
              | v5::SubscribeAckReason::GrantedQos2
          )
        );
        if granted
          {
          Ok(())
          }
        else
          {
          Err(format!("subscribe refused: {ack:?}"))
          }
        }
      other => Err(format!("expected suback, got {other:?}")),
      }
    }

  async fn publish(&mut self, topic: &str, payload: &[u8], qos: QoS) -> Result<(), String>
    {
    let pid = if qos == QoS::AtMostOnce
      {
      None
      }
    else
      {
      Some(packet_id(self.next_id.fetch_add(1, Ordering::Relaxed) as u16))
      };
    let publish = rmqtt::codec::types::Publish
      {
      dup: false,
      retain: false,
      qos,
      topic: ByteString::from(topic),
      packet_id: pid,
      payload: Bytes::copy_from_slice(payload),
      properties: None,
      };
    self.send(v5::Packet::Publish(Box::new(publish))).await?;
    if qos == QoS::AtMostOnce
      {
      return Ok(());
      }
    match timeout(Duration::from_secs(3), self.next()).await
      {
      Ok(Ok(v5::Packet::PublishAck(_))) => Ok(()),
      Ok(Ok(other)) => Err(format!("expected puback, got {other:?}")),
      Ok(Err(e)) => Err(e),
      Err(_) => Err("puback timed out".into()),
      }
    }

  async fn read_disconnect(&mut self) -> Result<v5::Disconnect, String>
    {
    match timeout(Duration::from_secs(3), self.next()).await
      {
      Ok(Ok(v5::Packet::Disconnect(d))) => Ok(d),
      Ok(Ok(other)) => Err(format!("expected disconnect, got {other:?}")),
      Ok(Err(e)) => Err(format!("eof before disconnect: {e}")),
      Err(_) => Err("timed out waiting for disconnect".into()),
      }
    }

  async fn expect_eof(&mut self) -> Result<(), String>
    {
    match timeout(Duration::from_secs(3), self.next()).await
      {
      Ok(Err(_)) => Ok(()),
      Ok(Ok(pkt)) => Err(format!("packet after disconnect: {pkt:?}")),
      Err(_) => Err("timed out waiting for eof".into()),
      }
    }

  async fn take_payloads(&mut self, n: usize) -> Result<Vec<Vec<u8>>, String>
    {
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while out.len() < n
      {
      let left = deadline.saturating_duration_since(Instant::now());
      if left.is_zero()
        {
        return Err(format!("timed out with {} of {n} publishes", out.len()));
        }
      let pkt = timeout(left, self.next()).await.map_err(|_| "timed out reading publish".to_string())??;
      match pkt
        {
        v5::Packet::Publish(p) =>
          {
          if p.qos != QoS::AtMostOnce
            {
            let pid = p.packet_id.ok_or_else(|| "qos publish missing packet id".to_string())?;
            let ack = v5::PublishAck
              {
              packet_id: pid,
              reason_code: v5::PublishAckReason::Success,
              properties: UserProperties::new(),
              reason_string: None,
              };
            self.send(v5::Packet::PublishAck(ack)).await?;
            }
          out.push(p.payload.to_vec());
          }
        other => return Err(format!("expected publish, got {other:?}")),
        }
      }
    Ok(out)
    }

  async fn expect_quiet(&mut self) -> Result<(), String>
    {
    match timeout(Duration::from_millis(400), self.next()).await
      {
      Err(_) => Ok(()),
      Ok(Ok(pkt)) => Err(format!("unexpected packet {pkt:?}")),
      Ok(Err(e)) => Err(format!("closed while expecting silence: {e}")),
      }
    }
  }

impl<Io> V3<Io>
where
  Io: AsyncRead + AsyncWrite + Unpin,
  {
  fn new(io: Io) -> Self
    {
    let codec = MqttCodec::V3(v3::Codec::new(1024 * 1024));
    Self { io: Framed::new(io, codec), next_id: AtomicUsize::new(1) }
    }

  async fn send(&mut self, packet: v3::Packet) -> Result<(), String>
    {
    self.io.send(MqttPacket::V3(packet)).await.map_err(|e| format!("encode: {e}"))
    }

  async fn next(&mut self) -> Result<v3::Packet, String>
    {
    let (pkt, _) = self
      .io
      .next()
      .await
      .ok_or_else(|| "eof".to_string())?
      .map_err(|e| format!("decode: {e}"))?;
    match pkt
      {
      MqttPacket::V3(p) => Ok(p),
      other => Err(format!("unexpected {other:?}")),
      }
    }

  async fn connect(
    addr: SocketAddr,
    client_id: &str,
    username: &str,
    clean_session: bool,
    ) -> Result<(Self, v3::ConnectAck), String>
  where
    Io: From<TcpStream>,
    {
    let sock = TcpStream::connect(addr).await.map_err(|e| format!("connect: {e}"))?;
    sock.set_nodelay(true).map_err(|e| format!("nodelay: {e}"))?;
    let mut client = Self::new(Io::from(sock));
    let mut connect = v3::Connect::default();
    connect.clean_session = clean_session;
    connect.keep_alive = KEEP_ALIVE;
    connect.client_id = ByteString::from(client_id);
    connect.username = Some(ByteString::from(username));
    connect.password = Some(Bytes::from_static(b"pw"));
    client.send(v3::Packet::Connect(Box::new(connect))).await?;
    match client.next().await?
      {
      v3::Packet::ConnectAck(ack) => Ok((client, ack)),
      other => Err(format!("expected connack, got {other:?}")),
      }
    }

  async fn subscribe(&mut self, filter: &str, qos: QoS, pid: u16) -> Result<(), String>
    {
    let sub = v3::Packet::Subscribe
      {
      packet_id: packet_id(pid),
      topic_filters: vec![(ByteString::from(filter), qos)],
      };
    self.send(sub).await?;
    match self.next().await?
      {
      v3::Packet::SubscribeAck { status, .. } =>
        {
        if matches!(status.first(), Some(v3::SubscribeReturnCode::Success(_)))
          {
          Ok(())
          }
        else
          {
          Err(format!("subscribe refused: {status:?}"))
          }
        }
      other => Err(format!("expected suback, got {other:?}")),
      }
    }

  async fn publish(&mut self, topic: &str, payload: &[u8], qos: QoS) -> Result<(), String>
    {
    let pid = if qos == QoS::AtMostOnce
      {
      None
      }
    else
      {
      Some(packet_id(self.next_id.fetch_add(1, Ordering::Relaxed) as u16))
      };
    let publish = rmqtt::codec::types::Publish
      {
      dup: false,
      retain: false,
      qos,
      topic: ByteString::from(topic),
      packet_id: pid,
      payload: Bytes::copy_from_slice(payload),
      properties: None,
      };
    self.send(v3::Packet::Publish(Box::new(publish))).await?;
    if qos == QoS::AtMostOnce
      {
      return Ok(());
      }
    match timeout(Duration::from_secs(3), self.next()).await
      {
      Ok(Ok(v3::Packet::PublishAck { .. })) => Ok(()),
      Ok(Ok(other)) => Err(format!("expected puback, got {other:?}")),
      Ok(Err(e)) => Err(e),
      Err(_) => Err("puback timed out".into()),
      }
    }

  async fn expect_eof_without_publish(&mut self) -> Result<(), String>
    {
    match timeout(Duration::from_secs(3), self.next()).await
      {
      Ok(Err(_)) => Ok(()),
      Ok(Ok(v3::Packet::Publish(_))) => Err("v3 publish was delivered".into()),
      Ok(Ok(other)) => Err(format!("expected eof, got {other:?}")),
      Err(_) => Err("timed out waiting for eof".into()),
      }
    }

  async fn expect_quiet(&mut self) -> Result<(), String>
    {
    match timeout(Duration::from_millis(400), self.next()).await
      {
      Err(_) => Ok(()),
      Ok(Ok(pkt)) => Err(format!("unexpected packet {pkt:?}")),
      Ok(Err(e)) => Err(format!("closed while expecting silence: {e}")),
      }
    }
  }

fn tune(queue: usize, expiry: Duration) -> Tune
  {
  Tune { max_mqueue_len: queue, max_session_expiry: expiry }
  }

fn assert_code(got: u8, expected: u8, forbidden: &[u8])
  {
  for bad in forbidden
    {
    assert_ne!(got, *bad, "refused with forbidden code {bad:#04x}");
    }
  assert_eq!(got, expected, "connack reason {got:#04x}, expected {expected:#04x}");
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_auth_server_unavailable_v3_v5()
  {
  let broker = Broker::start(tune(8, Duration::ZERO)).await;
  let (_v3, ack) = V3::<TcpStream>::connect(broker.addr, "c-unavail-v3", "unavail", true)
    .await
    .expect("v3 connect");
  assert_code(u8::from(ack.return_code), 0x03, &[0x04, 0x05]);
  assert_eq!(ack.return_code, v3::ConnectAckReason::ServiceUnavailable);

  let (_v5, ack) = V5::<TcpStream>::connect(broker.addr, "c-unavail-v5", "unavail", true, 0)
    .await
    .expect("v5 connect");
  assert_code(u8::from(ack.reason_code), 0x88, &[0x86, 0x87]);
  assert_eq!(ack.reason_code, v5::ConnectAckReason::ServerUnavailable);
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_auth_identifier_rejected_v3_v5()
  {
  let broker = Broker::start(tune(8, Duration::ZERO)).await;
  let (_v3, ack) = V3::<TcpStream>::connect(broker.addr, "c-badid-v3", "badid", true)
    .await
    .expect("v3 connect");
  assert_code(u8::from(ack.return_code), 0x02, &[0x04, 0x05]);
  assert_eq!(ack.return_code, v3::ConnectAckReason::IdentifierRejected);

  let (_v5, ack) = V5::<TcpStream>::connect(broker.addr, "c-badid-v5", "badid", true, 0)
    .await
    .expect("v5 connect");
  assert_code(u8::from(ack.reason_code), 0x85, &[0x86, 0x87]);
  assert_eq!(ack.reason_code, v5::ConnectAckReason::ClientIdentifierNotValid);
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_acl_disconnect_sends_0x87_before_close()
  {
  let broker = Broker::start(tune(8, Duration::ZERO)).await;
  let (mut watcher, _) = V5::<TcpStream>::connect(broker.addr, "watch", "user", true, 0)
    .await
    .expect("watcher");
  watcher.subscribe("acl/disconnect", QoS::AtMostOnce, 1).await.expect("sub");

  let (mut publisher, _) = V5::<TcpStream>::connect(broker.addr, "pub-v5", "user", true, 0)
    .await
    .expect("v5 publisher");
  publisher.publish("acl/disconnect", b"nope", QoS::AtMostOnce).await.expect("publish");
  let disc = publisher.read_disconnect().await.expect("disconnect");
  assert_eq!(u8::from(disc.reason_code), 0x87);
  assert_eq!(disc.reason_code, v5::DisconnectReasonCode::NotAuthorized);
  assert_ne!(u8::from(disc.reason_code), 0x83);
  publisher.expect_eof().await.expect("eof after disconnect");
  watcher.expect_quiet().await.expect("v5 publish not delivered");

  let (mut v3pub, _) = V3::<TcpStream>::connect(broker.addr, "pub-v3", "user", true)
    .await
    .expect("v3 publisher");
  v3pub.publish("acl/disconnect", b"nope", QoS::AtMostOnce).await.expect("v3 publish");
  v3pub.expect_eof_without_publish().await.expect("v3 eof");
  watcher.expect_quiet().await.expect("v3 publish not delivered");
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_takeover_sends_0x8e()
  {
  let broker = Broker::start(tune(8, Duration::from_secs(60))).await;
  let (mut first, ack) = V5::<TcpStream>::connect(broker.addr, "taken", "user", true, 60)
    .await
    .expect("session a");
  assert_eq!(ack.reason_code, v5::ConnectAckReason::Success);
  first.subscribe("ready/t", QoS::AtMostOnce, 1).await.expect("sub");

  let (_second, ack) = V5::<TcpStream>::connect(broker.addr, "taken", "user", true, 60)
    .await
    .expect("session b");
  assert_eq!(ack.reason_code, v5::ConnectAckReason::Success);

  let disc = first.read_disconnect().await.expect("takeover disconnect");
  assert_eq!(u8::from(disc.reason_code), 0x8E);
  assert_eq!(disc.reason_code, v5::DisconnectReasonCode::SessionTakenOver);
  assert_ne!(u8::from(disc.reason_code), 0x87);
  first.expect_eof().await.expect("eof after takeover");
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_session_expiry_cap_zero_keeps_no_session()
  {
  session_not_kept_v5().await;
  session_not_kept_v3().await;
  session_kept_within_cap().await;
  }

async fn session_not_kept_v5()
  {
  let broker = Broker::start(tune(8, Duration::ZERO)).await;
  let (mut sub, ack) = V5::<TcpStream>::connect(broker.addr, "stay-v5", "user", false, 120)
    .await
    .expect("v5 connect");
  assert_eq!(ack.reason_code, v5::ConnectAckReason::Success);
  assert_eq!(ack.session_expiry_interval_secs, Some(0), "cap 0 must be present as zero");
  sub.subscribe("away/v5", QoS::AtLeastOnce, 1).await.expect("sub");
  drop(sub);
  wait_for(|| broker.scx.sessions.count() == 0, "v5 session to be dropped").await;

  let (mut publisher, _) = V5::<TcpStream>::connect(broker.addr, "pub-v5", "user", true, 0)
    .await
    .expect("publisher");
  publisher.publish("away/v5", b"while-away", QoS::AtLeastOnce).await.expect("puback");

  let (mut again, ack) = V5::<TcpStream>::connect(broker.addr, "stay-v5", "user", false, 120)
    .await
    .expect("reconnect");
  assert!(!ack.session_present, "cap 0 must not resume the v5 session");
  again.expect_quiet().await.expect("queued publish must not arrive");
  }

async fn session_not_kept_v3()
  {
  let broker = Broker::start(tune(8, Duration::ZERO)).await;
  let (mut sub, ack) = V3::<TcpStream>::connect(broker.addr, "stay-v3", "user", false)
    .await
    .expect("v3 connect");
  assert_eq!(ack.return_code, v3::ConnectAckReason::ConnectionAccepted);
  sub.subscribe("away/v3", QoS::AtLeastOnce, 1).await.expect("sub");
  drop(sub);
  wait_for(|| broker.scx.sessions.count() == 0, "v3 session to be dropped").await;

  let (mut publisher, _) = V3::<TcpStream>::connect(broker.addr, "pub-v3", "user", true)
    .await
    .expect("publisher");
  publisher.publish("away/v3", b"while-away", QoS::AtLeastOnce).await.expect("puback");

  let (mut again, ack) = V3::<TcpStream>::connect(broker.addr, "stay-v3", "user", false)
    .await
    .expect("reconnect");
  assert!(!ack.session_present, "cap 0 must not resume the v3 session");
  again.expect_quiet().await.expect("queued publish must not arrive");
  }

async fn session_kept_within_cap()
  {
  let broker = Broker::start(tune(8, Duration::from_secs(5))).await;
  let (mut sub, ack) = V5::<TcpStream>::connect(broker.addr, "kept", "user", false, 120)
    .await
    .expect("connect");
  assert_eq!(ack.session_expiry_interval_secs, Some(5), "cap is min(client, cap)");
  sub.subscribe("kept/t", QoS::AtLeastOnce, 1).await.expect("sub");
  let conns = broker.scx.connections.count();
  drop(sub);
  wait_for(|| broker.scx.connections.count() < conns, "connection to close").await;
  assert_eq!(broker.scx.sessions.count(), 1, "session is kept inside the cap");

  let (mut publisher, _) = V5::<TcpStream>::connect(broker.addr, "kept-pub", "user", true, 0)
    .await
    .expect("publisher");
  publisher.publish("kept/t", b"while-away", QoS::AtLeastOnce).await.expect("puback");

  let (mut again, ack) = V5::<TcpStream>::connect(broker.addr, "kept", "user", false, 120)
    .await
    .expect("reconnect");
  assert!(ack.session_present, "session must still be present within the cap");
  let got = again.take_payloads(1).await.expect("queued publish");
  assert_eq!(got, vec![b"while-away".to_vec()]);
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_qos0_queue_drops_oldest_and_counts()
  {
  let broker = Broker::start(tune(2, Duration::from_secs(60))).await;
  let (mut sub, ack) = V5::<TcpStream>::connect(broker.addr, "sub-q0", "user", false, 120)
    .await
    .expect("subscriber");
  assert_eq!(ack.session_expiry_interval_secs, Some(60));
  sub.subscribe("q0/t", QoS::AtMostOnce, 1).await.expect("sub");
  let conns = broker.scx.connections.count();
  drop(sub);
  wait_for(|| broker.scx.connections.count() < conns, "subscriber to go offline").await;

  let (mut publisher, _) = V5::<TcpStream>::connect(broker.addr, "pub-q0", "user", true, 0)
    .await
    .expect("publisher");
  let before = qos0_drops(&broker.scx);
  for i in 0..5
    {
    let payload = format!("m{i}");
    publisher.publish("q0/t", payload.as_bytes(), QoS::AtMostOnce).await.expect("qos0 publish");
    }
  wait_for(|| qos0_drops(&broker.scx) == before + 3, "three qos0 drops").await;

  let (mut again, ack) = V5::<TcpStream>::connect(broker.addr, "sub-q0", "user", false, 120)
    .await
    .expect("resume");
  assert!(ack.session_present);
  let got = again.take_payloads(2).await.expect("newest qos0");
  assert_eq!(got, vec![b"m3".to_vec(), b"m4".to_vec()]);
  again.expect_quiet().await.expect("no older qos0 publish");
  assert_eq!(qos0_drops(&broker.scx), before + 3);

  let (mut sub1, _) = V5::<TcpStream>::connect(broker.addr, "sub-q1", "user", false, 120)
    .await
    .expect("qos1 subscriber");
  sub1.subscribe("q1/t", QoS::AtLeastOnce, 1).await.expect("qos1 sub");
  let conns = broker.scx.connections.count();
  drop(sub1);
  wait_for(|| broker.scx.connections.count() < conns, "qos1 subscriber to go offline").await;
  let qos0_at_qos1 = qos0_drops(&broker.scx);
  for i in 0..5
    {
    let payload = format!("m{i}");
    publisher.publish("q1/t", payload.as_bytes(), QoS::AtLeastOnce).await.expect("qos1 publish");
    }
  let (mut again1, ack) = V5::<TcpStream>::connect(broker.addr, "sub-q1", "user", false, 120)
    .await
    .expect("qos1 resume");
  assert!(ack.session_present);
  let got = again1.take_payloads(2).await.expect("newest qos1");
  assert_eq!(got, vec![b"m3".to_vec(), b"m4".to_vec()]);
  assert_eq!(qos0_drops(&broker.scx), qos0_at_qos1, "qos1 drops are not the qos0 counter");
  }
