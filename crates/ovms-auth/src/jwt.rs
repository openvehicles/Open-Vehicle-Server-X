// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! EdDSA (Ed25519) access tokens via `jsonwebtoken`. 15 minutes.
//!
//! The contract names the claims and not the issuer or audience. Those are
//! `iss = ovms-server-x` and `aud = ovms-api-v2`.

use std::time::
  {
  Duration,
  SystemTime,
  UNIX_EPOCH,
  };

use jsonwebtoken::
  {
  decode,
  encode,
  Algorithm,
  DecodingKey,
  EncodingKey,
  Header,
  Validation,
  };
use serde::
  {
  Deserialize,
  Serialize,
  };

use crate::error::AuthError;
use crate::secret::Secret;

pub const ISSUER: &str = "ovms-server-x";
pub const AUDIENCE: &str = "ovms-api-v2";
pub const ACCESS_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims
  {
  pub iss: String,
  pub aud: String,
  /// SPEC §9.2: the user id, as a decimal string. The check resolves the id
  /// in the registry, so a token of a deleted account is refused even when
  /// the name has been re-created.
  pub sub: String,
  pub exp: i64,
  pub iat: i64,
  pub jti: String,
  pub scope: String,
  /// The id of the refresh-token family the token belongs to (SPEC §9.2).
  /// `None` on a token minted before this claim existed.
  pub sid: Option<String>,
  /// Unix seconds of the last interactive credential check of the family
  /// (SPEC §9.2). `None` on a token minted before this claim existed; that
  /// counts as too old.
  pub auth_time: Option<i64>,
  }

pub struct JwtKey
  {
  encoding: EncodingKey,
  decoding: DecodingKey,
  }

impl std::fmt::Debug for JwtKey
  {
  /// Redacted: the signing key is never printed.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("***")
    }
  }

impl JwtKey
  {
  /// The key pair from a 32-byte seed, expanded to the Ed25519 PKCS#8
  /// form; the public half becomes the decoding key.
  pub fn from_seed(seed: &[u8; 32]) -> Result<Self, AuthError>
    {
    let der = pkcs8(seed);
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).map_err(|_| AuthError::Invalid("jwt key".to_string()))?;
    let public = ring::signature::KeyPair::public_key(&pair).as_ref().to_vec();
    let encoding = EncodingKey::from_ed_der(&der);
    let decoding = DecodingKey::from_ed_der(&public);
    Ok(Self
      {
      encoding,
      decoding,
      })
    }

  /// Signs a plain access token: the full access TTL, no family claims.
  pub fn sign(&self, id: i64, scope: &str, ttl: Duration) -> Result<(Secret, Claims), AuthError>
    {
    self.sign_for(id, scope, ttl, None, None)
    }

  /// Signs an access token carrying the user id in `sub`, the family id
  /// (`sid`) and the family's `auth_time` (SPEC §9.2). `sid` and `auth_time`
  /// are `None` for a token minted outside a sign-in or refresh.
  pub fn sign_for(&self, id: i64, scope: &str, ttl: Duration, sid: Option<&str>, auth_time: Option<i64>) -> Result<(Secret, Claims), AuthError>
    {
    let now = unix_now();
    let claims = Claims
      {
      iss: ISSUER.to_string(),
      aud: AUDIENCE.to_string(),
      sub: id.to_string(),
      iat: now,
      exp: now.saturating_add(i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX)),
      jti: uuid::Uuid::now_v7().to_string(),
      scope: scope.to_string(),
      sid: sid.map(str::to_string),
      auth_time,
      };
    self.encode(&claims)
    }

  /// Encode any claims set (tests build stale and wrong-audience tokens
  /// with it).
  pub fn encode(&self, claims: &Claims) -> Result<(Secret, Claims), AuthError>
    {
    let token = encode(&Header::new(Algorithm::EdDSA), claims, &self.encoding).map_err(|err| AuthError::Invalid(err.to_string()))?;
    Ok((Secret::new(token), claims.clone()))
    }

  /// Verify a token: EdDSA only, issuer and audience pinned, the required
  /// claims checked, 5 seconds of leeway. Anything else is a bad credential.
  pub fn open(&self, token: &str) -> Result<Claims, AuthError>
    {
    let mut validation = Validation::new(Algorithm::EdDSA);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[AUDIENCE]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.leeway = 5;
    let data = decode::<Claims>(token, &self.decoding, &validation).map_err(|_| AuthError::InvalidCredentials)?;
    Ok(data.claims)
    }
  }

impl Clone for Claims
  {
  /// Hand-written so the doc comments on the fields travel with the type;
  /// identical to the derived clone.
  fn clone(&self) -> Self
    {
    Self
      {
      iss: self.iss.clone(),
      aud: self.aud.clone(),
      sub: self.sub.clone(),
      exp: self.exp,
      iat: self.iat,
      jti: self.jti.clone(),
      scope: self.scope.clone(),
      sid: self.sid.clone(),
      auth_time: self.auth_time,
      }
    }
  }

/// Unix seconds for the `iat`/`exp` claims.
fn unix_now() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_secs() as i64).unwrap_or(0)
  }

/// PKCS#8 v1 prefix for an Ed25519 seed (RFC 8410).
fn pkcs8(seed: &[u8; 32]) -> Vec<u8>
  {
  let mut der = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
  der.extend_from_slice(seed);
  der
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn sign_verify_expired_and_wrong_audience()
    {
    let key = JwtKey::from_seed(&[7u8; 32]).expect("key");
    let (token, _) = key.sign(41, "read", ACCESS_TTL).expect("sign");
    let claims = key.open(token.expose()).expect("open");
    assert_eq!(claims.sub, "41", "sub is the user id (SPEC §9.2)");
    assert_eq!(claims.aud, AUDIENCE);
    let (expired, _) = key.sign(41, "read", Duration::from_secs(0)).expect("expired sign");
    // exp == iat, which is already in the past by the time verify runs, or equal.
    // Force a past exp.
    let mut stale = claims.clone();
    stale.exp = 1;
    stale.jti = "old".to_string();
    let (stale_token, _) = key.encode(&stale).expect("stale");
    assert!(key.open(stale_token.expose()).is_err());
    let mut other = claims.clone();
    other.aud = "elsewhere".to_string();
    other.jti = "other".to_string();
    let (bad, _) = key.encode(&other).expect("bad aud");
    assert!(key.open(bad.expose()).is_err());
    let _ = expired;
    }
  }
