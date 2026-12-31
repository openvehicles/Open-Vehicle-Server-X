// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The resolved push configuration. The server maps `[push_apns]`,
//! `[push_fcm]` and `[push_remote]` onto this and reads the key files once
//! per apply, so a send never opens a file.

/// How many times a transient failure is tried before the delivery is
/// dropped. One try plus this many retries.
pub const TRANSIENT_RETRIES: u32 = 2;

/// Backoff between transient retries.
pub const RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);

/// APNS with a usable key. Empty `key_file` leaves the channel off.
#[derive(Clone)]
pub struct ApnsConfig
  {
  pub key_pem: String,
  pub key_id: String,
  pub team_id: String,
  pub bundle_id: String,
  /// Production host. Sandbox tokens use [`PushSettings::apns_sandbox_endpoint`].
  pub endpoint: String,
  pub sandbox_endpoint: String,
  }

/// FCM HTTP v1 with a usable service account.
#[derive(Clone)]
pub struct FcmConfig
  {
  pub project_id: String,
  pub client_email: String,
  pub private_key: String,
  /// The OAuth token endpoint. Tests point it at the mock.
  pub token_uri: String,
  /// `https://fcm.googleapis.com` in production. Tests point it at the mock.
  pub endpoint: String,
  }

/// Where Expo accepts a push and reads its receipts.
#[derive(Clone)]
pub struct ExpoConfig
  {
  pub endpoint: String,
  /// `[push_expo] receipt_check_minutes` × 60 s (SPEC §33.2): the age at
  /// which a ticket id is checked. `ZERO` is off.
  pub receipt_check: std::time::Duration,
  }

/// One resolved configuration. `ArcSwap` holds it, so a reload replaces it
/// whole.
#[derive(Clone, Default)]
pub struct PushSettings
  {
  pub apns: Option<ApnsConfig>,
  pub fcm: Option<FcmConfig>,
  pub expo: ExpoConfig,
  /// `limits.push_workers`.
  pub workers: usize,
  /// `limits.push_send_timeout_seconds`.
  pub send_timeout: std::time::Duration,
  /// `limits.push_targets_per_delivery`.
  pub targets_per_delivery: usize,
  /// `limits.push_deliveries_per_minute`.
  pub deliveries_per_minute: u64,
  /// `limits.broadcast_pushes_per_minute` (SPEC §33.12): the rate of the
  /// one shared paced sender. `0` sends without pacing. Read live on each
  /// send, so a reload applies at once.
  pub broadcast_pushes_per_minute: u64,
  /// How often the one receipt task wakes (SPEC §33.2). Production: 60 s;
  /// a test points it at a short tick. Not a config key.
  pub receipt_tick: std::time::Duration,
  }

impl Default for ExpoConfig
  {
  fn default() -> Self
    {
    Self
      {
      endpoint: "https://exp.host/--/api/v2/push/send".to_string(),
      // `[push_expo] receipt_check_minutes` default 15 (SPEC §33.2).
      receipt_check: std::time::Duration::from_secs(15 * 60),
      }
    }
  }

impl PushSettings
  {
  pub fn apns_on(&self) -> bool
    {
    self.apns.is_some()
    }

  pub fn fcm_on(&self) -> bool
    {
    self.fcm.is_some()
    }
  }
