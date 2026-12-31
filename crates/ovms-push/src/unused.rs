// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The unused-registration job (SPEC §33.13): a registration the app no
//! longer renews is reminded once and, the gap later, removed. It runs in
//! the hourly retention sweep, in two steps: the removal first, then the reminders,
//! so a row that is reminded in a run is never removed in the same run.
//!
//! The decision is [`ovms_store::unused_registration_decision`], one pure
//! function over the row, the config and the time; the store's removal
//! `DELETE` carries the same conditions in SQL. The reminders go through
//! the one shared paced sender of the admin broadcast (§33.12) and reach
//! the phone whatever the registration's `types` list says: the reminder
//! is about the registration itself, not a notification of the vehicle.

use std::collections::HashMap;

use ovms_store::
  {
  StoreError,
  UnusedDecision,
  UnusedLimits,
  UnusedRegistration,
  DAY_MS,
  unix_ms,
  unused_registration_decision,
  };

use crate::broadcast::
  {
  BroadcastKind,
  Phone,
  delivery_of,
  };
use crate::queue::Push;
use crate::send::SendResult;

/// The result of one pass of the job (SPEC §33.13): the phones the run
/// sends a reminder to and the registrations it removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UnusedSweep
  {
  pub phones_reminded: usize,
  pub removed: u64,
  }

/// The channel a registration rides, as the sender spells it: `gcm` is
/// delivered by the FCM sender (SPEC §33.12). The job reads only the four
/// app channels; mail targets are never reminded or removed.
fn channel_of(push_type: &str) -> Option<&'static str>
  {
  match push_type.to_ascii_lowercase().as_str()
    {
    "apns" => Some("apns"),
    "fcm" | "gcm" => Some("fcm"),
    "expo" => Some("expo"),
    _ => None,
    }
  }

impl Push
  {
  /// One pass of the unused-registration job (SPEC §33.13), at the
  /// caller's clock. `limits` comes live from the config, so a reload
  /// applies to the next pass. Returns the counts of the INFO line.
  pub async fn unused_sweep(&self, now: i64, limits: &UnusedLimits) -> Result<UnusedSweep, StoreError>
    {
    let settings = self.current();
    // The channels that are configured (SPEC §33.13): a registration on a
    // channel without credentials gets no reminder and is not removed.
    // Expo needs no credentials of its own (SPEC §8.5).
    let mut channels = Vec::new();
    if settings.apns_on()
      {
      channels.push("apns");
      }
    if settings.fcm_on()
      {
      channels.push("fcm");
      channels.push("gcm");
      }
    channels.push("expo");
    // Step 1: the removal (SPEC §33.13). `0` = never remove. The
    // conditions sit in the `DELETE` itself, so a registration renewed
    // after the read escapes it. A row that was never reminded is not
    // removed while reminders are on, whatever its age.
    let mut removed = 0_u64;
    if limits.remove_days > 0
      {
      let unused_before = now.saturating_sub(limits.remove_days as i64 * DAY_MS);
      let reminded_before = if limits.reminder_days > 0
        {
        Some(now.saturating_sub(limits.gap() as i64 * DAY_MS))
        }
        else
        {
        None
        };
      removed = self.store.remove_unused_pushes(&channels, unused_before, reminded_before).await?;
      }
    // Step 2: the reminders (SPEC §33.13). Read the candidates, decide
    // with the one pure function, and group the rows per phone — one
    // (channel, token) pair — so one phone with several unused cars gets
    // one message naming them all.
    // While the reminders of an earlier pass are still being sent, nobody is
    // reminded, so that no phone gets a second one.
    let Ok(reminding) = self.reminding.clone().try_lock_owned()
      else
      {
      return Ok(UnusedSweep
        {
        phones_reminded: 0,
        removed,
        });
      };
    let candidates = self.store.unused_reminder_candidates().await?;
    let mut groups: HashMap<(&'static str, String), Vec<&UnusedRegistration>> = HashMap::new();
    for candidate in &candidates
      {
      let row = &candidate.registration;
      let Some(channel) = channel_of(&row.push_type)
        else
        {
        continue;
        };
      let configured = match channel
        {
        "apns" => settings.apns_on(),
        "fcm" => settings.fcm_on(),
        _ => true,
        };
      if unused_registration_decision(row, configured, limits, now) != UnusedDecision::Remind
        {
        continue;
        }
      groups.entry((channel, row.token.clone())).or_default().push(candidate);
      }
    let sent = unix_ms() / 1000;
    let mut reminders = Vec::new();
    for ((channel, token), rows) in groups
      {
      // The car the delivery names as the vehicle id: the registration
      // renewed last, as the broadcast names one (SPEC §33.12).
      let naming = rows
        .iter()
        .max_by_key(|candidate| (candidate.registration.updated_at, candidate.registration.id))
        .expect("the group is not empty");
      let cars = cars_of(&rows);
      let earliest = rows.iter().map(|candidate| candidate.registration.updated_at).min().unwrap_or(now);
      let text = reminder_text(&cars, earliest, naming.registration.updated_at, limits, now);
      let phone = Phone
        {
        id: naming.registration.id,
        channel,
        push_type: naming.registration.push_type.clone(),
        key_type: naming.registration.key_type.clone(),
        token,
        vehicle_id: naming.registration.vehicle_id.clone(),
        via_http_v2: naming.registration.via.as_deref() == Some("http-v2"),
        };
      let named: Vec<(i64, i64)> = rows
        .iter()
        .map(|candidate| (candidate.registration.id, candidate.registration.updated_at))
        .collect();
      // The delivery reaches the phone whatever the registration's `types`
      // list says, because it is about the registration itself.
      let (report, result) = tokio::sync::mpsc::unbounded_channel();
      self.pace(delivery_of(BroadcastKind::Info, &text, &phone, sent), Some(report));
      reminders.push((named, result));
      }
    let phones_reminded = reminders.len();
    if phones_reminded > 0
      {
      let store = self.store.clone();
      tokio::spawn(async move
        {
        for (named, mut result) in reminders
          {
          // Only an accepted reminder counts. A reminder that failed, or
          // that a restart lost, is due again on the next pass, so that no
          // registration is removed without one.
          if result.recv().await != Some(SendResult::Accepted)
            {
            continue;
            }
          if let Err(err) = store.set_push_reminded(&named, unix_ms()).await
            {
            tracing::error!(target: "push", "reminder not recorded, so it is sent again: {err}");
            }
          }
        drop(reminding);
        });
      }
    Ok(UnusedSweep
      {
      phones_reminded,
      removed,
      })
    }
  }

/// The cars of one phone's unused registrations, named for the text: by
/// the car's name, or by its id when it has none (SPEC §33.13). One car
/// with several registrations of the same phone is named once; the cars
/// are listed in renewal order, the least recently renewed first.
fn cars_of(rows: &[&UnusedRegistration]) -> Vec<String>
  {
  let mut cars: Vec<(i64, &str, String)> = Vec::new();
  for candidate in rows
    {
    let row = &candidate.registration;
    if cars.iter().any(|(_, vehicle, _)| *vehicle == row.vehicle_id)
      {
      continue;
      }
    let name = candidate.vehicle_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| row.vehicle_id.clone());
    cars.push((row.updated_at, row.vehicle_id.as_str(), name));
    }
  cars.sort_by_key(|(updated, _, _)| *updated);
  cars.into_iter().map(|(_, _, name)| name).collect()
  }

/// The reminder text (SPEC §33.13): at most three car names, then
/// "and N more"; the days are those since the last renewal of any of them;
/// the removal date is the day the earliest of those
/// registrations can be removed, as "10 April", in UTC. With
/// `push_remove_days` at `0` the last sentence is left out.
fn reminder_text(cars: &[String], earliest_updated_at: i64, latest_updated_at: i64, limits: &UnusedLimits, now: i64) -> String
  {
  let mut text = format!("You have not viewed {} in the OVMS app for {} days.", car_list(cars), now.saturating_sub(latest_updated_at) / DAY_MS);
  if limits.remove_days > 0
    {
    let these = if cars.len() == 1 { "this car to keep its" } else { "these cars to keep their" };
    text.push_str(&format!(" Open the app and view {these} notifications. They stop on "));
    text.push_str(&day_month_utc(removal_day(earliest_updated_at, limits, now)));
    text.push('.');
    }
  text
  }

/// The earliest removal of the named registrations (SPEC §33.13): the
/// later of the earliest `updated_at` plus `push_remove_days`, and now
/// plus the gap. The second term keeps the date honest after a long stop
/// of the server or a change of the limits: the removal never lies about
/// arriving before the reminder's own gap has passed.
fn removal_day(earliest_updated_at: i64, limits: &UnusedLimits, now: i64) -> i64
  {
  (earliest_updated_at.saturating_add(limits.remove_days as i64 * DAY_MS)).max(now.saturating_add(limits.gap() as i64 * DAY_MS))
  }

/// The names of the cars: at most three, then "and N more" (SPEC §33.13).
fn car_list(cars: &[String]) -> String
  {
  match cars
    {
    [] => String::new(),
    [one] => one.clone(),
    [one, two] => format!("{one} and {two}"),
    [one, two, three] => format!("{one}, {two} and {three}"),
    _ => format!("{}, {}, {} and {} more", cars[0], cars[1], cars[2], cars.len() - 3),
    }
  }

/// A moment as "10 April", day then full month name, in UTC (SPEC §33.13).
fn day_month_utc(ms: i64) -> String
  {
  let moment = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
  format!("{} {}", moment.day(), moment.month())
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    car_list,
    day_month_utc,
    reminder_text,
    UnusedLimits,
    DAY_MS,
    };

  /// SPEC §33.13: at most three car names, then "and N more".
  #[test]
  fn car_list_names_three_then_the_rest()
    {
    assert_eq!(car_list(&["CAR1".to_string()]), "CAR1");
    assert_eq!(car_list(&["CAR1".to_string(), "CAR2".to_string()]), "CAR1 and CAR2");
    assert_eq!(car_list(&["CAR1".to_string(), "CAR2".to_string(), "CAR3".to_string()]), "CAR1, CAR2 and CAR3");
    assert_eq!(car_list(&["CAR1".to_string(), "CAR2".to_string(), "CAR3".to_string(), "CAR4".to_string()]), "CAR1, CAR2, CAR3 and 1 more");
    assert_eq!(car_list(&["CAR1".to_string(), "CAR2".to_string(), "CAR3".to_string(), "CAR4".to_string(), "CAR5".to_string(), "CAR6".to_string()]), "CAR1, CAR2, CAR3 and 3 more");
    }

  /// SPEC §33.13: the removal date is the day and the month, as
  /// "10 April", in UTC. 2026-04-10 is 1775788800 seconds.
  #[test]
  fn day_month_reads_day_then_month()
    {
    assert_eq!(day_month_utc(1_775_788_800_000), "10 April");
    assert_eq!(day_month_utc(0), "1 January");
    }

  /// SPEC §33.13: with `push_remove_days` at `0` the second sentence of
  /// the text is left out.
  #[test]
  fn reminder_text_without_a_removal_date()
    {
    let limits = UnusedLimits { reminder_days: 90, remove_days: 0 };
    let text = reminder_text(&["MYCAR".to_string()], 0, 0, &limits, 90 * DAY_MS);
    assert_eq!(text, "You have not viewed MYCAR in the OVMS app for 90 days.");
    let limits = UnusedLimits { reminder_days: 90, remove_days: 100 };
    let two = reminder_text(&["ONE".to_string(), "TWO".to_string()], 0, 0, &limits, 90 * DAY_MS);
    assert!(two.contains("Open the app and view these cars to keep their notifications."), "{two}");
    // The earliest registration was renewed 90 days ago; the removal is
    // 100 days after that, or the gap from now — here both are now + 10
    // days, 2026-04-10.
    let now = 1_775_788_800_000 - 10 * DAY_MS;
    let text = reminder_text(&["MYCAR".to_string()], now - 90 * DAY_MS, now - 90 * DAY_MS, &limits, now);
    assert_eq!(text, "You have not viewed MYCAR in the OVMS app for 90 days. Open the app and view this car to keep its notifications. They stop on 10 April.");
    // A registration renewed long ago (the import) still names the gap
    // from now, never a date in the past.
    let text = reminder_text(&["MYCAR".to_string()], now - 300 * DAY_MS, now - 300 * DAY_MS, &limits, now);
    assert_eq!(text, "You have not viewed MYCAR in the OVMS app for 300 days. Open the app and view this car to keep its notifications. They stop on 10 April.");
    }
  }
