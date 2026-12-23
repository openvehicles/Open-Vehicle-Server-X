// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! OIDC external identity sign-in (SPEC §9.2): the `[[auth.oidc]]`
//! provider set, the authorization code flow with PKCE, the `state`/`nonce`
//! ceremony store, discovery, the token exchange, and the ID token
//! verification.
//!
//! The ceremony store is bounded and single-use, exactly like the passkey
//! challenge store: entries expire after [`OIDC_STATE_TTL_MS`] and the map
//! is capped at [`OIDC_STATE_CAP`] (SPEC §14: no unbounded map keyed by
//! client input — the `state` values here are server-issued, but abandoned
//! ceremonies must not grow the map either).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::AuthError;
use crate::secret::{b64, random_bytes, sha256, Secret};

/// The `state` cookie: short-lived, HttpOnly, bound to the browser (the
/// contract: "`state` is bound to a short-lived cookie").
pub const OIDC_STATE_COOKIE: &str = "ovms_oidc_state";

/// The contract's "~10 min" for the state cookie; the ceremony entry lives
/// exactly as long.
pub const OIDC_STATE_TTL_MS: i64 = 10 * 60 * 1000;

/// The cap of the ceremony map (SPEC §14: no unbounded growth). Over the
/// cap the oldest entry is evicted.
pub const OIDC_STATE_CAP: usize = 4096;

/// The `scope` sent to the provider: OpenID plus the email claim.
const OIDC_SCOPE: &str = "openid email";

/// The `aud` of the Apple client-secret JWT: Apple's token endpoint.
pub const APPLE_AUDIENCE: &str = "https://appleid.apple.com";

/// The `exp` of the Apple client-secret JWT: the full 180 days Apple
/// allows out from `iat` (SPEC §9.2, stage 8).
pub const APPLE_SECRET_LIFETIME_SECS: i64 = 180 * 24 * 60 * 60;

/// The cached client-secret JWT is used until this many seconds before
/// its `exp`, then re-signed with a fresh `iat` and `exp`. A cached secret
/// is never stretched past the 180-day cap.
pub const APPLE_SECRET_MARGIN_SECS: i64 = 24 * 60 * 60;

/// The Apple client secret (SPEC §9.2, stage 8): not a static string, but
/// the ES256 JWT the server signs with the private key of a `Sign in with
/// Apple` key (.p8) — header `kid` = the key id, `alg` ES256; payload
/// `iss` = team id, `iat` = now, `exp` = now + 180 days, `aud` = Apple's
/// token-endpoint URL, `sub` = the client id (the Services id). The signed
/// JWT is cached until shortly before its `exp`, then re-signed; the
/// private key itself is parsed once, at configuration time.
pub struct AppleSecret
  {
  inner: Arc<AppleSecretKey>,
  }

struct AppleSecretKey
  {
  team_id: String,
  key_id: String,
  client_id: String,
  key: jsonwebtoken::EncodingKey,
  cached: Mutex<Option<(String, i64)>>,
  }

impl Clone for AppleSecret
  {
  /// Shares the parsed key and cache behind the `Arc`.
  fn clone(&self) -> Self
    {
    Self
      {
      inner: self.inner.clone(),
      }
    }
  }

#[derive(Serialize)]
struct AppleSecretClaims<'a>
  {
  iss: &'a str,
  iat: i64,
  exp: i64,
  aud: &'a str,
  sub: &'a str,
  }

impl AppleSecret
  {
  /// Parse the .p8 private key (PEM PKCS#8, ES256/P-256 — what the Apple
  /// Developer account downloads). A key that does not parse refuses the
  /// configuration, exactly as any other unreadable secret does.
  pub fn new(team_id: &str, key_id: &str, key: Secret, client_id: &str) -> Result<Self, String>
    {
    let parsed = jsonwebtoken::EncodingKey::from_ec_pem(key.expose().as_bytes())
      .map_err(|err| format!("auth.oidc: the Sign in with Apple key is not a usable ES256 private key (PEM PKCS#8 .p8): {err}"))?;
    Ok(Self
      {
      inner: Arc::new(AppleSecretKey
        {
        team_id: team_id.to_string(),
        key_id: key_id.to_string(),
        client_id: client_id.to_string(),
        key: parsed,
        cached: Mutex::new(None),
        }),
      })
    }

  /// The client secret the token endpoint sees: the signed JWT, from the
  /// cache while it stays usable past the re-sign margin, a fresh
  /// signature otherwise. Signing failure is `Unavailable` — the identity
  /// provider is configured but cannot be answered.
  pub fn secret(&self, now: i64) -> Result<String, AuthError>
    {
    let mut cached = self.inner.cached.lock();
    if let Some((jwt, exp)) = cached.as_ref()
      && now < exp - APPLE_SECRET_MARGIN_SECS
      {
      return Ok(jwt.clone());
      }
    let claims = AppleSecretClaims
      {
      iss: &self.inner.team_id,
      iat: now,
      exp: now + APPLE_SECRET_LIFETIME_SECS,
      aud: APPLE_AUDIENCE,
      sub: &self.inner.client_id,
      };
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::ES256);
    header.kid = Some(self.inner.key_id.clone());
    let jwt = jsonwebtoken::encode(&header, &claims, &self.inner.key).map_err(|err|
      {
      tracing::warn!(target: "auth", "oidc: the Sign in with Apple client secret could not be signed: {err}");
      AuthError::Unavailable
      })?;
    *cached = Some((jwt.clone(), now + APPLE_SECRET_LIFETIME_SECS));
    Ok(jwt)
    }
  }

/// Seconds since the Unix epoch, the clock the client-secret JWT's `iat`
/// and `exp` live on.
fn now_secs() -> i64
  {
  std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_secs() as i64).unwrap_or(0)
  }

/// One `[[auth.oidc]]` provider, with the client secret already read from
/// `client_secret_file` (SPEC §12: secrets are file paths, never inline; an
/// empty path means a public client with no secret). A provider that names
/// `team_id`, `key_id` and `key_file` instead carries an [`AppleSecret`]
/// and signs its client secret as the ES256 JWT above.
pub struct OidcProviderConfig
  {
  pub name: String,
  pub issuer: String,
  pub client_id: String,
  pub client_secret: Option<Secret>,
  pub apple: Option<AppleSecret>,
  }

impl Clone for OidcProviderConfig
  {
  /// Deep clone of the static secret (fresh zeroizing copy), shared
  /// `AppleSecret` behind its `Arc`.
  fn clone(&self) -> Self
    {
    Self
      {
      name: self.name.clone(),
      issuer: self.issuer.clone(),
      client_id: self.client_id.clone(),
      client_secret: self.client_secret.as_ref().map(|secret| Secret::new(secret.expose().to_string())),
      apple: self.apple.clone(),
      }
    }
  }

impl OidcProviderConfig
  {
  /// The client secret the token endpoint sees (SPEC §9.2): the static
  /// secret when one is configured, else the signed Apple client-secret
  /// JWT. `now` is seconds since the Unix epoch.
  pub fn client_secret_for(&self, now: i64) -> Result<Option<String>, AuthError>
    {
    if let Some(apple) = &self.apple
      {
      return Ok(Some(apple.secret(now)?));
      }
    Ok(self.client_secret.as_ref().map(|secret| secret.expose().to_string()))
    }
  }

/// The configured provider set plus the public URL the redirect URIs are
/// built from. The set exists only when `http.public_url` is set (SPEC
/// §9.1: without it OIDC stays disabled and the operations answer 404).
#[derive(Clone)]
pub struct OidcSet
  {
  pub public_url: String,
  pub providers: Vec<OidcProviderConfig>,
  }

impl OidcSet
  {
  /// The provider of one name, or `None` (`404 oidc_not_found`).
  pub fn get(&self, name: &str) -> Option<&OidcProviderConfig>
    {
    self.providers.iter().find(|provider| provider.name == name)
    }

  /// The provider names for `api.get`'s `auth.oidc`, sorted.
  pub fn names(&self) -> Vec<String>
    {
    let mut names: Vec<String> = self.providers.iter().map(|provider| provider.name.clone()).collect();
    names.sort();
    names
    }

  /// The callback URL the provider redirects back to (SPEC §9.2: the
  /// `redirect_uri` is `<public_url>/api/v2/auth/oidc/<provider>/callback`).
  pub fn redirect_uri(&self, name: &str) -> String
    {
    format!("{}/api/v2/auth/oidc/{}/callback", self.public_url.trim_end_matches('/'), name)
    }
  }

/// What `auth.oidc.start` hands the handler: the redirect URL and the
/// `state` value for the cookie.
pub struct OidcStartOut
  {
  pub state: String,
  pub authorize_url: String,
  }

/// The verified profile the handler resolves against the accounts. `email`
/// is lower-cased when the provider returned one; `email_verified` is true
/// only when the provider marked the address verified (SPEC §9.2: an email
/// is trusted only if the provider marks it verified).
pub struct OidcProfile
  {
  pub provider: String,
  pub subject: String,
  pub email: Option<String>,
  pub email_verified: bool,
  pub return_to: String,
  }

/// The `state` cookie: HttpOnly, `Path=/`, the ~10 min TTL, Secure when the
/// listener is TLS (the contract's SetCookie header). SameSite: Apple's
/// `response_mode=form_post` callback is a cross-site POST from Apple's
/// page (live on dev, 2026-12-22: the browser omitted a Lax cookie, the
/// callback saw no state and answered oidc_failed). Lax survives only
/// top-level safe navigations — Google's redirect GET — so a TLS listener
/// needs SameSite=None; Secure, which the POST carries. A plain-HTTP
/// listener keeps Lax: browsers refuse None without Secure.
pub fn state_cookie(value: &str, secure: bool) -> String
  {
  format!(
    "{OIDC_STATE_COOKIE}={value}; HttpOnly; SameSite={}; Path=/; Max-Age={}{}",
    if secure
      {
      "None"
    }
    else
      {
      "Lax"
    },
    OIDC_STATE_TTL_MS / 1000,
    if secure
      {
      "; Secure"
    }
    else
      {
      ""
    }
    )
  }

/// A `Set-Cookie` that clears the state cookie: the callback spends the
/// ceremony, so the browser must drop the cookie with it. Same SameSite
/// logic as the setter, so it clears what was set.
pub fn clear_state_cookie(secure: bool) -> String
  {
  format!(
    "{OIDC_STATE_COOKIE}=; HttpOnly; SameSite={}; Path=/; Max-Age=0",
    if secure
      {
      "None; Secure"
    }
    else
      {
      "Lax"
    },
    )
  }

/// A random URL-safe token (43 characters): the `state` and the `nonce`.
fn new_token() -> String
  {
  b64(&random_bytes(32))
  }

/// The PKCE pair (RFC 7636): the verifier is random and secret, the
/// challenge is its S256 hash and travels with the authorize request.
fn pkce() -> (String, String)
  {
  let verifier = new_token();
  let challenge = b64(&sha256(verifier.as_bytes()));
  (verifier, challenge)
  }

/// The outbound client: a ten-second timeout and no redirects (the token
/// endpoint must answer directly; a redirect there is not trusted).
fn http_client() -> Result<reqwest::Client, AuthError>
  {
  reqwest::Client::builder()
    .timeout(Duration::from_secs(10))
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .map_err(|err| AuthError::Invalid(format!("oidc http client: {err}")))
  }

/// One ceremony in flight, keyed by the `state` value.
pub(crate) struct Pending
  {
  pub provider: String,
  pub nonce: String,
  pub verifier: String,
  pub return_to: String,
  pub token_endpoint: String,
  pub jwks_uri: String,
  pub userinfo_endpoint: Option<String>,
  pub expires_at: i64,
  }

/// The server-side ceremony state, keyed by the `state` value. `take` is
/// single-use: an entry is spent by the first callback that names it,
/// whether or not that callback succeeds.
pub(crate) struct StateStore
  {
  entries: Mutex<HashMap<String, Pending>>,
  }

impl StateStore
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
  pub fn insert(&self, state: String, pending: Pending, now_ms: i64)
    {
    let mut entries = self.entries.lock();
    entries.retain(|_, entry| entry.expires_at > now_ms);
    while entries.len() >= OIDC_STATE_CAP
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
    entries.insert(state, pending);
    }

  /// Take an entry out, spent or expired. `None` for an unknown, spent, or
  /// expired `state`.
  pub fn take(&self, state: &str, now_ms: i64) -> Option<Pending>
    {
    let mut entries = self.entries.lock();
    entries.retain(|_, entry| entry.expires_at > now_ms);
    entries.remove(state)
    }
  }

/// The parts of the discovery document the flow uses. Relative endpoint
/// URLs are resolved against the issuer (the contract accepts both).
pub(crate) struct Discovery
  {
  pub authorization_endpoint: String,
  pub token_endpoint: String,
  pub jwks_uri: String,
  pub userinfo_endpoint: Option<String>,
  }

#[derive(Deserialize)]
struct DiscoveryDoc
  {
  issuer: Option<String>,
  authorization_endpoint: String,
  token_endpoint: String,
  jwks_uri: String,
  #[serde(default)]
  userinfo_endpoint: Option<String>,
  }

/// Fetch and check the discovery document. The `issuer` it declares must
/// match the configured issuer (trailing slash aside) — a mismatch means
/// the URL does not name this provider.
async fn discover(client: &reqwest::Client, issuer: &str) -> Result<Discovery, AuthError>
  {
  let url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
  let doc: DiscoveryDoc = get_json(client, &url).await?;
  let declared = doc.issuer.as_deref().unwrap_or("").trim_end_matches('/');
  if declared != issuer.trim_end_matches('/')
    {
    tracing::warn!(target: "auth", "oidc: the issuer at {url} does not match the configuration");
    return Err(AuthError::Unavailable);
    }
  Ok(Discovery
    {
    authorization_endpoint: resolve(&doc.authorization_endpoint, issuer),
    token_endpoint: resolve(&doc.token_endpoint, issuer),
    jwks_uri: resolve(&doc.jwks_uri, issuer),
    userinfo_endpoint: doc.userinfo_endpoint.map(|endpoint| resolve(&endpoint, issuer)),
    })
  }

/// Absolute endpoint URLs pass through; relative ones join the issuer.
fn resolve(endpoint: &str, issuer: &str) -> String
  {
  if endpoint.starts_with("http://") || endpoint.starts_with("https://")
    {
    endpoint.to_string()
    }
  else
    {
    format!("{}/{}", issuer.trim_end_matches('/'), endpoint.trim_start_matches('/'))
    }
  }

/// Fetch a JSON document. The reqwest client carries no `json` feature (the
/// workspace keeps it minimal), so the body is read as text and parsed here,
/// exactly as the demo car's weather client does.
async fn get_json<T: serde::de::DeserializeOwned>(client: &reqwest::Client, url: &str) -> Result<T, AuthError>
  {
  let response = client.get(url).send().await.map_err(|_| AuthError::Unavailable)?;
  if !response.status().is_success()
    {
    tracing::warn!(target: "auth", "oidc: {url} answered {}", response.status());
    return Err(AuthError::Unavailable);
    }
  let text = response.text().await.map_err(|_| AuthError::Unavailable)?;
  serde_json::from_str(&text).map_err(|err|
    {
    tracing::warn!(target: "auth", "oidc: {url} did not answer JSON: {err}");
    AuthError::Unavailable
    })
  }

/// The authorize URL: the code flow with PKCE (S256), the `state`, the
/// `nonce`, and the `scope` of OpenID plus email. The query is built as a
/// list and encoded per value, so a space in the scope never lands raw in
/// the URL (an unencoded space is not a valid URI, and the redirect must be
/// one). Apple mode additionally asks for `response_mode=form_post`: Apple
/// requires it whenever the name or email scope is requested (live on dev,
/// 2026-12-22: `invalid_request - response_mode must be form_post when
/// name or email scope is requested`), and its authorize page then POSTs
/// the code to the callback — the POST callback the router already answers.
fn authorize_url(set: &OidcSet, provider: &OidcProviderConfig, discovery: &Discovery, state: &str, nonce: &str, challenge: &str) -> String
  {
  let mut query = [
    ("response_type", "code"),
    ("client_id", provider.client_id.as_str()),
    ("redirect_uri", &set.redirect_uri(&provider.name)),
    ("scope", OIDC_SCOPE),
    ("state", state),
    ("nonce", nonce),
    ("code_challenge", challenge),
    ("code_challenge_method", "S256"),
    ]
    .iter()
    .map(|(name, value)| format!("{name}={}", encode(value)))
    .collect::<Vec<_>>();
  if provider.apple.is_some()
    {
    query.push("response_mode=form_post".to_string());
    }
  let query = query.join("&");
  format!("{}?{query}", discovery.authorization_endpoint)
  }

/// Percent-encode a query value: everything but the RFC 3986 unreserved
/// set.
fn encode(value: &str) -> String
  {
  let mut out = String::with_capacity(value.len());
  for byte in value.bytes()
    {
    match byte
      {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
      _ => out.push_str(&format!("%{byte:02X}")),
      }
    }
  out
  }

struct TokenOut
  {
  id_token: String,
  access_token: Option<String>,
  }

/// Exchange the authorization code at the token endpoint, with the PKCE
/// verifier and the client credentials. The provider refusing the code (a
/// spent code, a wrong verifier) is `oidc_failed`; a network failure is
/// `Unavailable`.
async fn exchange(client: &reqwest::Client, provider: &OidcProviderConfig, set: &OidcSet, pending: &Pending, code: &str) -> Result<TokenOut, AuthError>
  {
  let mut form: Vec<(&str, String)> = vec![
    ("grant_type", "authorization_code".to_string()),
    ("code", code.to_string()),
    ("redirect_uri", set.redirect_uri(&provider.name)),
    ("client_id", provider.client_id.clone()),
    ("code_verifier", pending.verifier.clone()),
    ];
  // The static secret when one is configured; the Apple client-secret
  // JWT, signed (or taken from the cache) now, when the provider carries
  // the .p8 keys (SPEC §9.2, stage 8).
  if let Some(secret) = provider.client_secret_for(now_secs())?
    {
    form.push(("client_secret", secret));
    }
  let response = client.post(&pending.token_endpoint).form(&form).send().await.map_err(|err|
    {
    tracing::warn!(target: "auth", "oidc: the token endpoint of {} is not reachable: {err}", provider.name);
    AuthError::Unavailable
    })?;
  if !response.status().is_success()
    {
    // The provider's problem document says why the exchange was refused
    // (a spent code, a wrong redirect, a rejected client secret). It is
    // the only diagnostic for a live failure — log it, never show it to
    // the user (SPEC §9.2: the callback reads neutral and asks to start
    // the sign-in again). The body is peer-claimed text: control
    // characters are escaped and it is cut to 512 characters, like the
    // sibling `error_description` log.
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    tracing::warn!(target: "auth", "oidc: the token endpoint of {} refused the exchange: {status} {}", provider.name, ovms_core::truncate_peer_text(&text, 512));
    return Err(AuthError::OidcFailed);
    }
  let text = response.text().await.map_err(|_| AuthError::OidcFailed)?;
  let body: Value = serde_json::from_str(&text).map_err(|err|
    {
    tracing::warn!(target: "auth", "oidc: the token endpoint of {} answered non-JSON: {err}", provider.name);
    AuthError::OidcFailed
    })?;
  let id_token = body
    .get("id_token")
    .and_then(Value::as_str)
    .filter(|text| !text.is_empty())
    .ok_or(AuthError::OidcFailed)?;
  Ok(TokenOut
    {
    id_token: id_token.to_string(),
    access_token: body.get("access_token").and_then(Value::as_str).map(str::to_string),
    })
  }

/// One key of the issuer's JWKS, as far as the verification needs it.
#[derive(Deserialize)]
pub(crate) struct JwkKey
  {
  kty: String,
  #[serde(default)]
  kid: Option<String>,
  #[serde(default)]
  n: Option<String>,
  #[serde(default)]
  e: Option<String>,
  #[serde(default)]
  x: Option<String>,
  #[serde(default)]
  y: Option<String>,
  }

#[derive(Deserialize)]
struct JwkDoc
  {
  keys: Vec<JwkKey>,
  }

/// Fetch the issuer's JWKS document.
pub(crate) async fn fetch_jwks(client: &reqwest::Client, url: &str) -> Result<Vec<JwkKey>, AuthError>
  {
  let doc: JwkDoc = get_json(client, url).await?;
  Ok(doc.keys)
  }

/// The ID token claims the flow reads. `email_verified` is kept as a raw
/// JSON value: the JSON `true` or the string `"true"` marks an address
/// verified — Apple signs the claim as the string, not the boolean (SPEC
/// §9.2, stage 8) — and every other value, the string `"false"` included,
/// leaves it unverified (the contract: an email is trusted only if the
/// provider marks it verified).
#[derive(Deserialize)]
struct IdClaims
  {
  sub: String,
  #[serde(default)]
  nonce: Option<String>,
  #[serde(default)]
  email: Option<String>,
  #[serde(default)]
  email_verified: Option<Value>,
  }

/// Verify the ID token: the signature against the issuer's JWKS (the key
/// named by `kid`, or the first key of the matching family), then `iss`,
/// `aud`, `exp` and `sub` (jsonwebtoken), and the `nonce` of the ceremony.
/// The RS and ES families are the only ones accepted — `none` and the HMAC
/// family are never trusted (key confusion).
fn verify_id_token(token: &str, jwks: &[JwkKey], provider: &OidcProviderConfig, issuer: &str, nonce: &str) -> Result<IdClaims, AuthError>
  {
  let header = jsonwebtoken::decode_header(token).map_err(|_| AuthError::OidcFailed)?;
  let alg = header.alg;
  let family = match alg
    {
    jsonwebtoken::Algorithm::RS256 | jsonwebtoken::Algorithm::RS384 | jsonwebtoken::Algorithm::RS512 => "RSA",
    jsonwebtoken::Algorithm::ES256 | jsonwebtoken::Algorithm::ES384 => "EC",
    _ => return Err(AuthError::OidcFailed),
    };
  let key = match header.kid.as_deref()
    {
    Some(kid) => jwks.iter().find(|item| item.kid.as_deref() == Some(kid)),
    None => jwks.iter().find(|item| item.kty == family),
    }
    .filter(|item| item.kty == family)
    .ok_or(AuthError::OidcFailed)?;
  let decoding = match family
    {
    "RSA" => match (&key.n, &key.e)
      {
      (Some(n), Some(e)) => jsonwebtoken::DecodingKey::from_rsa_components(n, e),
      _ => return Err(AuthError::OidcFailed),
      },
    _ => match (&key.x, &key.y)
      {
      (Some(x), Some(y)) => jsonwebtoken::DecodingKey::from_ec_components(x, y),
      _ => return Err(AuthError::OidcFailed),
      },
    }
    .map_err(|_| AuthError::OidcFailed)?;
  let mut validation = jsonwebtoken::Validation::new(alg);
  validation.set_issuer(&[issuer.trim_end_matches('/')]);
  validation.set_audience(&[provider.client_id.as_str()]);
  validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
  let data: jsonwebtoken::TokenData<IdClaims> = jsonwebtoken::decode(token, &decoding, &validation).map_err(|err|
    {
    tracing::debug!(target: "auth", "oidc: the ID token of {} failed verification: {err}", provider.name);
    AuthError::OidcFailed
    })?;
  if data.claims.nonce.as_deref() != Some(nonce)
    {
    return Err(AuthError::OidcFailed);
    }
  if data.claims.sub.is_empty()
    {
    return Err(AuthError::OidcFailed);
    }
  Ok(data.claims)
  }

/// The userinfo endpoint's answer, as far as the flow needs it.
#[derive(Deserialize)]
struct UserinfoOut
  {
  #[serde(default)]
  sub: Option<String>,
  #[serde(default)]
  email: Option<String>,
  #[serde(default)]
  email_verified: Option<Value>,
  }

/// The fallback email source: the userinfo endpoint, when the ID token
/// carries no verified address. The `sub` must match the ID token's — an
/// answer about another subject is not trusted.
async fn fetch_userinfo(client: &reqwest::Client, url: &str, access_token: &str) -> Result<UserinfoOut, AuthError>
  {
  let response = client.get(url).bearer_auth(access_token).send().await.map_err(|_| AuthError::Unavailable)?;
  if !response.status().is_success()
    {
    return Err(AuthError::OidcFailed);
    }
  let text = response.text().await.map_err(|_| AuthError::OidcFailed)?;
  serde_json::from_str(&text).map_err(|_| AuthError::OidcFailed)
  }

/// The address as the store and the account matching want it: trimmed,
/// lower-cased, and within the store's bound. `None` when the value is not
/// an address at all.
fn clean_email(value: &str) -> Option<String>
  {
  let email = value.trim().to_ascii_lowercase();
  if email.is_empty() || email.len() > 254 || !email.contains('@') || email.chars().any(|c| c.is_whitespace() || c.is_control())
    {
    None
    }
  else
    {
    Some(email)
    }
  }

/// The verified mark of the ID token's `email_verified` claim: the JSON
/// `true`, or the string `"true"` — the exact form Apple signs (SPEC §9.2,
/// stage 8). Any other value — the string `"false"`, a differently cased
/// or spelled string, a number, a missing claim — is unverified. The
/// userinfo answer is read by its own stricter rule below (the JSON
/// `true` only).
fn email_verified_claim(value: Option<&Value>) -> bool
  {
  match value
    {
    Some(Value::Bool(true)) => true,
    Some(Value::String(text)) => text == "true",
    _ => false,
    }
  }

/// The verified profile of one completed ceremony: the code was exchanged
/// here, and the ID token was verified against the issuer's JWKS. The
/// caller owns the ceremony state (it was taken from the state store).
pub(crate) async fn complete(client: &reqwest::Client, set: &OidcSet, provider: &OidcProviderConfig, pending: &Pending, code: &str) -> Result<OidcProfile, AuthError>
  {
  let tokens = exchange(client, provider, set, pending, code).await?;
  let jwks = fetch_jwks(client, &pending.jwks_uri).await?;
  let claims = verify_id_token(&tokens.id_token, &jwks, provider, &provider.issuer, &pending.nonce)?;
  let subject = claims.sub.clone();
  // The email is trusted only when the provider marks it verified — from
  // the ID token, or from the userinfo endpoint under the same mark.
  // Apple has no userinfo endpoint: there the `sub`, `email` and
  // `email_verified` of the validated ID token are the only source, and
  // the fallback below stays out because the discovery document advertises
  // no userinfo endpoint (SPEC §9.2, stage 8).
  let id_email = claims.email.as_deref().and_then(clean_email);
  let id_verified = email_verified_claim(claims.email_verified.as_ref());
  let mut email = id_email;
  let mut verified = id_verified;
  if !verified
    && let (Some(url), Some(access)) = (&pending.userinfo_endpoint, tokens.access_token.as_deref())
    && let Ok(info) = fetch_userinfo(client, url, access).await
    && info.sub.as_deref() == Some(subject.as_str())
    && info.email_verified.as_ref() == Some(&Value::Bool(true))
    && let Some(clean) = info.email.as_deref().and_then(clean_email)
    {
    email = Some(clean);
    verified = true;
    }
  Ok(OidcProfile
    {
    provider: provider.name.clone(),
    subject,
    email,
    email_verified: verified,
    return_to: pending.return_to.clone(),
    })
  }

/// Everything `auth.oidc.start` needs from the discovery document and the
/// fresh PKCE pair, so `service` can store the ceremony and hand back the
/// redirect. Returns the authorize URL plus the values to persist.
pub(crate) struct BeginOut
  {
  pub authorize_url: String,
  pub nonce: String,
  pub verifier: String,
  pub token_endpoint: String,
  pub jwks_uri: String,
  pub userinfo_endpoint: Option<String>,
  }

/// Start one ceremony: fetch the discovery document and build the authorize
/// URL with the PKCE challenge. The caller stores the ceremony behind the
/// `state` it generated.
pub(crate) async fn begin(set: &OidcSet, provider: &OidcProviderConfig, state: &str, nonce: &str, verifier: &str, challenge: &str) -> Result<BeginOut, AuthError>
  {
  let client = http_client()?;
  let discovery = discover(&client, &provider.issuer).await?;
  let authorize_url = authorize_url(set, provider, &discovery, state, nonce, challenge);
  Ok(BeginOut
    {
    authorize_url,
    nonce: nonce.to_string(),
    verifier: verifier.to_string(),
    token_endpoint: discovery.token_endpoint,
    jwks_uri: discovery.jwks_uri,
    userinfo_endpoint: discovery.userinfo_endpoint,
    })
  }

/// A fresh `state`, `nonce`, and PKCE pair for one ceremony.
pub(crate) fn fresh() -> (String, String, String, String)
  {
  let state = new_token();
  let nonce = new_token();
  let (verifier, challenge) = pkce();
  (state, nonce, verifier, challenge)
  }

/// Build the client the flow uses; exposed so `service` can pass one
/// client through both the start and the callback.
pub(crate) fn client() -> Result<reqwest::Client, AuthError>
  {
  http_client()
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The verified mark of the ID token's `email_verified` claim: the JSON
  /// `true` and the exact string `"true"` (Apple's form, stage 8) mark the
  /// address verified; every other value — `"false"`, a cased variant, a
  /// number, nothing — does not.
  #[test]
  fn email_verified_claim_forms()
    {
    assert!(email_verified_claim(Some(&Value::Bool(true))), "the JSON true marks verified");
    assert!(email_verified_claim(Some(&Value::String("true".to_string()))), "the string \"true\" marks verified");
    for unverified in
      [
      Value::Bool(false),
      Value::String("false".to_string()),
      Value::String("TRUE".to_string()),
      Value::String("True".to_string()),
      Value::String("yes".to_string()),
      Value::String(String::new()),
      Value::from(1),
      Value::Null,
      ]
      {
      assert!(!email_verified_claim(Some(&unverified)), "{unverified} must not mark verified");
      }
    assert!(!email_verified_claim(None), "a missing claim is unverified");
    }
  }