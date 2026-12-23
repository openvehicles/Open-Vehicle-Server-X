// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A UTC wall-clock stamp without a calendar dependency.

use std::time::
  {
  SystemTime,
  UNIX_EPOCH,
  };

/// `yyyymmddThhmmss`, UTC. Howard Hinnant's civil-from-days.
pub fn utc_stamp() -> String
  {
  let (year, month, day, hour, minute, second) = parts(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
  format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}")
  }

pub fn parts(secs: u64) -> (i64, u32, u32, u32, u32, u32)
  {
  let days = (secs / 86_400) as i64;
  let rem = (secs % 86_400) as u32;
  let (year, month, day) = civil_from_days(days);
  (year, month, day, rem / 3_600, (rem % 3_600) / 60, rem % 60)
  }

fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = if z >= 0
    {
    z
    }
  else
    {
    z - 146_096
    } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
  let m = if mp < 10
    {
    mp + 3
    }
  else
    {
    mp - 9
    } as u32;
  (if m <= 2
    {
    y + 1
    }
  else
    {
    y
    }, m, d)
  }
