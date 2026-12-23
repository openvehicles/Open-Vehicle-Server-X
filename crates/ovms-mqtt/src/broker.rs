// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One `ServerContext` for the process. Listeners belong to the server.

use std::collections::
  {
  HashMap,
  HashSet,
  };
use std::net::SocketAddr;
use std::sync::
  {
  atomic::
    {
  AtomicBool,
  AtomicU64,
  AtomicUsize,
  Ordering,
    },
  Arc,
  };
use std::time::
  {
  Duration,
  Instant,
  };

use arc_swap::ArcSwap;
use ovms_auth::Auth;
use ovms_core::Core;
use parking_lot::Mutex;
use rmqtt::context::ServerContext;
use rmqtt::net::
  {
  Builder,
  Dispatcher,
  MqttStream,
  };
use rmqtt::types::Id;
use tokio::io::
  {
  AsyncRead,
  AsyncWrite,
  };
use tokio::net::TcpListener;

use crate::hooks;

/// SPEC §14 values that rmqtt reads from the per-connection builder, plus the
/// shared connection cap and the CONNECT timer.
#[derive(Clone, Debug)]
pub struct Limits
  {
  pub connections: usize,
  pub connect_timeout: Duration,
  pub max_packet_size: u32,
  pub max_inflight: u16,
  pub max_mqueue_len: usize,
  pub max_subscriptions: usize,
  pub max_topic_aliases: u16,
  pub min_keepalive: u16,
  pub message_expiry: Duration,
  pub write_timeout: Duration,
  /// SPEC §14 `max_session_expiry_interval`. 0 keeps no session.
  pub max_session_expiry: Duration,
  /// SPEC §8.2, §30 D8: account passwords on the plaintext listener. An API
  /// key and a legacy token always work. Read at each CONNECT, so a reload
  /// applies at once.
  pub allow_password_on_plaintext: bool,
  /// SPEC §8.1, decision D25: the inbound token bucket per client.
  pub messages_per_second: u32,
  pub bytes_per_second: u32,
  /// SPEC §14, decision E2: connections per account. `0` means no cap.
  pub connections_per_account: u64,
  }

impl Limits
  {
  /// The SPEC §14 values with the config's three variable numbers; the
  /// rest are the fixed decisions of SPEC §8.1/§8.2.
  pub fn from_config(connections: u64, connect_seconds: u64, message_expiry_seconds: u64) -> Self
    {
    Self
      {
      connections: usize::try_from(connections).unwrap_or(usize::MAX),
      connect_timeout: Duration::from_secs(connect_seconds),
      max_packet_size: 256 * 1024,
      max_inflight: 32,
      max_mqueue_len: 8192,
      max_subscriptions: 100,
      max_topic_aliases: 32,
      min_keepalive: 30,
      message_expiry: Duration::from_secs(message_expiry_seconds),
      write_timeout: Duration::from_secs(30),
      max_session_expiry: Duration::from_secs(0),
      allow_password_on_plaintext: true,
      messages_per_second: 50,
      bytes_per_second: 65_536,
      connections_per_account: 32,
      }
    }
  }

pub struct MqttSlot
  {
  live: Arc<AtomicUsize>,
  }

impl Drop for MqttSlot
  {
  /// Give the connection-cap place back.
  fn drop(&mut self)
    {
    self.live.fetch_sub(1, Ordering::AcqRel);
    }
  }

pub(crate) struct Pending
  {
  pub user: String,
  pub credential: String,
  pub client_id: String,
  pub principal: ovms_core::Principal,
  }

pub(crate) struct HeldPeer
  {
  pub vehicle: String,
  pub cid: String,
  pub id: u64,
  pub generation: u64,
  }

pub(crate) struct Seat
  {
  pub user: String,
  pub credential: String,
  pub principal: ovms_core::Principal,
  pub rmqtt_id: Id,
  pub started: Instant,
  /// Vehicle id when this session's will topic is the module uplink.
  pub uplink: Option<String>,
  /// Token returned by `attach_uplink` for `uplink`.
  pub token: u64,
  pub peers: Vec<HeldPeer>,
  /// Topic filters this session was allowed to subscribe, in canonical spelling.
  /// Pruned on unsubscribe and capped at the subscriptions-per-client limit.
  pub filters: Vec<String>,
  /// Original subscribe filters whose spelling differs from the canonical one.
  /// Each pair is (as subscribed, canonical).
  pub spellings: Vec<(String, String)>,
  }

pub(crate) struct Inner
  {
  pub scx: ServerContext,
  pub kernel: Core,
  pub auth: Auth,
  /// Stage 5 SEC0-2: the confirmation mail of a `client/<cid>/push` mail
  /// registration. Empty until the server calls `set_mail`; a broker the
  /// tests open directly stays empty, and the registration is then stored
  /// unverified with no mail.
  pub mail_confirm: Mutex<Option<MailConfirm>>,
  /// `http.public_url` and `server.public_name`, the two pieces the
  /// confirmation link is built from. Empty means no mail.
  pub public_url: Arc<Mutex<String>>,
  pub public_name: Arc<Mutex<String>>,
  pub limits: Arc<ArcSwap<Limits>>,
  pub live: Arc<AtomicUsize>,
  pub seats: Mutex<HashMap<String, Seat>>,
  /// Keyed by the connection's remote address, not the client id.
  pub pending: Mutex<HashMap<SocketAddr, Pending>>,
  pub logged: Mutex<HashMap<String, HashSet<&'static str>>>,
  /// Refused subscribes after the first per reason, counted until the session ends.
  pub refused: Mutex<HashMap<String, u64>>,
  pub lines: Arc<Mutex<Vec<String>>>,
  pub ingest_applies: AtomicU64,
  /// Topic whose `apply()` just failed, consumed by the publish ACL on this session.
  pub apply_refused: Mutex<HashMap<String, String>>,
  /// A publish the command hook will drop in the ACL, keyed by client id.
  pub command_dropped: Mutex<HashMap<String, String>>,
  pub system_publishes: Arc<AtomicU64>,
  pub panic_next: AtomicBool,
  pub preauth: Mutex<HashMap<SocketAddr, Box<dyn FnOnce() + Send>>>,
  pub connack: Mutex<HashMap<SocketAddr, tokio::sync::oneshot::Sender<()>>>,
  pub spans: Mutex<HashMap<SocketAddr, tracing::Span>>,
  /// Whether the connection at this address arrived on the TLS listener.
  /// The plaintext-password refusal (SPEC §8.2, §30 D8) reads it at
  /// CONNECT; a `/mqtt` WebSocket carries the listener's verdict too.
  pub conn_tls: Mutex<HashMap<SocketAddr, bool>>,
  /// MQTT `client/<cid>/active` peer lifetime. Firmware default is 120 s.
  pub peer_ttl_ms: AtomicU64,
  /// `client/ovms-server-x/active` refresh. SPEC §7.2 says at least every 60 s.
  pub active_every_ms: Arc<AtomicU64>,
  /// One deadline per app peer. A single task sweeps this map.
  pub deadlines: Mutex<HashMap<(String, String, String), PeerDeadline>>,
  pub deadline_notify: tokio::sync::Notify,
  pub expiry_tasks: AtomicUsize,
  pub drop_log: Mutex<DropLog>,
  /// One worker drains this. A full channel drops the publish and counts it.
  pub ingest: tokio::sync::mpsc::Sender<Ingest>,
  pub ingest_dropped: AtomicU64,
  /// SPEC §8.1, decision D25: the inbound token bucket per client id. A
  /// publish the bucket cannot pay for waits here, so the hook returns only
  /// when the client is back under its rate.
  pub inbound: Mutex<HashMap<String, ovms_core::TokenBucket>>,
  /// SPEC §8.2, decision E7: a client id claimed in the authenticate hook but
  /// not yet written to the seat. The second user to present the same id
  /// inside the gap is refused. The reservation dies after its TTL, so a
  /// connect that never reaches connack cannot hold the id.
  pub reserved: Mutex<HashMap<String, Reservation>>,
  }

/// SPEC §8.2, decision E7: who holds a client id between the authenticate
/// hook and the seat being written.
pub(crate) struct Reservation
  {
  pub owner: String,
  pub until: Instant,
  }

pub(crate) struct PeerDeadline
  {
  pub at: Instant,
  pub user: String,
  pub generation: u64,
  pub id: u64,
  }

/// Stage 5 SEC0-2: what a `client/<cid>/push` mail registration confirms
/// through. Set once the server has a mailer; absent in a test broker.
#[derive(Clone)]
pub(crate) struct MailConfirm
  {
  pub mail: ovms_mail::Mailer,
  pub store: ovms_store::CoreStore,
  pub budget: ovms_push::ConfirmBudget,
  }

pub(crate) struct DropLog
  {
  pub seen: usize,
  pub at: Instant,
  pub logged: bool,
  }

/// A history or push publish handed to the one ingest worker.
pub(crate) enum Ingest
  {
  History
    {
    vehicle: String,
    record_type: String,
    record_number: i64,
    lifetime: i64,
    age: i64,
    data: String,
    },
  Push
    {
    vehicle: String,
    cid: String,
    body: String,
    },
  }

impl Inner
  {
  /// Announce the qos0-queue drop count once a minute at most (SPEC §13).
  pub fn announce_drops(&self)
    {
    let now = self.scx.qos0_mqueue_drops.load(Ordering::Relaxed);
    let mut slot = self.drop_log.lock();
    if now == slot.seen
      {
      return;
      }
    if slot.logged && slot.at.elapsed() < Duration::from_secs(60)
      {
      return;
      }
    self.note_info(&format!("qos0 queue drops {now}"));
    slot.seen = now;
    slot.at = Instant::now();
    slot.logged = true;
    }

  /// The account that holds this client id, if a seat exists.
  pub fn live_owner(&self, client_id: &str) -> Option<String>
    {
    self.seats.lock().get(client_id).map(|seat| seat.user.clone())
    }

  /// A WARN collapsed to once per session per key (SPEC §13).
  pub fn log_once(&self, client_id: &rmqtt::types::ClientId, key: &'static str, message: &str)
    {
    if !self.mark_once(client_id, key)
      {
      return;
      }
    self.note_warn(message);
    }

  /// True the first time `key` is seen for this session.
  pub fn mark_once(&self, client_id: &rmqtt::types::ClientId, key: &'static str) -> bool
    {
    self.logged.lock().entry(client_id.to_string()).or_default().insert(key)
    }

  /// A refused subscribe after the first one for its reason. Counted, not logged.
  pub fn note_refused(&self, client_id: &rmqtt::types::ClientId)
    {
    *self.refused.lock().entry(client_id.to_string()).or_default() += 1;
    }

  /// The counted refusals for a session still open. Zero once the session ends.
  pub fn refused_count(&self, client_id: &str) -> u64
    {
    self.refused.lock().get(client_id).copied().unwrap_or(0)
    }

  /// Log the counted refusals once, when the session ends.
  pub fn flush_refused(&self, client_id: &str)
    {
    let count = self.refused.lock().remove(client_id).unwrap_or(0);
    if count > 0
      {
      self.note_info(&format!("subscribe refused {count} more"));
      }
    }

  /// An INFO line, remembered in the broker's ring buffer for the API.
  pub fn note_info(&self, message: &str)
    {
    self.remember(message);
    tracing::info!(target: "mqtt", "{message}");
    }

  /// A WARN line, remembered in the broker's ring buffer for the API.
  pub fn note_warn(&self, message: &str)
    {
    self.remember(message);
    tracing::warn!(target: "mqtt", "{message}");
    }

  /// Keep the last 64 broker lines for `Broker::lines`.
  fn remember(&self, message: &str)
    {
    let mut lines = self.lines.lock();
    lines.push(message.to_string());
    if lines.len() > 64
      {
      lines.remove(0);
      }
    }

  /// The rmqtt listener builder with the SPEC §14 limits read live.
  fn builder(&self, local: SocketAddr) -> Arc<Builder>
    {
    let limits = self.limits.load();
    let mut builder = Builder::new();
    builder.laddr = local;
    builder.allow_anonymous = false;
    // SPEC §9.2, §30 D27: the handshake pool follows the connection cap, so a
    // reconnect storm cannot park every handshake worker on an Argon2 wait
    // while a module's cheap CONNECT queues behind them.
    builder.max_handshaking_limit = self.limits.load().connections.max(1);
    builder.max_connections = 1_000_000;
    builder.max_packet_size = limits.max_packet_size;
    builder.max_inflight = std::num::NonZeroU16::new(limits.max_inflight.max(1)).expect("inflight");
    builder.max_mqueue_len = limits.max_mqueue_len;
    builder.max_subscriptions = limits.max_subscriptions;
    builder.max_topic_aliases = limits.max_topic_aliases;
    builder.min_keepalive = limits.min_keepalive;
    builder.allow_zero_keepalive = false;
    builder.send_timeout = limits.write_timeout;
    builder.message_expiry_interval = limits.message_expiry;
    builder.session_expiry_interval = limits.max_session_expiry;
    builder.max_session_expiry_interval = limits.max_session_expiry;
    // The broker owns the one pre-auth deadline (SPEC §14 MQTT CONNECT).
    // rmqtt's own handshake timer would start a second one after the header.
    builder.handshake_timeout = Duration::from_secs(86_400);
    builder.max_qos_allowed = rmqtt::codec::types::QoS::ExactlyOnce;
    builder.proxy_protocol = false;
    Arc::new(builder)
    }
  }

#[derive(Clone)]
pub struct Broker
  {
  inner: Arc<Inner>,
  }

impl Broker
  {
  /// Build the broker: the rmqtt server context, the retain store, the
  /// hooks, the projection task, the expiry sweep and the ingest worker.
  pub async fn open(kernel: Core, auth: Auth, limits: Limits) -> Result<Self, String>
    {
    install_ring();
    let scx = ServerContext::new().busy_check_enable(false).task_exec_workers(4).task_exec_queue_max(1_024).mqtt_max_sessions(0).build().await;
    let from = crate::project::system_from(&scx);
    let lines = Arc::new(Mutex::new(Vec::new()));
    let publishes = Arc::new(AtomicU64::new(0));
    let limits = Arc::new(ArcSwap::from_pointee(limits));
    let (ingest_tx, ingest_rx) = tokio::sync::mpsc::channel(1024);
    let inner = Arc::new(Inner
      {
      scx: scx.clone(),
      kernel: kernel.clone(),
      auth,
      mail_confirm: Mutex::new(None),
      public_url: Arc::new(Mutex::new(String::new())),
      public_name: Arc::new(Mutex::new(String::new())),
      limits: limits.clone(),
      live: Arc::new(AtomicUsize::new(0)),
      seats: Mutex::new(HashMap::new()),
      pending: Mutex::new(HashMap::new()),
      logged: Mutex::new(HashMap::new()),
      refused: Mutex::new(HashMap::new()),
      lines: lines.clone(),
      ingest_applies: AtomicU64::new(0),
      apply_refused: Mutex::new(HashMap::new()),
      command_dropped: Mutex::new(HashMap::new()),
      system_publishes: publishes.clone(),
      panic_next: AtomicBool::new(false),
      preauth: Mutex::new(HashMap::new()),
      connack: Mutex::new(HashMap::new()),
      spans: Mutex::new(HashMap::new()),
      conn_tls: Mutex::new(HashMap::new()),
      peer_ttl_ms: AtomicU64::new(120_000),
      active_every_ms: Arc::new(AtomicU64::new(60_000)),
      deadlines: Mutex::new(HashMap::new()),
      deadline_notify: tokio::sync::Notify::new(),
      expiry_tasks: AtomicUsize::new(0),
      drop_log: Mutex::new(DropLog
        {
        seen: 0,
        at: Instant::now(),
        logged: false,
        }),
      ingest: ingest_tx,
      ingest_dropped: AtomicU64::new(0),
      inbound: Mutex::new(HashMap::new()),
      reserved: Mutex::new(HashMap::new()),
      });
    crate::presence::start_expiry(inner.clone());
    let drops = inner.clone();
    tokio::spawn(async move
      {
      loop
        {
        tokio::time::sleep(Duration::from_secs(60)).await;
        drops.announce_drops();
        }
      });
    start_ingest(inner.clone(), ingest_rx);
    *scx.extends.retain_mut().await = Box::new(crate::retain::LiveStoreRetain::new(kernel.clone(), from.clone(), lines));
    hooks::Hooks::new(inner.clone()).install().await;
    crate::project::spawn(kernel, scx, from, limits, publishes, inner.active_every_ms.clone());
    Ok(Self
      {
      inner,
      })
    }

  /// New connections read this. Listen addresses are not part of it.
  pub fn apply(&self, limits: Limits)
    {
    self.inner.limits.store(Arc::new(limits));
    }

  /// Stage 5 SEC0-2: the mail a `client/<cid>/push` mail registration confirms
  /// through. The server calls this once it has built the mailer; a broker
  /// the tests open directly stays without one, and the registration is then
  /// stored unverified with no mail. Safe to call again on a reload.
  pub fn set_mail(&self, mail: ovms_mail::Mailer, store: ovms_store::CoreStore, budget: ovms_push::ConfirmBudget, public_url: String, public_name: String)
    {
    *self.inner.public_url.lock() = public_url;
    *self.inner.public_name.lock() = public_name;
    *self.inner.mail_confirm.lock() = Some(MailConfirm
      {
      mail,
      store,
      budget,
      });
    }

  /// The live-connection counter, shared with the HTTP layer's `/mqtt`.
  pub fn connections(&self) -> Arc<AtomicUsize>
    {
    self.inner.live.clone()
    }

  /// Take one of the connection-cap places, or `None` when the cap is
  /// reached (SPEC §14).
  pub fn acquire(&self) -> Option<MqttSlot>
    {
    let limit = self.inner.limits.load().connections;
    let mut current = self.inner.live.load(Ordering::Acquire);
    loop
      {
      if current >= limit
        {
        return None;
        }
      match self.inner.live.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
        Ok(_) =>
          {
          return Some(MqttSlot
            {
            live: self.inner.live.clone(),
            });
          }
        Err(value) => current = value,
        }
      }
    }

  /// The last broker lines, for the API.
  pub fn lines(&self) -> Vec<String>
    {
    self.inner.lines.lock().clone()
    }

  /// Test seam. Production stays at the firmware's 120 s.
  pub fn set_peer_ttl(&self, ttl: Duration)
    {
    self.inner.peer_ttl_ms.store(ttl.as_millis() as u64, Ordering::Relaxed);
    }

  /// Test seam. Production stays at SPEC §7.2's 60 s.
  pub fn set_active_every(&self, every: Duration)
    {
    self.inner.active_every_ms.store(every.as_millis() as u64, Ordering::Relaxed);
    }

  /// Count of ingested publishes that reached `apply()`; tests read it.
  pub fn ingest_applies(&self) -> u64
    {
    self.inner.ingest_applies.load(Ordering::Relaxed)
    }

  /// Count of `$SYS` publishes the projection task made; tests read it.
  pub fn system_publishes(&self) -> u64
    {
    self.inner.system_publishes.load(Ordering::Relaxed)
    }

  /// Depth of the metrics-projection queue; tests read it.
  pub fn project_depth(&self) -> usize
    {
    self.inner.kernel.hubs().project_depth()
    }

  /// High-water mark of the projection queue; tests read it.
  pub fn project_high(&self) -> usize
    {
    self.inner.kernel.hubs().project_high()
    }

  /// Pending packets of one client's deliver queue; the slow-subscriber
  /// tests read it.
  pub async fn queue_len(&self, client_id: &str) -> Option<usize>
    {
    let id = self.inner.seats.lock().get(client_id)?.rmqtt_id.clone();
    let shared = self.inner.scx.extends.shared().await;
    let entry = shared.entry(id);
    entry.session().map(|session| session.deliver_queue().len())
    }

  /// Queued bytes of one client's deliver queue; the byte-cap tests read it.
  pub async fn queue_bytes(&self, client_id: &str) -> Option<usize>
    {
    let id = self.inner.seats.lock().get(client_id)?.rmqtt_id.clone();
    let shared = self.inner.scx.extends.shared().await;
    let entry = shared.entry(id);
    entry.session().map(|session| session.deliver_queue().bytes())
    }

  /// How many app peers have a pending expiry deadline.
  pub fn deadline_len(&self) -> usize
    {
    self.inner.deadlines.lock().len()
    }

  /// Live expiry-sweep tasks; the presence tests read it.
  pub fn expiry_tasks(&self) -> usize
    {
    self.inner.expiry_tasks.load(Ordering::Relaxed)
    }

  /// qos0 packets the broker dropped at its queue cap; tests read it.
  pub fn qos0_drops(&self) -> usize
    {
    self.inner.scx.qos0_mqueue_drops.load(Ordering::Relaxed)
    }

  /// The seats held now. A test of the per-account cap reads it.
  pub fn seats(&self) -> usize
    {
    self.inner.seats.lock().len()
    }

  /// Clients disconnected because their deliver queue overflowed.
  pub fn overflow_disconnects(&self) -> usize
    {
    self.inner.scx.mqueue_overflow_disconnects.load(Ordering::Relaxed)
    }

  /// Canonical filters one session holds; the unsubscribe tests read it.
  pub fn filter_count(&self, client_id: &str) -> usize
    {
    self.inner.seats.lock().get(client_id).map(|seat| seat.filters.len()).unwrap_or(0)
    }

  /// The counted subscribe refusals of one session (Inner's counter).
  pub fn refused_count(&self, client_id: &str) -> u64
    {
    self.inner.refused_count(client_id)
    }

  /// Shrink one client's deliver-queue byte cap (the slow-subscriber
  /// tests); `false` when the session is gone.
  pub async fn set_queue_cap(&self, client_id: &str, cap: usize) -> bool
    {
    let Some(id) = self.inner.seats.lock().get(client_id).map(|seat| seat.rmqtt_id.clone())
    else
      {
      return false;
      };
    let shared = self.inner.scx.extends.shared().await;
    let Some(session) = shared.entry(id).session()
    else
      {
      return false;
      };
    session.deliver_queue().set_byte_cap(cap);
    true
    }

  /// Publishes the ingest worker dropped at its channel cap; tests read it.
  pub fn ingest_dropped(&self) -> u64
    {
    self.inner.ingest_dropped.load(Ordering::Relaxed)
    }

  /// Announce the qos0 drops now (tests call it at once).
  pub fn announce_drops(&self)
    {
    self.inner.announce_drops();
    }

  /// The three per-connection maps the broker cleans up; the isolation
  /// tests read it to prove a dropped connection leaves nothing behind.
  pub fn session_maps(&self) -> (usize, usize, usize)
    {
    (self.inner.preauth.lock().len(), self.inner.connack.lock().len(), self.inner.spans.lock().len())
    }

  /// Sessions the broker still holds, including one whose socket just closed.
  pub fn session_count(&self) -> isize
    {
    self.inner.scx.sessions.count()
    }

  /// The next accepted MQTT task panics. The accept loop keeps running.
  pub fn arm_panic(&self)
    {
    self.inner.panic_next.store(true, Ordering::SeqCst);
    }

  /// The count of MQTT sessions the close ended, for the account-removal
  /// INFO line (SPEC §9.1).
  pub fn close_user(&self, username: &str) -> usize
    {
    self.drop_sessions(|seat| seat.user.eq_ignore_ascii_case(username))
    }

  /// Drop the sessions that carry one credential id (a logout, a key
  /// deletion); nothing is returned, the audit does not need a count.
  pub fn close_credential(&self, credential_id: &str)
    {
    self.drop_sessions(|seat| seat.credential == credential_id);
    }

  /// Drop the password-credential sessions of an account; API-key sessions
  /// survive a password change (SPEC §9.2).
  pub fn close_password(&self, username: &str)
    {
    self.drop_sessions(|seat| seat.user.eq_ignore_ascii_case(username) && seat.credential.starts_with("password:"));
    }

  /// Kick sessions that lost this vehicle and detach its MQTT uplink.
  /// The vehicle goes offline with the same presence change as a clean loss:
  /// the server does not write `s/v3/connected=no`.
  pub fn close_vehicle(&self, vehicle_id: &str) -> usize
    {
    self.close_vehicle_sessions(vehicle_id, false)
    }

  /// `wildcards` also closes sessions whose filter covers every vehicle of
  /// the owner (`ovms/<user>/#`). A disable leaves those; a delete or a move
  /// ends them, since the vehicle is gone from that owner. The return is the
  /// count of closed sessions (SPEC §9.1).
  pub fn close_vehicle_sessions(&self, vehicle_id: &str, wildcards: bool) -> usize
    {
    let row = self.inner.kernel.registry().vehicle(vehicle_id);
    let disabled = row.as_ref().is_some_and(|row| row.disabled);
    let owner = row.as_ref().map(|row| row.owner_username.clone());
    let id = row.as_ref().map(|row| row.vehicle_id.clone()).unwrap_or_else(|| vehicle_id.to_string());
    let count = self.drop_sessions(|seat|
      {
      let names = seat.uplink.as_deref() == Some(id.as_str()) || seat.filters.iter().any(|filter| crate::presence::filter_names(filter, &id));
      let covers = names || wildcards && seat.filters.iter().any(|filter| crate::presence::filter_covers(filter, &id));
      if !covers
        {
        return false;
        }
      disabled || owner.is_none() || owner.as_deref() != Some(seat.user.as_str())
      });
    self.inner.kernel.detach_uplink(&id, ovms_core::UplinkKind::Mqtt);
    count
    }

  /// MQTT 5 sessions get DISCONNECT reason `0x8B` (server shutting down).
  /// MQTT 3 sessions are closed; that protocol has no server DISCONNECT.
  pub async fn disconnect_all(&self)
    {
    use rmqtt::types::
      {
      Message,
      Reason,
      };
    let shared = self.inner.scx.extends.shared().await;
    for entry in shared.iter()
      {
      if let Some(tx) = entry.tx()
        {
        let _ = tx.unbounded_send(Message::Closed(Reason::ConnectRemoteClose));
        }
      }
    }

  /// Remove the selected seats and kick their rmqtt sessions, clearing the
  /// presence peers and uplink tokens each held. The filter keeps a seat.
  fn drop_sessions(&self, keep: impl Fn(&Seat) -> bool) -> usize
    {
    let taken = self.take(keep);
    let closed = taken.len();
    let mut ids = Vec::with_capacity(taken.len());
    for (client_id, seat) in taken
      {
      self.inner.logged.lock().remove(&client_id);
      crate::presence::forget_client(&self.inner, &client_id);
      crate::presence::drop_held(self.inner.as_ref(), &seat.user, &seat.peers);
      if let Some(vehicle) = seat.uplink.as_deref()
        && self.inner.kernel.uplink_token(vehicle) == Some(seat.token)
        {
        self.inner.kernel.detach_uplink_token(vehicle, seat.token);
        }
      ids.push(seat.rmqtt_id);
      }
    hooks::kick_ids(self.inner.scx.clone(), ids);
    closed
    }

  /// The seats selected by the filter, taken out of the map under the lock.
  fn take(&self, keep: impl Fn(&Seat) -> bool) -> Vec<(String, Seat)>
    {
    let mut seats = self.inner.seats.lock();
    let keys: Vec<String> = seats.iter().filter(|(_, seat)| keep(seat)).map(|(key, _)| key.clone()).collect();
    keys.into_iter().filter_map(|key| seats.remove(&key).map(|seat| (key, seat))).collect()
    }

  /// Listen on an ephemeral loopback port and serve plain MQTT on it (the
  /// tests bind here; production binds through the server).
  pub async fn listen_tcp(&self) -> std::io::Result<SocketAddr>
    {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let local = listener.local_addr()?;
    let broker = self.clone();
    tokio::spawn(async move
      {
      loop
        {
        let Ok((sock, peer)) = listener.accept().await
        else
          {
          break;
          };
        let Some(slot) = broker.acquire()
        else
          {
          broker.inner.note_warn("connection cap");
          drop(sock);
          continue;
          };
        let broker = broker.clone();
        tokio::spawn(async move
          {
          let _slot = slot;
          broker.serve(sock, local, peer, false, None).await;
          });
        }
      });
    Ok(local)
    }

  /// Listen on an ephemeral loopback port and serve TLS MQTT on it, with
  /// the given certificate chain and key.
  pub async fn listen_tls(&self, chain_pem: &str, key_pem: &str) -> Result<SocketAddr, String>
    {
    let acceptor = tls_acceptor(chain_pem, key_pem)?;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.map_err(|err| err.to_string())?;
    let local = listener.local_addr().map_err(|err| err.to_string())?;
    let broker = self.clone();
    tokio::spawn(async move
      {
      loop
        {
        let Ok((sock, peer)) = listener.accept().await
        else
          {
          break;
          };
        let Some(slot) = broker.acquire()
        else
          {
          broker.inner.note_warn("connection cap");
          drop(sock);
          continue;
          };
        let acceptor = acceptor.clone();
        let broker = broker.clone();
        tokio::spawn(async move
          {
          let _slot = slot;
          let handshake = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(sock)).await;
          let Ok(Ok(stream)) = handshake
          else
            {
            return;
            };
          broker.serve(stream, local, peer, true, None).await;
          });
        }
      });
    Ok(local)
    }

  /// Serve one accepted connection: the pre-auth CONNECT deadline and
  /// packet-size cap, then the rmqtt dispatcher for MQTT 3.1.1 or 5. The
  /// connection's maps are cleaned up by `ConnGuard`.
  pub async fn serve<IO>(&self, io: IO, local: SocketAddr, remote: SocketAddr, tls: bool, release: Option<Box<dyn FnOnce() + Send>>)
  where
    IO: AsyncRead + AsyncWrite + Unpin,
    {
    let _guard = ConnGuard
      {
      inner: self.inner.clone(),
      remote,
      };
    if let Some(release) = release
      {
      self.inner.preauth.lock().insert(remote, release);
      }
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    self.inner.connack.lock().insert(remote, tx);
    self.inner.spans.lock().insert(remote, tracing::Span::current());
    self.inner.conn_tls.lock().insert(remote, tls);
    if self.inner.panic_next.swap(false, Ordering::SeqCst)
      {
      // Drop of ConnGuard clears the maps when this task returns. Silence the
      // test hook so a caught panic does not fail the calling test, and so a
      // current-thread runtime keeps accepting the next connection.
      let hook = std::panic::take_hook();
      std::panic::set_hook(Box::new(|_| {}));
      let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| panic!("mqtt connection task")));
      std::panic::set_hook(hook);
      return;
      }
    let max = self.inner.limits.load().max_packet_size;
    let wait = self.inner.limits.load().connect_timeout;
    let deadline = tokio::time::Instant::now() + wait;
    let io = match tokio::time::timeout_at(deadline, cap_header(io, max)).await
      {
      Ok(Ok(io)) => io,
      Ok(Err(err)) =>
        {
        let text = err.to_string();
        if text == "packet too large" || text == "remaining length refused"
          {
          self.inner.note_warn(&text);
          }
        return;
        }
      Err(_) => return,
      };
    let cfg = self.inner.builder(local);
    let scx = self.inner.scx.clone();
    let lid: u16 = if tls { 2 } else { 1 };
    let session = async move
      {
      let dispatcher = Dispatcher::new(io, remote, None, cfg);
      match tokio::time::timeout_at(deadline, dispatcher.mqtt()).await
        {
        Ok(Ok(MqttStream::V3(stream))) =>
          {
          let _ = rmqtt::v3::process(scx, stream, lid).await;
          }
        Ok(Ok(MqttStream::V5(stream))) =>
          {
          let _ = rmqtt::v5::process(scx, stream, lid).await;
          }
        _ => {}
        }
      };
    tokio::pin!(session);
    let sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(sleep);
    let mut authed = false;
    loop
      {
      tokio::select!
        {
        _ = &mut session => break,
        _ = &mut rx, if !authed => authed = true,
        _ = &mut sleep, if !authed => break,
        }
      }
    if let Some(release) = self.inner.preauth.lock().remove(&remote)
      {
      release();
      }
    self.inner.connack.lock().remove(&remote);
    self.inner.spans.lock().remove(&remote);
    self.inner.conn_tls.lock().remove(&remote);
    self.inner.pending.lock().remove(&remote);
    }
  }

struct ConnGuard
  {
  inner: Arc<Inner>,
  remote: SocketAddr,
  }

impl Drop for ConnGuard
  {
  /// Clear the connection's maps and release any pre-auth hook; runs
  /// whatever way the connection task ends, a panic included.
  fn drop(&mut self)
    {
    if let Some(release) = self.inner.preauth.lock().remove(&self.remote)
      {
      release();
      }
    self.inner.connack.lock().remove(&self.remote);
    self.inner.spans.lock().remove(&self.remote);
    self.inner.conn_tls.lock().remove(&self.remote);
    self.inner.pending.lock().remove(&self.remote);
    }
  }

impl ovms_core::SessionWatch for Broker
  {
  /// End every session of an account; the kernel calls this on disable,
  /// delete and password change.
  fn close_user(&self, username: &str) -> usize
    {
    Broker::close_user(self, username)
    }

  /// Kick the sessions that carry this vehicle and detach its uplink.
  fn close_vehicle(&self, vehicle_id: &str) -> usize
    {
    Broker::close_vehicle(self, vehicle_id)
    }

  /// The vehicle ended for a reason: `deleted` also ends the sessions whose
  /// filter merely covers the owner's whole tree.
  fn end_vehicle(&self, vehicle_id: &str, reason: &'static str) -> usize
    {
    Broker::close_vehicle_sessions(self, vehicle_id, reason == "deleted")
    }

  /// Drop the sessions that hold one credential id.
  fn close_credential(&self, credential_id: &str)
    {
    self.drop_sessions(|seat| seat.credential == credential_id);
    }

  /// Drop the password-credential sessions of an account.
  fn close_password(&self, username: &str)
    {
    self.drop_sessions(|seat| seat.user.eq_ignore_ascii_case(username) && seat.credential.starts_with("password:"));
    }
  }

/// The one ingest worker: history records go to the core's bounded write
/// queue, push bodies to the notification path. A full channel drops the
/// publish and counts it (SPEC §8.1, D25).
fn start_ingest(inner: Arc<Inner>, mut rx: tokio::sync::mpsc::Receiver<Ingest>)
  {
  tokio::spawn(async move
    {
    while let Some(job) = rx.recv().await
      {
      match job
        {
        Ingest::History
          {
          vehicle,
          record_type,
          record_number,
          lifetime,
          age,
          data,
          } =>
          {
          // SPEC §7.5: the aged record is unacknowledged, so it joins the
          // same bounded write queue as an MP `H` record. A full queue
          // drops, counts and warns inside the core.
          if let Err(err) = inner.kernel.queue_aged_history(&vehicle, &record_type, record_number, lifetime, age, &data)
            {
            tracing::info!(target: "mqtt", "history record dropped: {err}");
            }
          }
        Ingest::Push
          {
          vehicle,
          cid,
          body,
          } => crate::notify::apply_push(inner.as_ref(), vehicle, cid, &body).await,
        }
      }
    });
  }

/// Install the rustls ring provider once per process.
fn install_ring()
  {
  static ONCE: std::sync::Once = std::sync::Once::new();
  ONCE.call_once(||
    {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    });
  }

/// A rustls server acceptor from a PEM chain and key; TLS 1.2 and 1.3, no
/// client certificates.
fn tls_acceptor(chain_pem: &str, key_pem: &str) -> Result<tokio_rustls::TlsAcceptor, String>
  {
  install_ring();
  let certs = rustls_pemfile::certs(&mut chain_pem.as_bytes()).collect::<Result<Vec<_>, _>>().map_err(|err| err.to_string())?;
  let key = rustls_pemfile::private_key(&mut key_pem.as_bytes()).map_err(|err| err.to_string())?.ok_or_else(|| "tls key".to_string())?;
  #[allow(deprecated)]
  let provider = Arc::new(rustls::crypto::ring::default_provider());
  let config = rustls::ServerConfig::builder_with_provider(provider)
    .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
    .map_err(|err| err.to_string())?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|err| err.to_string())?;
  Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
  }

/// Read the fixed header and refuse a remaining length over `max` before the
/// CONNECT timer. The bytes are replayed for the codec.
async fn cap_header<IO>(mut io: IO, max: u32) -> std::io::Result<Prefixed<IO>>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  use tokio::io::AsyncReadExt;
  let mut hdr = [0u8; 5];
  let mut n = 0usize;
  loop
    {
    if n >= 2
      && let Some((remaining, used)) = mqtt_varint(&hdr[1..n])
      {
      let header = 1 + used;
      if remaining > max || remaining.saturating_add(header as u32) > max
        {
        let bomb = used == 4 && hdr[1..5] == [0x80, 0x80, 0x80, 0x7f];
        let message = if bomb { "remaining length refused" } else { "packet too large" };
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, message));
        }
      return Ok(Prefixed
        {
        head: hdr[..header].to_vec(),
        pos: 0,
        io,
        });
      }
    if n == 5
      {
      return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "mqtt header"));
      }
    let got = io.read(&mut hdr[n..n + 1]).await?;
    if got == 0
      {
      return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "mqtt header"));
      }
    n += got;
    }
  }

/// The length varint of one MQTT packet, as `(value, bytes consumed)`, or
/// `None` when it is incomplete or over four bytes.
fn mqtt_varint(buf: &[u8]) -> Option<(u32, usize)>
  {
  let mut value = 0u32;
  let mut shift = 0;
  for (index, byte) in buf.iter().copied().enumerate()
    {
    if index == 4
      {
      return None;
      }
    value |= u32::from(byte & 0x7f) << shift;
    if byte & 0x80 == 0
      {
      return Some((value, index + 1));
      }
    shift += 7;
    }
  None
  }

struct Prefixed<IO>
  {
  head: Vec<u8>,
  pos: usize,
  io: IO,
  }

impl<IO> AsyncRead for Prefixed<IO>
where
  IO: AsyncRead + Unpin,
  {
  /// Read the replayed header first, then hand the stream through.
  fn poll_read(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>>
    {
    let this = self.get_mut();
    if this.pos < this.head.len()
      {
      let n = std::cmp::min(buf.remaining(), this.head.len() - this.pos);
      buf.put_slice(&this.head[this.pos..this.pos + n]);
      this.pos += n;
      return std::task::Poll::Ready(Ok(()));
      }
    std::pin::Pin::new(&mut this.io).poll_read(cx, buf)
    }
  }

impl<IO> AsyncWrite for Prefixed<IO>
where
  IO: AsyncWrite + Unpin,
  {
  /// Pass-through to the wrapped stream.
  fn poll_write(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>>
    {
    std::pin::Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

  /// Pass-through to the wrapped stream.
  fn poll_flush(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>>
    {
    std::pin::Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

  /// Pass-through to the wrapped stream.
  fn poll_shutdown(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>>
    {
    std::pin::Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
  }
