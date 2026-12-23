// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The registration CAPTCHA (SPEC §9.1): an ALTCHA v2 proof-of-work challenge,
//! written here rather than taken from an ALTCHA library (owner, 2026-12-17).
//!
//! One HMAC-SHA-256 signs the challenge parameters; one SHA-256 loop derives
//! the solution key. The steps and the test vector are in
//! plan/stage-5/logs/altcha-v2-algorithm.md. The server keeps no state for an
//! unused challenge; a solved one is accepted once, tracked by its nonce
//! in a bounded in-memory set until it expires.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::
  {
  SystemTime,
  UNIX_EPOCH,
  };

use base64::Engine;
use hmac::Mac;
use sha2::
  {
  Digest,
  Sha256,
  };

use crate::secret::
  {
  ct_eq,
  random_bytes,
  };

/// The signed-string members, in the ascending byte order the signature
/// covers. The widget speaks this exact set (algorithm note, Create step 3).
const ALGORITHM: &str = "SHA-256";
const KEY_LENGTH: usize = 32;
const KEY_PREFIX: &str = "00";
const LIFETIME_SECONDS: u64 = 600;
const NONCE_BYTES: usize = 16;
const SIGNATURE_BYTES: usize = 32;

/// The used-set bound (algorithm note, step 8; the prompt fixes the number).
/// An unexpired entry is never evicted to stay under it.
pub const USED_SET_CAP: usize = 100_000;

/// The HMAC message that derives the signing key from the data key.
const KEY_LABEL: &[u8] = b"ovms captcha v2";

type HmacSha256 = hmac::Hmac<Sha256>;

/// A challenge the solver has not used yet. `parameters` is the signed JSON
/// object; `signature` is its lowercase hex HMAC.
pub struct Challenge
  {
  pub parameters: serde_json::Value,
  pub signature: String,
  }

/// Why a payload was refused. Every reason becomes the same
/// `400 captcha_invalid`; the detail stays inside the server.
#[derive(Debug, PartialEq, Eq)]
  pub enum CaptchaError
  {
  Invalid,
  /// The used set holds `USED_SET_CAP` unexpired entries, so no new
  /// challenge can be tracked. `auth.captcha` answers `503 captcha_busy`.
  Full,
  }

/// The used challenges, keyed by the nonce hex. An entry lives until its
/// `expiresAt`. A full set evicts expired entries before it refuses; it
/// refuses only when every remaining entry is still unexpired.
pub struct UsedSet
  {
  inner: Mutex<HashMap<String, u64>>,
  /// The last WARN for a full set, Unix milliseconds. A burst logs once a
  /// minute (review M5).
  full_warned_at: std::sync::atomic::AtomicU64,
  }

impl Default for UsedSet
  {
  /// The empty set.
  fn default() -> Self
    {
    Self::new()
    }
  }

impl UsedSet
  {
  /// A fresh, empty used set.
  pub fn new() -> Self
    {
    Self
      {
      inner: Mutex::new(HashMap::new()),
      full_warned_at: std::sync::atomic::AtomicU64::new(0),
      }
    }

  /// How many entries are held, expired ones included. Tests read this.
  pub fn len(&self) -> usize
    {
    self.inner.lock().map(|guard| guard.len()).unwrap_or(0)
    }

  /// Whether the set holds no entry, expired ones included.
  pub fn is_empty(&self) -> bool
    {
    self.len() == 0
    }
  }

/// The 32-byte signing key: HMAC-SHA-256 of `ovms captcha v2`, keyed with the
/// bytes of `[auth] data_key_file`.
pub fn signing_key(data_key: &[u8]) -> [u8; 32]
  {
  let mut mac = HmacSha256::new_from_slice(data_key).expect("hmac accepts a key of any length");
  mac.update(KEY_LABEL);
  let digest = mac.finalize().into_bytes();
  let mut out = [0u8; 32];
  out.copy_from_slice(&digest);
  out
  }

/// Create a challenge at `cost`. `now` is the current Unix time in whole
/// seconds, so a test can pin it. The nonce and salt come from the OS CSPRNG.
/// A cost of 0 cannot be solved, so it is raised to 1.
pub fn create(key: &[u8; 32], cost: u64, now: u64) -> Result<Challenge, CaptchaError>
  {
  let nonce = hex_of(&random_bytes(NONCE_BYTES));
  let salt = hex_of(&random_bytes(NONCE_BYTES));
  let expires_at = now.saturating_add(LIFETIME_SECONDS);
  Ok(challenge_from(key, cost.max(1), &nonce, &salt, expires_at))
  }

/// A challenge from fixed inputs. The vector test and the solver tests build
/// one without drawing random bytes. The cost is part of the signed string,
/// so a challenge keeps the cost it was issued with (SPEC §9.1, §30 D20).
pub fn challenge_from(key: &[u8; 32], cost: u64, nonce: &str, salt: &str, expires_at: u64) -> Challenge
  {
  let signed = signed_string(ALGORITHM, cost, expires_at, KEY_LENGTH, KEY_PREFIX, nonce, salt);
  Challenge
    {
    parameters: serde_json::json!(
      {
      "algorithm": ALGORITHM,
      "cost": cost,
      "expiresAt": expires_at,
      "keyLength": KEY_LENGTH,
      "keyPrefix": KEY_PREFIX,
      "nonce": nonce,
      "salt": salt,
      }),
    signature: hex_of(&hmac(key, signed.as_bytes())),
    }
  }

/// The signed string of one parameter set, keys in ascending byte order, no
/// white space, numbers as plain integers. Public so the vector test can
/// assert it byte for byte.
pub fn signed_string(algorithm: &str, cost: u64, expires_at: u64, key_length: usize, key_prefix: &str, nonce: &str, salt: &str) -> String
  {
  format!(
    "{{\"algorithm\":\"{algorithm}\",\"cost\":{cost},\"expiresAt\":{expires_at},\"keyLength\":{key_length},\"keyPrefix\":\"{key_prefix}\",\"nonce\":\"{nonce}\",\"salt\":\"{salt}\"}}"
    )
  }

/// The derived key of one counter (algorithm note, Verify step 6): `cost`
/// chained SHA-256 rounds, the first over the salt bytes then the password
/// (nonce bytes, then the counter as 4 bytes big-endian), each later round
/// over the previous 32-byte digest only. The key is the first `key_length`
/// bytes.
pub fn derive(salt_hex: &str, nonce_hex: &str, counter: u32, cost: usize, key_length: usize) -> Option<Vec<u8>>
  {
  let salt = hex_decode(salt_hex)?;
  let nonce = hex_decode(nonce_hex)?;
  if salt.len() != NONCE_BYTES || nonce.len() != NONCE_BYTES || cost == 0 || key_length == 0 || key_length > 32
    {
    return None;
    }
  let mut password = Vec::with_capacity(NONCE_BYTES + 4);
  password.extend_from_slice(&nonce);
  password.extend_from_slice(&counter.to_be_bytes());
  let mut digest = Sha256::new();
  digest.update(&salt);
  digest.update(&password);
  let mut hashed = digest.finalize();
  for _ in 1..cost
    {
    hashed = Sha256::digest(hashed);
    }
  Some(hashed[..key_length].to_vec())
  }

/// The smallest counter whose derived key starts with `key_prefix`, or `None`
/// when none does inside the search. Tests use it to build a solved payload.
pub fn solve(salt_hex: &str, nonce_hex: &str, cost: usize, key_length: usize, key_prefix: &[u8], search: u32) -> Option<(u32, Vec<u8>)>
  {
  for counter in 0..search
    {
    let derived = derive(salt_hex, nonce_hex, counter, cost, key_length)?;
    if derived.starts_with(key_prefix)
      {
      return Some((counter, derived));
      }
    }
  None
  }

/// Verify a solved payload (algorithm note, Verify steps 1-8, in that order).
/// Any failure is `Invalid`. The used-set insert and the membership test are
/// one step under the lock, and only a payload that passed every earlier step
/// reaches it. `now` is the current Unix time in whole seconds.
pub fn verify(key: &[u8; 32], used: &UsedSet, payload_b64: &str, now: u64) -> Result<(), CaptchaError>
  {
  let parsed = parse_payload(payload_b64).ok_or(CaptchaError::Invalid)?;
  let signed = signed_string(&parsed.algorithm, parsed.cost, parsed.expires_at, parsed.key_length, &parsed.key_prefix, &parsed.nonce, &parsed.salt);
  let expected = hmac(key, signed.as_bytes());
  // The signature is checked before anything it covers is trusted, and the
  // compare takes the same time whether or not it matches.
  if parsed.signature.len() != SIGNATURE_BYTES || !ct_eq(&expected, &parsed.signature)
    {
    return Err(CaptchaError::Invalid);
    }
  // The algorithm, the key length and the prefix are covered by the
  // signature and checked again after it matched. The cost is not one of
  // them: a challenge keeps the cost it was issued with, and a later change
  // of `[auth] captcha_cost` does not invalidate it (SPEC §9.1, §30 D20).
  if parsed.algorithm != ALGORITHM || parsed.key_length != KEY_LENGTH || parsed.key_prefix != KEY_PREFIX
    {
    return Err(CaptchaError::Invalid);
    }
  if parsed.expires_at < now
    {
    return Err(CaptchaError::Invalid);
    }
  let derived = derive(&parsed.salt, &parsed.nonce, parsed.counter, parsed.cost as usize, parsed.key_length).ok_or(CaptchaError::Invalid)?;
  if derived.len() != parsed.derived_key.len() || !ct_eq(&derived, &parsed.derived_key)
    {
    return Err(CaptchaError::Invalid);
    }
  let prefix = hex_decode(&parsed.key_prefix).ok_or(CaptchaError::Invalid)?;
  if !derived.starts_with(&prefix)
    {
    return Err(CaptchaError::Invalid);
    }
  accept(used, &parsed.nonce, parsed.expires_at, now)
  }

/// Record a verified signature as used. Already present is a replay; a set
/// full of unexpired entries refuses rather than evicting one.
pub fn accept(used: &UsedSet, signature: &str, expires_at: u64, now: u64) -> Result<(), CaptchaError>
  {
  let mut guard = used.inner.lock().map_err(|_| CaptchaError::Invalid)?;
  guard.retain(|_, expires| *expires >= now);
  if guard.contains_key(signature)
    {
    return Err(CaptchaError::Invalid);
    }
  if guard.len() >= USED_SET_CAP
    {
    note_full(used);
    return Err(CaptchaError::Full);
    }
  guard.insert(signature.to_string(), expires_at);
  Ok(())
  }

/// Whether `auth.captcha` may hand out a new challenge: the used set must be
/// able to track it. Expired entries are dropped first. A set that is still
/// full answers `Full`, and that refusal is logged once a minute.
pub fn can_issue(used: &UsedSet, now: u64) -> Result<(), CaptchaError>
  {
  let mut guard = used.inner.lock().map_err(|_| CaptchaError::Invalid)?;
  guard.retain(|_, expires| *expires >= now);
  if guard.len() >= USED_SET_CAP
    {
    note_full(used);
    Err(CaptchaError::Full)
    }
  else
    {
    Ok(())
    }
  }

/// One WARN a minute while the used set stays full (review M5).
fn note_full(used: &UsedSet)
  {
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as u64).unwrap_or(0);
  let last = used.full_warned_at.load(std::sync::atomic::Ordering::Relaxed);
  if now.saturating_sub(last) < 60_000
    {
    return;
    }
  if used.full_warned_at.compare_exchange(last, now, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed).is_ok()
    {
    tracing::warn!(target: "auth", "captcha used set is full of unexpired entries, new challenges refused");
    }
  }

struct Parsed
  {
  algorithm: String,
  cost: u64,
  expires_at: u64,
  key_length: usize,
  key_prefix: String,
  nonce: String,
  salt: String,
  signature: Vec<u8>,
  counter: u32,
  derived_key: Vec<u8>,
  }

/// The seven parameter members, in the order the signed string writes them.
const PARAMETER_KEYS: [&str; 7] = ["algorithm", "cost", "expiresAt", "keyLength", "keyPrefix", "nonce", "salt"];

/// Decode and parse the widget's payload. Members outside `parameters` are
/// ignored (`time`, and anything else the widget adds); an extra member
/// inside `parameters` is refused, because it would change the signed string.
fn parse_payload(payload_b64: &str) -> Option<Parsed>
  {
  let bytes = base64::engine::general_purpose::STANDARD.decode(payload_b64.trim()).ok()?;
  let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
  let root = value.as_object()?;
  let challenge = root.get("challenge")?.as_object()?;
  let parameters = challenge.get("parameters")?.as_object()?;
  if parameters.len() != PARAMETER_KEYS.len() || PARAMETER_KEYS.iter().any(|key| !parameters.contains_key(*key))
    {
    return None;
    }
  let solution = root.get("solution")?.as_object()?;
  let counter = solution.get("counter")?.as_u64()?;
  if counter > u64::from(u32::MAX)
    {
    return None;
    }
  Some(Parsed
    {
    algorithm: parameters.get("algorithm")?.as_str()?.to_string(),
    cost: parameters.get("cost")?.as_u64()?,
    expires_at: parameters.get("expiresAt")?.as_u64()?,
    key_length: usize::try_from(parameters.get("keyLength")?.as_u64()?).ok()?,
    key_prefix: parameters.get("keyPrefix")?.as_str()?.to_string(),
    nonce: hex32(parameters.get("nonce")?.as_str()?)?.to_string(),
    salt: hex32(parameters.get("salt")?.as_str()?)?.to_string(),
    signature: hex64(challenge.get("signature")?.as_str()?)?,
    counter: counter as u32,
    derived_key: hex64(solution.get("derivedKey")?.as_str()?)?,
    })
  }

/// 32 lowercase hex characters, or `None`.
fn hex32(value: &str) -> Option<&str>
  {
  if value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
    Some(value)
    }
  else
    {
    None
    }
  }

/// 64 lowercase hex characters, decoded.
fn hex64(value: &str) -> Option<Vec<u8>>
  {
  if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
    hex_decode(value)
    }
  else
    {
    None
    }
  }

/// HMAC-SHA-256 of `message` under `key`, as 32 raw bytes. Exposed so the
/// vector test can reproduce the signature byte for byte.
pub fn hmac(key: &[u8], message: &[u8]) -> [u8; 32]
  {
  let mut mac = HmacSha256::new_from_slice(key).expect("a 32 byte key is a valid hmac key");
  mac.update(message);
  let digest = mac.finalize().into_bytes();
  let mut out = [0u8; 32];
  out.copy_from_slice(&digest);
  out
  }

/// Lowercase hex of a byte slice (the nonce, the salt, the signature).
fn hex_of(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// Decode a lowercase hex string. Odd length or a non-hex digit is `None`.
fn hex_decode(value: &str) -> Option<Vec<u8>>
  {
  if !value.len().is_multiple_of(2)
    {
    return None;
    }
  let mut out = Vec::with_capacity(value.len() / 2);
  let bytes = value.as_bytes();
  for index in (0..bytes.len()).step_by(2)
    {
    let high = hex_nibble(bytes[index])?;
    let low = hex_nibble(bytes[index + 1])?;
    out.push((high << 4) | low);
    }
  Some(out)
  }

/// One lowercase hex digit, or `None`.
fn hex_nibble(byte: u8) -> Option<u8>
  {
  match byte
    {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    _ => None,
    }
  }

/// The current Unix time in whole seconds.
pub fn now_seconds() -> u64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// Review M5: a full used set evicts expired entries before it refuses.
  /// Only a set full of unexpired entries answers `Full`.
  #[test]
  fn captcha_used_set_evicts_expired()
    {
    let used = UsedSet::new();
    // The normal path: an entry that has not expired is accepted and kept.
    accept(&used, "live", 2_000, 1_000).expect("a live entry is accepted");
    assert_eq!(used.len(), 1);
    // Fill the set with entries that have already expired, then one more.
    {
    let mut guard = used.inner.lock().expect("lock");
    for n in 0..USED_SET_CAP
      {
      guard.insert(format!("old-{n}"), 500);
      }
    }
    assert!(used.len() > USED_SET_CAP, "the set holds more than the cap, all but one expired");
    // The next accept prunes the expired entries and takes the slot.
    accept(&used, "fresh", 3_000, 1_000).expect("expired entries are evicted first");
    assert_eq!(used.len(), 2, "only the two unexpired entries remain");
    // A set full of unexpired entries refuses, and evicts nothing.
    {
    let mut guard = used.inner.lock().expect("lock");
    guard.clear();
    for n in 0..USED_SET_CAP
      {
      guard.insert(format!("live-{n}"), 9_000);
      }
    }
    let err = accept(&used, "one-more", 9_000, 1_000).expect_err("full of unexpired");
    assert_eq!(err, CaptchaError::Full);
    assert_eq!(used.len(), USED_SET_CAP, "no unexpired entry was evicted");
    }
  }
