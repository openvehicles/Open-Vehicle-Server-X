// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The reconnect waits. `spread` (the default) is the app-like timing:
//! the first wait uniform in `1..=reconnect_first_max_seconds`, then
//! doubling up to 60 s, with ±20 % jitter. `firmware` is the fixed
//! timing of the module firmware, no jitter beyond its 1 s ticker:
//!
//! - MQTT module (`ovms_server_v3.cpp`): 60 s after an unexpected close
//!   (`:263`), 20 s after a connect or timeout failure (`:1175`,
//!   `:1186`, `:1217`), 30 s after CONNACK `0x03` (`:158`); any other
//!   CONNACK stops the client for good (`:164`).
//! - MP module (`ovms_server_v2.cpp`): 60 s on a connect failure or a
//!   close (`:216`, `:1023`), 20 s on the other errors (`:978-1000`).
//!   Both count down with the 1 s ticker (`ovms_server_v2.cpp:2402`).

use rand::
  {
  distributions::Uniform,
  Rng,
  };
use std::time::Duration;

/// Which firmware a reconnecting module imitates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareModule
  {
  Mqtt,
  Mp,
  }

/// Why the last attempt failed; the firmware wait depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareCause
  {
  /// An established session was lost: the unexpected close.
  Close,
  /// The TCP dial or the handshake timed out or was refused.
  ConnectFail,
  /// CONNACK `0x03`: the server is unavailable.
  Unavailable,
  /// Any other retryable failure.
  Other,
  /// CONNACK `0x04`/`0x05`: the firmware stops for good.
  Stop,
  }

pub struct Backoff
  {
  firmware: Option<FirmwareModule>,
  cause: FirmwareCause,
  attempt: u32,
  first_max_secs: u64,
  previous: f64,
  }

impl Backoff
  {
  /// The spread backoff: the first wait uniform in
  /// `1..=first_max_secs`, then doubling up to 60 s, with ±20 % jitter.
  pub fn new(first_max_secs: u64) -> Self
    {
    Backoff
      {
      firmware: None,
      cause: FirmwareCause::Other,
      attempt: 0,
      first_max_secs: first_max_secs.max(1),
      previous: 1.0,
      }
    }

  /// The firmware backoff for one module kind. The cause of the latest
  /// failure arrives through `note` before every `next_delay`.
  pub fn firmware(module: FirmwareModule) -> Self
    {
    Backoff
      {
      firmware: Some(module),
      cause: FirmwareCause::Close,
      attempt: 0,
      first_max_secs: 1,
      previous: 1.0,
      }
    }

  /// Remember why the last attempt failed. A no-op in spread mode.
  pub fn note(&mut self, cause: FirmwareCause)
    {
    self.cause = cause;
    }

  /// The wait before the next attempt. `None` means the firmware would
  /// stop for good (CONNACK `0x04`/`0x05`); spread mode never returns
  /// `None`.
  pub fn next_delay(&mut self) -> Option<Duration>
    {
    let mut rng = rand::thread_rng();
    match self.firmware
      {
      Some(module) =>
        {
        let secs = match self.cause
          {
          FirmwareCause::Stop => return None,
          FirmwareCause::Close => 60,
          FirmwareCause::ConnectFail => match module
            {
            FirmwareModule::Mqtt => 20,
            FirmwareModule::Mp => 60,
            },
          FirmwareCause::Unavailable => match module
            {
            FirmwareModule::Mqtt => 30,
            FirmwareModule::Mp => 20,
            },
          FirmwareCause::Other => 20,
          };
        // The firmware counts down with a 1 s ticker: the wait is the
        // fixed number of seconds plus a uniform phase under 1 s.
        let phase = rng.sample(Uniform::new(0.0, 1.0));
        Some(Duration::from_secs_f64(secs as f64 + phase))
        }
      None =>
        {
        let base = if self.attempt == 0
          {
          rng.sample(Uniform::new(1.0, self.first_max_secs as f64 + 1.0))
          }
        else
          {
          (self.previous * 2.0).min(60.0)
          };
        self.previous = base;
        self.attempt += 1;
        let jittered = base * (0.8 + rng.sample::<f64, _>(Uniform::new(0.0, 0.4)));
        Some(Duration::from_secs_f64(jittered.max(0.05)))
        }
      }
    }
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    Backoff,
    FirmwareCause,
    FirmwareModule,
    };
  use crate::refusal::
    {
    classify,
    stops,
    Class,
    };

  #[test]
  fn firmware_backoff_is_fixed_per_cause()
    {
    // The firmware waits: 60 s after a close, 20 s after a connect or
    // timeout failure (MQTT; MP connect failures wait 60 s), 30 s after
    // CONNACK `0x03`. Fixed, with only the 1 s ticker as a phase.
    let cases = [
    (FirmwareModule::Mqtt, FirmwareCause::Close, 60.0),
    (FirmwareModule::Mqtt, FirmwareCause::ConnectFail, 20.0),
    (FirmwareModule::Mqtt, FirmwareCause::Unavailable, 30.0),
    (FirmwareModule::Mqtt, FirmwareCause::Other, 20.0),
    (FirmwareModule::Mp, FirmwareCause::Close, 60.0),
    (FirmwareModule::Mp, FirmwareCause::ConnectFail, 60.0),
    (FirmwareModule::Mp, FirmwareCause::Other, 20.0),
    ];
    for (module, cause, secs) in cases
      {
      let mut backoff = Backoff::firmware(module);
      for _ in 0..200
        {
        backoff.note(cause);
        let delay = backoff.next_delay().expect("a delay").as_secs_f64();
        assert!((secs..secs + 1.0).contains(&delay), "{module:?} {cause:?}: {delay} not in [{secs}, {})", secs + 1.0);
        }
      }
    }

  #[test]
  fn firmware_backoff_stops_on_0x04_and_0x05()
    {
    // CONNACK `0x04`/`0x05` arrive as an authentication refusal, and the
    // client stops before the backoff ever fires, as the firmware does.
    for reason in ["connack BadUserNamePassword", "connack NotAuthorized"]
      {
      let class = classify("mqtt_modules", reason);
      assert_eq!(class, Class::Auth, "{reason}");
      assert!(stops(class), "{reason} must stop the client");
      }
    // The backoff itself refuses to schedule one, should it ever be
    // asked.
    let mut backoff = Backoff::firmware(FirmwareModule::Mqtt);
    backoff.note(FirmwareCause::Stop);
    assert!(backoff.next_delay().is_none(), "a Stop cause schedules no retry");
    }

  #[test]
  fn spread_backoff_is_unchanged()
    {
    // The first wait is uniform in `1..=first_max`, jittered ±20 %.
    for _ in 0..200
      {
      let delay = Backoff::new(10).next_delay().expect("a delay").as_secs_f64();
      assert!(delay >= 0.8, "the first wait is at least 0.8 s, saw {delay}");
      assert!(delay < 1.2 * 11.0, "the first wait is under 1.2 x (max + 1) s, saw {delay}");
      }
    // Then doubling up to the 60 s cap, still ±20 %.
    let mut backoff = Backoff::new(10);
    for _ in 0..10
      {
      backoff.next_delay();
      }
    for _ in 0..50
      {
      let delay = backoff.next_delay().expect("spread never stops").as_secs_f64();
      assert!((48.0..72.0).contains(&delay), "the capped wait is 60 s ± 20 %, saw {delay}");
      }
    }
  }
