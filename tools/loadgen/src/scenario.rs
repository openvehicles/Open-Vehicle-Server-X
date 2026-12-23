// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Scenario files: TOML, one per load shape.

use serde::
  {
  Deserialize,
  Serialize,
  };
use std::path::Path;

fn default_ramp() -> u32
  {
  200
  }

fn default_inflight() -> u32
  {
  256
  }

fn default_update() -> u64
  {
  10
  }

fn default_vehicles_per_user() -> u32
  {
  5
  }

fn default_concurrency() -> u32
  {
  16
  }

fn default_logins_per_minute() -> u32
  {
  9
  }

fn default_poll_seconds() -> u64
  {
  10
  }

fn default_v1_session_seconds() -> u64
  {
  300
  }

fn default_app_ping_seconds() -> u64
  {
  300
  }

fn default_reconnect_first_max() -> u64
  {
  10
  }

fn default_mqtt_keepalive() -> u64
  {
  1740
  }

/// What a module sends: `marker` is today's behaviour (one metric per
/// update, the latency marker only); `full` is what the firmware sends
/// (`S D L F W Y` at login and every 20 minutes, `S D` per interval;
/// the MQTT module's 120 retained metrics at login, 10 changed ones per
/// interval).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PayloadProfile
  {
  #[default]
  Marker,
  Full,
  }

/// How a module reconnects: `spread` is today's app-like jitter, the
/// firmware's fixed waits (60/20/30 s, phase under 1 s) with
/// `firmware`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReconnectMode
  {
  #[default]
  Spread,
  Firmware,
  }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario
  {
  pub name: String,
  pub mp: String,
  #[serde(default)]
  pub mqtt: String,
  pub http: String,
  pub initial_admin_password_file: String,
  #[serde(default)]
  pub mp_modules: u32,
  #[serde(default)]
  pub mp_apps: u32,
  #[serde(default)]
  pub mqtt_modules: u32,
  #[serde(default)]
  pub mqtt_apps: u32,
  #[serde(default)]
  pub ws_subscribers: u32,
  #[serde(default)]
  pub v1_pollers: u32,
  #[serde(default = "default_ramp")]
  pub ramp_per_second: u32,
  #[serde(default = "default_inflight")]
  pub max_inflight_connects: u32,
  #[serde(default = "default_update")]
  pub update_interval_seconds: u64,
  pub duration_seconds: u64,
  #[serde(default = "default_vehicles_per_user")]
  pub vehicles_per_user: u32,
  #[serde(default = "default_concurrency")]
  pub setup_concurrency: u32,
  /// Login attempts `setup` may make per minute. The default 9 stays under
  /// the server's default login throttle (SPEC section 14); a load server
  /// that raised `login_per_minute` can afford more, which is what the
  /// shipped scenarios set.
  #[serde(default = "default_logins_per_minute")]
  pub setup_logins_per_minute: u32,
  /// Seconds between two status polls of one v1 poller.
  #[serde(default = "default_poll_seconds")]
  pub v1_poll_seconds: u64,
  /// The v1 cookie lifetime the server is configured with
  /// (`http.v1_session_seconds`, default 300, SPEC section 8.3). A poller
  /// logs in again before its cookie is this old.
  #[serde(default = "default_v1_session_seconds")]
  pub v1_session_seconds: u64,
  /// Seconds between two `A` pings of an MP app, which keep the session
  /// under the app idle timeout (SPEC section 8.1, 1200 s by default).
  /// `0` means pings off: the app only receives, and the server closes it
  /// at the idle timeout.
  #[serde(default = "default_app_ping_seconds")]
  pub app_ping_seconds: u64,
  /// Reconnect like the firmware after an unexpected disconnect or a
  /// failed connect. `false` keeps the A2 behaviour: one attempt, then
  /// the client is done.
  #[serde(default)]
  pub reconnect: bool,
  /// The first reconnect wait is uniform in `1..=this` seconds; later
  /// waits double up to 60 s, with ±20 % jitter.
  #[serde(default = "default_reconnect_first_max")]
  pub reconnect_first_max_seconds: u64,
  /// How a module reconnects: `spread` (the default, app-like jitter)
  /// or `firmware` (the fixed 60/20/30 s waits of the module firmware;
  /// apps, WS subscribers and v1 pollers keep the spread timing).
  #[serde(default)]
  pub reconnect_mode: ReconnectMode,
  /// What the modules send: `marker` (the default, one metric per
  /// update) or `full` (the record set and the 120 retained metrics of
  /// the firmware).
  #[serde(default)]
  pub payload_profile: PayloadProfile,
  /// The MQTT keepalive in seconds; the firmware's
  /// `updatetime.keepalive` is 29 minutes. The server refuses a
  /// keepalive under 30 s.
  #[serde(default = "default_mqtt_keepalive")]
  pub mqtt_keepalive_seconds: u64,
  /// When set, every MP module also sends one `H` history record
  /// (`H<type>,<recordnumber>,<lifetime>,<data>`,
  /// `docs/api/mp-v2.asyncapi.yaml` `historyH`) every this many seconds.
  /// `0` = off.
  #[serde(default)]
  pub history_interval_seconds: u64,
  }

impl Scenario
  {
  pub fn load(path: &Path) -> Result<Self, String>
    {
    let text = std::fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    toml::from_str(&text).map_err(|err| format!("parse {}: {err}", path.display()))
    }

  /// Structural checks that hold for both subcommands.
  pub fn validate(&self) -> Result<(), String>
    {
    if self.name.trim().is_empty()
      {
      return Err("scenario key name must not be empty".to_string());
      }
    if self.mp.trim().is_empty()
      {
      return Err("scenario key mp must be an address like 127.0.0.1:6867".to_string());
      }
    if self.http.trim().is_empty()
      {
      return Err("scenario key http must be an address like 127.0.0.1:18688".to_string());
      }
    if self.initial_admin_password_file.trim().is_empty()
      {
      return Err("scenario key initial_admin_password_file must point at the server's <data_dir>/initial-admin-password".to_string());
      }
    if self.ramp_per_second == 0
      {
      return Err("scenario key ramp_per_second must be at least 1".to_string());
      }
    if self.max_inflight_connects == 0 || self.max_inflight_connects > 500
      {
      return Err("scenario key max_inflight_connects must be between 1 and 500: keep it below the pre-authentication cap of 512 per listener (SPEC section 14)".to_string());
      }
    if self.update_interval_seconds == 0
      {
      return Err("scenario key update_interval_seconds must be at least 1".to_string());
      }
    if self.vehicles_per_user == 0
      {
      return Err("scenario key vehicles_per_user must be at least 1".to_string());
      }
    if self.setup_concurrency == 0
      {
      return Err("scenario key setup_concurrency must be at least 1".to_string());
      }
    if self.setup_logins_per_minute == 0
      {
      return Err("scenario key setup_logins_per_minute must be at least 1".to_string());
      }
    if self.v1_poll_seconds == 0
      {
      return Err("scenario key v1_poll_seconds must be at least 1".to_string());
      }
    if self.v1_session_seconds == 0
      {
      return Err("scenario key v1_session_seconds must be at least 1: it must match the server's http.v1_session_seconds".to_string());
      }
    if self.reconnect_first_max_seconds == 0
      {
      return Err("scenario key reconnect_first_max_seconds must be at least 1".to_string());
      }
    if self.mqtt_keepalive_seconds < 30
      {
      return Err("scenario key mqtt_keepalive_seconds must be at least 30: the server refuses a smaller keepalive".to_string());
      }
    Ok(())
    }

  /// Checks that only `run` needs. `setup` runs with no clients at all.
  pub fn validate_run(&self) -> Result<(), String>
    {
    if self.duration_seconds == 0
      {
      return Err("scenario key duration_seconds must be at least 1".to_string());
      }
    if self.client_total() == 0
      {
      return Err("the scenario has no clients: set one of mp_modules, mp_apps, mqtt_modules, mqtt_apps, ws_subscribers, v1_pollers".to_string());
      }
    if self.mp_apps > 0 && self.mp_modules == 0
      {
      return Err("mp_apps > 0 needs mp_modules > 0: every MP app logs in to an MP module vehicle".to_string());
      }
    if (self.mqtt_apps + self.ws_subscribers + self.v1_pollers) > 0 && self.vehicle_count() == 0
      {
      return Err("mqtt_apps, ws_subscribers and v1_pollers need at least one vehicle: set mp_modules or mqtt_modules".to_string());
      }
    Ok(())
    }

  pub fn client_total(&self) -> u32
    {
    self.mp_modules + self.mp_apps + self.mqtt_modules + self.mqtt_apps + self.ws_subscribers + self.v1_pollers
    }

  /// The vehicles: first the MP modules', then the MQTT modules', so the
  /// two uplink kinds never share a vehicle.
  pub fn vehicle_count(&self) -> u32
    {
    self.mp_modules + self.mqtt_modules
    }

  /// The users that own the vehicles, `vehicles_per_user` vehicles each.
  pub fn user_count(&self) -> u32
    {
    let vehicles = self.vehicle_count();
    if vehicles == 0
      {
      return 0;
      }
    vehicles.div_ceil(self.vehicles_per_user)
    }
  }

/// `user name`, `vehicle id` for the given indexes. Both shapes pass
/// `username_ok` / `vehicle_id_ok` (`^[A-Za-z0-9._-]{1,64|32}$`).
pub fn user_name(index: u32) -> String
  {
  format!("load-u{index:04}")
  }

pub fn vehicle_name(index: u32) -> String
  {
  format!("load-v{index:04}")
  }

#[cfg(test)]
mod shipped
  {
  use super::
    {
    PayloadProfile,
    ReconnectMode,
    Scenario,
    };

  /// Every shipped scenario parses, validates, and is runnable as written.
  #[test]
  fn shipped_scenarios_parse_and_validate()
    {
    let names = ["smoke-100", "mp-1k", "ci-500", "mixed-1k", "mixed-5k", "mixed-10k", "soak-10k", "soak-mariadb-10k", "storm-10k", "storm-1k", "storm-1k-fw", "storm-10k-fw", "mixed-10k-full", "soak-10k-full", "soak-mariadb-10k-full"];
    for name in names
      {
      let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios").join(format!("{name}.toml"));
      let scenario = Scenario::load(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
      scenario.validate().unwrap_or_else(|err| panic!("{name}: {err}"));
      scenario.validate_run().unwrap_or_else(|err| panic!("{name}: {err}"));
      }
    // The firmware and full scenarios carry the new keys.
    let firmware = Scenario::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios").join("storm-10k-fw.toml")).unwrap();
    assert_eq!(firmware.reconnect_mode, ReconnectMode::Firmware);
    let full = Scenario::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scenarios").join("mixed-10k-full.toml")).unwrap();
    assert_eq!(full.payload_profile, PayloadProfile::Full);
    }

  /// The keepalive default is the firmware's 29 minutes; a scenario may
  /// override it.
  #[test]
  fn mqtt_keepalive_from_scenario_default_1740()
    {
    let minimal = "
name = 'keepalive'
mp = '127.0.0.1:16867'
mqtt = '127.0.0.1:11883'
http = '127.0.0.1:18688'
initial_admin_password_file = './data/initial-admin-password'
mp_modules = 1
duration_seconds = 1
";
    let scenario: Scenario = toml::from_str(minimal).expect("minimal scenario");
    assert_eq!(scenario.mqtt_keepalive_seconds, 1740, "the default is the firmware's 29 minutes");
    assert_eq!(scenario.payload_profile, PayloadProfile::Marker, "the default payload profile is marker");
    assert_eq!(scenario.reconnect_mode, ReconnectMode::Spread, "the default reconnect mode is spread");
    let overridden = format!("{minimal}mqtt_keepalive_seconds = 60\n");
    let scenario: Scenario = toml::from_str(&overridden).expect("overridden scenario");
    assert_eq!(scenario.mqtt_keepalive_seconds, 60);
    let too_small = format!("{minimal}mqtt_keepalive_seconds = 10\n");
    let scenario: Scenario = toml::from_str(&too_small).expect("parses");
    assert!(scenario.validate().is_err(), "the server refuses a keepalive under 30 s");
    }
  }
