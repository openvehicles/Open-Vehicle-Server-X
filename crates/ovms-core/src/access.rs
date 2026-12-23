// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §8.4 "Access log": the in-memory coalescer for `view` rows.
//!
//! One `view` row covers one access period of one actor on one vehicle. A
//! read more than 30 minutes after the row's `last_at` starts a new row;
//! within the period the row's `last_at` and `detail` are coalesced in
//! memory and written to the store at most once a minute, so a live
//! subscription does not write per update. Every other kind (`grant.*`,
//! `command`, `admin`) is one row per event and is written at once. A
//! broadcast of the vehicle keys whose rows changed lets the HTTP v2
//! `vehicle.access.list` subscription wake (the contract: it wakes on new
//! access log rows).

use std::
  {
  collections::
    {
    BTreeSet,
    HashMap,
    },
  sync::
    {
    atomic::
      {
      AtomicU64,
      Ordering,
      },
    },
  };

use ovms_store::
  {
  unix_ms,
  AccessLogRow,
  CoreStore,
  };
use tokio::sync::
  {
  broadcast,
  Mutex,
  };

/// A read more than 30 minutes after the row's `last_at` starts a new row
/// (SPEC §8.4 "One `view` row per access period").
const VIEW_PERIOD_MS: i64 = 30 * 60 * 1000;

/// The biggest `detail` the store keeps (`CoreStore::insert_access`).
const DETAIL_CAP: usize = 512;

/// Who acted, as the access log sees them. `kind` is `grant` or `admin`
/// (the store refuses anything else). The name is kept as text, so a row
/// survives the deletion of its actor.
#[derive(Debug, Clone)]
pub struct AccessActor
  {
  pub id: Option<i64>,
  pub name: String,
  pub kind: &'static str,
  pub grant_id: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ViewKey
  {
  vehicle: String,
  actor_id: Option<i64>,
  grant_id: Option<String>,
  }

#[derive(Debug)]
struct ViewRow
  {
  id: i64,
  last_at: i64,
  detail: BTreeSet<String>,
  dirty: bool,
  }

/// The access log writer. One per process; the HTTP handlers, the command
/// router and the grant sweeper all record into it.
pub struct AccessLog
  {
  store: CoreStore,
  /// The open periods, keyed by actor and vehicle. An actor can hold more
  /// than one (a period closed by the 30-minute rule while its row is
  /// still waiting for a flush), so the value is a list.
  views: Mutex<HashMap<ViewKey, Vec<ViewRow>>>,
  changed: broadcast::Sender<String>,
  /// How many times a row reached the store (inserts and touches). Test
  /// hook: the "no write per update" rule is counted, not timed.
  writes: AtomicU64,
  }

impl AccessLog
  {
  /// Build over a store, with the wake channel and the write counter.
  pub fn new(store: CoreStore) -> Self
    {
    let (changed, _) = broadcast::channel(256);
    Self
      {
      store,
      views: Mutex::new(HashMap::new()),
      changed,
      writes: AtomicU64::new(0),
      }
    }

  /// SPEC §8.4: one allow-listed read by a grantee, or one read of another
  /// user's vehicle by an admin. Coalesces into the open period row, or
  /// starts one; the row's `last_at` and `detail` reach the store at the
  /// next flush at the latest.
  pub async fn record_view(&self, vehicle: &str, actor: &AccessActor, op: &str, at: i64)
    {
    let key = ViewKey
      {
      vehicle: vehicle.to_string(),
      actor_id: actor.id,
      grant_id: actor.grant_id.clone(),
      };
    let mut views = self.views.lock().await;
    let periods = views.entry(key).or_default();
    if let Some(row) = periods.iter_mut().find(|row| at.saturating_sub(row.last_at) <= VIEW_PERIOD_MS)
      {
      row.last_at = row.last_at.max(at);
      row.detail.insert(op.to_string());
      row.dirty = true;
      drop(views);
      self.notify(vehicle);
      return;
      }
    // A new access period: one row now, coalesced afterwards. The periods
    // already waiting for a flush keep their pending state.
    let row = AccessLogRow
      {
      id: 0,
      vehicle_key: vehicle.to_string(),
      actor_id: actor.id,
      actor_name: actor.name.clone(),
      actor_kind: actor.kind.to_string(),
      grant_id: actor.grant_id.clone(),
      kind: "view".to_string(),
      started_at: at,
      last_at: at,
      detail: op.to_string(),
      command_id: None,
      };
    match self.store.insert_access(&row).await
      {
      Ok(id) =>
        {
        self.writes.fetch_add(1, Ordering::Relaxed);
        periods.push(ViewRow
          {
          id,
          last_at: at,
          detail: BTreeSet::from([op.to_string()]),
          dirty: false,
          });
        drop(views);
        self.notify(vehicle);
        }
      Err(err) =>
        {
        tracing::error!(target: "core", "access log write failed: {err}");
        }
      }
    }

  /// One row per event: a `command` by a non-owner, or the sweeper's
  /// `grant.expired`. Written at once, never coalesced.
  pub async fn record_event(&self, vehicle: &str, actor: &AccessActor, kind: &str, at: i64, detail: &str, command_id: Option<&str>)
    {
    let row = AccessLogRow
      {
      id: 0,
      vehicle_key: vehicle.to_string(),
      actor_id: actor.id,
      actor_name: actor.name.clone(),
      actor_kind: actor.kind.to_string(),
      grant_id: actor.grant_id.clone(),
      kind: kind.to_string(),
      started_at: at,
      last_at: at,
      detail: limit_detail(detail),
      command_id: command_id.map(str::to_string),
      };
    if let Err(err) = self.store.insert_access(&row).await
      {
      tracing::error!(target: "core", "access log write failed: {err}");
      return;
      }
    self.writes.fetch_add(1, Ordering::Relaxed);
    self.notify(vehicle);
    }

  /// SPEC §8.4: "written at most once a minute". Touches every dirty
  /// `view` row and drops the periods a further read can no longer join
  /// (their `last_at` is more than 30 minutes old). The flush loop runs
  /// this every minute and the server once more at shutdown.
  pub async fn flush(&self)
    {
    let mut views = self.views.lock().await;
    let now = unix_ms();
    for (key, periods) in views.iter_mut()
      {
      for row in periods.iter_mut()
        {
        if !row.dirty
          {
          continue;
          }
        let detail = row.detail.iter().cloned().collect::<Vec<_>>().join(", ");
        if let Err(err) = self.store.touch_access(row.id, row.last_at, &detail).await
          {
          // The row may have gone (retention, the vehicle deleted). A
          // touch that found nothing drops the period; the next read
          // starts a new row.
          tracing::error!(target: "core", "access log touch failed: {err}");
          }
        else
          {
          self.writes.fetch_add(1, Ordering::Relaxed);
          }
        row.dirty = false;
        self.notify(&key.vehicle);
        }
      periods.retain(|row| now.saturating_sub(row.last_at) <= VIEW_PERIOD_MS);
      }
    views.retain(|_, periods| !periods.is_empty());
    }

  /// The vehicle whose rows changed, for the `vehicle.access.list`
  /// subscription wake. Readers that lost a message re-read at the next
  /// wake; nothing is lost, only later.
  pub fn notify(&self, vehicle: &str)
    {
    let _ = self.changed.send(vehicle.to_string());
    }

  /// A receiver of the vehicle keys whose rows changed (`AccessLog::notify`).
  pub fn subscribe(&self) -> broadcast::Receiver<String>
    {
    self.changed.subscribe()
    }

  /// How many writes reached the store (test hook: the "no write per
  /// update" rule of SPEC §8.4 is counted, not timed).
  pub fn writes(&self) -> u64
    {
    self.writes.load(Ordering::Relaxed)
    }

  /// The stored rows of one vehicle, newest `last_at` first (test hook:
  /// the tests read the log through the same store call the handler uses).
  pub async fn stored(&self, vehicle: &str) -> Vec<AccessLogRow>
    {
    self.store.list_access(vehicle, 0, None, 0).await.unwrap_or_default()
    }
  }

/// Cut the detail text to the store's cap, on a character boundary.
fn limit_detail(detail: &str) -> String
  {
  detail.chars().take(DETAIL_CAP).collect()
  }
