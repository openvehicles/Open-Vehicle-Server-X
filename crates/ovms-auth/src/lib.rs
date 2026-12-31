// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Passwords, sessions, JWT, API keys, secrets at rest, TOTP, passkeys, and
//! OIDC external identity sign-in (SPEC §9). The store methods for those
//! rows are already in `ovms-store`.

mod app_sign;
mod cipher;
mod captcha;
mod device;
mod error;
mod files;
mod jwt;
mod oidc;
mod password;
mod passkey;
mod policy;
mod secret;
mod service;
mod session;
mod stopforumspam;
mod throttle;
mod totp;

pub use cipher::
  {
  totp_aad,
  vehicle_aad,
  DataKey,
  };
pub use app_sign::
  {
  challenge_ok,
  hash_bytes as app_hash,
  pkce_ok,
  pkce_s256,
  AppSignIn,
  APP_CODE_CAP,
  APP_CODE_SECONDS_DEFAULT,
  APP_REDIRECT_DEFAULT,
  };
pub use captcha::
  {
  accept as captcha_insert,
  derive as captcha_derive,
  hmac as captcha_hmac,
  now_seconds as captcha_now,
  signed_string as captcha_signed_string,
  solve as captcha_solve,
  CaptchaError,
  Challenge,
  UsedSet,
  USED_SET_CAP as captcha_cap,
  };
pub use error::AuthError;
pub use files::ensure_key;
pub use throttle::ExpiryLru;
pub use jwt::
  {
  Claims,
  ACCESS_TTL,
  AUDIENCE,
  ISSUER,
  };
pub use oidc::
  {
  state_cookie,
  clear_state_cookie,
  AppleSecret,
  APPLE_AUDIENCE,
  APPLE_SECRET_LIFETIME_SECS,
  APPLE_SECRET_MARGIN_SECS,
  OidcProfile,
  OidcProviderConfig,
  OidcSet,
  OidcStartOut,
  OIDC_STATE_COOKIE,
  OIDC_STATE_TTL_MS,
  };
pub use password::
  {
  drupal_hash_ok,
  password_ok,
  ARENA_BLOCK_KIB,
  HashLimits,
  Hasher,
  MEMORY_KIB,
  PARALLELISM,
  TIME_COST,
  Verdict,
  dummy_password_hash,
  };
pub use policy::
  {
  decide,
  legacy_permissions,
  owner_or_admin,
  permission_for,
  permissions_ok,
  require_recent,
  vehicle_password_ok,
  Caller,
  INTERACTIVE_ONLY,
  PASSWORD_CHANGE_ALLOW,
  REAUTH_WINDOW_SECS,
  };
pub use secret::
  {
  sha256,
  Secret,
  MODULE_ALPHABET,
  VEHICLE_PASSWORD_LEN,
  random_bytes,
  };
pub use passkey::
  {
  new_challenge_id,
  PASSKEY_CHALLENGE_CAP,
  PASSKEY_CHALLENGE_TTL_MS,
  WEBAUTHN_HANDLE_LEN,
  };
pub use service::
  {
  parse_modern,
  Auth,
  AuthLimits,
  PasskeyView,
  RehashPause,
  TotpSetupOut,
  TotpStatus,
  EMAIL_TOKEN_TTL_MS,
  };
pub use session::
  {
  clear_cookie,
  origin_matches,
  set_cookie,
  COOKIE,
  SLIDING,
  };
pub use stopforumspam::
  {
  mask_email,
  StopForumSpam,
  StopForumSpamConfig,
  Verdict as SpamVerdict,
  };
pub use throttle::
  {
  ip_key,
  LoginLimits,
  Throttle,
  };
pub use totp::
  {
  check_code,
  generate_code,
  generate_code_base32,
  is_six_digits,
  new_recovery_codes,
  new_secret,
  otpauth_uri,
  recovery_hash,
  secret_base32,
  secret_bytes,
  RECOVERY_COUNT,
  RECOVERY_HASH_LEN,
  TOTP_DIGITS,
  TOTP_SKEW,
  TOTP_STEP,
  };
