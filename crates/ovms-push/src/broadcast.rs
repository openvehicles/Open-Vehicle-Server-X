// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The admin broadcast (SPEC §33.12): one push message to every registered
//! phone, sent by the one shared paced sender. There is no live fan-out and
//! no mail. The caller stores the message with the cars it goes to.

use std::collections::HashMap;
use std::sync::atomic::
  {
  AtomicBool,
  Ordering,
  };

use ovms_store::
  {
  PushRegistration,
  StoreError,
  unix_ms,
  };
use parking_lot::Mutex;

use crate::payload;
use crate::queue::Push;
use crate::send::
  {
  Delivery,
  SendResult,
  };
use crate::settings::PushSettings;

/// The largest serialised message on this path: 4096 bytes minus a
/// 256-byte reserve (SPEC §33.2, applied to every channel by §33.12).
const BYTES_MAX: usize = payload::EXPO_BYTES_MAX;

/// `admin.push.broadcast.create` takes a text of 1 to 1,000 characters
/// (SPEC §33.12).
pub const TEXT_MAX_CHARS: usize = 1000;

/// The type of a broadcast message (SPEC §33.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastKind
  {
  Info,
  Alert,
  }

impl BroadcastKind
  {
  pub fn of(name: &str) -> Option<Self>
    {
    match name
      {
      "info" => Some(Self::Info),
      "alert" => Some(Self::Alert),
      _ => None,
      }
    }

  pub fn name(&self) -> &'static str
    {
    match self
      {
      Self::Info => "info",
      Self::Alert => "alert",
      }
    }

  /// The delivery's `alert_type` letter, as `vehicle.notify.send` writes it.
  fn letter(&self) -> &'static str
    {
    match self
      {
      Self::Info => "I",
      Self::Alert => "A",
      }
    }

  /// The Expo channel name (SPEC §33.2): `info` is `normal` priority.
  fn channel(&self) -> &'static str
    {
    match self
      {
      Self::Info => "info",
      Self::Alert => "alert",
      }
    }
  }

/// The phones a broadcast would reach now, counted once per channel and
/// token; `gcm` counts as `fcm` (SPEC §33.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhoneCounts
  {
  pub total: u64,
  pub apns: u64,
  pub fcm: u64,
  pub expo: u64,
  pub not_configured: u64,
  }

/// One phone the broadcast sends to: the registration of the car whose
/// registration was renewed last (SPEC §33.12).
#[derive(Debug, Clone)]
pub struct Phone
  {
  pub id: i64,
  /// The channel as the sender spells it: `apns`, `fcm` or `expo`.
  pub channel: &'static str,
  /// The registration's own push type, passed on to the sender.
  pub push_type: String,
  pub key_type: String,
  pub token: String,
  pub vehicle_id: String,
  /// SPEC §33.1: `channelId` only for an `http-v2` registration.
  pub via_http_v2: bool,
  }

/// The progress of one broadcast (SPEC §33.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress
  {
  pub kind: String,
  pub total: u64,
  pub sent: u64,
  pub failed: u64,
  pub started_at: i64,
  /// `None` while the broadcast runs (SPEC §33.12).
  pub finished_at: Option<i64>,
  pub by: String,
  }

/// Why a broadcast did not start (SPEC §33.12).
#[derive(Debug)]
pub enum BroadcastError
  {
  /// A broadcast is still running: `409` `broadcast_running`.
  Running,
  /// No phone would be reached: `409` `broadcast_empty`.
  Empty,
  /// The store could not read the phones.
  Store(StoreError),
  }

/// The state of the broadcasts of this process (SPEC §33.12). Progress is
/// held in memory: a restart ends a running broadcast and it is not
/// resumed, so that nobody gets it twice.
pub struct Broadcasts
  {
  running: AtomicBool,
  last: Mutex<Option<Progress>>,
  }

impl Broadcasts
  {
  pub fn new() -> Self
    {
    Self
      {
      running: AtomicBool::new(false),
      last: Mutex::new(None),
      }
    }

  /// The latest broadcast of this process, `None` before the first.
  pub fn last(&self) -> Option<Progress>
    {
    self.last.lock().clone()
    }
  }

/// The one running broadcast. Dropping it lets the next one start, also when
/// the request that starts a broadcast is cancelled.
struct Running(std::sync::Arc<Broadcasts>);

impl Drop for Running
  {
  fn drop(&mut self)
    {
    self.0.running.store(false, Ordering::Release);
    }
  }

/// A broadcast that has started (SPEC §33.12).
#[derive(Debug, Clone)]
pub struct Started
  {
  pub phones: PhoneCounts,
  pub progress: Progress,
  /// Every car with a registration of a phone that is reached, each once.
  /// The message is stored with these cars.
  pub vehicles: Vec<String>,
  }

impl Default for Broadcasts
  {
  fn default() -> Self
    {
    Self::new()
    }
  }

/// The phones of the registrations given, counted once per channel and
/// token, with the delivery targets: the registration whose `updated_at` is
/// the newest names the car (SPEC §33.12). Mail targets and channels the
/// server has no handler for are not reached.
pub fn phones_of(rows: &[PushRegistration], settings: &PushSettings) -> (PhoneCounts, Vec<Phone>)
  {
  // One phone is one (channel, token) pair; the newest registration wins.
  let mut best: HashMap<(&'static str, &str), &PushRegistration> = HashMap::new();
  for row in rows
    {
    let channel = match row.push_type.to_ascii_lowercase().as_str()
      {
      "apns" => "apns",
      "fcm" | "gcm" => "fcm",
      "expo" => "expo",
      // Mail is not reached (SPEC §33.12); anything else has no handler.
      _ => continue,
      };
    match best.get(&(channel, row.token.as_str()))
      {
      Some(kept) if kept.updated_at > row.updated_at || (kept.updated_at == row.updated_at && kept.id > row.id) => {}
      _ =>
        {
        best.insert((channel, row.token.as_str()), row);
        }
      }
    }
  let mut counts = PhoneCounts::default();
  let mut phones = Vec::new();
  for ((channel, token), row) in best
    {
    let configured = match channel
      {
      "apns" => settings.apns_on(),
      "fcm" => settings.fcm_on(),
      // SPEC §8.5: Expo needs no credentials of its own.
      _ => true,
      };
    if !configured
      {
      counts.not_configured += 1;
      continue;
      }
    match channel
      {
      "apns" => counts.apns += 1,
      "fcm" => counts.fcm += 1,
      _ => counts.expo += 1,
      }
    phones.push(Phone
      {
      id: row.id,
      channel,
      push_type: row.push_type.clone(),
      key_type: row.key_type.clone(),
      token: token.to_string(),
      vehicle_id: row.vehicle_id.clone(),
      via_http_v2: row.via.as_deref() == Some("http-v2"),
      });
    }
  phones.sort_by_key(|phone| phone.id);
  counts.total = counts.apns + counts.fcm + counts.expo;
  (counts, phones)
  }

/// The cars of the registrations whose channel can be reached, each once.
fn vehicles_of(rows: &[PushRegistration], settings: &PushSettings) -> Vec<String>
  {
  let mut vehicles: Vec<String> = rows
    .iter()
    .filter(|row| match row.push_type.to_ascii_lowercase().as_str()
      {
      "apns" => settings.apns_on(),
      "fcm" | "gcm" => settings.fcm_on(),
      "expo" => true,
      _ => false,
      })
    .map(|row| row.vehicle_id.clone())
    .collect();
  vehicles.sort_unstable();
  vehicles.dedup();
  vehicles
  }

/// The delivery for one phone (SPEC §33.12): the message names the phone's
/// car, carries no notification id, and is shortened to the payload cap on
/// every channel, as §33.2 shortens the Expo body. The unused-registration
/// reminder (§33.13) builds its one message the same way.
pub(crate) fn delivery_of(kind: BroadcastKind, text: &str, phone: &Phone, sent: i64) -> Delivery
  {
  let message = match phone.channel
    {
    "apns" => payload::shortened(text, BYTES_MAX, |body| json_len(&payload::apns_payload(&phone.vehicle_id, body))),
    "fcm" => payload::shortened(text, BYTES_MAX, |body| json_len(&payload::fcm_payload(&phone.vehicle_id, kind.letter(), body, &phone.token, sent))),
    // The Expo builder shortens its own body to the same cap.
    _ => text.to_string(),
    };
  Delivery
    {
    registration_id: Some(phone.id),
    vehicle_id: phone.vehicle_id.clone(),
    alert_type: kind.letter().to_string(),
    message,
    push_type: phone.push_type.clone(),
    key_type: phone.key_type.clone(),
    token: phone.token.clone(),
    sent,
    // SPEC §33.12: one push can stand for the notifications of several
    // cars, so the Expo message carries no notification id and no subtype.
    notification_id: String::new(),
    subtype: String::new(),
    channel: kind.channel().to_string(),
    via_http_v2: phone.via_http_v2,
    }
  }

/// The serialised size of a payload, 0 when it cannot be built.
fn json_len(value: &serde_json::Value) -> usize
  {
  serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
  }

impl Push
  {
  /// The phones a broadcast would reach now (SPEC §33.12).
  pub async fn broadcast_phones(&self) -> Result<PhoneCounts, StoreError>
    {
    let settings = self.current();
    let rows = self.store.broadcast_registrations().await?;
    let (counts, _) = phones_of(&rows, &settings);
    Ok(counts)
    }

  /// The latest broadcast of this process, `None` before the first.
  pub fn broadcast_last(&self) -> Option<Progress>
    {
    self.broadcasts.last()
    }

  /// Start one broadcast (SPEC §33.12). It answers the state taken at the
  /// start; the message then runs in the background. One broadcast at a
  /// time, and none when no phone would be reached.
  pub async fn broadcast_start(&self, kind: BroadcastKind, text: String, by: &str) -> Result<Started, BroadcastError>
    {
    if self.broadcasts.running.swap(true, Ordering::AcqRel)
      {
      return Err(BroadcastError::Running);
      }
    let running = Running(self.broadcasts.clone());
    let settings = self.current();
    let rows = self.store.broadcast_registrations().await.map_err(BroadcastError::Store)?;
    let (counts, phones) = phones_of(&rows, &settings);
    if counts.total == 0
      {
      return Err(BroadcastError::Empty);
      }
    let progress = Progress
      {
      kind: kind.name().to_string(),
      total: counts.total,
      sent: 0,
      failed: 0,
      started_at: unix_ms(),
      finished_at: None,
      by: by.to_string(),
      };
    *self.broadcasts.last.lock() = Some(progress.clone());
    // SPEC §33.12: one INFO audit line when the broadcast starts.
    tracing::info!(target: "push", "broadcast by {by}: {} to {} phones: {text:?}", kind.name(), counts.total);
    let push = self.clone();
    let runner = progress.clone();
    tokio::spawn(async move
      {
      push.run_broadcast(kind, text, phones, runner).await;
      drop(running);
      });
    Ok(Started
      {
      phones: counts,
      progress,
      vehicles: vehicles_of(&rows, &settings),
      })
    }

  /// The runner: hand the phones to the paced sender and count each final
  /// result (SPEC §33.12). The channel closes when the last delivery has
  /// reported or was dropped, so the end needs no time limit.
  async fn run_broadcast(&self, kind: BroadcastKind, text: String, phones: Vec<Phone>, mut progress: Progress)
    {
    let sent = unix_ms() / 1000;
    let (report, mut results) = tokio::sync::mpsc::unbounded_channel();
    for phone in &phones
      {
      self.pace(delivery_of(kind, &text, phone, sent), Some(report.clone()));
      }
    drop(report);
    while let Some(result) = results.recv().await
      {
      if result == SendResult::Accepted
        {
        progress.sent += 1;
        }
      else
        {
        progress.failed += 1;
        }
      *self.broadcasts.last.lock() = Some(progress.clone());
      }
    progress.failed = progress.total - progress.sent;
    progress.finished_at = Some(unix_ms());
    *self.broadcasts.last.lock() = Some(progress.clone());
    }
  }
