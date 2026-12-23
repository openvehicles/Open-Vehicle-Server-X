// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Counters and latency samples, one set per client kind, plus the run
//! clock every client shares.

use crate::refusal::Class;
use std::
  {
  sync::
    {
    Arc,
    Mutex,
    },
  time::Instant,
  };

/// Milliseconds since the run started, shared by modules (send time) and
/// apps (receive time), so a latency sample is one subtraction.
#[derive(Clone)]
pub struct Clock
  {
  inner: Arc<ClockInner>,
  }

struct ClockInner
  {
  start: Instant,
  }

impl Clock
  {
  pub fn start() -> Self
    {
    Clock
      {
      inner: Arc::new(ClockInner
        {
        start: Instant::now(),
        }),
      }
    }

  pub fn now_ms(&self) -> u64
    {
    self.inner.start.elapsed().as_millis() as u64
    }
  }

/// The latency buckets, shared across the kinds of one run: the steady
/// window opens when the last connection is established; the storm bucket
/// spans the storm, from the drop to the full restoration. `u64::MAX`
/// means "not yet".
#[derive(Clone)]
pub struct Buckets
  {
  pub steady_since_ms: Arc<std::sync::atomic::AtomicU64>,
  pub storm_start_ms: Arc<std::sync::atomic::AtomicU64>,
  pub storm_end_ms: Arc<std::sync::atomic::AtomicU64>,
  }

impl Default for Buckets
  {
  fn default() -> Self
    {
    Self::new()
    }
  }

impl Buckets
  {
  pub fn new() -> Self
    {
    let max = || Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    Buckets
      {
      steady_since_ms: max(),
      storm_start_ms: max(),
      storm_end_ms: max(),
      }
    }
  }

#[derive(Debug, Clone, serde::Serialize)]
pub struct Percentiles
  {
  pub p50: Option<u32>,
  pub p90: Option<u32>,
  pub p99: Option<u32>,
  pub max: Option<u32>,
  }

#[derive(Debug, Clone, serde::Serialize)]
pub struct StatusCount
  {
  pub status: u16,
  pub count: u64,
  }

#[derive(Debug, Clone, serde::Serialize)]
pub struct KindSnapshot
  {
  pub established: u64,
  /// Sessions still up when the run ended.
  pub live: i64,
  pub refusals: u64,
  pub refusal_reasons: Vec<String>,
  pub disconnects: u64,
  /// When the first unexpected disconnect happened, in run milliseconds.
  pub first_disconnect_ms: Option<u64>,
  pub disconnect_reasons: Vec<String>,
  /// Successful logins after a loss or a refusal (firmware-style
  /// reconnects).
  pub reconnects: u64,
  /// MQTT CONNACK `0x03`, HTTP/WS `503`.
  pub refused_unavailable: u64,
  /// MP: a close before the welcome line, which on the wire cannot be
  /// told apart from a bad digest.
  pub refused_mp_closed: u64,
  /// MQTT CONNACK `0x04`/`0x05`, HTTP/WS `401`. Must be 0 for
  /// acceptance 3.
  pub auth_refused: u64,
  pub refused_other: u64,
  pub connect_ms: Percentiles,
  /// All latency samples of the run. For v1 pollers these are response
  /// times.
  pub latency_ms: Percentiles,
  pub latency_samples: u64,
  /// Samples recorded after the last connection was established (the
  /// steady window; `None` columns when the cold start was never reached).
  pub steady_ms: Percentiles,
  pub steady_samples: u64,
  /// Samples recorded during the storm, from the drop to the full
  /// restoration.
  pub storm_ms: Percentiles,
  pub storm_samples: u64,
  /// v1 pollers only: polls that came back 401 and were retried after a
  /// relogin.
  #[serde(skip_serializing_if = "is_zero")]
  pub relogins_after_401: u64,
  /// MP modules only: `H` history records sent.
  #[serde(skip_serializing_if = "is_zero")]
  pub history_sent: u64,
  /// HTTP status counts of the v1 pollers, ascending; empty elsewhere.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub http_status: Vec<StatusCount>,
  }

fn is_zero(value: &u64) -> bool
  {
  *value == 0
  }

impl KindSnapshot
  {
  pub fn status_count(&self, status: u16) -> u64
    {
    self.http_status.iter().find(|row| row.status == status).map(|row| row.count).unwrap_or(0)
    }
  }

#[derive(Default)]
struct Inner
  {
  established: u64,
  live: i64,
  refusals: u64,
  refusal_reasons: Vec<String>,
  disconnects: u64,
  first_disconnect_ms: Option<u64>,
  disconnect_reasons: Vec<String>,
  reconnects: u64,
  refused_unavailable: u64,
  refused_mp_closed: u64,
  auth_refused: u64,
  refused_other: u64,
  connect_ms: Vec<u32>,
  latency_ms: Vec<u32>,
  steady_ms: Vec<u32>,
  storm_ms: Vec<u32>,
  relogins_after_401: u64,
  history_sent: u64,
  http_status: std::collections::BTreeMap<u16, u64>,
  }

#[derive(Clone)]
pub struct KindStats
  {
  inner: Arc<Mutex<Inner>>,
  buckets: Buckets,
  }

impl Default for KindStats
  {
  fn default() -> Self
    {
    KindStats
      {
      inner: Arc::new(Mutex::new(Inner::default())),
      buckets: Buckets::new(),
      }
    }
  }

impl KindStats
  {
  /// Share one set of buckets across all kinds of a run.
  pub fn with_buckets(buckets: Buckets) -> Self
    {
    KindStats
      {
      inner: Arc::new(Mutex::new(Inner::default())),
      buckets,
      }
    }

  pub fn buckets(&self) -> &Buckets
    {
    &self.buckets
    }

  /// Sessions still up right now (the storm monitor's gauge).
  pub fn live_now(&self) -> i64
    {
    self.inner.lock().expect("stats").live
    }

  pub fn record_established(&self, connect_ms: u32)
    {
    let mut inner = self.inner.lock().expect("stats");
    inner.established += 1;
    inner.live += 1;
    inner.connect_ms.push(connect_ms);
    }

  pub fn record_reconnect(&self)
    {
    self.inner.lock().expect("stats").reconnects += 1;
    }

  pub fn record_refusal(&self, reason: &str)
    {
    let mut inner = self.inner.lock().expect("stats");
    inner.refusals += 1;
    remember(&mut inner.refusal_reasons, reason, 10);
    }

  pub fn record_refusal_class(&self, class: Class)
    {
    let mut inner = self.inner.lock().expect("stats");
    match class
      {
      Class::Unavailable => inner.refused_unavailable += 1,
      Class::Auth => inner.auth_refused += 1,
      Class::MpClosed => inner.refused_mp_closed += 1,
      Class::Other => inner.refused_other += 1,
      }
    }

  pub fn record_disconnect(&self, reason: &str, now_ms: u64)
    {
    let mut inner = self.inner.lock().expect("stats");
    inner.disconnects += 1;
    inner.live -= 1;
    if inner.first_disconnect_ms.is_none()
      {
      inner.first_disconnect_ms = Some(now_ms);
      }
    remember(&mut inner.disconnect_reasons, reason, 5);
    }

  /// MP modules only: one `H` history record sent.
  pub fn record_history(&self)
    {
    self.inner.lock().expect("stats").history_sent += 1;
    }

  /// v1 only: a poll answered 401 and was retried after a relogin.
  pub fn record_relogin_after_401(&self)
    {
    self.inner.lock().expect("stats").relogins_after_401 += 1;
    }

  /// One latency sample at time `now_ms`: always into the all-run
  /// vector, and into the storm bucket while the storm spans, else into
  /// the steady bucket when that window is open.
  pub fn record_latency(&self, ms: u32, now_ms: u64)
    {
    use std::sync::atomic::Ordering;
    let mut inner = self.inner.lock().expect("stats");
    inner.latency_ms.push(ms);
    let storm_start = self.buckets.storm_start_ms.load(Ordering::Relaxed);
    let storm_end = self.buckets.storm_end_ms.load(Ordering::Relaxed);
    if now_ms >= storm_start && now_ms < storm_end
      {
      inner.storm_ms.push(ms);
      return;
      }
    if now_ms >= self.buckets.steady_since_ms.load(Ordering::Relaxed)
      {
      inner.steady_ms.push(ms);
      }
    }

  /// One HTTP response of a v1 poller: response time plus status.
  pub fn record_http(&self, ms: u32, status: u16, now_ms: u64)
    {
    self.record_latency(ms, now_ms);
    *self.inner.lock().expect("stats").http_status.entry(status).or_insert(0) += 1;
    }

  pub fn snapshot(&self) -> KindSnapshot
    {
    let inner = self.inner.lock().expect("stats");
    let mut connect = inner.connect_ms.clone();
    connect.sort_unstable();
    let mut latency = inner.latency_ms.clone();
    latency.sort_unstable();
    let mut steady = inner.steady_ms.clone();
    steady.sort_unstable();
    let mut storm = inner.storm_ms.clone();
    storm.sort_unstable();
    KindSnapshot
      {
      established: inner.established,
      live: inner.live,
      refusals: inner.refusals,
      refusal_reasons: inner.refusal_reasons.clone(),
      disconnects: inner.disconnects,
      first_disconnect_ms: inner.first_disconnect_ms,
      disconnect_reasons: inner.disconnect_reasons.clone(),
      reconnects: inner.reconnects,
      refused_unavailable: inner.refused_unavailable,
      refused_mp_closed: inner.refused_mp_closed,
      auth_refused: inner.auth_refused,
      refused_other: inner.refused_other,
      connect_ms: percentiles(&connect),
      latency_ms: percentiles(&latency),
      latency_samples: latency.len() as u64,
      steady_ms: percentiles(&steady),
      steady_samples: steady.len() as u64,
      storm_ms: percentiles(&storm),
      storm_samples: storm.len() as u64,
      relogins_after_401: inner.relogins_after_401,
      history_sent: inner.history_sent,
      http_status: inner.http_status.iter().map(|(status, count)| StatusCount
        {
        status: *status,
        count: *count,
        }).collect(),
      }
    }
  }

fn percentiles(sorted: &[u32]) -> Percentiles
  {
  Percentiles
    {
    p50: percentile(sorted, 50),
    p90: percentile(sorted, 90),
    p99: percentile(sorted, 99),
    max: sorted.last().copied(),
    }
  }

fn remember(reasons: &mut Vec<String>, reason: &str, keep: usize)
  {
  if reasons.len() < keep && !reasons.iter().any(|seen| seen == reason)
    {
    reasons.push(reason.to_string());
    }
  }

fn percentile(sorted: &[u32], p: u32) -> Option<u32>
  {
  if sorted.is_empty()
    {
    return None;
    }
  let index = (p as usize * sorted.len()).div_ceil(100);
  Some(sorted[index.saturating_sub(1).min(sorted.len() - 1)])
  }
