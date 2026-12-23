// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Failure classification, reused from the prototype
//! (`crates/ovms-http/src/push.rs:1322-1393`). A permanent failure deletes
//! the registration (SPEC §11); a transient failure is retried.

use serde_json::Value;

/// What one send came back as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class
  {
  /// The provider accepted the message.
  Accepted,
  /// The token will never work. Delete the registration.
  Permanent,
  /// A sender or network problem. Retry, then drop.
  Transient,
  }

/// A reason that says the configured topic is wrong, not the token. A bad
/// `push_apns.bundle_id` makes every send answer one of these, so deleting
/// the registration would wipe every device (review 3, S17).
pub fn apns_topic_error(reason: &str) -> bool
  {
  matches!(reason, "devicetokennotfortopic" | "topicdisallowed")
  }

/// The APNs `reason`, lower-cased, or empty when the body names none.
pub fn apns_reason(body: &str) -> String
  {
  serde_json::from_str::<Value>(body).ok().and_then(|value| value.get("reason").and_then(Value::as_str).map(|text| text.to_ascii_lowercase())).unwrap_or_default()
  }

/// Prototype `push.rs:1322`, narrowed (review 3, S17). Only status 410, or a
/// reason that names a dead token, deletes the registration. A topic error
/// is transient: the token may be fine and the bundle id may be wrong.
pub fn apns(status: u16, body: &str) -> Class
  {
  if (200..300).contains(&status)
    {
    return Class::Accepted;
    }
  if status == 410
    {
    return Class::Permanent;
    }
  let Ok(value) = serde_json::from_str::<Value>(body)
  else
    {
    return Class::Transient;
    };
  let reason = value.get("reason").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
  if apns_topic_error(&reason)
    {
    return Class::Transient;
    }
  if matches!(reason.as_str(), "baddevicetoken" | "unregistered" | "expiredtoken")
    {
    Class::Permanent
    }
  else
    {
    Class::Transient
    }
  }

/// Prototype `push.rs:1348`.
pub fn fcm(status: u16, body: &str) -> Class
  {
  if (200..300).contains(&status)
    {
    return Class::Accepted;
    }
  let Ok(value) = serde_json::from_str::<Value>(body)
  else
    {
    return if status == 404 { Class::Permanent } else { Class::Transient };
    };
  if let Some(details) = value.pointer("/error/details").and_then(Value::as_array)
    {
    for detail in details
      {
      let code = detail.get("errorCode").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
      if matches!(code.as_str(), "UNREGISTERED" | "INVALID_ARGUMENT" | "NOT_FOUND")
        {
        return Class::Permanent;
        }
      }
    }
  let status_name = value.pointer("/error/status").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
  if matches!(status_name.as_str(), "NOT_FOUND" | "INVALID_ARGUMENT") || status == 404
    {
    Class::Permanent
    }
  else
    {
    Class::Transient
    }
  }

/// Prototype `push.rs:1380`.
pub fn expo_row(row: &Value) -> Class
  {
  let status = row.get("status").and_then(Value::as_str).unwrap_or("");
  if status == "ok"
    {
    return Class::Accepted;
    }
  if status != "error"
    {
    return Class::Transient;
    }
  let detail = row.pointer("/details/error").and_then(Value::as_str).unwrap_or("");
  if detail.eq_ignore_ascii_case("DeviceNotRegistered")
    {
    return Class::Permanent;
    }
  let message = row.get("message").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
  if message.contains("not a registered") || message.contains("devicenotregistered")
    {
    Class::Permanent
    }
  else
    {
    Class::Transient
    }
  }
