// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Metric history sampler (SPEC §33.6). One task for the server writes
//! `*-OVM-Metrics` records of the configured slow metrics.

use std::collections::
  {
  BTreeMap,
  HashMap,
  };
use std::sync::
  {
  Arc,
  Mutex,
  };
use std::time::Duration;

use ovms_core::metric_name_to_path;
use ovms_store::
  {
  unix_ms,
  NewHistory,
  };
use tokio::task::JoinHandle;

use crate::config::HistoryBackend;
use crate::server::Shared;

/// SPEC §33.6: the history type of a metric sample.
pub const METRICS_TYPE: &str = "*-OVM-Metrics";

/// In-memory last-written values, by vehicle id and then metric name.
/// After a restart the map is empty, so every listed metric is written
/// once (SPEC §33.6).
pub struct SampleState
  {
  last: Mutex<HashMap<String, HashMap<String, String>>>,
  }

impl SampleState
  {
  /// An empty last-written map.
  pub fn new() -> Self
    {
    Self
      {
      last: Mutex::new(HashMap::new()),
      }
    }
  }

/// SPEC §33.6: the sampling slot of a vehicle inside the interval, from a
/// hash of its vehicle id, so many vehicles never write at the same second.
pub fn vehicle_slot(vehicle_id: &str, interval_secs: u64) -> u64
  {
  if interval_secs == 0
    {
    return 0;
    }
  // SPEC §33.6: FNV-1a of the vehicle id, then an odd multiply, so
  // sequential ids land in different seconds of the interval.
  fnv1a(vehicle_id.as_bytes()).wrapping_mul(29_173) % interval_secs
  }

/// FNV-1a 64-bit of `bytes`. Stable across runs, so a vehicle keeps its slot.
fn fnv1a(bytes: &[u8]) -> u64
  {
  let mut hash = 0xcbf29ce484222325;
  for byte in bytes
    {
    hash ^= u64::from(*byte);
    hash = hash.wrapping_mul(0x100000001b3);
    }
  hash
  }

/// SPEC §33.6: the one sampler task. It wakes every second, reads the live
/// config, and samples the vehicles whose slot has come. A late wake covers
/// the seconds since the last one, so no vehicle loses its turn; after a
/// pause of more than a minute it goes on from the present.
pub(crate) fn run(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let shared = shared.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    let mut done = unix_ms().div_euclid(1000) - 1;
    loop
      {
      let now = unix_ms().div_euclid(1000);
      for second in (done + 1).max(now - 59)..=now
        {
        step(&shared, second * 1000);
        }
      done = now;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
      }
    })
  }

/// One sampler step at `now_ms`. Tests call this with an injected time
/// (SPEC §33.6). Vehicles whose slot is not the current second of the
/// interval are left alone.
pub fn step(shared: &Shared, now_ms: i64)
  {
  let config = shared.config.load();
  let minutes = config.history.sample_minutes;
  if minutes == 0
    {
    return;
    }
  if config.history.backend == HistoryBackend::None
    {
    return;
    }
  let interval_secs = minutes.saturating_mul(60);
  if interval_secs == 0
    {
    return;
    }
  let now_secs = now_ms.div_euclid(1000);
  let slot_now = u64::try_from(now_secs.rem_euclid(i64::try_from(interval_secs).unwrap_or(i64::MAX))).unwrap_or(0);
  let stamp = now_ms - now_ms.rem_euclid(1000);
  let days = i64::from(config.history.sample_days.max(1));
  let lifetime = shared.kernel.clamp_history_lifetime(days.saturating_mul(86_400));
  let names = config.history.sample_metrics.clone();
  drop(config);
  // Once per interval, forget the vehicles that are gone.
  if slot_now == 0
    {
    let registry = shared.kernel.registry();
    shared.samples.last.lock().expect("samples").retain(|vehicle, _| registry.vehicle(vehicle).is_some());
    }
  for vehicle in shared.kernel.registry().vehicles_where(|vehicle| vehicle_slot(&vehicle.vehicle_id, interval_secs) == slot_now)
    {
    sample_vehicle(shared, &vehicle.owner_username, &vehicle.vehicle_id, &names, stamp, lifetime);
    }
  }

/// Sample one vehicle: listed metrics that exist, are not stale, and
/// differ from the last written value. An empty object writes nothing
/// (SPEC §33.6).
fn sample_vehicle(shared: &Shared, username: &str, vehicle_id: &str, names: &[String], stamp: i64, lifetime: i64)
  {
  let mut object = BTreeMap::new();
    {
    let last = shared.samples.last.lock().expect("samples");
    let held = last.get(vehicle_id);
    for name in names
      {
      let Some(entry) = metric_name_to_path(name).and_then(|path| shared.kernel.live().metric(username, vehicle_id, &path))
      else
        {
        continue;
        };
      if entry.stale || held.and_then(|held| held.get(name)).is_some_and(|held| *held == entry.value)
        {
        continue;
        }
      object.insert(name.clone(), entry.value);
      }
    }
  if object.is_empty()
    {
    return;
    }
  let data = serde_json::to_string(&object).unwrap_or_else(|_| "{}".to_string());
  let record = NewHistory
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: METRICS_TYPE.to_string(),
    record_number: 0,
    timestamp: stamp,
    lifetime,
    expires_at: stamp.saturating_add(lifetime.saturating_mul(1000)),
    data,
    subtype: None,
    };
  if shared.kernel.queue_history(&record).is_ok()
    {
    shared.samples.last.lock().expect("samples").entry(vehicle_id.to_string()).or_default().extend(object);
    }
  }
