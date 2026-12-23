// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Scheme `0x30` crypto, byte for byte with `ApiV2.pm`.
//!
//! Server token: 22 characters from the Base64 alphabet (`ApiV2.pm:39`, `:508-510`).
//! Digests: `encode_base64(HMAC-MD5(password, token), '')` (`ApiV2.pm:476-513`).
//! Session key: raw HMAC-MD5(password, server token concatenated with client token)
//! (`ApiV2.pm:515-519`). Two RC4 streams, each primed with 1024 zero bytes
//! (`ApiV2.pm:521-524`). The module's digest omits `=` padding; comparison is
//! constant time (SPEC §8.1). An empty vehicle password never authenticates.

use std::collections::
  {
  HashMap,
  VecDeque,
  };

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::Mac;
use zeroize::Zeroize;

use crate::error::V2Error;

type HmacMd5 = hmac::Hmac<md5::Md5>;

const PRIME_BYTES: usize = 1024;
const TOKEN_LEN: usize = 22;
pub const MIN_CLIENT_TOKEN: usize = 16;
const REMEMBER: usize = 32;
const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// Cap on vehicles remembered. SPEC bounds the tokens per vehicle, not the map.
const VEHICLE_CAP: usize = 65_536;
const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// RC4 keystream state (KSA done, PRGA pending), one stream per direction.
pub struct Rc4
  {
  x: u8,
  y: u8,
  state: [u8; 256],
  }

impl Rc4
  {
  /// Key scheduling: permutation initialised from the key, as Perl's `Crypt::RC4`.
  pub fn new(key: &[u8]) -> Result<Self, V2Error>
    {
    if key.is_empty()
      {
      return Err(V2Error::BadFrame);
      }
    let mut state = [0u8; 256];
    for (index, byte) in state.iter_mut().enumerate()
      {
      *byte = index as u8;
      }
    let mut j: u8 = 0;
    let mut k = 0;
    for i in 0..256
      {
      let a = state[i];
      j = j.wrapping_add(a).wrapping_add(key[k]);
      state[i] = state[j as usize];
      state[j as usize] = a;
      k += 1;
      if k >= key.len()
        {
        k = 0;
        }
      }
    Ok(Self
      {
      x: 0,
      y: 0,
      state,
      })
    }

  /// Encrypt or decrypt in place; RC4 is its own inverse and both streams
  /// (server-to-car, car-to-server) keep independent state.
  pub fn crypt(&mut self, data: &mut [u8])
    {
    let mut x = self.x;
    let mut y = self.y;
    for byte in data.iter_mut()
      {
      x = x.wrapping_add(1);
      let a = self.state[x as usize];
      y = y.wrapping_add(a);
      let b = self.state[y as usize];
      self.state[x as usize] = b;
      self.state[y as usize] = a;
      *byte ^= self.state[a.wrapping_add(b) as usize];
      }
    self.x = x;
    self.y = y;
    }

  /// Discard 1024 keystream bytes. Perl passes 1024 zero bytes (`ApiV2.pm:522`).
  pub fn prime(&mut self)
    {
    let mut discard = [0u8; PRIME_BYTES];
    self.crypt(&mut discard);
    }
  }

/// HMAC-MD5 over `message` with `key` — the only MAC the v2 protocol allows.
pub fn hmac_md5(key: &[u8], message: &[u8]) -> Result<[u8; 16], V2Error>
  {
  let mut mac = HmacMd5::new_from_slice(key).map_err(|_| V2Error::BadFrame)?;
  mac.update(message);
  let bytes = mac.finalize().into_bytes();
  let mut digest = [0u8; 16];
  digest.copy_from_slice(&bytes);
  Ok(digest)
  }

/// Standard Base64 with padding, as `encode_base64` in Perl.
pub fn b64_encode(data: &[u8]) -> String
  {
  STANDARD.encode(data)
  }

/// Standard Base64 decode; malformed input is a frame error, not a panic.
pub fn b64_decode(data: &[u8]) -> Result<Vec<u8>, V2Error>
  {
  STANDARD.decode(data).map_err(|_| V2Error::BadFrame)
  }

/// `encode_base64(HMAC-MD5(password, token))` — the digest both sides exchange.
pub fn digest_b64(password: &str, token: &str) -> Result<String, V2Error>
  {
  Ok(b64_encode(&hmac_md5(password.as_bytes(), token.as_bytes())?))
  }

/// Constant-time compare of two Base64 HMAC-MD5 digests. Padding may be omitted.
pub fn digest_matches(expected: &str, presented: &str) -> bool
  {
  let left = decode_digest(expected).unwrap_or([0; 16]);
  let right = decode_digest(presented).unwrap_or([1; 16]);
  let ok = ct_eq(&left, &right);
  expected.len() >= 22 && presented.len() >= 22 && decode_digest(expected).is_ok() && decode_digest(presented).is_ok() && ok
  }

/// Base64-decode a 16-byte digest, tolerating the module's missing `=` padding.
fn decode_digest(text: &str) -> Result<[u8; 16], ()>
  {
  let mut padded = text.trim_end_matches('=').to_string();
  let remainder = padded.len() % 4;
  if remainder != 0
    {
    padded.extend(std::iter::repeat_n('=', 4 - remainder));
    }
  let bytes = STANDARD.decode(padded.as_bytes()).map_err(|_| ())?;
  if bytes.len() != 16
    {
    return Err(());
    }
  let mut digest = [0u8; 16];
  digest.copy_from_slice(&bytes);
  Ok(digest)
  }

/// Byte-wise constant-time equality; length mismatch returns early, which
/// leaks nothing the protocol does not already show.
pub fn ct_eq(left: &[u8], right: &[u8]) -> bool
  {
  if left.len() != right.len()
    {
    return false;
    }
  let mut diff = 0u8;
  for (a, b) in left.iter().zip(right.iter())
    {
    diff |= a ^ b;
    }
  diff == 0
  }

/// `HMAC-MD5(password, server_token || client_token)` — the RC4 key both
/// directions derive independently (`ApiV2.pm:515-519`).
pub fn session_key(password: &str, server_token: &str, client_token: &str) -> Result<SessionKey, V2Error>
  {
  let mut message = Vec::with_capacity(server_token.len() + client_token.len());
  message.extend(server_token.as_bytes());
  message.extend(client_token.as_bytes());
  let digest = hmac_md5(password.as_bytes(), &message)?;
  Ok(SessionKey(digest))
  }

/// 22-character server token. The alphabet matches Perl; the bytes come from the OS RNG.
pub fn server_token() -> String
  {
  let mut raw = [0u8; TOKEN_LEN];
  rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
  raw.iter().map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char).collect()
  }

/// The derived RC4 key. Zeroised on drop and redacted in `Debug`.
pub struct SessionKey([u8; 16]);

impl SessionKey
  {
  /// Raw key bytes for the two `Rc4` streams.
  pub fn as_bytes(&self) -> &[u8; 16]
    {
    &self.0
    }
  }

impl Drop for SessionKey
  {
  /// The key material leaves memory with the session.
  fn drop(&mut self)
    {
    self.0.zeroize();
    }
  }

impl std::fmt::Debug for SessionKey
  {
  /// Never show key material in logs or panics.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("***")
    }
  }

/// Last 32 client tokens per vehicle, refused when repeated within 24 h.
/// The session owns this. The map is capped so a flood of vehicle ids cannot grow it.
pub struct ClientTokens
  {
  order: VecDeque<String>,
  by_vehicle: HashMap<String, VecDeque<(String, i64)>>,
  }

impl ClientTokens
  {
  /// An empty replay window.
  pub fn new() -> Self
    {
    Self
      {
      order: VecDeque::new(),
      by_vehicle: HashMap::new(),
      }
    }

  /// Record `token` for `vehicle` at `now_ms`. `Err(Replay)` when it is already among the last 32 and younger than 24 h.
  pub fn observe(&mut self, vehicle: &str, token: &str, now_ms: i64) -> Result<(), V2Error>
    {
    if !self.by_vehicle.contains_key(vehicle) && self.by_vehicle.len() >= VEHICLE_CAP
      && let Some(old) = self.order.pop_front()
      {
      self.by_vehicle.remove(&old);
      }
    if !self.by_vehicle.contains_key(vehicle)
      {
      self.order.push_back(vehicle.to_string());
      }
    let lane = self.by_vehicle.entry(vehicle.to_string()).or_default();
    lane.retain(|(_, at)| now_ms.saturating_sub(*at) < WINDOW_MS);
    if lane.iter().any(|(seen, _)| seen == token)
      {
      return Err(V2Error::Replay);
      }
    lane.push_back((token.to_string(), now_ms));
    while lane.len() > REMEMBER
      {
      lane.pop_front();
      }
    Ok(())
    }
  }

impl Default for ClientTokens
  {
  /// An empty replay window.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// Check the client token and digest. Does not record the token; the session calls [`ClientTokens::observe`] after the vehicle is known to be real.
pub fn verify_client(password: &str, client_token: &str, presented: &str) -> Result<(), V2Error>
  {
  if password.is_empty()
    {
    return Err(V2Error::BadDigest);
    }
  if client_token.chars().count() < MIN_CLIENT_TOKEN
    {
    return Err(V2Error::ShortToken);
    }
  let expected = digest_b64(password, client_token)?;
  if digest_matches(&expected, presented)
    {
    Ok(())
    }
  else
    {
    Err(V2Error::BadDigest)
    }
  }

pub struct Scheme0
  {
  pub token: String,
  pub digest: String,
  pub welcome: String,
  pub key: SessionKey,
  }

impl std::fmt::Debug for Scheme0
  {
  /// Redact the token, digest, and key from logs.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("Scheme0")
    }
  }

/// Build `MP-S 0 <token> <digest>` and the session key. `token` is generated when `None`.
pub fn server_hello(password: &str, client_token: &str, token: Option<&str>) -> Result<Scheme0, V2Error>
  {
  if password.is_empty()
    {
    return Err(V2Error::BadDigest);
    }
  let token = token.map(str::to_string).unwrap_or_else(server_token);
  let digest = digest_b64(password, &token)?;
  let key = session_key(password, &token, client_token)?;
  let welcome = format!("MP-S 0 {token} {digest}");
  Ok(Scheme0
    {
    token,
    digest,
    welcome,
    key,
    })
  }

/// `MP-A 1 <user> <password-or-key> <vehicleid|*>`. The username is kept as written. The vehicle id is uppercased; `*` stays `*`.
pub struct AppLogin
  {
  pub username: String,
  pub secret: String,
  pub vehicle: String,
  }

impl std::fmt::Debug for AppLogin
  {
  /// Redact the password or key from logs.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    write!(formatter, "AppLogin {{ username: {}, vehicle: {}, secret: *** }}", self.username, self.vehicle)
    }
  }

/// Parse an app login line (the `MP-A 1` form OVMS-X and the raw apps send).
pub fn parse_app_login(line: &str) -> Result<AppLogin, V2Error>
  {
  let line = line.trim_end_matches(['\r', '\n']);
  let mut parts = line.split_whitespace();
  if parts.next() != Some("MP-A") || parts.next() != Some("1")
    {
    return Err(V2Error::BadFrame);
    }
  let username = parts.next().ok_or(V2Error::BadFrame)?.to_string();
  let secret = parts.next().ok_or(V2Error::BadFrame)?.to_string();
  let vehicle = parts.next().ok_or(V2Error::BadFrame)?;
  if parts.next().is_some()
    {
    return Err(V2Error::BadFrame);
    }
  let vehicle = if vehicle == "*"
    {
    "*".to_string()
    }
  else
    {
    vehicle.to_ascii_uppercase()
    };
  Ok(AppLogin
    {
    username,
    secret,
    vehicle,
    })
  }

/// `MP-S 1 <user> <vehicle> <all vehicles…>`. `username` is the account's canonical name. `vehicles` is every vehicle of that owner, including `vehicle`.
pub fn format_app_welcome(username: &str, vehicle: &str, vehicles: &[String]) -> String
  {
  let mut line = format!("MP-S 1 {username} {}", vehicle.to_ascii_uppercase());
  for id in vehicles
    {
    line.push(' ');
    line.push_str(&id.to_ascii_uppercase());
    }
  line
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn rc4_matches_the_known_vector()
    {
    let mut cipher = Rc4::new(b"Key").expect("key");
    let mut plain = b"Plaintext".to_vec();
    cipher.crypt(&mut plain);
    assert_eq!(plain, [0xbb, 0xf3, 0x16, 0xe8, 0xd9, 0x40, 0xaf, 0x0a, 0xd3]);
    }

  #[test]
  fn unpadded_digest_matches_in_constant_time()
    {
    let digest = digest_b64("DEMO", "xNIpoyoif15sFwnQXRw2AJ").expect("digest");
    assert_eq!(digest, "eQjRgCaMx8dR5nzrC2/uXA==");
    assert!(digest_matches(&digest, "eQjRgCaMx8dR5nzrC2/uXA"));
    assert!(digest_matches(&digest, &digest));
    assert!(!digest_matches(&digest, "eQjRgCaMx8dR5nzrC2/uXB"));
    }

  #[test]
  fn empty_password_and_short_token_fail()
    {
    assert_eq!(verify_client("", "abcdefghijklmnopqrstuv", "aaaa"), Err(V2Error::BadDigest));
    assert_eq!(verify_client("carpass", "short-token", "aaaa"), Err(V2Error::ShortToken));
    }

  #[test]
  fn replay_window_keeps_thirty_two()
    {
    let mut tokens = ClientTokens::new();
    tokens.observe("DEMO", "abcdefghijklmnopqrstuv", 0).expect("first");
    assert_eq!(tokens.observe("DEMO", "abcdefghijklmnopqrstuv", 1_000), Err(V2Error::Replay));
    assert!(tokens.observe("DEMO", "abcdefghijklmnopqrstuv", WINDOW_MS + 1).is_ok());
    for index in 0..40
      {
      let token = format!("token-number-{index:02}-xxxx");
      tokens.observe("DEMO", &token, 10_000).expect("note");
      }
    assert!(tokens.observe("DEMO", "token-number-00-xxxx", 10_000).is_ok());
    assert_eq!(tokens.observe("DEMO", "token-number-39-xxxx", 10_000), Err(V2Error::Replay));
    }

  #[test]
  fn app_login_and_welcome_keep_the_perl_shape()
    {
    let login = parse_app_login("MP-A 1 Demo secret demo\r\n").expect("login");
    assert_eq!(login.username, "Demo");
    assert_eq!(login.vehicle, "DEMO");
    assert_eq!(format!("{login:?}"), "AppLogin { username: Demo, vehicle: DEMO, secret: *** }");
    let star = parse_app_login("MP-A 1 demo secret *").expect("star");
    assert_eq!(star.vehicle, "*");
    let line = format_app_welcome("demo", "DEMO", &["DEMO".to_string(), "OTHER".to_string()]);
    assert_eq!(line, "MP-S 1 demo DEMO DEMO OTHER");
    }
  }
