// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Browser sign-in for the app (SPEC §33.3): the in-memory one-time code
//! store, the S256 PKCE check, and the live `[auth] app_redirects` /
//! `app_code_seconds` values. Codes live in one process and are never
//! written to a store. The server never logs a code or a verifier.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::secret::
  {
  b64,
  ct_eq,
  random_bytes,
  sha256,
  };

/// SPEC §33.3: the store holds at most this many codes.
pub const APP_CODE_CAP: usize = 10_000;

/// SPEC §33.3: one user holds at most this many live codes; a new code
/// drops that user's own oldest, so one user cannot push another user's
/// codes out of the store.
pub const APP_CODES_PER_USER: usize = 10;

/// SPEC §12, §33.3: the default redirect of the OVMS-X app.
pub const APP_REDIRECT_DEFAULT: &str = "com.openvehicles.ovmsx:/sign-in";

/// SPEC §12, §33.3: the default life of a one-time code, in seconds.
pub const APP_CODE_SECONDS_DEFAULT: u64 = 60;

/// One issued code. The map is keyed by the SHA-256 of the code; the code
/// itself is never stored.
#[derive(Clone)]
pub struct AppCode
  {
  pub user_id: i64,
  pub challenge: String,
  pub session_hash: [u8; 32],
  pub auth_time: Option<i64>,
  pub expires_at: i64,
  }

/// The codes with their running number: the number tells the oldest, because
/// two codes can have the same time.
#[derive(Default)]
struct Codes
  {
  next: u64,
  map: HashMap<[u8; 32], (u64, AppCode)>,
  }

/// The bounded in-memory store of one-time codes (SPEC §33.3, §14).
pub struct AppCodeStore
  {
  inner: Mutex<Codes>,
  }

impl AppCodeStore
  {
  /// An empty store.
  pub fn new() -> Self
    {
    Self
      {
      inner: Mutex::new(Codes::default()),
      }
    }

  /// Insert a code. First the per-user cap: a user holds at most
  /// [`APP_CODES_PER_USER`] live codes, and a new one drops that user's own
  /// oldest. Then the store cap: at [`APP_CODE_CAP`], expired codes go
  /// first and then the oldest of any user (SPEC §33.3).
  pub fn insert(&self, hash: [u8; 32], entry: AppCode, now: i64)
    {
    let mut codes = self.inner.lock();
    codes.next += 1;
    let number = codes.next;
    let map = &mut codes.map;
    while map.values().filter(|(_, row)| row.user_id == entry.user_id).count() >= APP_CODES_PER_USER
      {
      let oldest = map.iter()
        .filter(|(_, (_, row))| row.user_id == entry.user_id)
        .min_by_key(|(_, (number, _))| *number)
        .map(|(key, _)| *key);
      match oldest
        {
        Some(key) =>
          {
          map.remove(&key);
          }
        None => break,
        }
      }
    if map.len() >= APP_CODE_CAP
      {
      map.retain(|_, (_, row)| row.expires_at > now);
      }
    while map.len() >= APP_CODE_CAP
      {
      let oldest = map.iter().min_by_key(|(_, (number, _))| *number).map(|(key, _)| *key);
      match oldest
        {
        Some(key) =>
          {
          map.remove(&key);
          }
        None => break,
        }
      }
    map.insert(hash, (number, entry));
    }

  /// Take a code out of the store. A missing hash is `None`. The caller
  /// decides whether an expired row still counts as a hit.
  pub fn take(&self, hash: &[u8; 32]) -> Option<AppCode>
    {
    self.inner.lock().map.remove(hash).map(|(_, code)| code)
    }
  }

/// A new one-time code: 32 random bytes in base64url (SPEC §33.3).
pub fn new_app_code() -> String
  {
  b64(&random_bytes(32))
  }

/// The SHA-256 of a code or a cookie, the form the store and the session
/// table keep.
pub fn hash_bytes(value: &str) -> [u8; 32]
  {
  sha256(value.as_bytes())
  }

/// The S256 challenge of a PKCE verifier: SHA-256, base64url without
/// padding (SPEC §33.3, RFC 7636).
pub fn pkce_s256(verifier: &str) -> String
  {
  b64(&sha256(verifier.as_bytes()))
  }

/// Whether `verifier` matches `challenge`, compared in constant time.
pub fn pkce_ok(verifier: &str, challenge: &str) -> bool
  {
  ct_eq(pkce_s256(verifier).as_bytes(), challenge.as_bytes())
  }

/// Whether `challenge` is 43 characters of base64url (SPEC §33.3).
pub fn challenge_ok(challenge: &str) -> bool
  {
  challenge.len() == 43 && challenge.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
  }

/// The live `[auth] app_redirects` and `app_code_seconds` of one process.
#[derive(Clone)]
pub struct AppSignIn
  {
  redirects: Arc<Vec<String>>,
  code_seconds: u64,
  }

impl AppSignIn
  {
  /// The SPEC defaults: the OVMS-X redirect, codes live 60 seconds.
  pub fn defaults() -> Self
    {
    Self
      {
      redirects: Arc::new(vec![APP_REDIRECT_DEFAULT.to_string()]),
      code_seconds: APP_CODE_SECONDS_DEFAULT,
      }
    }

  /// Replace the live values. An empty redirect list turns the feature off.
  pub fn new(redirects: Vec<String>, code_seconds: u64) -> Self
    {
    Self
      {
      redirects: Arc::new(redirects),
      code_seconds,
      }
    }

  /// Whether browser sign-in is on: `[auth] app_redirects` is not empty.
  pub fn enabled(&self) -> bool
    {
    !self.redirects.is_empty()
    }

  /// Whether `redirect` is exactly an entry of `[auth] app_redirects`.
  pub fn allows(&self, redirect: &str) -> bool
    {
    self.redirects.iter().any(|entry| entry == redirect)
    }

  /// The life of a new code, in seconds.
  pub fn code_seconds(&self) -> u64
    {
    self.code_seconds
    }
  }
