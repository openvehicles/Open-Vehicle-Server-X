// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Web session cookie `ovms_session` and the Origin check.

use std::time::Duration;

pub const COOKIE: &str = "ovms_session";
pub const SLIDING: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The `Set-Cookie` for a new session: HttpOnly, SameSite=Lax, the 30-day
/// slide, Secure on a TLS listener.
pub fn set_cookie(value: &str, secure: bool) -> String
  {
  format!("{COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}", SLIDING.as_secs(), secure_flag(secure))
  }

/// The `Set-Cookie` that ends a session.
pub fn clear_cookie(secure: bool) -> String
  {
  format!("{COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{}", secure_flag(secure))
  }

/// `; Secure` on a TLS listener, nothing otherwise.
fn secure_flag(secure: bool) -> &'static str
  {
  if secure
    {
    "; Secure"
    }
  else
    {
    ""
    }
  }

/// SPEC §8.4: `Origin` equals the origin of `public_url`, or the request's
/// own origin (`scheme://host` as sent, device checkpoint 2026-12-17: a
/// browser on the LAN address got 403 while the same server also answers
/// there). Any other origin is refused. Both compare without regard to case.
pub fn origin_matches(origin: &str, public_url: &str, scheme: &str, host: &str) -> bool
  {
  let own = format!("{scheme}://{host}");
  let mut want = vec![own];
  if let Some(public) = origin_of(public_url)
    {
    want.push(public);
    }
  let origin = origin.trim();
  want.iter().any(|allowed| origin.eq_ignore_ascii_case(allowed))
  }

/// The origin part of `public_url` (`scheme://host`), or `None` when it is
/// not an http(s) URL with a host.
fn origin_of(public_url: &str) -> Option<String>
  {
  let trimmed = public_url.trim().trim_end_matches('/');
  let rest = trimmed.split_once("://")?;
  let scheme = rest.0;
  if scheme != "http" && scheme != "https"
    {
    return None;
    }
  let host = rest.1.split(['/', '?', '#']).next().unwrap_or("");
  if host.is_empty()
    {
    return None;
    }
  Some(format!("{scheme}://{host}"))
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn origin_uses_public_url_or_the_request()
    {
    assert!(origin_matches("https://ovms.example", "https://ovms.example/app", "http", "localhost"));
    assert!(!origin_matches("https://evil.example", "https://ovms.example", "http", "localhost"));
    assert!(origin_matches("http://127.0.0.1:6868", "", "http", "127.0.0.1:6868"));
    // SPEC (7c9da30): the request's own origin is accepted even when
    // `public_url` names another one, and the comparison ignores case.
    assert!(origin_matches("https://localhost:6869", "https://ovms.example", "https", "localhost:6869"));
    assert!(origin_matches("HTTPS://OVMS.Example", "https://ovms.example", "http", "localhost"));
    assert!(!origin_matches("https://evil.example", "", "https", "localhost:6869"));
    assert!(set_cookie("abc", true).contains("Secure"));
    assert!(set_cookie("abc", false).contains("HttpOnly"));
    assert!(!set_cookie("abc", false).contains("Secure"));
    }
  }
