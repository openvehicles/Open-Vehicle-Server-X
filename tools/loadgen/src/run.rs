// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms-loadgen run`: drive the scenario, sample the server, and report.

use crate::
  {
  backoff::
    {
    Backoff,
    FirmwareCause,
    FirmwareModule,
    },
  client::
    {
    login_app,
    login_module,
    marker_of_status,
    },
  credentials::
    {
    Credentials,
    UserCred,
    VehicleCred,
    },
  mqtt_client,
  payload,
  refusal,
  report,
  scenario::
    {
    PayloadProfile,
    ReconnectMode,
    Scenario,
    },
  stats::
    {
    Buckets,
    Clock,
    KindStats,
    },
  storm::StormMonitor,
  v1_client,
  ws_client,
  };
use rumqttc::
  {
  Event,
  Packet,
  };
use serde::Serialize;
use std::
  {
  path::
    {
    Path,
    PathBuf,
    },
  sync::
    {
    atomic::
      {
      AtomicU64,
      Ordering,
      },
    Arc,
    Mutex,
    },
  time::Duration,
  };
use tokio::
  {
  sync::
    {
    Semaphore,
    watch,
    },
  time::sleep,
  };

/// How a client's session ended: the run deadline arrived (normal), or
/// the session was lost unexpectedly.
enum Outcome
  {
  Deadline,
  Lost(String),
  }

/// Where the sampler gets the server PID: a fixed value (`--pid`) or a
/// file it re-reads before every sample (`--pid-file`, for a restart
/// storm, where the PID changes).
pub enum PidSource
  {
  Fixed(u32),
  File(PathBuf),
  }

#[derive(Debug, Clone, Serialize)]
pub struct ServerSample
  {
  pub t_ms: u64,
  pub pid: Option<u32>,
  pub rss_kb: Option<u64>,
  pub cpu_percent: Option<f64>,
  /// Cumulative CPU seconds (`ps -o time=`), for the interval CPU.
  pub cpu_time_seconds: Option<f64>,
  pub fds: Option<u64>,
  pub error: Option<String>,
  }

/// One stretch of samples under one live server PID.
#[derive(Debug, Clone, Serialize)]
pub struct SegmentSummary
  {
  pub pid: Option<u32>,
  pub samples: u64,
  pub sample_errors: u64,
  /// The first RSS sample of the segment, before the ramp: not the base
  /// of the growth percent (that is the window start).
  pub rss_run_start_kb: Option<u64>,
  pub rss_peak_kb: Option<u64>,
  pub rss_end_kb: Option<u64>,
  /// The RSS where the last-20-min window begins, its floor and its
  /// ceiling: the quantisation of the window's endpoints.
  pub rss_window_start_kb: Option<u64>,
  pub rss_window_floor_kb: Option<u64>,
  pub rss_window_ceiling_kb: Option<u64>,
  pub rss_growth_kb_last_window: Option<i64>,
  pub rss_growth_percent_last_window: Option<f64>,
  pub cpu_percent_avg: Option<f64>,
  pub cpu_percent_peak: Option<f64>,
  /// True when `cpu_percent_avg`/`peak` are the interval CPU from
  /// `ps -o time=` differences; false when only the decayed `%cpu`
  /// average was available.
  pub cpu_percent_from_interval: bool,
  pub fds_peak: Option<u64>,
  }

#[derive(Debug, Serialize)]
pub struct ServerSummary
  {
  pub pid_source: String,
  pub samples: u64,
  /// The raw samples, in order, each with its PID.
  pub raw: Vec<ServerSample>,
  pub sample_errors: Vec<String>,
  /// One entry per live server PID the sampler saw, in order.
  pub segments: Vec<SegmentSummary>,
  /// The last segment's figures.
  pub rss_run_start_kb: Option<u64>,
  pub rss_peak_kb: Option<u64>,
  pub rss_end_kb: Option<u64>,
  pub rss_window_start_kb: Option<u64>,
  pub rss_window_floor_kb: Option<u64>,
  pub rss_window_ceiling_kb: Option<u64>,
  pub rss_growth_kb_last_window: Option<i64>,
  /// The growth as a share of the window-start RSS (the median of the
  /// window's first two minutes), never of the run-start RSS.
  pub rss_growth_percent_last_window: Option<f64>,
  pub cpu_percent_avg: Option<f64>,
  pub cpu_percent_peak: Option<f64>,
  /// True when the CPU figures are the interval CPU from `ps -o time=`.
  pub cpu_percent_from_interval: bool,
  pub fds_peak: Option<u64>,
  }

#[derive(Debug, Serialize)]
pub struct NamedKind
  {
  pub kind: &'static str,
  pub target: u32,
  #[serde(flatten)]
  pub snapshot: crate::stats::KindSnapshot,
  }

#[derive(Debug, Serialize)]
pub struct ColdStart
  {
  pub ms: Option<u64>,
  /// The first establishments of the run; reconnects never count.
  pub established: u64,
  pub target: u64,
  }

#[derive(Debug, Serialize)]
pub struct RunReport
  {
  pub name: String,
  pub started_at: String,
  pub loadgen_version: String,
  pub duration_seconds: u64,
  pub ramp_per_second: u32,
  pub max_inflight_connects: u32,
  pub update_interval_seconds: u64,
  pub latency_marker_metric: &'static str,
  pub cold_start: ColdStart,
  pub storm: crate::storm::StormReport,
  pub scenario: Scenario,
  pub kinds: Vec<NamedKind>,
  pub server: ServerSummary,
  }

/// One client's assignment: where to connect, which vehicle and which
/// account, and the timing.
struct Job
  {
  mp: String,
  mqtt: String,
  http: String,
  delay_ms: u64,
  deadline_ms: u64,
  interval_ms: u64,
  poll_ms: u64,
  ping_ms: u64,
  history_ms: u64,
  v1_session_seconds: u64,
  reconnect: bool,
  reconnect_first_max_secs: u64,
  /// `Some(module)` when this kind reconnects with the firmware's fixed
  /// waits (the scenario's `reconnect_mode = "firmware"`); the module
  /// kinds only, apps and pollers keep the spread timing.
  firmware: Option<FirmwareModule>,
  profile: PayloadProfile,
  mqtt_keepalive_seconds: u64,
  spread: u64,
  mqtt_spread: u64,
  index: u64,
  vehicle: VehicleCred,
  account: UserCred,
  }

pub async fn run(scenario: &Scenario, state_dir: &Path, out_dir: &Path, pid: Option<u32>, pid_file: Option<PathBuf>) -> Result<RunReport, String>
  {
  scenario.validate()?;
  scenario.validate_run()?;
  if pid.is_some() && pid_file.is_some()
    {
    return Err("--pid and --pid-file are exclusive".to_string());
    }
  let creds = Credentials::load(state_dir).ok_or_else(|| format!("no credentials.json in {}: run `ovms-loadgen setup` first", state_dir.display()))?;
  if creds.vehicles.is_empty()
    {
    return Err("the credentials file lists no vehicles: run `ovms-loadgen setup` first".to_string());
    }
  let started_at = crate::stamp::utc_stamp();
  let clock = Clock::start();
  let deadline_ms = scenario.duration_seconds * 1000;
  let buckets = Buckets::new();
  let kinds = [
    ("mp_modules", scenario.mp_modules),
    ("mp_apps", scenario.mp_apps),
    ("mqtt_modules", scenario.mqtt_modules),
    ("mqtt_apps", scenario.mqtt_apps),
    ("ws_subscribers", scenario.ws_subscribers),
    ("v1_pollers", scenario.v1_pollers),
    ];
  let stats: Vec<(&'static str, u32, Arc<KindStats>)> = kinds.iter().map(|(name, target)| (*name, *target, Arc::new(KindStats::with_buckets(buckets.clone())))).collect();
  let inflight = Arc::new(Semaphore::new(scenario.max_inflight_connects as usize));
  let target_total = u64::from(scenario.client_total());
  let counters = Arc::new(RunCounters
    {
    first_established: AtomicU64::new(0),
    cold_start: AtomicU64::new(u64::MAX),
    buckets: buckets.clone(),
    target_total,
    });

  let pid_source = match (&pid, &pid_file)
    {
    (Some(pid), _) => PidSource::Fixed(*pid),
    (None, Some(path)) => PidSource::File(path.clone()),
    _ => PidSource::Fixed(0),
    };
  let pid_source_name = match &pid_source
    {
    PidSource::Fixed(pid) => format!("pid {pid}"),
    PidSource::File(path) => format!("pid file {}", path.display()),
    };
  let (stop_tx, stop_rx) = watch::channel(false);
  let segments: Arc<Mutex<Vec<Segment>>> = Arc::new(Mutex::new(Vec::new()));
  let sampler = match &pid_source
    {
    PidSource::Fixed(0) => None,
    source =>
      {
      let clock = clock.clone();
      let segments = segments.clone();
      let mut stop_rx = stop_rx.clone();
      let source = match source
        {
        PidSource::Fixed(pid) => PidSource::Fixed(*pid),
        PidSource::File(path) => PidSource::File(path.clone()),
        };
      Some(tokio::spawn(async move
        {
        loop
          {
          sample_segment(&source, &clock, &segments).await;
          if tokio::time::timeout(Duration::from_secs(5), stop_rx.changed()).await.is_ok()
            {
            return;
            }
          }
        }))
      }
    };

  // The storm monitor: ticks every 250 ms and stamps the recovery times.
  let mut monitor = StormMonitor::new(clock.clone(), stats.iter().filter(|(name, _, _)| *name != "v1_pollers").map(|(name, _, kind_stats)| (*name, kind_stats.clone())).collect(), buckets.clone());
  let monitor_task =
    {
    let mut stop_rx = stop_rx.clone();
    tokio::spawn(async move
      {
      loop
        {
        monitor.tick();
        if tokio::time::timeout(Duration::from_millis(250), stop_rx.changed()).await.is_ok()
          {
          monitor.tick();
          return monitor;
          }
        }
      })
    };

  // The ramp: each kind gets its share of `ramp_per_second`, so all kinds
  // ramp together. Client `index` of a kind starts
  // `index / (share of the rate)` after the run starts. Every connect
  // holds one permit of `max_inflight_connects` during the connect
  // phase, which stays below the pre-authentication cap of 512 per
  // listener (SPEC section 14). Every client of every kind must map to a
  // vehicle and an account before anything ramps.
  for (name, target, _) in &stats
    {
    for index in 0..*target
      {
      let Some(vehicle) = vehicle_for(scenario, name, index, &creds)
      else
        {
        let _ = stop_tx.send(true);
        return Err(format!("{name} client {index} has no vehicle: run `ovms-loadgen setup` again"));
        };
      if !creds.users.iter().any(|user| user.username == vehicle.username)
        {
        let _ = stop_tx.send(true);
        return Err(format!("the credentials file has no account for {}", vehicle.username));
        }
      }
    }
  let mut handles = Vec::new();
  for (name, target, kind_stats) in &stats
    {
    if *target == 0
      {
      continue;
      }
    let rate = (scenario.ramp_per_second as f64 * *target as f64 / scenario.client_total() as f64).max(0.001);
    for index in 0..*target
      {
      let vehicle = vehicle_for(scenario, name, index, &creds).expect("vehicle pre-checked").clone();
      let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("account pre-checked").clone();
      let job = Job
        {
        mp: scenario.mp.clone(),
        mqtt: scenario.mqtt.clone(),
        http: scenario.http.clone(),
        delay_ms: (index as f64 * 1000.0 / rate) as u64,
        deadline_ms,
        interval_ms: scenario.update_interval_seconds * 1000,
        poll_ms: scenario.v1_poll_seconds * 1000,
        ping_ms: scenario.app_ping_seconds * 1000,
        history_ms: scenario.history_interval_seconds * 1000,
        v1_session_seconds: scenario.v1_session_seconds,
        reconnect: scenario.reconnect,
        reconnect_first_max_secs: scenario.reconnect_first_max_seconds,
        firmware: firmware_kind(name, scenario.reconnect_mode),
        profile: scenario.payload_profile,
        mqtt_keepalive_seconds: scenario.mqtt_keepalive_seconds,
        spread: u64::from(scenario.mp_modules),
        mqtt_spread: u64::from(scenario.mqtt_modules),
        index: u64::from(index),
        vehicle: vehicle.clone(),
        account,
        };
      let clock = clock.clone();
      let kind_stats = kind_stats.clone();
      let inflight = inflight.clone();
      let counters = counters.clone();
      let name = *name;
      handles.push(tokio::spawn(async move
        {
        match name
          {
          "mp_modules" => drive_mp_module(&clock, &kind_stats, &inflight, &job, &counters).await,
          "mp_apps" => drive_mp_app(&clock, &kind_stats, &inflight, &job, &counters).await,
          "mqtt_modules" => drive_mqtt_module(&clock, &kind_stats, &inflight, &job, &counters).await,
          "mqtt_apps" => drive_mqtt_app(&clock, &kind_stats, &inflight, &job, &counters).await,
          "ws_subscribers" => drive_ws_subscriber(&clock, &kind_stats, &inflight, &job, &counters).await,
          "v1_pollers" => drive_v1_poller(&clock, &kind_stats, &job, &counters).await,
          _ =>
            {
            }
          }
        }));
      }
    }
  for handle in handles
    {
    handle.await.map_err(|err| format!("client task: {err}"))?;
    }
  let _ = stop_tx.send(true);
  if let Some(sampler) = sampler
    {
    let _ = sampler.await;
    }
  let storm = match monitor_task.await
    {
    Ok(monitor) => monitor.report(),
    Err(err) => return Err(format!("storm monitor: {err}")),
    };

  let all_segments = segments.lock().expect("samples").clone();
  let established_at_end = counters.first_established.load(Ordering::Relaxed);
  let cold_start_ms = counters.cold_start.load(Ordering::Relaxed);
  let report = RunReport
    {
    name: scenario.name.clone(),
    started_at,
    loadgen_version: report::version(),
    duration_seconds: scenario.duration_seconds,
    ramp_per_second: scenario.ramp_per_second,
    max_inflight_connects: scenario.max_inflight_connects,
    update_interval_seconds: scenario.update_interval_seconds,
    latency_marker_metric: crate::client::MARKER_METRIC,
    cold_start: ColdStart
      {
      ms: (cold_start_ms != u64::MAX).then_some(cold_start_ms),
      established: established_at_end,
      target: target_total,
      },
    storm,
    scenario: scenario.clone(),
    kinds: stats.iter().map(|(name, target, kind_stats)| NamedKind
      {
      kind: name,
      target: *target,
      snapshot: kind_stats.snapshot(),
      }).collect(),
    server: summarize(&pid_source_name, &all_segments, deadline_ms),
    };
  report::write(out_dir, &report)?;
  Ok(report)
  }

/// The vehicle of a client index: MP modules own 0..mp_modules, MQTT
/// modules mp_modules..; MP apps spread over the MP vehicles, the other
/// client kinds over all vehicles.
fn vehicle_index(scenario: &Scenario, kind: &'static str, index: u32) -> u32
  {
  let total = scenario.vehicle_count();
  match kind
    {
    "mp_modules" => index,
    "mqtt_modules" => scenario.mp_modules + index,
    "mp_apps" => index % scenario.mp_modules.max(1),
    _ => index % total.max(1),
    }
  }

fn vehicle_for<'a>(scenario: &Scenario, kind: &'static str, index: u32, creds: &'a Credentials) -> Option<&'a VehicleCred>
  {
  creds.vehicles.get(vehicle_index(scenario, kind, index) as usize)
  }

/// The firmware module a kind reconnects as when the scenario asks for
/// firmware timing: the two module kinds only; apps, WS subscribers and
/// the v1 pollers keep the spread timing.
fn firmware_kind(kind: &'static str, mode: ReconnectMode) -> Option<FirmwareModule>
  {
  match mode
    {
    ReconnectMode::Spread => None,
    ReconnectMode::Firmware => match kind
      {
      "mp_modules" => Some(FirmwareModule::Mp),
      "mqtt_modules" => Some(FirmwareModule::Mqtt),
      _ => None,
      },
    }
  }

/// The backoff a client reconnects with: the firmware's fixed waits for
/// the module kinds when the scenario asks for them, the spread timing
/// otherwise.
fn reconnect_backoff(job: &Job) -> Backoff
  {
  match job.firmware
    {
    Some(module) => Backoff::firmware(module),
    None => Backoff::new(job.reconnect_first_max_secs),
    }
  }

/// The firmware reconnect cause of a refused login, from the refusal
/// text; an established session that is lost is always `Close`.
fn firmware_cause(kind: &str, reason: &str) -> FirmwareCause
  {
  if kind.starts_with("mqtt")
    {
    if reason.contains("ServiceUnavailable")
      {
      FirmwareCause::Unavailable
      }
    else if reason.contains("timeout")
      {
      // The CONNACK or the TCP handshake timed out: 20 s.
      FirmwareCause::ConnectFail
      }
    else
      {
      // A transport error (dial refused, reset): 20 s as well.
      FirmwareCause::Other
      }
    }
  else if reason.starts_with("connect:") || reason == "connect timeout"
    {
    FirmwareCause::ConnectFail
    }
  else if reason == "closed"
    {
    // The server closed before the welcome line: on the wire an
    // authentication close (the firmware waits 60 s, `HandleClose`).
    FirmwareCause::Close
    }
  else
    {
    FirmwareCause::Other
    }
  }

/// The wait before an attempt: the ramp delay on the first attempt, the
/// firmware backoff afterwards.
fn attempt_delay(job: &Job, first: bool, backoff: &mut Backoff) -> u64
  {
  if first
    {
    job.delay_ms
    }
  else
    {
    match backoff.next_delay()
      {
      Some(delay) => delay.as_millis() as u64,
      // The firmware stops on this cause (CONNACK 0x04/0x05): sleep out
      // the run instead of reconnecting.
      None => job.deadline_ms,
      }
    }
  }

/// The run-wide counters every drive function updates through
/// `record_established`.
struct RunCounters
  {
  /// Establishments that are a client's first in this run. A reconnect
  /// never counts, so the cold start is the point where every client
  /// has established once (R1-13).
  first_established: AtomicU64,
  cold_start: AtomicU64,
  buckets: Buckets,
  target_total: u64,
  }

impl RunCounters
  {
  fn record(&self, stats: &KindStats, is_reconnect: bool, connect_ms: u32, now_ms: u64)
    {
    stats.record_established(connect_ms);
    if is_reconnect
      {
      stats.record_reconnect();
      return;
      }
    let total = self.first_established.fetch_add(1, Ordering::Relaxed) + 1;
    if total >= self.target_total
      {
      // The first client that completes the target stamps the cold
      // start, and with it the steady latency window.
      self.cold_start.fetch_min(now_ms, Ordering::Relaxed);
      self.buckets.steady_since_ms.fetch_min(now_ms, Ordering::Relaxed);
      }
    }
  }

fn record_lost(stats: &KindStats, clock: &Clock, reason: &str)
  {
  stats.record_disconnect(reason, clock.now_ms());
  }

/// One MP module: connect, the login burst on login (`S`, with the
/// marker in field 0; the `full` profile adds `D L F W Y`), then one
/// update every `update_interval_seconds` (the `full` profile sends `S`
/// and `D`, and the whole set again every 20 minutes), the first update
/// delayed by an offset derived from the client index so the updates of
/// many modules spread evenly across the interval. With `reconnect`, a
/// lost session or a refused connect is retried in the scenario's
/// reconnect mode (`spread`, or the firmware's fixed waits); an MP
/// refusal is a close before the welcome line, which cannot be told
/// apart from a bad digest on the wire, so it is counted as
/// `refused_mp_closed`.
async fn drive_mp_module(clock: &Clock, stats: &KindStats, inflight: &Semaphore, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    if std::env::var("OVMS_PROBE").is_ok()
      {
      eprintln!("mp module {} attempt delay {} at {}", job.index, delay, clock.now_ms());
      }
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let permit = inflight.acquire().await.expect("inflight");
    let dial_ms = clock.now_ms();
    let mut link = match login_module(&job.mp, &job.vehicle.id, &job.vehicle.password).await
      {
      Ok(link) => link,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        stats.record_refusal_class(refusal::classify("mp_modules", &refused.reason));
        backoff.note(firmware_cause("mp_modules", &refused.reason));
        drop(permit);
        if !job.reconnect
          {
          return;
          }
        continue;
        },
      };
    counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
    reconnected = true;
    drop(permit);
    // The login burst: the marker rides in field 0 of `S`; the `full`
    // profile adds `D L F W Y`.
    let mut burst_ok = true;
    for (code, payload) in payload::mp_login_records(job.profile, clock.now_ms())
      {
      if link.send_record(code, &payload).await.is_err()
        {
        burst_ok = false;
        break;
        }
      }
    if !burst_ok
      {
      record_lost(stats, clock, "first burst failed");
      backoff.note(FirmwareCause::Close);
      if !job.reconnect
        {
        return;
        }
      continue;
      }
    let interval_ms = job.interval_ms.max(1);
    // Spread the first updates evenly across the interval: client `index`
    // of `spread` waits `index * interval / spread`, which stays uniform
    // for any client count.
    let offset_ms = job.index * interval_ms / job.spread.max(1) % interval_ms;
    let history = if job.history_ms > 0
      {
      Some(HistorySink
        {
        every_ms: job.history_ms,
        next_at_ms: clock.now_ms() + offset_ms.min(job.history_ms),
        count: 0,
        })
      }
    else
      {
      None
      };
    match drive_updates(clock, &mut link, job, interval_ms, clock.now_ms() + offset_ms, history, stats).await
      {
      Outcome::Deadline => return,
      Outcome::Lost(reason) =>
        {
        record_lost(stats, clock, &reason);
        backoff.note(FirmwareCause::Close);
        if !job.reconnect
          {
          return;
          }
        }
      }
    }
  }

/// The `H` schedule of one MP module: one history record every
/// `every_ms`, `H<type>,<record number>,<lifetime>,<data>`
/// (`docs/api/mp-v2.asyncapi.yaml` message `historyH`), with the same
/// marker integer as the data.
struct HistorySink
  {
  every_ms: u64,
  next_at_ms: u64,
  count: u32,
  }

/// The history record the load modules send. The type is the load test's
/// own; the record number is a per-module counter; the lifetime is one
/// day; the data is the same marker integer the `S` record carries.
pub const HISTORY_TYPE: &str = "*-LOG-LoadTest";
const HISTORY_LIFETIME_SECS: u64 = 86_400;

fn history_payload(count: u32, marker_ms: u64) -> String
  {
  format!("{HISTORY_TYPE},{count},{HISTORY_LIFETIME_SECS},{marker_ms}")
  }

/// The shared MP update loop: sleep until the next send (status or
/// history) or the run deadline, and keep draining inbound frames (`Z`,
/// `T`) in the same select so the socket never backs up. The `marker`
/// profile sends `S` per interval; the `full` profile sends `S D` and
/// resends the whole record set every 20 minutes.
async fn drive_updates(clock: &Clock, link: &mut crate::client::Link, job: &Job, interval_ms: u64, connected_ms: u64, mut history: Option<HistorySink>, stats: &KindStats) -> Outcome
  {
  let deadline_ms = job.deadline_ms;
  let profile = job.profile;
  let mut next = connected_ms;
  let mut full_next = match profile
    {
    PayloadProfile::Full => Some(connected_ms + payload::FULL_EVERY_MS),
    PayloadProfile::Marker => None,
    };
  loop
    {
    let now = clock.now_ms();
    if now >= deadline_ms
      {
      return Outcome::Deadline;
      }
    while next <= now
      {
      next += interval_ms;
      }
    let history_due = history.as_ref().is_some_and(|sink| sink.next_at_ms <= now);
    let wait = (next - now).min(deadline_ms - now);
    if history_due
      {
      let Some(sink) = history.as_mut()
      else
        {
        continue;
        };
      if link.send_record(b'H', &history_payload(sink.count, clock.now_ms())).await.is_err()
        {
        return Outcome::Lost("history send failed".to_string());
        }
      sink.count += 1;
      sink.next_at_ms = now + sink.every_ms;
      stats.record_history();
      continue;
      }
    if full_next.is_some_and(|at| at <= now)
      {
      // The whole record set again, the marker in field 0 of `S`.
      let mut failed = false;
      for (code, payload) in payload::mp_login_records(profile, clock.now_ms())
        {
        if link.send_record(code, &payload).await.is_err()
          {
          failed = true;
          break;
          }
        }
      if failed
        {
        return Outcome::Lost("full set send failed".to_string());
        }
      full_next = Some(clock.now_ms() + payload::FULL_EVERY_MS);
      continue;
      }
    tokio::select!
      {
      _ = sleep(Duration::from_millis(wait)) =>
        {
        if clock.now_ms() >= deadline_ms
          {
          return Outcome::Deadline;
          }
        let mut failed = false;
        for (code, payload) in payload::mp_interval_records(profile, clock.now_ms())
          {
          if link.send_record(code, &payload).await.is_err()
            {
            failed = true;
            break;
            }
          }
        if failed
          {
          return Outcome::Lost("send failed".to_string());
          }
        next += interval_ms;
        }
      frame = link.next_frame() =>
        {
        match frame
          {
          Some(_) =>
            {
            }
          None => return Outcome::Lost("closed".to_string()),
          }
        }
      }
    }
  }

/// One MP app: connect, decode every frame, and after the login burst
/// (which ends at the first `T`) record `now - marker` for every `S`
/// record as the module-to-app latency. Samples from the login burst are
/// not latency: the store there carries the age of the newest update, not
/// the transport time. The app keeps its session under the idle timeout
/// (SPEC section 8.1) by sending the app ping `A` (empty payload; the
/// server answers `a`, `docs/api/mp-v2.asyncapi.yaml` messages
/// `pingA`/`pingAckOut`); `app_ping_seconds = 0` means pings off, and the
/// server closes the app at the idle timeout.
async fn drive_mp_app(clock: &Clock, stats: &KindStats, inflight: &Semaphore, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let permit = inflight.acquire().await.expect("inflight");
    let dial_ms = clock.now_ms();
    let mut link = match login_app(&job.mp, &job.vehicle.id, &job.vehicle.password).await
      {
      Ok(link) => link,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        stats.record_refusal_class(refusal::classify("mp_apps", &refused.reason));
        drop(permit);
        if !job.reconnect
          {
          return;
          }
        continue;
        },
      };
    counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
    reconnected = true;
    drop(permit);
    match app_session(clock, stats, &mut link, job).await
      {
      Outcome::Deadline => return,
      Outcome::Lost(reason) =>
        {
        record_lost(stats, clock, &reason);
        if !job.reconnect
          {
          return;
          }
        }
      }
    }
  }

async fn app_session(clock: &Clock, stats: &KindStats, link: &mut crate::client::Link, job: &Job) -> Outcome
  {
  let mut burst_done = false;
  let ping_ms = job.ping_ms;
  let mut next_ping = if ping_ms > 0
    {
    clock.now_ms() + ping_ms
    }
  else
    {
    u64::MAX
    };
  loop
    {
    let now = clock.now_ms();
    if now >= job.deadline_ms
      {
      return Outcome::Deadline;
      }
    let wait = next_ping.min(job.deadline_ms).saturating_sub(now);
    tokio::select!
      {
      _ = sleep(Duration::from_millis(wait)) =>
        {
        let now = clock.now_ms();
        if now >= job.deadline_ms
          {
          return Outcome::Deadline;
          }
        if now >= next_ping
          {
          if link.send_record(b'A', "").await.is_err()
            {
            return Outcome::Lost("ping failed".to_string());
            }
          next_ping += ping_ms;
          }
        }
      frame = link.next_frame() =>
        {
        let Some((code, payload)) = frame
        else
          {
          return Outcome::Lost("closed".to_string());
          };
        if !burst_done
          {
          if code == b'T'
            {
            burst_done = true;
            }
          continue;
          }
        if code == b'S'
          && let Some(marker) = marker_of_status(&payload)
          {
          record_latency(stats, clock, marker);
          }
        }
      }
    }
  }

/// One MQTT module: CONNECT with will and the scenario's keepalive,
/// publish `s/v3/connected` = `yes` retained, then the login metrics
/// (the `full` profile: 120 retained metrics) and the interval metrics
/// (the marker; the `full` profile adds nine changed ones), retained.
/// A CONNACK `0x03` is back-pressure (`refused_unavailable`) and is
/// retried after the firmware's 30 s; `0x04`/`0x05` is an authentication
/// refusal (`auth_refused`) and stops the client, as the firmware does
/// (SPEC section 8.2).
async fn drive_mqtt_module(clock: &Clock, stats: &KindStats, inflight: &Semaphore, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let permit = inflight.acquire().await.expect("inflight");
    let dial_ms = clock.now_ms();
    let client_id = format!("loadgen-m{}-{:06}", job.index, dial_ms % 1_000_000);
    let mut link = match mqtt_client::connect_module(&job.mqtt, &client_id, &job.account.username, &job.account.password, &job.account.username, &job.vehicle.id, job.mqtt_keepalive_seconds).await
      {
      Ok(link) => link,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        let class = refusal::classify("mqtt_modules", &refused.reason);
        stats.record_refusal_class(class);
        backoff.note(firmware_cause("mqtt_modules", &refused.reason));
        drop(permit);
        if refusal::stops(class)
          {
          return;
          }
        if !job.reconnect
          {
          return;
          }
        continue;
        },
      };
    counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
    reconnected = true;
    let connected_topic = mqtt_client::metric_topic(&job.account.username, &job.vehicle.id, "s.v3.connected");
    // The login publishes: `connected` = `yes`, then the profile's
    // retained metrics (the marker as `v.b.soc` in the `full` profile).
    // The burst drains the event loop as it goes: 120 publishes are
    // longer than the client queue.
    let mut failed = link.publish_metric(&connected_topic, "yes").await.is_err();
    for (metric, value) in payload::mqtt_login_metrics(job.profile, clock.now_ms())
      {
      if failed
        {
        break;
        }
      let topic = mqtt_client::metric_topic(&job.account.username, &job.vehicle.id, &metric);
      failed |= link.publish_metric_draining(&topic, &value).await.is_err();
      }
    if failed
      {
      record_lost(stats, clock, "login publish failed");
      backoff.note(FirmwareCause::Close);
      drop(permit);
      if !job.reconnect
        {
        return;
        }
      continue;
      }
    drop(permit);
    let interval_ms = job.interval_ms.max(1);
    let offset_ms = job.index * interval_ms / job.mqtt_spread.max(1) % interval_ms;
    let mut next = clock.now_ms() + offset_ms;
    let mut interval_index = 0;
    let outcome = loop
      {
      let now = clock.now_ms();
      if now >= job.deadline_ms
        {
        break Outcome::Deadline;
        }
      while next <= now
        {
        next += interval_ms;
        }
      let wait = (next - now).min(job.deadline_ms - now);
      tokio::select!
        {
        event = link.poll() =>
          {
          match event
            {
            Ok(_) =>
              {
              }
            Err(err) => break Outcome::Lost(err),
            }
          }
        _ = sleep(Duration::from_millis(wait)) =>
          {
          if clock.now_ms() >= job.deadline_ms
            {
            break Outcome::Deadline;
            }
          // The interval metrics: the marker as `v.b.soc`, plus nine
          // changed ones in the `full` profile.
          let mut failed = false;
          for (metric, value) in payload::mqtt_interval_metrics(job.profile, clock.now_ms(), interval_index)
            {
            let topic = mqtt_client::metric_topic(&job.account.username, &job.vehicle.id, &metric);
            if link.publish_metric(&topic, &value).await.is_err()
              {
              failed = true;
              break;
              }
            }
          if failed
            {
            break Outcome::Lost("publish failed".to_string());
            }
          interval_index += 1;
          next += interval_ms;
          }
        }
      };
    match outcome
      {
      Outcome::Deadline => return,
      Outcome::Lost(reason) =>
        {
        record_lost(stats, clock, &reason);
        backoff.note(FirmwareCause::Close);
        if !job.reconnect
          {
          return;
          }
        }
      }
    }
  }

/// One MQTT app: subscribe `ovms/<u>/<v>/metric/#` for one vehicle and
/// record `now - marker` for every live (non-retained) `v/b/soc` publish.
async fn drive_mqtt_app(clock: &Clock, stats: &KindStats, inflight: &Semaphore, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let mut permit = Some(inflight.acquire().await.expect("inflight"));
    let dial_ms = clock.now_ms();
    let client_id = format!("loadgen-a{}-{:06}", job.index, dial_ms % 1_000_000);
    let mut link = match mqtt_client::connect_app(&job.mqtt, &client_id, &job.account.username, &job.account.password, job.mqtt_keepalive_seconds).await
      {
      Ok(link) => link,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        let class = refusal::classify("mqtt_apps", &refused.reason);
        stats.record_refusal_class(class);
        drop(permit.take());
        if refusal::stops(class)
          {
          return;
          }
        if !job.reconnect
          {
          return;
          }
        continue;
        },
      };
    let filter = format!("ovms/{}/{}/metric/#", job.account.username, job.vehicle.id);
    if link.subscribe(&filter).await.is_err()
      {
      stats.record_refusal("subscribe failed");
      stats.record_refusal_class(refusal::Class::Other);
      drop(permit.take());
      if !job.reconnect
        {
        return;
        }
      continue;
      }
    let mut established = false;
    let outcome = loop
      {
      let now = clock.now_ms();
      if now >= job.deadline_ms
        {
        break Outcome::Deadline;
        }
      let wait = job.deadline_ms - now;
      tokio::select!
        {
        event = link.poll() =>
          {
          match event
            {
            Ok(Event::Incoming(Packet::SubAck(_))) =>
              {
              if !established
                {
                established = true;
                counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
                reconnected = true;
                drop(permit.take());
                }
              }
            Ok(Event::Incoming(Packet::Publish(publish))) =>
              {
              if !publish.retain
                && let Some(metric) = mqtt_client::metric_of_topic(&publish.topic)
                && metric == "v.b.soc"
                && let Ok(marker) = std::str::from_utf8(&publish.payload).unwrap_or("").parse::<u64>()
                {
                record_latency(stats, clock, marker);
                }
              }
            Ok(_) =>
              {
              }
            Err(err) => break Outcome::Lost(err),
            }
          }
        _ = sleep(Duration::from_millis(wait)) => break Outcome::Deadline,
        }
      };
    match outcome
      {
      Outcome::Deadline => return,
      Outcome::Lost(reason) =>
        {
        record_lost(stats, clock, &reason);
        if !job.reconnect
          {
          return;
          }
        }
      }
    }
  }

/// One WS v2 subscriber: upgrade with a per-user API key, `session.hello`,
/// then a metrics subscription with credit; every live `v.b.soc` change
/// is a latency sample, the snapshot is not; every update is acked. A
/// `401` at the upgrade is an authentication refusal and stops the
/// client; a `503` is back-pressure and is retried.
async fn drive_ws_subscriber(clock: &Clock, stats: &KindStats, inflight: &Semaphore, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let permit = inflight.acquire().await.expect("inflight");
    let dial_ms = clock.now_ms();
    let Some(key) = job.account.key.clone()
    else
      {
      stats.record_refusal("no api key in credentials");
      stats.record_refusal_class(refusal::Class::Other);
      drop(permit);
      return;
      };
    let (mut subscriber, _snapshot) = match ws_client::open_subscriber(&job.http, &key, &job.vehicle.id).await
      {
      Ok(opened) => opened,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        let class = refusal::classify("ws_subscribers", &refused.reason);
        stats.record_refusal_class(class);
        drop(permit);
        if refusal::stops(class)
          {
          return;
          }
        if !job.reconnect
          {
          return;
          }
        continue;
        },
      };
    counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
    reconnected = true;
    drop(permit);
    let outcome = loop
      {
      let now = clock.now_ms();
      if now >= job.deadline_ms
        {
        break Outcome::Deadline;
        }
      let wait = Duration::from_millis(job.deadline_ms - now);
      match subscriber.next_update(wait).await
        {
        Ok(Some(params)) =>
          {
          if let Some(version) = params.get("version").and_then(serde_json::Value::as_u64)
            {
            let _ = subscriber.ack(version).await;
            }
          if let Some(marker) = ws_client::marker_of_update(&params)
            {
            record_latency(stats, clock, marker);
            }
          }
        Ok(None) =>
          {
          }
        Err(err) => break Outcome::Lost(err),
        }
      };
    match outcome
      {
      Outcome::Deadline => return,
      Outcome::Lost(reason) =>
        {
        record_lost(stats, clock, &reason);
        if !job.reconnect
          {
          return;
          }
        }
      }
    }
  }

/// One v1 poller: one cookie login, then a status poll every
/// `v1_poll_seconds`, always as its own forwarded client. The cookie is
/// re-logged before it reaches the server's `http.v1_session_seconds`
/// (the scenario's `v1_session_seconds`), so a correct run never sends an
/// expired cookie; a 401 anyway triggers one relogin and retry, counted
/// as `relogins_after_401`. A login refusal is classified: `401` is an
/// authentication refusal and stops the poller; `503` is back-pressure
/// and is retried. A poll error is a lost poll, not the end of the
/// poller: the next poll happens on schedule, and the relogin logic
/// recovers the cookie after a restart.
async fn drive_v1_poller(clock: &Clock, stats: &KindStats, job: &Job, counters: &RunCounters)
  {
  let mut backoff = reconnect_backoff(job);
  let mut first = true;
  let mut reconnected = false;
  loop
    {
    let delay = attempt_delay(job, first, &mut backoff);
    first = false;
    sleep(Duration::from_millis(delay)).await;
    if clock.now_ms() >= job.deadline_ms
      {
      return;
      }
    let dial_ms = clock.now_ms();
    let peer = v1_client::forwarded_for(job.index as u32 % 65_025);
    let mut poller = match v1_client::login(&job.http, &job.account.username, &job.account.password, &peer).await
      {
      Ok(poller) => poller,
      Err(refused) =>
        {
        stats.record_refusal(&refused.reason);
        let class = refusal::classify("v1_pollers", &refused.reason);
        stats.record_refusal_class(class);
        if refusal::stops(class)
          {
          return;
          }
        if !job.reconnect
          {
          return;
          }
        // A later successful login counts as a reconnect.
        reconnected = true;
        continue;
        },
      };
    counters.record(stats, reconnected, (clock.now_ms() - dial_ms).min(u32::MAX as u64) as u32, clock.now_ms());
    let mut next = clock.now_ms();
    loop
      {
      let now = clock.now_ms();
      if now >= job.deadline_ms
        {
        return;
        }
      while next <= now
        {
        next += job.poll_ms;
        }
      sleep(Duration::from_millis((next - now).min(job.deadline_ms - now))).await;
      if clock.now_ms() >= job.deadline_ms
        {
        return;
        }
      match poller.poll_status_fresh(&job.vehicle.id, job.v1_session_seconds).await
        {
        Ok(answer) =>
          {
          if answer.relogged
            {
            stats.record_relogin_after_401();
            }
          stats.record_http(answer.ms, answer.status, clock.now_ms());
          }
        Err(err) =>
          {
          record_lost(stats, clock, &err);
          }
        }
      next += job.poll_ms;
      }
    }
  }

fn record_latency(stats: &KindStats, clock: &Clock, marker: u64)
  {
  let now = clock.now_ms();
  if marker <= now
    {
    stats.record_latency(((now - marker).min(u32::MAX as u64)) as u32, now);
    }
  }

/// One sampler period: resolve the PID (fixed, or re-read from the pid
/// file), sample it, and open a new segment when a new live PID appears.
/// A missing or dead PID is a sample error, counted, never fatal; its
/// samples stay with the previous live segment.
async fn sample_segment(source: &PidSource, clock: &Clock, segments: &Mutex<Vec<Segment>>)
  {
  let pid = match source
    {
    PidSource::Fixed(pid) => Some(*pid),
    PidSource::File(path) => match std::fs::read_to_string(path)
      {
      Ok(text) => text.trim().parse::<u32>().ok(),
      Err(err) =>
        {
        record_error(clock, segments, format!("pid file {}: {err}", path.display()));
        return;
        }
      },
    };
  let Some(pid) = pid
  else
    {
    record_error(clock, segments, "pid file: empty".to_string());
    return;
    };
  let mut sample = sample_once(pid).await;
  sample.t_ms = clock.now_ms();
  let mut segments = segments.lock().expect("samples");
  let live = sample.rss_kb.is_some();
  let last = segments.last_mut();
  match last
    {
    Some(segment) if segment.pid == Some(pid) =>
      {
      segment.samples.push(sample);
      }
    Some(segment) if !live =>
      {
      // A dead or missing PID: an error on the current segment, not a new
      // one.
      segment.samples.push(sample);
      }
    Some(_) | None =>
      {
      segments.push(Segment
        {
        pid: Some(pid),
        samples: vec![sample],
        });
      }
    }
  }

fn record_error(clock: &Clock, segments: &Mutex<Vec<Segment>>, error: String)
  {
  let mut segments = segments.lock().expect("samples");
  let sample = ServerSample
    {
    t_ms: clock.now_ms(),
    pid: None,
    rss_kb: None,
    cpu_percent: None,
    cpu_time_seconds: None,
    fds: None,
    error: Some(error),
    };
  match segments.last_mut()
    {
    Some(segment) => segment.samples.push(sample),
    None =>
      {
      segments.push(Segment
        {
        pid: None,
        samples: vec![sample],
        });
      }
    }
  }

#[derive(Debug, Clone)]
pub struct Segment
  {
  pub pid: Option<u32>,
  pub samples: Vec<ServerSample>,
  }

/// RSS, `%cpu` and cumulative CPU seconds from `ps`, descriptor count
/// from `lsof`. A failure is recorded, never aborts the run.
async fn sample_once(pid: u32) -> ServerSample
  {
  let sample = tokio::task::spawn_blocking(move ||
    {
    match std::process::Command::new("ps").args(["-o", "rss=,%cpu=,time=", "-p", &pid.to_string()]).output()
      {
      Ok(output) if output.status.success() =>
        {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut fields = text.split_whitespace();
        let rss_kb = fields.next().and_then(|field| field.parse().ok());
        let cpu = fields.next().and_then(|field| field.parse().ok());
        let cpu_time = fields.next().and_then(parse_ps_time);
        (rss_kb, cpu, cpu_time, lsof_count(pid), None)
        }
      Ok(output) =>
        {
        let error = format!("ps -p {pid}: {}", String::from_utf8_lossy(&output.stderr).trim());
        (None, None, None, None, Some(error))
        }
      Err(err) => (None, None, None, None, Some(format!("ps -p {pid}: {err}"))),
      }
    }).await.unwrap_or((None, None, None, None, Some("sampler task failed".to_string())));
  let (rss_kb, cpu_percent, cpu_time_seconds, fds, error) = sample;
  ServerSample
    {
    t_ms: 0,
    pid: None,
    rss_kb,
    cpu_percent,
    cpu_time_seconds,
    fds,
    error,
    }
  }

/// `ps -o time=`: cumulative CPU time as `[[hours:]minutes:]seconds`,
/// e.g. `1:02.5` or `3:04:05`. Parsed to seconds.
fn parse_ps_time(text: &str) -> Option<f64>
  {
  let mut seconds = 0.0;
  for part in text.split(':')
    {
    seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
  Some(seconds)
  }

/// Descriptor count: the numeric `f` fields of
/// `lsof -p <pid> -a -d 0-65535 -F f` only (R1-13: the `cwd`, `txt` and
/// `mem` rows are not sockets, and counting every row costs seconds at
/// 10k descriptors).
fn lsof_count(pid: u32) -> Option<u64>
  {
  let output = std::process::Command::new("lsof").args(["-n", "-p", &pid.to_string(), "-a", "-d", "0-65535", "-F", "f"]).output().ok()?;
  if !output.status.success()
    {
    return None;
    }
  fd_count_from_lsof(&String::from_utf8_lossy(&output.stdout))
  }

/// The count of `f<number>` lines in lsof's field output.
fn fd_count_from_lsof(text: &str) -> Option<u64>
  {
  let count = text.lines()
    .filter(|line|
      {
      let mut digits = line.chars();
      digits.next() == Some('f') && line.len() > 1 && digits.all(|digit| digit.is_ascii_digit())
      })
    .count() as u64;
  Some(count)
  }

fn summarize(pid_source: &str, segments: &[Segment], _deadline_ms: u64) -> ServerSummary
  {
  let mut sample_errors = Vec::new();
  let mut total_samples = 0;
  let mut segment_reports = Vec::new();
  let mut raw = Vec::new();
  for segment in segments
    {
    total_samples += segment.samples.len() as u64;
    raw.extend(segment.samples.iter().cloned());
    summarize_segment(segment, &mut segment_reports, &mut sample_errors);
    }
  let last = segment_reports.last().cloned();
  let growth_percent = last.as_ref().and_then(|segment| segment.rss_growth_percent_last_window);
  ServerSummary
    {
    pid_source: pid_source.to_string(),
    samples: total_samples,
    raw,
    sample_errors,
    rss_run_start_kb: last.as_ref().and_then(|segment| segment.rss_run_start_kb),
    rss_peak_kb: last.as_ref().and_then(|segment| segment.rss_peak_kb),
    rss_end_kb: last.as_ref().and_then(|segment| segment.rss_end_kb),
    rss_window_start_kb: last.as_ref().and_then(|segment| segment.rss_window_start_kb),
    rss_window_floor_kb: last.as_ref().and_then(|segment| segment.rss_window_floor_kb),
    rss_window_ceiling_kb: last.as_ref().and_then(|segment| segment.rss_window_ceiling_kb),
    rss_growth_kb_last_window: last.as_ref().and_then(|segment| segment.rss_growth_kb_last_window),
    rss_growth_percent_last_window: growth_percent,
    cpu_percent_avg: last.as_ref().and_then(|segment| segment.cpu_percent_avg),
    cpu_percent_peak: last.as_ref().and_then(|segment| segment.cpu_percent_peak),
    cpu_percent_from_interval: last.as_ref().is_some_and(|segment| segment.cpu_percent_from_interval),
    fds_peak: last.as_ref().and_then(|segment| segment.fds_peak),
    segments: segment_reports,
    }
  }

/// The median RSS of the samples in `[from_ms, to_ms]` (both inclusive).
/// A median, because one 19.5 MB arena step inside the window must not
/// move the figure (R1-2).
fn median_rss(samples: &[&ServerSample], from_ms: u64, to_ms: u64) -> Option<u64>
  {
  let mut values: Vec<u64> = samples.iter()
    .filter(|sample| sample.t_ms >= from_ms && sample.t_ms <= to_ms)
    .filter_map(|sample| sample.rss_kb)
    .collect();
  if values.is_empty()
    {
    return None;
    }
  values.sort_unstable();
  Some(match values.len() % 2
    {
    0 => (values[values.len() / 2 - 1] + values[values.len() / 2]) / 2,
    _ => values[values.len() / 2],
    })
  }

fn mean(values: &[f64]) -> Option<f64>
  {
  if values.is_empty()
    {
    return None;
    }
  Some(values.iter().sum::<f64>() / values.len() as f64)
  }

fn summarize_segment(segment: &Segment, reports: &mut Vec<SegmentSummary>, sample_errors: &mut Vec<String>)
  {
  for sample in &segment.samples
    {
    if let Some(error) = &sample.error
      && sample_errors.len() < 5
      {
      sample_errors.push(error.clone());
      }
    }
  let with_rss: Vec<&ServerSample> = segment.samples.iter().filter(|sample| sample.rss_kb.is_some()).collect();
  let rss_run_start = with_rss.first().and_then(|sample| sample.rss_kb);
  let rss_last = with_rss.last().and_then(|sample| sample.rss_kb);
  let rss_peak = with_rss.iter().filter_map(|sample| sample.rss_kb).max();
  // Interval CPU (R1-13): the difference of the cumulative `ps -o time=`
  // between two samples, divided by the wall interval — not the decayed
  // per-process average of `%cpu`, which stays in the raw samples.
  let mut interval_cpu: Vec<f64> = Vec::new();
  for pair in segment.samples.windows(2)
    {
    let (Some(then), Some(now)) = (pair[0].cpu_time_seconds, pair[1].cpu_time_seconds)
      else
      {
      continue;
      };
    let wall_ms = pair[1].t_ms.saturating_sub(pair[0].t_ms);
    if wall_ms == 0
      {
      continue;
      }
    interval_cpu.push((now - then).max(0.0) * 1000.0 * 100.0 / wall_ms as f64);
    }
  let cpu_percent: Vec<f64> = segment.samples.iter().filter_map(|sample| sample.cpu_percent).collect();
  // Without `ps -o time=` the decayed `%cpu` average is the only
  // figure available; say so in the report.
  let interval_cpu_used = !interval_cpu.is_empty();
  let cpu_values = if interval_cpu_used
    {
    &interval_cpu
    }
  else
    {
    &cpu_percent
    };
  let cpu_avg = mean(cpu_values);
  let cpu_peak = cpu_values.iter().copied().fold(None::<f64>, |peak, value| Some(peak.map_or(value, |seen| seen.max(value))));
  let fds_peak = segment.samples.iter().filter_map(|sample| sample.fds).max();
  // Growth over the last 20 minutes of the segment; over the last two
  // thirds of the segment when it is shorter than that. Both ends are
  // medians over two minutes, never single samples (R1-2), and the base
  // is the window start, never the run's first sample.
  let first_t = segment.samples.first().map(|sample| sample.t_ms).unwrap_or(0);
  let last_t = segment.samples.last().map(|sample| sample.t_ms).unwrap_or(0);
  let span_ms = last_t.saturating_sub(first_t);
  let twenty_minutes_ms = 20 * 60 * 1000;
  let window_start = if span_ms > twenty_minutes_ms
    {
    first_t + (span_ms - twenty_minutes_ms)
    }
  else
    {
    first_t + span_ms / 3
    };
  let base_kb = median_rss(&with_rss, window_start, window_start + 120_000);
  let end_kb = median_rss(&with_rss, last_t.saturating_sub(120_000), last_t);
  let rss_growth = match (base_kb, end_kb)
    {
    (Some(base), Some(end)) => Some(end as i64 - base as i64),
    _ => None,
    };
  let rss_growth_percent = match (rss_growth, base_kb)
    {
    (Some(growth), Some(base)) if base > 0 => Some(growth as f64 * 100.0 / base as f64),
    _ => None,
    };
  // The window's quantisation: where it starts, its floor and ceiling.
  let window_samples: Vec<&ServerSample> = with_rss.iter().copied().filter(|sample| sample.t_ms >= window_start).collect();
  let rss_window_start = window_samples.first().and_then(|sample| sample.rss_kb);
  let rss_window_floor = window_samples.iter().filter_map(|sample| sample.rss_kb).min();
  let rss_window_ceiling = window_samples.iter().filter_map(|sample| sample.rss_kb).max();
  reports.push(SegmentSummary
    {
    pid: segment.pid,
    samples: segment.samples.len() as u64,
    sample_errors: segment.samples.iter().filter(|sample| sample.error.is_some()).count() as u64,
    rss_run_start_kb: rss_run_start,
    rss_peak_kb: rss_peak,
    rss_end_kb: rss_last,
    rss_window_start_kb: rss_window_start,
    rss_window_floor_kb: rss_window_floor,
    rss_window_ceiling_kb: rss_window_ceiling,
    rss_growth_kb_last_window: rss_growth,
    rss_growth_percent_last_window: rss_growth_percent,
    cpu_percent_avg: cpu_avg,
    cpu_percent_peak: cpu_peak,
    cpu_percent_from_interval: interval_cpu_used,
    fds_peak,
    });
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    RunCounters,
    Segment,
    ServerSample,
    fd_count_from_lsof,
    parse_ps_time,
    summarize_segment,
    };
  use crate::stats::
    {
    Buckets,
    KindStats,
    };
  use std::sync::atomic::
    {
    AtomicU64,
    Ordering,
    };

  fn rss_sample(t_ms: u64, rss_kb: Option<u64>) -> ServerSample
    {
    ServerSample
      {
      t_ms,
      pid: None,
      rss_kb,
      cpu_percent: None,
      cpu_time_seconds: None,
      fds: None,
      error: None,
      }
    }

  fn segment(samples: Vec<ServerSample>) -> Segment
    {
    Segment
      {
      pid: Some(1),
      samples,
      }
    }

  fn summarized(segment: &Segment) -> super::SegmentSummary
    {
    let mut reports = Vec::new();
    summarize_segment(segment, &mut reports, &mut Vec::new());
    reports.into_iter().next().expect("one segment report")
    }

  /// R1-2: the growth percent divides by the RSS at the window start
  /// (the median of the window's first two minutes), never by the run's
  /// first sample.
  #[test]
  fn rss_growth_percent_uses_the_window_start_not_the_first_sample()
    {
    // 44 MB at the run start (before the ramp), 699 MB at the window
    // start, 746 MB at the end: 6.7 %, not the 104.6 % the run-start
    // base produced.
    let segment = segment(vec![
      rss_sample(0, Some(45_056)),
      rss_sample(600_000, Some(715_776)),
      rss_sample(1_800_000, Some(763_904)),
      ]);
    let report = summarized(&segment);
    let percent = report.rss_growth_percent_last_window.expect("a percent");
    assert!((percent - 6.7).abs() < 0.1, "6.7 % expected, saw {percent}");
    assert!(percent < 50.0, "the run-start base must not come back: {percent}");
    assert_eq!(report.rss_window_start_kb, Some(715_776));
    assert_eq!(report.rss_run_start_kb, Some(45_056));
    assert_eq!(report.rss_growth_kb_last_window, Some(48_128));
    }

  /// R1-2: both endpoints are medians, so one 19.5 MB arena step inside
  /// a two-minute median window does not move the figure.
  #[test]
  fn rss_growth_ignores_a_single_step_inside_the_median_window()
    {
    let segment = segment(vec![
      rss_sample(0, Some(45_056)),
      rss_sample(600_000, Some(715_776)),
      rss_sample(660_000, Some(735_296)),
      rss_sample(690_000, Some(715_776)),
      rss_sample(1_680_000, Some(763_904)),
      rss_sample(1_740_000, Some(783_360)),
      rss_sample(1_800_000, Some(763_904)),
      ]);
    let report = summarized(&segment);
    let percent = report.rss_growth_percent_last_window.expect("a percent");
    assert!((percent - 6.7).abs() < 0.1, "the steps cancel in the medians, saw {percent}");
    assert_eq!(report.rss_growth_kb_last_window, Some(48_128));
    assert_eq!(report.rss_window_floor_kb, Some(715_776));
    assert_eq!(report.rss_window_ceiling_kb, Some(783_360));
    }

  /// R1-2, negative: no RSS sample inside the window, no growth figure.
  #[test]
  fn rss_growth_percent_is_none_without_samples_in_the_window()
    {
    // A 30 s segment: the window starts at 10 s, and the only RSS
    // sample sits at t = 0, before it; the later sample failed.
    let mut failed = rss_sample(30_000, None);
    failed.error = Some("ps -p 1: no such process".to_string());
    let segment = segment(vec![rss_sample(0, Some(1_000)), failed]);
    let report = summarized(&segment);
    assert!(report.rss_growth_kb_last_window.is_none(), "no sample in the base window");
    assert!(report.rss_growth_percent_last_window.is_none());
    }

  /// R1-13: the cold start counts each client's first establishment
  /// only; a reconnect never advances or re-stamps it.
  #[test]
  fn cold_start_ignores_reconnects()
    {
    let counters = RunCounters
      {
      first_established: AtomicU64::new(0),
      cold_start: AtomicU64::new(u64::MAX),
      buckets: Buckets::new(),
      target_total: 2,
      };
    let stats = KindStats::default();
    counters.record(&stats, false, 1, 100);
    counters.record(&stats, true, 1, 200);
    assert_eq!(counters.cold_start.load(Ordering::Relaxed), u64::MAX, "a reconnect does not count toward the cold start");
    assert_eq!(counters.first_established.load(Ordering::Relaxed), 1);
    counters.record(&stats, false, 1, 300);
    assert_eq!(counters.cold_start.load(Ordering::Relaxed), 300, "the cold start waits for the first establishment of every client");
    assert_eq!(counters.first_established.load(Ordering::Relaxed), 2);
    }

  /// R1-13: the interval CPU is the `ps -o time=` difference between
  /// two samples divided by the wall interval; `%cpu` (a decayed
  /// average) stays a raw sample.
  #[test]
  fn interval_cpu_from_ps_time()
    {
    assert_eq!(parse_ps_time("1:02.5"), Some(62.5), "minutes:seconds.tenths");
    assert_eq!(parse_ps_time("0:03:45"), Some(225.0), "hours:minutes:seconds");
    assert_eq!(parse_ps_time("12"), Some(12.0), "plain seconds");
    assert_eq!(parse_ps_time("no"), None);
    // 10 CPU seconds over 10 s of wall: 100 % interval CPU, whatever the
    // decayed `%cpu` column says.
    let mut first = rss_sample(0, Some(1));
    first.cpu_percent = Some(48.0);
    first.cpu_time_seconds = Some(100.0);
    let mut second = rss_sample(10_000, Some(1));
    second.cpu_percent = Some(48.0);
    second.cpu_time_seconds = Some(110.0);
    let report = summarized(&segment(vec![first, second]));
    let avg = report.cpu_percent_avg.expect("an interval cpu");
    assert!((avg - 100.0).abs() < 0.001, "10 s of cpu over 10 s of wall is 100 %, saw {avg}");
    assert!(report.cpu_percent_from_interval, "the figure is the interval CPU");
    // Without `ps -o time=` the decayed `%cpu` average is the fallback,
    // and the report says so.
    let fallback = segment(vec![
      ServerSample
        {
        cpu_percent: Some(48.0),
        ..rss_sample(0, Some(1))
        },
      ServerSample
        {
        cpu_percent: Some(52.0),
        ..rss_sample(10_000, Some(1))
        },
      ]);
    let report = summarized(&fallback);
    let avg = report.cpu_percent_avg.expect("a %cpu fallback");
    assert!((avg - 50.0).abs() < 0.001, "the %cpu average is the fallback, saw {avg}");
    assert!(!report.cpu_percent_from_interval, "the fallback is marked as not interval CPU");
    }

  /// R1-13: the descriptor count is the numeric `f` fields of lsof's
  /// field output, not every row.
  #[test]
  fn fd_count_counts_numeric_fds_only()
    {
    let text = "p123\nf0\nf1\nf255\nfcwd\nftxt\nfmem\nf\n";
    assert_eq!(fd_count_from_lsof(text), Some(3), "only f<number> lines count");
    assert_eq!(fd_count_from_lsof(""), Some(0));
    }
  }
