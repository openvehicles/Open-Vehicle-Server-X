// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Signed one-click unsubscribe tokens (SPEC section 26.6 and 26.14, RFC
//! 8058). A mail carries `List-Unsubscribe:
//! <{public_url}/discuss/unsubscribe?t=…>` with `List-Unsubscribe-Post:
//! List-Unsubscribe=One-Click`; the URL's token is an HMAC-SHA-256 over the
//! user, the target and an expiry, URL-safe base64, valid one year. A
//! tampered or expired token is refused. The signing key is derived from
//! `[auth] data_key_file` with the label below, the same HMAC derivation the
//! CAPTCHA signing key uses (`crates/ovms-auth/src/captcha.rs`,
//! `signing_key`).
//!
//! A token names a thread or a category (SPEC §26.14). A thread token is
//! not valid for a category and a category token is not valid for a thread:
//! the kind is part of the signed body, so one cannot be read as the other.
//! A token signed before the kind byte existed is a thread token, and it
//! keeps working.
//!
//! No reply by email (SPEC section 26.6): the only way back from a mail is
//! this link, and it only unfollows.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use ovms_store::DiscussStore;
use sha2::Sha256;

/// The HMAC message that derives the signing key from the data key.
const KEY_LABEL: &[u8] = b"ovms discuss unsubscribe v1";

/// SPEC section 26.6: the token is valid one year.
pub const TOKEN_TTL_MS: i64 = 365 * 24 * 60 * 60 * 1000;

/// The payload of a thread token signed before the kind byte: user id,
/// thread id and expiry, 8 bytes each.
const LEGACY_BODY_BYTES: usize = 24;

/// The payload of a current token: the legacy body plus one kind byte.
const BODY_BYTES: usize = 25;

const TAG_BYTES: usize = 32;

/// The kind byte of a thread token.
const KIND_THREAD: u8 = 0;

/// The kind byte of a category token.
const KIND_CATEGORY: u8 = 1;

/// The kind byte of a digest token (SPEC §31 L10): the one-click link of a
/// digest turns the recipient's `category_mail` off.
const KIND_SETTINGS: u8 = 2;

type HmacSha256 = Hmac<Sha256>;

/// What a token unfollows (SPEC §26.6, §26.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target
  {
  /// A followed thread.
  Thread(i64),
  /// A followed category.
  Category(i64),
  /// Nothing followed: the digest's unsubscribe, which turns the user's
  /// `category_mail` to `off` (SPEC §31 L10).
  Settings,
  }

impl Target
  {
  /// The kind byte inside the signed body.
  fn kind(self) -> u8
    {
    match self
      {
      Self::Thread(_) => KIND_THREAD,
      Self::Category(_) => KIND_CATEGORY,
      Self::Settings => KIND_SETTINGS,
      }
    }

  /// The id the token names; a settings token has none.
  fn id(self) -> i64
    {
    match self
      {
      Self::Thread(id) | Self::Category(id) => id,
      // A digest token names no target; the id field stays zero.
      Self::Settings => 0,
      }
    }

  /// The name the confirm page shows (SPEC §26.14): a category names
  /// itself, a thread does not.
  pub fn category_name(self, name: &str) -> Option<&str>
    {
    match self
      {
      Self::Category(_) => Some(name),
      Self::Thread(_) | Self::Settings => None,
      }
    }
  }

/// Why a token was refused: wrong length, wrong base64, a tampered tag, or
/// an expired one. Every reason answers the HTTP caller the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

impl std::fmt::Display for Invalid
  {
  /// The one message every refusal shows (SPEC §26.14: the reason is not
  /// disclosed).
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("the unsubscribe link is invalid or expired")
    }
  }

impl std::error::Error for Invalid {}

/// The 32-byte signing key: HMAC-SHA-256 of `ovms discuss unsubscribe v1`,
/// keyed with the bytes of `[auth] data_key_file`.
pub fn derive_key(data_key: &[u8]) -> [u8; 32]
  {
  let mut mac = HmacSha256::new_from_slice(data_key).expect("hmac accepts a key of any length");
  mac.update(KEY_LABEL);
  let digest = mac.finalize().into_bytes();
  let mut out = [0u8; 32];
  out.copy_from_slice(&digest);
  out
  }

/// The tag over the payload body.
/// The HMAC-SHA-256 tag over the payload body.
fn tag(key: &[u8; 32], body: &[u8]) -> [u8; TAG_BYTES]
  {
  let mut mac = HmacSha256::new_from_slice(key).expect("a 32 byte key is a valid hmac key");
  mac.update(body);
  mac.finalize().into_bytes().into()
  }

/// Sign one unsubscribe: the token for `(user_id, target)` that expires at
/// `expires_ms` (Unix ms). URL-safe base64, no padding, so it is safe in a
/// URL query.
pub fn sign_target(key: &[u8; 32], user_id: i64, target: Target, expires_ms: i64) -> String
  {
  let mut payload = Vec::with_capacity(BODY_BYTES + TAG_BYTES);
  payload.extend_from_slice(&user_id.to_be_bytes());
  payload.extend_from_slice(&target.id().to_be_bytes());
  payload.extend_from_slice(&expires_ms.to_be_bytes());
  payload.push(target.kind());
  payload.extend_from_slice(&tag(key, &payload[..BODY_BYTES]));
  URL_SAFE_NO_PAD.encode(payload)
  }

/// A thread token, the shape every forum mail used before a token could
/// name a category (SPEC §26.6). Kept so a token already in a sent mail
/// still unfollows, and so a caller that only knows threads keeps working.
pub fn sign_thread(key: &[u8; 32], user_id: i64, thread_id: i64, expires_ms: i64) -> String
  {
  sign_target(key, user_id, Target::Thread(thread_id), expires_ms)
  }

/// The thread-token signature the forum mail and the tests used before a
/// token could name a category. A thread token, exactly [`sign_thread`].
pub fn sign(key: &[u8; 32], user_id: i64, thread_id: i64, expires_ms: i64) -> String
  {
  sign_thread(key, user_id, thread_id, expires_ms)
  }

/// A category token (SPEC §26.14): the one-click link unfollows the
/// category, not a thread.
pub fn sign_category(key: &[u8; 32], user_id: i64, category_id: i64, expires_ms: i64) -> String
  {
  sign_target(key, user_id, Target::Category(category_id), expires_ms)
  }

/// A digest token (SPEC §31 L10): the one-click link of a digest turns the
/// recipient's `category_mail` off. It names no thread or category.
pub fn sign_settings(key: &[u8; 32], user_id: i64, expires_ms: i64) -> String
  {
  sign_target(key, user_id, Target::Settings, expires_ms)
  }

/// Check a token: the signature must match, the token must not be expired
/// at `now_ms`. Answers the user and what the token unfollows. A token
/// signed before the kind byte is a thread token.
pub fn verify(key: &[u8; 32], token: &str, now_ms: i64) -> Result<(i64, Target), Invalid>
  {
  let payload = URL_SAFE_NO_PAD.decode(token.trim()).map_err(|_| Invalid)?;
  let (body_len, kind) = match payload.len()
    {
    len if len == LEGACY_BODY_BYTES + TAG_BYTES => (LEGACY_BODY_BYTES, KIND_THREAD),
    len if len == BODY_BYTES + TAG_BYTES => (BODY_BYTES, payload[LEGACY_BODY_BYTES]),
    _ => return Err(Invalid),
    };
  let (body, given) = payload.split_at(body_len);
  // Constant-time verify of the tag: a tampered token is refused. The kind
  // byte is inside the signed body, so a thread token cannot be read as a
  // category token.
  let mut mac = HmacSha256::new_from_slice(key).expect("a 32 byte key is a valid hmac key");
  mac.update(body);
  mac.verify_slice(given).map_err(|_| Invalid)?;
  let user_id = i64::from_be_bytes(body[0..8].try_into().expect("8 bytes"));
  let id = i64::from_be_bytes(body[8..16].try_into().expect("8 bytes"));
  let expires_ms = i64::from_be_bytes(body[16..24].try_into().expect("8 bytes"));
  if now_ms >= expires_ms
    {
    return Err(Invalid);
    }
  let target = match kind
    {
    KIND_THREAD => Target::Thread(id),
    KIND_CATEGORY => Target::Category(id),
    KIND_SETTINGS => Target::Settings,
    _ => return Err(Invalid),
    };
  Ok((user_id, target))
  }

/// The `List-Unsubscribe` URL of a token (SPEC section 26.6).
pub fn unsubscribe_url(public_url: &str, token: &str) -> String
  {
  let base = public_url.trim_end_matches('/');
  format!("{base}/discuss/unsubscribe?t={token}")
  }

/// What a valid token unfollows, for the confirm page (SPEC §26.14). The
/// title comes back with either token, so the page can name the thread or
/// the category. An invalid token is `Err`.
pub async fn describe(store: &DiscussStore, key: &[u8; 32], token: &str) -> Result<(i64, Target, Option<String>), Invalid>
  {
  let now = ovms_store::unix_ms();
  let (user_id, target) = verify(key, token, now)?;
  let name = match target
    {
    Target::Category(id) => store.category(id).await.ok().flatten().map(|category| category.title),
    Target::Thread(id) => store.thread(id).await.ok().flatten().map(|thread| thread.title),
    // A digest token names no thread or category (SPEC §31 L10).
    Target::Settings => None,
    };
  Ok((user_id, target, name))
  }

/// RFC 8058 one-click unsubscribe: the `POST` handler calls this. A valid,
/// unexpired token unfollows the thread or the category it names, or — for
/// a digest token (SPEC §31 L10) — turns the user's `category_mail` off;
/// unfollowing is idempotent, so a thread or category deleted in the
/// meantime still answers `Ok` (SPEC section 26.6, 26.14).
pub async fn unsubscribe_one_click(store: &DiscussStore, key: &[u8; 32], token: &str) -> Result<Target, Invalid>
  {
  let now = ovms_store::unix_ms();
  let (user_id, target) = verify(key, token, now)?;
  let outcome = match target
    {
    Target::Thread(thread_id) => store.unfollow_thread(user_id, thread_id).await,
    Target::Category(category_id) => store.unfollow_category(user_id, category_id).await,
    Target::Settings =>
      {
      // L10: the digest's unsubscribe sets `category_mail` to `off` and
      // leaves `forum_mail` and the queue flag as they are.
      match store.settings(user_id).await
        {
        Ok(settings) =>
          {
          store
            .set_settings(user_id, &ovms_store::NewSettings
              {
              forum_mail: settings.forum_mail,
              queue_mail: settings.queue_mail,
              category_mail: Some(ovms_store::CategoryMail::Off),
              })
            .await
            .map(|_| ())
          }
        Err(err) => Err(err),
        }
      }
    };
  outcome.map_err(|_| Invalid)?;
  Ok(target)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn derive_key_is_labelled()
    {
    // The derivation is the CAPTCHA style: keyed with the data key, over
    // the label. Two data keys derive different keys; the same key is
    // stable.
    let first = derive_key(b"data key one");
    let second = derive_key(b"data key two");
    assert_ne!(first, second);
    assert_eq!(first, derive_key(b"data key one"));
    }

  #[test]
  fn a_thread_token_is_not_a_category_token()
    {
    // SPEC §26.14: the same key and the same expiry, and a token for a
    // thread is not valid for a category.
    let key = derive_key(b"data key");
    let thread = sign_target(&key, 7, Target::Thread(11), 1_000);
    let category = sign_target(&key, 7, Target::Category(11), 1_000);
    assert_ne!(thread, category, "the kind byte changes the token");
    assert_eq!(verify(&key, &thread, 0).expect("thread"), (7, Target::Thread(11)));
    assert_eq!(verify(&key, &category, 0).expect("category"), (7, Target::Category(11)));
    }

  #[test]
  fn a_token_signed_before_the_kind_byte_is_a_thread_token()
    {
    // A mail sent before a token could name a category carries the 24-byte
    // body. It keeps working, and it unfollows the thread.
    let key = derive_key(b"data key");
    let mut payload = Vec::new();
    payload.extend_from_slice(&7i64.to_be_bytes());
    payload.extend_from_slice(&11i64.to_be_bytes());
    payload.extend_from_slice(&1_000i64.to_be_bytes());
    payload.extend_from_slice(&tag(&key, &payload));
    let token = URL_SAFE_NO_PAD.encode(payload);
    assert_eq!(verify(&key, &token, 0).expect("legacy"), (7, Target::Thread(11)));
    }

  #[test]
  fn a_digest_token_names_the_settings_target()
    {
    // SPEC §31 L10: the digest's one-click link carries a third kind; a
    // thread token cannot be read as it, and it back again.
    let key = derive_key(b"data key");
    let digest = sign_settings(&key, 7, 1_000);
    assert_eq!(verify(&key, &digest, 0).expect("digest"), (7, Target::Settings));
    let thread = sign_target(&key, 7, Target::Thread(0), 1_000);
    assert_ne!(digest, thread, "the kind byte separates a digest token from a thread token with the same ids");
    }
  }
