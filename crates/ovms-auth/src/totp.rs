// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! RFC 6238 TOTP (SPEC §9.2): SHA-1, 6 digits, 30 s step, accepted one
//! step either side, never accepted twice. Built on `totp-rs`; the replay
//! rule (one step accepted once, per account) lives in the store, in
//! `user_totp.last_step`, not here.

use totp_rs::
  {
  Algorithm,
  Builder,
  Secret,
  Totp,
  };

use hmac::Mac;
use sha2::Sha256;

use crate::error::AuthError;
use crate::secret::
  {
  random_bytes,
  random_text,
  sha256,
  };

/// The step in seconds (SPEC §9.2).
pub const TOTP_STEP: u64 = 30;
/// The code length (SPEC §9.2).
pub const TOTP_DIGITS: u8 = 6;
/// The accepted window: one step either side (SPEC §9.2).
pub const TOTP_SKEW: u16 = 1;
/// Recovery codes issued at confirm (SPEC §9.2).
pub const RECOVERY_COUNT: usize = 8;
/// The SHA-256 digest length of a recovery code.
pub const RECOVERY_HASH_LEN: usize = 32;
/// The raw secret length: 160 bits, the RFC 4226 recommendation.
const SECRET_LEN: usize = 20;
/// The HMAC that keys a new recovery code with the data key (SPEC §9.2, D17).
type HmacSha256 = hmac::Hmac<Sha256>;

/// The builder behind every TOTP object: the SPEC §9.2 parameters (SHA-1,
/// 6 digits, 30 s step, ±1 skew) with the account and issuer naming.
fn build(secret: &[u8], account: &str, issuer: Option<&str>) -> Result<Totp, AuthError>
  {
  Builder::new()
    .with_algorithm(Algorithm::SHA1)
    .with_digits(TOTP_DIGITS)
    .with_skew(TOTP_SKEW)
    .with_step_duration(TOTP_STEP)
    .with_secret(secret.to_vec())
    .with_account_name(account)
    .with_issuer(issuer)
    .build()
    .map_err(|err| AuthError::Invalid(format!("totp: {err}")))
  }

/// A fresh 160-bit secret, as raw bytes.
pub fn new_secret() -> Vec<u8>
  {
  random_bytes(SECRET_LEN)
  }

/// The secret as base32, for the enrolment response and QR codes.
pub fn secret_base32(secret: &[u8]) -> Result<String, AuthError>
  {
  Ok(Secret::new(secret.to_vec().into_boxed_slice()).to_base32())
  }

/// The raw bytes of a base32 secret. Tests inspect stored rows with it.
pub fn secret_bytes(secret_base32: &str) -> Result<Vec<u8>, AuthError>
  {
  Ok(Secret::try_from_base32(secret_base32).map_err(|err| AuthError::Invalid(format!("totp secret: {err}")))?.as_bytes().to_vec())
  }

/// The `otpauth://` URI an authenticator app scans or types in.
pub fn otpauth_uri(secret: &[u8], account: &str, issuer: &str) -> Result<String, AuthError>
  {
  build(secret, account, Some(issuer))?.to_url().map_err(|err| AuthError::Invalid(format!("totp url: {err}")))
  }

/// The code for `secret` at `at_secs` (Unix seconds). Fixed time in, fixed
/// time out: tests never sleep.
pub fn generate_code(secret: &[u8], at_secs: u64) -> Result<String, AuthError>
  {
  Ok(build(secret, "", None)?.generate(at_secs).to_string())
  }

/// The code for a base32 secret at `at_secs`.
pub fn generate_code_base32(secret_base32: &str, at_secs: u64) -> Result<String, AuthError>
  {
  let secret = Secret::try_from_base32(secret_base32).map_err(|err| AuthError::Invalid(format!("totp secret: {err}")))?;
  Ok(build(secret.as_bytes(), "", None)?.generate(at_secs).to_string())
  }

/// The step `code` matches at `at_secs`, or `None`. Includes the ±1 skew.
/// A malformed code never matches and never panics.
pub fn check_code(secret: &[u8], code: &str, at_secs: u64) -> Option<u64>
  {
  build(secret, "", None).ok()?.check(code, at_secs)
  }

/// True when `code` is exactly six digits: a TOTP code, not a recovery code.
pub fn is_six_digits(code: &str) -> bool
  {
  code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
  }

/// Eight distinct recovery codes, `XXXX-XXXX-XXXX-XXXX` from the module
/// alphabet: 16 characters, 80 bits (SPEC §9.2, D17).
pub fn new_recovery_codes() -> Vec<String>
  {
  let mut codes = Vec::with_capacity(RECOVERY_COUNT);
  while codes.len() < RECOVERY_COUNT
    {
    let code = format!("{}-{}-{}-{}", random_text(4), random_text(4), random_text(4), random_text(4));
    if !codes.contains(&code)
      {
      codes.push(code);
      }
    }
  codes
  }

/// The HMAC-SHA-256 of the upper-cased code, keyed with the data key
/// (SPEC §9.2, D17). The store keeps only these; the code itself is shown
/// once at confirm and never stored.
pub fn recovery_hmac(code: &str, key: &[u8]) -> [u8; 32]
  {
  let mut mac = HmacSha256::new_from_slice(key).expect("hmac accepts a key of any length");
  mac.update(code.to_ascii_uppercase().as_bytes());
  let digest = mac.finalize().into_bytes();
  let mut out = [0u8; 32];
  out.copy_from_slice(&digest);
  out
  }

/// The SHA-256 of the upper-cased code. Codes issued before D17 are stored
/// this way, and they keep verifying until the owner regenerates them.
pub fn recovery_hash(code: &str) -> [u8; 32]
  {
  sha256(code.to_ascii_uppercase().as_bytes())
  }