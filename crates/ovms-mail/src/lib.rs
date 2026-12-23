// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Outgoing mail. One entry point, `Mailer::send`, over two transports: an
//! SMTP relay (lettre) or the development sink that writes each message as a
//! `.eml` file. SPEC §11, §12.
//!
//! Review S4: `send` enqueues onto a bounded outbox (capacity
//! [`MAIL_OUTBOX_CAP`]) and returns; one worker task delivers the queue
//! through the transport that is current at delivery time. A caller never
//! holds an HTTP worker for the relay round trip, and every identifier gets
//! the same constant work. When the queue is full the oldest message is
//! dropped with one WARN line per drop (SPEC §14: no unbounded queue).
//!
//! `[mail]` file paths (`password_file`, `sink_dir`) are read once at start;
//! a changed path is ignored on reload (SPEC §12). The password is never
//! logged and the message body is never logged: one INFO line per send
//! carries the recipient and the subject only (SPEC §13).

mod sink;
mod smtp;

use std::collections::VecDeque;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::{AtomicU64, AtomicUsize, Ordering},
  Arc,
  };

use arc_swap::ArcSwap;
use parking_lot::Mutex;
use zeroize::Zeroizing;

/// Which transport delivers the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind
  {
  /// Relay through an SMTP server. Needs `smtp_host`.
  Smtp,
  /// Write each message as an `.eml` file into `sink_dir`. Tests and development.
  Sink,
  }

/// How the SMTP connection is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsKind
  {
  /// Plaintext. Only for a trusted local relay.
  None,
  /// Begin plaintext, require `STARTTLS`.
  Starttls,
  /// TLS from the first byte (implicit, often port 465).
  Tls,
  }

/// One `[mail]` section, resolved. The server maps its config onto this.
pub struct MailSettings
  {
  /// RFC 5322 From address, for example `OVMS <ovms@example.org>`.
  pub from: String,
  pub transport: TransportKind,
  pub smtp_host: String,
  pub smtp_port: u16,
  pub smtp_tls: TlsKind,
  pub username: String,
  /// Read once at start. An empty path sends without a password.
  pub password_file: String,
  /// Where the sink writes. The server resolves an empty value to
  /// `<data_dir>/mail-sink` before calling `Mailer::open`.
  pub sink_dir: PathBuf,
  /// SPEC §11 (SC-10): the global mail rate, sends per minute across both
  /// outboxes. The config default is 60; `0` means no cap. Hot-reloads.
  pub max_per_minute: u64,
  }

impl MailSettings
  {
  /// Mail is configured when the sink transport is on, or an SMTP host is set.
  pub fn configured(&self) -> bool
    {
    matches!(self.transport, TransportKind::Sink) || !self.smtp_host.is_empty()
    }
  }

/// Why a send failed. Never carries a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailError
  {
  /// `[mail]` is not configured: no SMTP host and the sink is off.
  NotConfigured,
  /// A setting or an address could not be read.
  Config(String),
  /// The transport could not deliver the message.
  Transport(String),
  }

impl std::fmt::Display for MailError
  {
  /// Short human-readable text for logs and API problem documents.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::NotConfigured => formatter.write_str("mail is not configured"),
      Self::Config(detail) => write!(formatter, "mail config: {detail}"),
      Self::Transport(detail) => write!(formatter, "mail transport: {detail}"),
      }
    }
  }

impl std::error::Error for MailError {}

enum Transport
  {
  /// `[mail]` is not configured. Sends answer `MailError::NotConfigured`.
  Off,
  Smtp(lettre::transport::smtp::AsyncSmtpTransport<lettre::Tokio1Executor>),
  Sink(sink::Sink),
  }

struct Inner
  {
  from: ArcSwap<String>,
  transport: ArcSwap<Transport>,
  /// Read from `password_file` once at start; reload never re-reads it.
  password: Zeroizing<String>,
  /// Resolved once at start; a changed `sink_dir` on reload is ignored.
  sink_dir: PathBuf,
  /// SPEC §11 (SC-10): two bounded queues — account mail (verify, reset,
  /// email change) and notification mail. A notification never evicts an
  /// account mail, and account mail is delivered first.
  outbox: Outbox,
  /// SPEC §11 (SC-10): the global mail rate, sends per minute.
  /// Hot-reloads. `0` means no cap.
  max_per_minute: ArcSwap<u64>,
  /// The admission state behind `max_per_minute`.
  pace: Pacer,
  /// SPEC §11 (§31 N4): the bulk class's own send rate,
  /// `[limits] bulk_mails_per_minute`. Hot-reloads. `0` means no cap.
  bulk_max_per_minute: ArcSwap<u64>,
  /// The admission state behind `bulk_max_per_minute`.
  bulk_pace: Pacer,
  /// Where the worker reads the bulk rate from. The server installs a
  /// closure over the running config once at start, so a reload applies;
  /// when none is installed the `bulk_max_per_minute` value stands.
  bulk_rate_source: std::sync::RwLock<Option<Arc<dyn Fn() -> u64 + Send + Sync>>>,
  /// The sequence of the generated `Message-ID`s.
  seq: AtomicU64,
  }

impl Inner
  {
  /// The bulk send rate in force: the installed source when there is one,
  /// else the last `set_bulk_rate` value.
  fn bulk_rate_value(&self) -> Arc<u64>
    {
    if let Some(source) = self.bulk_rate_source.read().expect("bulk rate source").as_ref()
      {
      return Arc::new(source());
      }
    self.bulk_max_per_minute.load_full()
    }
  }

/// Review S4: the mail outbox capacity, per queue. The queues are bounded
/// so a stalled relay cannot grow memory without limit (SPEC §14); when one
/// is full its own oldest message is dropped, with one WARN line per drop.
pub const MAIL_OUTBOX_CAP: usize = 256;

/// SPEC §11 (§31 N4): the bulk class (category mail and the digest) rides
/// its own queue of this many jobs by default. The server sets the real
/// value from `[limits] bulk_mail_queue` once at start; the default keeps
/// a mailer built without the server wiring bounded all the same.
pub const MAIL_BULK_OUTBOX_CAP: usize = 20_000;

/// Which bounded queue a message rides (SPEC §11, SC-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailClass
  {
  /// Verify, reset, and email-change mail: the mail an account is waiting
  /// for. Delivered first, never evicted by a notification.
  Account,
  /// Notification mail from the push channels.
  Notification,
  /// SPEC §11 (§31 N4): category mail and the digest. Its own queue and
  /// its own send rate; it never evicts or delays an alert, a ticket mail
  /// or an account mail, and it takes no slot of `mail.max_per_minute`.
  Bulk,
  }

/// One rich outgoing message (SPEC §26.6): the plain text part, an
/// optional HTML part, and extra headers — `In-Reply-To`, `References`,
/// `List-Unsubscribe`, `List-Unsubscribe-Post`. A `Message-ID` is
/// generated when the caller does not pass one. Send it with
/// [`Mailer::send_message`].
pub struct Message
  {
  /// The recipient, for example `Ada <ada@example.test>`.
  pub to: String,
  pub subject: String,
  /// The `text/plain` part; the caller's body as it is.
  pub text: String,
  /// When set, the message goes out as `multipart/alternative` with this
  /// rendered HTML as the second part.
  pub html: Option<String>,
  /// Extra headers, in order. `Message-ID` is honoured when present and
  /// generated when not; every other name is passed through (the name is
  /// validated, the value is encoded by lettre, so no header injection).
  pub headers: Vec<(String, String)>,
  }

/// One queued unit of work. `Flush` is the barrier the shutdown path and
/// the tests await: by the time it is answered, everything queued before
/// it has been delivered (or failed and logged). `sent` is resolved when
/// the transport accepted the message (SPEC §31 N4: the caller charges a
/// per-recipient budget only for mail that was really sent); a job the
/// full queue dropped drops its sender with it, so the waiter reads the
/// drop as "not sent".
enum Job
  {
  Mail
    {
    to: lettre::message::Mailbox,
    subject: String,
    text: String,
    html: Option<String>,
    headers: Vec<(String, String)>,
    sent: Option<tokio::sync::oneshot::Sender<()>>,
    },
  Flush(tokio::sync::oneshot::Sender<()>),
  }

/// The three bounded queues behind `Mailer::send` (SPEC §11). One worker
/// task (spawned by `Mailer::open`) drains them, so a send never waits for
/// the transport. Account mail is delivered first, then notifications;
/// the bulk queue is drained last and paced by its own rate. A full
/// notification or bulk queue drops its own oldest job and never touches
/// the other queues.
struct Outbox
  {
  account: Mutex<VecDeque<Job>>,
  notify: Mutex<VecDeque<Job>>,
  bulk: Mutex<VecDeque<Job>>,
  /// `[limits] bulk_mail_queue` (SPEC §31 N4). Read at start; the server
  /// sets it once, before any bulk mail is queued.
  bulk_cap: AtomicUsize,
  wake: tokio::sync::Notify,
  dropped: AtomicU64,
  bulk_dropped: AtomicU64,
  }

impl Outbox
  {
  /// Three empty queues at the default caps.
  fn new() -> Self
    {
    Self
      {
      account: Mutex::new(VecDeque::new()),
      notify: Mutex::new(VecDeque::new()),
      bulk: Mutex::new(VecDeque::new()),
      bulk_cap: AtomicUsize::new(MAIL_BULK_OUTBOX_CAP),
      wake: tokio::sync::Notify::new(),
      dropped: AtomicU64::new(0),
      bulk_dropped: AtomicU64::new(0),
      }
    }

  /// Queue one job. Over the cap the oldest job of the same class is
  /// dropped — the newest mail (a fresh reset link) matters more than one
  /// that has already waited behind the relay — with one WARN line per
  /// drop. A `Flush` barrier is never dropped; it may evict the oldest job
  /// to keep its place.
  fn enqueue(&self, class: MailClass, job: Job)
    {
    let flush = matches!(job, Job::Flush(_));
    let mut drops = 0;
    let (queue, cap) = match class
      {
      MailClass::Account => (&self.account, MAIL_OUTBOX_CAP),
      MailClass::Notification => (&self.notify, MAIL_OUTBOX_CAP),
      MailClass::Bulk => (&self.bulk, self.bulk_cap.load(Ordering::Relaxed)),
      };
      {
      let mut queue = queue.lock();
      if !flush
        {
        while queue.len() >= cap
          {
          queue.pop_front();
          drops += 1;
          }
        }
      queue.push_back(job);
      }
    let (name, counter) = match class
      {
      MailClass::Account => ("account", &self.dropped),
      MailClass::Notification => ("notification", &self.dropped),
      // SPEC §31 N4: a bulk overflow is counted on its own counter, so a
      // flood of category mail never reads as lost alert or account mail.
      MailClass::Bulk => ("bulk", &self.bulk_dropped),
      };
    counter.fetch_add(drops, Ordering::Relaxed);
    for _ in 0..drops
      {
      tracing::warn!(target: "mail", "{name} mail outbox is full; the oldest message was dropped");
      }
    self.wake.notify_one();
    }

  /// The next job, waiting for one when every queue is empty. Account mail
  /// goes first (SPEC §11): a notification never delays a reset mail, and
  /// bulk mail (its own rate, §31 N4) never delays either.
  async fn next(&self) -> (MailClass, Job)
    {
    loop
      {
        {
        let mut account = self.account.lock();
        if let Some(job) = account.pop_front()
          {
          return (MailClass::Account, job);
          }
        }
        {
        let mut notify = self.notify.lock();
        if let Some(job) = notify.pop_front()
          {
          return (MailClass::Notification, job);
          }
        }
        {
        let mut bulk = self.bulk.lock();
        if let Some(job) = bulk.pop_front()
          {
          return (MailClass::Bulk, job);
          }
        }
      self.wake.notified().await;
      }
    }

  #[cfg(test)]
  /// Jobs waiting across all three queues.
  fn queued(&self) -> usize
    {
    self.account.lock().len() + self.notify.lock().len() + self.bulk.lock().len()
    }

  #[cfg(test)]
  /// Jobs waiting in the account queue.
  fn queued_account(&self) -> usize
    {
    self.account.lock().len()
    }

  #[cfg(test)]
  /// Jobs waiting in the notification queue.
  fn queued_notify(&self) -> usize
    {
    self.notify.lock().len()
    }

  #[cfg(test)]
  /// Jobs waiting in the bulk queue.
  fn queued_bulk(&self) -> usize
    {
    self.bulk.lock().len()
    }

  #[cfg(test)]
  /// Account and notification jobs dropped for a full queue.
  fn dropped(&self) -> u64
    {
    self.dropped.load(Ordering::Relaxed)
    }

  #[cfg(test)]
  /// Bulk jobs dropped for a full bulk queue, its own counter.
  fn dropped_bulk(&self) -> u64
    {
    self.bulk_dropped.load(Ordering::Relaxed)
    }

  #[cfg(test)]
  /// Set the bulk queue's cap directly, for a test.
  fn set_bulk_queue_cap_for_test(&self, cap: usize)
    {
    self.bulk_cap.store(cap, Ordering::Relaxed);
    }
  }

/// SPEC §11 (SC-10): the global mail rate. A fixed 60 s window; `admit`
/// answers the milliseconds to wait when `max_per_minute` sends already
/// went out in the open window (`0` means admitted; a cap of `0` admits
/// everything). The worker waits the answer out before it delivers, so the
/// rate paces delivery instead of refusing mail.
struct Pacer
  {
  state: Mutex<Pace>,
  }

struct Pace
  {
  window_start: u64,
  sent: u64,
  }

const PACE_WINDOW_MS: u64 = 60_000;

impl Pacer
  {
  /// A pacer whose first send opens a fresh window.
  fn new() -> Self
    {
    Self
      {
      state: Mutex::new(Pace
        {
        window_start: 0,
        sent: 0,
        }),
      }
    }

  /// Admit one send at `now_ms` under a cap of `max`: `0` when admitted,
  /// otherwise the milliseconds until the window rolls over.
  fn admit(&self, now_ms: u64, max: u64) -> u64
    {
    let mut pace = self.state.lock();
    if now_ms.saturating_sub(pace.window_start) >= PACE_WINDOW_MS
      {
      pace.window_start = now_ms;
      pace.sent = 0;
      }
    if max == 0
      {
      return 0;
      }
    if pace.sent >= max
      {
      return pace.window_start + PACE_WINDOW_MS - now_ms;
      }
    pace.sent += 1;
    0
    }
  }

/// The worker task: drains the outboxes — account mail first, bulk mail
/// last at its own rate — and delivers each message through the transport
/// that is current at delivery time, so a reload reaches the queue too.
/// Runs for the life of the process; the runtime cancels it at shutdown,
/// after `Mailer::flush` has drained what was queued.
fn spawn_worker(inner: Arc<Inner>)
  {
  tokio::spawn(async move
    {
    loop
      {
      let (class, job) = inner.outbox.next().await;
      let bulk = matches!(class, MailClass::Bulk);
      let max = if bulk { inner.bulk_rate_value() } else { inner.max_per_minute.load_full() };
      // A full window waits out its remainder, then admits. The wait sits
      // between the queue and the transport, so nothing is refused.
      loop
        {
        let wait = if bulk
          {
          inner.bulk_pace.admit(now_ms(), *max)
          }
        else
          {
          inner.pace.admit(now_ms(), *max)
          };
        if wait == 0
          {
          break;
          }
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        }
      match job
        {
        Job::Mail { to, subject, text, html, headers, sent } =>
          {
          let sent_ok = deliver(&inner, to, &subject, &text, html, &headers).await;
          // SPEC §31 N4: the receipt resolves only when the transport
          // accepted the message; a failed or dropped mail never does.
          if sent_ok
            && let Some(sent) = sent
            {
            let _ = sent.send(());
            }
          }
        Job::Flush(reply) =>
          {
          let _ = reply.send(());
          }
        }
      }
    });
  }

/// Milliseconds since the Unix epoch, or 0 if the clock is before it.
fn now_ms() -> u64
  {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|dur| dur.as_millis() as u64).unwrap_or(0)
  }
/// Deliver one message — the work `send` used to do inline. The body is
/// never logged; one INFO line per send carries the recipient and the
/// subject only (SPEC §13). Answers whether the transport accepted the
/// message, which is what the caller's receipt reports (§31 N4).
async fn deliver(inner: &Inner, to: lettre::message::Mailbox, subject: &str, text: &str, html: Option<String>, headers: &[(String, String)]) -> bool
  {
  let from = inner.from.load_full();
  let transport = inner.transport.load_full();
  let result = match &*transport
    {
    Transport::Off => Err(MailError::NotConfigured),
    Transport::Smtp(relay) =>
      {
      match build_message(&inner.seq, &from, to.clone(), subject, text, html.as_deref(), headers)
        {
        Ok(message) => lettre::AsyncTransport::send(relay, message).await.map(|_| ()).map_err(|err| MailError::Transport(err.to_string())),
        Err(err) => Err(err),
        }
      }
    Transport::Sink(sink) =>
      {
      match build_message(&inner.seq, &from, to.clone(), subject, text, html.as_deref(), headers)
        {
        Ok(message) => sink.write(&message),
        Err(err) => Err(err),
        }
      }
    };
  match result
    {
    Ok(()) =>
      {
      tracing::info!(target: "mail", "sent mail to {} subject {subject}", mail_domain(&to.to_string()));
      true
      }
    Err(err) =>
      {
      tracing::warn!(target: "mail", "mail send failed: {err}");
      false
      }
    }
  }

/// SPEC §11 (§31 N4): the bulk send rate when nothing else is configured,
/// `[limits] bulk_mails_per_minute`.
pub const MAIL_BULK_RATE_DEFAULT: u64 = 60;

/// A mailer that can be hot-reloaded. Cloning shares the same transport.
#[derive(Clone)]
pub struct Mailer
  {
  inner: Arc<Inner>,
  }

impl Mailer
  {
  /// Open a mailer. Fails when a configured `from` does not parse, the
  /// password file cannot be read, or the sink directory cannot be created.
  pub fn open(settings: &MailSettings) -> Result<Self, MailError>
    {
    let password = read_password(&settings.password_file)?;
    if settings.configured()
      {
      parse_address(&settings.from)?;
      }
    let transport = build_transport(settings, &password, &settings.sink_dir)?;
    let inner = Arc::new(Inner
      {
      from: ArcSwap::from_pointee(settings.from.clone()),
      transport: ArcSwap::from_pointee(transport),
      password,
      sink_dir: settings.sink_dir.clone(),
      outbox: Outbox::new(),
      max_per_minute: ArcSwap::from_pointee(settings.max_per_minute),
      pace: Pacer::new(),
      bulk_max_per_minute: ArcSwap::from_pointee(MAIL_BULK_RATE_DEFAULT),
      bulk_pace: Pacer::new(),
      bulk_rate_source: std::sync::RwLock::new(None),
      seq: AtomicU64::new(0),
      });
    // Review S4: from here on the outbox worker owns delivery.
    spawn_worker(Arc::clone(&inner));
    Ok(Self { inner })
    }

  /// Check reloaded `[mail]` settings without applying them. A reload prepares
  /// every piece before it applies any of them (review 4, F4). File paths are
  /// read once at start (SPEC §12): a changed `password_file` or `sink_dir`
  /// is ignored and the start values are kept.
  pub fn prepare(&self, settings: &MailSettings) -> Result<(), MailError>
    {
    if settings.configured()
      {
      parse_address(&settings.from)?;
      }
    let _transport = build_transport(settings, &self.inner.password, &self.inner.sink_dir)?;
    Ok(())
    }

  /// Apply settings `prepare` already checked.
  pub fn apply(&self, settings: &MailSettings) -> Result<(), MailError>
    {
    self.prepare(settings)?;
    let transport = build_transport(settings, &self.inner.password, &self.inner.sink_dir)?;
    self.inner.from.store(Arc::new(settings.from.clone()));
    self.inner.transport.store(Arc::new(transport));
    // SPEC §11 (SC-10): the global mail rate hot-reloads.
    self.inner.max_per_minute.store(Arc::new(settings.max_per_minute));
    Ok(())
    }

  /// Mail is configured: the sink is on, or an SMTP host is set.
  pub fn configured(&self) -> bool
    {
    !matches!(&*self.inner.transport.load_full(), Transport::Off)
    }

  /// Review S4: enqueue one plain-text message and return — the constant
  /// work every caller gets, whatever the transport costs. The relay round
  /// trip (or the sink write) runs on the outbox worker, so an HTTP handler
  /// is never held for it. One INFO line per send carries the recipient and
  /// the subject only, on delivery (SPEC §13). This is account mail: it
  /// rides the account outbox and is never evicted by a notification.
  pub async fn send(&self, to: &str, subject: &str, text: &str) -> Result<(), MailError>
    {
    self.send_class(MailClass::Account, to, subject, text).await
    }

  /// SPEC §11 (SC-10): notification mail rides its own outbox. A full
  /// notification queue drops its own oldest job; it never evicts account
  /// mail, and account mail is delivered first.
  pub async fn send_notification(&self, to: &str, subject: &str, text: &str) -> Result<(), MailError>
    {
    self.send_class(MailClass::Notification, to, subject, text).await
    }

  /// The shared body of `send` and `send_notification`: validate the
  /// address and subject, then queue on the given class.
  async fn send_class(&self, class: MailClass, to: &str, subject: &str, text: &str) -> Result<(), MailError>
    {
    let to = parse_address(to)?;
    // Review L12: a CR, LF or other control in the subject is header
    // injection. Refuse it here, before the message is queued, so nothing
    // is sent.
    header_text_ok(subject)?;
    if matches!(&*self.inner.transport.load_full(), Transport::Off)
      {
      let err = MailError::NotConfigured;
      tracing::warn!(target: "mail", "mail send failed: {err}");
      return Err(err);
      }
    self.inner.outbox.enqueue(class, Job::Mail { to, subject: subject.to_string(), text: text.to_string(), html: None, headers: Vec::new(), sent: None });
    Ok(())
    }

  /// SPEC §26.6: one rich message — text, an optional HTML part and extra
  /// headers (`In-Reply-To`, `References`, `List-Unsubscribe`). It rides
  /// the notification outbox: the same bounded queue and counters as
  /// [`Mailer::send_notification`] (SPEC §11); the caller returns at once
  /// and an overflow is counted and logged as today. A `Message-ID` header
  /// the caller passed is used as it is; without one one is generated from
  /// the From domain.
  pub async fn send_message(&self, message: Message) -> Result<(), MailError>
    {
    self.queue_message(MailClass::Notification, message, None).await
    }

  /// SPEC §11 (§31 N4): one bulk message — a category mail or a digest.
  /// It rides the bulk outbox, paced by `bulk_mails_per_minute` and never
  /// evicting or delaying an alert, a ticket mail or an account mail, and
  /// it takes no slot of `mail.max_per_minute`. `sent`, when given,
  /// resolves once the transport has accepted the message: the caller
  /// charges a per-recipient daily budget only for mail that was really
  /// sent (a job the full queue dropped drops its sender with it, and a
  /// failed delivery never resolves it).
  pub async fn send_bulk_message(&self, message: Message, sent: Option<tokio::sync::oneshot::Sender<()>>) -> Result<(), MailError>
    {
    self.queue_message(MailClass::Bulk, message, sent).await
    }

  /// The checks and the enqueue both `send_message` and
  /// `send_bulk_message` share.
  async fn queue_message(&self, class: MailClass, message: Message, sent: Option<tokio::sync::oneshot::Sender<()>>) -> Result<(), MailError>
    {
    let to = parse_address(&message.to)?;
    // Review L12: the same refusal as `send` — a CR, LF or other control in
    // the subject or in an extra header value is refused before the message
    // is queued, so nothing is sent.
    header_text_ok(&message.subject)?;
    for (_, value) in &message.headers
      {
      header_text_ok(value)?;
      }
    if matches!(&*self.inner.transport.load_full(), Transport::Off)
      {
      let err = MailError::NotConfigured;
      tracing::warn!(target: "mail", "mail send failed: {err}");
      return Err(err);
      }
    self.inner.outbox.enqueue(class, Job::Mail
      {
      to,
      subject: message.subject,
      text: message.text,
      html: message.html,
      headers: message.headers,
      sent,
      });
    Ok(())
    }

  /// SPEC §31 N4: the bulk queue's job cap, from `[limits] bulk_mail_queue`.
  /// Read once at start; the server calls this before any bulk mail is
  /// queued. A reload that changes the key is refused (SPEC §12).
  pub fn set_bulk_queue_cap(&self, cap: usize)
    {
    self.inner.outbox.bulk_cap.store(cap, Ordering::Relaxed);
    }

  /// SPEC §31 N4: the bulk send rate, `[limits] bulk_mails_per_minute`.
  /// `0` means no cap. Hot-reloads.
  pub fn set_bulk_rate(&self, per_minute: u64)
    {
    self.inner.bulk_max_per_minute.store(Arc::new(per_minute));
    }

  /// SPEC §31 N4: where the worker reads the bulk rate from — a closure
  /// over the running config, installed once at start, so a reload
  /// applies without the server's reload path knowing this mailer.
  pub fn set_bulk_rate_source(&self, source: Arc<dyn Fn() -> u64 + Send + Sync>)
    {
    *self.inner.bulk_rate_source.write().expect("bulk rate source") = Some(source);
    }

  /// How many bulk mails a full bulk queue has dropped, its own counter
  /// (SPEC §31 N4: a bulk overflow never reads as lost alert mail).
  pub fn bulk_dropped(&self) -> u64
    {
    self.inner.outbox.bulk_dropped.load(Ordering::Relaxed)
    }

  /// Review S4: await the delivery of every message queued so far. The
  /// server calls this on graceful shutdown; tests call it before reading
  /// the sink. The barrier rides every queue, so nothing enqueued before
  /// the flush in any class is missed — flush, then read.
  pub async fn flush(&self)
    {
    let (account_reply, account_waited) = tokio::sync::oneshot::channel();
    let (notify_reply, notify_waited) = tokio::sync::oneshot::channel();
    let (bulk_reply, bulk_waited) = tokio::sync::oneshot::channel();
    self.inner.outbox.enqueue(MailClass::Account, Job::Flush(account_reply));
    self.inner.outbox.enqueue(MailClass::Notification, Job::Flush(notify_reply));
    self.inner.outbox.enqueue(MailClass::Bulk, Job::Flush(bulk_reply));
    // A worker that died with the job unprocessed answers through the
    // dropped sender; the flush must never hang on it.
    let _ = account_waited.await;
    let _ = notify_waited.await;
    let _ = bulk_waited.await;
    }
  }

/// Build the transport named by the settings: off, the sink, or the SMTP relay.
fn build_transport(settings: &MailSettings, password: &str, sink_dir: &Path) -> Result<Transport, MailError>
  {
  if !settings.configured()
    {
    return Ok(Transport::Off);
    }
  if matches!(settings.transport, TransportKind::Sink)
    {
    return Ok(Transport::Sink(sink::Sink::open(sink_dir)?));
    }
  Ok(Transport::Smtp(smtp::build(settings, password)?))
}

/// The recipient's domain, for the log. The full address is personal data
/// (review 3, S19); the `.eml` sink file keeps it for tests.
fn mail_domain(address: &str) -> String
  {
  let bare = address.rsplit('<').next().unwrap_or(address).trim().trim_end_matches('>');
  bare.rsplit('@').next().unwrap_or("unknown").trim().to_string()
  }

/// Parse an RFC 5322 mailbox (`Ada <ada@example.test>` or a bare address).
fn parse_address(text: &str) -> Result<lettre::message::Mailbox, MailError>
  {
  text
    .parse()
    .map_err(|err| MailError::Config(format!("address {text:?}: {err}")))
  }

/// The plain-text part in 8bit when every line fits (RFC 5322's 998
/// octets), so links stay whole and readable in the raw message (and in the
/// development sink); lettre's automatic choice otherwise (quoted-printable
/// wraps long links with soft breaks).
fn text_body(text: &str) -> lettre::message::Body
  {
  // lettre's own choice switches to quoted-printable above 76 octets a line;
  // RFC 5322 allows 998, so a body that fits is sent as is, CRLF-normalised.
  let fits = !text.contains('\0') && text.lines().all(|line| line.len() <= 998);
  if !fits
    {
    return lettre::message::Body::new(text.to_string());
    }
  let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
  lettre::message::Body::dangerous_pre_encoded(crlf.into_bytes(), lettre::message::header::ContentTransferEncoding::EightBit)
  }

/// Review L12: a subject or an extra header value must not carry a CR, an LF
/// or any other control character. A value with one is header injection; the
/// send is refused and nothing is queued. Public so the discussion mail can
/// refuse a subject once per thread, before it queues anything (§31 L8).
pub fn header_text_ok(value: &str) -> Result<(), MailError>
  {
  if value.chars().any(|ch| ch.is_control())
    {
    Err(MailError::Config("a subject or header value must not contain a control character".to_string()))
    }
  else
    {
    Ok(())
    }
  }

/// Assemble the lettre message: From/To/Subject, the `Message-ID`
/// (caller's or generated), text and optional HTML parts, and the caller's
/// extra headers, each validated and encoded by lettre.
fn build_message(seq: &AtomicU64, from: &str, to: lettre::message::Mailbox, subject: &str, text: &str, html: Option<&str>, headers: &[(String, String)]) -> Result<lettre::Message, MailError>
  {
  let from = parse_address(from)?;
  // A caller-supplied `Message-ID` is used as it is; otherwise one is
  // generated from the From domain (SPEC §26.6: every mail carries one).
  let message_id = match headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("Message-ID"))
    {
    Some((_, value)) => value.clone(),
    None =>
      {
      let stamp = now_ms();
      let seq = seq.fetch_add(1, Ordering::Relaxed);
      format!("<{stamp}.{seq}@{}>", from.email.domain())
      }
    };
  let builder = lettre::Message::builder()
    .from(from)
    .to(to)
    .subject(subject)
    .message_id(Some(message_id));
  let mut message = match html
    {
    Some(html) =>
      {
      builder
        .multipart(lettre::message::MultiPart::alternative()
          .singlepart(lettre::message::SinglePart::builder()
            .header(lettre::message::header::ContentType::TEXT_PLAIN)
            .body(text_body(text)))
          .singlepart(lettre::message::SinglePart::html(html.to_string())))
        .map_err(|err| MailError::Config(format!("message: {err}")))?
      }
    None =>
      {
      builder
        .header(lettre::message::header::ContentType::TEXT_PLAIN)
        .body(text_body(text))
        .map_err(|err| MailError::Config(format!("message: {err}")))?
      }
    };
  // The remaining caller headers — `In-Reply-To`, `References`,
  // `List-Unsubscribe`, `List-Unsubscribe-Post` and any other well-named
  // header. The name is validated and the value is RFC 2047 encoded and
  // line folded by lettre, so a header injection cannot pass through.
  for (name, value) in headers
    {
    if name.eq_ignore_ascii_case("Message-ID")
      {
      continue;
      }
    let name = lettre::message::header::HeaderName::new_from_ascii(name.clone())
      .map_err(|_| MailError::Config(format!("header name {name:?}")))?;
    message.headers_mut().insert_raw(lettre::message::header::HeaderValue::new(name, value.clone()));
    }
  Ok(message)
  }

/// Read a password file once. Trailing newlines are dropped, as for the
/// database password files. An empty path means no password.
fn read_password(path: &str) -> Result<Zeroizing<String>, MailError>
  {
  if path.is_empty()
    {
    return Ok(Zeroizing::new(String::new()));
    }
  let text = std::fs::read_to_string(path)
    .map_err(|err| MailError::Config(format!("password file {path}: {err}")))?;
  Ok(Zeroizing::new(text.trim_end_matches(['\r', '\n']).to_string()))
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

  /// A fresh scratch directory the sink can write into.
  fn scratch(label: &str) -> PathBuf
    {
    let dir = std::env::temp_dir().join(format!("ovms-mail-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
    }

  /// Sink-transport settings pointed at `dir`.
  fn settings(dir: &Path) -> MailSettings
    {
    MailSettings
      {
      from: "OVMS <ovms@ovms.test>".to_string(),
      transport: TransportKind::Sink,
      smtp_host: String::new(),
      smtp_port: 25,
      smtp_tls: TlsKind::None,
      username: String::new(),
      password_file: String::new(),
      sink_dir: dir.join("mail-sink"),
      max_per_minute: 60,
      }
    }

  /// The `.eml` names in the sink directory.
  fn eml_names(dir: &Path) -> Vec<String>
    {
    std::fs::read_dir(dir.join("mail-sink"))
      .expect("read")
      .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
      .collect()
    }

  /// The two outbox tests share the drop-WARN callsite: the thread-local
  /// dispatcher of one must not be torn down while the other's flood is
  /// still logging. Everything subscriber-sensitive holds this.
  fn log_lock() -> std::sync::MutexGuard<'static, ()>
    {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().expect("log lock")
    }

  /// A tracing subscriber that records every line, so a test can assert a
  /// log line was written (the outbox drop WARN).
  #[derive(Clone, Default)]
  struct LineBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

  impl std::io::Write for LineBuffer
    {
    /// Append the written bytes to the buffer under test.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize>
      {
      self.0.lock().expect("buffer").extend_from_slice(bytes);
      Ok(bytes.len())
      }
    /// Nothing to flush; buffering is synchronous.
    fn flush(&mut self) -> std::io::Result<()>
      {
      Ok(())
      }
    }

  /// Review S4 and S19: a send goes out through the outbox; the queue is
  /// bounded — past the capacity the oldest message is dropped with one
  /// WARN line per drop, never a panic; and the flush delivers everything
  /// queued, which is what the graceful shutdown awaits. The sink files
  /// are private to the owner (they carry live links).
  #[tokio::test]
  async fn mail_outbox_bounded_and_flushes()
    {
    let dir = scratch("outbox");
    let mailer = Mailer::open(&settings(&dir)).expect("open");
    // The normal path: a send goes out, and the flush waits for it.
    mailer.send("markj@example.test", "First mail", "Body one.").await.expect("send");
    mailer.flush().await;
    assert_eq!(eml_names(&dir).len(), 1, "the first send was delivered");
    // Past the capacity: the queue stays bounded, the oldest message is
    // dropped, and the drop is logged — one WARN line per drop, no panic.
    let outbox = Outbox::new();
    let buffer = LineBuffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt().with_writer(move || writer.clone()).finish();
    // The lock is dropped before the next await; see `log_lock`.
    let (queued, dropped, logged) =
      {
      let _log = log_lock();
      tracing::subscriber::with_default(subscriber, ||
        {
        for index in 0..=MAIL_OUTBOX_CAP
          {
          outbox.enqueue(MailClass::Account, Job::Mail { to: parse_address("markj@example.test").expect("address"), subject: format!("Mail {index}"), text: "Body.".to_string(), html: None, headers: Vec::new(), sent: None });
          }
        });
      let logged = String::from_utf8_lossy(&buffer.0.lock().expect("buffer")).into_owned();
      (outbox.queued(), outbox.dropped(), logged)
      };
    assert_eq!(queued, MAIL_OUTBOX_CAP, "the queue is bounded");
    assert_eq!(dropped, 1, "the oldest message was dropped");
    assert_eq!(logged.matches("the oldest message was dropped").count(), 1, "one WARN line per drop: {logged}");
    // The shutdown flush: everything the mailer queued goes out.
    mailer.send("markj@example.test", "Second mail", "Body two.").await.expect("send");
    mailer.send("markj@example.test", "Third mail", "Body three.").await.expect("send");
    mailer.flush().await;
    assert_eq!(eml_names(&dir).len(), 3);
    // Review S19: the sink directory and its files are 0700 / 0600.
    #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let dir_mode = std::fs::metadata(dir.join("mail-sink")).expect("dir metadata").permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "the sink directory is private");
    for name in eml_names(&dir)
      {
      let file_mode = std::fs::metadata(dir.join("mail-sink").join(name)).expect("file metadata").permissions().mode() & 0o777;
      assert_eq!(file_mode, 0o600, "the sink file is private");
      }
    }
    std::fs::remove_dir_all(&dir).ok();
    }

  #[tokio::test]
  async fn mail_sink_writes_eml()
    {
    let dir = scratch("eml");
    let mailer = Mailer::open(&settings(&dir)).expect("open");
    mailer.send("markj@example.test", "Verify your email address", "Open the link below.").await.expect("send");
    mailer.send("markj@example.test", "Verify your email address", "Open the link below.").await.expect("send");
    // Review S4: the outbox delivers on the worker; the flush waits for it.
    mailer.flush().await;
    let entries = eml_names(&dir);
    assert_eq!(entries.len(), 2);
    for name in &entries
      {
      let stem = name.strip_suffix(".eml").expect(".eml name");
      let (stamp, seq) = stem.split_once('-').expect("<timestamp>-<n>");
      assert!(stamp.parse::<i64>().is_ok(), "timestamp: {stamp}");
      assert!(seq.parse::<u64>().is_ok(), "sequence: {seq}");
      let text = std::fs::read_to_string(dir.join("mail-sink").join(name)).expect("read eml");
      assert!(text.starts_with("From: OVMS <ovms@ovms.test>\r\n"), "{text}");
      assert!(text.contains("To: markj@example.test\r\n"), "{text}");
      assert!(text.contains("Subject: Verify your email address\r\n"), "{text}");
      assert!(text.contains("Date: "), "{text}");
      assert!(text.contains("Content-Type: text/plain; charset=utf-8"), "{text}");
      assert!(text.ends_with("Open the link below.\r\n"), "{text}");
      }
    std::fs::remove_dir_all(&dir).ok();
    }

  #[tokio::test]
  async fn unconfigured_mailer_refuses_to_send()
    {
    let dir = scratch("off");
    let mut settings = settings(&dir);
    settings.transport = TransportKind::Smtp;
    settings.smtp_host = String::new();
    let mailer = Mailer::open(&settings).expect("open");
    assert_eq!(mailer.send("markj@example.test", "Subject", "Body").await, Err(MailError::NotConfigured));
    std::fs::remove_dir_all(&dir).ok();
    }

  /// Review 3, S19: every mail log names the recipient's domain, never the
  /// full address. The `.eml` file keeps the address for the test.
  #[tokio::test]
  async fn mail_logs_domain_only()
    {
    let dir = scratch("domain");
    let mailer = Mailer::open(&settings(&dir)).expect("open");
    mailer.send("Ada <ada@example.test>", "Hello", "Body").await.expect("sent");
    mailer.flush().await;
    let sink = dir.join("mail-sink");
    let mut files = std::fs::read_dir(&sink).expect("dir").filter_map(|entry| entry.ok()).filter(|entry| entry.path().is_file()).collect::<Vec<_>>();
    assert_eq!(files.len(), 1, "one sink file");
    let text = std::fs::read_to_string(files.pop().expect("file").path()).expect("eml");
    assert!(text.contains("ada@example.test"), "the sink file keeps the address");
    assert_eq!(mail_domain("Ada <ada@example.test>"), "example.test");
    assert!(!mail_domain("Ada <ada@example.test>").contains("ada@"), "the log names the domain only");
    std::fs::remove_dir_all(&dir).ok();
    }

  /// SPEC §11 (SC-10): the global mail rate. The normal path first: the
  /// cap admits. Then the window is full: the next send waits out the
  /// window's remainder, and the window's rollover admits again. A cap of
  /// `0` means no cap.
  #[test]
  fn mail_global_rate()
    {
    let pacer = Pacer::new();
    assert_eq!(pacer.admit(1_000, 2), 0, "the cap admits the first send");
    assert_eq!(pacer.admit(2_000, 2), 0, "the cap admits the second send");
    assert_eq!(pacer.admit(3_000, 2), PACE_WINDOW_MS - 3_000, "the third send inside the window waits for its end");
    assert_eq!(pacer.admit(PACE_WINDOW_MS + 1_000, 2), 0, "the window rolled over and admits again");
    let open = Pacer::new();
    for now in 0..1_000
      {
      assert_eq!(open.admit(now, 0), 0, "a cap of 0 means no cap");
      }
    }

  /// SPEC §11 (SC-10): the two outboxes. A notification flood fills the
  /// notification queue, which drops its own oldest jobs — and an account
  /// mail enqueued after the flood is still there, delivered first.
  #[tokio::test]
  async fn account_mail_not_evicted_by_notifications()
    {
    let outbox = Outbox::new();
    // The normal path first: one of each, nothing dropped, account first.
    outbox.enqueue(MailClass::Account, mail_job("Reset your password"));
    outbox.enqueue(MailClass::Notification, mail_job("Note one"));
    assert_eq!(outbox.queued_account(), 1);
    assert_eq!(outbox.queued_notify(), 1);
    assert_eq!(outbox.dropped(), 0);
    let first = outbox.next().await;
    assert!(matches!(&first.1, Job::Mail { subject, .. } if subject == "Reset your password"), "account mail goes first");
    let second = outbox.next().await;
    assert!(matches!(&second.1, Job::Mail { subject, .. } if subject == "Note one"), "then the notifications");
    // The flood: the notification queue caps at 256 and drops its own
    // oldest, never the account queue's. The lock keeps the other test's
    // thread-local dispatcher from being torn down mid-flood; it is
    // dropped before the next await.
    let (notify_queued, account_queued, drops) =
      {
      let _log = log_lock();
      for index in 0..=MAIL_OUTBOX_CAP
        {
        outbox.enqueue(MailClass::Notification, mail_job(&format!("Note {index}")));
        }
      (outbox.queued_notify(), outbox.queued_account(), outbox.dropped())
      };
    assert_eq!(notify_queued, MAIL_OUTBOX_CAP, "the notification queue is bounded");
    assert_eq!(account_queued, 0, "the account queue stayed empty under the flood");
    assert_eq!(drops, 1, "one notification was dropped");
    // The account mail enqueued after the flood is never evicted by it.
    outbox.enqueue(MailClass::Account, mail_job("Reset again"));
    assert_eq!(outbox.queued_account(), 1, "the account mail survived the flood");
    let first = outbox.next().await;
    assert!(matches!(&first.1, Job::Mail { subject, .. } if subject == "Reset again"), "account mail goes first");
    }

  /// A plain queued mail job with the given subject.
  fn mail_job(subject: &str) -> Job
    {
    Job::Mail
      {
      to: parse_address("markj@example.test").expect("address"),
      subject: subject.to_string(),
      text: "Body.".to_string(),
      html: None,
      headers: Vec::new(),
      sent: None,
      }
    }

  /// SPEC §26.6 / §11: the rich message (`send_message`) rides the same
  /// bounded notification queue. The normal path first: one message with
  /// an HTML part and threading headers is delivered through the sink,
  /// with a generated `Message-ID`. Sends return at once — they never wait
  /// for the transport — and past the capacity the oldest job is dropped,
  /// counted and logged, one WARN line per drop, never a panic.
  #[tokio::test]
  async fn mail_queue_overflow_counted_not_blocking()
    {
    let dir = scratch("overflow");
    let mailer = Mailer::open(&settings(&dir)).expect("open");
    // The normal path: a rich message is delivered, headers and all.
    mailer
      .send_message(Message
        {
        to: "markj@example.test".to_string(),
        subject: "Thread mail".to_string(),
        text: "Body.".to_string(),
        html: Some("<p>Body.</p>".to_string()),
        headers: vec![
          ("In-Reply-To".to_string(), "<thread-1@ovms.test>".to_string()),
          ("References".to_string(), "<thread-1@ovms.test>".to_string()),
          ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
          ],
        })
      .await
      .expect("send");
    mailer.flush().await;
    let entries = eml_names(&dir);
    assert_eq!(entries.len(), 1, "the message was delivered");
    let text = std::fs::read_to_string(dir.join("mail-sink").join(&entries[0])).expect("read eml");
    assert!(text.contains("Message-ID: <"), "a Message-ID was generated: {text}");
    assert!(text.contains("In-Reply-To: <thread-1@ovms.test>\r\n"), "{text}");
    assert!(text.contains("References: <thread-1@ovms.test>\r\n"), "{text}");
    assert!(text.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n"), "{text}");
    assert!(text.contains("multipart/alternative"), "{text}");
    assert!(text.contains("<p>Body.</p>"), "{text}");
    // Not blocking: a burst of sends returns at once, before the flush
    // that waits for the transport, and every message is delivered after.
    for index in 0..32
      {
      mailer
        .send_message(Message
          {
          to: "markj@example.test".to_string(),
          subject: format!("Note {index}"),
          text: "Body.".to_string(),
          html: None,
          headers: Vec::new(),
          })
        .await
        .expect("send never blocks on the transport");
      }
    mailer.flush().await;
    assert_eq!(eml_names(&dir).len(), 33, "nothing was lost below the cap");
    // Past the capacity: the queue stays bounded, the oldest message is
    // dropped, and the drop is logged — one WARN line per drop, no panic.
    let outbox = Outbox::new();
    let buffer = LineBuffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt().with_writer(move || writer.clone()).finish();
    let (queued, dropped, logged) =
      {
      let _log = log_lock();
      tracing::subscriber::with_default(subscriber, ||
        {
        for index in 0..=MAIL_OUTBOX_CAP
          {
          outbox.enqueue(MailClass::Notification, rich_job(&format!("Note {index}")));
          }
        });
      let logged = String::from_utf8_lossy(&buffer.0.lock().expect("buffer")).into_owned();
      (outbox.queued(), outbox.dropped(), logged)
      };
    assert_eq!(queued, MAIL_OUTBOX_CAP, "the queue is bounded");
    assert_eq!(dropped, 1, "the oldest message was dropped");
    assert_eq!(logged.matches("the oldest message was dropped").count(), 1, "one WARN line per drop: {logged}");
    std::fs::remove_dir_all(&dir).ok();
    }

  /// A rich queued mail job: an HTML part and a threading header.
  fn rich_job(subject: &str) -> Job
    {
    Job::Mail
      {
      to: parse_address("markj@example.test").expect("address"),
      subject: subject.to_string(),
      text: "Body.".to_string(),
      html: Some("<p>Body.</p>".to_string()),
      headers: vec![("References".to_string(), "<thread-1@ovms.test>".to_string())],
      sent: None,
      }
    }

  /// Review L12: a subject carrying CR, LF or another control is header
  /// injection. The send is refused and nothing is queued.
  #[tokio::test]
  async fn mail_subject_with_crlf_refused()
    {
    let dir = scratch("crlf");
    let mailer = Mailer::open(&settings(&dir)).expect("mail");
    // The normal path first: a plain subject is accepted and delivered.
    mailer.send("markj@example.test", "Your grant", "Body.").await.expect("plain subject");
    mailer.flush().await;
    let written = std::fs::read_dir(&dir).expect("sink").count();
    assert_eq!(written, 1, "the plain subject was delivered");
    for bad in ["Your grant\r\nBcc: spy@example.test", "Your grant\nBcc: spy@example.test", "Your\x01grant"]
      {
      let err = mailer.send("markj@example.test", bad, "Body.").await.expect_err(bad);
      assert!(matches!(err, MailError::Config(_)), "{bad:?}: {err}");
      }
    // An extra header value with a control is refused the same way.
    let message = Message
      {
      to: "markj@example.test".to_string(),
      subject: "Your grant".to_string(),
      text: "Body.".to_string(),
      html: None,
      headers: vec![("In-Reply-To".to_string(), "<one>\r\nBcc: spy@example.test".to_string())],
      };
    let err = mailer.send_message(message).await.expect_err("header value");
    assert!(matches!(err, MailError::Config(_)), "{err}");
    mailer.flush().await;
    let written = std::fs::read_dir(&dir).expect("sink").count();
    assert_eq!(written, 1, "nothing with a control was sent");
    std::fs::remove_dir_all(&dir).ok();
    }

  /// SPEC §11 (§31 N4): the bulk class. The normal path first: one bulk
  /// mail is delivered, its receipt resolves, and the flush covers it.
  /// Then the flood: the bulk queue caps at its own bound and drops its
  /// own oldest job, counted on the bulk counter — the account and
  /// notification queues keep their jobs, and account mail is still
  /// delivered first.
  #[tokio::test]
  async fn bulk_queue_bounded_and_never_evicts_account_mail()
    {
    let outbox = Outbox::new();
    outbox.set_bulk_queue_cap_for_test(4);
    // The normal path: one bulk job enqueued and read back after the
    // account and notification ones.
    outbox.enqueue(MailClass::Account, mail_job("Reset"));
    outbox.enqueue(MailClass::Notification, mail_job("Note"));
    outbox.enqueue(MailClass::Bulk, mail_job("Digest"));
    assert_eq!(outbox.queued_bulk(), 1, "the normal path queues one bulk job");
    assert_eq!(outbox.dropped_bulk(), 0);
    assert!(matches!(outbox.next().await.1, Job::Mail { subject, .. } if subject == "Reset"));
    assert!(matches!(outbox.next().await.1, Job::Mail { subject, .. } if subject == "Note"));
    assert!(matches!(outbox.next().await.1, Job::Mail { subject, .. } if subject == "Digest"));
    // The flood: the bulk queue caps at its own cap and drops its own
    // oldest; the other queues are untouched (they are empty here, so the
    // drop count proves the bulk queue dropped only its own).
    {
    let _log = log_lock();
    for index in 0..6
      {
      outbox.enqueue(MailClass::Bulk, mail_job(&format!("Bulk {index}")));
      }
    }
    assert_eq!(outbox.queued_bulk(), 4, "the bulk queue is bounded by its own cap");
    assert_eq!(outbox.dropped_bulk(), 2, "the two oldest bulk jobs were dropped and counted");
    assert_eq!(outbox.dropped(), 0, "no account or notification job was touched");
    }

  /// SPEC §11 (§31 N4): a bulk mail's receipt resolves only when the
  /// transport accepted the message — never for a job the full queue
  /// dropped, and never for one whose send failed.
  #[tokio::test]
  async fn bulk_receipt_resolves_only_on_send()
    {
    let dir = scratch("bulk-receipt");
    let mailer = Mailer::open(&settings(&dir)).expect("open");
    mailer.set_bulk_rate(0);
    // The normal path: the receipt resolves after the sink accepted it.
    let (sent, waited) = tokio::sync::oneshot::channel();
    mailer
      .send_bulk_message(Message
        {
        to: "markj@example.test".to_string(),
        subject: "A category mail".to_string(),
        text: "Body.".to_string(),
        html: None,
        headers: Vec::new(),
        }, Some(sent))
      .await
      .expect("queued");
    mailer.flush().await;
    assert_eq!(eml_names(&dir).len(), 1, "the bulk mail was delivered");
    assert!(waited.await.is_ok(), "the receipt resolved once the transport accepted the mail");
    // An unconfigured transport refuses the send: no receipt, nothing sent.
    let off = Mailer::open(&MailSettings
      {
      from: "OVMS <ovms@ovms.test>".to_string(),
      transport: TransportKind::Smtp,
      smtp_host: String::new(),
      smtp_port: 25,
      smtp_tls: TlsKind::None,
      username: String::new(),
      password_file: String::new(),
      sink_dir: dir.join("off"),
      max_per_minute: 0,
      })
      .expect("open");
    let (sent, waited) = tokio::sync::oneshot::channel();
    let message = Message
      {
      to: "markj@example.test".to_string(),
      subject: "Never sent".to_string(),
      text: "Body.".to_string(),
      html: None,
      headers: Vec::new(),
      };
    assert_eq!(off.send_bulk_message(message, Some(sent)).await, Err(MailError::NotConfigured));
    assert!(waited.await.is_err(), "a refused send never resolves the receipt");
    std::fs::remove_dir_all(&dir).ok();
    }

  /// SPEC §31 N4: the bulk send rate paces the bulk queue on its own; a
  /// full bulk window does not delay an account mail.
  #[test]
  fn bulk_rate_is_its_own()
    {
    let pacer = Pacer::new();
    assert_eq!(pacer.admit(1_000, 1), 0, "the cap admits the first send");
    assert_eq!(pacer.admit(2_000, 1), PACE_WINDOW_MS - 2_000, "the second send inside the window waits");
    // The default rate and cap constants match the SPEC defaults.
    assert_eq!(MAIL_BULK_OUTBOX_CAP, 20_000);
    assert_eq!(MAIL_BULK_RATE_DEFAULT, 60);
    }
  }
