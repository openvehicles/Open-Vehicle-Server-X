// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The core handle later rounds call: LiveStore, hubs, registry, commands, history.

use std::collections::
  {
  BTreeMap,
  HashMap,
  };
use std::num::NonZeroU32;
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use arc_swap::ArcSwap;
use governor::
  {
  Quota,
  RateLimiter,
  };
use ovms_store::
  {
  AddData,
  CoreStore,
  HistoryRecord,
  HistoryStore,
  NewHistory,
  };
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::access::
  {
  AccessActor,
  AccessLog,
  };
use crate::command::
  {
  CommandReply,
  CommandRequest,
  CommandRouter,
  Finished,
  ModuleUplink,
  SubmitResult,
  };
use crate::error::CoreError;
use crate::escape_log_message;
use crate::groups::Groups;
use crate::hub::
  {
  Hubs,
  Subscription,
  };
use crate::limits::
  {
  CoreLimits,
  clamp_history_lifetime_days,
  };
use crate::live::
  {
  LiveStore,
  LiveWrite,
  MetricEntry,
  Source,
  };
use crate::model::
  {
  metric_view,
  Change,
  Event,
  GroupMessage,
  Interface,
  NotifyKind,
  PeerRole,
  PeerEnd,
  UplinkKind,
  };
use crate::names::
  {
  cut_value,
  metric_name_to_path,
  segment_ok,
  };
use crate::notify::
  {
  notification_record,
  prepare_notification,
  };
use crate::persist::Persist;
use crate::registry::Registry;
use crate::utilisation::
  {
  Utilisation,
  UTILISATION_TYPE,
  utilisation_window,
  };
use crate::vece::Vece;

const CONNECTED: &str = "s/v2/connected";
/// One bucket per vehicle. A flood of vehicle ids cannot grow it without
/// bound; a full map refuses the new key rather than resetting the rest.
const NOTIFY_KEYS: usize = 65_536;
const NOTIFY_STALE: Duration = Duration::from_secs(120);

struct NotifyBucket
  {
  limiter: RateLimiter<governor::state::NotKeyed, governor::state::InMemoryState, governor::clock::DefaultClock>,
  used: std::time::Instant,
  }

struct NotifyRates
  {
  per_minute: u32,
  buckets: HashMap<String, NotifyBucket>,
  warned: HashMap<String, std::time::Instant>,
  }

pub struct PushJob
  {
  pub username: String,
  pub vehicle_id: String,
  pub notification: crate::model::Notification,
  }

/// The hook that deletes the files of a removed account from disk
/// (SPEC §26.8). Named so the field's type stays readable.
type FileSweep = std::sync::Arc<dyn Fn(Vec<String>) + Send + Sync>;

struct Inner
  {
  live: LiveStore,
  hubs: Hubs,
  registry: Registry,
  commands: CommandRouter,
  /// SPEC §8.4 "Access log": the coalescing writer for `view` rows and the
  /// immediate writer for the other kinds.
  access: std::sync::Arc<AccessLog>,
  history: HistoryStore,
  groups: Groups,
  /// SPEC §7.5: the bounded write queue for unacknowledged history records.
  /// The server takes the receiver once (`take_history_inbox`) and runs the
  /// writer task that batches up to `HISTORY_WRITE_BATCH` rows per transaction.
  history_tx: mpsc::Sender<NewHistory>,
  history_inbox: Mutex<Option<mpsc::Receiver<NewHistory>>>,
  /// The size the write queue was created with (round A15).
  history_capacity: usize,
  /// Records the queue could not take: the `records_dropped` site of §7.1.
  history_dropped: AtomicU64,
  /// SEC0-5: the bytes the queue accounting currently holds for the
  /// records waiting in the write queue, against
  /// `history_queue_bytes`. Reserved on enqueue, released when the writer
  /// takes the record out (`release_history_record`).
  history_bytes_held: AtomicU64,
  /// SPEC §7.5, decision D25: how many records of each vehicle are waiting
  /// in the write queue, and the per-vehicle drop counts. The share is read
  /// once at startup, with the queue.
  history_queued_by_vehicle: Mutex<HashMap<String, VehicleQueue>>,
  /// The per-vehicle share the queue was created with. `0` means no share.
  history_per_vehicle: usize,
  /// Round A15, debug instrumentation: the records the queue has seen
  /// (accepted or dropped on arrival), of them the per-message log records.
  history_queued: AtomicU64,
  history_queued_log: AtomicU64,
  history_written: AtomicU64,
  /// The rate-limited WARN for dropped history records: one line per minute
  /// plus the count dropped since the last line (SPEC §7.5, §13).
  history_warn: Mutex<HistoryWarn>,
  /// Test hook for the account-removal cascade (SPEC §9.1): while set, the
  /// HistoryStore deletes of a removed vehicle fail, so a test can prove the
/// answer stays `204` and one ERROR line is written.
  history_fail: std::sync::atomic::AtomicBool,
  /// SPEC §26.8: the files whose last attachment row went with a removed
  /// account. The store returns the sha256 list; the server deletes the
  /// files from disk after the transaction commits. A missing file is not
  /// an error. The default does nothing, so a core without a file store
  /// still removes the account.
  file_sweep: Mutex<Option<FileSweep>>,
  /// Test hook for the write queue (SPEC §7.5): while set, the writer task
  /// parks before it takes a record, so a test can fill the queue.
  history_pause: tokio::sync::watch::Sender<bool>,
  limits: Arc<ArcSwap<CoreLimits>>,
  push: mpsc::Sender<PushJob>,
  push_inbox: Mutex<Option<mpsc::Receiver<PushJob>>>,
  push_dropped: AtomicU64,
  /// SPEC §14: `notification_sends_per_minute_per_vehicle`, the cap of
  /// `vehicle.notify.send` only. A module notification is never rate-limited
  /// (SPEC §7.3, Perl parity), so the gate is checked by source.
  notify_rates: Mutex<NotifyRates>,
  /// SPEC §7.5: the MP link utilisation counters, flushed once a minute.
  utilisation: Utilisation,
  /// SPEC §7.3: the VECE tables for `PE` expansion. The server sets the
  /// embedded tables at start and on reload, so `[notify] vece_dir`
  /// applies without a restart.
  vece: parking_lot::RwLock<Arc<Vece>>,
  /// SPEC §7.6: the in-memory half of the persisted vehicle state: the
  /// paranoid slots, the tokens, the dirty set and the wake.
  persist: Persist,
  watch: Mutex<Arc<dyn SessionWatch>>,
  }

/// Round A15, SPEC §7.5, §14: the unacknowledged-history write queue holds
/// this many records, `[history] queue_records` in the config. The default
/// follows the measured 10k MariaDB soak (round A15): records arrive at
/// about 520 a second in steady state (about 400 of them log records), so
/// the old 1024 filled in two seconds and every DB stall became a drop. At
/// 8192 the queue holds about 16 seconds of full-arrival traffic and
/// drains well inside the 30 s shutdown deadline.
pub const HISTORY_QUEUE: usize = 8192;

/// SEC0-5, SPEC §7.5: the default byte budget of the same queue,
/// `[history] queue_bytes` (64 MiB). The record count alone bounds the
/// queue at about 4.8 GB of heap in the worst case (8192 records of 65,535
/// bytes each, the MP line cap); the byte budget bounds the queued payload
/// at 64 MiB. `0` disables the byte budget.
pub const HISTORY_QUEUE_BYTES: usize = 67_108_864;

/// SEC0-5: the bytes the queue accounting charges for one record: its
/// payload text plus the vehicle id and record type texts, and a fixed
/// share for the rest of the row (the numbers and the `String` headers).
/// The enqueue and the release sides both measure with this, so the
/// accounting balances.
pub fn history_record_bytes(record: &NewHistory) -> u64
  {
  let bytes = record.data.len()
    .saturating_add(record.vehicle_id.len())
    .saturating_add(record.record_type.len())
    .saturating_add(64);
  u64::try_from(bytes).unwrap_or(u64::MAX)
  }

/// SPEC §7.5, decision D25: the default per-vehicle share of the `H` write
/// queue, `[history] queue_records_per_vehicle`. A record over its vehicle's
/// share is dropped and counted, so one flooding module cannot fill the
/// queue for the others. Read once at startup, like the queue.
pub const HISTORY_PER_VEHICLE: usize = 256;

/// One writer transaction inserts up to this many rows (SPEC §7.5, §14).
pub const HISTORY_WRITE_BATCH: usize = 50;

/// SPEC §7.5, decision D25: one vehicle's records waiting in the write
/// queue, and how many of its records the share has dropped.
#[derive(Default)]
struct VehicleQueue
  {
  queued: usize,
  dropped: u64,
  }

/// The governor gate for the queue-full WARN. One line per minute, the same
/// shape as the log's rate-limited WARNs (SPEC §13).
struct HistoryWarn
  {
  limiter: RateLimiter<governor::state::NotKeyed, governor::state::InMemoryState, governor::clock::DefaultClock>,
  since: u64,
  }

/// MP and HTTP sessions close themselves when the core asks. The default does nothing.
/// The close methods return how many live sessions they ended, so the
/// account-removal cascade can log `sessions closed=<n>` (SPEC §9.1).
pub trait SessionWatch: Send + Sync
  {
  /// The count of this principal's live sessions the board closed (the
  /// account-removal cascade logs it, SPEC §9.1).
  fn close_user(&self, _username: &str) -> usize
    {
    0
    }
  /// The count of this vehicle's live sessions the board closed.
  fn close_vehicle(&self, _vehicle_id: &str) -> usize
    {
    0
    }
  /// Vehicle access ended. `reason` is a `/api/v2/ws` `subscription.end` reason:
  /// `deleted` when the vehicle is gone, `unavailable` when access is lost.
  /// The default closes sessions the same way as [`close_vehicle`].
  fn end_vehicle(&self, vehicle_id: &str, _reason: &'static str) -> usize
    {
    self.close_vehicle(vehicle_id)
    }
  /// One grantee lost one vehicle (a grant revoked, expired, or ended by an
  /// owner change or a disable). The default ends every session of the
  /// vehicle, which is more than the grantee's; a board that can tell the
  /// seats apart overrides it.
  fn end_grant(&self, _grantee: &str, vehicle_id: &str) -> usize
    {
    self.end_vehicle(vehicle_id, "unavailable")
    }
  /// SPEC §25 decision 22: the vehicle's owner changed. The module's MP and
  /// MQTT sessions close (the topic prefix and the credentials' user
  /// change) and the old owner's app sessions for the vehicle close; the
  /// module reconnects by itself. The default closes the vehicle like
  /// [`SessionWatch::end_vehicle`].
  fn moved_vehicle(&self, vehicle_id: &str, _old_owner: &str) -> usize
    {
    self.end_vehicle(vehicle_id, "unavailable")
    }
  /// An API key (or other credential id, `apikey:<id>`) was revoked.
  fn close_credential(&self, _credential_id: &str) {}
  /// The account password changed. MQTT sessions that authenticated with that
  /// password close. API-key sessions stay.
  fn close_password(&self, _username: &str) {}
  }

struct IdleWatch;

impl SessionWatch for IdleWatch {}

#[derive(Clone)]
pub struct Core
  {
  inner: Arc<Inner>,
  }

impl Core
  {
  /// Open the core over a store and history store: the registry loads, the
  /// command router, the write queues and the notification gate are built.
  pub async fn open(store: CoreStore, history: HistoryStore, limits: CoreLimits) -> Result<Self, CoreError>
    {
    let limits = Arc::new(ArcSwap::from_pointee(limits));
    let live = LiveStore::new();
    let hubs = Hubs::new();
    let persist = Persist::new();
    let registry = Registry::load(store.clone(), live.clone(), hubs.clone(), persist.clone(), limits.clone()).await?;
    let access = Arc::new(AccessLog::new(store.clone()));
    let commands = CommandRouter::new(store, registry.clone(), limits.clone(), access.clone());
    let queue = limits.load().push_queue.max(1);
    let history_capacity = limits.load().history_queue.max(1);
    let (tx, rx) = mpsc::channel(queue);
    let (history_tx, history_rx) = mpsc::channel(history_capacity);
    Ok(Self
      {
      inner: Arc::new(Inner
        {
        live,
        hubs,
        registry,
        commands,
        access,
        history,
        groups: Groups::new(),
        history_tx,
        history_inbox: Mutex::new(Some(history_rx)),
        history_capacity,
        history_dropped: AtomicU64::new(0),
        history_bytes_held: AtomicU64::new(0),
        history_queued_by_vehicle: Mutex::new(HashMap::new()),
        history_per_vehicle: limits.load().history_queue_per_vehicle,
        history_queued: AtomicU64::new(0),
        history_queued_log: AtomicU64::new(0),
        history_written: AtomicU64::new(0),
        history_warn: Mutex::new(HistoryWarn
          {
          limiter: RateLimiter::direct(Quota::per_minute(NonZeroU32::new(1).expect("1"))),
          since: 0,
          }),
        history_fail: std::sync::atomic::AtomicBool::new(false),
        file_sweep: Mutex::new(None),
        history_pause: tokio::sync::watch::channel(false).0,
        limits,
        push: tx,
        push_inbox: Mutex::new(Some(rx)),
        push_dropped: AtomicU64::new(0),
        notify_rates: Mutex::new(NotifyRates
          {
          per_minute: 0,
          buckets: HashMap::new(),
          warned: HashMap::new(),
          }),
        utilisation: Utilisation::new(),
        vece: parking_lot::RwLock::new(Arc::new(Vece::embedded())),
        persist,
        watch: Mutex::new(Arc::new(IdleWatch)),
        }),
      })
    }

  /// Swap in new limits; readers load them per operation (hot reload).
  pub fn set_limits(&self, limits: CoreLimits)
    {
    self.inner.limits.store(Arc::new(limits));
    }

  /// A copy of the current limits.
  pub fn limits(&self) -> CoreLimits
    {
    self.inner.limits.load().as_ref().clone()
    }

  /// The live metrics and retained topics.
  pub fn live(&self) -> &LiveStore
    {
    &self.inner.live
    }

  /// The registry cache.
  pub fn registry(&self) -> &Registry
    {
    &self.inner.registry
    }

  /// The command router.
  pub fn commands(&self) -> &CommandRouter
    {
    &self.inner.commands
    }

  /// SPEC §8.4 "Access log": the coalescing writer. The HTTP handlers
  /// record the allow-listed reads, the command router the non-owner
  /// commands, and the server's flush loop writes the dirty `view` rows at
  /// most once a minute and at shutdown.
  pub fn access_log(&self) -> &AccessLog
    {
    &self.inner.access
    }

  /// The vehicle hubs.
  pub fn hubs(&self) -> &Hubs
    {
    &self.inner.hubs
    }

  /// SPEC §7.6: the in-memory half of the persisted vehicle state. The
  /// flush executor (the server's writer task) and the MP session paths
  /// use it.
  pub fn persist(&self) -> &Persist
    {
    &self.inner.persist
    }

  /// Take the push inbox once. Stage 3 drains it. Further calls return `None`.
  pub fn take_push_inbox(&self) -> Option<mpsc::Receiver<PushJob>>
    {
    self.inner.push_inbox.lock().take()
    }

  /// Push jobs the queue could not take.
  pub fn push_dropped(&self) -> u64
    {
    self.inner.push_dropped.load(Ordering::Relaxed)
    }

  /// The only announcing writer. One event, or none when the write is refused
  /// or an MP metric is ignored under an MQTT uplink.
  pub fn apply(&self, change: Change) -> Result<bool, CoreError>
    {
    match change
      {
      Change::Metric
        {
        vehicle,
        path,
        value,
        source,
        updated,
        ..
        } => self.apply_metric(vehicle, path, value, source, updated),
      Change::Presence
        {
        username,
        vehicle,
        presence,
        } =>
        {
        self.inner.hubs.emit(&username, &vehicle, Event::Presence(presence));
        Ok(true)
        }
      Change::Notification
        {
        username,
        vehicle,
        notification,
        source,
        } =>
        {
        self.inner.hubs.emit(&username, &vehicle, Event::Notification
          {
          note: notification,
          source,
          });
        Ok(true)
        }
      Change::CommandResult
        {
        username,
        vehicle,
        done,
        } =>
        {
        self.inner.hubs.emit(&username, &vehicle, Event::CommandResult(done));
        Ok(true)
        }
      Change::Group
        {
        username,
        vehicle,
        message,
        } =>
        {
        self.inner.hubs.emit(&username, &vehicle, Event::Group(message));
        Ok(true)
        }
      }
    }

  /// The metric arm of [`Self::apply`]: validate, refuse a disabled vehicle
  /// or owner, suppress an MP metric under an MQTT uplink, cut the value,
  /// store, and announce.
  fn apply_metric(&self, vehicle: String, path: String, value: String, source: Source, updated: i64) -> Result<bool, CoreError>
    {
    if path.split('/').any(|segment| !segment_ok(segment))
      {
      return Err(CoreError::Invalid("metric path".to_string()));
      }
    let cached = self.inner.registry.vehicle(&vehicle).ok_or(CoreError::NotFound)?;
    if cached.disabled
      {
      return Err(CoreError::Disabled);
      }
    let owner_disabled = self.inner.registry.user(&cached.owner_username).is_some_and(|user| user.disabled);
    if owner_disabled
      {
      return Err(CoreError::Disabled);
      }
    let username = cached.owner_username;
    let vehicle = cached.vehicle_id;
    if source == Source::Mp && self.inner.hubs.suppress_mp(&username, &vehicle)
      {
      return Ok(false);
      }
    let (value, trimmed) = cut_value(&value);
    if trimmed
      {
      self.inner.live.note_truncated();
      }
    let topic = format!("ovms/{username}/{vehicle}/metric/{path}");
    let limits = self.limits();
    let write = if value.is_empty()
      {
      None
      }
    else
      {
      Some(LiveWrite::Metric(MetricEntry
        {
        value: value.clone(),
        updated,
        source,
        stale: false,
        }))
      };
    let effect = self.inner.live.set(&topic, write, &limits).map_err(|err| match err
      {
      crate::live::LiveError::Invalid(text) => CoreError::Invalid(text),
      crate::live::LiveError::Limit(limit) => CoreError::Limit(limit),
      })?;
    self.inner.hubs.touch_uplink(&username, &vehicle, updated);
    // SPEC §7.6: a change marks the vehicle dirty for the persisted-records
    // writer, and advances its persisted `last_update` with the change.
    self.inner.persist.mark_dirty(&vehicle.to_ascii_lowercase(), updated);
    let event = match effect
      {
      crate::live::SetEffect::Deleted => Event::Metrics
        {
        set: Vec::new(),
        del: vec![path],
        source,
        },
      crate::live::SetEffect::Stored
        {
        metric,
        } =>
        {
        let Some(entry) = metric
        else
          {
          return Ok(true);
          };
        Event::Metrics
          {
          set: vec![metric_view(&path, entry)],
          del: Vec::new(),
          source,
          }
        }
      };
    self.inner.hubs.emit(&username, &vehicle, event);
    Ok(true)
    }

  /// A subscription on one vehicle: snapshot plus broadcast (SPEC §6).
  pub fn subscribe(&self, username: &str, vehicle: &str) -> Subscription
    {
    self.inner.hubs.subscribe(username, vehicle, self.inner.live.clone())
    }

  /// An app peer with the address as its client id (SPEC §7.2).
  pub fn add_peer(&self, username: &str, vehicle: &str, interface: Interface, role: PeerRole, address: &str, at: i64) -> u64
    {
    self.inner.hubs.add_peer(username, vehicle, interface, role, address, at)
    }

  /// An app peer carrying the client's own identifier (SPEC §7.2).
  pub fn add_peer_client(&self, username: &str, vehicle: &str, interface: Interface, role: PeerRole, end: PeerEnd, at: i64) -> u64
    {
    self.inner.hubs.add_peer_client(username, vehicle, interface, role, end, at)
    }

  /// Name a peer that did not name itself (SPEC §7.2, owner 2026-12-19).
  pub fn name_peer(&self, username: &str, vehicle: &str, id: u64, client_name: &str) -> bool
    {
    self.inner.hubs.name_peer(username, vehicle, id, client_name)
    }

  /// A peer went away.
  pub fn remove_peer(&self, username: &str, vehicle: &str, id: u64)
    {
    self.inner.hubs.remove_peer(username, vehicle, id);
    }

  /// The `Z<n>` count for one vehicle (SPEC §7.2).
  pub fn app_peer_count(&self, username: &str, vehicle: &str) -> u64
    {
    self.inner.hubs.app_peer_count(username, vehicle)
    }

  /// The MQTT return is the uplink token. Detach with [`detach_uplink_token`]
  /// is a no-op once a newer MQTT uplink has attached. MP returns 0.
  /// A module session came up: the hub link, the command lane, the stale
  /// marks and the `s/v2/connected` metric all follow (SPEC §7.6).
  pub fn attach_uplink(&self, vehicle: &str, kind: UplinkKind, peer: Option<String>, at: i64, uplink: Arc<dyn ModuleUplink>) -> u64
    {
    let Some(cached) = self.inner.registry.vehicle(vehicle)
    else
      {
      return 0;
      };
    let username = cached.owner_username;
    let vehicle = cached.vehicle_id;
    let (change, token) = self.inner.hubs.attach(&username, &vehicle, kind, peer, at);
    self.inner.commands.attach_module(&vehicle, kind, uplink);
    if change.went_offline
      {
      self.inner.live.mark_stale(&username, &vehicle);
      }
    else
      {
      self.inner.live.note_online(&username, &vehicle);
      }
    let _ = self.apply(Change::Presence
      {
      username: username.clone(),
      vehicle: vehicle.clone(),
      presence: change.presence,
      });
    if let Some(up) = change.v2_connected
      {
      let value = if up
        {
        "yes"
        }
      else
        {
        "no"
        };
      let _ = self.apply(Change::Metric
        {
        username,
        vehicle,
        path: CONNECTED.to_string(),
        value: value.to_string(),
        source: Source::Server,
        updated: at,
        });
      }
    token
    }

  /// The current MQTT uplink token, for the detach check.
  pub fn uplink_token(&self, vehicle: &str) -> Option<u64>
    {
    let cached = self.inner.registry.vehicle(vehicle)?;
    self.inner.hubs.mqtt_token(&cached.owner_username, &cached.vehicle_id)
    }

  /// Detach this MQTT uplink only when `token` is still current.
  pub fn detach_uplink_token(&self, vehicle: &str, token: u64)
    {
    let Some(cached) = self.inner.registry.vehicle(vehicle)
    else
      {
      return;
      };
    let Some(change) = self.inner.hubs.detach_mqtt_token(&cached.owner_username, &cached.vehicle_id, token)
    else
      {
      return;
      };
    let username = cached.owner_username;
    let vehicle = cached.vehicle_id;
    self.inner.commands.detach_module(&vehicle, UplinkKind::Mqtt);
    if change.went_offline
      {
      self.inner.live.mark_stale(&username, &vehicle);
      // SPEC §7.6: the vehicle's dirty rows are written at once when the
      // module uplink drops.
      self.inner.persist.wake();
      }
    let _ = self.apply(Change::Presence
      {
      username: username.clone(),
      vehicle: vehicle.clone(),
      presence: change.presence,
      });
    if let Some(up) = change.v2_connected
      {
      let value = if up { "yes" } else { "no" };
      let _ = self.apply(Change::Metric
        {
        username,
        vehicle,
        path: CONNECTED.to_string(),
        value: value.to_string(),
        source: Source::Server,
        updated: wall_ms(),
        });
      }
    }

  /// An uplink of one kind dropped, whatever the generation token.
  pub fn detach_uplink(&self, vehicle: &str, kind: UplinkKind)
    {
    let Some(cached) = self.inner.registry.vehicle(vehicle)
    else
      {
      return;
      };
    let username = cached.owner_username;
    let vehicle = cached.vehicle_id;
    let Some(change) = self.inner.hubs.detach(&username, &vehicle, kind)
    else
      {
      return;
      };
    self.inner.commands.detach_module(&vehicle, kind);
    if change.went_offline
      {
      self.inner.live.mark_stale(&username, &vehicle);
      // SPEC §7.6: the vehicle's dirty rows are written at once when the
      // module uplink drops.
      self.inner.persist.wake();
      }
    let _ = self.apply(Change::Presence
      {
      username: username.clone(),
      vehicle: vehicle.clone(),
      presence: change.presence,
      });
    if let Some(up) = change.v2_connected
      {
      let value = if up { "yes" } else { "no" };
      let _ = self.apply(Change::Metric
        {
        username,
        vehicle,
        path: CONNECTED.to_string(),
        value: value.to_string(),
        source: Source::Server,
        updated: wall_ms(),
        });
      }
    }

  /// `false` when the notification is dropped (`DMC`). The cap is here,
  /// not in a handler: HTTP, MP `P` and MQTT `notify/…` all land on this
  /// one path. SPEC §7.3 (Perl parity, §25 decision 18): a notification
  /// from a module is never rate-limited, so the per-vehicle budget is
  /// charged for `vehicle.notify.send` only, which is the `Source::Server`
  /// caller. The server's own alerts (the MP auth alerts) ride the same
  /// source and are one notification per vehicle state change.
  /// Deliver one notification (SPEC §7.3, §7.5, §33.2). The id is decided
  /// here, once, before the push job is queued: the history form
  /// `<unix seconds>-<record number>` when the notification will be stored,
  /// else the counter form the live list uses. The record number is taken
  /// here too, for the same reason. Answers the id of the delivered
  /// notification, `None` when the `DMC:` rule dropped it.
  pub fn notify(&self, vehicle: &str, kind: NotifyKind, subtype: &str, text: &str, at: i64, source: Source) -> Result<Option<String>, CoreError>
    {
    let cached = self.inner.registry.vehicle(vehicle).ok_or(CoreError::NotFound)?;
    let vece = self.inner.vece.read().clone();
    let Some(mut note) = prepare_notification(kind, subtype, text, at, &vece)
      else
      {
      return Ok(None);
      };
    if source == Source::Server
      {
      let per_minute = self.inner.limits.load().notification_sends_per_minute_per_vehicle;
      if !admit_notify(&self.inner.notify_rates, &cached.vehicle_id, per_minute)
        {
        return Err(CoreError::Limit(crate::limits::LiveLimit::NotificationsPerVehicle));
        }
      }
    // SPEC §33.2: the id, before the push job is queued. The record number
    // is spent only when the notification will be stored, and the history
    // write below reuses it, so the stored row and the push carry it too.
    let limits = self.limits();
    let record_number = if self.inner.history.enabled() && limits.notification_days > 0
      {
      Some(crate::notify::take_notification_record())
      }
    else
      {
      None
      };
    note.id = match record_number
      {
      Some(number) => format!("{}-{number}", note.at.div_euclid(1000)),
      None => self.inner.hubs.next_note_id(&cached.owner_username, &cached.vehicle_id),
      };
    let job = PushJob
      {
      username: cached.owner_username.clone(),
      vehicle_id: cached.vehicle_id.clone(),
      notification: note.clone(),
      };
    if self.inner.push.try_send(job).is_err()
      {
      let count = self.inner.push_dropped.fetch_add(1, Ordering::Relaxed) + 1;
      // One rate-limited WARN for a burst of refusals: the first, then every
      // 100th (SPEC §11, review 3 S6). The live fan-out still happens.
      if count == 1 || count.is_multiple_of(100)
        {
        tracing::warn!(target: "core", "push queue full; notification refused ({count} refused)");
        }
      }
    self.inner.hubs.push_notification(&cached.owner_username, &cached.vehicle_id, note.clone());
    // SPEC §7.5, §26.14: the notification history, after the drop and the
    // expansion above, so a `DMC:` drop is never stored. It joins the `H`
    // write queue and never blocks this path: a full queue drops the row
    // and counts it, and the notification is still delivered.
    if let Some(number) = record_number
      {
      self.record_notification(&cached.vehicle_id, &note, number, &limits);
      }
    let id = note.id.clone();
    self.apply(Change::Notification
      {
      username: cached.owner_username,
      vehicle: cached.vehicle_id,
      notification: note,
      source,
      })?;
    Ok(Some(id))
    }

  /// A vehicle posts a group message; the member tokens come back for delivery.
  pub fn publish_group(&self, vehicle: &str, group: &str, text: &str, at: i64) -> Result<Vec<String>, CoreError>
    {
    let cached = self.inner.registry.vehicle(vehicle).ok_or(CoreError::NotFound)?;
    let members = self.inner.groups.publish(&cached.vehicle_id, group, text, at)?;
    self.apply(Change::Group
      {
      username: cached.owner_username.clone(),
      vehicle: cached.vehicle_id.clone(),
      message: GroupMessage
        {
        vehicle_id: cached.vehicle_id,
        group: group.to_string(),
        text: text.to_string(),
        at,
        },
      })?;
    Ok(members)
    }

  /// A subscriber joins a group (SPEC §8.1).
  pub fn subscribe_group(&self, group: &str, token: &str) -> Result<(), CoreError>
    {
    self.inner.groups.subscribe(group, token)
    }

  /// A subscriber leaves a group.
  pub fn unsubscribe_group(&self, group: &str, token: &str)
    {
    self.inner.groups.unsubscribe(group, token);
    }

  /// The history store (`HistoryStore::none` with `backend = "none"`).
  pub fn history(&self) -> &HistoryStore
    {
    &self.inner.history
    }

  /// SPEC §7.5, §26.14: write the delivered notification as a
  /// `*-Log-Notification` record through the bounded `H` queue. Nothing is
  /// written with `history.backend = "none"` or with `notification_days`
  /// at 0, both read at use time so a reload applies to the next
  /// notification. The record number was taken before the push job was
  /// queued (SPEC §33.2), with the same `limits`, so that a reload between
  /// the two cannot give an id without a record.
  /// The queue drop is counted like any other history drop.
  fn record_notification(&self, vehicle_id: &str, note: &crate::model::Notification, record_number: u16, limits: &crate::limits::CoreLimits)
    {
    let Some(record) = notification_record(vehicle_id, note, record_number, limits.notification_days, limits.history_max_lifetime_days, true)
      else
      {
      return;
      };
    let _ = self.queue_history(&record);
    }

  /// SPEC §33.12: store the message of an admin broadcast as a notification
  /// of each vehicle given, so that its notification list shows it. Only the
  /// record is written: the broadcast itself sends the pushes, and connected
  /// apps get nothing, because their phones have the push already.
  pub fn record_broadcast(&self, vehicles: &[String], kind: NotifyKind, text: &str, at: i64)
    {
    let limits = self.limits();
    if !self.inner.history.enabled() || limits.notification_days == 0
      {
      return;
      }
    let Some(note) = self.prepare(kind, "", text, at)
      else
      {
      return;
      };
    for vehicle in vehicles
      {
      self.record_notification(vehicle, &note, crate::notify::take_notification_record(), &limits);
      }
    }

  /// SPEC §7.5, §26.14: the history writer committed stored records of
  /// `vehicle`. The stored-list subscriptions read the store, so their wake
  /// must follow the commit: a delivered notification emits its hub event
  /// while the record only sits in the bounded write queue, and a
  /// subscription that re-read before the writer's INSERT landed saw
  /// nothing and went quiet (the MariaDB e2e `ui-notify` failure). One
  /// event per committing batch and vehicle; the writer calls it.
  pub fn history_committed(&self, vehicle: &str)
    {
    let Some(cached) = self.inner.registry.vehicle(vehicle)
      else
      {
      return;
      };
    self.inner.hubs.emit(&cached.owner_username, &cached.vehicle_id, Event::History);
    }

  /// SPEC §7.3: the one notification preparation, with the server's VECE
  /// tables. MQTT (§8.2) asks it for its own module-publish text;
  /// [`Self::notify`] uses it for every fan-out.
  pub fn prepare(&self, kind: NotifyKind, subtype: &str, text: &str, at: i64) -> Option<crate::model::Notification>
    {
    let vece = self.inner.vece.read().clone();
    prepare_notification(kind, subtype, text, at, &vece)
    }

  /// Install the VECE tables. The server calls it at start with the
  /// embedded files and on reload with `[notify] vece_dir` when set (SPEC
  /// §7.3, §12).
  pub fn set_vece(&self, vece: Vece)
    {
    *self.inner.vece.write() = Arc::new(vece);
    }

  /// Count one MP line's wire bytes for the utilisation history (SPEC
  /// §7.5). `rx` is what the server received from the client, `tx` what it
  /// sent to it. A batch client is not counted.
  pub fn utilise(&self, vehicle: &str, kind: crate::utilisation::ClientKind, rx: u64, tx: u64)
    {
    self.inner.utilisation.count(vehicle, kind, rx, tx);
    }

  /// SPEC §7.5: add the drained counters to the four `*-OVM-Utilisation`
  /// rows of the current UTC day, added on duplicate, expiry the next UTC
  /// midnight (Perl `DbDBI.pm:110-137`). One row per record number even
  /// when its share is zero, as Perl's four `DbSaveHistoricalNumeric`
  /// calls do. With `history.backend = "none"` nothing is written.
  /// Returns the rows written.
  ///
  /// Round A15: the counters of one minute are aggregated per vehicle and
  /// written in one batched write (per-key DELETEs plus one multi-row
  /// INSERT, keys sorted), not as one read-modify-write transaction per
  /// row. A 10k soak made 24,000 such transactions a minute — one pool
  /// connection busy all minute, and 31 deadlocks against the record
  /// writer in the first minute.
  pub async fn flush_utilisation(&self) -> usize
    {
    // Perl adds per entry (vehicle, client type) to the four numbers, so
    // entries of both kinds of one vehicle sum into the same rows; the
    // aggregation keeps that result.
    let mut totals: std::collections::HashMap<String, [i64; 4]> = std::collections::HashMap::new();
    for (vehicle, kind, rx, tx) in self.inner.utilisation.drain()
      {
      let Some(cached) = self.inner.registry.vehicle(&vehicle)
        else
        {
        continue;
        };
      // Perl's mapping (`DbDBI.pm:123-131`): the counter holds the
      // server's own view, so the module's received bytes are the server's
      // `tx`.
      let (car_rx, car_tx, app_rx, app_tx) = match kind
        {
        crate::utilisation::ClientKind::Car => (tx, rx, 0, 0),
        crate::utilisation::ClientKind::App => (0, 0, tx, rx),
        };
      let numbers = totals.entry(cached.vehicle_id).or_insert([0i64; 4]);
      for (number, add) in [(0, car_rx), (1, car_tx), (2, app_rx), (3, app_tx)]
        {
        numbers[number] = numbers[number].saturating_add(i64::try_from(add).unwrap_or(i64::MAX));
        }
      }
    let (day, expires) = utilisation_window(wall_ms());
    let mut batch: Vec<AddData> = Vec::with_capacity(totals.len() * 4);
    for (vehicle, numbers) in &totals
      {
      for (number, add) in numbers.iter().enumerate()
        {
        batch.push(AddData
          {
          vehicle_id: vehicle.clone(),
          record_type: UTILISATION_TYPE.to_string(),
          record_number: number as i64,
          timestamp: day,
          expires_at: expires,
          addend: *add,
          });
        }
      }
    match self.inner.history.add_data_batch(&batch).await
      {
      Ok(()) => batch.len(),
      Err(err) =>
        {
        tracing::error!(target: "history", "utilisation write failed: {err}");
        0
        }
      }
    }

  /// The head command id of the vehicle's MP lane.
  pub fn command_head(&self, vehicle_id: &str) -> Option<uuid::Uuid>
    {
    self.inner.commands.head_id(vehicle_id)
    }

  /// A group's outstanding messages, ordered by vehicle (SPEC §8.1).
  pub fn group_messages(&self, group: &str) -> Vec<GroupMessage>
    {
    self.inner.groups.messages(group)
    }

  /// The vehicle's module dropped: its group messages go (Perl,
  /// `ApiV2.pm:760-783`).
  pub fn forget_vehicle_groups(&self, vehicle: &str)
    {
    if let Some(cached) = self.inner.registry.vehicle(vehicle)
      {
      self.inner.groups.forget_vehicle(&cached.vehicle_id);
      }
    }

  /// Seconds since the vehicle's last metric, for the MP `T` record (SPEC §7.6).
  pub fn seconds_since_update(&self, vehicle: &str) -> Option<u64>
    {
    let cached = self.inner.registry.vehicle(vehicle)?;
    self.inner.hubs.seconds_since_update(&cached.owner_username, &cached.vehicle_id)
    }

  /// Submit a command (SPEC §6): access, both rate limits, the lane.
  pub async fn submit_command(&self, request: CommandRequest) -> Result<(SubmitResult, Option<crate::command::CommandTicket>), CoreError>
    {
    self.inner.commands.submit(request).await
    }

  /// A module replied: complete the command, store the audit and any
  /// captured summary, then tell the waiter and the subscribers
  /// (SPEC §8.6, §26.13).
  pub async fn command_reply(&self, vehicle: &str, reply: CommandReply) -> Result<crate::command::ReplyFate, CoreError>
    {
    let Some(cached) = self.inner.registry.vehicle(vehicle)
    else
      {
      return Ok(crate::command::ReplyFate::Dropped);
      };
    match self.inner.commands.reply(&cached.vehicle_id, reply)
      {
      crate::command::ReplyFate::Done(mut finished) =>
        {
        // An audit write that fails is logged and the reply still completes,
        // as `settle` and the expire loop do: the module did answer, so the
        // summary is stored and the waiter hears it (review RC-1).
        if let Err(err) = self.inner.commands.record(&finished.audit).await
          {
          tracing::error!(target: "core", "command audit failed: {err}");
          }
        if let Some(captured) = &finished.summary
          {
          self.inner.commands.store_summary(captured).await;
          }
        // The summary is stored before the waiter hears, so a ticket that
        // links the stored row finds it (SPEC §26.13).
        finished.release();
        self.apply(Change::CommandResult
          {
          username: cached.owner_username,
          vehicle: cached.vehicle_id,
          done: finished.done.clone(),
          })?;
        Ok(crate::command::ReplyFate::Done(finished))
        }
      other => Ok(other),
      }
    }

  /// The vehicle's live sessions close (SPEC §8.4 "Revoking").
  pub fn close_vehicle(&self, vehicle_id: &str)
    {
    self.inner.watch.lock().close_vehicle(vehicle_id);
    }

  /// SPEC §8.4 "Revoking": a grant ending closes the grantee's WebSocket
  /// subscriptions on the vehicle at once, with the reason the caller names
  /// (`unavailable` for a grant, `deleted` for the vehicle itself).
  pub fn end_vehicle(&self, vehicle_id: &str, reason: &'static str) -> usize
    {
    self.inner.watch.lock().end_vehicle(vehicle_id, reason)
    }

  /// SPEC §8.4: one grantee lost one vehicle. Only that grantee's
  /// subscriptions end; the owner's and an admin's stay.
  pub fn end_grant(&self, grantee: &str, vehicle_id: &str) -> usize
    {
    self.inner.watch.lock().end_grant(grantee, vehicle_id)
    }

  /// SPEC §25 decision 22: the vehicle's owner changed. The module's MP and
  /// MQTT sessions and the old owner's app sessions for the vehicle close;
  /// the module reconnects by itself. Returns the closed session count.
  pub fn moved_vehicle(&self, vehicle_id: &str, old_owner: &str) -> usize
    {
    self.inner.watch.lock().moved_vehicle(vehicle_id, old_owner)
    }

  /// The user's live sessions close on every interface (SPEC §9.1 step 4).
  pub fn close_user(&self, username: &str)
    {
    self.inner.watch.lock().close_user(username);
    }

  /// MQTT sessions that authenticated with the old password close; API-key
  /// sessions stay (SPEC §9.1).
  pub fn close_password(&self, username: &str)
    {
    self.inner.watch.lock().close_password(username);
    }

  /// Closes the live MP and MQTT sessions that hold a credential id. The
  /// WebSocket board closes its own sockets (`WsBoard::session`).
  pub fn close_credential(&self, credential_id: &str)
    {
    self.inner.watch.lock().close_credential(credential_id);
    }

  /// Deletes the key and closes live sessions that authenticated with it.
  pub async fn revoke_api_key(&self, id: &str) -> Result<(), CoreError>
    {
    self.inner.registry.delete_api_key(id).await?;
    self.inner.watch.lock().close_credential(&format!("apikey:{id}"));
    Ok(())
    }

  /// Deletes the cookie session and closes live sessions that hold it.
  pub async fn revoke_session(&self, token_hash: &[u8]) -> Result<(), CoreError>
    {
    self.inner.registry.delete_session(token_hash).await?;
    self.inner.watch.lock().close_credential(&format!("session:{}", hex_of(token_hash)));
    Ok(())
    }

  /// Replace the session board. The default does nothing.
  pub fn set_session_watch(&self, watch: Arc<dyn SessionWatch>)
    {
    *self.inner.watch.lock() = watch;
    }

  /// Delete a vehicle: the registry, the pending commands, the live
  /// sessions and the history rows go (SPEC §9.1).
  pub async fn delete_vehicle(&self, vehicle_id: &str) -> Result<(), CoreError>
    {
    let cached = self.inner.registry.vehicle(vehicle_id);
    self.inner.registry.delete_vehicle(vehicle_id).await?;
    if let Some(cached) = cached
      {
      self.settle(self.inner.commands.fail_vehicle(&cached.vehicle_id)).await;
      self.inner.watch.lock().end_vehicle(&cached.vehicle_id, "deleted");
      self.delete_vehicles_history(std::iter::once(&cached.vehicle_id)).await;
      }
    Ok(())
    }

  /// SPEC §9.1: one account removal. `user.delete`, `me.delete` and the
  /// unverified-account sweeper all land here, so there is one cascade. The
  /// steps, in SPEC's order:
  /// 1. the CoreStore transaction (through `Registry::delete_user`) deletes
  ///    the user, their vehicles, API keys, refresh tokens, sessions,
  ///    passkeys, identities, TOTP, email tokens and push registrations; the
  ///    last enabled admin is refused inside the transaction and nothing
  ///    changes;
  /// 2. the registry cache drops the user and the vehicles;
  /// 3. the LiveStore purges `ovms/<u>/`;
  /// 4. every live session of the user and of those vehicles closes on every
  ///    interface (MP, MQTT, v2 WebSockets with 4401, v1 cookies);
  /// 5. the HistoryStore deletes those vehicles' rows; a failure is one
  ///    ERROR line and the answer stays `204`.
  ///
  /// `by` names the actor for the INFO line: the admin's name, `self`, or
  /// `sweeper` for the unverified-account purge.
  pub async fn remove_user(&self, username: &str, by: &str) -> Result<(), CoreError>
    {
    let Some(cached) = self.inner.registry.user(username)
    else
      {
      return Err(CoreError::NotFound);
      };
    self.delete_user(cached.id, by).await?;
    Ok(())
    }

  /// The user id form of the cascade (the admin path; SPEC §9.1).
  pub async fn delete_user(&self, id: i64, by: &str) -> Result<ovms_store::DeletedUser, CoreError>
    {
    self.delete_user_as(id, by, false).await
    }

  /// "Delete as spammer" (SPEC §26.7): the user's forum threads and posts
  /// are deleted first, then the account through the normal removal. The
  /// sessions close the same way.
  pub async fn delete_user_as_spammer(&self, id: i64, by: &str) -> Result<ovms_store::DeletedUser, CoreError>
    {
    self.delete_user_as(id, by, true).await
    }

  /// The cascade body: the store transaction, then the cache, sessions,
  /// history rows and files (SPEC §9.1, §26.7).
  async fn delete_user_as(&self, id: i64, by: &str, spammer: bool) -> Result<ovms_store::DeletedUser, CoreError>
    {
    let deleted = if spammer
      {
      self.inner.registry.delete_user_as_spammer(id).await?
      }
      else
      {
      self.inner.registry.delete_user(id).await?
      };
    let mut closed = 0usize;
    for vehicle in &deleted.vehicles
      {
      closed += self.end_vehicle_sessions(vehicle).await;
      }
    closed += self.inner.watch.lock().close_user(&deleted.username);
    self.delete_vehicles_history(deleted.vehicles.iter()).await;
    // SPEC §26.8: the files whose last attachment row went are deleted
    // from disk after the transaction committed. A missing file is not an
    // error; the hook logs nothing of its own.
    if !deleted.files.is_empty()
      && let Some(sweep) = self.inner.file_sweep.lock().clone()
      {
      sweep(deleted.files.clone());
      }
    // SPEC §9.1 §13: one INFO line with subject `u:<deleted name>`. The
    // `user` span field carries the subject.
    let span = tracing::info_span!(target: "core", "user_delete", user = deleted.username.as_str());
    let _entered = span.enter();
    tracing::info!(target: "core", "user deleted, by={by}, vehicles={}, sessions closed={closed}", deleted.vehicles.len());
    Ok(deleted)
    }

  /// A removed vehicle: its commands fail, its sessions close (SPEC §9.1).
  async fn end_vehicle_sessions(&self, vehicle: &str) -> usize
    {
    self.settle(self.inner.commands.fail_vehicle(vehicle)).await;
    self.inner.watch.lock().end_vehicle(vehicle, "deleted")
    }

  /// Step 5 of the cascade: the removed vehicles' `history_records` rows go.
  /// A failure is one ERROR line (SPEC §9.1); the caller's answer stays
  /// `204`, and the rows expire at their lifetime. The `history_fail` hook
  /// forces the failure for the SPEC test.
  async fn delete_vehicles_history(&self, vehicles: impl Iterator<Item = impl AsRef<str>>)
    {
    if self.inner.history_fail.load(std::sync::atomic::Ordering::Relaxed)
      {
      tracing::error!(target: "core", "history delete failed: the test hook holds the rows");
      return;
      }
    let mut failure = None;
    for vehicle in vehicles
      {
      if let Err(err) = self.inner.history.delete_vehicle(vehicle.as_ref()).await
        && failure.is_none()
        {
        failure = Some(err);
        }
      }
    if let Some(err) = failure
      {
      tracing::error!(target: "core", "history delete failed: {err}");
      }
    }

  /// Test hook for SPEC §9.1: while set, the HistoryStore deletes of a
  /// removed vehicle fail, so a test can prove `204` and one ERROR line.
  pub fn fail_history_deletes(&self, fail: bool)
    {
    self.inner.history_fail.store(fail, std::sync::atomic::Ordering::Relaxed);
    }

  /// SPEC §26.8: the files of a removed account. The server sets this once,
  /// with the data directory, so the sha256 list the store returns becomes
  /// a delete on disk after the transaction commits.
  pub fn set_file_sweep(&self, sweep: std::sync::Arc<dyn Fn(Vec<String>) + Send + Sync>)
    {
    *self.inner.file_sweep.lock() = Some(sweep);
    }

  /// Tell the subscribers of finished commands, write the audit rows, and
  /// release the waiters (the removal and expiry paths).
  async fn settle(&self, finished: Vec<Finished>)
    {
    for mut finished in finished
      {
      if let Some(cached) = self.inner.registry.vehicle(&finished.done.vehicle_id)
        {
        let _ = self.apply(Change::CommandResult
          {
          username: cached.owner_username,
          vehicle: cached.vehicle_id,
          done: finished.done.clone(),
          });
        }
      if let Err(err) = self.inner.commands.record(&finished.audit).await
        {
        tracing::error!(target: "core", "command audit failed: {err}");
        }
      finished.release();
      }
    }

  /// Write one history record inline (the MP `h` acknowledged path and the
  /// MQTT retained path). `None` when the vehicle is unknown (R2-4) or the
  /// backend is `none`; an error counts in `records_dropped` (SPEC §7.1).
  pub async fn record_history(&self, record: &NewHistory) -> Result<Option<HistoryRecord>, CoreError>
    {
    // R2-4: a record for a vehicle the registry no longer knows is dropped
    // without a count. The removal deleted the vehicle's history rows
    // (SPEC §9.1 step 5); a re-created id must not inherit the old ones,
    // and a record the removal voided is neither a refusal nor a lost
    // record (SPEC §7.1).
    if self.inner.registry.vehicle(&record.vehicle_id).is_none()
      {
      return Ok(None);
      }
    match self.inner.history.append(record).await
      {
      Ok(stored) => Ok(stored),
      // SPEC §7.1: a history record the store did not keep (a failed inline
      // write, or a record the checks refuse) counts in `records_dropped`.
      // A record dropped because `history.backend = "none"` is not counted:
      // that is the configured behaviour.
      Err(err) =>
        {
        self.note_history_lost(1);
        Err(err.into())
        }
      }
    }

  /// SPEC §7.5: an unacknowledged history record joins the one bounded write
  /// queue; the writer task inserts it in a batch. A full queue drops the
  /// record: it is counted in `records_dropped` (§7.1) and one rate-limited
  /// WARN is logged. `Ok` either way — the caller does not retry.
  pub fn queue_history(&self, record: &NewHistory) -> Result<(), CoreError>
    {
    if let Err(err) = HistoryStore::validate_new(record)
      {
      // SPEC §7.1: the record is not stored and not queued; it counts.
      self.note_history_lost(1);
      return Err(err.into());
      }
    // Round A15, debug instrumentation: arrivals by kind. A per-message
    // log record is type = one record code with number 0.
    self.inner.history_queued.fetch_add(1, Ordering::Relaxed);
    if record.record_number == 0 && record.record_type.chars().count() == 1
      {
      self.inner.history_queued_log.fetch_add(1, Ordering::Relaxed);
      }
    // SEC0-5: the byte budget. A record that would pass it is dropped and
    // counted exactly like a record a full queue cannot take. `0`
    // disables the byte budget; the record-count queue still bounds it.
    let bytes = history_record_bytes(record);
    let budget = u64::try_from(self.limits().history_queue_bytes).unwrap_or(u64::MAX);
    if budget > 0 && !self.reserve_history_bytes(bytes, budget)
      {
      self.note_history_dropped();
      return Ok(());
      }
    // SPEC §7.5, D25: the per-vehicle share. A vehicle over its share loses
    // only its own records; the other vehicles keep queueing. `0` means no
    // share.
    if !self.reserve_vehicle_share(&record.vehicle_id)
      {
      if budget > 0
        {
        self.release_history_bytes(bytes);
        }
      self.note_history_dropped();
      return Ok(());
      }
    if self.inner.history_tx.try_send(record.clone()).is_err()
      {
      if budget > 0
        {
        self.release_history_bytes(bytes);
        }
      self.release_vehicle_share(&record.vehicle_id);
      self.note_history_dropped();
      }
    Ok(())
    }

  /// SPEC §7.5, D25: reserve one slot of the vehicle's share. `false` when
  /// the vehicle already holds its share, so the record is dropped. `0`
  /// means no share and every record is taken.
  fn reserve_vehicle_share(&self, vehicle: &str) -> bool
    {
    // SPEC §7.5, D25: the share is read once at startup, like the queue
    // (`history_per_vehicle`); a reload that changes the key is refused
    // (SPEC §12). `0` means no share and every record is taken.
    let share = self.inner.history_per_vehicle;
    if share == 0
      {
      return true;
      }
    let mut queued = self.inner.history_queued_by_vehicle.lock();
    let entry = queued.entry(vehicle.to_ascii_lowercase()).or_default();
    if entry.queued >= share
      {
      entry.dropped = entry.dropped.saturating_add(1);
      return false;
      }
    entry.queued += 1;
    true
    }

  /// The writer took the record, or the queue refused it: the vehicle's
  /// share gets the slot back.
  fn release_vehicle_share(&self, vehicle: &str)
    {
    if self.inner.history_per_vehicle == 0
      {
      return;
      }
    let mut queued = self.inner.history_queued_by_vehicle.lock();
    let key = vehicle.to_ascii_lowercase();
    if let Some(entry) = queued.get_mut(&key)
      {
      entry.queued = entry.queued.saturating_sub(1);
      if entry.queued == 0 && entry.dropped == 0
        {
        queued.remove(&key);
        }
      }
    }

  /// SPEC §7.5, D25: the records of one vehicle the share has dropped, and
  /// how many of its records wait in the queue now.
  pub fn history_vehicle_share(&self, vehicle: &str) -> (u64, usize)
    {
    self.inner.history_queued_by_vehicle.lock().get(&vehicle.to_ascii_lowercase()).map(|entry| (entry.dropped, entry.queued)).unwrap_or((0, 0))
    }

  /// SEC0-5: reserve `bytes` against the budget, atomically; `false` when
  /// the reservation would pass it.
  fn reserve_history_bytes(&self, bytes: u64, budget: u64) -> bool
    {
    let held = &self.inner.history_bytes_held;
    loop
      {
      let current = held.load(Ordering::Relaxed);
      if budget.saturating_sub(current) < bytes
        {
        return false;
        }
      if held.compare_exchange_weak(current, current + bytes, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
        return true;
        }
      }
    }

  /// SEC0-5: release `bytes` of the queue accounting. Never goes below
  /// zero, so a release without a reservation (a `0` budget) is harmless.
  fn release_history_bytes(&self, bytes: u64)
    {
    // A plain loop: `try_update` is newer than the `rust-version`.
    let held = &self.inner.history_bytes_held;
    let mut current = held.load(Ordering::Relaxed);
    while let Err(now) = held.compare_exchange_weak(current, current.saturating_sub(bytes), Ordering::Relaxed, Ordering::Relaxed)
      {
      current = now;
      }
    }

  /// SEC0-5: the writer side took `record` out of the write queue; the
  /// bytes reserved for it on enqueue are released back to the budget.
  /// SPEC §7.5, D25: the vehicle's share gets its slot back too.
  pub fn release_history_record(&self, record: &NewHistory)
    {
    self.release_history_bytes(history_record_bytes(record));
    self.release_vehicle_share(&record.vehicle_id);
    }

  /// SEC0-5: the bytes the write queue accounting currently holds, for the
  /// debug instrumentation and the tests.
  pub fn history_queue_bytes_held(&self) -> u64
    {
    self.inner.history_bytes_held.load(Ordering::Relaxed)
    }

  /// Round A15, debug instrumentation: the writer reports the rows it
  /// stored, so the debug rate line can show arrivals against the drain.
  pub fn note_history_written(&self, count: u64)
    {
    self.inner.history_written.fetch_add(count, Ordering::Relaxed);
    }

  /// Round A15, debug instrumentation: the totals the writer's rate line
  /// reads (queue taken, of them log records, written, dropped).
  pub fn history_rate_totals(&self) -> (u64, u64, u64, u64)
    {
    (self.inner.history_queued.load(Ordering::Relaxed), self.inner.history_queued_log.load(Ordering::Relaxed), self.inner.history_written.load(Ordering::Relaxed), self.inner.history_dropped.load(Ordering::Relaxed))
    }

  /// Count dropped records and log the rate-limited WARN (SPEC §7.5, §13).
  fn note_history_dropped(&self)
    {
    self.note_history_lost(1);
    let mut warn = self.inner.history_warn.lock();
    warn.since += 1;
    if warn.limiter.check().is_err()
      {
      return;
      }
    let since = warn.since;
    warn.since = 0;
    drop(warn);
    tracing::warn!(target: "history", "history write queue full; records dropped count={since}");
    }

  /// SPEC §7.1: history records the server received and did not keep, other
  /// than through a full write queue: a record the checks refuse, a failed
  /// inline write, or every record of a failed writer batch. One count per
  /// record, on every interface. `history.backend = "none"` never counts.
  pub fn note_history_lost(&self, count: u64)
    {
    if count > 0
      {
      self.inner.history_dropped.fetch_add(count, Ordering::Relaxed);
      }
    }

  /// SPEC §7.1: an MP record whose code is not `[A-Za-z0-9]` is dropped and
  /// counted in `records_dropped`.
  pub fn note_record_dropped(&self)
    {
    self.inner.history_dropped.fetch_add(1, Ordering::Relaxed);
    }

  /// Take the history write inbox once. The server runs the one writer task
  /// (SPEC §7.5). Further calls return `None`.
  pub fn take_history_inbox(&self) -> Option<mpsc::Receiver<NewHistory>>
    {
    self.inner.history_inbox.lock().take()
    }

  /// Round A15: the size the write queue was created with, so the writer
  /// side can share it out over its concurrent writers.
  pub fn history_queue_capacity(&self) -> usize
    {
    self.inner.history_capacity
    }

  /// History records the server received and did not keep, since the
  /// process started (SPEC §7.1 `records_dropped`): a bad MP record code, a
  /// record the checks refuse, a failed store write, every record of a
  /// failed writer batch, and a full write queue. Reload never resets it.
  pub fn history_dropped(&self) -> u64
    {
    self.inner.history_dropped.load(Ordering::Relaxed)
    }

  /// Test hook: hold the history writer task so the write queue fills
  /// (SPEC §7.5). The writer parks on the receiver of this watch before it
  /// takes a record, so a pause set first keeps every record in the queue.
  pub fn pause_history_writes(&self, paused: bool)
    {
    let _ = self.inner.history_pause.send(paused);
    }

  /// The receiver the history writer task selects on.
  pub fn history_pause_receiver(&self) -> tokio::sync::watch::Receiver<bool>
    {
    self.inner.history_pause.subscribe()
    }

  /// SPEC §7.5, §14: the record's lifetime from the module is clamped to
  /// `history.max_lifetime_days` days, read at use time so a reload applies
  /// without a restart. `0` means no clamp. The history importer (§18)
  /// calls the same rule (`clamp_history_lifetime_days`).
  pub fn clamp_history_lifetime(&self, lifetime_seconds: i64) -> i64
    {
    clamp_history_lifetime_days(self.limits().history_max_lifetime_days, lifetime_seconds)
    }

  /// MQTT `notify/data/…/<age>`. `age` is seconds, negative when the record is in the past.
  /// Timestamp is the server clock plus `age`. Expiry is `now + (lifetime − age)`, the same
  /// window as an MP `h` record (`history_window` with `timediff = age`).
  /// SPEC §7.5: the record is unacknowledged, so it joins the same bounded
  /// write queue as an MP `H` record; a full queue drops it, counts it in
  /// `records_dropped` (§7.1) and logs one rate-limited WARN.
  pub fn queue_aged_history(&self, vehicle_id: &str, record_type: &str, record_number: i64, lifetime: i64, age_seconds: i64, data: &str) -> Result<(), CoreError>
    {
    // SPEC §7.5, §14: the lifetime from the module is clamped at use time.
    let lifetime = self.clamp_history_lifetime(lifetime);
    let now = wall_ms();
    let timestamp = now.saturating_add(age_seconds.saturating_mul(1000));
    let life = lifetime.saturating_sub(age_seconds);
    self.queue_history(&NewHistory
      {
      vehicle_id: vehicle_id.to_string(),
      record_type: record_type.to_string(),
      record_number,
      timestamp,
      lifetime,
      expires_at: now.saturating_add(life.saturating_mul(1000)),
      data: data.to_string(),
      // SPEC §33.7: only the notification log writes a subtype.
      subtype: None,
      })
    }

  /// The forget sweep and the command expiry. `keep` decides, per metric
  /// path, which metrics survive `forget_after`: the metrics that feed a
  /// record are kept, stale, until the vehicle is deleted (SPEC §7.1,
  /// §7.6). The caller owns the field tables, so the predicate comes in.
  pub async fn sweep(&self, keep: impl Fn(&str) -> bool)
    {
    let forgotten = self.inner.live.forget(self.limits().forget_after, &keep);
    for (username, vehicle) in forgotten
      {
      let left = self.inner.live.metric_count(&username, &vehicle);
      self.inner.hubs.drop_if_idle(&username, &vehicle, left);
      }
    // The revoked-credential set: expired entries are already dead to
    // `is_revoked`; the sweep reclaims their memory (SPEC §9.2).
    self.inner.registry.sweep_revoked();
    for mut finished in self.inner.commands.expire()
      {
      if let Some(cached) = self.inner.registry.vehicle(&finished.done.vehicle_id)
        {
        let _ = self.apply(Change::CommandResult
          {
          username: cached.owner_username,
          vehicle: cached.vehicle_id,
          done: finished.done.clone(),
          });
        }
      if let Err(err) = self.inner.commands.record(&finished.audit).await
        {
        tracing::error!(target: "core", "command audit failed: {err}");
        }
      finished.release();
      }
    }

  /// SPEC §7.6, loading. Every `vehicle_records` row is unpacked into the
  /// LiveStore with `stale = yes`, `updated` = the row's time and source
  /// `store`, and `last_update` goes to the hub. A login or request then
  /// shows the last known car, and `T` is the real age. The module's next
  /// record replaces it. Called at start, before any listener opens.
  ///
  /// `unpack_vehicle` turns the plain record rows of one vehicle (the
  /// slice arrives with `S` first) into `(row index, metric pairs)`. The
  /// caller owns the field tables, so the codec stays outside the core; it
  /// picks the unit from the vehicle's stored `S` row (SPEC §7.6, the
  /// stored text carries its own flag).
  /// Returns the number of records loaded.
  pub async fn load_persisted(&self, unpack_vehicle: impl Fn(&[&ovms_store::VehicleRecordRow]) -> Vec<(usize, Vec<(String, String)>)>) -> Result<usize, CoreError>
    {
    let rows = self.inner.registry.store().load_vehicle_records().await.map_err(CoreError::from)?;
    let mut loaded = 0usize;
    let mut groups: BTreeMap<String, Vec<&ovms_store::VehicleRecordRow>> = BTreeMap::new();
    for row in &rows
      {
      groups.entry(row.vehicle_key.clone()).or_default().push(row);
      }
    for (key, group) in groups
      {
      let Some(cached) = self.inner.registry.vehicle(&key)
        else
        {
        continue;
        };
      let username = cached.owner_username.clone();
      let vehicle = cached.vehicle_id.clone();
      // The vehicle's own state is seeded without a dirty mark: the rows
      // were just read from the store, and a flush would write them back.
      let last_update = group.iter().filter_map(|row| row.vehicle_last_update).max();
      let paranoid = group.iter().filter(|row| row.paranoid).map(|row| (u8::try_from(row.code as u32).unwrap_or(b'?'), crate::persist::PersistRecord
        {
        msg: row.msg.clone(),
        msg_time: row.msg_time,
        paranoid: true,
        ptoken: row.ptoken.clone(),
        })).collect();
      // SPEC §8.3: the stored token of each plain row (`m_ptoken`) is kept
      // for the v1 `/api/protocol` answer until the row is written again.
      let plain_tokens = group.iter().filter(|row| !row.paranoid && !row.ptoken.is_empty()).map(|row| (u8::try_from(row.code as u32).unwrap_or(b'?'), row.ptoken.clone())).collect();
      self.inner.persist.seed(&key, group[0].vehicle_ptoken.clone(), last_update, paranoid, plain_tokens);
      // SPEC §7.6: the stored `S` text carries its own flag, so the units
      // survive a restart. The plain rows go to the caller with `S` first,
      // and every returned metric pair loads with its row's time.
      let mut plain: Vec<&ovms_store::VehicleRecordRow> = group.iter().filter(|row| !row.paranoid).copied().collect();
      plain.sort_by_key(|row| if row.code == 'S' { 0u8 } else { 1 });
      for (index, metrics) in unpack_vehicle(&plain)
        {
        let Some(row) = plain.get(index)
        else
          {
          continue;
          };
        for (name, value) in metrics
          {
          if name.is_empty()
            {
            continue;
            }
          let Some(path) = metric_name_to_path(&name)
          else
            {
            continue;
            };
          if let Err(err) = self.load_metric(&username, &vehicle, &path, &value, row.msg_time)
            {
            tracing::warn!(target: "core", "persisted record {}: {err}", row.code);
            }
          }
        loaded += 1;
        }
      if let Some(at) = last_update
        {
        self.inner.hubs.set_last_update(&username, &vehicle, at);
        }
      // SPEC §7.6, decision 19: the stored end of the last module session.
      // A crash may have left the stored value older than the real end, so
      // the loaded value is the later of `disconnected_at` and the latest
      // record time. A vehicle that never connected keeps `None`.
      let stored_end = group.iter().filter_map(|row| row.vehicle_disconnected_at).max();
      let end = match (stored_end, last_update)
        {
        (Some(stored), Some(latest)) => Some(stored.max(latest)),
        (stored, latest) => stored.or(latest),
        };
      if let Some(end) = end
        {
        self.inner.hubs.seed_disconnected_at(&username, &vehicle, Some(end));
        }
      }
    Ok(loaded)
    }

  /// SPEC §7.6, decision 19: at shutdown a vehicle whose module is still
  /// connected gets the shutdown time as the end of its session, and joins
  /// the dirty set so the shutdown flush writes the row.
  pub fn shutdown_connected(&self)
    {
    let now = ovms_store::unix_ms();
    for vehicle in self.inner.hubs.shutdown_connected(now)
      {
      self.inner.persist.remark_dirty(&vehicle);
      }
    }

  /// One loaded record's metric, stored stale with source `store` (SPEC
  /// §7.6). No event is emitted: nothing is subscribed this early.
  fn load_metric(&self, username: &str, vehicle: &str, path: &str, value: &str, updated: i64) -> Result<(), CoreError>
    {
    if path.split('/').any(|segment| !segment_ok(segment))
      {
      return Err(CoreError::Invalid("metric path".to_string()));
      }
    let (value, trimmed) = cut_value(value);
    if trimmed
      {
      self.inner.live.note_truncated();
      }
    let topic = format!("ovms/{username}/{vehicle}/metric/{path}");
    let limits = self.limits();
    let write = if value.is_empty()
      {
      None
      }
    else
      {
      Some(LiveWrite::Metric(MetricEntry
        {
        value,
        updated,
        source: Source::Store,
        stale: true,
        }))
      };
    self.inner.live.set(&topic, write, &limits).map_err(|err| match err
      {
      crate::live::LiveError::Invalid(text) => CoreError::Invalid(text),
      crate::live::LiveError::Limit(limit) => CoreError::Limit(limit),
      })?;
    Ok(())
    }

  /// The vehicle's paranoid token (`v_ptoken`).
  pub fn paranoid_token(&self, vehicle: &str) -> String
    {
    self.persist_key(vehicle).map_or_else(String::new, |key| self.inner.persist.state(&key).0)
    }

  /// `ET<token>` from the module (SPEC §8.1): store it on the vehicle.
  /// `true` when it changed, which is when the stored paranoid records
  /// that carry another token become invalid.
  pub fn set_paranoid_token(&self, vehicle: &str, token: &str) -> bool
    {
    match self.persist_key(vehicle)
      {
      Some(key) => self.inner.persist.set_token(&key, token),
      None => false,
      }
    }

  /// `EM<code><data>` from the module (SPEC §8.1): store the record in the
  /// slot of `<code>` with the paranoid flag and the token.
  pub fn put_paranoid(&self, vehicle: &str, code: u8, msg: &str, token: &str)
    {
    if let Some(key) = self.persist_key(vehicle)
      {
      self.inner.persist.put_paranoid(&key, code, msg, token, wall_ms());
      }
    }

  /// The valid paranoid record of one code: the slot's record, when its
  /// token still matches the vehicle's (`ApiV2.pm:1002-1005`).
  pub fn paranoid_record(&self, vehicle: &str, code: u8) -> Option<crate::persist::PersistRecord>
    {
    let key = self.persist_key(vehicle)?;
    self.inner.persist.paranoid_record(&key, code, &self.inner.persist.state(&key).0)
    }

  /// The paranoid slot of one code whatever its token: an invalid slot
  /// still occupies the code, so no plain record is served for it (the
  /// `EM` replaced it; Perl kept the row with `m_valid = 0`).
  pub fn paranoid_slot(&self, vehicle: &str, code: u8) -> Option<crate::persist::PersistRecord>
    {
    let key = self.persist_key(vehicle)?;
    self.inner.persist.raw_record(&key, code)
    }

  /// Every paranoid slot of one vehicle, valid or not, in code order. The
  /// flush writes them back; the replay filters the invalid ones.
  pub fn paranoid_records(&self, vehicle: &str) -> Vec<(u8, crate::persist::PersistRecord)>
    {
    self.persist_key(vehicle).map_or_else(Vec::new, |key| self.inner.persist.paranoid_records(&key))
    }

  /// The stored token of one plain record row (SPEC §8.3, the v1
  /// `/api/protocol` `m_ptoken`): what Perl kept in
  /// `ovms_carmessages.m_ptoken` (`ApiHttpCore.pm:369-371` prints the stored
  /// column, not an empty one). Empty once this server has written the row.
  pub fn plain_record_token(&self, vehicle: &str, code: u8) -> String
    {
    self.persist_key(vehicle).map_or_else(String::new, |key| self.inner.persist.plain_token(&key, code))
    }

  /// A plain record of this code arrived, so the paranoid slot goes.
  pub fn clear_paranoid(&self, vehicle: &str, code: u8)
    {
    if let Some(key) = self.persist_key(vehicle)
      {
      self.inner.persist.clear_paranoid(&key, code);
      }
    }

  /// The persist-store key: the canonical (lower-cased) vehicle id, the
  /// same key the registry cache and the `vehicle_key` columns use.
  fn persist_key(&self, vehicle: &str) -> Option<String>
    {
    let cached = self.inner.registry.vehicle(vehicle)?;
    Some(cached.vehicle_id.to_ascii_lowercase())
    }

  /// SPEC §8.4 "Logs": one INFO line, component `core`, subject
  /// `<vehicle>/u:<grantee>`. The line writer escapes the subject (section 13).
  /// The message is a fixed phrase the caller built, never request text.
  pub fn grant_event(vehicle: &str, grantee: &str, message: &str)
    {
    let span = tracing::info_span!(target: "core", "grant", vehicle = %vehicle, user = %grantee);
    let _entered = span.enter();
    tracing::info!(target: "core", "{}", escape_log_message(message));
    }

  /// SPEC §8.4: end every grant past its expiry, drop it from the registry
  /// and close the grantee's subscriptions on the vehicle at once. The
  /// forget task runs this at least every 30 s, so a grant stops working
  /// within 60 s. It is not part of `sweep`: the expiry reads the store,
  /// and that await would let a paused test clock run past a command
  /// deadline the sweep is about to check.
  pub async fn expire_grants(&self) -> Result<(), CoreError>
    {
    let ended = self.inner.registry.expire_grants(wall_ms()).await?;
    for grant in &ended
      {
      let grantee = self.inner.registry.user_name(grant.grantee_id);
      self.inner.watch.lock().end_grant(&grantee, &grant.vehicle_key);
      // SPEC §8.4 "Logs": expiry is an INFO line, component `core`,
      // subject `<vehicle>/u:<grantee>`, like creation and revocation.
      Self::grant_event(&grant.vehicle_key, &grantee, &format!("grant expired, vehicle={}, grant={}", grant.vehicle_key, grant.id));
      // SPEC §8.4 "Access log": a grant that passes `expires_at` writes one
      // `grant.expired` row, written by the sweeper.
      let actor = AccessActor
        {
        id: Some(grant.grantee_id),
        name: grantee.clone(),
        kind: "grant",
        grant_id: Some(grant.id.clone()),
        };
      self.inner.access.record_event(&grant.vehicle_key, &actor, "grant.expired", grant.expires_at, "", None).await;
      }
    Ok(())
    }
  }

/// UTC milliseconds of the wall clock, for the paths that must not depend
/// on a paused test clock.
fn wall_ms() -> i64
  {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }

/// Lower-case hex of a token hash, for the revoked-credential key.
fn hex_of(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// Charge one notification against the vehicle's minute. `false` when the
/// vehicle is past the budget. A burst of refusals logs once, then again
/// after a minute, not once per refusal (review 4, F5).
fn admit_notify(rates: &Mutex<NotifyRates>, vehicle: &str, per_minute: u32) -> bool
  {
  let Some(per_minute) = NonZeroU32::new(per_minute)
  else
    {
    return false;
    };
  let mut rates = rates.lock();
  if rates.per_minute != per_minute.get()
    {
    rates.buckets.clear();
    rates.per_minute = per_minute.get();
    }
  let now = std::time::Instant::now();
  if rates.buckets.len() >= NOTIFY_KEYS && !rates.buckets.contains_key(vehicle)
    {
    rates.buckets.retain(|_, bucket| now.saturating_duration_since(bucket.used) < NOTIFY_STALE);
    }
  if rates.buckets.len() >= NOTIFY_KEYS && !rates.buckets.contains_key(vehicle)
    {
    tracing::warn!(target: "core", "notification rate map is full; the new vehicle is refused");
    return false;
    }
  let quota = Quota::per_minute(per_minute);
  let bucket = rates.buckets.entry(vehicle.to_string()).or_insert_with(|| NotifyBucket
    {
    limiter: RateLimiter::direct(quota),
    used: now,
    });
  bucket.used = now;
  if bucket.limiter.check().is_ok()
    {
    return true;
    }
  let warned = rates.warned.get(vehicle).is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(60));
  if !warned
    {
    if rates.warned.len() >= 256 && !rates.warned.contains_key(vehicle)
      {
      rates.warned.clear();
      }
    rates.warned.insert(vehicle.to_string(), now);
    tracing::warn!(target: "core", "notification refused: the per-vehicle cap was reached");
    }
  false
  }
