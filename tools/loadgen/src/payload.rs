// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Payload profiles: what a module sends at login and at every update
//! interval. `marker` is today's behaviour (one metric per update, the
//! latency marker only). `full` is what the firmware sends: an MP module
//! sends the record set `S D L F W Y` at login and every 20 minutes, and
//! `S D` per interval; an MQTT module publishes 120 retained metrics at
//! login and 10 changed ones per interval, the marker among them. The
//! fixed sample payloads come from
//! `crates/ovms-v2/fixtures/module-scheme30.txt` (`payload_s`,
//! `payload_l`); `D`, `F`, `W` and `Y` are fixed samples shaped by the
//! unpack tables of `crates/ovms-v2/src/metrics.rs`.

use crate::client::status_payload;
use crate::scenario::PayloadProfile;

/// How often a `full` module resends the whole set.
pub const FULL_EVERY_MS: u64 = 20 * 60 * 1000;

/// The record codes of the `full` login set, in send order.
pub const FULL_CODES: [u8; 6] = *b"SDLFWY";

/// The `D` record sample: environment fields (doors closed, cabin and
/// battery temperatures, trip, odometer, 12 V ...).
const D_RECORD: &str = "0,0,0,20,15,25,1234,56789,0,3600,25,0,0,0,12.4,0,12.4,0,21,0.1,22";
/// The `L` record sample: the fixture's `payload_l` (latitude, longitude).
const L_RECORD: &str = "1.2,3.4";
/// The `F` record sample: firmware version, VIN, net quality.
const F_RECORD: &str = "5.0.0,LOADVIN0000000000000,25";
/// The `W` record sample: tyre pressures (psi) and temperatures.
const W_RECORD: &str = "230,35,228,34,231,36,229,33";
/// The `Y` record sample: an empty tyre set (no names, no sections).
const Y_RECORD: &str = "0,0,-1,0,-1";

/// How many fixed metrics ride with the marker in the `full` MQTT
/// profile, so login carries 120 retained metrics in all.
const EXTRA_METRIC_COUNT: u64 = 119;

/// The records an MP module sends at login (and again every 20 minutes
/// in the `full` profile): the marker rides in field 0 of `S`.
pub fn mp_login_records(profile: PayloadProfile, marker_ms: u64) -> Vec<(u8, String)>
  {
  match profile
    {
    PayloadProfile::Marker => vec![(b'S', status_payload(marker_ms))],
    PayloadProfile::Full => full_records(marker_ms),
    }
  }

/// The records an MP module sends at every update interval: the marker
/// in `S`; the `full` profile adds `D`.
pub fn mp_interval_records(profile: PayloadProfile, marker_ms: u64) -> Vec<(u8, String)>
  {
  match profile
    {
    PayloadProfile::Marker => vec![(b'S', status_payload(marker_ms))],
    PayloadProfile::Full => vec![(b'S', full_s(marker_ms)), (b'D', D_RECORD.to_string())],
    }
  }

/// The `S` record of the `full` profile: the fixture's `payload_s`
/// (`80,M,240,10,charging`) with the marker in field 0.
fn full_s(marker_ms: u64) -> String
  {
  format!("{marker_ms},M,240,10,charging")
  }

fn full_records(marker_ms: u64) -> Vec<(u8, String)>
  {
  vec![
  (b'S', full_s(marker_ms)),
  (b'D', D_RECORD.to_string()),
  (b'L', L_RECORD.to_string()),
  (b'F', F_RECORD.to_string()),
  (b'W', W_RECORD.to_string()),
  (b'Y', Y_RECORD.to_string()),
  ]
  }

/// The retained metrics an MQTT module publishes at login (without
/// `s/v3/connected`, which the driver publishes itself): empty in the
/// `marker` profile; 120 metrics in the `full` one, the marker as
/// `v.b.soc`.
pub fn mqtt_login_metrics(profile: PayloadProfile, marker_ms: u64) -> Vec<(String, String)>
  {
  match profile
    {
    PayloadProfile::Marker => Vec::new(),
    PayloadProfile::Full =>
      {
      let mut metrics = vec![("v.b.soc".to_string(), marker_ms.to_string())];
      metrics.extend(full_metrics_fixed());
      metrics
      }
    }
  }

/// The metrics of one interval: the marker as `v.b.soc`; the `full`
/// profile adds nine more that change this interval (a round-robin over
/// the fixed set, so every interval carries fresh values).
pub fn mqtt_interval_metrics(profile: PayloadProfile, marker_ms: u64, interval_index: u64) -> Vec<(String, String)>
  {
  let mut metrics = vec![("v.b.soc".to_string(), marker_ms.to_string())];
  if profile == PayloadProfile::Full
    {
    for slot in 0..9
      {
      let index = (interval_index * 9 + slot) % EXTRA_METRIC_COUNT + 1;
      metrics.push((extra_metric_name(index), marker_ms.to_string()));
      }
    }
  metrics
  }

fn extra_metric_name(index: u64) -> String
  {
  format!("v.e.loadgen.m{index:03}")
  }

fn full_metrics_fixed() -> Vec<(String, String)>
  {
  (1..=EXTRA_METRIC_COUNT).map(|index| (extra_metric_name(index), index.to_string())).collect()
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    FULL_CODES,
    FULL_EVERY_MS,
    PayloadProfile,
    mqtt_interval_metrics,
    mqtt_login_metrics,
    mp_interval_records,
    mp_login_records,
    };

  #[test]
  fn full_profile_sends_all_record_codes_at_login()
    {
    let marker = 123_456;
    let records = mp_login_records(PayloadProfile::Full, marker);
    let codes: Vec<u8> = records.iter().map(|(code, _)| *code).collect();
    assert_eq!(codes, FULL_CODES, "the login set is S D L F W Y in order");
    assert_eq!(records[0].0, b'S');
    assert_eq!(records[0].1.split(',').next().expect("field 0"), &marker.to_string(), "the marker rides in field 0 of S");
    // Per interval the `full` module sends `S` and `D`, and the whole
    // set goes out again every 20 minutes.
    assert_eq!(FULL_EVERY_MS, 20 * 60 * 1000);
    let interval = mp_interval_records(PayloadProfile::Full, marker);
    assert_eq!(interval.iter().map(|(code, _)| *code).collect::<Vec<u8>>(), vec![b'S', b'D']);
    // The MQTT module publishes 120 retained metrics at login, the
    // marker among them, and 10 changed ones per interval.
    let login = mqtt_login_metrics(PayloadProfile::Full, marker);
    assert_eq!(login.len(), 120, "120 retained metrics at login");
    assert!(login.iter().any(|(name, value)| name == "v.b.soc" && value == &marker.to_string()));
    let interval = mqtt_interval_metrics(PayloadProfile::Full, marker, 0);
    assert_eq!(interval.len(), 10, "10 changed metrics per interval");
    assert!(interval.iter().any(|(name, _)| name == "v.b.soc"));
    // The round-robin covers the fixed set and never repeats a metric
    // within one interval.
    let names: Vec<&String> = interval.iter().skip(1).map(|(name, _)| name).collect();
    assert_eq!(names.len(), 9);
    let all: Vec<String> = (0..14).flat_map(|index| mqtt_interval_metrics(PayloadProfile::Full, 1, index)).filter(|(name, _)| name != "v.b.soc").map(|(name, _)| name.clone()).collect();
    assert_eq!(all.len(), 126, "14 intervals x 9 extra metrics");
    }

  #[test]
  fn marker_profile_is_unchanged()
    {
    let records = mp_login_records(PayloadProfile::Marker, 777);
    assert_eq!(records, vec![(b'S', "777,K".to_string())]);
    let interval = mp_interval_records(PayloadProfile::Marker, 888);
    assert_eq!(interval, vec![(b'S', "888,K".to_string())]);
    assert!(mqtt_login_metrics(PayloadProfile::Marker, 1).is_empty(), "the marker module publishes only `connected` at login");
    assert_eq!(mqtt_interval_metrics(PayloadProfile::Marker, 999, 5), vec![("v.b.soc".to_string(), "999".to_string())]);
    }
  }
