// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Payload builders. The shapes are the prototype's, which itself follows
//! the Perl push plugins (SPEC §11: "reused from the prototype").
//!
//! - APNS: prototype `crates/ovms-http/src/push.rs:1221-1232`
//!   (`PushAPNS.pm` `alert` is `vehicle\nmessage`, badge 0, sound default).
//! - FCM: prototype `push.rs:1235-1262` (data message, SHA-256 collapse key).
//! - Expo: prototype `push.rs:1265-1287`.
//! - Mail subject: prototype `push.rs:1290-1292`.

use serde_json::
  {
  json,
  Value,
  };
use sha2::
  {
  Digest,
  Sha256,
  };

/// Prototype `push.rs:1221`.
pub fn apns_payload(vehicle_id: &str, message: &str) -> Value
  {
  json!(
    {
    "aps":
      {
      "alert": format!("{vehicle_id}\n{message}"),
      "badge": 0,
      "sound": "default",
      }
    }
  )
  }

/// Prototype `push.rs:1235`. The `time` field is `yyyy-MM-dd HH:mm:ss` in
/// UTC, as Perl `PushGCM.pm:188-196` sends it (`$timestamp` comes from
/// `UTCTime()`): Android parses exactly that pattern with
/// `SimpleDateFormat("yyyy-MM-dd HH:mm:ss")` UTC
/// (`MyFirebaseMessagingService.kt:43-72`). The collapse key hashes the
/// same stamp, as Perl's `sha256($alerttype . $timestamp . …)` does.
pub fn fcm_payload(vehicle_id: &str, alert_type: &str, message: &str, token: &str, sent: i64) -> Value
  {
  let stamp = android_stamp(sent);
  json!(
    {
    "message":
      {
      "token": token,
      "data":
        {
        "type": alert_type,
        "time": stamp,
        "title": vehicle_id,
        "message": message,
        },
      "android":
        {
        "collapse_key": collapse_key(alert_type, &stamp, vehicle_id, message),
        }
      }
    }
  )
  }

/// `YYYY-MM-DD HH:MM:SS` for unix seconds, UTC (Perl `Core.pm UTCTime`).
pub fn android_stamp(unix_seconds: i64) -> String
  {
  let secs = unix_seconds.max(0);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400) as u32;
  let (year, month, day) = civil_from_days(days);
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
  }

/// Howard Hinnant, days since 1970-01-01 to (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if m <= 2 { y + 1 } else { y };
  (year, m as u32, d as u32)
  }

/// Prototype `push.rs:1265`.
pub fn expo_message(vehicle_id: &str, alert_type: &str, message: &str, token: &str, sent: i64) -> Value
  {
  json!(
    {
    "to": token,
    "title": format!("Open Vehicles {vehicle_id}"),
    "body": message,
    "sound": "default",
    "badge": 0,
    "data":
      {
      "vehicleid": vehicle_id,
      "alerttype": alert_type,
      "sent": sent,
      }
    }
  )
  }

/// Prototype `push.rs:1290`.
pub fn mail_subject(alert_type: &str, vehicle_id: &str) -> String
  {
  format!("OVMS notification type {alert_type} from {vehicle_id}")
  }

/// Prototype `push.rs:1295`: SHA-256 of `type || stamp || vehicle || message`,
/// lower-case hex (64 characters).
pub fn collapse_key(alert_type: &str, stamp: &str, vehicle_id: &str, message: &str) -> String
  {
  let mixed = format!("{alert_type}{stamp}{vehicle_id}{message}");
  let digest = Sha256::digest(mixed.as_bytes());
  digest.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// Prototype `push.rs:1302`: the firmware's `{length=32, bytes=…}` dump is
/// not a device token and must never be sent.
pub fn usable_apns_token(token: &str) -> bool
  {
  !token.is_empty() && token != "{length=32" && !token.starts_with("{length")
  }

/// The token is safe to place in a URL path or a JSON string: hex for APNs
/// (it is interpolated into `{host}/3/device/{token}`), and no separator,
/// space or control character for the other channels (review 3, S20).
pub fn url_token(token: &str) -> Option<&str>
  {
  if token_charset_ok("apns", token) { Some(token) } else { None }
  }

/// `true` when `token` has the shape the channel accepts.
pub fn token_charset_ok(channel: &str, token: &str) -> bool
  {
  if token.is_empty() || token.len() > 4096
    {
    return false;
    }
  match channel
    {
    "apns" => token.bytes().all(|byte| byte.is_ascii_hexdigit()),
    "mail" => token.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ') && token.contains('@'),
    _ => token.bytes().all(|byte| byte.is_ascii_graphic()),
    }
  }

/// Contract `PushTarget.value`: mail shows the address, every other channel
/// shows `****` plus the last four characters.
pub fn masked_value(push_type: &str, value: &str) -> String
  {
  if push_type == "mail"
    {
    return value.to_string();
    }
  let chars: Vec<char> = value.chars().collect();
  let tail: String = chars.iter().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
  format!("****{tail}")
  }
