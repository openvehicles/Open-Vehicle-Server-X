// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Provider tokens. APNS signs an ES256 JWT per session (prototype
//! `push.rs:1519`); FCM exchanges an RS256 service-account assertion for an
//! access token (prototype `push.rs:1531`). Both are cached and refreshed
//! before they expire, so a send never signs on the hot path twice.

use std::time::
  {
  Duration,
  Instant,
  };

use base64::Engine;
use parking_lot::Mutex;
use tokio::sync::Mutex as AsyncMutex;
use ring::rand::SystemRandom;
use ring::signature::
  {
  EcdsaKeyPair,
  RsaKeyPair,
  ECDSA_P256_SHA256_FIXED_SIGNING,
  RSA_PKCS1_SHA256,
  };
use serde_json::
  {
  json,
  Value,
  };

use crate::settings::PushSettings;

const TOKEN_LIFE: Duration = Duration::from_secs(50 * 60);
const BODY_CAP: usize = 64 * 1024;

struct Cached
  {
  value: String,
  until: Instant,
  }

/// The signed provider tokens, shared by every worker.
pub struct Tokens
  {
  apns: Mutex<Option<Cached>>,
  fcm: Mutex<Option<(Cached, String)>>,
  /// One exchange at a time. Workers that miss the cache await this same
  /// token instead of each posting to the token endpoint (review 3, S18).
  fcm_flight: AsyncMutex<()>,
  rng: SystemRandom,
  }

impl Tokens
  {
  pub fn new() -> Self
    {
    Self
      {
      apns: Mutex::new(None),
      fcm: Mutex::new(None),
      fcm_flight: AsyncMutex::new(()),
      rng: SystemRandom::new(),
      }
    }

  /// Drop cached tokens. A reload of the key files calls this.
  pub fn clear(&self)
    {
    *self.apns.lock() = None;
    *self.fcm.lock() = None;
    }

  /// The APNS provider token, or `None` when the key cannot be read.
  pub fn apns(&self, settings: &PushSettings) -> Option<String>
    {
    let apns = settings.apns.as_ref()?;
    {
    let slot = self.apns.lock();
    if let Some(cached) = slot.as_ref()
      && cached.until > Instant::now()
      {
      return Some(cached.value.clone());
      }
    }
    let jwt = sign_apns(&apns.key_pem, &apns.key_id, &apns.team_id, &self.rng)?;
    *self.apns.lock() = Some(Cached { value: jwt.clone(), until: Instant::now() + TOKEN_LIFE });
    Some(jwt)
    }

  /// Drop the cached FCM access token. A 403 from a send means the token (or
  /// the key behind it) was refused, so the next attempt must re-authenticate
  /// instead of reusing it for the rest of its 50 minutes (review 3, S18).
  pub fn drop_fcm(&self)
    {
    *self.fcm.lock() = None;
    }

  /// `(access_token, project_id)`, exchanging the assertion when the cache
  /// is cold. `None` when FCM is not configured or the exchange failed.
  ///
  /// The exchange is single-flight: the first worker to miss the cache posts,
  /// and every other worker waits and then reads what it stored.
  pub async fn fcm(&self, settings: &PushSettings, http: &reqwest::Client) -> Option<(String, String)>
    {
    let fcm = settings.fcm.as_ref()?;
    if let Some(hit) = self.fcm_cached()
      {
      return Some(hit);
      }
    let _flight = self.fcm_flight.lock().await;
    if let Some(hit) = self.fcm_cached()
      {
      return Some(hit);
      }
    let assertion = sign_fcm(&fcm.client_email, &fcm.token_uri, &fcm.private_key, &self.rng)?;
    let response = http
      .post(&fcm.token_uri)
      .timeout(Duration::from_secs(10))
      .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", assertion.as_str())])
      .send()
      .await
      .ok()?;
    if !response.status().is_success()
      {
      tracing::warn!(target: "push", "fcm token exchange refused");
      return None;
      }
    let text = read_capped(response, BODY_CAP).await.ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let access = value.get("access_token").and_then(Value::as_str)?.to_string();
    *self.fcm.lock() = Some((Cached { value: access.clone(), until: Instant::now() + TOKEN_LIFE }, fcm.project_id.clone()));
    Some((access, fcm.project_id.clone()))
    }

  fn fcm_cached(&self) -> Option<(String, String)>
    {
    let slot = self.fcm.lock();
    let (cached, project) = slot.as_ref()?;
    if cached.until > Instant::now()
      {
      Some((cached.value.clone(), project.clone()))
      }
    else
      {
      None
      }
    }
  }

async fn read_capped(response: reqwest::Response, cap: usize) -> Result<String, ()>
  {
  let bytes = response.bytes().await.map_err(|_| ())?;
  if bytes.len() > cap
    {
    return Err(());
    }
  String::from_utf8(bytes.to_vec()).map_err(|_| ())
  }

fn sign_apns(pem: &str, key_id: &str, team_id: &str, rng: &SystemRandom) -> Option<String>
  {
  let der = pem_der(pem)?;
  let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, rng).ok()?;
  let now = unix_now();
  let header = serde_json::to_vec(&json!({"alg": "ES256", "kid": key_id})).ok()?;
  let claims = serde_json::to_vec(&json!({"iss": team_id, "iat": now})).ok()?;
  let signing = format!("{}.{}", b64url(&header), b64url(&claims));
  let signature = key.sign(rng, signing.as_bytes()).ok()?;
  Some(format!("{signing}.{}", b64url(signature.as_ref())))
  }

fn sign_fcm(email: &str, token_uri: &str, private_key: &str, rng: &SystemRandom) -> Option<String>
  {
  let der = pem_der(private_key)?;
  let key = RsaKeyPair::from_pkcs8(&der).ok()?;
  let now = unix_now();
  let header = serde_json::to_vec(&json!({"alg": "RS256", "typ": "JWT"})).ok()?;
  let claims = serde_json::to_vec(&json!(
    {
    "iss": email,
    "scope": "https://www.googleapis.com/auth/firebase.messaging",
    "aud": token_uri,
    "iat": now,
    "exp": now.saturating_add(3600),
    }
  ))
    .ok()?;
  let signing = format!("{}.{}", b64url(&header), b64url(&claims));
  let mut signature = vec![0u8; key.public().modulus_len()];
  key.sign(&RSA_PKCS1_SHA256, rng, signing.as_bytes(), &mut signature).ok()?;
  Some(format!("{signing}.{}", b64url(&signature)))
  }

fn pem_der(text: &str) -> Option<Vec<u8>>
  {
  let mut body = String::new();
  for line in text.lines()
    {
    let line = line.trim();
    if line.is_empty() || line.starts_with("-----")
      {
      continue;
      }
    body.push_str(line);
    }
  base64::engine::general_purpose::STANDARD.decode(body).ok()
  }

fn b64url(bytes: &[u8]) -> String
  {
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
  }

fn unix_now() -> i64
  {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| i64::try_from(time.as_secs()).unwrap_or(i64::MAX)).unwrap_or(0)
  }
