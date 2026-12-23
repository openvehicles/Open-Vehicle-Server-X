// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Per-window gates for registration, password reset (SPEC §14, hourly) and
//! TOTP (SPEC §14, per minute). The same shape as the login throttle in
//! `ovms-auth`: a sliding window of hits per key, with a cap so the map
//! cannot grow without bound. The limit value comes from the snapshot, so a
//! reload changes it at once. E9 (SPEC §14, review SCL-09): the map is an
//! [`ExpiryLru`], so a cap-full gate evicts expired entries first and then
//! the least recently used one, in constant time — it never scans the whole
//! map, and an unexpired budget is never dropped while an expired one exists.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::
  {
  Duration,
  Instant,
  };

use ovms_auth::ExpiryLru;
use parking_lot::Mutex;

const MAP_CAP: usize = 65_536;

type Hits = Arc<Mutex<ExpiryLru<String, VecDeque<Instant>>>>;

/// Records or peeks one hit in the sliding window. `Err(retry_after_seconds)`
/// when `limit` hits are already spent; a spent window is never extended by
/// a refused attempt. Shared by the hour and minute gates.
fn window_check(window: Duration, hits: &Hits, key: &str, limit: u64) -> Result<(), u64>
  {
  if limit == 0
    {
    return Err(window.as_secs());
    }
  let now = Instant::now();
  let name = key.to_string();
  let mut map = hits.lock();
  map.admit(&name, MAP_CAP, now);
  let entry = match map.get_mut(&name, now)
    {
    Some(entry) => entry,
    None =>
      {
      map.put(name.clone(), VecDeque::new(), now, now + window);
      map.get_mut(&name, now).expect("the entry was just inserted")
      }
    };
  while let Some(front) = entry.front().copied()
    {
    if now.duration_since(front) >= window
      {
      entry.pop_front();
      }
    else
      {
      break;
      }
    }
  if entry.len() as u64 >= limit
    {
    let retry = entry
      .front()
      .map(|front| window.saturating_sub(now.duration_since(*front)).as_secs())
      .unwrap_or_else(|| window.as_secs());
    return Err(retry.max(1));
    }
  entry.push_back(now);
  map.refresh(&name, now, now + window);
  Ok(())
  }

/// Whether `key` is already at `limit` inside the window, without recording
/// an attempt. `Err(retry_after_seconds)` when the next attempt would be
/// refused. A `limit` of 0 refuses every attempt. A refused attempt must not
/// be recorded (review P2-18): the caller peeks, does the work, and records
/// only when the work succeeded.
fn window_peek(window: Duration, hits: &Hits, key: &str, limit: u64) -> Result<(), u64>
  {
  if limit == 0
    {
    return Err(window.as_secs());
    }
  let now = Instant::now();
  let mut map = hits.lock();
  let Some(entry) = map.get_mut(&key.to_string(), now)
  else
    {
    return Ok(());
    };
  while let Some(front) = entry.front().copied()
    {
    if now.duration_since(front) >= window
      {
      entry.pop_front();
      }
    else
      {
      break;
      }
    }
  if entry.len() as u64 >= limit
    {
    let retry = entry
      .front()
      .map(|front| window.saturating_sub(now.duration_since(*front)).as_secs())
      .unwrap_or_else(|| window.as_secs());
    Err(retry.max(1))
    }
  else
    {
    Ok(())
    }
  }

/// SPEC §14: registration and password reset gates, one hour per key.
#[derive(Clone)]
pub struct HourGate
  {
  window: Duration,
  hits: Hits,
  /// Stage 5 SEC0-3: the per-user confirmation budget, held here so the HTTP
  /// handlers reach the same budget the MP and MQTT paths spend, without a
  /// field of their own. Set once at startup; a reload changes its limit.
  confirm: ovms_push::ConfirmBudget,
  }

impl HourGate
  {
  /// A fresh gate with its own confirmation budget.
  pub fn new() -> Self
    {
    Self::with_confirm(ovms_push::ConfirmBudget::new())
    }

  /// The same gate, carrying a confirmation budget that is shared with the
  /// MP and MQTT paths (stage 5 SEC0-3).
  pub fn with_confirm(confirm: ovms_push::ConfirmBudget) -> Self
    {
    Self
      {
      window: Duration::from_secs(3600),
      hits: Arc::new(Mutex::new(ExpiryLru::new())),
      confirm,
      }
    }

  /// The confirmation budget this gate carries (stage 5 SEC0-3).
  pub fn confirm(&self) -> &ovms_push::ConfirmBudget
    {
    &self.confirm
    }

  /// Record one attempt for `key`. `Err(retry_after_seconds)` when the key
  /// already made `per_hour` attempts inside the window. A `per_hour` of 0
  /// refuses every attempt.
  pub fn check(&self, key: &str, per_hour: u64) -> Result<(), u64>
    {
    window_check(self.window, &self.hits, key, per_hour)
    }

  /// Whether `key` is already at `per_hour` inside the hour, without
  /// recording an attempt (review P2-18).
  pub fn peek(&self, key: &str, per_hour: u64) -> Result<(), u64>
    {
    window_peek(self.window, &self.hits, key, per_hour)
    }
  }

impl Default for HourGate
  {
  /// A fresh gate with its own confirmation budget.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// SPEC §14: the TOTP gate, one minute per account.
#[derive(Clone)]
pub struct MinuteGate
  {
  window: Duration,
  hits: Hits,
  }

impl MinuteGate
  {
  /// A fresh gate with an empty window.
  pub fn new() -> Self
    {
    Self
      {
      window: Duration::from_secs(60),
      hits: Arc::new(Mutex::new(ExpiryLru::new())),
      }
    }

  /// Record one attempt for `key`. `Err(retry_after_seconds)` when the key
  /// already made `per_minute` attempts inside the window. A `per_minute` of
  /// 0 refuses every attempt.
  pub fn check(&self, key: &str, per_minute: u64) -> Result<(), u64>
    {
    window_check(self.window, &self.hits, key, per_minute)
    }
  }

impl Default for MinuteGate
  {
  /// A fresh gate with an empty window.
  fn default() -> Self
    {
    Self::new()
    }
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    HourGate,
    MinuteGate,
    };

  /// E9 (SPEC §14, review SCL-09): at the cap a new key costs an eviction
  /// and no scan; the gate keeps the budgets of the keys it evicted last.
  /// (Expired-first eviction is proven with the mocked clock in the login
  /// throttle's `throttle_evicts_expired_first`, which runs the same
  /// `ExpiryLru`.) The normal path runs first: a fresh gate admits.
  #[test]
  fn gate_keeps_live_budgets_at_the_cap()
    {
    let gate = HourGate::new();
    assert!(gate.check("fresh", 5).is_ok(), "a fresh gate admits");
    // Fill the map to its cap: one key per entry, each spending its own
    // one-hour budget with the first attempt.
    for index in 0..65_536
      {
      assert!(gate.check(&format!("spent{index}"), 1).is_ok(), "spent{index}");
      }
    // A live budget: the first attempt records, the second is refused.
    assert!(gate.check("live", 1).is_ok());
    assert!(gate.check("live", 1).is_err(), "the second attempt inside the hour is refused");
    // More keys at the cap: each fits, and the live budget survives.
    for index in 0..64
      {
      assert!(gate.check(&format!("newcomer{index}"), 5).is_ok(), "newcomer{index}");
      }
    assert!(gate.check("live", 1).is_err(), "the live budget was kept");
    assert!(gate.peek("live", 1).is_err(), "the live budget was kept for the peek too");
    // And the same for the minute gate.
    let minute = MinuteGate::new();
    assert!(minute.check("acct", 2).is_ok());
    assert!(minute.check("acct", 2).is_ok());
    assert!(minute.check("acct", 2).is_err());
    }
  }
