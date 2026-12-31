// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Push delivery. SPEC §11 and §8.5.
//!
//! The payload builders and the failure classification follow the prototype
//! (`crates/ovms-http/src/push.rs`), which follows the Perl push plugins.
//! Delivery runs off the hot path: the core's bounded queue of 10,000, then
//! 8 workers with a 15 s timeout per send.

mod broadcast;
mod classify;
mod confirm;
mod payload;
mod paced;
mod queue;
mod receipt;
mod send;
mod settings;
mod token;
mod unused;

pub use payload::
  {
  apns_payload,
  collapse_key,
  expo_message,
  ExpoMessage,
  EXPO_BYTES_MAX,
  fcm_payload,
  mail_subject,
  masked_value,
  usable_apns_token,
  token_charset_ok,
  url_token,
  };
pub use confirm::ui_base;
pub use confirm::
  {
  send_confirmation,
  ConfirmBudget,
  ConfirmError,
  };
pub use queue::Push;
pub use broadcast::
  {
  BroadcastError,
  BroadcastKind,
  Broadcasts,
  PhoneCounts,
  Progress,
  Started,
  TEXT_MAX_CHARS,
  };
pub use send::Delivery;
pub use settings::
  {
  ApnsConfig,
  ExpoConfig,
  FcmConfig,
  PushSettings,
  };
pub use unused::UnusedSweep;

use std::sync::Arc;

use arc_swap::ArcSwap;

/// One target of a hub delivery, after parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubTarget
  {
  pub app_id: String,
  pub push_type: String,
  pub key_type: String,
  pub token: String,
  }

/// What the hub answers for one target. `queued` is final (SPEC §8.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubRow
  {
  pub app_id: String,
  pub push_type: String,
  pub token: String,
  pub status: &'static str,
  pub reason: &'static str,
  }

/// Accept a hub delivery onto the queue. The caller has already checked the
/// target count, the rate limit and the caller's permission.
///
/// A channel that is not configured answers `failed` / `not_configured`
/// without queueing. A usable target answers `queued` and is delivered by
/// the workers; a queue that is full answers `failed` / `send_failed`.
pub fn accept(push: &Push, settings: &PushSettings, vehicle_id: &str, alert_type: &str, message: &str, targets: &[HubTarget], sent: i64) -> Vec<HubRow>
  {
  let mut rows = Vec::with_capacity(targets.len());
  for target in targets
    {
    let channel = target.push_type.as_str();
    let configured = match channel
      {
      "apns" => settings.apns_on(),
      "fcm" | "gcm" => settings.fcm_on(),
      "expo" => true,
      _ => false,
      };
    if !configured
      {
      rows.push(row(target, "failed", "not_configured"));
      continue;
      }
    if channel == "apns" && !usable_apns_token(&target.token)
      {
      rows.push(row(target, "rejected", "undeliverable"));
      continue;
      }
    if !crate::payload::token_charset_ok(channel, &target.token)
      {
      rows.push(row(target, "rejected", "undeliverable"));
      continue;
      }
    let delivery = Delivery
      {
      registration_id: None,
      vehicle_id: vehicle_id.to_string(),
      alert_type: alert_type.to_string(),
      message: message.to_string(),
      push_type: target.push_type.clone(),
      key_type: target.key_type.clone(),
      token: target.token.clone(),
      sent,
      // SPEC §33.2: a hub delivery has no notification, so it carries no
      // id, no subtype and no channel, and it gets no receipt check.
      notification_id: String::new(),
      subtype: String::new(),
      channel: channel_of(alert_type).to_string(),
      via_http_v2: false,
      };
    if push.submit(delivery)
      {
      rows.push(row(target, "queued", ""));
      }
    else
      {
      tracing::warn!(target: "push", "push queue full; hub delivery dropped");
      rows.push(row(target, "failed", "send_failed"));
      }
    }
  rows
  }

fn row(target: &HubTarget, status: &'static str, reason: &'static str) -> HubRow
  {
  HubRow
    {
    app_id: target.app_id.clone(),
    push_type: target.push_type.clone(),
    token: target.token.clone(),
    status,
    reason,
    }
  }

/// The Expo channel name of a hub delivery, from the `A`, `E` or `I`
/// letter (SPEC §33.2).
fn channel_of(alert_type: &str) -> &'static str
  {
  match alert_type
    {
    "E" => "error",
    "I" => "info",
    _ => "alert",
    }
  }

/// Hold a `Push` behind `ArcSwap`-free sharing for the HTTP services.
pub type PushHandle = Arc<ArcSwap<Option<Push>>>;

/// The handle the HTTP services carry. `None` until the server starts it.
pub fn handle() -> PushHandle
  {
  Arc::new(ArcSwap::from_pointee(None))
  }
