// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HTTP API v1 (SPEC §8.3, `docs/api/http-v1.openapi.yaml`).
//!
//! A facade over the v2 store, auth and core. Nothing here is a second
//! implementation of a vehicle or a token: a legacy token is a row in
//! `api_keys` with `format = legacy`, and an attached app is an `http-v1`
//! peer on the vehicle hub. The cookie is the exception: it lives only in
//! the in-memory `V1Sessions` map, never in the `sessions` table, so the
//! value cannot authenticate on v2 (review 3, S1; SPEC §9.1).
//!
//! Response texts and status codes are copied from
//! `OVMS/Server/ApiHttpCore.pm` and `ApiHttp.pm`. Where the contract and the
//! Perl source disagree, the contract wins (noted at the site).

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::net::IpAddr;
use std::net::Ipv6Addr;
use std::sync::Arc;

use axum::extract::Request;
use axum::response::IntoResponse;
use axum::response::Response;
use http::header;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use http::StatusCode;
use ovms_auth::legacy_permissions;
use ovms_auth::sha256;
use ovms_auth::AuthError;
use ovms_auth::Caller;
use ovms_core::escape_peer_text;
use ovms_core::Interface;
use ovms_core::PeerRole;
use ovms_core::Principal;
use ovms_store::unix_ms;
use ovms_store::HistoryFilter;
use ovms_store::KeyFormat;
use ovms_store::NewApiKey;
use ovms_store::StoreError;
use ovms_v2::render_metrics_in;
use parking_lot::Mutex;
use serde_json::Map;
use serde_json::Value;

use crate::router::ClientIp;
use crate::state::HttpServices;
use crate::HttpSnapshot;

/// `ovmsapisession` (`ApiHttpCore.pm:139`, contract `v1Cookie`).
const COOKIE: &str = "ovmsapisession";

/// Texts copied byte for byte from `ApiHttpCore.pm`.
const LOGIN_OK: &str = "Login ok\n";
const LOGOUT_OK: &str = "Logout ok\n";
const DISCONNECT_OK: &str = "Disconnect OK\n";
const AUTH_FAILED: &str = "Authentication failed\n";
const INSUFFICIENT: &str = "Insufficient rights\n";
const FORBIDDEN: &str = "Forbidden\n";
/// SPEC §8.3, §14 (owner 2026-12-19): at or above `api_keys_per_user`.
const KEY_LIMIT: &str = "Too many API keys. Delete unused keys first.\n";
const TOKEN_MISSING: &str = "Token not specified\n";
const NOT_IMPLEMENTED: &str = "Not yet implemented\n";
const NOT_FOUND: &str = "not found\n";
const UNRECOGNISED: &str = "Unrecognised API call\n";

/// `ApiHttp.pm:204`.
const NOT_FOUND_REASON: &str = "not found";
/// `ApiHttpCore.pm:1054`.
const UNRECOGNISED_REASON: &str = "Unrecongised API call";

/// kPa to psi, copied from `ApiHttpCore.pm:537`.
const KPA_TO_PSI: f64 = 0.14503773773020923;

/// SPEC §7.5: `/api/historical` returns at most 10,000 rows per call.
const HISTORY_CAP: i64 = 10_000;

/// A legacy token is 64 hex characters (`ApiHttpCore.pm:199`).
const FUNCTIONS: &[&str] = &[
  "cookie", "token", "vehicles", "vehicle", "protocol", "status", "tpms", "location", "charge", "lock", "valet", "features", "parameters", "reset", "homelink", "historical",
];

/// An address starts with `burst`, regains `per_minute` a minute up to `max`,
/// and is forgotten after 5 idle minutes (`ApiHttp.pm:129-175`).
struct Bucket
  {
  quota: i64,
  /// The minute the quota was last refilled.
  minute: i64,
  /// The instant the address was last seen, for the idle expiry.
  seen: i64,
  }

/// The per-address gate for v1 only. `127.0.0.1` is exempt
/// (`ApiHttp.pm:127`).
///
/// SPEC §14 forbids an unbounded map keyed by client input, so the map is
/// capped and IPv6 is keyed by its /64 prefix, the same canonical form the
/// login throttle uses (`ovms_auth::ip_key`). Expired entries are dropped on
/// insert, never on the request path: a full `retain` per request was O(n)
/// over a map an attacker fills (review 3, S12).
const GATE_CAP: usize = 65_536;

#[derive(Clone, Default)]
pub struct V1Gate
  {
  inner: Arc<Mutex<HashMap<IpAddr, Bucket>>>,
  /// Counts every admission, so two requests in the same second still have an
  /// oldest when the map is full.
  order: Arc<std::sync::atomic::AtomicU64>,
  /// The simulated second of the last sweep. The sweep runs on the insert
  /// of a new key, or at most once per [`SWEEP_EVERY_SECONDS`] otherwise
  /// (review 1, R1-16).
  last_sweep: Arc<std::sync::atomic::AtomicI64>,
  /// Test hook (review 1, R1-16): how often the sweep ran.
  #[cfg(test)]
  sweeps: Arc<std::sync::atomic::AtomicU64>,
  }

/// The sweep runs at most this often when no new key is inserted. The idle
/// window is 300 s, so a five-second sweep keeps expiry within 5 s of the
/// deadline without paying a full `retain` per request.
const SWEEP_EVERY_SECONDS: i64 = 5;

impl V1Gate
  {
  /// A fresh gate with empty buckets.
  pub fn new() -> Self
    {
    Self::default()
    }

  /// `Ok` spends one request. `Err(seconds)` is over the allowance; the
  /// seconds are a `Retry-After` (SPEC §8.3 answers at once, unlike Perl's
  /// 20 s delay at `ApiHttp.pm:150`).
  pub fn admit(&self, ip: IpAddr, burst: u64, per_minute: u64, max: u64, now: i64) -> Result<(), u64>
    {
    if ip == IpAddr::from([127, 0, 0, 1])
      {
      return Ok(());
      }
    let key = address_prefix(ip);
    let mut guard = self.inner.lock();
    let minute = now / 60;
    let order = self.order.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as i64;
    let (bucket, fresh) = match guard.entry(key)
      {
      std::collections::hash_map::Entry::Occupied(slot) => (slot.into_mut(), false),
      std::collections::hash_map::Entry::Vacant(slot) =>
        {
        let bucket = slot.insert(Bucket
          {
          // Perl gives the first request free and counts from the second
          // (`ApiHttp.pm:133-142`). Starting at `burst` does the same.
          quota: burst as i64,
          minute,
          seen: now.saturating_mul(1_000_000).saturating_add(order),
          });
        (bucket, true)
        }
      };
    let elapsed = minute.saturating_sub(bucket.minute);
    if elapsed > 0
      {
      bucket.quota += elapsed * per_minute as i64;
      if bucket.quota > max as i64
        {
        bucket.quota = max as i64;
        }
      bucket.minute = minute;
      }
    bucket.seen = now.saturating_mul(1_000_000).saturating_add(order);
    if bucket.quota <= 0
      {
      // The whole allowance refills in one minute at the regain rate.
      return Err(60);
      }
    bucket.quota -= 1;
    // Sweep on the insert of a new key, or at most once per five seconds
    // otherwise (review 1, R1-16): the request path no longer pays a full
    // `retain` over a map an attacker can fill. An address idle for five
    // minutes is forgotten as before; a full map evicts the oldest. `seen`
    // carries the insertion order in its low digits, so two entries touched
    // in the same second still have an oldest.
    let sweep_due = fresh
      || now.saturating_sub(self.last_sweep.load(std::sync::atomic::Ordering::Relaxed)) >= SWEEP_EVERY_SECONDS;
    if sweep_due
      {
      self.last_sweep.store(now, std::sync::atomic::Ordering::Relaxed);
      #[cfg(test)]
        {
        self.sweeps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
      guard.retain(|_, bucket| now.saturating_mul(1_000_000).saturating_sub(bucket.seen) < 300_000_000);
      while guard.len() > GATE_CAP
        {
        let oldest = guard.iter()
          .min_by_key(|(_, bucket)| bucket.seen)
          .map(|(key, _)| *key);
        let Some(oldest) = oldest
        else
          {
          break;
          };
        guard.remove(&oldest);
        }
      }
    Ok(())
    }
  }

/// IPv6 by its /64 prefix, IPv4-mapped folded to the embedded IPv4. The same
/// rule as `ovms_auth::ip_key`, so every per-address budget counts one owner
/// the same way.
fn address_prefix(ip: IpAddr) -> IpAddr
  {
  match ip
    {
    IpAddr::V4(addr) => IpAddr::V4(addr),
    IpAddr::V6(addr) =>
      {
      if let Some(mapped) = addr.to_ipv4_mapped()
        {
        return IpAddr::V4(mapped);
        }
      let mut octets = addr.octets();
      octets[8..].fill(0);
      IpAddr::V6(Ipv6Addr::from(octets))
      }
    }
  }

/// What a v1 route may do.
struct Rights
  {
  /// `None` is an account password (`*` from `AuthDrupal.pm:89`).
  permits: Option<Vec<String>>,
  /// Set when the credential was a legacy token, so the session can be tied
  /// to the token row.
  token_hash: Option<[u8; 32]>,
  }

/// One v1 cookie session and the peers it attached.
struct V1Session
  {
  username: String,
  rights: Rights,
  /// Fixed at login. Use does not extend it (SPEC §8.3).
  expires_at: i64,
  /// `(vehicle, peer id)` for the `http-v1` peers this session attached.
  peers: Vec<(String, u64)>,
  /// The legacy token the session was obtained with, so resume can see a
  /// revocation at once (review 3, S5). `None` for an account password.
  token_hash: Option<[u8; 32]>,
  }

/// The one `http-v1` app peer a call authenticated by parameters keeps per
/// (user, vehicle) (SPEC §8.3; Perl's fixed key `http:-`,
/// `ApiHttpCore.pm:293`). It is touched on every call and ends after
/// `http.v1_session_seconds` idle.
struct ParamPeer
  {
  peer: u64,
  expires_at: i64,
  }

/// The v1 cookie store. It is the only store a v1 cookie lives in: nothing
/// here is written to the `sessions` table, so the value can never be
/// presented as the v2 `ovms_session` cookie (review 3, S1; SPEC §9.1).
///
/// The sweep runs every 10 s (`ApiHttpCore.pm:60,96-112`): expired cookie
/// sessions and expired parameter peers are dropped and their app peers
/// released, so a polling script can no longer fill the hub's 32 app seats.
/// Expired entries are also swept on insert, the same way the gate sweeps,
/// so a cookie that is never presented again does not live until restart
/// (review 3, S12).
const SESSION_CAP: usize = 65_536;

/// The sweep interval (`ApiHttpCore.pm:60`).
const SESSION_SWEEP_SECONDS: i64 = 10;

#[derive(Clone, Default)]
pub struct V1Sessions
  {
  inner: Arc<Mutex<HashMap<String, V1Session>>>,
  /// `(user, vehicle)` to the peer and its idle deadline.
  params: Arc<Mutex<HashMap<(String, String), ParamPeer>>>,
  /// The second the last sweep ran, shared by both listeners.
  last_sweep: Arc<std::sync::atomic::AtomicI64>,
  }

impl V1Sessions
  {
  /// The sessions, so a test can read the effective rights of a cookie.
  pub fn permits_of(&self, cookie: &str) -> Option<Option<Vec<String>>>
    {
    self.inner.lock().get(cookie).map(|session| session.rights.permits.clone())
    }

  /// A fresh, empty session store.
  pub fn new() -> Self
    {
    Self::default()
    }

  /// The 10 s sweep when it is due (`ApiHttpCore.pm:96-112`).
  pub fn sweep_due(&self, kernel: &ovms_core::Core, now: i64)
    {
    if now.saturating_sub(self.last_sweep.load(std::sync::atomic::Ordering::Relaxed)) < SESSION_SWEEP_SECONDS
      {
      return;
      }
    self.sweep(kernel, now);
    }

  /// Drops every expired cookie session and every expired parameter peer and
  /// releases each one's app peer, so the module sees the app count fall
  /// (`AppDisconnect` and the `Z` of `ApiHttpCore.pm:85-90`). The sweep is
  /// unconditional: the 10 s gate is `sweep_due`, and a caller that knows
  /// the deadline has passed sweeps at once.
  pub fn sweep(&self, kernel: &ovms_core::Core, now: i64)
    {
    self.last_sweep.store(now, std::sync::atomic::Ordering::Relaxed);
    let mut expired: Vec<(String, Vec<(String, u64)>)> = Vec::new();
    self.inner.lock().retain(|_, session|
      {
      if session.expires_at <= now
        {
        expired.push((session.username.clone(), session.peers.clone()));
        return false;
        }
      true
      });
    let mut stale: Vec<(String, String, u64)> = Vec::new();
    self.params.lock().retain(|(user, vehicle), peer|
      {
      if peer.expires_at <= now
        {
        stale.push((user.clone(), vehicle.clone(), peer.peer));
        return false;
        }
      true
      });
    for (username, peers) in expired
      {
      for (vehicle, peer) in peers
        {
        kernel.remove_peer(&username, &vehicle, peer);
        }
      }
    for (username, vehicle, peer) in stale
      {
      kernel.remove_peer(&username, &vehicle, peer);
      }
    }

  /// Drop every session and parameter peer of `username`, releasing each
  /// one's app peer through `release` (the `http-v1` peers an account that
  /// is disabled or removed held, SPEC §8.3). Returns how many cookie
  /// sessions went. Called when an account is disabled or removed, so a
  /// live v1 cookie dies with the account instead of lasting out its 300 s
  /// (review 3, S5; SPEC §9.1 counts the sessions the removal closes).
  /// Resume checks the user too; this is the belt.
  pub fn drop_user(&self, username: &str, release: impl FnMut(&str, u64)) -> usize
    {
    let mut release = release;
    let mut dropped = 0usize;
    let mut peers: Vec<(String, u64)> = Vec::new();
    self.inner.lock().retain(|_, session|
      {
      if session.username.eq_ignore_ascii_case(username)
        {
        dropped += 1;
        peers.extend(session.peers.iter().cloned());
        return false;
        }
      true
      });
    let mut stale: Vec<(String, u64)> = Vec::new();
    self.params.lock().retain(|(user, vehicle), peer|
      {
      if user.eq_ignore_ascii_case(username)
        {
        stale.push((vehicle.clone(), peer.peer));
        return false;
        }
      true
      });
    for (vehicle, peer) in stale
      {
      release(&vehicle, peer);
      }
    for (vehicle, peer) in peers
      {
      release(&vehicle, peer);
      }
    dropped
    }

  /// SPEC §25 decision 22: the vehicle changed owner, so the old owner's
  /// v1 peers for it end — the `(user, vehicle)` parameter peer and the
  /// peers the old owner's cookie sessions hold for that vehicle. The
  /// cookies themselves are not vehicle-scoped and stay. Returns the
  /// released peer count.
  pub fn release_vehicle(&self, username: &str, vehicle: &str, release: impl FnMut(&str, u64)) -> usize
    {
    let mut release = release;
    let mut released = 0usize;
    self.inner.lock().retain(|_, session|
      {
      if !session.username.eq_ignore_ascii_case(username)
        {
        return true;
        }
      let before = session.peers.len();
      session.peers.retain(|(held, _)| !held.eq_ignore_ascii_case(vehicle));
      released += before - session.peers.len();
      true
      });
    let mut stale: Vec<(String, u64)> = Vec::new();
    self.params.lock().retain(|(user, held), peer|
      {
      if user.eq_ignore_ascii_case(username) && held.eq_ignore_ascii_case(vehicle)
        {
        stale.push((held.clone(), peer.peer));
        return false;
        }
      true
      });
    released += stale.len();
    for (held, peer) in stale
      {
      release(&held, peer);
      }
    released
    }
  }

/// The v1 state the router holds. Cloning shares the maps.
#[derive(Clone, Default)]
pub struct V1State
  {
  pub gate: V1Gate,
  pub sessions: V1Sessions,
  }

enum V1Outcome
  {
  Reply
    {
    status: StatusCode,
    content_type: &'static str,
    body: String,
    reason: &'static str,
    cookie: Option<String>,
    },
  Limited
    {
    retry_after: u64,
    },
  }

struct Who<'a>
  {
  session_id: Option<&'a str>,
  username: &'a str,
  rights: &'a Rights,
  }

struct Call<'a>
  {
  /// SPEC §9.2/§14 (SB-8): the cookie `Secure` rule — TLS, `https://`
  /// `public_url`, or a trusted proxy's `X-Forwarded-Proto: https`.
  secure: bool,
  method: &'a Method,
  path: &'a str,
  query: &'a str,
  headers: &'a HeaderMap,
  raw: &'a [u8],
  ip: Option<IpAddr>,
  fields: HashMap<String, String>,
  }

/// The `/api` and `/api/v1` entry point (SPEC §8.3): method and function
/// routing over the legacy Perl surface, answered as the legacy text or
/// JSON bodies.
pub async fn handle(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, secure: bool, request: Request) -> Response
  {
  let method = request.method().clone();
  let path = request.uri().path().to_string();
  let query = request.uri().query().unwrap_or("").to_string();
  let headers = request.headers().clone();
  let ip = request.extensions().get::<ClientIp>().map(|item| item.0);
  let raw = request.extensions().get::<crate::router::RawBody>().map(|body| body.0.clone()).unwrap_or_default();
  // SPEC §8.3: request logs print the path only, never the query string.
  tracing::debug!(target: "http", "{}", escape_peer_text(&format!("{method} {path}")));
  let mut call = Call
    {
    secure,
    method: &method,
    path: &path,
    query: &query,
    headers: &headers,
    raw: &raw,
    ip,
    fields: HashMap::new(),
    };
  let outcome = dispatch(services, state, snap, &mut call).await;
  render(outcome)
  }

/// Routes one v1 call to its function handler, running the session sweep
/// and the per-address rate limit first (SPEC §8.3).
async fn dispatch(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, call: &mut Call<'_>) -> V1Outcome
  {
  // The 10 s sweep over the sessions (`ApiHttpCore.pm:96-112`), at most once
  // per interval no matter which listener sees the traffic.
  state.sessions.sweep_due(&services.kernel, unix_secs());
  let Some((function, rest)) = split_api(call.path)
  else
    {
    return reply(StatusCode::NOT_FOUND, "text/plain", NOT_FOUND, NOT_FOUND_REASON);
    };
  let function = function.as_str();
  if let Some(ip) = call.ip
    && let Err(retry_after) = state.gate.admit(ip, snap.v1_rate_burst, snap.v1_rate_per_minute, snap.v1_rate_max, unix_secs())
    {
    return V1Outcome::Limited
      {
      retry_after,
      };
    }
  if !FUNCTIONS.contains(&function)
    {
    return reply(StatusCode::NOT_FOUND, "text/plain", UNRECOGNISED, UNRECOGNISED_REASON);
    }
  call.fields = fields_of(call.query, call.raw, call.headers);
  let session_id = cookie_value(call.headers, COOKIE);
  let (username, rights) = match authenticate(services, state, snap, &call.fields, session_id.as_deref(), call.ip).await
    {
    Some(found) => found,
    None => return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized"),
    };
  route(services, state, snap, call, function, &rest, &Who
    {
    session_id: session_id.as_deref(),
    username: &username,
    rights: &rights,
    }).await
  }

/// `/api/<fn>/…` and `/api/v1/<fn>/…` (SPEC §8.3). Anything else is not an
/// API route and gets `not found` (`ApiHttp.pm:204`). The segments after the
/// function are percent-decoded as path segments (SPEC §9.1: a vehicle id
/// travels as a standard percent-encoded path segment), so an id the client
/// had to encode reaches the lookup as it is stored. A `%` escape that does
/// not decode stays as it is.
fn split_api(path: &str) -> Option<(String, Vec<String>)>
  {
  let rest = path.strip_prefix("/api/")?;
  if rest == "v2" || rest.starts_with("v2/")
    {
    return None;
    }
  let rest = rest.strip_prefix("v1/").unwrap_or(rest);
  if rest.is_empty()
    {
    return None;
    }
  let mut parts = rest.split('/');
  let function = parts.next()?;
  Some((decode_path_segment(function), parts.filter(|part| !part.is_empty()).map(decode_path_segment).collect()))
  }

/// One percent-decoded path segment. `%xx` with two hex digits decodes to
/// that octet, joined into the UTF-8 text; anything else stays as it is.
/// `+` is a plus sign here: only form bodies and queries read it as a space.
pub(crate) fn decode_path_segment(text: &str) -> String
  {
  if !text.contains('%')
    {
    return text.to_string();
    }
  let bytes = text.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len()
    {
    if bytes[index] == b'%'
      && bytes.get(index + 1).is_some_and(|byte| byte.is_ascii_hexdigit())
      && bytes.get(index + 2).is_some_and(|byte| byte.is_ascii_hexdigit())
      {
      let hi = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
      let lo = (bytes[index + 2] as char).to_digit(16).unwrap_or(0) as u8;
      out.push(hi * 16 + lo);
      index += 3;
      }
    else
      {
      out.push(bytes[index]);
      index += 1;
      }
    }
  String::from_utf8_lossy(&out).into_owned()
  }

/// One percent-encoded path segment (SPEC §9.1): every octet outside the
/// unreserved `A-Za-z0-9-._~` set becomes `%XX`, so a username with a
/// space, an `@` or a `+` builds a valid URL path.
pub(crate) fn encode_path_segment(text: &str) -> String
  {
  let mut out = String::with_capacity(text.len());
  for byte in text.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
      {
      out.push(byte as char);
      }
    else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// Dispatches from `OPERATIONS`, the one table the operation ids are also
/// built from (review 3, S14). A route missing from the table cannot exist:
/// an unknown function or method is the 404 text.
async fn route(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, call: &Call<'_>, function: &str, rest: &[String], who: &Who<'_>) -> V1Outcome
  {
  let known = OPERATIONS.iter().any(|(name, methods)| *name == function && methods.contains(&call.method.as_str()));
  if !known
    {
    return reply(StatusCode::NOT_FOUND, "text/plain", UNRECOGNISED, UNRECOGNISED_REASON);
    }
  // SPEC §7.2 (decision 19): the http-v1 peer's client name and version
  // are the `User-Agent` product, when the client sent one.
  let agent = call.headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or("");
  match (function, call.method)
    {
    ("cookie", &Method::GET) => login(services, state, snap, call.secure, who.username, who.rights).await,
    ("cookie", &Method::DELETE) => logout(services, state, who.session_id, who.username).await,
    ("token", &Method::GET) => list_tokens(services, who.username, who.rights).await,
    ("token", &Method::POST) => create_token(services, snap, who.username, who.rights, &call.fields).await,
    ("token", &Method::DELETE) => delete_token(services, who.username, who.rights, rest.first().map(String::as_str)).await,
    ("vehicles", &Method::GET) => list_vehicles(services, who.username).await,
    ("vehicle", &Method::GET) => get_vehicle(services, state, snap, who.session_id, who.username, rest.first().map(String::as_str), agent).await,
    ("vehicle", &Method::DELETE) => disconnect_vehicle(services, state, who.session_id, who.username, rest.first().map(String::as_str)).await,
    ("protocol", &Method::GET) => protocol(services, who.username, rest.first().map(String::as_str)).await,
    ("status", &Method::GET) => status_of(services, who.username, rest.first().map(String::as_str)).await,
    ("tpms", &Method::GET) => tpms(services, who.username, rest.first().map(String::as_str)).await,
    ("location", &Method::GET) => location(services, who.username, rest.first().map(String::as_str)).await,
    ("charge", &Method::GET) => charge(services, who.username, rest.first().map(String::as_str)).await,
    ("historical", &Method::GET) => historical(services, who.username, rest.first().map(String::as_str), rest.get(1).map(String::as_str), call.fields.get("since").map(String::as_str)).await,
    // Every other row of `OPERATIONS` is a route the contract leaves
    // unimplemented (`ApiHttpCore.pm`).
    _ => reply(StatusCode::NOT_IMPLEMENTED, "text/plain", NOT_IMPLEMENTED, "Not Implemented"),
    }
  }

/// A v1 answer with an explicit content type and HTTP reason phrase.
fn reply(status: StatusCode, content_type: &'static str, body: &str, reason: &'static str) -> V1Outcome
  {
  V1Outcome::Reply
    {
    status,
    content_type,
    body: body.to_string(),
    reason,
    cookie: None,
    }
  }

/// Turns the outcome into an axum response, setting the session cookie
/// when present.
fn render(outcome: V1Outcome) -> Response
  {
  match outcome
    {
    V1Outcome::Reply
      {
      status,
      content_type,
      body,
      reason,
      cookie,
      } =>
      {
      let mut response = (status, [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))], body).into_response();
      // Perl's reason phrases (`ApiHttpCore.pm`). The canonical phrases
      // would change bytes a client can read.
      let _ = reason;
      if let Some(cookie) = cookie
        && let Ok(value) = HeaderValue::from_str(&cookie)
        {
        response.headers_mut().insert(header::SET_COOKIE, value);
        }
      response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
      response
      }
    V1Outcome::Limited
      {
      retry_after,
      } =>
      {
      // No body (SPEC §8.3, `ApiHttp.pm:156`).
      let mut response = StatusCode::TOO_MANY_REQUESTS.into_response();
      if let Ok(value) = HeaderValue::from_str(&retry_after.to_string())
        {
        response.headers_mut().insert(header::RETRY_AFTER, value);
        }
      response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
      response
      }
    }
  }

/// Cookie first, then `username` and `password` (`ApiHttpCore.pm:1013-1028`).
/// SPEC §8.3 also accepts the pair as form fields; Perl reads the query only.
/// The cookie is resolved from the in-memory store only (review 3, S1).
///
/// A password check, and only a password check, counts in the shared
/// per-account login throttle (review 4, F2): a wrong password records a
/// failure, a right one clears it, and a slowed account is refused before
/// the verify. A legacy token is not a password, so it neither spends nor
/// clears the counter. The v1 per-address gate above is unchanged.
async fn authenticate(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, fields: &HashMap<String, String>, session_id: Option<&str>, ip: Option<IpAddr>) -> Option<(String, Rights)>
  {
  // SPEC §13: at most one WARN per request, and only when a credential was
  // presented and refused. The pair decides when it is present — a stale
  // cookie next to a good pair is let in, so it must not count against the
  // user. Only a refused cookie with no pair to fall back on warns. A
  // request with no cookie and no pair stays quiet, and the throttle
  // refusal stays quiet too.
  let mut cookie_refused = false;
  if let Some(session_id) = session_id
    {
    if let Some(found) = resume(services, state, session_id).await
      {
      return Some(found);
      }
    cookie_refused = true;
    }
  let Some((username, password)) = fields.get("username").zip(fields.get("password"))
  else
    {
    if cookie_refused
      {
      crate::problem::note_auth_failed(false);
      }
    return None;
    };
  let source = ip.map(|ip| ip.to_string()).unwrap_or_default();
  // SPEC §9.2, §30 D26: the v1 check spends no per-IP place; a failure
  // charges it, a success does not.
  if services.auth.login_throttle_check_uncharged(username, &source).is_err()
    {
    return None;
    }
  match account_or_token(services, snap, username, password).await
    {
    Some(found) =>
      {
      if found.1.token_hash.is_none()
        {
        services.auth.login_throttle_success(username, &source);
        }
      // SPEC §9.2 (decision 19 G5): the v1 password or API-key check that
      // signed the caller in counts.
      services.kernel.registry().note_login(username);
      Some(found)
      }
    None =>
      {
      crate::problem::note_auth_failed(false);
      services.auth.login_throttle_fail_uncharged(username, &source);
      None
      }
    }
  }

/// The in-memory map is the only source (review 3, S1: the `sessions` row
/// used to be consulted too). The user, and the token row when the session
/// came from one, are read live, so a disable or a revocation is seen at
/// once rather than after the remaining 300 s (review 3, S5). SPEC §6: the
/// user is looked up in the registry, never the database.
async fn resume(services: &HttpServices, state: &V1State, session_id: &str) -> Option<(String, Rights)>
  {
  let (username, rights, token_hash) =
    {
    let mut guard = state.sessions.inner.lock();
    let session = guard.get(session_id)?;
    if session.expires_at <= unix_secs()
      {
      // SPEC §8.3: an expired session's peers go with it, the way the
      // sweep would release them.
      let session = guard.remove(session_id)?;
      for (vehicle, peer) in session.peers
        {
        services.kernel.remove_peer(&session.username, &vehicle, peer);
        }
      return None;
      }
    (session.username.clone(), Rights
      {
      permits: session.rights.permits.clone(),
      token_hash: session.token_hash,
      }, session.token_hash)
    };
  let user = services.kernel.registry().user(&username)?;
  if user.disabled
    {
    state.sessions.drop_user(&username, |vehicle, peer| services.kernel.remove_peer(&username, vehicle, peer));
    return None;
    }
  // The owner's rights cut the token's permits (SPEC §8.3: effective =
  // key ∩ owner), so a demoted owner's `admin` permit loses `admin` at once.
  let rights = owner_rights(user.is_admin, rights);
  if let Some(token_hash) = token_hash
    {
    let key = services.store.get_api_key_by_hash(&token_hash).await.ok();
    let live = key.is_some_and(|key| key.format == KeyFormat::Legacy && key.user_id == user.id && key.expires_at.is_none_or(|at| at > unix_ms()));
    if !live
      {
      drop_session(services, state, session_id, &username);
      return None;
      }
    }
  Some((username, rights))
  }

/// The intersection with the owner's rights (SPEC §8.4): a non-admin owner's
/// token loses `admin`. An account password is `*` and is not cut.
fn owner_rights(is_admin: bool, rights: Rights) -> Rights
  {
  if is_admin
    {
    return rights;
    }
  let mut rights = rights;
  if let Some(permits) = &mut rights.permits
    {
    permits.retain(|item| item != "admin");
    }
  rights
  }

/// An account password is `*` (`AuthDrupal.pm:85-89`). A legacy token's
/// rights are its `permit` (`:92-97`). An `ovk_` key, a JWT and the vehicle
/// password are refused (SPEC §8.3). A user with no password hash never
/// authenticates (SPEC §9.1, `AuthDrupal.pm:68`).
///
/// Every class does the same work (review 3, S4): the dummy Argon2 verify
/// the v2 login runs (`AuthService::verify_dummy`) covers an unknown user, a
/// disabled user and a user with no hash, and the legacy-token lookup runs
/// for every request, so no class returns early.
async fn account_or_token(services: &HttpServices, snap: &HttpSnapshot, username: &str, password: &str) -> Option<(String, Rights)>
  {
  if password.is_empty() || password.starts_with("ovk_") || password.starts_with("eyJ")
    {
    return None;
    }
  let user = services.store.get_user_by_username(username).await.ok();
  let stored = user.as_ref().and_then(|user| user.password_hash.clone()).filter(|hash| !hash.is_empty());
  // SPEC §9.2, §30 D27 (EXT-3): a warm device-cache entry answers the
  // per-request password without an Argon2 verify.
  let cached = user.as_ref().is_some_and(|user| stored.is_some() && services.auth.cached_password(user, password));
  let verdict = match stored
    {
    Some(_) if cached => Some(ovms_auth::Verdict::Yes),
    Some(stored) => Some(verify_password(services, password, &stored).await),
    None =>
      {
      verify_dummy(services, password).await;
      None
      }
    };
  let password_ok = verdict.as_ref().is_some_and(|verdict| !matches!(verdict, ovms_auth::Verdict::No));
  // The token lookup runs whether or not the password matched, so a legacy
  // token is not distinguishable from a wrong password by its timing.
  let key = services.store.get_api_key_by_hash(&sha256(password.as_bytes())).await.ok();
  let user = user?;
  if user.disabled
    {
    return None;
    }
  if password_ok
    {
    // SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-5): v1 replaces the
    // hash through the same compare-and-set the v2, MP and MQTT paths use.
    if let Some(ovms_auth::Verdict::Rehash(hash)) = verdict
      {
      services.auth.replace_checked_hash(&user, hash).await;
      }
    if !cached
      {
      services.auth.remember_password(&user, password);
      }
    return Some((user.username, Rights
      {
      permits: None,
      token_hash: None,
      }));
    }
  let key = key?;
  if key.format != KeyFormat::Legacy || key.user_id != user.id || key.expires_at.is_some_and(|at| at <= unix_ms())
    {
    return None;
    }
  // SPEC §8.3 (G-NONE): a legacy token whose stored permit is empty or
  // exactly `none` is refused, as Perl's dispatcher refuses a permission of
  // `none` (`ApiHttpCore.pm:1030`).
  if key.legacy_permit.as_deref().is_none_or(|permit| permit.is_empty() || permit == "none")
    {
    return None;
    }
  // A vehicle password equals no account password and no token, so it fails
  // here. `snap` keeps the refusal next to the config it depends on.
  let _ = snap;
  // The token's effective permissions are its permit mapped through section
  // 9.2, cut by the owner's rights (SPEC §8.3): a non-admin owner's token
  // holds no `admin`.
  let mut permits = key.permissions.clone();
  if !user.is_admin
    {
    permits.retain(|item| item != "admin");
    // SPEC §30 F3: a non-admin's `permit=*` token holds no `push`. An
    // explicit `push` permit keeps it; only the `*` expansion is cut.
    if key.legacy_permit.as_deref() == Some("*")
      {
      permits.retain(|item| item != "push");
      }
    }
  Some((user.username, Rights
    {
    permits: Some(permits),
    token_hash: Some(sha256(password.as_bytes())),
    }))
  }

/// The same Argon2 the v2 login runs for an unknown user.
async fn verify_dummy(services: &HttpServices, password: &str)
  {
  let _ = verify_password(services, password, ovms_auth::dummy_password_hash()).await;
  }

/// The verdict of one password check: `Yes`, `No`, or `Rehash` with the
/// Argon2id replacement SPEC §9.1 wants stored. A hashing-queue or store
/// error reads as `No`, like the refused logins around it.
async fn verify_password(services: &HttpServices, password: &str, stored: &str) -> ovms_auth::Verdict
  {
  let secret = password.to_string();
  let hash = stored.to_string();
  let hasher = services.auth.hasher().clone();
  match services.auth.hasher().run(move || hasher.verify(&secret, &hash)).await
    {
    Ok(Ok(verdict)) => verdict,
    _ => ovms_auth::Verdict::No,
    }
  }

/// Whether the session's permit list covers the needed permissions; an
/// unlisted permit is full access.
fn permitted(rights: &Rights, need: &[&str]) -> bool
  {
  let Some(permits) = &rights.permits
  else
    {
    return true;
    };
  permits.iter().any(|item| need.contains(&item.as_str()))
  }

/// SPEC §9.2, §30 D7: whether the account has an enabled TOTP factor. A
/// store error reads as off: the check only narrows what already
/// authenticated, and the v1 answers must not grow a new failure mode.
async fn totp_on(services: &HttpServices, user_id: i64) -> bool
  {
  services.auth.totp_status(user_id).await.map(|status| status.enabled).unwrap_or(false)
  }

/// The `login` function: password (and TOTP) check, the v1 cookie session,
/// and peer registration (SPEC §8.3).
async fn login(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, secure: bool, username: &str, rights: &Rights) -> V1Outcome
  {
  // SPEC §6: the canonical name comes from the registry, never the database.
  let Some(user) = services.kernel.registry().user(username)
  else
    {
    return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized");
    };
  // SPEC §8.3, §9.2, §30 D7: the cookie login refuses the bare password of
  // a TOTP account, so no long-lived cookie is minted with a password
  // alone. A legacy token still gets one.
  if rights.token_hash.is_none() && totp_on(services, user.id).await
    {
    return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized");
    }
  // The cookie lives in the in-memory store only. Writing it to `sessions`
  // made the value a full v2 session (review 3, S1).
  let _ = services;
  let token = token_value();
  let seconds = snap.v1_session_seconds as i64;
  let now = unix_secs();
  // SPEC §8.3: the insert path releases the peers of the sessions the
  // insert sweeps away, as the 10 s sweep does.
  state.sessions.sweep(&services.kernel, now);
  {
    let mut guard = state.sessions.inner.lock();
    while guard.len() >= SESSION_CAP
      {
      let oldest = guard.iter().min_by_key(|(_, session)| session.expires_at).map(|(id, _)| id.clone());
      let Some(oldest) = oldest
      else
        {
        break;
        };
      guard.remove(&oldest);
      }
    guard.insert(token.clone(), V1Session
      {
      username: user.username,
      rights: Rights
        {
        permits: rights.permits.clone(),
        token_hash: rights.token_hash,
        },
      expires_at: now + seconds,
      peers: Vec::new(),
      token_hash: rights.token_hash,
      });
    }
  // SPEC §9.2/§14 (SB-8): the v1 cookie gets `Path=/` and the same `Secure`
  // rule as the session cookie — TLS, an `https://` `public_url`, or a
  // trusted proxy's `X-Forwarded-Proto: https`.
  let secure_flag = if secure
    {
    "; Secure"
    }
  else
    {
    ""
    };
  V1Outcome::Reply
    {
    status: StatusCode::OK,
    content_type: "text/plain",
    body: LOGIN_OK.to_string(),
    reason: "Ok",
    cookie: Some(format!("{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/{secure_flag}")),
    }
  }

/// The `logout` function: ends the session and drops its peers.
async fn logout(services: &HttpServices, state: &V1State, session_id: Option<&str>, username: &str) -> V1Outcome
  {
  if let Some(session_id) = session_id
    {
    drop_session(services, state, session_id, username);
    }
  reply(StatusCode::OK, "text/plain", LOGOUT_OK, "Ok")
  }

/// Drops the session and its HTTP app peers, and the hub sends `Z` to the
/// module (`ApiHttpCore.pm:77-94`).
fn drop_session(services: &HttpServices, state: &V1State, session_id: &str, username: &str)
  {
  let session = state.sessions.inner.lock().remove(session_id);
  let Some(session) = session
  else
    {
    return;
    };
  for (vehicle, peer) in session.peers
    {
    services.kernel.remove_peer(username, &vehicle, peer);
    }
  }

/// The token list function (`admin` permit): the account's outstanding
/// tokens.
async fn list_tokens(services: &HttpServices, username: &str, rights: &Rights) -> V1Outcome
  {
  if !permitted(rights, &["admin"])
    {
    return reply(StatusCode::FORBIDDEN, "text/plain", INSUFFICIENT, "Forbidden");
    }
  let user = match services.store.get_user_by_username(username).await
    {
    Ok(user) => user,
    Err(_) => return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized"),
    };
  let keys = services.store.list_api_keys(user.id).await.unwrap_or_default();
  let mut rows = Vec::new();
  for key in keys
    {
    if key.format != KeyFormat::Legacy
      {
      continue;
      }
    let stamp = stamp_of(key.created_at);
    rows.push(json_object(&[
      ("owner", Value::String(user.username.clone())),
      ("token", Value::String(masked(&key.legacy_tail.unwrap_or_default()))),
      ("application", Value::String(key.name)),
      ("purpose", Value::String(key.legacy_purpose.unwrap_or_else(|| "notspecified".to_string()))),
      ("permit", Value::String(key.legacy_permit.unwrap_or_else(|| "auth".to_string()))),
      ("created", Value::String(stamp.clone())),
      ("refreshed", Value::String(stamp.clone())),
      ("lastused", Value::String(stamp)),
    ]));
    }
  json_body(StatusCode::OK, &Value::Array(rows), "Ok")
  }

/// The words of a permit text that §9.2 maps, as the token's permissions
/// (SPEC §8.3). A comma list is split the way Perl's `IsPermitted` splits it
/// (`Core.pm:89-103`), and a word that does not map contributes nothing.
fn mapped_permissions(permit: &str) -> Vec<String>
  {
  let mut out = Vec::new();
  for word in permit.split(',')
    {
    if let Some(mut mapped) = legacy_permissions(word.trim())
      {
      out.append(&mut mapped);
      }
    }
  out.sort();
  out.dedup();
  out
  }

/// The token create function (`admin` permit): mints one scoped token.
async fn create_token(services: &HttpServices, snap: &HttpSnapshot, username: &str, rights: &Rights, fields: &HashMap<String, String>) -> V1Outcome
  {
  if !permitted(rights, &["admin"])
    {
    return reply(StatusCode::FORBIDDEN, "text/plain", INSUFFICIENT, "Forbidden");
    }
  let user = match services.store.get_user_by_username(username).await
    {
    Ok(user) => user,
    Err(_) => return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized"),
    };
  // SPEC §8.3, §9.2, §30 D7: `POST /api/token` refuses the bare password of
  // a TOTP account, so no long-lived legacy token is minted with a password
  // alone. A legacy token still mints one.
  if rights.token_hash.is_none() && totp_on(services, user.id).await
    {
    return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized");
    }
  // SPEC §14 (owner 2026-12-19): modern keys and legacy tokens count
  // together. `0` is no limit. The value is the request's snapshot, so a
  // reload applies at once. import-perl does not call this path.
  if snap.api_keys_per_user > 0
    {
    let held = services.store.count_api_keys(user.id).await.unwrap_or(i64::MAX);
    if held >= snap.api_keys_per_user as i64
      {
      return reply(StatusCode::CONFLICT, "text/plain", KEY_LIMIT, "Conflict");
      }
    }
  // Defaults from `ApiHttpCore.pm:185-187`.
  let application = field_or(fields, "application", "notspecified");
  let purpose = field_or(fields, "purpose", "notspecified");
  let permit = field_or(fields, "permit", "auth");
  // SPEC §8.3 (G-PERMIT, reversed 2026-12-17): the permit is stored as
  // given and any account may mint any text, as Perl stored it
  // (`ApiHttpCore.pm:186`). The permissions are the words §9.2 maps; a
  // word that does not map has no effect, and the owner's rights cut the
  // rest at use.
  let mapped = mapped_permissions(&permit);
  let token = token_value();
  let tail: String = token.chars().rev().take(4).collect::<String>().chars().rev().collect();
  let stored = match services.store.create_api_key(&NewApiKey
    {
    id: token_id(),
    user_id: user.id,
    name: application.clone(),
    format: KeyFormat::Legacy,
    secret_hash: sha256(token.as_bytes()).to_vec(),
    permissions: mapped,
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: Some(permit.clone()),
    legacy_purpose: Some(purpose.clone()),
    legacy_tail: Some(tail),
    }).await
    {
    Ok(stored) => stored,
    Err(_) => return reply(StatusCode::FORBIDDEN, "text/plain", INSUFFICIENT, "Forbidden"),
    };
  let _ = stored;
  json_body(StatusCode::CREATED, &json_object(&[
    ("application", Value::String(application)),
    ("owner", Value::String(user.username)),
    ("permit", Value::String(permit)),
    ("purpose", Value::String(purpose)),
    ("token", Value::String(token)),
  ]), "Created")
  }

/// The token delete function (`admin` permit): revokes one token.
async fn delete_token(services: &HttpServices, username: &str, rights: &Rights, token: Option<&str>) -> V1Outcome
  {
  if !permitted(rights, &["admin"])
    {
    return reply(StatusCode::FORBIDDEN, "text/plain", INSUFFICIENT, "Forbidden");
    }
  let Some(token) = token
  else
    {
    return reply(StatusCode::NOT_FOUND, "text/plain", TOKEN_MISSING, "Token missing");
    };
  let user = match services.store.get_user_by_username(username).await
    {
    Ok(user) => user,
    Err(_) => return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized"),
    };
  // Perl deletes and answers 200 even when the token is not there
  // (`ApiHttpCore.pm:225-233`). A token owned by someone else is left alone.
  if let Ok(key) = services.store.get_api_key_by_hash(&sha256(token.as_bytes())).await
    && key.user_id == user.id
    && key.format == KeyFormat::Legacy
    {
    let _ = services.store.delete_api_key(&key.id).await;
    }
  json_body(StatusCode::OK, &json_object(&[
    ("owner", Value::String(user.username)),
    ("token", Value::String(token.to_string())),
  ]), "Ok")
  }

/// The vehicles list function: the caller's vehicles with their connection
/// counts.
async fn list_vehicles(services: &HttpServices, username: &str) -> V1Outcome
  {
  let user = match services.store.get_user_by_username(username).await
    {
    Ok(user) => user,
    Err(_) => return reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized"),
    };
  let vehicles = services.store.list_vehicles_by_owner(user.id).await.unwrap_or_default();
  let mut rows = Vec::new();
  for vehicle in vehicles
    {
    let (net, apps, batch) = counts(services, &user.username, &vehicle.vehicle_id);
    rows.push(json_object(&[
      ("id", Value::String(vehicle.vehicle_id)),
      ("v_apps_connected", Value::from(apps)),
      ("v_btcs_connected", Value::from(batch)),
      ("v_net_connected", Value::from(net)),
    ]));
    }
  json_body(StatusCode::OK, &Value::Array(rows), "Ok")
  }

/// The caller's enabled vehicle, or a `403` outcome: the v1 routes serve
/// the owner only (SPEC §30 D23, USR-9).
async fn owned(services: &HttpServices, username: &str, vehicle: Option<&str>) -> Result<ovms_core::CachedVehicle, V1Outcome>
  {
  let Some(vehicle) = vehicle
  else
    {
    return Err(reply(StatusCode::FORBIDDEN, "text/plain", FORBIDDEN, "Forbidden"));
    };
  match services.kernel.registry().vehicle(vehicle)
    {
    // SPEC §30 D23 (USR-9): an admin-disabled vehicle answers the same as an
    // unknown vehicle on this route. v2, WS and MP already refuse it.
    Some(cached) if cached.owner_username.eq_ignore_ascii_case(username) && !cached.disabled => Ok(cached),
    _ => Err(reply(StatusCode::FORBIDDEN, "text/plain", FORBIDDEN, "Forbidden")),
    }
  }

/// The status function: the vehicle's full flattened metric snapshot.
async fn get_vehicle(services: &HttpServices, state: &V1State, snap: &HttpSnapshot, session_id: Option<&str>, username: &str, vehicle: Option<&str>, agent: &str) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let before = services.kernel.app_peer_count(&cached.owner_username, &cached.vehicle_id);
  // A query-authenticated call keeps one app peer per (user, vehicle)
  // (SPEC §8.3; Perl's fixed key `http:-`, `ApiHttpCore.pm:293`), touched on
  // every call and released after `http.v1_session_seconds` idle or at
  // `DELETE /api/vehicle/<id>`. The cookie path keeps one peer per vehicle
  // in the session.
  let address = session_id.unwrap_or("-");
  let (client_name, client_version) = ovms_core::user_agent_client(agent);
  if let Some(session_id) = session_id
    {
    let mut guard = state.sessions.inner.lock();
    if let Some(session) = guard.get_mut(session_id)
      && !session.peers.iter().any(|(id, _)| id.eq_ignore_ascii_case(&cached.vehicle_id))
      {
      let peer = services.kernel.hubs().add_peer_full(&cached.owner_username, &cached.vehicle_id, Interface::HttpV1, PeerRole::App, ovms_core::PeerKind::App, ovms_core::PeerEnd
        {
        address: address.to_string(),
        client_id: address.to_string(),
        }, &client_name, &client_version, "", unix_ms());
      if peer != 0
        {
        session.peers.push((cached.vehicle_id.clone(), peer));
        }
      }
    }
  else
    {
    let key = (cached.owner_username.to_ascii_lowercase(), cached.vehicle_id.clone());
    let seconds = snap.v1_session_seconds as i64;
    let mut params = state.sessions.params.lock();
    let held = params.get(&key).map(|peer| peer.peer);
    let peer = match held
      {
      Some(peer) =>
        {
        if let Some(held) = params.get_mut(&key)
          {
          held.expires_at = unix_secs() + seconds;
          }
        peer
        }
      None =>
        {
        let peer = services.kernel.hubs().add_peer_full(&cached.owner_username, &cached.vehicle_id, Interface::HttpV1, PeerRole::App, ovms_core::PeerKind::App, ovms_core::PeerEnd
          {
          address: address.to_string(),
          client_id: address.to_string(),
          }, &client_name, &client_version, "", unix_ms());
        if peer != 0
          {
          params.insert(key.clone(), ParamPeer
            {
            peer,
            expires_at: unix_secs() + seconds,
            });
          }
        peer
        }
      };
    let _ = peer;
    }
  let (net, apps, batch) = counts(services, &cached.owner_username, &cached.vehicle_id);
  let mut fields = vec![
    ("v_apps_connected", Value::from(apps)),
    ("v_btcs_connected", Value::from(batch)),
    ("v_first_peer", Value::from(if before == 0 { 1 } else { 0 })),
    ("v_net_connected", Value::from(net)),
  ];
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'S')
    {
    fields.push(("m_msgage_s", Value::from(age)));
    fields.push(("m_msgtime_s", Value::String(stamp)));
    }
  json_body(StatusCode::OK, &json_object(&fields), "Ok")
  }

/// The disconnect function: drops the vehicle's uplink and app peers.
async fn disconnect_vehicle(services: &HttpServices, state: &V1State, session_id: Option<&str>, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  if let Some(session_id) = session_id
    {
    let mut guard = state.sessions.inner.lock();
    if let Some(session) = guard.get_mut(session_id)
      && let Some(index) = session.peers.iter().position(|(id, _)| id.eq_ignore_ascii_case(&cached.vehicle_id))
      {
      let (_, peer) = session.peers.remove(index);
      services.kernel.remove_peer(&cached.owner_username, &cached.vehicle_id, peer);
      }
    }
  else
    {
    // SPEC §8.3: `DELETE /api/vehicle/<id>` ends the parameter peer too.
    let key = (cached.owner_username.to_ascii_lowercase(), cached.vehicle_id.clone());
    if let Some(held) = state.sessions.params.lock().remove(&key)
      {
      services.kernel.remove_peer(&cached.owner_username, &cached.vehicle_id, held.peer);
      }
    }
  // Perl sends `application/json` for a body that is not JSON
  // (`ApiHttpCore.pm:342`). The bytes are kept exactly.
  reply(StatusCode::OK, "application/json", DISCONNECT_OK, "Ok")
  }

/// The `(uplink, apps, batch)` connection counts of one vehicle.
fn counts(services: &HttpServices, username: &str, vehicle: &str) -> (u64, u64, u64)
  {
  let presence = services.kernel.hubs().presence(username, vehicle);
  let net = u64::from(presence.uplink != ovms_core::UplinkKind::None);
  let peers = services.kernel.hubs().peers(username, vehicle);
  let apps = peers.iter().filter(|peer| peer.role == PeerRole::App && peer.interface != Interface::HttpV2).count() as u64;
  let batch = peers.iter().filter(|peer| peer.role == PeerRole::Batch).count() as u64;
  (net, apps, batch)
  }

/// The protocol function: the vehicle's feature and protocol lines.
async fn protocol(services: &HttpServices, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let mut rows = Vec::new();
  // The paranoid slot of a code replaces its plain record, as in Perl
  // (`ApiV2.pm:1010-1014`): the row listed is the paranoid one, payload
  // opaque, when it is valid; otherwise the rendered record.
  for code in ovms_v2::login_order(b"SDLFWXY")
    {
    if let Some(record) = services.kernel.paranoid_record(&cached.vehicle_id, code)
      {
      rows.push(json_object(&[
        ("m_code", Value::String((code as char).to_string())),
        ("m_msg", Value::String(record.msg)),
        ("m_msgtime", Value::String(stamp_of(record.msg_time))),
        ("m_paranoid", Value::from(1)),
        ("m_ptoken", Value::String(record.ptoken)),
      ]));
      continue;
      }
    if slot_of(services, &cached, code)
      {
      // An invalid paranoid record: kept, never served (`ApiV2.pm:1002-1005`).
      continue;
      }
    // Only a record the store actually holds. Rendering fills a missing field
    // with 0 (SPEC section 7.1), so an unsent record would otherwise go out as
    // a row of zeros. Perl lists the rows it stored (ApiHttpCore.pm:350).
    let Some((stamp, _)) = record_age(services, &cached.owner_username, &cached.vehicle_id, code)
    else
      {
      continue;
      };
    let rendered = render_metrics_in(code, |name| metric(services, &cached, name), unit_of(services, &cached));
    rows.push(json_object(&[
      ("m_code", Value::String((code as char).to_string())),
      ("m_msg", Value::String(rendered)),
      ("m_msgtime", Value::String(stamp)),
      // The stored columns as Perl copies them (`ApiHttpCore.pm:369-371`):
      // a plain row carries the paranoid flag 0 and the token the row was
      // stored with (`ovms_carmessages.m_ptoken`, `ApiV2.pm:1228`); the
      // server's own rows store none.
      ("m_paranoid", Value::from(0)),
      ("m_ptoken", Value::String(services.kernel.plain_record_token(&cached.vehicle_id, code))),
    ]));
    }
  // Paranoid codes outside the usual set still get their row.
  let mut paranoid_codes: Vec<u8> = services.kernel.paranoid_records(&cached.vehicle_id).iter().map(|(code, _)| *code).collect();
  paranoid_codes.retain(|code| !b"SDLFWXY".contains(code));
  paranoid_codes.sort_unstable();
  for code in paranoid_codes
    {
    let Some(record) = services.kernel.paranoid_record(&cached.vehicle_id, code)
    else
      {
      continue;
      };
    rows.push(json_object(&[
      ("m_code", Value::String((code as char).to_string())),
      // The opaque payload as the module sent it (SPEC §8.3).
      ("m_msg", Value::String(record.msg)),
      ("m_msgtime", Value::String(stamp_of(record.msg_time))),
      ("m_paranoid", Value::from(1)),
      ("m_ptoken", Value::String(record.ptoken)),
    ]));
    }
  json_body(StatusCode::OK, &Value::Array(rows), "Ok")
  }

/// The vehicle status function: doors, locks, climate and the flags Perl
/// exposed (SPEC §8.3).
async fn status_of(services: &HttpServices, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let mut fields = Vec::new();
  // SPEC §8.3 (Perl `ApiHttpCore.pm:407`): a paranoid `S` record answers
  // `502`, the payload is opaque.
  if paranoid_of(services, &cached, b'S').is_some()
    {
    return paranoid_reject();
    }
  // A record the store does not hold leaves its fields out, and a vehicle
  // with no record at all answers `{}`, as Perl does
  // (`ApiHttpCore.pm:385-481`, SPEC §8.3).
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'S')
    && !slot_of(services, &cached, b'S')
    {
    let rendered_s = render_metrics_in(b'S', |name| metric(services, &cached, name), unit_of(services, &cached));
    let s = split_csv(&rendered_s);
    push_str(&mut fields, "m_msgtime_s", &stamp);
    fields.push(("m_msgage_s", Value::from(age)));
    copy_str(&mut fields, "soc", &s, 0);
    // The module's own units flag (`v2.S.1`, SPEC §7.1), not the renderer's.
    push_str(&mut fields, "units", &units_of(services, &cached));
    copy_str(&mut fields, "idealrange", &s, 6);
    copy_str(&mut fields, "idealrange_max", &s, 29);
    copy_str(&mut fields, "estimatedrange", &s, 7);
    copy_str(&mut fields, "mode", &s, 5);
    copy_str(&mut fields, "chargestate", &s, 4);
    copy_str(&mut fields, "cac100", &s, 18);
    copy_str(&mut fields, "soh", &s, 33);
    copy_str(&mut fields, "cooldown_active", &s, 23);
    }
  let rendered_d = render_metrics_in(b'D', |name| metric(services, &cached, name), unit_of(services, &cached));
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'D')
    && !slot_of(services, &cached, b'D')
    {
    let d = split_csv(&rendered_d);
    push_str(&mut fields, "m_msgtime_d", &stamp);
    fields.push(("m_msgage_d", Value::from(age)));
    let doors1 = bits(&d, 0);
    let doors2 = bits(&d, 1);
    copy_mask(&mut fields, "fl_dooropen", doors1, 0x01);
    copy_mask(&mut fields, "fr_dooropen", doors1, 0x02);
    copy_mask(&mut fields, "cp_dooropen", doors1, 0x04);
    copy_mask(&mut fields, "pilotpresent", doors1, 0x08);
    copy_mask(&mut fields, "charging", doors1, 0x10);
    copy_mask(&mut fields, "handbrake", doors1, 0x40);
    copy_mask(&mut fields, "caron", doors1, 0x80);
    copy_mask(&mut fields, "carlocked", doors2, 0x08);
    copy_mask(&mut fields, "valetmode", doors2, 0x10);
    copy_mask(&mut fields, "bt_open", doors2, 0x40);
    copy_mask(&mut fields, "tr_open", doors2, 0x80);
    copy_str(&mut fields, "temperature_pem", &d, 3);
    copy_str(&mut fields, "temperature_motor", &d, 4);
    copy_str(&mut fields, "temperature_battery", &d, 5);
    copy_str(&mut fields, "temperature_charger", &d, 18);
    copy_str(&mut fields, "temperature_cabin", &d, 20);
    copy_str(&mut fields, "tripmeter", &d, 6);
    copy_str(&mut fields, "odometer", &d, 7);
    copy_str(&mut fields, "speed", &d, 8);
    copy_str(&mut fields, "parkingtimer", &d, 9);
    copy_str(&mut fields, "temperature_ambient", &d, 10);
    // SPEC §8.3 corrects Perl's `doors3 & 0b00000010` (`ApiHttpCore.pm:467`),
    // which is `v.e.cooling`. Awake is doors3 bit 0.
    copy_mask(&mut fields, "carawake", bits(&d, 11), 0x01);
    copy_str(&mut fields, "staletemps", &d, 12);
    copy_str(&mut fields, "staleambient", &d, 13);
    copy_mask(&mut fields, "charging_12v", bits(&d, 17), 0x10);
    copy_str(&mut fields, "vehicle12v", &d, 14);
    copy_str(&mut fields, "vehicle12v_ref", &d, 16);
    copy_str(&mut fields, "vehicle12v_current", &d, 19);
    // SPEC §8.3 corrects Perl's `doors4 & 0b00000100` (`ApiHttpCore.pm:474`),
    // a bit the firmware never sets. Alarm is doors4 bit 1.
    copy_mask(&mut fields, "alarmsounding", bits(&d, 15), 0x02);
    }
  json_body(StatusCode::OK, &json_object(&fields), "Ok")
  }

/// The charge state function: battery, charge and 12 V metrics.
async fn charge(services: &HttpServices, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let mut fields = Vec::new();
  // The same absence rule as `status_of` (SPEC §8.3); a paranoid `S`
  // record answers `502` (Perl `ApiHttpCore.pm:611`).
  if paranoid_of(services, &cached, b'S').is_some()
    {
    return paranoid_reject();
    }
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'S')
    && !slot_of(services, &cached, b'S')
    {
    let rendered_s = render_metrics_in(b'S', |name| metric(services, &cached, name), unit_of(services, &cached));
    let s = split_csv(&rendered_s);
    push_str(&mut fields, "m_msgtime_s", &stamp);
    fields.push(("m_msgage_s", Value::from(age)));
    copy_str(&mut fields, "linevoltage", &s, 2);
    copy_str(&mut fields, "battvoltage", &s, 32);
    copy_str(&mut fields, "chargecurrent", &s, 3);
    copy_str(&mut fields, "chargepower", &s, 31);
    copy_str(&mut fields, "chargepowerinput", &s, 34);
    copy_str(&mut fields, "chargerefficiency", &s, 35);
    copy_str(&mut fields, "chargetype", &s, 30);
    copy_str(&mut fields, "chargestate", &s, 4);
    copy_str(&mut fields, "soc", &s, 0);
    // The module's own units flag (`v2.S.1`, SPEC §7.1), not the renderer's.
    push_str(&mut fields, "units", &units_of(services, &cached));
    copy_str(&mut fields, "idealrange", &s, 6);
    copy_str(&mut fields, "estimatedrange", &s, 7);
    copy_str(&mut fields, "mode", &s, 5);
    copy_str(&mut fields, "chargelimit", &s, 8);
    copy_str(&mut fields, "chargeduration", &s, 9);
    copy_str(&mut fields, "chargeb4", &s, 10);
    copy_str(&mut fields, "chargekwh", &s, 11);
    copy_str(&mut fields, "chargesubstate", &s, 12);
    copy_str(&mut fields, "chargetimermode", &s, 15);
    copy_str(&mut fields, "chargestarttime", &s, 16);
    copy_str(&mut fields, "chargetimerstale", &s, 17);
    copy_str(&mut fields, "cac100", &s, 18);
    copy_str(&mut fields, "soh", &s, 33);
    copy_str(&mut fields, "charge_etr_full", &s, 19);
    copy_str(&mut fields, "charge_etr_limit", &s, 20);
    copy_str(&mut fields, "charge_limit_range", &s, 21);
    copy_str(&mut fields, "charge_limit_soc", &s, 22);
    copy_str(&mut fields, "cooldown_active", &s, 23);
    copy_str(&mut fields, "cooldown_tbattery", &s, 24);
    copy_str(&mut fields, "cooldown_timelimit", &s, 25);
    copy_str(&mut fields, "charge_estimate", &s, 26);
    copy_str(&mut fields, "charge_etr_range", &s, 27);
    copy_str(&mut fields, "charge_etr_soc", &s, 28);
    copy_str(&mut fields, "idealrange_max", &s, 29);
    copy_str(&mut fields, "batt_current", &s, 36);
    copy_str(&mut fields, "batt_range_speed", &s, 37);
    copy_str(&mut fields, "charge_kwh_grid", &s, 38);
    copy_str(&mut fields, "charge_kwh_grid_total", &s, 39);
    copy_str(&mut fields, "batt_capacity", &s, 40);
    }
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'D')
    && !slot_of(services, &cached, b'D')
    {
    let rendered_d = render_metrics_in(b'D', |name| metric(services, &cached, name), unit_of(services, &cached));
    let d = split_csv(&rendered_d);
    push_str(&mut fields, "m_msgtime_d", &stamp);
    fields.push(("m_msgage_d", Value::from(age)));
    let doors1 = bits(&d, 0);
    copy_mask(&mut fields, "cp_dooropen", doors1, 0x04);
    copy_mask(&mut fields, "pilotpresent", doors1, 0x08);
    copy_mask(&mut fields, "charging", doors1, 0x10);
    copy_mask(&mut fields, "caron", doors1, 0x80);
    copy_str(&mut fields, "temperature_pem", &d, 3);
    copy_str(&mut fields, "temperature_motor", &d, 4);
    copy_str(&mut fields, "temperature_battery", &d, 5);
    copy_str(&mut fields, "temperature_charger", &d, 18);
    copy_str(&mut fields, "temperature_ambient", &d, 10);
    copy_str(&mut fields, "temperature_cabin", &d, 20);
    // The same correction as status (`ApiHttpCore.pm:744`).
    copy_mask(&mut fields, "carawake", bits(&d, 11), 0x01);
    copy_str(&mut fields, "staletemps", &d, 12);
    copy_str(&mut fields, "staleambient", &d, 13);
    copy_mask(&mut fields, "charging_12v", bits(&d, 17), 0x10);
    copy_str(&mut fields, "vehicle12v", &d, 14);
    copy_str(&mut fields, "vehicle12v_ref", &d, 16);
    copy_str(&mut fields, "vehicle12v_current", &d, 19);
    }
  json_body(StatusCode::OK, &json_object(&fields), "Ok")
  }

/// The location function: position, speed and heading.
async fn location(services: &HttpServices, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let mut fields = Vec::new();
  // The same absence rule as `status_of` (SPEC §8.3); a paranoid `L`
  // record answers `502` (Perl `ApiHttpCore.pm:561`).
  if paranoid_of(services, &cached, b'L').is_some()
    {
    return paranoid_reject();
    }
  if let Some((stamp, age)) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'L')
    && !slot_of(services, &cached, b'L')
    {
    let rendered = render_metrics_in(b'L', |name| metric(services, &cached, name), unit_of(services, &cached));
    let l = split_csv(&rendered);
    push_str(&mut fields, "m_msgtime_l", &stamp);
    fields.push(("m_msgage_l", Value::from(age)));
    for (name, index) in [("latitude", 0), ("longitude", 1), ("direction", 2), ("altitude", 3), ("gpslock", 4), ("stalegps", 5), ("speed", 6), ("tripmeter", 7), ("drivemode", 8), ("power", 9), ("energyused", 10), ("energyrecd", 11), ("invpower", 12), ("invefficiency", 13)]
      {
      copy_str(&mut fields, name, &l, index);
      }
    }
  json_body(StatusCode::OK, &json_object(&fields), "Ok")
  }

/// The TPMS function: per-tyre pressure, temperature, health and alert.
async fn tpms(services: &HttpServices, username: &str, vehicle: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  // SPEC §8.3 (Perl `ApiHttpCore.pm:511,561`): a paranoid `Y` or `W`
  // record answers `502`.
  if paranoid_of(services, &cached, b'Y').is_some() || paranoid_of(services, &cached, b'W').is_some()
    {
    return paranoid_reject();
    }
  let rendered_y = render_metrics_in(b'Y', |name| metric(services, &cached, name), unit_of(services, &cached));
  if metric(services, &cached, "v.t.pressure").is_some() && !slot_of(services, &cached, b'Y') || metric(services, &cached, "v.t.temp").is_some() || metric(services, &cached, "v.t.health").is_some() || metric(services, &cached, "v.t.alert").is_some()
    {
    return json_body(StatusCode::OK, &tpms_y(services, &cached, &rendered_y), "Ok");
    }
  let rendered_w = render_metrics_in(b'W', |name| metric(services, &cached, name), unit_of(services, &cached));
  // A W record with no stored tyre metrics renders as nine default zeros.
  // That is the absence the contract answers with `{}`.
  if rendered_w.is_empty() || rendered_w.split(',').all(|item| item == "0") || slot_of(services, &cached, b'W')
    {
    return json_body(StatusCode::OK, &json_object(&[]), "Ok");
    }
  let w = split_csv(&rendered_w);
  let (stamp, age) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'W').unwrap_or_else(|| (stamp_of(unix_ms()), 0));
  let mut fields = vec![
    ("m_msgtime_w", Value::String(stamp)),
    ("m_msgage_w", Value::from(age)),
  ];
  copy_str(&mut fields, "fr_pressure", &w, 0);
  copy_str(&mut fields, "fr_temperature", &w, 1);
  copy_str(&mut fields, "rr_pressure", &w, 2);
  copy_str(&mut fields, "rr_temperature", &w, 3);
  copy_str(&mut fields, "fl_pressure", &w, 4);
  copy_str(&mut fields, "fl_temperature", &w, 5);
  copy_str(&mut fields, "rl_pressure", &w, 6);
  copy_str(&mut fields, "rl_temperature", &w, 7);
  copy_str(&mut fields, "staletpms", &w, 8);
  json_body(StatusCode::OK, &json_object(&fields), "Ok")
  }

/// The Y form (`ApiHttpCore.pm:520-551`). Wheel names come from the stored
/// name list; a vehicle without one uses `fl,fr,rl,rr` (SPEC §8.3).
fn tpms_y(services: &HttpServices, cached: &ovms_core::CachedVehicle, rendered: &str) -> Value
  {
  let parts = split_csv(rendered);
  let mut cursor = 0usize;
  let names = take_section(&parts, &mut cursor);
  let pressure = take_section(&parts, &mut cursor);
  let stale_pressure = take_one(&parts, &mut cursor);
  let temperature = take_section(&parts, &mut cursor);
  let stale_temperature = take_one(&parts, &mut cursor);
  let health = take_section(&parts, &mut cursor);
  let stale_health = take_one(&parts, &mut cursor);
  let alert = take_section(&parts, &mut cursor);
  let stale_alert = take_one(&parts, &mut cursor);
  let names = if names.is_empty()
    {
    ovms_v2::default_wheels().iter().map(|name| (*name).to_string()).collect()
    }
  else
    {
    names
    };
  let mut fields = Vec::new();
  for (index, name) in names.iter().enumerate()
    {
    let name = name.to_ascii_lowercase();
    if let Some(value) = pressure.get(index)
      {
      fields.push((format!("{name}_pressure_kpa"), Value::String(value.clone())));
      let psi = value.parse::<f64>().unwrap_or(0.0) * KPA_TO_PSI;
      fields.push((format!("{name}_pressure"), number_of(psi)));
      }
    if let Some(value) = temperature.get(index)
      {
      fields.push((format!("{name}_temperature"), Value::String(value.clone())));
      }
    if let Some(value) = health.get(index)
      {
      fields.push((format!("{name}_health"), Value::String(value.clone())));
      }
    if let Some(value) = alert.get(index)
      {
      fields.push((format!("{name}_alert"), Value::String(value.clone())));
      }
    }
  let (stamp, age) = record_age(services, &cached.owner_username, &cached.vehicle_id, b'Y').unwrap_or_else(|| (stamp_of(unix_ms()), 0));
  fields.push(("m_msgtime_y".to_string(), Value::String(stamp.clone())));
  fields.push(("m_msgage_y".to_string(), Value::from(age)));
  fields.push(("stale_pressure".to_string(), Value::String(stale_pressure.clone())));
  fields.push(("stale_temperature".to_string(), Value::String(stale_temperature.clone())));
  fields.push(("stale_health".to_string(), Value::String(stale_health.clone())));
  fields.push(("stale_alert".to_string(), Value::String(stale_alert.clone())));
  // Copied from the Y timestamp for old clients (`ApiHttpCore.pm:549`).
  fields.push(("m_msgtime_w".to_string(), Value::String(stamp)));
  fields.push(("m_msgage_w".to_string(), Value::from(age)));
  let stale = [stale_pressure, stale_temperature, stale_health, stale_alert];
  let max = stale.iter().filter_map(|item| item.parse::<i64>().ok()).max().unwrap_or(0);
  fields.push(("staletpms".to_string(), Value::String(max.to_string())));
  json_object_owned(fields)
  }

/// Reads one count-prefixed section of the TPMS record.
fn take_section(parts: &[String], cursor: &mut usize) -> Vec<String>
  {
  let count = parts.get(*cursor).and_then(|text| text.parse::<usize>().ok()).unwrap_or(0);
  *cursor += 1;
  let mut out = Vec::new();
  for _ in 0..count
    {
    if let Some(value) = parts.get(*cursor)
      {
      out.push(value.clone());
      }
    *cursor += 1;
    }
  out
  }

/// Reads one TPMS field, `-1` past the end.
fn take_one(parts: &[String], cursor: &mut usize) -> String
  {
  let value = parts.get(*cursor).cloned().unwrap_or_else(|| "-1".to_string());
  *cursor += 1;
  value
  }

/// The historical function: stored records in the legacy CSV/JSON form.
async fn historical(services: &HttpServices, username: &str, vehicle: Option<&str>, kind: Option<&str>, since: Option<&str>) -> V1Outcome
  {
  let cached = match owned(services, username, vehicle).await
    {
    Ok(cached) => cached,
    Err(outcome) => return outcome,
    };
  let since = since.unwrap_or("1970-01-01");
  let since_ms = parse_stamp(since).unwrap_or(0);
  if let Some(kind) = kind
    {
    let rows = services.history.query(&HistoryFilter
      {
      vehicle_id: cached.vehicle_id.clone(),
      record_type: Some(kind.to_string()),
      from: Some(since_ms + 1),
      to: None,
      now: unix_ms(),
      limit: HISTORY_CAP,
      after: None,
      data_contains: None,
      data_letter: None,
      // SPEC §7.5, §30 D2: the v1 history starts at the current vehicle
      // row's `created_at`.
      since: Some(cached.created_at),
      }).await.unwrap_or_default();
    let body: Vec<Value> = rows.iter().map(|row| json_object(&[
      ("h_data", Value::String(row.data.clone())),
      // `h_recordnumber` is a JSON number, as DBI returns it
      // (`ApiHttpCore.pm:959`, golden corpus).
      ("h_recordnumber", Value::from(row.record_number)),
      ("h_timestamp", Value::String(stamp_of(row.timestamp))),
    ])).collect();
    return json_body(StatusCode::OK, &Value::Array(body), "Ok");
    }
  // The summary, over the rows after `since` (`DbDBI.pm:324-344`): one row
  // per type with `totalrecs` the rows after `since`, `distinctrecs` the
  // distinct record numbers among them, `first` and `last` the oldest and
  // newest of those rows, and `totalsize` the sum of the byte lengths of
  // type, data and vehicle id plus 20. The store has no aggregate with
  // `since`, so the rows are paged through the keyset query and summed here.
  let mut after = None;
  let mut types: BTreeMap<String, TypeSummary> = BTreeMap::new();
  loop
    {
    let rows = services.history.query(&HistoryFilter
      {
      vehicle_id: cached.vehicle_id.clone(),
      record_type: None,
      from: Some(since_ms + 1),
      to: None,
      now: unix_ms(),
      limit: HISTORY_CAP,
      after,
      data_contains: None,
      data_letter: None,
      // SPEC §7.5, §30 D2: the v1 history starts at the current vehicle
      // row's `created_at`.
      since: Some(cached.created_at),
      }).await.unwrap_or_default();
    let page = rows.len();
    for row in &rows
      {
      let summary = types.entry(row.record_type.clone()).or_insert_with(|| TypeSummary
        {
        oldest: row.timestamp,
        newest: row.timestamp,
        ..TypeSummary::default()
        });
      summary.count += 1;
      summary.distinct.insert(row.record_number);
      summary.oldest = summary.oldest.min(row.timestamp);
      summary.newest = summary.newest.max(row.timestamp);
      summary.size += (row.record_type.len() + row.data.len() + row.vehicle_id.len() + 20) as i64;
      }
    if page < HISTORY_CAP as usize
      {
      break;
      }
    let last = &rows[page - 1];
    after = Some((last.timestamp, last.record_number, last.id));
    }
  let body: Vec<Value> = types.iter().map(|(kind, summary)| json_object(&[
    // The counts are JSON numbers, as DBI returned them (golden corpus);
    // `totalsize` is a string, as DBI returns a `SUM`.
    ("distinctrecs", Value::from(summary.distinct.len() as i64)),
    ("first", Value::String(stamp_of(summary.oldest))),
    ("h_recordtype", Value::String(kind.clone())),
    ("last", Value::String(stamp_of(summary.newest))),
    ("totalrecs", Value::from(summary.count)),
    ("totalsize", Value::String(summary.size.to_string())),
  ])).collect();
  json_body(StatusCode::OK, &Value::Array(body), "Ok")
  }

/// One record type's summary figures.
#[derive(Default)]
struct TypeSummary
  {
  count: i64,
  distinct: std::collections::HashSet<i64>,
  oldest: i64,
  newest: i64,
  size: i64,
  }

/// One live metric value by legacy name.
fn metric(services: &HttpServices, cached: &ovms_core::CachedVehicle, name: &str) -> Option<String>
  {
  let path = ovms_core::metric_name_to_path(name)?;
  services.kernel.live().metric(&cached.owner_username, &cached.vehicle_id, &path).map(|entry| entry.value)
  }

/// The module's own units flag: field 1 of its latest `S` record, stored as
/// the metric `v2.S.1` (SPEC §7.1, §8.3). `K` until an `S` has arrived.
fn units_of(services: &HttpServices, cached: &ovms_core::CachedVehicle) -> String
  {
  metric(services, cached, "v2.S.1").unwrap_or_else(|| "K".to_string())
  }

/// The same flag as a unit for the renderer (SPEC §7.1: records are
/// rendered in the module's own units, as Perl relayed them).
fn unit_of(services: &HttpServices, cached: &ovms_core::CachedVehicle) -> ovms_v2::Unit
  {
  ovms_v2::Unit::parse(&units_of(services, cached))
  }

/// The valid paranoid record of one code, when the vehicle has one
/// (SPEC §8.1, §8.3). A record whose token no longer matches the vehicle's
/// is invalid and is never served (`ApiV2.pm:1002-1005`).
fn paranoid_of(services: &HttpServices, cached: &ovms_core::CachedVehicle, code: u8) -> Option<ovms_core::PersistRecord>
  {
  services.kernel.paranoid_record(&cached.vehicle_id, code)
  }

/// Whether the code's slot is occupied by a paranoid record, valid or not.
/// The `EM` replaced the plain record of that code, so a route renders
/// nothing plain for it either way (Perl's `m_valid = 0` rows were not
/// returned by `DbGetMessages`, `DbDBI.pm:264-275`).
fn slot_of(services: &HttpServices, cached: &ovms_core::CachedVehicle, code: u8) -> bool
  {
  services.kernel.paranoid_slot(&cached.vehicle_id, code).is_some()
  }

/// Perl's paranoid rejection (`ApiHttpCore.pm:407,511,561,611,666`).
fn paranoid_reject() -> V1Outcome
  {
  reply(StatusCode::BAD_GATEWAY, "text/plain", "Paranoid vehicles not supported by api\n", "Bad Gateway")
  }

/// The age and stamp of a stored v2 record: the newest update among the
/// metrics the record stored (SPEC §7.1).
fn record_age(services: &HttpServices, username: &str, vehicle: &str, code: u8) -> Option<(String, i64)>
  {
  // A record with a field table is stored as its metrics, not as one `v2/<code>`
  // value (SPEC section 7.1), so the record's time is the newest update among the
  // metrics that belong to it. A raw record keeps its time on `v2/<code>`.
  let label = code as char;
  let exact = format!("v2.{label}");
  let prefix = format!("v2.{label}.");
  let mut newest = None;
  for item in services.kernel.live().metrics(username, vehicle)
    {
    let Some(path) = item.topic.rsplit("/metric/").next()
    else
      {
      continue;
      };
    let Some(name) = ovms_core::metric_path_to_name(path)
    else
      {
      continue;
      };
    let owns = name == exact || name.starts_with(&prefix) || ovms_v2::codes_for_metric(&name).contains(&code);
    if !owns
      {
      continue;
      }
    let ovms_core::LiveWrite::Metric(entry) = item.entry
    else
      {
      continue;
      };
    newest = Some(newest.unwrap_or(0).max(entry.updated));
    }
  let newest = newest?;
  let age = (unix_ms().saturating_sub(newest) / 1000).max(0);
  Some((stamp_of(newest), age))
  }

/// A JSON v1 answer with the canonical, newline-terminated body.
fn json_body(status: StatusCode, value: &Value, reason: &'static str) -> V1Outcome
  {
  V1Outcome::Reply
    {
    status,
    content_type: "application/json",
    body: canonical(value),
    reason,
    cookie: None,
    }
  }

/// `JSON::XS` canonical: keys sorted by byte order, plus a trailing newline
/// (`ApiHttpCore.pm:174`).
fn canonical(value: &Value) -> String
  {
  let mut out = String::new();
  write_canonical(&mut out, value);
  out.push('\n');
  out
  }

/// Writes JSON with sorted keys — the legacy canonical form.
fn write_canonical(out: &mut String, value: &Value)
  {
  match value
    {
    Value::Object(map) =>
      {
      out.push('{');
      let mut keys: Vec<&String> = map.keys().collect();
      keys.sort();
      for (index, key) in keys.iter().enumerate()
        {
        if index > 0
          {
          out.push(',');
          }
        out.push_str(&serde_json::to_string(key).unwrap_or_default());
        out.push(':');
        write_canonical(out, &map[*key]);
        }
      out.push('}');
      }
    Value::Array(items) =>
      {
      out.push('[');
      for (index, item) in items.iter().enumerate()
        {
        if index > 0
          {
          out.push(',');
          }
        write_canonical(out, item);
        }
      out.push(']');
      }
    other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
    }
  }

/// Builds a JSON object from (key, value) pairs.
fn json_object(fields: &[(&str, Value)]) -> Value
  {
  let mut map = Map::new();
  for (key, value) in fields
    {
    map.insert((*key).to_string(), value.clone());
    }
  Value::Object(map)
  }

/// Builds a JSON object from owned pairs.
fn json_object_owned(fields: Vec<(String, Value)>) -> Value
  {
  Value::Object(fields.into_iter().collect())
  }

/// Appends one string field.
fn push_str(fields: &mut Vec<(&str, Value)>, name: &'static str, value: &str)
  {
  fields.push((name, Value::String(value.to_string())));
  }

/// Appends one record column, empty past the end.
fn copy_str(fields: &mut Vec<(&str, Value)>, name: &'static str, columns: &[String], index: usize)
  {
  fields.push((name, Value::String(columns.get(index).cloned().unwrap_or_default())));
  }

/// Appends one flags-and-mask field.
fn copy_mask(fields: &mut Vec<(&str, Value)>, name: &'static str, flags: i64, mask: i64)
  {
  fields.push((name, Value::from(flags & mask)));
  }

/// One record column parsed as an integer, 0 past the end.
fn bits(columns: &[String], index: usize) -> i64
  {
  columns.get(index).and_then(|text| text.parse().ok()).unwrap_or(0)
  }

/// Splits a comma-separated record column.
fn split_csv(text: &str) -> Vec<String>
  {
  text.split(',').map(str::to_string).collect()
  }

/// A JSON number, 0 for a non-finite value.
fn number_of(value: f64) -> Value
  {
  serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::from(0))
  }

/// A secret shown as `****` plus its tail.
fn masked(tail: &str) -> String
  {
  format!("****{tail}")
  }

/// A form field or its default.
fn field_or(fields: &HashMap<String, String>, name: &str, default: &str) -> String
  {
  fields.get(name).filter(|value| !value.is_empty()).cloned().unwrap_or_else(|| default.to_string())
  }

/// Query parameters, then form fields. The query wins, matching Perl's
/// `query_param` (`ApiHttpCore.pm:1021`). Fuzzed by `fuzz/v1_query_form.rs`.
pub fn fields_of(query: &str, raw: &[u8], headers: &HeaderMap) -> HashMap<String, String>
  {
  let mut fields = HashMap::new();
  let content_type = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("");
  if content_type.starts_with("application/x-www-form-urlencoded")
    {
    decode_pairs(&String::from_utf8_lossy(raw), &mut fields);
    }
  else if content_type.starts_with("multipart/form-data")
    {
    decode_multipart(raw, content_type, &mut fields);
    }
  decode_pairs(query, &mut fields);
  fields
  }

/// The `boundary` parameter of a `multipart/form-data` content type, quoted
/// or bare.
fn boundary_of(content_type: &str) -> Option<String>
  {
  let lower = content_type.to_ascii_lowercase();
  let at = lower.find("boundary=")?;
  let rest = content_type[at + "boundary=".len()..].trim_start();
  if let Some(quoted) = rest.strip_prefix('"')
    {
    let end = quoted.find('"')?;
    return Some(quoted[..end].to_string());
    }
  let end = rest.find(';').unwrap_or(rest.len());
  Some(rest[..end].trim_end().to_string())
  }

/// A `multipart/form-data` body's text parts, as Perl's `$req->parm` read
/// them (`ApiHttpCore.pm:183-187`; SPEC §8.3). Only a part without a
/// `filename` counts. Byte scanning only: a malformed body yields no
/// fields, never a panic. The body cap (`limits.http_body_bytes`, 64 KiB)
/// already bounds the scan.
fn decode_multipart(raw: &[u8], content_type: &str, into: &mut HashMap<String, String>)
  {
  let Some(boundary) = boundary_of(content_type)
  else
    {
    return;
    };
  let dash_boundary = format!("--{boundary}").into_bytes();
  let Some(first) = find_sub(raw, &dash_boundary)
  else
    {
    return;
    };
  // After the first delimiter: the closing `--`, or the CRLF before the
  // first part.
  let mut cursor = first + dash_boundary.len();
  if raw.get(cursor..cursor + 2) == Some(b"--")
    {
    return;
    }
  if raw.get(cursor..cursor + 2) == Some(b"\r\n")
    {
    cursor += 2;
    }
  let separator = format!("\r\n--{boundary}").into_bytes();
  while cursor <= raw.len()
    {
    let Some(at) = find_sub(&raw[cursor..], &separator)
    else
      {
      break;
      };
    let part = &raw[cursor..cursor + at];
    if let Some((name, value)) = part_fields(part)
      {
      into.insert(name, value);
      }
    cursor += at + separator.len();
    if raw.get(cursor..cursor + 2) == Some(b"--")
      {
      break;
      }
    if raw.get(cursor..cursor + 2) == Some(b"\r\n")
      {
      cursor += 2;
      }
    }
  }

/// One part: its `name` and, when the part carries no `filename`, its text.
fn part_fields(part: &[u8]) -> Option<(String, String)>
  {
  let at = find_sub(part, b"\r\n\r\n")?;
  let (head, value) = part.split_at(at);
  let value = &value[4..];
  let head = String::from_utf8_lossy(head);
  let mut name = None;
  let mut file = false;
  for line in head.lines()
    {
    if !line.to_ascii_lowercase().starts_with("content-disposition")
      {
      continue;
      }
    for piece in line.split(';')
      {
      let piece = piece.trim();
      let lower = piece.to_ascii_lowercase();
      if lower.starts_with("filename=")
        {
        file = true;
        }
      else if lower.starts_with("name=")
        {
        name = Some(unquote(&piece["name=".len()..]));
        }
      }
    }
  let name = name?;
  if file
    {
    return None;
    }
  Some((name, String::from_utf8_lossy(value).into_owned()))
  }

/// A quoted-string parameter value, unescaped; a bare token is itself.
fn unquote(text: &str) -> String
  {
  let text = text.trim();
  let Some(inner) = text.strip_prefix('"')
  else
    {
    return text.to_string();
    };
  let inner = inner.strip_suffix('"').unwrap_or(inner);
  let mut out = String::new();
  let mut chars = inner.chars();
  while let Some(ch) = chars.next()
    {
    if ch == '\\'
      {
      if let Some(next) = chars.next()
        {
        out.push(next);
        }
      }
    else
      {
      out.push(ch);
      }
    }
  out
  }

/// The byte offset of a sub-slice.
fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize>
  {
  if needle.is_empty() || haystack.len() < needle.len()
    {
    return None;
    }
  (0..=haystack.len() - needle.len()).find(|at| &haystack[*at..*at + needle.len()] == needle)
  }

/// Decodes `a=b&c=d` form pairs into the map.
fn decode_pairs(text: &str, into: &mut HashMap<String, String>)
  {
  for pair in text.split('&')
    {
    if pair.is_empty()
      {
      continue;
      }
    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
    into.insert(percent_decode(name), percent_decode(value));
    }
  }

/// `application/x-www-form-urlencoded` decoding (`+` is a space).
fn percent_decode(text: &str) -> String
  {
  let text = text.replace('+', " ");
  let bytes = text.as_bytes();
  let mut out = Vec::new();
  let mut index = 0;
  while index < bytes.len()
    {
    // Over bytes, never a `&str` slice: `%` followed by a multibyte
    // character is not a char boundary and the slice panics (review 3,
    // S11). A malformed escape is kept literal.
    if bytes[index] == b'%'
      && let Some(pair) = bytes.get(index + 1..index + 3)
      && let Some(byte) = hex_byte(pair)
      {
      out.push(byte);
      index += 3;
      continue;
      }
    out.push(bytes[index]);
    index += 1;
    }
  String::from_utf8_lossy(&out).into_owned()
  }

/// One `%XX` pair as a byte.
fn hex_byte(pair: &[u8]) -> Option<u8>
  {
  Some(hex_digit(pair.first()?)? << 4 | hex_digit(pair.get(1)?)?)
  }

/// One hex digit's value.
fn hex_digit(byte: &u8) -> Option<u8>
  {
  match byte
    {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
    }
  }

/// One named cookie's value.
fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String>
  {
  let header = headers.get(header::COOKIE)?.to_str().ok()?;
  for part in header.split(';')
    {
    let part = part.trim();
    if let Some(value) = part.strip_prefix(&format!("{name}="))
      {
      return Some(value.to_string());
      }
    }
  None
  }

/// A new session token: the hex of a SHA-256 over fresh random bytes.
fn token_value() -> String
  {
  hex(&sha256(&ovms_auth::random_bytes(64)))
  }

/// A new token id: the first 16 hex characters of a SHA-256 over fresh
/// random bytes.
fn token_id() -> String
  {
  hex(&sha256(&ovms_auth::random_bytes(16)))[..16].to_string()
  }

/// Lower-case hex encoding.
fn hex(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// Now, in whole seconds.
fn unix_secs() -> i64
  {
  unix_ms() / 1000
  }

/// `YYYY-MM-DD HH:MM:SS` UTC (`ApiHttpCore.pm`).
fn stamp_of(millis: i64) -> String
  {
  let secs = millis / 1000;
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400);
  let (year, month, day) = civil(days);
  format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", tod / 3600, tod % 3600 / 60, tod % 60)
  }

/// The legacy `YYYY-MM-DD HH:MM:SS` stamp as unix milliseconds.
fn parse_stamp(text: &str) -> Option<i64>
  {
  let (date, time) = text.split_once(' ').unwrap_or((text, "00:00:00"));
  let mut date = date.split('-');
  let year: i64 = date.next()?.parse().ok()?;
  let month: i64 = date.next()?.parse().ok()?;
  let day: i64 = date.next()?.parse().ok()?;
  let mut time = time.split(':');
  let hour: i64 = time.next().unwrap_or("0").parse().ok()?;
  let minute: i64 = time.next().unwrap_or("0").parse().ok()?;
  let second: i64 = time.next().unwrap_or("0").parse().ok()?;
  let days = days_of(year, month, day)?;
  Some((days * 86_400 + hour * 3600 + minute * 60 + second) * 1000)
  }

/// Days since the epoch to a civil date (Howard Hinnant's algorithm).
fn civil(mut days: i64) -> (i64, i64, i64)
  {
  days += 719_468;
  let era = days.div_euclid(146_097);
  let doe = days.rem_euclid(146_097) as u64;
  let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if month <= 2 { y + 1 } else { y };
  (year, month as i64, day as i64)
  }

/// A civil date to days since the epoch.
fn days_of(year: i64, month: i64, day: i64) -> Option<i64>
  {
  if !(1..=12).contains(&month) || !(1..=31).contains(&day)
    {
    return None;
    }
  let y = if month <= 2 { year - 1 } else { year };
  let era = y.div_euclid(400);
  let yoe = y.rem_euclid(400) as u64;
  let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
  let doy = (153 * mp + 2) / 5 + day as u64 - 1;
  let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  Some(era * 146_097 + doe as i64 - 719_468)
  }

/// The operation ids, so the guard test can check every one is routed.
pub fn operation_ids() -> Vec<String>
  {
  let mut ids = Vec::new();
  for (function, methods) in OPERATIONS
    {
    for method in *methods
      {
      ids.push(operation_id(function, method, false));
      ids.push(operation_id(function, method, true));
      }
    }
  ids
  }

const OPERATIONS: &[(&str, &[&str])] = &[
  ("cookie", &["GET", "DELETE"]),
  ("token", &["GET", "POST", "DELETE"]),
  ("vehicles", &["GET"]),
  ("vehicle", &["GET", "DELETE"]),
  ("protocol", &["GET"]),
  ("status", &["GET"]),
  ("tpms", &["GET"]),
  ("location", &["GET"]),
  ("charge", &["GET", "PUT", "DELETE"]),
  ("lock", &["GET", "PUT", "DELETE"]),
  ("valet", &["GET", "PUT", "DELETE"]),
  ("features", &["GET", "PUT"]),
  ("parameters", &["GET", "PUT"]),
  ("reset", &["PUT"]),
  ("homelink", &["PUT"]),
  ("historical", &["GET"]),
  ("token-missing", &["DELETE"]),
  ("historical-records", &["GET"]),
];

/// The contract's `operationId` of a v1 call, from the function name, the
/// method and the `/api/v1` prefix (`docs/api/v1.openapi.yaml`).
fn operation_id(function: &str, method: &str, prefixed: bool) -> String
  {
  let verb = match (function, method)
    {
    ("cookie", "GET") => "v1Login",
    ("cookie", "DELETE") => "v1Logout",
    ("token", "GET") => "v1ListTokens",
    ("token", "POST") => "v1CreateToken",
    ("token", "DELETE") => "v1DeleteToken",
    ("token-missing", _) => "v1DeleteTokenMissing",
    ("vehicles", _) => "v1ListVehicles",
    ("vehicle", "GET") => "v1GetVehicle",
    ("vehicle", "DELETE") => "v1DisconnectVehicle",
    ("protocol", _) => "v1GetProtocol",
    ("status", _) => "v1GetStatus",
    ("tpms", _) => "v1GetTpms",
    ("location", _) => "v1GetLocation",
    ("charge", "GET") => "v1GetCharge",
    ("charge", "PUT") => "v1PutCharge",
    ("charge", "DELETE") => "v1DeleteCharge",
    ("lock", "GET") => "v1GetLock",
    ("lock", "PUT") => "v1PutLock",
    ("lock", "DELETE") => "v1DeleteLock",
    ("valet", "GET") => "v1GetValet",
    ("valet", "PUT") => "v1PutValet",
    ("valet", "DELETE") => "v1DeleteValet",
    ("features", "GET") => "v1GetFeatures",
    ("features", "PUT") => "v1PutFeatures",
    ("parameters", "GET") => "v1GetParameters",
    ("parameters", "PUT") => "v1PutParameters",
    ("reset", _) => "v1Reset",
    ("homelink", _) => "v1Homelink",
    ("historical", _) => "v1GetHistoricalSummary",
    ("historical-records", _) => "v1GetHistoricalRecords",
    _ => "v1Unknown",
    };
  if prefixed
    {
    format!("{verb}Prefixed")
    }
  else
    {
    verb.to_string()
    }
  }

/// `AuthError` is named so a refused password and a refused key share one
/// answer. The v1 texts do not distinguish them (`ApiHttpCore.pm:1046`).
fn _auth_failed(err: AuthError) -> V1Outcome
  {
  let _ = err;
  reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized")
  }

/// `StoreError` likewise: a missing row and a refused row answer the same.
fn _store_failed(err: StoreError) -> V1Outcome
  {
  let _ = err;
  reply(StatusCode::UNAUTHORIZED, "text/plain", AUTH_FAILED, "Unauthorized")
  }

/// `Caller` is the v2 principal. v1 never builds one: a v1 credential is a
/// username plus a permit list, and the two must not be confused.
fn _caller(caller: Caller) -> String
  {
  match caller.principal
    {
    Principal::User { username } => username,
    Principal::ApiKey { username, .. } => username,
    Principal::Vehicle { vehicle_id } => vehicle_id,
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The multipart parser reads the documented `curl -F` call (G-MULTI) and
  /// never panics on a malformed body.
  #[test]
  fn multipart_parts_parse_and_malformed_bodies_do_not_panic()
    {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("multipart/form-data; boundary=\"ovms b\""));
    let body = b"--ovms b\r\nContent-Disposition: form-data; name=\"permit\"\r\n\r\nv2\r\n--ovms b--\r\n";
    let fields = fields_of("", body, &headers);
    assert_eq!(fields.get("permit").map(String::as_str), Some("v2"));
    // A quoted boundary with a space, a missing boundary, a truncated body
    // and a bare preamble all answer without fields and without a panic.
    for (content_type, body) in
      [
        ("multipart/form-data", &b""[..]),
        ("multipart/form-data; boundary=ovms", &b"--ovms"[..]),
        ("multipart/form-data; boundary=ovms", b"--ovms\r\nno-headers\r\n--ovms--"),
        ("multipart/form-data; boundary=ovms", b"--ovms\r\nContent-Disposition: form-data; name=\"a\"; filename=\"f\"\r\n\r\nb\r\n--ovms--\r\n"),
      ]
      {
      let mut headers = HeaderMap::new();
      headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(content_type).expect("type"));
      assert!(fields_of("", body, &headers).is_empty(), "{content_type}");
      }
    // The normal path once more, with a preamble before the first boundary.
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("multipart/form-data; boundary=ovms"));
    let fields = fields_of("", b"preamble\r\n--ovms\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nb\r\n--ovms--\r\n", &headers);
    assert_eq!(fields.get("a").map(String::as_str), Some("b"));
    }
  #[test]
  fn canonical_sorts_keys_and_appends_newline()
    {
    let value = json_object(&[("b", Value::from(1)), ("a", Value::String("x".to_string()))]);
    assert_eq!(canonical(&value), "{\"a\":\"x\",\"b\":1}\n");
    }

  #[test]
  fn split_api_accepts_both_prefixes()
    {
    assert_eq!(split_api("/api/status/DEMO"), Some(("status".to_string(), vec!["DEMO".to_string()])));
    assert_eq!(split_api("/api/v1/status/DEMO"), Some(("status".to_string(), vec!["DEMO".to_string()])));
    assert!(split_api("/api/v2/vehicles").is_none());
    assert!(split_api("/file/x").is_none());
    }

  /// SPEC §9.1: a path segment arrives percent-encoded; a vehicle id with a
  /// `%` or a space reaches the lookup as it is stored. `+` stays a plus
  /// sign in a path, and a broken escape stays as it is.
  #[test]
  fn path_segments_decode_as_path_segments()
    {
    assert_eq!(decode_path_segment("a%20b"), "a b");
    assert_eq!(decode_path_segment("a%2Bb"), "a+b");
    assert_eq!(decode_path_segment("a+b"), "a+b");
    assert_eq!(decode_path_segment("a%25b"), "a%b");
    assert_eq!(decode_path_segment("%C3%A4"), "ä");
    assert_eq!(decode_path_segment("a%zz"), "a%zz");
    assert_eq!(decode_path_segment("a%2"), "a%2");
    assert_eq!(encode_path_segment("john smith"), "john%20smith");
    assert_eq!(encode_path_segment("a@b.c"), "a%40b.c");
    }

  #[test]
  fn stamp_round_trips()
    {
    assert_eq!(stamp_of(0), "1970-01-01 00:00:00");
    assert_eq!(parse_stamp("2025-12-12 10:00:00"), Some(1_765_533_600_000));
    assert_eq!(stamp_of(1_765_533_600_000), "2025-12-12 10:00:00");
    }

  /// Review 3, S11: `%` followed by a multibyte character is not a char
  /// boundary. The decode must not panic, and a malformed escape stays
  /// literal.
  #[test]
  fn percent_decode_keeps_a_malformed_escape_literal()
    {
    assert_eq!(percent_decode("bob"), "bob");
    assert_eq!(percent_decode("a+b"), "a b");
    assert_eq!(percent_decode("%41"), "A");
    assert_eq!(percent_decode("%€x"), "%€x");
    assert_eq!(percent_decode("%"), "%");
    assert_eq!(percent_decode("%4"), "%4");
    assert_eq!(percent_decode("%4G"), "%4G");
    }

  /// Review 3, S12: one /64 is one key, and an idle address is forgotten on
  /// the next insert rather than on every request.
  #[test]
  fn gate_keys_ipv6_by_prefix_and_forgets_the_idle()
    {
    let gate = V1Gate::new();
    let left: IpAddr = "2001:db8:1:2::1".parse().unwrap();
    let right: IpAddr = "2001:db8:1:2::ffff".parse().unwrap();
    let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
    assert_eq!(address_prefix(left), address_prefix(right));
    assert_ne!(address_prefix(left), address_prefix(other));
    let mapped: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
    assert_eq!(address_prefix(mapped), IpAddr::from([192, 0, 2, 1]));
    assert!(gate.admit(left, 2, 60, 240, 1_000).is_ok());
    assert!(gate.admit(right, 2, 60, 240, 1_000).is_ok());
    // The third request from the same /64 is over the burst of 2.
    assert!(gate.admit(left, 2, 60, 240, 1_000).is_err());
    // A different /64 starts with its own budget.
    assert!(gate.admit(other, 2, 60, 240, 1_000).is_ok());
    // Five idle minutes forgets the address; the next insert sweeps it.
    assert!(gate.admit(other, 2, 60, 240, 1_000 + 301).is_ok());
    assert_eq!(gate.inner.lock().len(), 1);
    }

  /// The refill regains `per_minute` at every minute boundary and caps the
  /// budget at `max`. The clock is a parameter here, so the boundary
  /// itself is under test with a fixed clock; the HTTP-level
  /// `v1_rate_limit_per_address` runs with a refill of zero to stay clear
  /// of the wall clock (stage 7, item 14: a minute rollover between its
  /// requests reset the budget and the third request answered 200).
  #[test]
  fn gate_refills_per_minute_up_to_max()
    {
    let gate = V1Gate::new();
    let ip: IpAddr = "10.2.0.1".parse().unwrap();
    // The burst of 2 spends; the third request is over, with a minute of
    // `Retry-After`.
    assert!(gate.admit(ip, 2, 60, 240, 1_000).is_ok());
    assert!(gate.admit(ip, 2, 60, 240, 1_000).is_ok());
    assert_eq!(gate.admit(ip, 2, 60, 240, 1_000), Err(60));
    // A spent minute refills by `per_minute` and the budget answers
    // exactly that many times again inside it.
    assert!(gate.admit(ip, 2, 60, 240, 1_060).is_ok());
    for _ in 0..59
      {
      assert!(gate.admit(ip, 2, 60, 240, 1_060).is_ok());
      }
    assert_eq!(gate.admit(ip, 2, 60, 240, 1_060), Err(60));
    // Ten spent minutes would regain 600; the cap holds the budget at
    // `max`, and the refill is spent from there.
    assert!(gate.admit(ip, 2, 60, 240, 1_000 + 601).is_ok());
    let quota = gate.inner.lock().get(&ip).map(|bucket| bucket.quota);
    assert_eq!(quota, Some(240 - 1), "the refill capped the budget at max");
    assert!(gate.admit(ip, 2, 60, 240, 1_000 + 601).is_ok());
    }

  /// Review 3, S12: a full map evicts the oldest entry.
  #[test]
  fn gate_evicts_the_oldest_at_the_cap()
    {
    let gate = V1Gate::new();
    for index in 0..GATE_CAP
      {
      let ip = IpAddr::from((index as u32).saturating_add(1).to_be_bytes());
      assert!(gate.admit(ip, 120, 60, 240, 1_000).is_ok());
      }
    assert_eq!(gate.inner.lock().len(), GATE_CAP);
    // 10.0.0.1 is already in the map (it is index 167772160). A fresh address
    // is what forces the eviction.
    let extra = IpAddr::from([11, 0, 0, 1]);
    assert!(gate.admit(extra, 120, 60, 240, 1_000).is_ok());
    assert_eq!(gate.inner.lock().len(), GATE_CAP);
    assert!(!gate.inner.lock().contains_key(&IpAddr::from([0, 0, 0, 1])), "the oldest entry was evicted");
    }

  /// Review 1, R1-16: the sweep runs on the insert of a new address, or at
  /// most once per five seconds otherwise. A thousand requests from one
  /// address in the same second sweep once; a new address sweeps again; a
  /// later sweep (five seconds of clock) keeps the idle expiry working.
  #[test]
  fn v1_gate_sweeps_only_on_insert()
    {
    let gate = V1Gate::new();
    let ip: IpAddr = "10.1.0.1".parse().unwrap();
    assert!(gate.admit(ip, 100_000, 60, 240, 1_000).is_ok());
    assert_eq!(gate.sweeps.load(std::sync::atomic::Ordering::Relaxed), 1, "the first request inserts and sweeps");
    for _ in 0..1_000
      {
      assert!(gate.admit(ip, 100_000, 60, 240, 1_000).is_ok());
      }
    assert_eq!(gate.sweeps.load(std::sync::atomic::Ordering::Relaxed), 1, "repeat requests in the same second sweep nothing");
    let other: IpAddr = "10.1.0.2".parse().unwrap();
    assert!(gate.admit(other, 100_000, 60, 240, 1_000).is_ok());
    assert_eq!(gate.sweeps.load(std::sync::atomic::Ordering::Relaxed), 2, "the new address sweeps");
    // Five idle minutes: the next admit sweeps, by the five-second rule.
    assert!(gate.admit(ip, 100_000, 60, 240, 1_000 + 301).is_ok());
    assert_eq!(gate.sweeps.load(std::sync::atomic::Ordering::Relaxed), 3, "the overdue sweep ran");
    assert_eq!(gate.inner.lock().len(), 1, "the idle address was swept");
    }
  }
