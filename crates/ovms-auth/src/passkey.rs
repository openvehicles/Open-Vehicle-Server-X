// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Passkeys (SPEC §9.2): the WebAuthn relying party built from the config,
//! the ceremony state between `options` and `verify`/`create`, and the
//! stored-credential encoding. The verification itself runs in `service`
//! behind the hashing queue (SPEC §6: WebAuthn verification is CPU-heavy
//! work).
//!
//! The challenge store is bounded: entries expire after
//! [`PASSKEY_CHALLENGE_TTL_MS`] and the map is capped at
//! [`PASSKEY_CHALLENGE_CAP`] entries (SPEC §14: no unbounded map keyed by
//! client input — the ids here are server-issued, but abandoned ceremonies
//! must not grow the map either).

use std::collections::HashMap;

use base64::Engine;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use webauthn_rs::prelude::{
  DiscoverableAuthentication, Passkey, PasskeyRegistration, Url,
  Webauthn, WebauthnBuilder, WebauthnError,
};

use crate::error::AuthError;
use crate::secret::{b64, random_bytes};

/// SPEC §9.2 / the contract: a challenge lives five minutes, once.
pub const PASSKEY_CHALLENGE_TTL_MS: i64 = 5 * 60 * 1000;

/// The cap of the ceremony map (SPEC §14: no unbounded growth). Over the
/// cap the oldest entry is evicted.
pub const PASSKEY_CHALLENGE_CAP: usize = 4096;

/// The WebAuthn user handle: random bytes per account (decision D3-7),
/// stored in `users.webauthn_user_handle` (migration 0003), never shown or
/// logged.
pub const WEBAUTHN_HANDLE_LEN: usize = 16;

/// One ceremony in flight, paired to its `challenge_id`.
pub(crate) enum Ceremony
  {
  /// A registration started by an account; `me.passkeys.create` must come
  /// from the same account.
  Register
    {
    user_id: i64,
    state: PasskeyRegistration,
    },
  /// A usernameless sign-in: the user is resolved from the credential at
  /// verify time (SPEC §9.2: discoverable credentials).
  Discoverable
    {
    state: DiscoverableAuthentication,
    },
  }

struct Entry
  {
  ceremony: Ceremony,
  expires_at: i64,
}

/// The server-side ceremony state, keyed by the `challenge_id` handed to the
/// client. `take` is single-use: an entry is spent by the first verify or
/// create that names it, whether or not that verification succeeds.
pub(crate) struct ChallengeStore
  {
  entries: Mutex<HashMap<String, Entry>>,
  }

impl ChallengeStore
  {
  /// An empty ceremony store.
  pub fn new() -> Self
    {
    Self
      {
      entries: Mutex::new(HashMap::new()),
      }
    }

  /// Insert a fresh entry, dropping expired ones and evicting the oldest
  /// when the map is over the cap.
  pub fn insert(&self, challenge_id: String, ceremony: Ceremony, now_ms: i64)
    {
    let mut entries = self.entries.lock();
    entries.retain(|_, entry| entry.expires_at > now_ms);
    while entries.len() >= PASSKEY_CHALLENGE_CAP
      {
      let oldest = entries
        .iter()
        .min_by_key(|(_, entry)| entry.expires_at)
        .map(|(key, _)| key.clone());
      match oldest
        {
        Some(key) =>
          {
          entries.remove(&key);
          }
        None => break,
        }
      }
    entries.insert(
      challenge_id,
      Entry
        {
        ceremony,
        expires_at: now_ms + PASSKEY_CHALLENGE_TTL_MS,
        },
      );
    }

  /// Take an entry out, spent or expired. `None` for an unknown, spent, or
  /// expired `challenge_id`.
  pub fn take(&self, challenge_id: &str, now_ms: i64) -> Option<Ceremony>
    {
    let mut entries = self.entries.lock();
    let entry = entries.remove(challenge_id)?;
    if entry.expires_at <= now_ms
      {
      None
      }
    else
      {
      Some(entry.ceremony)
      }
    }
  }

impl Default for ChallengeStore
  {
  /// An empty ceremony store.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// Build the relying party from `http.public_url` and `http.server.public_name`
/// (SPEC §9.2). `None` disables passkeys: the public URL is unset (SPEC §9.1;
/// the server logs the one WARN), unparseable, or its host is not a domain
/// WebAuthn accepts as an rp_id — an IP address is not, and the crate's
/// builder refuses it, so an IP-based deployment gets the disabled answer
/// rather than credentials that cannot verify.
pub(crate) fn build_webauthn(public_url: &str, public_name: &str) -> Option<Webauthn>
  {
  if public_url.trim().is_empty()
    {
    return None;
    }
  let url = match Url::parse(public_url.trim())
    {
    Ok(url) => url,
    Err(_) =>
      {
      tracing::warn!(target: "config", "http.public_url is not a valid URL; passkeys stay disabled");
      return None;
      }
    };
  let rp_id = match url.host_str()
    {
    Some(host) if !host.is_empty() => host,
    _ =>
      {
      tracing::warn!(target: "config", "http.public_url has no host; passkeys stay disabled");
      return None;
      }
    };
  match WebauthnBuilder::new(rp_id, &url)
    {
    Ok(builder) =>
      {
      match builder.rp_name(public_name).build()
        {
        Ok(webauthn) => Some(webauthn),
        Err(err) =>
          {
          tracing::warn!(target: "config", "the passkey relying party could not be built: {err}");
          None
          }
        }
      }
    Err(_) =>
      {
      tracing::warn!(target: "config", "the http.public_url host is not a WebAuthn rp_id domain; passkeys stay disabled");
      None
      }
    }
  }

/// A fresh, unguessable `challenge_id` for a ceremony (the contract's
/// `ch_` prefix).
pub fn new_challenge_id() -> String
  {
  format!("ch_{}", b64(&random_bytes(16)))
}

/// The stored passkey id: the WebAuthn credential id, base64url without
/// padding. URL-safe, so it travels in a path unchanged.
pub(crate) fn passkey_id(cred_id: &[u8]) -> String
  {
  b64(cred_id)
}

/// The credential id of a stored passkey id.
pub(crate) fn cred_id(passkey_id: &str) -> Result<Vec<u8>, AuthError>
  {
  base64::engine::general_purpose::URL_SAFE_NO_PAD
    .decode(passkey_id)
    .map_err(|_| AuthError::PasskeyInvalid)
  }

/// The stored form of a credential: the serialised `webauthn-rs` `Passkey`
/// (the crate documents it as safe to persist). The public key stays inside.
pub(crate) fn encode_credential(passkey: &Passkey) -> Result<Vec<u8>, AuthError>
  {
  serde_json::to_vec(passkey).map_err(|err|
    {
    tracing::error!(target: "auth", "passkey credential serialisation failed: {err}");
    AuthError::Unavailable
    })
  }

/// The stored form back into a `Passkey`. An unreadable blob is a server-side
/// data problem, not a client error, but the ceremony cannot continue.
pub(crate) fn decode_credential(bytes: &[u8]) -> Result<Passkey, AuthError>
  {
  serde_json::from_slice(bytes).map_err(|_| AuthError::PasskeyInvalid)
}

/// The options member of `auth.passkey.options`: the challenge response as
/// produced by the crate, for `navigator.credentials.create()`/`get()`.
pub(crate) fn options_json<T: Serialize>(options: &T) -> Result<Value, AuthError>
  {
  serde_json::to_value(options).map_err(|err|
    {
    tracing::error!(target: "auth", "passkey options serialisation failed: {err}");
    AuthError::Unavailable
    })
  }

/// Review Q-w3-1: SPEC §9.2 requires usernameless sign-in, which needs the
/// credential to be discoverable. webauthn-rs 0.6's `start_passkey_registration`
/// hard-codes `require_resident_key(false)` in the options it generates, and
/// its ceremony state is crate-private, so the flag cannot be set through
/// the public API; the generated registration options are corrected here
/// instead: the client is told `residentKey: "required"` (and the legacy
/// `requireResidentKey` with it), so the browser stores a discoverable
/// credential. The finish path does not read the flag — webauthn-rs ignores
/// it at verification — so this changes only what the client is told, which
/// is exactly the part that was wrong. A body without the selection member
/// is a shape drift, refused rather than sent non-discoverable.
pub(crate) fn require_discoverable(options: &Value) -> Result<Value, AuthError>
  {
  let mut options = options.clone();
  let selection = options
    .get_mut("publicKey")
    .and_then(|public_key| public_key.get_mut("authenticatorSelection"))
    .and_then(|selection| selection.as_object_mut())
    .ok_or_else(||
      {
      tracing::error!(target: "auth", "the passkey registration options carry no authenticator selection");
      AuthError::Unavailable
      })?;
  selection.insert("residentKey".to_string(), Value::String("required".to_string()));
  selection.insert("requireResidentKey".to_string(), Value::Bool(true));
  Ok(options)
  }

/// Map a failed verification to the refusal. A regressed counter (clone
/// suspicion) is logged as a warning and refused like any other failure; the
/// stored credential is kept, so the genuine device — whose counter is ahead
/// — still signs in, while the copy is locked out.
pub(crate) fn verification_failed(err: WebauthnError) -> AuthError
  {
  if matches!(err, WebauthnError::CredentialPossibleCompromise)
    {
    tracing::warn!(target: "auth", "a passkey counter regressed; the sign-in is refused");
    }
  else
    {
    tracing::debug!(target: "auth", "passkey verification failed: {err}");
    }
  AuthError::PasskeyInvalid
  }