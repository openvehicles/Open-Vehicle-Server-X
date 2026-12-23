// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Storm detection and recovery timing (acceptance 3): a storm starts
//! when at least 50 % of the currently established sessions are lost
//! within 5 s. From that instant the monitor stamps when 95 % and 100 %
//! of the pre-storm count are re-established, per kind and in total; a
//! second storm is only noted. Latency sampling reads the storm span
//! from the shared buckets.

use crate::
  {
  stats::
    {
    Buckets,
    Clock,
    KindStats,
    },
  };
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
pub struct StormKind
  {
  pub kind: &'static str,
  pub pre: u64,
  pub t95_ms: Option<u64>,
  pub t100_ms: Option<u64>,
  }

#[derive(Debug, Clone, Serialize)]
pub struct StormReport
  {
  pub detected: bool,
  pub start_ms: Option<u64>,
  pub pre_total: u64,
  pub t95_ms: Option<u64>,
  pub t100_ms: Option<u64>,
  pub another_at_ms: Option<u64>,
  /// CONNACK `0x03` answers (and HTTP 503s) seen over the whole run,
  /// summed over the session kinds.
  pub refused_unavailable_total: u64,
  /// Refused logins (never authenticated: the server refused before a
  /// session existed), summed over the session kinds.
  pub pre_auth_refusals_total: u64,
  pub kinds: Vec<StormKind>,
  }

pub struct StormMonitor
  {
  clock: Clock,
  kinds: Vec<(&'static str, Arc<KindStats>)>,
  /// `(time, total, per-kind live)` over the last 5 s.
  history: Vec<(u64, i64, Vec<i64>)>,
  storm: Option<StormState>,
  buckets: Buckets,
  }

#[derive(Clone)]
struct StormState
  {
  start_ms: u64,
  pre_total: i64,
  pre_per_kind: Vec<i64>,
  t95_ms: Option<u64>,
  t100_ms: Option<u64>,
  per_kind_t95: Vec<Option<u64>>,
  per_kind_t100: Vec<Option<u64>>,
  restored: bool,
  another_at: Option<u64>,
  }

impl StormMonitor
  {
  pub fn new(clock: Clock, kinds: Vec<(&'static str, Arc<KindStats>)>, buckets: Buckets) -> Self
    {
    StormMonitor
      {
      clock,
      kinds,
      history: Vec::new(),
      storm: None,
      buckets,
      }
    }

  /// One observation, every ~250 ms.
  pub fn tick(&mut self)
    {
    use std::sync::atomic::Ordering;
    let now = self.clock.now_ms();
    let live: Vec<i64> = self.kinds.iter().map(|(_, stats)| stats.live_now()).collect();
    let total: i64 = live.iter().sum();
    self.history.push((now, total, live));
    let cutoff = now.saturating_sub(5_000);
    self.history.retain(|(t, _, _)| *t >= cutoff);
    let peak_at = self.history.iter().enumerate().max_by_key(|(_, (_, total, _))| *total).map(|(index, _)| index).unwrap_or(0);
    let peak = self.history[peak_at].1;
    let peak_kinds = self.history[peak_at].2.clone();
    match &mut self.storm
      {
      None =>
        {
        if peak >= 2 && total * 2 <= peak
          {
          let state = StormState
            {
            start_ms: now,
            pre_total: peak,
            pre_per_kind: peak_kinds,
            t95_ms: None,
            t100_ms: None,
            per_kind_t95: vec![None; self.kinds.len()],
            per_kind_t100: vec![None; self.kinds.len()],
            restored: false,
            another_at: None,
            };
          self.storm = Some(state);
          self.buckets.storm_start_ms.store(now, Ordering::Relaxed);
          }
        }
      Some(storm) =>
        {
        if !storm.restored
          {
          if storm.t95_ms.is_none() && total * 20 >= storm.pre_total * 19
            {
            storm.t95_ms = Some(now);
            }
          if storm.t100_ms.is_none() && total >= storm.pre_total
            {
            storm.t100_ms = Some(now);
            storm.restored = true;
            // The storm bucket closes at the restoration.
            self.buckets.storm_end_ms.store(now, Ordering::Relaxed);
            }
          for (index, (_, stats)) in self.kinds.iter().enumerate()
            {
            let pre = storm.pre_per_kind[index];
            let kind_live = stats.live_now();
            if storm.per_kind_t95[index].is_none() && pre > 0 && kind_live * 20 >= pre * 19
              {
              storm.per_kind_t95[index] = Some(now);
              }
            if storm.per_kind_t100[index].is_none() && kind_live >= pre
              {
              storm.per_kind_t100[index] = Some(now);
              }
            }
          }
        else if storm.pre_total >= 2 && total * 2 <= storm.pre_total
          {
          // A second storm is only noted.
          if storm.another_at.is_none()
            {
            storm.another_at = Some(now);
            }
          }
        }
      }
    }

  pub fn report(&self) -> StormReport
    {
    let Some(storm) = &self.storm
    else
      {
      return StormReport
        {
        detected: false,
        start_ms: None,
        pre_total: 0,
        t95_ms: None,
        t100_ms: None,
        another_at_ms: None,
        refused_unavailable_total: 0,
        pre_auth_refusals_total: 0,
        kinds: Vec::new(),
        };
      };
    // The run totals the storm report carries beside the timings: the
    // `0x03` back-pressure answers and the refusals that happened
    // before a session existed (R1-6).
    let mut refused_unavailable_total = 0;
    let mut pre_auth_refusals_total = 0;
    for (_, stats) in &self.kinds
      {
      let snapshot = stats.snapshot();
      refused_unavailable_total += snapshot.refused_unavailable;
      pre_auth_refusals_total += snapshot.refusals;
      }
    StormReport
      {
      detected: true,
      start_ms: Some(storm.start_ms),
      pre_total: storm.pre_total.max(0) as u64,
      t95_ms: storm.t95_ms,
      t100_ms: storm.t100_ms,
      another_at_ms: storm.another_at,
      refused_unavailable_total,
      pre_auth_refusals_total,
      kinds: self.kinds.iter().enumerate().map(|(index, (name, _))| StormKind
        {
        kind: name,
        pre: storm.pre_per_kind[index].max(0) as u64,
        t95_ms: storm.per_kind_t95[index],
        t100_ms: storm.per_kind_t100[index],
        }).collect(),
      }
    }
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    Buckets,
    Clock,
    StormMonitor,
    };
  use crate::stats::KindStats;
  use std::sync::Arc;

  #[test]
  fn v1_losses_do_not_start_or_hold_a_storm()
    {
    // The monitor watches session kinds only; run() never hands it the
    // v1 pollers, whose losses are poll errors, not dropped sessions.
    let mp = KindStats::default();
    let mqtt = KindStats::default();
    let v1 = KindStats::default();
    let clock = Clock::start();
    let mut monitor = StormMonitor::new(clock.clone(), vec![("mp_modules", Arc::new(mp.clone())), ("mqtt_modules", Arc::new(mqtt.clone()))], Buckets::new());
    for _ in 0..4
      {
      mp.record_established(1);
      }
    for _ in 0..4
      {
      mqtt.record_established(1);
      }
    for _ in 0..4
      {
      v1.record_established(1);
      }
    monitor.tick();
    assert!(!monitor.report().detected);

    // Every v1 poller "dies": no storm starts and none is held.
    for _ in 0..4
      {
      v1.record_disconnect("gone", 100);
      }
    monitor.tick();
    assert!(!monitor.report().detected, "a v1 loss must not start a storm");

    // Three of the four modules of each kind drop: 75 % of the currently
    // established sessions inside one tick is a storm, with the
    // pre-storm count taken from the window's peak.
    for _ in 0..3
      {
      mp.record_disconnect("gone", 200);
      mqtt.record_disconnect("gone", 200);
      }
    monitor.tick();
    let report = monitor.report();
    assert!(report.detected);
    assert_eq!(report.pre_total, 8, "the pre-storm count is the peak, 4 + 4");
    let mp_row = report.kinds.iter().find(|row| row.kind == "mp_modules").expect("mp row");
    assert_eq!(mp_row.pre, 4);
    }

  #[test]
  fn recovery_stamps_need_the_thresholds()
    {
    let mp = KindStats::default();
    let clock = Clock::start();
    let buckets = Buckets::new();
    let mut monitor = StormMonitor::new(clock.clone(), vec![("mp_modules", Arc::new(mp.clone()))], buckets.clone());
    for _ in 0..4
      {
      mp.record_established(1);
      }
    monitor.tick();
    for _ in 0..4
      {
      mp.record_disconnect("gone", 100);
      }
    monitor.tick();
    assert!(monitor.report().detected);
    assert!(monitor.report().t95_ms.is_none(), "nothing is re-established yet");

    // Two back: 50 %, still under 95 %.
    for _ in 0..2
      {
      mp.record_established(1);
      }
    monitor.tick();
    assert!(monitor.report().t95_ms.is_none(), "50 % is not 95 %");
    assert!(monitor.report().t100_ms.is_none());

    // The fourth: 100 %, both stamps land, and the storm latency bucket
    // closes.
    mp.record_established(1);
    mp.record_established(1);
    monitor.tick();
    let report = monitor.report();
    assert!(report.t95_ms.is_some());
    assert!(report.t100_ms.is_some());
    assert_ne!(buckets.storm_end_ms.load(std::sync::atomic::Ordering::Relaxed), u64::MAX);
    }
  }
