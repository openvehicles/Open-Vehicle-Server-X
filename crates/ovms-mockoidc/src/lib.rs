// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A local mock OIDC issuer: the test fixture for the OIDC sign-in tests
//! and the e2e gate (SPEC §9.2). It serves the discovery document, the
//! authorize endpoint, the token endpoint, the userinfo endpoint, and a
//! fixed JWKS with one RSA and one EC key — exactly the shape a real
//! provider answers with, so the server's OIDC client is exercised end to
//! end without a network.
//!
//! The issuer is a throwaway test fixture: it signs with fixed, embedded
//! test keys (see `keys`), it has no persistence, and it exposes a `/_mock`
//! control endpoint so a test or the gate can flip the knobs between
//! flows — whether the email is verified, which subject is issued, the
//! signing algorithm, and a fault to inject (a tampered signature, a wrong
//! nonce, a wrong audience, a wrong issuer, an expired token).
//!
//! The HTTP layer is a minimal hand-rolled HTTP/1.1 server over aTokio's
//! `TcpListener`: the endpoints are simple (JSON and form bodies, 302
//! redirects), so the fixture stays dependency-light — `tokio`, `ring`,
//! `serde_json`, and `base64`, all already in the workspace.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use parking_lot::Mutex;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair as _, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256};
use sha2::{Digest, Sha256};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub mod keys;

/// What the issuer is configured with: the port to bind (0 picks a free
/// one), the client id the server presents, and the optional client secret
/// the token endpoint checks. In the Apple mode (`apple` set) the issuer
/// stands in for Apple (stage 8): no userinfo route in the discovery
/// document, the authorize endpoint answers with the form_post page, and
/// the token endpoint accepts only a client secret that is a valid ES256
/// client-secret JWT — signed with the fixed Apple test key of
/// [`crate::keys`], `kid` = the key id, `iss` = the team id, `sub` = the
/// client id, `aud` = `https://appleid.apple.com`.
pub struct MockConfig
  {
  pub port: u16,
  pub client_id: String,
  pub client_secret: Option<String>,
  pub apple: Option<MockApple>,
  }

/// The Apple-mode expectations the token endpoint checks the
/// client-secret JWT against.
pub struct MockApple
  {
  pub team_id: String,
  pub key_id: String,
  }

/// The knobs a flow's identity answer is built from. `subject` and `email`
/// are what the issuer vouches for; `email_verified` is whether the email
/// is marked verified; `alg` is RS256 or ES256; `fault` injects a broken
/// ID token; `omit_email` leaves the email out of the ID token entirely
/// (so the userinfo fallback is exercised).
#[derive(Clone)]
pub struct MockKnobs
  {
  pub subject: String,
  pub email: String,
  pub email_verified: bool,
  /// A raw `email_verified` claim value that overrides the computed one
  /// in the ID token: the knob a test uses to present the exact claim
  /// value a real provider signs — the string form, a cased variant, or
  /// junk.
  pub email_verified_raw: Option<Value>,
  pub alg: String,
  pub fault: Option<String>,
  pub omit_email: bool,
  }

impl Default for MockKnobs
  {
  /// The identity a default flow answers with: one verified test user.
  fn default() -> Self
    {
    Self
      {
      subject: "mock-subject-1".to_string(),
      email: "oidc-user@example.test".to_string(),
      email_verified: true,
      email_verified_raw: None,
      alg: "RS256".to_string(),
      fault: None,
      omit_email: false,
      }
    }
  }

/// One authorization code in flight, with the identity answer snapshotted
/// at the authorize request.
struct CodeEntry
  {
  nonce: String,
  challenge: String,
  client_id: String,
  redirect_uri: String,
  subject: String,
  email: String,
  email_verified: bool,
  }

struct Inner
  {
  config: MockConfig,
  knobs: Mutex<MockKnobs>,
  codes: Mutex<HashMap<String, CodeEntry>>,
  issuer_url: String,
  jwks: String,
  rsa: RsaKeyPair,
  ec: EcdsaKeyPair,
  /// The uncompressed public point (65 bytes) of the fixed Apple test key:
  /// the client-secret JWT is verified against it.
  apple_public: Vec<u8>,
  }

/// The running mock issuer. `start` binds the listener and spawns the
/// accept loop; the handle is dropped with the issuer.
pub struct MockIssuer
  {
  inner: Arc<Inner>,
  task: Option<JoinHandle<()>>,
  port: u16,
  }

impl MockIssuer
  {
  /// Bind `127.0.0.1:config.port` (port 0 picks a free one) and spawn the
  /// accept loop. The keys are parsed from the fixed test fixtures; a
  /// malformed fixture is a bug in this crate, not a runtime condition.
  pub async fn start(config: MockConfig) -> Result<Self, String>
    {
    let rng = SystemRandom::new();
    let rsa = RsaKeyPair::from_pkcs8(&keys::rsa_pkcs8()).map_err(|err| format!("mock oidc: the fixed RSA test key is invalid: {err}"))?;
    // The EC key is generated at startup: ring builds the PKCS#8 with its
    // own template, so `from_pkcs8` always accepts it, and the public point
    // goes straight into the JWKS the issuer serves.
    let ec_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|err| format!("mock oidc: cannot generate the EC test key: {err}"))?;
    let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, ec_pkcs8.as_ref(), &rng).map_err(|err| format!("mock oidc: the generated EC test key is invalid: {err}"))?;
    let point = ec.public_key().as_ref();
    let ec_x = b64url(&point[1..33]);
    let ec_y = b64url(&point[33..65]);
    let apple_ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &keys::apple_pkcs8(), &rng).map_err(|err| format!("mock oidc: the fixed Apple test key is invalid: {err}"))?;
    let apple_public = apple_ec.public_key().as_ref().to_vec();
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], config.port))).await.map_err(|err| format!("mock oidc: cannot bind: {err}"))?;
    let port = listener.local_addr().map_err(|err| format!("mock oidc: cannot read the bound address: {err}"))?.port();
    let inner = Arc::new(Inner
      {
      config,
      knobs: Mutex::new(MockKnobs::default()),
      codes: Mutex::new(HashMap::new()),
      issuer_url: format!("http://127.0.0.1:{port}"),
      jwks: jwks_json(&ec_x, &ec_y),
      rsa,
      ec,
      apple_public,
      });
    let task = tokio::spawn(serve(listener, inner.clone()));
    Ok(Self { inner, task: Some(task), port })
    }

  /// The issuer's base URL, as the server's `[[auth.oidc]]` issuer names it.
  pub fn issuer_url(&self) -> String
    {
    self.inner.issuer_url.clone()
    }

  /// The bound port.
  pub fn port(&self) -> u16
    {
    self.port
    }

  /// Replace the knobs for the next flows.
  pub fn set_knobs(&self, knobs: MockKnobs)
    {
    *self.inner.knobs.lock() = knobs;
    }

  /// The current knobs.
  pub fn knobs(&self) -> MockKnobs
    {
    self.inner.knobs.lock().clone()
    }
  }

impl Drop for MockIssuer
  {
  /// Stop the accept loop when the handle goes away.
  fn drop(&mut self)
    {
    if let Some(task) = self.task.take()
      {
      task.abort();
      }
    }
  }

/// The accept loop: one task per connection, each answering one request.
async fn serve(listener: TcpListener, inner: Arc<Inner>)
  {
  loop
    {
    let Ok((stream, _)) = listener.accept().await else { return };
    let inner = inner.clone();
    tokio::spawn(async move
      {
      handle_conn(stream, inner).await;
      });
    }
  }

/// Read one request, route it, and write the response on the same stream.
async fn handle_conn(mut stream: TcpStream, inner: Arc<Inner>)
  {
  if let Some(request) = read_request(&mut stream).await
    {
    let body = route(&inner, &request);
    let _ = stream.write_all(&body).await;
    let _ = stream.shutdown().await;
    }
  }

struct Request
  {
  method: String,
  path: String,
  query: HashMap<String, String>,
  body: Vec<u8>,
  }

/// Read the request head, then the `Content-Length` body.
async fn read_request(stream: &mut TcpStream) -> Option<Request>
  {
  let mut buf = Vec::new();
  let mut chunk = [0u8; 4096];
  let head_end = loop
    {
    if let Some(position) = find(&buf, b"\r\n\r\n")
      {
      break position + 4;
      }
    match stream.read(&mut chunk).await
      {
      Ok(0) => return None,
      Ok(count) => buf.extend_from_slice(&chunk[..count]),
      Err(_) => return None,
      }
    };
  let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
  let mut lines = head.split("\r\n");
  let request_line = lines.next().unwrap_or_default();
  let mut parts = request_line.split(' ');
  let method = parts.next().unwrap_or_default().to_string();
  let target = parts.next().unwrap_or_default().to_string();
  let mut headers = HashMap::new();
  for line in lines
    {
    if let Some((name, value)) = line.split_once(':')
      {
      headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
      }
    }
  let (path, query) = match target.split_once('?')
    {
    Some((path, query)) => (path.to_string(), parse_query(query)),
    None => (target.clone(), HashMap::new()),
    };
  let length: usize = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
  let mut body = buf[head_end..].to_vec();
  while body.len() < length
    {
    match stream.read(&mut chunk).await
      {
      Ok(0) => break,
      Ok(count) => body.extend_from_slice(&chunk[..count]),
      Err(_) => break,
      }
    }
  body.truncate(length.min(body.len()));
  Some(Request { method, path, query, body })
  }

/// Route one request to its handler and build the response bytes.
fn route(inner: &Arc<Inner>, request: &Request) -> Vec<u8>
  {
  let apple = inner.config.apple.is_some();
  match (request.method.as_str(), request.path.as_str())
    {
    ("GET", "/.well-known/openid-configuration") => respond(200, "application/json", None, &discovery_json(inner)),
    ("GET", "/jwks") => respond(200, "application/json", None, &inner.jwks),
    ("GET", "/authorize") => authorize(inner, &request.query),
    ("POST", "/token") => token(inner, &parse_query(&String::from_utf8_lossy(&request.body))),
    // Apple has no userinfo endpoint: the identity lives in the ID token.
    ("GET", "/userinfo") if apple => respond(404, "text/plain", None, "not found"),
    ("GET", "/userinfo") => userinfo(inner),
    ("POST", "/_mock") => set_mock(inner, &request.body),
    _ => respond(404, "text/plain", None, "not found"),
    }
  }

/// The discovery document. The endpoints are issuer-relative on purpose:
/// the server must resolve them against the issuer, exactly as the contract
/// allows. The Apple mode advertises no userinfo endpoint — Apple has none,
/// so the server must read the identity out of the ID token.
fn discovery_json(inner: &Inner) -> String
  {
  let mut doc = json!(
    {
    "issuer": inner.issuer_url,
    "authorization_endpoint": "/authorize",
    "token_endpoint": "/token",
    "jwks_uri": "/jwks",
    "response_types_supported": ["code"],
    "subject_types_supported": ["public"],
    "id_token_signing_alg_values_supported": ["RS256", "ES256"],
    "scopes_supported": ["openid", "email", "profile"],
    "claims_supported": ["sub", "email", "email_verified"],
    "grant_types_supported": ["authorization_code"],
    "code_challenge_methods_supported": ["S256"],
    }
  );
  if inner.config.apple.is_none()
    {
    doc["userinfo_endpoint"] = json!("/userinfo");
    }
  doc.to_string()
  }

/// The fixed JWKS: one RSA and one EC key, as a real issuer serves them.
fn jwks_json(ec_x: &str, ec_y: &str) -> String
  {
  json!(
    {
    "keys": [
      {"kty": "RSA", "kid": "mock-rsa-1", "n": keys::RSA_N, "e": keys::RSA_E, "use": "sig", "alg": "RS256"},
      {"kty": "EC", "kid": "mock-ec-1", "crv": "P-256", "x": ec_x, "y": ec_y, "use": "sig", "alg": "ES256"},
      ]
    }
  ).to_string()
  }

/// The authorize endpoint: check the request, issue a code bound to the
/// current knobs, and redirect back with the code and the state.
fn authorize(inner: &Arc<Inner>, query: &HashMap<String, String>) -> Vec<u8>
  {
  let get = |name: &str| query.get(name).map(String::as_str);
  let redirect_uri = get("redirect_uri").unwrap_or_default();
  let valid = get("response_type") == Some("code")
    && get("client_id") == Some(inner.config.client_id.as_str())
    && (redirect_uri.starts_with("http://") || redirect_uri.starts_with("https://"))
    && get("state").is_some()
    && get("nonce").is_some()
    && get("code_challenge").is_some()
    && get("code_challenge_method") == Some("S256");
  if !valid
    {
    return respond(400, "text/plain", None, "the authorization request is invalid");
    }
  let knobs = inner.knobs.lock().clone();
  let code = random_hex(16);
  inner.codes.lock().insert(
    code.clone(),
    CodeEntry
      {
      nonce: get("nonce").unwrap_or_default().to_string(),
      challenge: get("code_challenge").unwrap_or_default().to_string(),
      client_id: get("client_id").unwrap_or_default().to_string(),
      redirect_uri: redirect_uri.to_string(),
      subject: knobs.subject,
      email: knobs.email,
      email_verified: knobs.email_verified,
      },
    );
  let location = format!("{redirect_uri}?code={code}&state={}", get("state").unwrap_or_default());
  // Apple mode: the response_mode is form_post — the authorization
  // response is a page the browser POSTs to the redirect URI, not a query
  // redirect. The form carries the code and the state, and the server's
  // callback must accept the POST.
  if inner.config.apple.is_some()
    {
    let html = format!(
      "<!DOCTYPE html>\r\n<html>\r\n<head><title>Sign in</title></head>\r\n<body onload=\"document.forms[0].submit()\">\r\n<form action=\"{redirect_uri}\" method=\"post\">\r\n<input type=\"hidden\" name=\"code\" value=\"{code}\">\r\n<input type=\"hidden\" name=\"state\" value=\"{}\">\r\n</form>\r\n</body>\r\n</html>\r\n", get("state").unwrap_or_default());
    return respond(200, "text/html", None, &html);
    }
  respond(302, "text/plain", Some(&location), "redirecting")
  }

/// The token endpoint: check the code, the PKCE verifier, and the client,
/// then answer with a signed ID token.
fn token(inner: &Arc<Inner>, form: &HashMap<String, String>) -> Vec<u8>
  {
  let get = |name: &str| form.get(name).map(String::as_str);
  if get("grant_type") != Some("authorization_code")
    {
    return respond(400, "application/json", None, &json!({"error": "unsupported_grant_type"}).to_string());
    }
  let Some(code) = get("code") else { return bad_token() };
  // The code is single-use: the first exchange spends it.
  let Some(entry) = inner.codes.lock().remove(code) else { return bad_token() };
  if get("client_id") != Some(entry.client_id.as_str())
    {
    return bad_token();
    }
  if inner.config.apple.is_some()
    {
    // Apple mode: the client secret is not a static string but the ES256
    // client-secret JWT the server signed with its .p8 key. A missing,
    // malformed, wrongly signed, or stale JWT is a refused client.
    let Some(secret) = get("client_secret") else { return bad_token() };
    if !verify_client_secret_jwt(inner, secret)
      {
      return bad_token();
      }
    }
  else if let Some(expected) = &inner.config.client_secret
    && get("client_secret") != Some(expected.as_str())
    {
    return bad_token();
    }
  if get("redirect_uri") != Some(entry.redirect_uri.as_str())
    {
    return bad_token();
    }
  // PKCE S256: the challenge is the base64url SHA-256 of the verifier.
  let Some(verifier) = get("code_verifier") else { return bad_token() };
  let digest = Sha256::digest(verifier.as_bytes());
  if b64url(digest.as_slice()) != entry.challenge
    {
    return bad_token();
    }
  let Some(id_token) = issue_id_token(inner, &entry) else { return bad_token() };
  respond(
    200,
    "application/json",
    None,
    &json!(
      {
      "access_token": "mock-access-token",
      "token_type": "Bearer",
      "expires_in": 300,
      "id_token": id_token,
      }
    ).to_string(),
    )
  }

/// The token endpoint's uniform failure answer: 400 `invalid_grant`.
fn bad_token() -> Vec<u8>
  {
  respond(400, "application/json", None, &json!({"error": "invalid_grant"}).to_string())
  }

/// Verify the Apple client-secret JWT the token endpoint received: three
/// base64url parts, header `alg` ES256 and `kid` the expected key id, a
/// signature that verifies against the fixed Apple test key's public
/// point, and claims `iss` = the team id, `sub` = the client id, `aud` =
/// `https://appleid.apple.com`, `iat` not in the future and `exp` inside
/// the 180-day cap and not passed.
fn verify_client_secret_jwt(inner: &Arc<Inner>, token: &str) -> bool
  {
  let Some(apple) = &inner.config.apple else { return false };
  let parts: Vec<&str> = token.split('.').collect();
  if parts.len() != 3
    {
    return false;
    }
  let Ok(header) = serde_json::from_str::<Value>(&b64url_decode_text(parts[0])) else { return false };
  if header.get("alg").and_then(Value::as_str) != Some("ES256")
    || header.get("kid").and_then(Value::as_str) != Some(apple.key_id.as_str())
    {
    return false;
    }
  let Ok(claims) = serde_json::from_str::<Value>(&b64url_decode_text(parts[1])) else { return false };
  let now = now_secs();
  if claims.get("iss").and_then(Value::as_str) != Some(apple.team_id.as_str())
    || claims.get("sub").and_then(Value::as_str) != Some(inner.config.client_id.as_str())
    || claims.get("aud").and_then(Value::as_str) != Some("https://appleid.apple.com")
    {
    return false;
    }
  let (Some(iat), Some(exp)) = (claims.get("iat").and_then(Value::as_i64), claims.get("exp").and_then(Value::as_i64))
    else
    {
    return false;
    };
  if iat > now + 60 || exp <= now || exp - iat > 180 * 24 * 60 * 60
    {
    return false;
    }
  let Ok(signature) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[2]) else { return false };
  let message = format!("{}.{}", parts[0], parts[1]);
  let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &inner.apple_public);
  public.verify(message.as_bytes(), &signature).is_ok()
  }

/// Decode a base64url part as UTF-8 text (the JWT header and payload).
fn b64url_decode_text(part: &str) -> String
  {
  let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part).unwrap_or_default();
  String::from_utf8(bytes).unwrap_or_default()
  }

/// Build and sign the ID token for one code, applying the knobs and any
/// fault. Returns `None` only if the signing algorithm is unknown.
fn issue_id_token(inner: &Arc<Inner>, entry: &CodeEntry) -> Option<String>
  {
  let knobs = inner.knobs.lock().clone();
  let now = now_secs();
  let mut claims = json!(
    {
    "iss": inner.issuer_url,
    "aud": inner.config.client_id,
    "sub": entry.subject,
    "exp": now + 300,
    "iat": now,
    "nonce": entry.nonce,
    }
  );
  if !knobs.omit_email
    {
    claims["email"] = json!(entry.email);
    claims["email_verified"] = id_email_verified_claim(inner, &knobs, entry.email_verified);
    }
  // The faults a test injects to prove the server verifies.
  match knobs.fault.as_deref()
    {
    Some("nonce") => claims["nonce"] = json!("wrong-nonce"),
    Some("aud") => claims["aud"] = json!("other-client"),
    Some("iss") => claims["iss"] = json!("https://evil.example"),
    Some("exp") => claims["exp"] = json!(now - 300),
    _ => (),
    }
  let (alg, kid) = if knobs.alg == "ES256" { ("ES256", "mock-ec-1") } else { ("RS256", "mock-rsa-1") };
  let header = json!({"alg": alg, "typ": "JWT", "kid": kid});
  let message = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(claims.to_string().as_bytes()));
  let mut signature = sign(inner, alg, message.as_bytes())?;
  if knobs.fault.as_deref() == Some("signature")
    {
    // Tamper with the signature: the server must refuse the token.
    if let Some(byte) = signature.first_mut()
      {
      *byte ^= 0xFF;
      }
    }
  Some(format!("{message}.{}", b64url(&signature)))
  }

/// The `email_verified` claim the ID token carries. The Apple mode signs
/// the string form Apple uses — `"true"`/`"false"`, not the JSON boolean
/// (stage 8 x7b) — the other modes the JSON boolean. A raw value set
/// through the control endpoint wins over both, so a test can present the
/// exact claim value a real provider sent.
fn id_email_verified_claim(inner: &Inner, knobs: &MockKnobs, verified: bool) -> Value
  {
  if let Some(raw) = &knobs.email_verified_raw
    {
    return raw.clone();
    }
  if inner.config.apple.is_some()
    {
    return json!(if verified { "true" } else { "false" });
    }
  json!(verified)
  }

/// Sign the `message` with the fixed key of the algorithm.
fn sign(inner: &Arc<Inner>, alg: &str, message: &[u8]) -> Option<Vec<u8>>
  {
  let rng = SystemRandom::new();
  match alg
    {
    "RS256" =>
      {
      let mut signature = vec![0u8; inner.rsa.public().modulus_len()];
      inner
        .rsa
        .sign(&RSA_PKCS1_SHA256, &rng, message, &mut signature)
        .map_err(|_| ())
        .ok()?;
      Some(signature)
      }
    "ES256" =>
      {
      let signature = inner.ec.sign(&rng, message).map_err(|_| {}).ok()?;
      Some(signature.as_ref().to_vec())
      }
    _ => None,
    }
  }

/// The userinfo endpoint: the current knobs' identity answer. The mock
/// accepts any bearer token.
fn userinfo(inner: &Arc<Inner>) -> Vec<u8>
  {
  let knobs = inner.knobs.lock().clone();
  respond(
    200,
    "application/json",
    None,
    &json!(
      {
      "sub": knobs.subject,
      "email": knobs.email,
      "email_verified": knobs.email_verified,
      }
    ).to_string(),
    )
  }

/// The `/_mock` control endpoint: flip the knobs between flows.
fn set_mock(inner: &Arc<Inner>, body: &[u8]) -> Vec<u8>
  {
  let Ok(value) = serde_json::from_slice::<Value>(body) else { return respond(400, "text/plain", None, "the body is not JSON") };
  let mut knobs = inner.knobs.lock().clone();
  if let Some(email) = value.get("email").and_then(Value::as_str)
    {
    knobs.email = email.to_string();
    }
  if let Some(verified) = value.get("email_verified").and_then(Value::as_bool)
    {
    knobs.email_verified = verified;
    }
  if let Some(subject) = value.get("subject").and_then(Value::as_str)
    {
    knobs.subject = subject.to_string();
    }
  if let Some(alg) = value.get("alg").and_then(Value::as_str)
    && (alg == "RS256" || alg == "ES256")
    {
    knobs.alg = alg.to_string();
    }
  if let Some(fault) = value.get("fault")
    {
    knobs.fault = fault.as_str().map(str::to_string);
    }
  if let Some(omit) = value.get("omit_email").and_then(Value::as_bool)
    {
    knobs.omit_email = omit;
    }
  if let Some(raw) = value.get("email_verified_raw")
    {
    knobs.email_verified_raw = if raw.is_null()
      {
      None
      }
    else
      {
      Some(raw.clone())
      };
    }
  *inner.knobs.lock() = knobs;
  respond(204, "text/plain", None, "")
  }

/// Build the raw HTTP/1.1 response bytes.
fn respond(status: u16, content_type: &str, location: Option<&str>, body: &str) -> Vec<u8>
  {
  let reason = match status
    {
    200 => "OK",
    204 => "No Content",
    302 => "Found",
    400 => "Bad Request",
    404 => "Not Found",
    _ => "OK",
    };
  let mut out = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
  if let Some(location) = location
    {
    out.push_str(&format!("Location: {location}\r\n"));
    }
  out.push_str("\r\n");
  out.into_bytes().into_iter().chain(body.bytes()).collect()
  }

/// Parse a query or form string into a map, percent-decoding the values.
fn parse_query(text: &str) -> HashMap<String, String>
  {
  let mut map = HashMap::new();
  for pair in text.split('&')
    {
    if pair.is_empty()
      {
      continue;
      }
    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
    map.insert(pct_decode(name), pct_decode(value));
    }
  map
  }

/// Percent-decode a query value: `+` is a space, `%XX` is a byte.
fn pct_decode(text: &str) -> String
  {
  let bytes = text.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len()
    {
    match bytes[index]
      {
      b'%' if index + 2 < bytes.len() =>
        {
        let high = (bytes[index + 1] as char).to_digit(16);
        let low = (bytes[index + 2] as char).to_digit(16);
        match (high, low)
          {
          (Some(high), Some(low)) =>
            {
            out.push((high * 16 + low) as u8);
            index += 3;
            continue;
            }
          _ => out.push(bytes[index]),
          }
        }
      b'+' =>
        {
        out.push(b' ');
        }
      other => out.push(other),
      }
    index += 1;
    }
  String::from_utf8_lossy(&out).into_owned()
  }

/// Base64url, no padding — the JWS and JWKS alphabet.
fn b64url(bytes: &[u8]) -> String
  {
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
  }

/// A random hex string of `bytes` * 2 characters.
fn random_hex(bytes: usize) -> String
  {
  let mut raw = vec![0u8; bytes];
  SystemRandom::new().fill(&mut raw).expect("the system RNG works");
  raw.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// The current time in seconds since the Unix epoch.
fn now_secs() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_secs() as i64).unwrap_or(0)
  }

/// Find a needle in a haystack, returning the start index.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize>
  {
  haystack.windows(needle.len()).position(|window| window == needle)
  }


/// A minimal HTTP/1.1 client for the fixture: enough to call the mock's
/// endpoints and read the response. The in-process OIDC tests use it to
/// play the browser at the authorize endpoint; the e2e gate drives the
/// standalone binary over its own HTTP client instead.
pub mod client
  {
  use super::*;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::TcpStream;

  /// One response: the status, the headers (name lower-cased), and the body.
  pub struct MockResponse
    {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    }

  impl MockResponse
    {
    /// The value of one response header, or `None`.
    pub fn header(&self, name: &str) -> Option<&str>
      {
      self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
      }
    }

  /// Call `url` with the method, an optional body, and extra headers. The
  /// mock closes the connection after answering, so the response is read to
  /// the end.
  pub async fn request(method: &str, url: &str, body: Option<&[u8]>, headers: &[(&str, String)]) -> Result<MockResponse, String>
    {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).ok_or("the url has no scheme")?;
    let (authority, path) = match after_scheme.find('/')
      {
      Some(index) => (&after_scheme[..index], &after_scheme[index..]),
      None => (after_scheme, "/"),
      };
    let mut stream = TcpStream::connect(authority).await.map_err(|err| format!("cannot connect to {authority}: {err}"))?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\n");
    for (name, value) in headers
      {
      head.push_str(&format!("{name}: {value}\r\n"));
      }
    if let Some(body) = body
      {
      head.push_str(&format!("Content-Length: {}\r\n", body.len()));
      }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await.map_err(|err| err.to_string())?;
    if let Some(body) = body
      {
      stream.write_all(body).await.map_err(|err| err.to_string())?;
      }
    stream.flush().await.map_err(|err| err.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.map_err(|err| err.to_string())?;
    let split = find(&raw, b"\r\n\r\n").ok_or("the response has no header terminator")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line.split(' ').nth(1).and_then(|value| value.parse().ok()).unwrap_or(0);
    let mut headers = Vec::new();
    for line in lines
      {
      if let Some((name, value)) = line.split_once(':')
        {
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
      }
    Ok(MockResponse { status, headers, body })
    }
  }


#[cfg(test)]
mod tests
  {
  use super::*;
  use jsonwebtoken::
    {
    decode,
    DecodingKey,
    Validation,
    Algorithm,
    };

  /// Both fixed private keys must parse. This is also the tripwire for a
  /// corrupted key fixture: if the embedded base64 were ever mangled, these
  /// parses fail loudly here rather than as a confusing sign-in refusal.
  #[test]
  fn the_fixed_rsa_key_parses()
    {
    assert!(RsaKeyPair::from_pkcs8(&keys::rsa_pkcs8()).is_ok(), "the fixed RSA test key must parse");
    }

  /// The JWKS public components must match the fixed private key: sign with
  /// the private key, verify with the JWKS components, exactly as the
  /// server does.
  #[test]
  fn rs256_signs_and_the_jwks_verifies()
    {
    let rsa = RsaKeyPair::from_pkcs8(&keys::rsa_pkcs8()).unwrap();
    let claims = json!({"sub": "u-1", "exp": now_secs() + 300, "nonce": "n-1"});
    let header = json!({"alg": "RS256", "typ": "JWT", "kid": "mock-rsa-1"});
    let message = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(claims.to_string().as_bytes()));
    let mut signature = vec![0u8; rsa.public().modulus_len()];
    rsa.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message.as_bytes(), &mut signature).unwrap();
    let token = format!("{message}.{}", b64url(&signature));
    let key = DecodingKey::from_rsa_components(keys::RSA_N, keys::RSA_E).unwrap();
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_required_spec_claims(&["exp", "sub"]);
    let data: jsonwebtoken::TokenData<Value> = decode(&token, &key, &validation).unwrap();
    assert_eq!(data.claims["sub"], "u-1");
    }

  #[test]
  fn es256_signs_and_the_jwks_verifies()
    {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let point = ec.public_key().as_ref();
    let ec_x = b64url(&point[1..33]);
    let ec_y = b64url(&point[33..65]);
    let claims = json!({"sub": "u-2", "exp": now_secs() + 300, "nonce": "n-2"});
    let header = json!({"alg": "ES256", "typ": "JWT", "kid": "mock-ec-1"});
    let message = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(claims.to_string().as_bytes()));
    let signature = ec.sign(&rng, message.as_bytes()).unwrap();
    let token = format!("{message}.{}", b64url(signature.as_ref()));
    let key = DecodingKey::from_ec_components(&ec_x, &ec_y).unwrap();
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_required_spec_claims(&["exp", "sub"]);
    let data: jsonwebtoken::TokenData<Value> = decode(&token, &key, &validation).unwrap();
    assert_eq!(data.claims["sub"], "u-2");
    }
  }
