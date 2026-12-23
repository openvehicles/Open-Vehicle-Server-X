// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Auth outcomes. `Unavailable` is overload or a device throttle, never a bad password.

use std::time::Duration;

#[derive(Debug, Clone)]
pub enum AuthError
  {
  InvalidCredentials,
  Disabled,
  Unavailable,
  RateLimited
    {
    retry_after: Duration,
    },
  Forbidden,
  PasswordChangeRequired,
  InsufficientScope,
  /// SPEC §9.2: the account has TOTP and no code was sent.
  TotpRequired,
  /// SPEC §9.2: the TOTP or recovery code is wrong, or was used before.
  TotpInvalid,
  /// SPEC §25 decision 19 (G1): the TOTP code is right but was already
  /// used in its 30 s step. `401` `totp_replayed`.
  TotpReplayed,
  /// SPEC §9.2: the TOTP state does not allow the operation (already
  /// enabled, or nothing pending to confirm).
  TotpConflict,
  /// SPEC §9.2: a WebAuthn ceremony failed — the attestation or the
  /// assertion is invalid, the challenge is unknown, spent, or expired, or
  /// the credential's counter regressed.
  PasskeyInvalid,
  /// SPEC §9.2: no such passkey, or it belongs to another account.
  PasskeyNotFound,
  /// SPEC §9.2: the passkey is the account's only credential; removing it
  /// would lock the account out.
  PasskeyLastCredential,
  /// SPEC §9.2: the OIDC callback failed — bad `state`, `nonce` or code,
  /// an unverifiable ID token, or the provider answered `error`. The
  /// contract's `400` code `oidc_failed`.
  OidcFailed,
  /// SPEC §9.2: no `[[auth.oidc]]` provider carries that name. The
  /// contract answers `404`.
  OidcNotFound,
  /// SPEC §9.2: the caller's last interactive credential check is older
  /// than the 10-minute window (or there is none). The answer is `403`
  /// `reauth_required`; the client calls `auth.reauth` and repeats.
  ReauthRequired,
  Invalid(String),
  Store(ovms_store::StoreError),
  }

impl std::fmt::Display for AuthError
  {
  /// The log/logical text of an outcome; never a secret.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::InvalidCredentials => write!(formatter, "invalid credentials"),
      Self::Disabled => write!(formatter, "disabled"),
      Self::Unavailable => write!(formatter, "unavailable"),
      Self::RateLimited { retry_after } => write!(formatter, "rate limited ({}s)", retry_after.as_secs()),
      Self::Forbidden => write!(formatter, "forbidden"),
      Self::PasswordChangeRequired => write!(formatter, "password change required"),
      Self::InsufficientScope => write!(formatter, "insufficient scope"),
      Self::TotpRequired => write!(formatter, "totp required"),
      Self::TotpInvalid => write!(formatter, "totp invalid"),
      Self::TotpReplayed => write!(formatter, "totp code replayed"),
      Self::TotpConflict => write!(formatter, "totp conflict"),
      Self::PasskeyInvalid => write!(formatter, "passkey invalid"),
      Self::PasskeyNotFound => write!(formatter, "passkey not found"),
      Self::PasskeyLastCredential => write!(formatter, "passkey is the last credential"),
      Self::OidcFailed => write!(formatter, "oidc sign-in failed"),
      Self::OidcNotFound => write!(formatter, "no such oidc provider"),
      Self::ReauthRequired => write!(formatter, "re-authentication required"),
      Self::Invalid(text) => write!(formatter, "{text}"),
      Self::Store(err) => write!(formatter, "{err}"),
      }
    }
  }

impl From<ovms_store::StoreError> for AuthError
  {
  /// A missing row is a bad credential, so a login cannot distinguish
  /// "no such account" from "wrong password"; anything else stays a store
  /// error (`Unavailable` at the boundary).
  fn from(err: ovms_store::StoreError) -> Self
    {
    match err
      {
      ovms_store::StoreError::NotFound => Self::InvalidCredentials,
      other => Self::Store(other),
      }
    }
  }

impl From<ovms_core::CoreError> for AuthError
  {
  /// Map the core's outcomes onto the auth ones, keeping `NotFound`,
  /// `Disabled`, `Forbidden` and store errors distinct.
  fn from(err: ovms_core::CoreError) -> Self
    {
    match err
      {
      ovms_core::CoreError::NotFound => Self::InvalidCredentials,
      ovms_core::CoreError::Disabled => Self::Disabled,
      ovms_core::CoreError::Forbidden => Self::Forbidden,
      ovms_core::CoreError::Store(inner) => Self::Store(inner),
      other => Self::Invalid(other.to_string()),
      }
    }
  }
