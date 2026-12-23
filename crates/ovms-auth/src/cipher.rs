// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! XChaCha20-Poly1305 for vehicle passwords and, later, TOTP secrets.
//! The nonce is 24 random bytes. AAD binds the row, for example `vehicle:<id>`.

use chacha20poly1305::
  {
  aead::Aead,
  KeyInit,
  XChaCha20Poly1305,
  XNonce,
  };
use zeroize::Zeroizing;

use crate::error::AuthError;
use crate::secret::random_bytes;

pub struct DataKey
  {
  key: Zeroizing<[u8; 32]>,
  }

impl std::fmt::Debug for DataKey
  {
  /// Redacted: the data key is never printed.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("***")
    }
  }

impl DataKey
  {
  /// A key from raw bytes; the caller's copy must be zeroized or moved in.
  pub fn new(bytes: [u8; 32]) -> Self
    {
    Self
      {
      key: Zeroizing::new(bytes),
      }
    }

  /// The raw key, for derivations that key another primitive with it
  /// (the CAPTCHA signing key, the TOTP recovery HMACs).
  pub fn bytes(&self) -> &[u8; 32]
    {
    &self.key
    }

  /// Seal `plaintext` with a fresh random nonce, bound to `aad` (the row it
  /// belongs to).
  pub fn seal(&self, aad: &str, plaintext: &[u8]) -> Result<([u8; 24], Vec<u8>), AuthError>
    {
    let cipher = XChaCha20Poly1305::new((&*self.key).into());
    let mut nonce = [0u8; 24];
    nonce.copy_from_slice(&random_bytes(24));
    let encrypted = cipher.encrypt(XNonce::from_slice(&nonce), chacha20poly1305::aead::Payload
      {
      msg: plaintext,
      aad: aad.as_bytes(),
      }).map_err(|_| AuthError::Invalid("encrypt".to_string()))?;
    Ok((nonce, encrypted))
    }

  /// Open a sealed value. A wrong AAD, nonce or ciphertext is refused; the
  /// plaintext is zeroized on drop.
  pub fn open(&self, aad: &str, nonce: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, AuthError>
    {
    if nonce.len() != 24
      {
      return Err(AuthError::Invalid("nonce".to_string()));
      }
    let cipher = XChaCha20Poly1305::new((&*self.key).into());
    let plain = cipher.decrypt(XNonce::from_slice(nonce), chacha20poly1305::aead::Payload
      {
      msg: ciphertext,
      aad: aad.as_bytes(),
      }).map_err(|_| AuthError::Invalid("decrypt".to_string()))?;
    Ok(Zeroizing::new(plain))
    }
  }

/// The AAD that binds a sealed vehicle password to its vehicle row.
pub fn vehicle_aad(vehicle_id: &str) -> String
  {
  format!("vehicle:{vehicle_id}")
  }

/// The AAD that binds a sealed TOTP secret to its account row.
pub fn totp_aad(user_id: i64) -> String
  {
  format!("totp:{user_id}")
  }
