// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The MQTT projection's dirty set (SPEC §8.2, decision D24).
//!
//! `emit` marks the vehicle dirty in O(1) and never blocks and never drops:
//! a burst cannot overflow, because there is no fixed queue. The projector
//! task drains the set and republishes, for each dirty vehicle, the metrics
//! that changed since it last projected that vehicle. An event whose value
//! equals the last projected one is skipped, so a repeated value publishes
//! nothing. There is no global resync of every metric.
//!
//! Notifications the projection forwards are not a metric, so they cannot be
//! recovered from the store. Each vehicle keeps a bounded queue of 64; a
//! burst over it drops the oldest and counts the drop.

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use parking_lot::Mutex;

use crate::model::
  {
  Event,
  Notification,
  };
use crate::live::Source;

/// Notifications one vehicle may hold for the projector. A burst over it
/// drops the oldest (decision D24).
const NOTES: usize = 64;

/// What the projector reads back for one dirty vehicle: the notifications
/// it must forward, oldest first, whether a metric changed, and whether a
/// presence or peers event arrived.
#[derive(Debug, Clone)]
pub struct Projected
  {
  pub notes: Vec<Notification>,
  pub metrics: bool,
  pub watch: bool,
  }

struct Vehicle
  {
  /// A metric event arrived whose source is not `mqtt`.
  metrics: bool,
  /// A presence or peers event arrived: the projector re-runs the
  /// `server_active` consideration for the vehicle (SPEC §8.2).
  watch: bool,
  /// Notifications to forward, oldest first, bounded by `NOTES`.
  notes: VecDeque<Notification>,
  }

/// The dirty set the projector drains, and the counters the metrics endpoint
/// exports. The load gate reads them.
#[derive(Clone)]
pub struct Projector
  {
  inner: std::sync::Arc<Inner>,
  }

struct Inner
  {
  dirty: Mutex<HashMap<(String, String), Vehicle>>,
  wake: tokio::sync::Notify,
  /// Vehicles waiting in the dirty set.
  dirty_size: AtomicU64,
  /// Vehicles the projector drained.
  projected: AtomicU64,
  /// Metric events skipped because the value equalled the last projected one.
  skipped: AtomicU64,
  /// Notifications a burst dropped, oldest first.
  notes_dropped: AtomicU64,
  /// The global resync this set replaces. It stays at 0: there is no resync.
  resyncs: AtomicU64,
  }

impl Projector
  {
  /// An empty dirty set and zeroed counters.
  pub fn new() -> Self
    {
    Self
      {
      inner: std::sync::Arc::new(Inner
        {
        dirty: Mutex::new(HashMap::new()),
        wake: tokio::sync::Notify::new(),
        dirty_size: AtomicU64::new(0),
        projected: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        notes_dropped: AtomicU64::new(0),
        resyncs: AtomicU64::new(0),
        }),
      }
    }

  /// Mark the vehicle dirty. O(1), never blocks, never drops: the set holds
  /// one entry per vehicle, so a burst only sets a flag. A presence or
  /// peers event marks the vehicle too: the projector re-runs the
  /// `server_active` consideration when it drains (SPEC §8.2).
  pub fn mark(&self, username: &str, vehicle: &str, event: &Event)
    {
    let metrics = match event
      {
      Event::Metrics
        {
        source,
        ..
        } if *source != Source::Mqtt => true,
      Event::Notification
        {
        note,
        source,
        } if *source != Source::Mqtt =>
        {
        self.queue_note(username, vehicle, note.clone());
        false
        }
      Event::Peers | Event::Presence(_) =>
        {
        self.mark_watch(username, vehicle);
        false
        }
      _ => return,
      };
    if !metrics
      {
      return;
      }
    let mut dirty = self.inner.dirty.lock();
    let fresh = !dirty.contains_key(&(username.to_string(), vehicle.to_string()));
    let entry = dirty.entry((username.to_string(), vehicle.to_string())).or_insert_with(Vehicle::new);
    entry.metrics = true;
    drop(dirty);
    if fresh
      {
      self.inner.dirty_size.fetch_add(1, Ordering::Relaxed);
      }
    self.inner.wake.notify_one();
    }

  /// A presence or peers event arrived: the projector re-runs the
  /// `server_active` consideration when it drains the vehicle.
  fn mark_watch(&self, username: &str, vehicle: &str)
    {
    let mut dirty = self.inner.dirty.lock();
    let fresh = !dirty.contains_key(&(username.to_string(), vehicle.to_string()));
    let entry = dirty.entry((username.to_string(), vehicle.to_string())).or_insert_with(Vehicle::new);
    entry.watch = true;
    drop(dirty);
    if fresh
      {
      self.inner.dirty_size.fetch_add(1, Ordering::Relaxed);
      }
    self.inner.wake.notify_one();
    }

  /// Queue a notification for the vehicle, dropping the oldest past the
  /// `NOTES` bound and counting the drop (decision D24).
  fn queue_note(&self, username: &str, vehicle: &str, note: Notification)
    {
    let mut dirty = self.inner.dirty.lock();
    let fresh = !dirty.contains_key(&(username.to_string(), vehicle.to_string()));
    let entry = dirty.entry((username.to_string(), vehicle.to_string())).or_insert_with(Vehicle::new);
    if entry.notes.len() == NOTES
      {
      entry.notes.pop_front();
      self.inner.notes_dropped.fetch_add(1, Ordering::Relaxed);
      }
    entry.notes.push_back(note);
    drop(dirty);
    if fresh
      {
      self.inner.dirty_size.fetch_add(1, Ordering::Relaxed);
      }
    self.inner.wake.notify_one();
    }

  /// The dirty vehicles, drained. The projector publishes each one and the
  /// set is empty again. A vehicle marked while this runs is in the next
  /// drain.
  pub fn drain(&self) -> Vec<(String, String, Projected)>
    {
    let taken = std::mem::take(&mut *self.inner.dirty.lock());
    if taken.is_empty()
      {
      return Vec::new();
      }
    self.inner.dirty_size.fetch_sub(taken.len() as u64, Ordering::Relaxed);
    self.inner.projected.fetch_add(taken.len() as u64, Ordering::Relaxed);
    taken.into_iter().map(|((username, vehicle), entry)|
      {
      let projected = Projected
        {
        notes: entry.notes.into_iter().collect(),
        metrics: entry.metrics,
        watch: entry.watch,
        };
      (username, vehicle, projected)
      }).collect()
    }

  /// Wait until a vehicle is dirty, or until `until` says to stop.
  pub async fn wait(&self)
    {
    self.inner.wake.notified().await;
    }

  /// A metric event the projector did not publish, because its value equalled
  /// the last projected one.
  pub fn note_skipped(&self, count: u64)
    {
    if count > 0
      {
      self.inner.skipped.fetch_add(count, Ordering::Relaxed);
      }
    }

  /// Vehicles waiting in the dirty set.
  pub fn dirty_size(&self) -> u64
    {
    self.inner.dirty_size.load(Ordering::Relaxed)
    }

  /// Vehicles the projector has drained since the process started.
  pub fn projected(&self) -> u64
    {
    self.inner.projected.load(Ordering::Relaxed)
    }

  /// Metric events skipped because the value was unchanged.
  pub fn skipped_unchanged(&self) -> u64
    {
    self.inner.skipped.load(Ordering::Relaxed)
    }

  /// Notifications a burst dropped.
  pub fn notes_dropped(&self) -> u64
    {
    self.inner.notes_dropped.load(Ordering::Relaxed)
    }

  /// The global resync counter. The dirty set replaced the resync, so this
  /// stays 0.
  pub fn resyncs(&self) -> u64
    {
    self.inner.resyncs.load(Ordering::Relaxed)
    }
  }

impl Default for Projector
  {
  /// The empty dirty set.
  fn default() -> Self
    {
    Self::new()
    }
  }

impl Vehicle
  {
  /// No flags set and no notifications held.
  fn new() -> Self
    {
    Self
      {
      metrics: false,
      watch: false,
      notes: VecDeque::new(),
      }
    }
  }
