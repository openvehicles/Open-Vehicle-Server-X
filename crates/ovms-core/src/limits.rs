// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Hot-reloadable copies of the SPEC §7.1 and §14 numbers the core enforces.
//! Callers pass the current value into each operation. Nothing is cached past that call.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreLimits
  {
  pub metrics_per_vehicle: u64,
  /// SPEC §8.6: stored module summaries kept per vehicle, 1 to 100.
  pub module_summaries_per_vehicle: u64,
  pub live_entries_total: u64,
  pub retained_topics_per_user: u64,
  pub retained_bytes_per_user: u64,
  pub retained_payload_bytes: usize,
  pub retained_per_subscribe: usize,
  pub forget_after: Duration,
  pub command_timeout: Duration,
  pub commands_per_minute_per_vehicle: u32,
  pub commands_per_minute_per_principal: u32,
  /// SPEC §16: the commands a minute of the demo car, whose users are all one
  /// principal. `0`: no demo car runs, and `DEMO` is a vehicle like any other.
  pub demo_commands_per_minute: u32,
  /// SPEC §33.4: how long a `client_ref` of `vehicle.commands.create` is
  /// held for a safe retry, in minutes. `0` accepts the member and ignores
  /// it. Read live on each use, so a reload applies at once.
  pub command_ref_minutes: u32,
  /// SPEC §33.4: the live references one user holds at most; a new
  /// reference over the cap is refused with `429` and `Retry-After`, and a
  /// held reference is never dropped. `0` means no cap. Read live on each
  /// use, so a reload applies at once.
  pub command_refs_per_user: u64,
  pub vehicles_per_user: u64,
  pub push_queue: usize,
  /// SPEC §14: `vehicle.notify.send` per minute per vehicle.
  pub notification_sends_per_minute_per_vehicle: u32,
  /// SPEC §7.5, §14: the history record lifetime clamp, in days. `0` means no clamp.
  pub history_max_lifetime_days: u32,
  /// SPEC §7.5, §12, §26.14: the lifetime of the `*-Log-Notification`
  /// records, in days. `0` turns the writing off. Read at use time, so a
  /// reload applies to the next notification.
  pub notification_days: u32,
  /// SPEC §7.5, §14: rows per vehicle in the history store; the sweep deletes
  /// the oldest rows over this. `0` means no cap.
  pub history_max_rows_per_vehicle: u64,
  /// Round A15, SPEC §7.5, §14: the `H` write queue holds this many
  /// records. Read once at startup when the queue is created; a reload
  /// cannot resize a live queue.
  pub history_queue: usize,
  /// SEC0-5, SPEC §7.5: the byte budget of the same queue: the records
  /// waiting in it may not hold more bytes together than this; a record
  /// that would pass the budget is dropped and counted the same way as one
  /// a full queue cannot take. `0` means no byte limit. Read once at
  /// startup, with the queue.
  pub history_queue_bytes: usize,
  /// SPEC §7.5, decision D25: at most this many records of one vehicle wait
  /// in the queue at once. A record over its vehicle's share is dropped and
  /// counted, so one flooding module cannot fill the queue for the others.
  /// Read once at startup, like the queue. `0` means no per-vehicle share.
  pub history_queue_per_vehicle: usize,
  }

/// SPEC §7.5, §14: a record lifetime in seconds is clamped to `days` days.
/// `0` means no clamp. The MP `H`/`h` path, the MQTT aged path and
/// `import-perl` (`--history`, §18) share this rule.
pub fn clamp_history_lifetime_days(days: u32, lifetime_seconds: i64) -> i64
  {
  if days == 0
    {
    return lifetime_seconds;
    }
  lifetime_seconds.min(i64::from(days) * 86_400)
  }

impl Default for CoreLimits
  {
  /// The SPEC §7.1 and §14 defaults, as the comments on the fields name them.
  fn default() -> Self
    {
    Self
      {
      metrics_per_vehicle: 2048,
      module_summaries_per_vehicle: 5,
      live_entries_total: 5_000_000,
      retained_topics_per_user: 10_000,
      retained_bytes_per_user: 8 * 1024 * 1024,
      retained_payload_bytes: 16 * 1024,
      retained_per_subscribe: 5_000,
      forget_after: Duration::from_secs(7 * 24 * 60 * 60),
      command_timeout: Duration::from_secs(30),
      commands_per_minute_per_vehicle: 30,
      commands_per_minute_per_principal: 30,
      demo_commands_per_minute: 0,
      command_ref_minutes: 10,
      // SPEC §33.4: the default of `[limits] command_refs_per_user`.
      command_refs_per_user: 512,
      // SPEC §7.1 (reversed 2026-12-17, section 25 decision 18): Perl had
      // no limit, so the default is no limit; `0` means unlimited.
      vehicles_per_user: 0,
      push_queue: 10_000,
      notification_sends_per_minute_per_vehicle: 20,
      history_max_lifetime_days: 365,
      notification_days: 30,
      history_max_rows_per_vehicle: 1_000_000,
      history_queue: crate::handle::HISTORY_QUEUE,
      history_queue_bytes: crate::handle::HISTORY_QUEUE_BYTES,
      history_queue_per_vehicle: crate::handle::HISTORY_PER_VEHICLE,
      }
    }
  }

/// Which configured limit refused the write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveLimit
  {
  MetricsPerVehicle,
  LiveEntriesTotal,
  RetainedTopicsPerUser,
  RetainedBytesPerUser,
  RetainedPayload,
  /// SPEC §14: `notification_sends_per_minute_per_vehicle`.
  NotificationsPerVehicle,
  }
