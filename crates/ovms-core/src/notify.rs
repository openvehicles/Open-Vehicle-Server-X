// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Notification normalisation. SPEC §7.3.
//!
//! `PE` expansion follows Perl `Push.pm:56-86` with the VECE plugin
//! loaded: `vehicletype,code,data` is looked up in the `vece/*.vece`
//! tables ([`crate::vece::Vece`]) and becomes
//! `Vehicle Alert #<code>: <text>`; with no hit it becomes
//! `Vehicle Alert Code: TYPE/code (xxxxxxxx)`, the fallback Perl prints
//! when no table entry matches. A text that is not
//! `<type>,<code>,<data>` with a decimal code and data passes through as
//! it is (Perl built a garbage `Vehicle Alert Code` line from it; the
//! pass-through is better and SPEC names it). An error whose text matches
//! colon, one whitespace character, `DMC:` is dropped (`Push.pm:85-86`,
//! `/\:\sDMC\:/`). Expansion runs first, as in Perl.
//!
//! The notification history (SPEC §7.5, §26.14) is built here too: one
//! function turns a delivered notification into the `*-Log-Notification`
//! record, and the one core path that delivers a notification calls it.

use std::sync::
  {
  atomic::
    {
    AtomicU16,
    Ordering,
    },
  Arc,
  };

use ovms_store::NewHistory;

use crate::limits::clamp_history_lifetime_days;
use crate::model::
  {
  Notification,
  NotifyKind,
  };
use crate::vece::Vece;

/// `vehicle.notify.send` body `text` (`docs/api/http-v2.openapi.yaml`, `NotifyRequest.maxLength`).
pub const TEXT_MAX: usize = 4000;

/// Subtype on the same request.
pub const SUBTYPE_MAX: usize = 64;

/// The history record type of a stored notification (SPEC §7.5, §26.14).
/// The `*` is literal, as in `*-OVM-Utilisation`.
pub const LOG_NOTIFICATION: &str = "*-Log-Notification";

/// The record-number counter runs 0 to 65535 and wraps (Perl,
/// `Push.pm:81-82`). One counter per process.
static NOTIFY_RECORD: AtomicU16 = AtomicU16::new(0);

/// `Some` is delivered. `None` is the DMC drop. The VECE tables come from
/// the caller, so every path that prepares a notification uses the
/// configured `[notify] vece_dir` (SPEC §7.3, §12).
pub fn prepare_notification(kind: NotifyKind, subtype: &str, text: &str, at: i64, vece: &Arc<Vece>) -> Option<Notification>
  {
  let text = if kind == NotifyKind::Error
    {
    expand_error(text, vece)
    }
  else
    {
    text.to_string()
    };
  if kind == NotifyKind::Error && contains_dmc(&text)
    {
    return None;
    }
  Some(Notification
    {
    kind,
    subtype: cut_chars(subtype, SUBTYPE_MAX),
    text: cut_chars(&text, TEXT_MAX),
    at,
    // The id is decided in `Core::notify` before the push job is queued
    // (SPEC §33.2); the module-publish path needs none.
    id: String::new(),
    })
  }

/// Take the next record number of the per-process counter (Perl,
/// `Push.pm:79-86`). SPEC §33.2: the number is taken before the push job is
/// queued, because the history form of the notification id carries it.
pub fn take_notification_record() -> u16
  {
  NOTIFY_RECORD.fetch_add(1, Ordering::Relaxed)
  }

/// The `*-Log-Notification` record of a delivered notification (SPEC §7.5,
/// §26.14), or `None` when writing is off: no history backend, or
/// `notification_days` at 0. The lifetime is `notification_days` × 86400
/// seconds, clamped by `max_lifetime_days` like any record. The record
/// number was taken before the push job was queued (SPEC §33.2) and is
/// passed in; a caller that skipped it passes 0, and none of those
/// notifications are stored. The subtype is stored beside the data (SPEC
/// §33.7), null when it is empty
/// or is `-`; `data` keeps the `<letter>,<text>` form, so the v1 history
/// API and the MP `H` output see no change.
pub fn notification_record(vehicle_id: &str, note: &Notification, record_number: u16, notification_days: u32, max_lifetime_days: u32, history_on: bool) -> Option<NewHistory>
  {
  if !history_on || notification_days == 0
    {
    return None;
    }
  let lifetime = clamp_history_lifetime_days(max_lifetime_days, i64::from(notification_days).saturating_mul(86_400));
  let subtype = if note.subtype.is_empty() || note.subtype == "-" { None } else { Some(note.subtype.clone()) };
  Some(NewHistory
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: LOG_NOTIFICATION.to_string(),
    record_number: i64::from(record_number),
    timestamp: note.at,
    lifetime,
    expires_at: note.at.saturating_add(lifetime.saturating_mul(1000)),
    data: format!("{},{}", note.kind.letter(), note.text),
    subtype,
    })
  }

/// The record number the next stored notification will take. The counter
/// is process-wide, so a test reads it rather than assuming it starts at 0.
pub fn notification_record_next() -> u16
  {
  NOTIFY_RECORD.load(Ordering::Relaxed)
  }

/// Set the next record number. The wrap test uses it to put the counter on
/// 65535 without spending 65,536 notifications.
pub fn notification_record_set(next: u16)
  {
  NOTIFY_RECORD.store(next, Ordering::Relaxed);
  }

/// Cut `text` to `max` characters. Both caps count characters, not bytes.
fn cut_chars(text: &str, max: usize) -> String
  {
  if text.chars().count() <= max
    {
    text.to_string()
    }
  else
    {
    text.chars().take(max).collect()
    }
  }

/// The `PE` expansion of an error text (SPEC §7.3): a
/// `<type>,<code>,<data>` text becomes the VECE table line or the Perl
/// fallback; anything else passes through as it is.
fn expand_error(message: &str, vece: &Arc<Vece>) -> String
  {
  let parts: Vec<&str> = message.split(',').collect();
  if parts.len() != 3
    {
    return message.to_string();
    }
  // SPEC §7.3: `<type>,<code>,<data>` with a decimal code and data;
  // anything else passes through. Perl's `sprintf %d` coerced, and the
  // prototype's hex reading is gone with the reversal to Perl parity.
  let Ok(code) = parts[1].trim().parse::<i64>()
    else
    {
    return message.to_string();
    };
  let Ok(data) = parts[2].trim().parse::<i64>()
    else
    {
    return message.to_string();
    };
  if let Some(text) = vece.expand(parts[0].trim(), code, data)
    {
    return text;
    }
  format!("Vehicle Alert Code: {}/{code} ({data:08x})", parts[0].trim())
  }

/// Colon, then one whitespace character, then `DMC:`.
fn contains_dmc(text: &str) -> bool
  {
  let chars: Vec<char> = text.chars().collect();
  for index in 0..chars.len()
    {
    if chars[index] != ':' || index + 1 >= chars.len() || !chars[index + 1].is_whitespace()
      {
      continue;
      }
    let rest: String = chars[index + 2..].iter().collect();
    if rest.starts_with("DMC:")
      {
      return true;
      }
    }
  false
  }

impl NotifyKind
  {
  /// The letter stored in the history record (SPEC §26.14): `A` alert,
  /// `I` info, `E` error.
  pub fn letter(self) -> char
    {
    match self
      {
      Self::Alert => 'A',
      Self::Info => 'I',
      Self::Error => 'E',
      }
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The embedded tables every test expands against.
  fn vece() -> Arc<Vece>
    {
    Arc::new(Vece::embedded())
    }

  #[test]
  fn notification_drop_and_expansion()
    {
    let tables = vece();
    // `TR 25` is a real `vece/tr.vece` line (`25=Memory Stick transfer in
    // progress (%d%%)`), so the expansion is the VECE text.
    let expanded = prepare_notification(NotifyKind::Error, "", "TR,25,50", 1, &tables).expect("expand");
    assert_eq!(expanded.text, "Vehicle Alert #25: Memory Stick transfer in progress (50%)");
    // No table hit: the Perl fallback line.
    let fallback = prepare_notification(NotifyKind::Error, "", "RT,1,255", 1, &tables).expect("fallback");
    assert_eq!(fallback.text, "Vehicle Alert Code: RT/1 (000000ff)");
    // A text that is not `<type>,<code>,<data>` with a decimal code and
    // data passes through (SPEC §7.3); Perl built a garbage line from it.
    let plain = prepare_notification(NotifyKind::Error, "", "not a code", 3, &tables).expect("plain");
    assert_eq!(plain.text, "not a code");
    let hex = prepare_notification(NotifyKind::Error, "", "RT,1,0x1f", 3, &tables).expect("hex passes through");
    assert_eq!(hex.text, "RT,1,0x1f");
    assert!(prepare_notification(NotifyKind::Error, "", "something: DMC: trace", 1, &tables).is_none());
    assert!(prepare_notification(NotifyKind::Error, "", "something:\tDMC: trace", 1, &tables).is_none());
    let kept = prepare_notification(NotifyKind::Info, "door", "open", 2, &tables).expect("info");
    assert_eq!(kept.text, "open");
    let long = "x".repeat(TEXT_MAX + 40);
    let cut = prepare_notification(NotifyKind::Info, "", &long, 4, &tables).expect("cut");
    assert_eq!(cut.text.chars().count(), TEXT_MAX);
    }

  /// The normal path first: 30 days stores a row whose lifetime is 30 days,
  /// with the letter of the type and the prepared text. Then the off path:
  /// `0` stores nothing, and so does a core with no history backend.
  #[test]
  fn notification_record_lifetime_and_off()
    {
    let note = Notification
      {
      kind: NotifyKind::Alert,
      subtype: "door".to_string(),
      text: "open".to_string(),
      at: 1_700_000_000_000,
      id: "1700000000-7".to_string(),
      };
    let stored = notification_record("DEMO", &note, 7, 30, 365, true).expect("stored");
    assert_eq!(stored.record_type, LOG_NOTIFICATION);
    assert_eq!(stored.record_number, 7, "the number is the one the id was built from");
    assert_eq!(stored.lifetime, 30 * 86_400);
    assert_eq!(stored.expires_at, note.at + 30 * 86_400 * 1000);
    assert_eq!(stored.data, "A,open");
    assert_eq!(stored.subtype.as_deref(), Some("door"), "the subtype is stored (SPEC §33.7)");
    let bare = Notification
      {
      subtype: String::new(),
      ..note.clone()
      };
    assert!(notification_record("DEMO", &bare, 7, 30, 365, true).expect("stored").subtype.is_none(), "an empty subtype stores null");
    let dash = Notification
      {
      subtype: "-".to_string(),
      ..note.clone()
      };
    assert!(notification_record("DEMO", &dash, 7, 30, 365, true).expect("stored").subtype.is_none(), "the `-` subtype stores null");
    assert!(notification_record("DEMO", &note, 7, 0, 365, true).is_none(), "0 writes nothing");
    assert!(notification_record("DEMO", &note, 7, 30, 365, false).is_none(), "no backend writes nothing");
    }
  }
