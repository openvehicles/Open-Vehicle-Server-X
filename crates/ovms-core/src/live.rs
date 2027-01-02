// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! LiveStore. `set` stores or deletes and never announces. SPEC §6.
//! Locks are `parking_lot` and are not held across `.await`.

use std::collections::BTreeMap;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use parking_lot::RwLock;

use crate::limits::
  {
  CoreLimits,
  LiveLimit,
  };
use crate::names::metric_path_to_name;
use crate::topic::
  {
  parse_filter,
  parse_topic,
  Topic,
  TopicFilter,
  };

/// Where a metric value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source
  {
  Mp,
  Mqtt,
  Democar,
  Server,
  /// Loaded from the persisted vehicle records at start (SPEC §7.6).
  Store,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricEntry
  {
  pub value: String,
  pub updated: i64,
  pub source: Source,
  pub stale: bool,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedEntry
  {
  pub payload: Vec<u8>,
  pub qos: u8,
  pub content_type: Option<String>,
  pub user_properties: Vec<(String, String)>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveWrite
  {
  Metric(MetricEntry),
  Retained(RetainedEntry),
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveItem
  {
  pub topic: String,
  pub entry: LiveWrite,
  }

#[derive(Debug)]
pub enum LiveError
  {
  Invalid(String),
  Limit(LiveLimit),
  }

impl std::fmt::Display for LiveError
  {
  /// The text the caller logs; a limit keeps its `LiveLimit` name.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::Invalid(text) => write!(formatter, "{text}"),
      Self::Limit(limit) => write!(formatter, "limit {limit:?}"),
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetEffect
  {
  /// `metric` is the entry just stored. Retained topics leave it empty.
  /// The caller builds the change event from this value.
  Stored
    {
    metric: Option<MetricEntry>,
    },
  Deleted,
  }

#[derive(Default)]
struct UserNode
  {
  vehicles: BTreeMap<String, VehicleNode>,
  topics: BTreeMap<String, RetainedEntry>,
  /// Bytes of non-metric retained topics, vehicle and user level.
  retained_bytes: u64,
  }

#[derive(Default)]
struct VehicleNode
  {
  metrics: BTreeMap<String, MetricEntry>,
  topics: BTreeMap<String, RetainedEntry>,
  offline_at: Option<tokio::time::Instant>,
  /// Last `metrics_per_vehicle` warning. At most once per hour for this vehicle.
  warn_at: Option<tokio::time::Instant>,
  }

struct Inner
  {
  users: BTreeMap<String, UserNode>,
  entries: u64,
  /// New entries the limits refused, since the process started. A reload
  /// never resets it (SPEC §7.1 `entries_refused`).
  refused: u64,
  }

/// In-memory metrics and retained topics. Shared by cloning the `Arc`.
#[derive(Clone)]
pub struct LiveStore
  {
  inner: std::sync::Arc<RwLock<Inner>>,
  truncated: std::sync::Arc<AtomicU64>,
  writes: std::sync::Arc<AtomicU64>,
  copied_entries: std::sync::Arc<AtomicU64>,
  }

impl LiveStore
  {
  /// An empty store.
  pub fn new() -> Self
    {
    Self
      {
      inner: std::sync::Arc::new(RwLock::new(Inner
        {
        users: BTreeMap::new(),
        entries: 0,
        refused: 0,
        })),
      truncated: std::sync::Arc::new(AtomicU64::new(0)),
      writes: std::sync::Arc::new(AtomicU64::new(0)),
      copied_entries: std::sync::Arc::new(AtomicU64::new(0)),
      }
    }

  /// Store writes since the process started (the metrics endpoint).
  pub fn writes(&self) -> u64
    {
    self.writes.load(Ordering::Relaxed)
    }

  /// Entries cloned out to readers (the read-cost gauge).
  pub fn copied_entries(&self) -> u64
    {
    self.copied_entries.load(Ordering::Relaxed)
    }

  /// Values cut to [`crate::names::VALUE_MAX`] on arrival.
  pub fn truncated(&self) -> u64
    {
    self.truncated.load(Ordering::Relaxed)
    }

  /// Count one truncated value (the caller's cut, SPEC §9.1).
  pub fn note_truncated(&self)
    {
    self.truncated.fetch_add(1, Ordering::Relaxed);
    }

  /// New entries the limits refused, since the process started (SPEC §7.1
  /// `entries_refused`). Each refused entry adds exactly 1, whatever the
  /// interface and whether or not the log line is rate-limited.
  pub fn refused(&self) -> u64
    {
    self.inner.read().refused
    }

  /// Count one refused entry; each refusal adds exactly 1 (SPEC §7.1).
  pub fn note_refused(&self)
    {
    self.inner.write().refused += 1;
    }

  /// Every entry, metrics and retained topics together.
  pub fn count(&self) -> u64
    {
    self.inner.read().entries
    }

  /// The metric names one vehicle holds, for the idle check of the forget sweep.
  pub fn metric_count(&self, username: &str, vehicle: &str) -> usize
    {
    self.inner.read().users.get(username).and_then(|user| user.vehicles.get(vehicle)).map(|node| node.metrics.len()).unwrap_or(0)
    }

  /// Store or delete one topic. `None` (or an empty value) deletes. The
  /// retained limits are checked first; nothing is announced here, the
  /// caller builds the event from the returned [`SetEffect`].
  pub fn set(&self, topic: &str, write: Option<LiveWrite>, limits: &CoreLimits) -> Result<SetEffect, LiveError>
    {
    let parsed = parse_topic(topic).map_err(LiveError::Invalid)?;
    if let Some(LiveWrite::Retained(entry)) = &write
      {
      check_retained(entry, limits)?;
      }
    let mut guard = self.inner.write();
    let effect = apply_set(&mut guard, parsed, write, limits)?;
    drop(guard);
    self.writes.fetch_add(1, Ordering::Relaxed);
    Ok(effect)
    }

  /// Matches up to `retained_per_subscribe`, the subscribe cap.
  pub fn get(&self, filter: &str, limits: &CoreLimits) -> Result<Vec<LiveItem>, LiveError>
    {
    let cap = limits.retained_per_subscribe;
    let (items, _) = self.scan_was_truncated(filter, cap)?;
    Ok(items)
    }

  /// Every match, with no subscribe cap. The retain adapter applies the cap.
  pub fn scan(&self, filter: &str) -> Result<Vec<LiveItem>, LiveError>
    {
    self.scan_limit(filter, usize::MAX)
    }

  /// Stop once `cap` matches are collected.
  pub fn scan_limit(&self, filter: &str, cap: usize) -> Result<Vec<LiveItem>, LiveError>
    {
    self.scan_was_truncated(filter, cap).map(|(items, _)| items)
    }

  /// Up to `cap` matches and whether another match was dropped.
  pub fn scan_was_truncated(&self, filter: &str, cap: usize) -> Result<(Vec<LiveItem>, bool), LiveError>
    {
    self.scan_visible(filter, cap, |_| true)
    }

  /// Count only visible matches towards the cap. The predicate runs under
  /// the read lock and must not call back into the store.
  pub fn scan_visible(&self, filter: &str, cap: usize, visible: impl Fn(&LiveItem) -> bool) -> Result<(Vec<LiveItem>, bool), LiveError>
    {
    let parsed = parse_filter(filter).map_err(LiveError::Invalid)?;
    let guard = self.inner.read();
    let mut items = Vec::new();
    let mut truncated = false;
    collect(&guard, &parsed, &mut |item|
      {
      if !visible(&item)
        {
        return true;
        }
      if items.len() >= cap
        {
        truncated = true;
        return false;
        }
      items.push(item);
      true
      });
    Ok((items, truncated))
    }

  /// Whether one topic is stored.
  pub fn contains(&self, topic: &str) -> bool
    {
    let Ok(parsed) = parse_topic(topic)
    else
      {
      return false;
      };
    let guard = self.inner.read();
    match parsed
      {
      Topic::Metric
        {
        username,
        vehicle,
        path,
        } => guard.users.get(&username).and_then(|user| user.vehicles.get(&vehicle)).is_some_and(|node| node.metrics.contains_key(&path)),
      Topic::Vehicle
        {
        username,
        vehicle,
        suffix,
        } => guard.users.get(&username).and_then(|user| user.vehicles.get(&vehicle)).is_some_and(|node| node.topics.contains_key(&suffix)),
      Topic::User
        {
        username,
        name,
        } => guard.users.get(&username).is_some_and(|user| user.topics.contains_key(&name)),
      }
    }

  /// The user's retained topics, vehicle- and user-level together (SPEC §14).
  pub fn retained_topics(&self, username: &str) -> u64
    {
    let guard = self.inner.read();
    retained_len(&guard, username)
    }

  /// The bytes of the user's retained topics (SPEC §14).
  pub fn retained_bytes(&self, username: &str) -> u64
    {
    self.inner.read().users.get(username).map(|user| user.retained_bytes).unwrap_or(0)
    }

  /// Every metric of every vehicle, for a full export or a debug dump.
  pub fn every_metric(&self) -> Vec<LiveItem>
    {
    let guard = self.inner.read();
    let mut items = Vec::new();
    for (username, user) in &guard.users
      {
      for (vehicle, node) in &user.vehicles
        {
        for (path, entry) in &node.metrics
          {
          items.push(LiveItem
            {
            topic: format!("ovms/{username}/{vehicle}/metric/{path}"),
            entry: LiveWrite::Metric(entry.clone()),
            });
          }
        }
      }
    items
    }

  /// One vehicle's metrics as items (the subscribe snapshot).
  pub fn metrics(&self, username: &str, vehicle: &str) -> Vec<LiveItem>
    {
    let guard = self.inner.read();
    let Some(node) = guard.users.get(username).and_then(|user| user.vehicles.get(vehicle))
    else
      {
      return Vec::new();
      };
    let items: Vec<LiveItem> = node.metrics.iter().map(|(path, entry)| LiveItem
      {
      topic: format!("ovms/{username}/{vehicle}/metric/{path}"),
      entry: LiveWrite::Metric(entry.clone()),
      }).collect();
    drop(guard);
    self.copied_entries.fetch_add(items.len() as u64, Ordering::Relaxed);
    items
    }

  /// Value already stored, without counting a copy. Used so a retain `set`
  /// of an equal metric does not become a second write.
  pub fn same_metric(&self, username: &str, vehicle: &str, path: &str, value: &str) -> bool
    {
    self.inner.read().users.get(username).and_then(|user| user.vehicles.get(vehicle)).and_then(|node| node.metrics.get(path)).is_some_and(|entry| entry.value == value)
    }

  /// One stored metric. Counts as one copied entry when the path is present.
  pub fn metric(&self, username: &str, vehicle: &str, path: &str) -> Option<MetricEntry>
    {
    let guard = self.inner.read();
    let found = guard.users.get(username).and_then(|user| user.vehicles.get(vehicle)).and_then(|node| node.metrics.get(path).cloned());
    drop(guard);
    if found.is_some()
      {
      self.copied_entries.fetch_add(1, Ordering::Relaxed);
      }
    found
    }

  /// True when some metric name matches. Does not clone entries.
  pub fn any_metric_name(&self, username: &str, vehicle: &str, pred: impl Fn(&str) -> bool) -> bool
    {
    let guard = self.inner.read();
    let Some(node) = guard.users.get(username).and_then(|user| user.vehicles.get(vehicle))
    else
      {
      return false;
      };
    node.metrics.keys().any(|path| metric_path_to_name(path).is_some_and(|name| pred(&name)))
    }

  /// Mark every metric of the vehicle stale and start its offline clock
  /// (the module uplink went down; SPEC §7.1 `stale`).
  pub fn mark_stale(&self, username: &str, vehicle: &str)
    {
    let mut guard = self.inner.write();
    let Some(node) = guard.users.get_mut(username).and_then(|user| user.vehicles.get_mut(vehicle))
    else
      {
      return;
      };
    for entry in node.metrics.values_mut()
      {
      entry.stale = true;
      }
    if node.offline_at.is_none()
      {
      node.offline_at = Some(tokio::time::Instant::now());
      }
    }

  /// The module came back: the offline clock stops; the stale flags stay
  /// until the next record replaces the values.
  pub fn note_online(&self, username: &str, vehicle: &str)
    {
    let mut guard = self.inner.write();
    if let Some(node) = guard.users.get_mut(username).and_then(|user| user.vehicles.get_mut(vehicle))
      {
      node.offline_at = None;
      }
    }

  /// Delete, of each vehicle offline for `forget_after`, the metrics that no
  /// MP record carries. The metrics that feed a record (the field tables,
  /// the `v2.*` metrics and the stored paranoid records) are kept, stale,
  /// until the vehicle is deleted, because they are the last known car
  /// (SPEC §7.1, §7.6). `keep` decides per metric path; the caller owns the
  /// field tables. Retained topics still go with the vehicle. The returned
  /// pairs are the vehicles that lost their last metric.
  pub fn forget(&self, forget_after: Duration, keep: &dyn Fn(&str) -> bool) -> Vec<(String, String)>
    {
    let mut guard = self.inner.write();
    let now = tokio::time::Instant::now();
    let mut due = Vec::new();
    for (username, user) in &guard.users
      {
      for (vehicle, node) in &user.vehicles
        {
        if node.offline_at.is_some_and(|at| now.saturating_duration_since(at) >= forget_after)
          {
          due.push((username.clone(), vehicle.clone()));
          }
        }
      }
    let mut gone = Vec::new();
    for (username, vehicle) in due
      {
      let mut removed = 0u64;
      let empty = {
        let Some(user) = guard.users.get_mut(&username)
        else
          {
          continue;
          };
        let drop_vehicle = if let Some(node) = user.vehicles.get_mut(&vehicle)
          {
          let kept = node.metrics.keys().filter(|path| keep(path)).count();
          removed = (node.metrics.len() - kept) as u64 + node.topics.len() as u64;
          node.metrics.retain(|path, _| keep(path));
          node.offline_at = None;
          let retained: u64 = node.topics.values().map(|entry| entry.payload.len() as u64).sum();
          user.retained_bytes = user.retained_bytes.saturating_sub(retained);
          node.topics.clear();
          node.metrics.is_empty()
          }
        else
          {
          false
          };
        if drop_vehicle
          {
          user.vehicles.remove(&vehicle);
          }
        user.vehicles.is_empty() && user.topics.is_empty()
        };
      guard.entries = guard.entries.saturating_sub(removed);
      if empty
        {
        guard.users.remove(&username);
        }
      gone.push((username, vehicle));
      }
    gone
    }

  /// A vehicle row went from the store (the vehicle was deleted).
  pub fn purge_vehicle(&self, username: &str, vehicle: &str)
    {
    let mut guard = self.inner.write();
    let Some(user) = guard.users.get_mut(username)
    else
      {
      return;
      };
    if let Some(node) = user.vehicles.remove(vehicle)
      {
      let retained: u64 = node.topics.values().map(|entry| entry.payload.len() as u64).sum();
      user.retained_bytes = user.retained_bytes.saturating_sub(retained);
      guard.entries = guard.entries.saturating_sub((node.metrics.len() + node.topics.len()) as u64);
      }
    }

  /// SPEC §7.1 (decision 22): a change of owner moves everything under
  /// `ovms/<old>/<v>/` — the metrics, the presence (`offline_at`) and the
  /// vehicle's other retained topics — to `ovms/<new>/<v>/` in one step.
  /// Nothing is purged. The retained limits of the new owner apply: a topic
  /// that no longer fits is dropped and counted in `entries_refused`.
  /// Returns how many retained topics were dropped. Metrics are never
  /// dropped: they were admitted once and the entry total does not change.
  pub fn move_vehicle(&self, old: &str, vehicle: &str, new: &str, limits: &CoreLimits) -> usize
    {
    let mut guard = self.inner.write();
    let Some(node) = guard.users.get_mut(old).and_then(|user| user.vehicles.remove(vehicle))
    else
      {
      return 0;
      };
    // Take the node out of the old owner's accounting first.
    let retained: u64 = node.topics.values().map(|entry| entry.payload.len() as u64).sum();
    let old_empty = if let Some(user) = guard.users.get_mut(old)
      {
      user.retained_bytes = user.retained_bytes.saturating_sub(retained);
      user.vehicles.is_empty() && user.topics.is_empty()
      }
    else
      {
      false
      };
    if old_empty
      {
      guard.users.remove(old);
      }
    let moved_entries = node.metrics.len() + node.topics.len();
    // The old owner's entries left the total; the kept ones come back under
    // the new owner below.
    guard.entries = guard.entries.saturating_sub(moved_entries as u64);
    // Retained topics count against the new owner's limits. Metrics never
    // drop: their entry total is unchanged and `metrics_per_vehicle` is
    // per vehicle (SPEC §7.1, decision 22).
    let mut kept_topics = BTreeMap::new();
    let mut dropped = 0usize;
    let mut kept_bytes = 0u64;
    for (suffix, entry) in node.topics
      {
      let held = guard.users.get(new).map(|user| user.retained_bytes).unwrap_or(0);
      let fits = retained_len(&guard, new) + (kept_topics.len() as u64) < limits.retained_topics_per_user
        && held + kept_bytes + entry.payload.len() as u64 <= limits.retained_bytes_per_user;
      if fits
        {
        kept_bytes += entry.payload.len() as u64;
        kept_topics.insert(suffix, entry);
        }
      else
        {
        dropped += 1;
        guard.refused += 1;
        }
      }
    let user = guard.users.entry(new.to_string()).or_default();
    let target = user.vehicles.entry(vehicle.to_string()).or_default();
    let mut added = 0u64;
    for (path, entry) in node.metrics
      {
      if target.metrics.insert(path, entry).is_none()
        {
        added += 1;
        }
      }
    for (suffix, entry) in kept_topics
      {
      if target.topics.insert(suffix, entry).is_none()
        {
        added += 1;
        }
      }
    target.offline_at = node.offline_at;
    target.warn_at = node.warn_at;
    user.retained_bytes = user.retained_bytes.saturating_add(kept_bytes);
    guard.entries += added;
    dropped
    }

  /// The user is gone (account removal, SPEC §9.1 step 3): every metric and
  /// retained topic under their name goes.
  pub fn purge_user(&self, username: &str)
    {
    let mut guard = self.inner.write();
    if let Some(user) = guard.users.remove(username)
      {
      let mut removed = user.topics.len();
      for node in user.vehicles.values()
        {
        removed += node.metrics.len() + node.topics.len();
        }
      guard.entries = guard.entries.saturating_sub(removed as u64);
      }
    }
  }

impl Default for LiveStore
  {
  /// The empty store.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// The payload checks of a retained write: QoS 0–2, the payload byte cap,
/// at most 32 user properties.
fn check_retained(entry: &RetainedEntry, limits: &CoreLimits) -> Result<(), LiveError>
  {
  if entry.qos > 2
    {
    return Err(LiveError::Invalid("qos".to_string()));
    }
  if entry.payload.len() > limits.retained_payload_bytes
    {
    return Err(LiveError::Limit(LiveLimit::RetainedPayload));
    }
  // 32 user properties per retained entry is the accepted cap.
  if entry.user_properties.len() > 32
    {
    return Err(LiveError::Invalid("user properties".to_string()));
    }
  Ok(())
  }

/// Dispatch one write to its topic kind.
fn apply_set(inner: &mut Inner, topic: Topic, write: Option<LiveWrite>, limits: &CoreLimits) -> Result<SetEffect, LiveError>
  {
  match topic
    {
    Topic::Metric
      {
      username,
      vehicle,
      path,
      } => set_metric(inner, &username, &vehicle, &path, write, limits),
    Topic::Vehicle
      {
      username,
      vehicle,
      suffix,
      } => set_vehicle_topic(inner, &username, &vehicle, &suffix, write, limits),
    Topic::User
      {
      username,
      name,
      } => set_user_topic(inner, &username, &name, write, limits),
    }
  }

/// Store or delete one metric, against `metrics_per_vehicle` and
/// `live_entries_total` (SPEC §7.1); the per-vehicle WARN is rate-limited.
fn set_metric(inner: &mut Inner, username: &str, vehicle: &str, path: &str, write: Option<LiveWrite>, limits: &CoreLimits) -> Result<SetEffect, LiveError>
  {
  let value = match write
    {
    None => None,
    Some(LiveWrite::Metric(entry)) if entry.value.is_empty() => None,
    Some(LiveWrite::Metric(entry)) => Some(entry),
    Some(LiveWrite::Retained(_)) => return Err(LiveError::Invalid("metric write".to_string())),
    };
  let exists = inner.users.get(username).and_then(|user| user.vehicles.get(vehicle)).is_some_and(|node| node.metrics.contains_key(path));
  if value.is_none()
    {
    return Ok(delete_metric(inner, username, vehicle, path));
    }
  let Some(entry) = value
  else
    {
    return Ok(SetEffect::Deleted);
    };
  if !exists
    {
    if metric_len(inner, username, vehicle) >= limits.metrics_per_vehicle
      {
      inner.refused += 1;
      log_metric_limit(inner, username, vehicle);
      return Err(LiveError::Limit(LiveLimit::MetricsPerVehicle));
      }
    if inner.entries >= limits.live_entries_total
      {
      inner.refused += 1;
      tracing::warn!(target: "core", "live_entries_total refused a metric for {username}/{vehicle}");
      return Err(LiveError::Limit(LiveLimit::LiveEntriesTotal));
      }
    }
  let stored = entry.clone();
  let user = inner.users.entry(username.to_string()).or_default();
  let node = user.vehicles.entry(vehicle.to_string()).or_default();
  if node.metrics.insert(path.to_string(), entry).is_none()
    {
    inner.entries += 1;
    }
  Ok(SetEffect::Stored
    {
    metric: Some(stored),
    })
  }

/// Store or delete a vehicle-level retained topic, against the retained
/// limits and the byte budget.
fn set_vehicle_topic(inner: &mut Inner, username: &str, vehicle: &str, suffix: &str, write: Option<LiveWrite>, limits: &CoreLimits) -> Result<SetEffect, LiveError>
  {
  let entry = retained_or_delete(write)?;
  let previous = inner.users.get(username).and_then(|user| user.vehicles.get(vehicle)).and_then(|node| node.topics.get(suffix)).map(|stored| stored.payload.len() as u64);
  if entry.is_none()
    {
    if let Some(user) = inner.users.get_mut(username)
      && let Some(node) = user.vehicles.get_mut(vehicle)
      && node.topics.remove(suffix).is_some()
      {
      inner.entries = inner.entries.saturating_sub(1);
      user.retained_bytes = user.retained_bytes.saturating_sub(previous.unwrap_or(0));
      }
    return Ok(SetEffect::Deleted);
    }
  let entry = entry.expect("retained");
  admit_retained(inner, username, previous.is_some(), limits)?;
  admit_retained_bytes(inner, username, previous.unwrap_or(0), entry.payload.len() as u64, limits)?;
  let user = inner.users.entry(username.to_string()).or_default();
  let node = user.vehicles.entry(vehicle.to_string()).or_default();
  if node.topics.insert(suffix.to_string(), entry).is_none()
    {
    inner.entries += 1;
    }
  user.retained_bytes = user.retained_bytes.saturating_sub(previous.unwrap_or(0)).saturating_add(node.topics.get(suffix).map(|stored| stored.payload.len() as u64).unwrap_or(0));
  Ok(SetEffect::Stored
    {
    metric: None,
    })
  }

/// Store or delete a user-level retained topic, same limits as the vehicle level.
fn set_user_topic(inner: &mut Inner, username: &str, name: &str, write: Option<LiveWrite>, limits: &CoreLimits) -> Result<SetEffect, LiveError>
  {
  let entry = retained_or_delete(write)?;
  let previous = inner.users.get(username).and_then(|user| user.topics.get(name)).map(|stored| stored.payload.len() as u64);
  if entry.is_none()
    {
    if let Some(user) = inner.users.get_mut(username)
      && user.topics.remove(name).is_some()
      {
      inner.entries = inner.entries.saturating_sub(1);
      user.retained_bytes = user.retained_bytes.saturating_sub(previous.unwrap_or(0));
      }
    return Ok(SetEffect::Deleted);
    }
  let entry = entry.expect("retained");
  admit_retained(inner, username, previous.is_some(), limits)?;
  admit_retained_bytes(inner, username, previous.unwrap_or(0), entry.payload.len() as u64, limits)?;
  let added = entry.payload.len() as u64;
  let user = inner.users.entry(username.to_string()).or_default();
  if user.topics.insert(name.to_string(), entry).is_none()
    {
    inner.entries += 1;
    }
  user.retained_bytes = user.retained_bytes.saturating_sub(previous.unwrap_or(0)).saturating_add(added);
  Ok(SetEffect::Stored
    {
    metric: None,
    })
  }

/// An empty retained payload deletes; a metric write on a retained topic is refused.
fn retained_or_delete(write: Option<LiveWrite>) -> Result<Option<RetainedEntry>, LiveError>
  {
  match write
    {
    None => Ok(None),
    Some(LiveWrite::Retained(entry)) if entry.payload.is_empty() => Ok(None),
    Some(LiveWrite::Retained(entry)) => Ok(Some(entry)),
    Some(LiveWrite::Metric(_)) => Err(LiveError::Invalid("retained write".to_string())),
    }
  }

/// The topic-count and entry-total gates for a new retained topic (SPEC §7.1).
fn admit_retained(inner: &mut Inner, username: &str, exists: bool, limits: &CoreLimits) -> Result<(), LiveError>
  {
  if exists
    {
    return Ok(());
    }
  if retained_len(inner, username) >= limits.retained_topics_per_user
    {
    inner.refused += 1;
    return Err(LiveError::Limit(LiveLimit::RetainedTopicsPerUser));
    }
  if inner.entries >= limits.live_entries_total
    {
    inner.refused += 1;
    tracing::warn!(target: "core", "live_entries_total refused a retained topic for {username}");
    return Err(LiveError::Limit(LiveLimit::LiveEntriesTotal));
    }
  Ok(())
  }

/// A replacement counts as its growth. Over the budget the publish is not retained.
fn admit_retained_bytes(inner: &mut Inner, username: &str, previous: u64, next: u64, limits: &CoreLimits) -> Result<(), LiveError>
  {
  let held = inner.users.get(username).map(|user| user.retained_bytes).unwrap_or(0);
  if held.saturating_sub(previous).saturating_add(next) > limits.retained_bytes_per_user
    {
    inner.refused += 1;
    return Err(LiveError::Limit(LiveLimit::RetainedBytesPerUser));
    }
  Ok(())
  }

/// Remove one metric, adjusting the entry total.
fn delete_metric(inner: &mut Inner, username: &str, vehicle: &str, path: &str) -> SetEffect
  {
  if let Some(user) = inner.users.get_mut(username)
    && let Some(node) = user.vehicles.get_mut(vehicle)
    && node.metrics.remove(path).is_some()
    {
    inner.entries = inner.entries.saturating_sub(1);
    }
  SetEffect::Deleted
  }

/// The metric names one vehicle holds.
fn metric_len(inner: &Inner, username: &str, vehicle: &str) -> u64
  {
  inner.users.get(username).and_then(|user| user.vehicles.get(vehicle)).map(|node| node.metrics.len() as u64).unwrap_or(0)
  }

/// The user's retained topics, vehicle- and user-level, for the limit checks.
fn retained_len(inner: &Inner, username: &str) -> u64
  {
  let Some(user) = inner.users.get(username)
  else
    {
    return 0;
    };
  let mut count = user.topics.len() as u64;
  for node in user.vehicles.values()
    {
    count += node.topics.len() as u64;
    }
  count
  }

/// At most one WARN per vehicle per hour for `metrics_per_vehicle` (SPEC §13).
fn log_metric_limit(inner: &mut Inner, username: &str, vehicle: &str)
  {
  let now = tokio::time::Instant::now();
  let user = inner.users.entry(username.to_string()).or_default();
  let node = user.vehicles.entry(vehicle.to_string()).or_default();
  let due = node.warn_at.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(3600));
  if due
    {
    node.warn_at = Some(now);
    tracing::warn!(target: "core", "metrics_per_vehicle refused a new name for {username}/{vehicle}");
    }
  }

/// Visit matching items until the caller returns false.
fn collect(inner: &Inner, filter: &TopicFilter, push: &mut impl FnMut(LiveItem) -> bool)
  {
  let Some(user) = inner.users.get(filter.username())
  else
    {
    return;
    };
  if let Some(vehicle) = filter.vehicle()
    {
    if let Some(node) = user.vehicles.get(vehicle)
      {
      push_vehicle(filter.username(), vehicle, node, filter, push);
      }
    return;
    }
  for (name, entry) in &user.topics
    {
    let topic = Topic::User
      {
      username: filter.username().to_string(),
      name: name.clone(),
      };
    if filter.matches(&topic)
      && !push(LiveItem
        {
        topic: topic.render(),
        entry: LiveWrite::Retained(entry.clone()),
        })
      {
      return;
      }
    }
  for (vehicle, node) in &user.vehicles
    {
    if !push_vehicle(filter.username(), vehicle, node, filter, push)
      {
      return;
      }
    }
  }

/// Return false when the caller stops the scan within this vehicle.
fn push_vehicle(username: &str, vehicle: &str, node: &VehicleNode, filter: &TopicFilter, push: &mut impl FnMut(LiveItem) -> bool) -> bool
  {
  for (path, entry) in &node.metrics
    {
    let topic = Topic::Metric
      {
      username: username.to_string(),
      vehicle: vehicle.to_string(),
      path: path.clone(),
      };
    if filter.matches(&topic)
      && !push(LiveItem
        {
        topic: topic.render(),
        entry: LiveWrite::Metric(entry.clone()),
        })
      {
      return false;
      }
    }
  for (suffix, entry) in &node.topics
    {
    let topic = Topic::Vehicle
      {
      username: username.to_string(),
      vehicle: vehicle.to_string(),
      suffix: suffix.clone(),
      };
    if filter.matches(&topic)
      && !push(LiveItem
        {
        topic: topic.render(),
        entry: LiveWrite::Retained(entry.clone()),
        })
      {
      return false;
      }
    }
  true
  }

#[cfg(test)]
/// A metric write the tests build from.
fn metric(value: &str) -> LiveWrite
  {
  LiveWrite::Metric(MetricEntry
    {
    value: value.to_string(),
    updated: 1,
    source: Source::Mp,
    stale: false,
    })
  }

#[cfg(test)]
/// The limits the refusal tests measure against.
fn tiny_limits() -> CoreLimits
  {
  CoreLimits
    {
    metrics_per_vehicle: 2,
    live_entries_total: 3,
    retained_topics_per_user: 2,
    retained_payload_bytes: 4,
    retained_per_subscribe: 2,
    ..CoreLimits::default()
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// Store one metric, the shape most tests use.
  fn store_metric(store: &LiveStore, topic: &str, value: &str, limits: &CoreLimits) -> Result<SetEffect, LiveError>
    {
    store.set(topic, Some(metric(value)), limits)
    }

  #[test]
  fn scan_truncates_only_on_an_extra_visible_match()
    {
    let store = LiveStore::new();
    let limits = CoreLimits::default();
    store_metric(&store, "ovms/Alice/DEMO/metric/a/b", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/a/c", "2", &limits).unwrap();
    store_metric(&store, "ovms/Alice/OTHER/metric/b/a", "3", &limits).unwrap();
    let filter = "ovms/Alice/+/metric/a/#";
    let (items, truncated) = store.scan_visible(filter, 1, |item| !item.topic.ends_with("/c")).unwrap();
    assert_eq!(items.len(), 1);
    assert!(!truncated);
    let (_, truncated) = store.scan_was_truncated(filter, 1).unwrap();
    assert!(truncated);
    let (_, truncated) = store.scan_was_truncated(filter, 2).unwrap();
    assert!(!truncated);
    }

  #[test]
  fn set_get_delete_filters_and_range()
    {
    let store = LiveStore::new();
    let limits = CoreLimits
      {
      retained_per_subscribe: 100,
      ..CoreLimits::default()
      };
    store_metric(&store, "ovms/Alice/DEMO/metric/a/b", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/a/c", "2", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/b/a", "3", &limits).unwrap();
    store_metric(&store, "ovms/Alice/OTHER/metric/a/b", "4", &limits).unwrap();
    store.set("ovms/Alice/DEMO/client/active", Some(LiveWrite::Retained(RetainedEntry
      {
      payload: b"1".to_vec(),
      qos: 0,
      content_type: None,
      user_properties: Vec::new(),
      })), &limits).unwrap();
    store.set("ovms/Alice/note", Some(LiveWrite::Retained(RetainedEntry
      {
      payload: b"n".to_vec(),
      qos: 1,
      content_type: Some("text/plain".to_string()),
      user_properties: vec![("k".to_string(), "v".to_string())],
      })), &limits).unwrap();
    let range = store.get("ovms/Alice/DEMO/metric/a/#", &limits).unwrap();
    let names = range.iter().map(|item| item.topic.as_str()).collect::<Vec<_>>();
    assert_eq!(names, ["ovms/Alice/DEMO/metric/a/b", "ovms/Alice/DEMO/metric/a/c"]);
    let plus = store.get("ovms/Alice/+/metric/a/b", &limits).unwrap();
    assert_eq!(plus.len(), 2);
    let hash = store.get("ovms/Alice/DEMO/#", &limits).unwrap();
    assert!(hash.len() >= 4);
    assert_eq!(store.set("ovms/Alice/DEMO/metric/a/b", Some(metric("")), &limits).unwrap(), SetEffect::Deleted);
    assert!(store.get("ovms/Alice/DEMO/metric/a/b", &limits).unwrap().is_empty());
    store.purge_vehicle("Alice", "OTHER");
    assert!(store.get("ovms/Alice/OTHER/#", &limits).unwrap().is_empty());
    store.purge_user("Alice");
    assert_eq!(store.count(), 0);
    }

  #[test]
  fn limit_metrics_per_vehicle()
    {
    let store = LiveStore::new();
    let limits = tiny_limits();
    store_metric(&store, "ovms/Alice/DEMO/metric/a", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/b", "1", &limits).unwrap();
    let err = store_metric(&store, "ovms/Alice/DEMO/metric/c", "1", &limits).unwrap_err();
    assert!(matches!(err, LiveError::Limit(LiveLimit::MetricsPerVehicle)));
    store_metric(&store, "ovms/Alice/DEMO/metric/a", "2", &limits).unwrap();
    }

  #[test]
  fn limit_live_entries_total()
    {
    let store = LiveStore::new();
    let limits = tiny_limits();
    store_metric(&store, "ovms/Alice/DEMO/metric/a", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/b", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/OTHER/metric/a", "1", &limits).unwrap();
    let err = store_metric(&store, "ovms/Alice/OTHER/metric/b", "1", &limits).unwrap_err();
    assert!(matches!(err, LiveError::Limit(LiveLimit::LiveEntriesTotal)));
    }

  #[test]
  fn limit_retained_topics_per_user()
    {
    let store = LiveStore::new();
    let limits = CoreLimits
      {
      retained_topics_per_user: 1,
      retained_payload_bytes: 8,
      ..CoreLimits::default()
      };
    let retained = LiveWrite::Retained(RetainedEntry
      {
      payload: b"1".to_vec(),
      qos: 0,
      content_type: None,
      user_properties: Vec::new(),
      });
    store.set("ovms/Alice/note", Some(retained.clone()), &limits).unwrap();
    let err = store.set("ovms/Alice/DEMO/client/active", Some(retained), &limits).unwrap_err();
    assert!(matches!(err, LiveError::Limit(LiveLimit::RetainedTopicsPerUser)));
    }

  #[test]
  fn limit_retained_payload_bytes()
    {
    let store = LiveStore::new();
    let limits = tiny_limits();
    let err = store.set("ovms/Alice/note", Some(LiveWrite::Retained(RetainedEntry
      {
      payload: b"12345".to_vec(),
      qos: 0,
      content_type: None,
      user_properties: Vec::new(),
      })), &limits).unwrap_err();
    assert!(matches!(err, LiveError::Limit(LiveLimit::RetainedPayload)));
    }

  #[test]
  fn limit_retained_per_subscribe()
    {
    let store = LiveStore::new();
    let limits = CoreLimits
      {
      retained_per_subscribe: 1,
      ..CoreLimits::default()
      };
    store_metric(&store, "ovms/Alice/DEMO/metric/a", "1", &limits).unwrap();
    store_metric(&store, "ovms/Alice/DEMO/metric/b", "1", &limits).unwrap();
    let got = store.get("ovms/Alice/DEMO/#", &limits).unwrap();
    assert_eq!(got.len(), 1);
    }

  #[tokio::test(start_paused = true)]
  async fn stale_then_forget()
    {
    let store = LiveStore::new();
    let limits = CoreLimits::default();
    store_metric(&store, "ovms/Alice/DEMO/metric/a", "1", &limits).unwrap();
    store.mark_stale("Alice", "DEMO");
    let held = store.metrics("Alice", "DEMO");
    let LiveWrite::Metric(entry) = &held[0].entry
    else
      {
      panic!("metric");
      };
    assert!(entry.stale);
    assert!(store.forget(Duration::from_secs(10), &|_| false).is_empty());
    tokio::time::advance(Duration::from_secs(10)).await;
    let gone = store.forget(Duration::from_secs(10), &|_| false);
    assert_eq!(gone, vec![("Alice".to_string(), "DEMO".to_string())]);
    assert!(store.metrics("Alice", "DEMO").is_empty());
    }
  }
