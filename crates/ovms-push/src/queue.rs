// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The delivery workers (SPEC §11): 8 workers, a 15 s timeout per send.
//!
//! Two bounded queues, neither of which can grow:
//!
//! - The core's channel of 10,000 notifications (`Core::take_push_inbox`).
//!   It refuses a new notification when it is full; the core counts that
//!   refusal (`push_dropped`) and logs one rate-limited WARN.
//! - This delivery queue, one shared channel of 10,000 in total (SPEC §11;
//!   not one queue of 10,000 per worker). The workers pull from it. A
//!   delivery that finds it full is refused and logged once per burst.
//!
//! A per-vehicle token bucket sits in front of the queue, so one vehicle's
//! flood cannot fill the shared channel and starve the others.
//!
//! A transient failure is retried twice, as a delayed re-enqueue rather than
//! an inline sleep, then dropped with one WARN. A permanent failure deletes
//! the registration, logged once.

use std::collections::HashMap;
use std::sync::
  {
  atomic::{AtomicU64, Ordering},
  Arc,
  OnceLock,
  };
use std::time::
  {
  Duration,
  Instant,
  };

use arc_swap::ArcSwap;
use ovms_core::
  {
  NotifyKind,
  PushJob,
  };
use ovms_store::CoreStore;
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::broadcast::Broadcasts;
use crate::send::
  {
  Delivery,
  SendResult,
  Sender,
  };
use crate::settings::
  {
  PushSettings,
  RETRY_BACKOFF,
  TRANSIENT_RETRIES,
  };

/// One vehicle's deliveries this minute, checked before the queue.
type Usage = std::collections::HashMap<i64, (i64, Option<String>)>;

/// The delivery queue length, shared by every worker. SPEC §11 names 10,000
/// for the queue in total.
pub const WORK_CAP: usize = 10_000;

/// Deliveries one vehicle may place on the queue per minute. One vehicle's
/// flood must not be able to fill the shared channel (review 3, S9).
const VEHICLE_PER_MINUTE: u64 = 60;

/// Mail one recipient may receive per minute, across every vehicle and every
/// path. SPEC §14 names no budget for a mail recipient, so this follows the
/// per-vehicle notification cap's shape (20/min) and is pending owner
/// (review 4, F5).
const MAIL_RECIPIENT_PER_MINUTE: u64 = 20;

/// How often a full queue logs. The first refusal logs, then every 100th.
const REFUSAL_LOG_EVERY: u64 = 100;

#[derive(Clone)]
enum Job
  {
  Work(Work),
  /// A barrier for one worker. `flush` offers one per worker index, so every
  /// worker takes exactly one and the last to finish releases the waiter.
  Flush(Arc<(AtomicU64, Mutex<Option<tokio::sync::oneshot::Sender<()>>>)>),
  }

#[derive(Clone)]
struct Work
  {
  delivery: Box<Delivery>,
  tries: u32,
  /// Where a paced delivery reports its one final result (SPEC §33.12).
  /// Dropping it without a report counts as a failure at the receiver.
  report: Option<mpsc::UnboundedSender<SendResult>>,
  /// The slot of a paced delivery, free again when its last try is over
  /// (SPEC §33.12).
  _slot: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
  }

impl Work
  {
  fn report(&self, result: SendResult)
    {
    if let Some(report) = &self.report
      {
      let _ = report.send(result);
      }
    }
  }

/// The running delivery service. Cloning shares the workers.
#[derive(Clone)]
pub struct Push
  {
  settings: Arc<ArcSwap<PushSettings>>,
  sender: Arc<Sender>,
  /// The registry's store, read by the broadcast phone query (SPEC §33.12).
  pub(crate) store: CoreStore,
  /// The one shared delivery queue. Workers pull; nothing pushes to a
  /// particular worker.
  work: mpsc::Sender<Job>,
  workers: usize,
  /// Deliveries dropped after the retries ran out, or by the send timeout.
  dropped: Arc<AtomicU64>,
  /// Registrations a permanent failure deleted.
  deleted: Arc<AtomicU64>,
  /// Deliveries the full queue refused.
  refused: Arc<AtomicU64>,
  /// Sends in flight. `flush` waits for them, so a barrier cannot pass a
  /// send that is still inside its timeout.
  busy: Arc<AtomicU64>,
  /// One vehicle's deliveries this minute, checked before the queue.
  fairness: Arc<Mutex<Fairness>>,
  /// Mail sent to one recipient this minute. A vehicle can register any
  /// address, so the per-vehicle cap alone does not bound one mailbox
  /// (review 4, F5).
  mail_recipients: Arc<Mutex<Fairness>>,
  /// SPEC §11 (decision 19): the delivery attempts not yet written. One
  /// row per registration, the latest attempt wins; the writer task of
  /// SPEC §7.6 flushes it with the persisted vehicle state.
  usage: Arc<Mutex<Usage>>,
  /// The deliveries the paced sender may have under way.
  paced_slots: Arc<tokio::sync::Semaphore>,
  /// The one shared paced sender (SPEC §33.12), started once.
  paced: Arc<OnceLock<Arc<crate::paced::Paced>>>,
  /// The state of the admin broadcast (SPEC §33.12).
  pub(crate) broadcasts: Arc<Broadcasts>,
  /// Held while the reminders of one pass are being sent (SPEC §33.13).
  pub(crate) reminding: Arc<tokio::sync::Mutex<()>>,
  }

struct Fairness
  {
  window: Instant,
  counts: HashMap<String, u64>,
  warned: HashMap<String, Instant>,
  }

impl Push
  {
  /// Start the workers and the fan-out task. `inbox` is the core's push
  /// channel, taken once. The workers stop when that channel and this one
  /// both close.
  pub fn start(store: CoreStore, mail: ovms_mail::Mailer, settings: PushSettings, inbox: mpsc::Receiver<PushJob>) -> Result<Self, String>
    {
    let receipts = Arc::new(crate::receipt::Queue::new());
    let sender = Arc::new(Sender::open(mail, receipts.clone())?);
    let workers = settings.workers.max(1);
    let settings = Arc::new(ArcSwap::from_pointee(settings));
    let (tx, rx) = mpsc::channel(WORK_CAP);
    let push = Self
      {
      settings,
      sender,
      store: store.clone(),
      work: tx,
      workers,
      dropped: Arc::new(AtomicU64::new(0)),
      deleted: Arc::new(AtomicU64::new(0)),
      refused: Arc::new(AtomicU64::new(0)),
      busy: Arc::new(AtomicU64::new(0)),
      fairness: Arc::new(Mutex::new(Fairness { window: Instant::now(), counts: HashMap::new(), warned: HashMap::new() })),
      mail_recipients: Arc::new(Mutex::new(Fairness { window: Instant::now(), counts: HashMap::new(), warned: HashMap::new() })),
      usage: Arc::new(Mutex::new(HashMap::new())),
      paced_slots: Arc::new(tokio::sync::Semaphore::new((workers / 2).max(1))),
      paced: Arc::new(OnceLock::new()),
      broadcasts: Arc::new(crate::broadcast::Broadcasts::new()),
      reminding: Arc::new(tokio::sync::Mutex::new(())),
      };
    spawn_workers(workers, rx, push.clone());
    // SPEC §33.2: the one receipt task, with one timer.
    crate::receipt::spawn(store.clone(), push.clone(), receipts);
    spawn_fanout(store, inbox, push.clone());
    // SPEC §33.12: the one shared paced sender, started once. The set
    // cannot fail: nothing read it yet.
    let paced = Arc::new(crate::paced::Paced::start(push.clone()));
    let _ = push.paced.set(paced);
    Ok(push)
    }

  /// Replace the configuration. Cached provider tokens are dropped, so the
  /// next send signs with the new key.
  pub fn apply(&self, settings: PushSettings)
    {
    self.settings.store(Arc::new(settings));
    self.sender.clear_tokens();
    }

  pub fn current(&self) -> PushSettings
    {
    self.settings.load().as_ref().clone()
    }

  /// The sender, for the receipt task's HTTP calls.
  pub(crate) fn sender(&self) -> &Sender
    {
    &self.sender
    }

  /// Submit one delivery (the hub, or a test). `false` when the queue is
  /// full: the delivery was refused, counted, and logged once per burst.
  pub fn submit(&self, delivery: Delivery) -> bool
    {
    self.enqueue(Work { delivery: Box::new(delivery), tries: 0, report: None, _slot: None })
    }

  /// Submit one delivery of the paced sender (SPEC §33.12). At most half of
  /// the workers may be busy with paced deliveries, so a push service that
  /// does not answer cannot hold up the alerts of vehicles.
  pub(crate) async fn submit_paced(&self, delivery: Delivery, report: Option<mpsc::UnboundedSender<SendResult>>)
    {
    let Ok(slot) = self.paced_slots.clone().acquire_owned().await
      else
      {
      return;
      };
    self.enqueue(Work { delivery: Box::new(delivery), tries: 0, report, _slot: Some(Arc::new(slot)) });
    }

  /// Submit a delivery that came from a vehicle's own fan-out. The
  /// per-vehicle token bucket is checked first, so one vehicle's flood is
  /// refused here and cannot fill the shared queue (review 3, S9). The hub
  /// has its own per-key budget and does not use this.
  pub fn submit_for_vehicle(&self, delivery: Delivery) -> bool
    {
    if !self.admit(&delivery.vehicle_id)
      {
      self.note_refusal();
      return false;
      }
    self.submit(delivery)
    }

  /// Await the delivery of everything queued so far. One barrier token is
  /// offered per worker index, so a worker that is busy still has to take
  /// its own before the waiter is released (review 3, S21).
  pub async fn flush(&self)
    {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let barrier = Arc::new((AtomicU64::new(self.workers as u64), Mutex::new(Some(tx))));
    for _ in 0..self.workers
      {
      if self.work.try_send(Job::Flush(barrier.clone())).is_err()
        {
        return;
        }
      }
    let _ = rx.await;
    }

  pub fn dropped(&self) -> u64
    {
    self.dropped.load(Ordering::Relaxed)
    }

  pub fn deleted(&self) -> u64
    {
    self.deleted.load(Ordering::Relaxed)
    }

  /// Deliveries the full queue refused. `server.get` exports this.
  pub fn refused(&self) -> u64
    {
    self.refused.load(Ordering::Relaxed)
    }

  /// The shared queue's capacity. Tests assert the SPEC §11 total.
  pub fn queue_capacity(&self) -> usize
    {
    WORK_CAP
    }

  /// `true` when this vehicle still has budget for one more delivery this
  /// minute. Checked before the delivery enters the queue, so a flood from
  /// one vehicle cannot fill the shared channel (review 3, S9).
  fn admit(&self, vehicle_id: &str) -> bool
    {
    let mut gate = self.fairness.lock();
    if gate.window.elapsed() >= Duration::from_secs(60)
      {
      gate.window = Instant::now();
      gate.counts.clear();
      gate.warned.clear();
      }
    let count = gate.counts.entry(vehicle_id.to_string()).or_insert(0);
    if *count >= VEHICLE_PER_MINUTE
      {
      return false;
      }
    *count += 1;
    true
    }

  /// `true` when this mail recipient still has budget this minute. The
  /// address is stored lower-cased, so the key is too.
  fn admit_mail(&self, recipient: &str) -> bool
    {
    let key = recipient.trim().to_ascii_lowercase();
    let mut gate = self.mail_recipients.lock();
    if gate.window.elapsed() >= Duration::from_secs(60)
      {
      gate.window = Instant::now();
      gate.counts.clear();
      gate.warned.clear();
      }
    let count = gate.counts.entry(key).or_insert(0);
    if *count >= MAIL_RECIPIENT_PER_MINUTE
      {
      return false;
      }
    *count += 1;
    true
    }

  fn enqueue(&self, work: Work) -> bool
    {
    if self.work.try_send(Job::Work(work)).is_ok()
      {
      return true;
      }
    self.note_refusal();
    false
    }

  /// One WARN per recipient per minute for the mail cap, not one per refused
  /// mail (review 4, F5). The address itself is not logged; the domain is.
  fn note_mail_refusal(&self, recipient: &str)
    {
    let key = recipient.trim().to_ascii_lowercase();
    let mut gate = self.mail_recipients.lock();
    let now = Instant::now();
    if gate.warned.get(&key).is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(60))
      {
      return;
      }
    gate.warned.insert(key, now);
    drop(gate);
    let domain = recipient.rsplit('@').next().unwrap_or("unknown").trim();
    tracing::warn!(target: "push", "mail refused: the per-recipient cap was reached for {domain}");
    }

  /// One rate-limited WARN for a burst of refusals: the first, then every
  /// 100th (SPEC §11, review 3 S6).
  fn note_refusal(&self)
    {
    let count = self.refused.fetch_add(1, Ordering::Relaxed) + 1;
    if count == 1 || count.is_multiple_of(REFUSAL_LOG_EVERY)
      {
      tracing::warn!(target: "push", "push queue full; delivery refused ({count} refused)");
      }
    }

  async fn run(&self, job: Job)
    {
    match job
      {
      Job::Flush(barrier) =>
        {
        while self.busy.load(Ordering::Acquire) > 0
          {
          tokio::time::sleep(Duration::from_millis(5)).await;
          }
        if barrier.0.fetch_sub(1, Ordering::AcqRel) == 1
          && let Some(done) = barrier.1.lock().take()
          {
          let _ = done.send(());
          }
        }
      Job::Work(work) => self.deliver(work).await,
      }
    }

  async fn deliver(&self, work: Work)
    {
    let settings = self.settings.load_full();
    self.busy.fetch_add(1, Ordering::AcqRel);
    let send = self.sender.send(&settings, &work.delivery);
    let result = match tokio::time::timeout(settings.send_timeout, send).await
      {
      Ok(result) =>
        {
        self.busy.fetch_sub(1, Ordering::AcqRel);
        result
        },
      Err(_) =>
        {
        self.busy.fetch_sub(1, Ordering::AcqRel);
        // SPEC §11: the 15 s timeout drops the send. One WARN, no retry —
        // a provider that does not answer is not helped by another wait.
        tracing::warn!(target: "push", "push send timed out for {}", work.delivery.vehicle_id);
        self.dropped.fetch_add(1, Ordering::Relaxed);
        // SPEC §11 (decision 19): the timeout was an attempt, too.
        self.note_usage(work.delivery.registration_id, Some("timeout"));
        work.report(SendResult::Transient);
        return;
        }
      };
    match result
      {
      SendResult::Accepted | SendResult::NotConfigured | SendResult::Skipped =>
        {
        self.note_usage(work.delivery.registration_id, None);
        work.report(result);
        }
      SendResult::Permanent =>
        {
        self.note_usage(work.delivery.registration_id, Some("permanent"));
        self.forget(&work.delivery).await;
        work.report(result);
        }
      SendResult::Transient =>
        {
        self.note_usage(work.delivery.registration_id, Some("transient"));
        if work.tries >= TRANSIENT_RETRIES
          {
          tracing::warn!(target: "push", "push dropped after retries for {}", work.delivery.vehicle_id);
          self.dropped.fetch_add(1, Ordering::Relaxed);
          work.report(result);
          return;
          }
        // A retry is a delayed re-enqueue, not an inline sleep: the worker
        // goes back to pulling while the retry waits (review 3, S9).
        let later = self.clone();
        tokio::spawn(async move
          {
          tokio::time::sleep(RETRY_BACKOFF).await;
          let mut again = work;
          again.tries += 1;
          if !later.enqueue(again)
            {
            later.dropped.fetch_add(1, Ordering::Relaxed);
            }
          });
        }
      }
    }

  /// SPEC §33.2: a receipt error other than `DeviceNotRegistered` is a
  /// short reason class in the registration's `last_error`. It joins the
  /// batched usage write, so a pending attempt row keeps its time.
  pub(crate) fn note_receipt_error(&self, id: i64, error: String)
    {
    let mut usage = self.usage.lock();
    let entry = usage.entry(id).or_insert_with(|| (ovms_store::unix_ms(), None));
    entry.1 = Some(error);
    }

  /// SPEC §11 (decision 19): one delivery attempt, success or failure,
  /// marks the registration's usage row. The writer task flushes the rows
  /// with the persisted vehicle state (SPEC §7.6), so a crash loses at most
  /// that interval. A delivery with no registration (the hub's synthetic
  /// targets) has nothing to write.
  fn note_usage(&self, id: Option<i64>, error: Option<&str>)
    {
    let Some(id) = id
    else
      {
      return;
      };
    self.usage.lock().insert(id, (ovms_store::unix_ms(), error.map(str::to_string)));
    }

  /// The batched write of the delivery attempts. Called by the writer task
  /// every `metrics.persist_interval_seconds` and at shutdown.
  pub async fn flush_usage(&self)
    {
    let rows: Vec<(i64, i64, Option<String>)> = self
      .usage
      .lock()
      .drain()
      .map(|(id, (at, error))| (id, at, error))
      .collect();
    if rows.is_empty()
      {
      return;
      }
    let mapped: Vec<ovms_store::PushUsage> = rows
      .into_iter()
      .map(|(id, last_used_at, last_error)| ovms_store::PushUsage
        {
        id,
        last_used_at,
        last_error,
        })
      .collect();
    if let Err(err) = self.store.save_push_usage(&mapped).await
      {
      tracing::warn!(target: "push", "push usage write failed: {err}");
      for row in mapped
        {
        self.usage.lock().insert(row.id, (row.last_used_at, row.last_error));
        }
      }
    }

  /// A permanent failure deletes the registration, logged once (SPEC §11).
  async fn forget(&self, delivery: &Delivery)
    {
    let Some(id) = delivery.registration_id
    else
      {
      return;
      };
    // A paced delivery can wait for minutes. A phone that registered again
    // with a new token in the meantime keeps its registration.
    match self.store.delete_push_token(id, &delivery.token).await
      {
      Ok(()) =>
        {
        tracing::info!(target: "push", "push registration {id} deleted: undeliverable");
        self.deleted.fetch_add(1, Ordering::Relaxed);
        }
      Err(err) => tracing::info!(target: "push", "push registration {id} delete failed: {err}"),
      }
    }

  /// Hand one delivery to the one shared paced sender (SPEC §33.12). Its
  /// final result goes to `report`, once.
  pub(crate) fn pace(&self, delivery: Delivery, report: Option<mpsc::UnboundedSender<SendResult>>)
    {
    if let Some(paced) = self.paced.get()
      {
      paced.send(delivery, report);
      }
    }
  }

fn spawn_workers(workers: usize, rx: mpsc::Receiver<Job>, push: Push)
  {
  let rx = Arc::new(tokio::sync::Mutex::new(rx));
  for _ in 0..workers
    {
    let rx = rx.clone();
    let push = push.clone();
    tokio::spawn(async move
      {
      loop
        {
        let job = rx.lock().await.recv().await;
        let Some(job) = job
        else
          {
          return;
          };
        push.run(job).await;
        }
      });
    }
  }

fn spawn_fanout(store: CoreStore, mut inbox: mpsc::Receiver<PushJob>, push: Push)
  {
  tokio::spawn(async move
    {
    while let Some(job) = inbox.recv().await
      {
      fan_out(&store, &push, job).await;
      }
    });
  }

async fn fan_out(store: &CoreStore, push: &Push, job: PushJob)
  {
  let rows = match store.list_push(&job.vehicle_id).await
    {
    Ok(rows) => rows,
    Err(err) =>
      {
      tracing::warn!(target: "push", "push fan-out failed: {err}");
      return;
      }
    };
  let sent = job.notification.at / 1000;
  let alert_type = match job.notification.kind
    {
    NotifyKind::Info => "I",
    NotifyKind::Error => "E",
    NotifyKind::Alert => "A",
    };
  // SPEC §33.2: the Expo channel name and the notification id travel with
  // the delivery; `channelId` only for a registration made over HTTP v2
  // (SPEC §33.1).
  let channel = match job.notification.kind
    {
    NotifyKind::Info => "info",
    NotifyKind::Error => "error",
    NotifyKind::Alert => "alert",
    };
  for row in rows
    {
    if !row.active
      {
      continue;
      }
    // SPEC §25 decision 21: nothing is delivered to an unverified email
    // target; delivery skips it silently. The type is compared without regard
    // to case (stage 5 SEC0-2): an MP or MQTT registration may spell it `Mail`.
    if row.push_type.eq_ignore_ascii_case("mail") && !row.verified
      {
      continue;
      }
    // SPEC §33.1: skip a registration whose `types` does not hold the
    // notification type, before a delivery is queued. Null means all.
    if !push_types_allow(row.types.as_deref(), job.notification.kind)
      {
      continue;
      }
    let delivery = Delivery
      {
      registration_id: Some(row.id),
      vehicle_id: job.vehicle_id.clone(),
      alert_type: alert_type.to_string(),
      message: job.notification.text.clone(),
      push_type: row.push_type,
      key_type: row.key_type,
      token: row.token,
      sent,
      notification_id: job.notification.id.clone(),
      subtype: job.notification.subtype.clone(),
      channel: channel.to_string(),
      via_http_v2: row.via.as_deref() == Some("http-v2"),
      };
    if delivery.push_type == "mail" && !push.admit_mail(&delivery.token)
      {
      push.note_mail_refusal(&delivery.token);
      continue;
      }
    let _ = push.submit_for_vehicle(delivery);
    }
  }

/// SPEC §33.1: a registration with no `types` receives every type; one
/// with a comma list receives only those names.
fn push_types_allow(types: Option<&str>, kind: NotifyKind) -> bool
  {
  let Some(types) = types.filter(|text| !text.is_empty())
  else
    {
    return true;
    };
  let want = match kind
    {
    NotifyKind::Alert => "alert",
    NotifyKind::Error => "error",
    NotifyKind::Info => "info",
    };
  types.split(',').any(|part| part == want)
  }
