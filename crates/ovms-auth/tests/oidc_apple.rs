// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §9.2 (stage 8): the Apple client secret. Not a static string, but
//! the ES256 JWT the server signs with the private key of a `Sign in with
//! Apple` key (.p8) — verified here claim by claim against the mock
//! fixture's key, and cached until shortly before its `exp`.

use base64::Engine;
use ovms_auth::{clear_state_cookie, state_cookie};
use ovms_auth::
  {
  AppleSecret,
  OidcProviderConfig,
  Secret,
  APPLE_AUDIENCE,
  APPLE_SECRET_LIFETIME_SECS,
  APPLE_SECRET_MARGIN_SECS,
  };
use ovms_mockoidc::keys;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};

const TEAM: &str = "test-team-1234";
const KEY_ID: &str = keys::APPLE_KEY_ID;
const CLIENT_ID: &str = "com.example.ovms-signin";
const NOW: i64 = 1_800_000_000;

/// The public key of the fixture .p8, as a decoding key: the JWKS
/// components the token endpoint would serve for it.
fn fixture_decoding_key() -> jsonwebtoken::DecodingKey
  {
  let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &keys::apple_pkcs8(), &SystemRandom::new()).expect("the fixture .p8 parses");
  let point = ec.public_key().as_ref();
  let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
  jsonwebtoken::DecodingKey::from_ec_components(&engine.encode(&point[1..33]), &engine.encode(&point[33..65])).expect("the public point builds a key")
  }

/// The signed client secret must be the ES256 JWT Apple's token endpoint
/// expects: header `kid` = the key id and `alg` ES256; payload `iss` = the
/// team id, `iat` = now, `exp` = now + the full 180 days (Apple's cap),
/// `aud` = `https://appleid.apple.com`, `sub` = the client id. A provider
/// with a static secret keeps passing that secret verbatim — the JWT is
/// never invented for it.
#[test]
fn apple_client_secret_jwt_shape()
  {
  // The normal path first: the .p8 of the fixture signs the JWT.
  let apple = AppleSecret::new(TEAM, KEY_ID, Secret::new(keys::apple_p8_pem()), CLIENT_ID).expect("the fixture .p8 parses");
  let jwt = apple.secret(NOW).expect("the secret signs");
  // The header: ES256, the key id.
  let header = jsonwebtoken::decode_header(&jwt).expect("the JWT parses");
  assert_eq!(header.alg, jsonwebtoken::Algorithm::ES256, "the client secret is signed ES256");
  assert_eq!(header.kid.as_deref(), Some(KEY_ID), "the header names the key id");
  // The claims, signature verified against the fixture key's public point.
  let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::ES256);
  validation.set_issuer(&[TEAM]);
  validation.set_audience(&[APPLE_AUDIENCE]);
  validation.set_required_spec_claims(&["iss", "sub", "aud", "exp", "iat"]);
  let data: jsonwebtoken::TokenData<serde_json::Value> = jsonwebtoken::decode(&jwt, &fixture_decoding_key(), &validation).expect("the signature and claims verify");
  assert_eq!(data.claims["iss"], TEAM, "iss is the team id");
  assert_eq!(data.claims["sub"], CLIENT_ID, "sub is the client id");
  assert_eq!(data.claims["aud"], APPLE_AUDIENCE, "aud is Apple's token endpoint");
  assert_eq!(data.claims["iat"], NOW, "iat is now");
  assert_eq!(data.claims["exp"], NOW + APPLE_SECRET_LIFETIME_SECS, "exp is the full 180 days out");
  // A provider with a static secret passes it verbatim: no JWT is built.
  let provider = OidcProviderConfig
    {
    name: "google".to_string(),
    issuer: "https://accounts.google.com".to_string(),
    client_id: CLIENT_ID.to_string(),
    client_secret: Some(Secret::new("static-secret".to_string())),
    apple: None,
    };
  let secret = provider.client_secret_for(NOW).expect("the static secret resolves").expect("a static secret is configured");
  assert_eq!(secret, "static-secret", "the static secret goes to the token endpoint unchanged");
  assert!(!secret.contains('.'), "the static secret is not a JWT");
  }

/// The signed client secret is cached: the same call inside the re-sign
/// margin answers the same JWT (one signature, not one per exchange), and
/// only shortly before its `exp` is a fresh one signed — with a new `iat`
/// and `exp`, never the old one stretched.
#[test]
fn apple_client_secret_cached_until_near_expiry()
  {
  let apple = AppleSecret::new(TEAM, KEY_ID, Secret::new(keys::apple_p8_pem()), CLIENT_ID).expect("the fixture .p8 parses");
  let first = apple.secret(NOW).expect("the secret signs");
  assert_eq!(apple.secret(NOW).expect("cached"), first, "the same moment answers the cached JWT");
  assert_eq!(apple.secret(NOW + 1_000).expect("cached"), first, "a moment later still answers the cached JWT");
  // Inside the margin the cache holds: one second before the re-sign point.
  let last_usable = NOW + APPLE_SECRET_LIFETIME_SECS - APPLE_SECRET_MARGIN_SECS - 1;
  assert_eq!(apple.secret(last_usable).expect("cached"), first, "the cache holds until the margin");
  // Past the margin a fresh JWT is signed, with a fresh window.
  let renewed_at = NOW + APPLE_SECRET_LIFETIME_SECS - APPLE_SECRET_MARGIN_SECS;
  let second = apple.secret(renewed_at).expect("the secret re-signs");
  assert_ne!(second, first, "past the margin the JWT is re-signed, not reused");
  let data = jsonwebtoken::decode_header(&second).expect("the JWT parses");
  assert_eq!(data.alg, jsonwebtoken::Algorithm::ES256);
  let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::ES256);
  validation.set_issuer(&[TEAM]);
  validation.set_audience(&[APPLE_AUDIENCE]);
  validation.set_required_spec_claims(&["iss", "sub", "aud", "exp", "iat"]);
  let renewed: jsonwebtoken::TokenData<serde_json::Value> = jsonwebtoken::decode(&second, &fixture_decoding_key(), &validation).expect("the renewed JWT verifies");
  assert_eq!(renewed.claims["iat"], renewed_at, "the renewed JWT is signed at the renewal");
  assert_eq!(renewed.claims["exp"], renewed_at + APPLE_SECRET_LIFETIME_SECS, "the renewed JWT gets the full 180 days again");
  // The fresh one is then the cached one.
  assert_eq!(apple.secret(renewed_at + 1).expect("cached"), second, "the renewed JWT is cached in turn");
  }

/// Apple's `response_mode=form_post` callback is a cross-site POST from
/// Apple's page, so the state cookie must be SameSite=None; Secure on a TLS
/// listener (a Lax cookie is omitted by the browser and the callback reads
/// oidc_failed — live on dev, 2026-12-22). A plain-HTTP listener keeps Lax
/// because browsers refuse None without Secure.
#[test]
fn state_cookie_samesite_follows_the_listener()
  {
  let secure = state_cookie("state-value", true);
  assert!(secure.contains("SameSite=None"), "a TLS listener sends the cookie on Apple's cross-site POST: {secure}");
  assert!(secure.contains("Secure"), "None without Secure is refused by browsers: {secure}");
  assert!(secure.starts_with("ovms_oidc_state=state-value;"), "the value and flags stay: {secure}");
  let plain = state_cookie("state-value", false);
  assert!(plain.contains("SameSite=Lax"), "a plain-HTTP listener keeps Lax: {plain}");
  assert!(!plain.contains("Secure"), "no Secure attribute without TLS: {plain}");
  let cleared = clear_state_cookie(true);
  assert!(cleared.contains("SameSite=None; Secure"), "the clear matches the setter: {cleared}");
  let cleared_plain = clear_state_cookie(false);
  assert!(cleared_plain.contains("SameSite=Lax"), "the plain clear matches the setter: {cleared_plain}");
  }
