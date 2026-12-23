// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Secret strings. `Debug` is always `***`.

use zeroize::Zeroizing;

/// 16 characters, typed into a module. No `0`, `O`, `1`, or `I`.
pub const MODULE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const VEHICLE_PASSWORD_LEN: usize = 16;

pub struct Secret(Zeroizing<String>);

impl Secret
  {
  /// Wrap a value; the caller's copy must be dropped or overwritten.
  pub fn new(value: String) -> Self
    {
    Self(Zeroizing::new(value))
    }

  /// The value, for the one place that needs it (a header, a response
  /// field). Never log it.
  pub fn expose(&self) -> &str
    {
    &self.0
    }

  /// Hand the value to another zeroizing wrapper.
  pub fn into_zeroizing(self) -> Zeroizing<String>
    {
    self.0
    }
  }

impl std::fmt::Debug for Secret
  {
  /// Redacted: secrets never reach a log or a panic message.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("***")
    }
  }

/// `len` characters of the module alphabet, from the OS CSPRNG. Module
/// passwords, API-key ids and secrets, recovery-code groups.
pub fn random_text(len: usize) -> String
  {
  let mut raw = vec![0u8; len];
  rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
  raw.into_iter().map(|byte| MODULE_ALPHABET[(byte as usize) % MODULE_ALPHABET.len()] as char).collect()
  }

/// `len` random bytes from the OS CSPRNG.
pub fn random_bytes(len: usize) -> Vec<u8>
  {
  let mut raw = vec![0u8; len];
  rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
  raw
  }

/// SHA-256, as 32 raw bytes: token and key hashes.
pub fn sha256(bytes: &[u8]) -> [u8; 32]
  {
  use sha2::Digest;
  let digest = sha2::Sha256::digest(bytes);
  let mut out = [0u8; 32];
  out.copy_from_slice(&digest);
  out
  }

/// Constant-time equality, for MACs and hashes a caller could probe
/// (SPEC §9.2). Different lengths answer `false` at once, which leaks
/// only the length, never a prefix match.
pub fn ct_eq(left: &[u8], right: &[u8]) -> bool
  {
  if left.len() != right.len()
    {
    return false;
    }
  left.iter().zip(right.iter()).fold(0u8, |acc, (one, other)| acc | (one ^ other)) == 0
  }

/// Base64url without padding: token and challenge encodings.
pub fn b64(bytes: &[u8]) -> String
  {
  use base64::Engine;
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
  }
