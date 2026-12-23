// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Run outputs: `<out>/<name>-<UTC stamp>.json` and `.md`. Numbers only —
//! no credential ever reaches either file.

use crate::run::RunReport;
use std::path::
  {
  Path,
  PathBuf,
  };

pub fn version() -> String
  {
  env!("OVMS_LOADGEN_VERSION").to_string()
  }

pub fn write(out_dir: &Path, report: &RunReport) -> Result<(PathBuf, PathBuf), String>
  {
  write_blocking(out_dir, report)
  }

fn write_blocking(out_dir: &Path, report: &RunReport) -> Result<(PathBuf, PathBuf), String>
  {
  std::fs::create_dir_all(out_dir).map_err(|err| format!("create {}: {err}", out_dir.display()))?;
  let base = out_dir.join(format!("{}-{}", report.name, report.started_at));
  let json_path = PathBuf::from(format!("{}.json", base.display()));
  let json = serde_json::to_string_pretty(report).map_err(|err| err.to_string())?;
  std::fs::write(&json_path, json).map_err(|err| format!("write {}: {err}", json_path.display()))?;
  let md_path = PathBuf::from(format!("{}.md", base.display()));
  std::fs::write(&md_path, markdown(report)).map_err(|err| format!("write {}: {err}", md_path.display()))?;
  Ok((json_path, md_path))
  }

fn markdown(report: &RunReport) -> String
  {
  let mut text = String::new();
  text.push_str(&format!("# loadgen run: {}\n\n", report.name));
  text.push_str(&format!(
    "started {} UTC, loadgen {}, duration {} s, ramp {}/s, max inflight {}, update every {} s, payloads {:?}, reconnect {:?}, latency marker metric `{}`\n\n",
    report.started_at,
    report.loadgen_version,
    report.duration_seconds,
    report.ramp_per_second,
    report.max_inflight_connects,
    report.update_interval_seconds,
    report.scenario.payload_profile,
    report.scenario.reconnect_mode,
    report.latency_marker_metric,
    ));
  // R1-13: the connection total names the pollers, which hold a socket
  // only during a request.
  let v1_pollers = report.kinds.iter().find(|kind| kind.kind == "v1_pollers").map(|kind| u64::from(kind.target)).unwrap_or(0);
  if v1_pollers > 0
    {
    text.push_str(&format!("connections: {} persistent + {} pollers ({} total)\n\n", report.cold_start.target - v1_pollers, v1_pollers, report.cold_start.target));
    }
  match report.cold_start.ms
    {
    Some(ms) =>
      {
      // R1-13: a cold start at the ramp's length is the ramp, not a
      // server limit.
      let ramp_ms = report.cold_start.target * 1000 / u64::from(report.ramp_per_second.max(1));
      let bound = if ramp_ms > 0 && ms <= ramp_ms + ramp_ms / 4
        {
        format!(" (ramp-bound: {} clients at {}/s is {} ms of ramp)", report.cold_start.target, report.ramp_per_second, ramp_ms)
        }
      else
        {
        String::new()
        };
      text.push_str(&format!("cold start: {} ms (all {} established){bound}\n\n", ms, report.cold_start.target));
      }
    None => text.push_str(&format!("cold start: not reached (established {}/{} of target)\n\n", report.cold_start.established, report.cold_start.target)),
    }
  text.push_str("| kind | target | established | refused | disconnects | connect p99 ms | lat p50/p99 ms | steady p50/p99 ms |\n");
  text.push_str("| :-- | --: | --: | --: | --: | --: | --: | --: |\n");
  for kind in &report.kinds
    {
    text.push_str(&format!(
      "| {} | {} | {} | {} | {} | {} | {}/{} | {}/{} |\n",
      kind.kind,
      kind.target,
      kind.snapshot.established,
      kind.snapshot.refusals,
      kind.snapshot.disconnects,
      opt_ms(&kind.snapshot.connect_ms.p99),
      opt_ms(&kind.snapshot.latency_ms.p50),
      opt_ms(&kind.snapshot.latency_ms.p99),
      opt_ms(&kind.snapshot.steady_ms.p50),
      opt_ms(&kind.snapshot.steady_ms.p99),
      ));
    }
  for kind in &report.kinds
    {
    if kind.snapshot.http_status.is_empty()
      {
      continue;
      }
    let statuses: Vec<String> = kind.snapshot.http_status.iter().map(|row| format!("{}:{}", row.status, row.count)).collect();
    text.push_str(&format!(
      "\n{}: responses {}, 429 {}, relogins after 401 {}, statuses {}\n",
      kind.kind,
      kind.snapshot.latency_samples,
      kind.snapshot.status_count(429),
      kind.snapshot.relogins_after_401,
      statuses.join(" "),
      ));
    }
  let storm = &report.storm;
  if storm.detected
    {
    let when = |stamp: Option<u64>|
      {
      match (storm.start_ms, stamp)
        {
        (Some(start), Some(at)) => format!("{} ms after the drop", at.saturating_sub(start)),
        _ => format!("not reached in {} ms", report.duration_seconds * 1000 - storm.start_ms.unwrap_or(0)),
        }
      };
    text.push_str(&format!(
      "\nstorm: drop detected at {} ms, pre-storm {} sessions (session kinds; v1 pollers excluded); 95 % re-established {} ; 100 % {} ; 0x03/unavailable answers {}, pre-auth refusals {}\n",
      storm.start_ms.unwrap_or(0),
      storm.pre_total,
      when(storm.t95_ms),
      when(storm.t100_ms),
      storm.refused_unavailable_total,
      storm.pre_auth_refusals_total,
      ));
    if let Some(another) = storm.another_at_ms
      {
      text.push_str(&format!("another storm at {} ms\n", another));
      }
    text.push_str("\n| storm kind | pre | 95 % ms | 100 % ms | unavailable | mp closed | auth refused |\n");
    text.push_str("| :-- | --: | --: | --: | --: | --: | --: |\n");
    for kind in &report.kinds
      {
      let watched = storm.kinds.iter().find(|row| row.kind == kind.kind);
      let snapshot = &kind.snapshot;
      let counter = |pick: fn(&crate::stats::KindSnapshot) -> u64| pick(snapshot);
      if kind.target == 0
        {
        // A kind that was never connected has nothing to recover.
        text.push_str(&format!("| {} | n/a | n/a | n/a | {} | {} | {} |\n", kind.kind, counter(|snapshot| snapshot.refused_unavailable), counter(|snapshot| snapshot.refused_mp_closed), counter(|snapshot| snapshot.auth_refused)));
        continue;
        }
      let Some(watched) = watched
      else
        {
        // Not watched by the storm monitor (v1 pollers have no
        // persistent session); their figures are the poll errors below.
        text.push_str(&format!("| {} | n/a | n/a | n/a | {} | {} | {} |\n", kind.kind, counter(|snapshot| snapshot.refused_unavailable), counter(|snapshot| snapshot.refused_mp_closed), counter(|snapshot| snapshot.auth_refused)));
        continue;
        };
      text.push_str(&format!(
        "| {} | {} | {} | {} | {} | {} | {} |\n",
        kind.kind,
        watched.pre,
        match watched.t95_ms
          {
          Some(at) => (at - storm.start_ms.unwrap_or(0)).to_string(),
          None => "not reached".to_string(),
          },
        match watched.t100_ms
          {
          Some(at) => (at - storm.start_ms.unwrap_or(0)).to_string(),
          None => "not reached".to_string(),
          },
        counter(|snapshot| snapshot.refused_unavailable),
        counter(|snapshot| snapshot.refused_mp_closed),
        counter(|snapshot| snapshot.auth_refused),
        ));
      }
    if let Some(v1) = report.kinds.iter().find(|row| row.kind == "v1_pollers")
      && v1.target > 0
      {
      let errors = v1.snapshot.status_count(401) + v1.snapshot.disconnects;
      text.push_str(&format!(
        "\nv1 pollers (no persistent session, outside the storm figures): polls {}, poll errors {}, relogins after 401 {}\n",
        v1.snapshot.latency_samples,
        errors,
        v1.snapshot.relogins_after_401,
        ));
      }
    text.push_str(&format!("\n{}\n", acceptance(report)));
    }
  let server = &report.server;
  let pid = server.pid_source.clone();
  let cpu_source = if server.cpu_percent_from_interval
    {
    "interval CPU (ps -o time= difference per interval)"
    }
  else
    {
    "%cpu (decayed process average)"
    };
  text.push_str(&format!(
    "\nserver ({}): rss {} run start, {} peak, {} end, window start {} (floor {}, ceiling {}), {} ({}) over the last window; cpu avg {}, peak {} ({}); fds peak {}; samples {}, errors {:?}\n",
    pid,
    opt_kb(server.rss_run_start_kb),
    opt_kb(server.rss_peak_kb),
    opt_kb(server.rss_end_kb),
    opt_kb(server.rss_window_start_kb),
    opt_kb(server.rss_window_floor_kb),
    opt_kb(server.rss_window_ceiling_kb),
    match server.rss_growth_kb_last_window
      {
      Some(growth) => format!("{growth:+} KB"),
      None => "n/a".to_string(),
      },
    match server.rss_growth_percent_last_window
      {
      Some(percent) => format!("{percent:+.1} %"),
      None => "n/a".to_string(),
      },
    match server.cpu_percent_avg
      {
      Some(cpu) => format!("{cpu:.1}%"),
      None => "n/a".to_string(),
      },
    match server.cpu_percent_peak
      {
      Some(cpu) => format!("{cpu:.1}%"),
      None => "n/a".to_string(),
      },
    cpu_source,
    match server.fds_peak
      {
      Some(fds) => fds.to_string(),
      None => "n/a".to_string(),
      },
    server.samples,
    server.sample_errors,
    ));
  if server.segments.len() > 1
    {
    let parts: Vec<String> = server.segments.iter().map(|segment|
      {
      format!("pid {} ({} samples, {} errors)", segment.pid.map(|pid| pid.to_string()).unwrap_or_else(|| "?".to_string()), segment.samples, segment.sample_errors)
      }).collect();
    text.push_str(&format!("server segments: {}\n", parts.join(", ")));
    }
  for kind in &report.kinds
    {
    if !kind.snapshot.refusal_reasons.is_empty()
      {
      text.push_str(&format!("\n{} refusal reasons: {:?}\n", kind.kind, kind.snapshot.refusal_reasons));
      }
    if !kind.snapshot.disconnect_reasons.is_empty()
      {
      let first = match kind.snapshot.first_disconnect_ms
        {
        Some(ms) => format!(" (first at {} ms since run start)", ms),
        None => String::new(),
        };
      text.push_str(&format!("\n{} disconnect reasons{}: {:?}\n", kind.kind, first, kind.snapshot.disconnect_reasons));
      }
    }
  text
  }

fn opt_ms(value: &Option<u32>) -> String
  {
  value.map(|value| value.to_string()).unwrap_or_else(|| "n/a".to_string())
  }

/// Acceptance 3's two criteria on one line: at least 95 % of the
/// pre-storm sessions re-established within 120 s, and zero
/// authentication refusals to devices.
pub fn acceptance(report: &RunReport) -> String
  {
  let storm = &report.storm;
  let total_auth: u64 = report.kinds.iter().map(|row| row.snapshot.auth_refused).sum();
  let t95_ok = match (storm.start_ms, storm.t95_ms)
    {
    (Some(start), Some(at)) => at.saturating_sub(start) <= 120_000,
    _ => false,
    };
  let t95_text = match (storm.start_ms, storm.t95_ms)
    {
    (Some(start), Some(at)) => format!("95 % in {} ms", at.saturating_sub(start)),
    _ => "95 % not reached".to_string(),
    };
  let verdict = if total_auth == 0 && t95_ok
    {
    "PASS"
    }
  else
    {
    "FAIL"
    };
  format!("acceptance 3: {} ({}, auth_refused {})", verdict, t95_text, total_auth)
  }

fn opt_kb(value: Option<u64>) -> String
  {
  value.map(|value| format!("{} KB", value)).unwrap_or_else(|| "n/a".to_string())
  }
