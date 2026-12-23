// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Credential, origin, content type, and query parsing for the HTTP adapter.
//! `invoke` does not see these.

use std::sync::Arc;

use http::
  {
  header,
  HeaderMap,
  Method,
  };
use ovms_auth::
  {
  origin_matches,
  AuthError,
  Caller,
  COOKIE,
  OIDC_STATE_COOKIE,
  };
use ovms_store::unix_ms;
use serde_json::
  {
  Map,
  Value,
  };

use crate::ops::
  {
  Authn,
  Op,
  };
use crate::problem::
  {
  forbidden,
  unauthorized,
  unsupported_media_type,
  validation,
  Problem,
  };
use crate::router::
  {
  ClientIp,
  ConnParts,
  HttpSnapshot,
  };
use crate::state::HttpServices;

pub struct Prepared
  {
  pub caller: Option<Caller>,
  pub cookie: Option<String>,
  /// The `ovms_oidc_state` cookie when sent: the OIDC callback's `state`
  /// binding (SPEC §9.2). Present for every operation, read by the callback.
  pub oidc_state: Option<String>,
  pub refresh_cookie: bool,
  pub ip: String,
  }

pub struct CallMeta<'a>
  {
  pub headers: &'a HeaderMap,
  pub extensions: &'a http::Extensions,
  pub method: &'a Method,
  pub body_empty: bool,
  pub tls: bool,
  }

/// Resolves the request's credentials, client address and cookies before the
/// operation runs: bearer token or session cookie to a [`Caller`], and — for
/// state-changing methods — the Origin check and the content type check
/// (SPEC §9.2). The per-request front half of the v2 dispatch.
pub async fn prepare(services: &HttpServices, meta: CallMeta<'_>, op: &Op, snap: &HttpSnapshot) -> Result<Prepared, Problem>
  {
  let ip = meta.extensions.get::<ClientIp>().map(|ip| ip.0.to_string()).or_else(|| meta.extensions.get::<Arc<ConnParts>>().map(|parts| parts.peer.ip().to_string())).unwrap_or_else(|| "127.0.0.1".to_string());
  let cookie = cookie_value(meta.headers);
  let oidc_state = cookie_named(meta.headers, OIDC_STATE_COOKIE);
  let (caller, via_cookie, refresh_cookie) = match op.authn
    {
    Authn::None => (None, false, false),
    Authn::Required => identify(services, meta.headers, cookie.as_deref()).await?,
    Authn::Optional => match identify(services, meta.headers, cookie.as_deref()).await
      {
      Ok(found) => found,
      Err(problem) if problem.code == "invalid_token" && bearer(meta.headers).ok().flatten().is_none() => (None, false, false),
      Err(problem) => return Err(problem),
      },
    };
  if via_cookie && changes_state(meta.method)
    {
    let origin = meta.headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()).unwrap_or("");
    let host = meta.headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost");
    // SPEC §9.2 (F1): the scheme honours `X-Forwarded-Proto` from a trusted
    // proxy, the same rule the cookie `Secure` flag uses. A forged header
    // from an untrusted peer stays `http`. The peer the trusted list is
    // asked about is the direct connection peer (`ConnParts`), the one the
    // proxy header came from — `ClientIp` is the forwarded client behind
    // the proxy and is never in the trusted list.
    let peer = meta.extensions.get::<Arc<ConnParts>>().map(|parts| parts.peer.ip());
    let scheme = crate::request_scheme(meta.tls, peer, &snap.trusted, meta.headers);
    if origin.is_empty() || !origin_matches(origin, &snap.public_url, scheme, host)
      {
      return Err(forbidden("forbidden", "The Origin header does not match this server."));
      }
    }
  check_type(meta.method, meta.headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()), meta.body_empty)?;
  Ok(Prepared
    {
    caller,
    cookie,
    oidc_state,
    refresh_cookie,
    ip,
    })
  }

/// Folds the URL query string into the parsed parameters (existing keys
/// win). Tokens in the query are refused (SPEC §9.2); the decoding is the
/// `application/x-www-form-urlencoded` one, so `+` is a space.
pub fn merge_query(params: &mut Value, query: &str) -> Result<(), Problem>
  {
  let Some(map) = params.as_object_mut()
  else
    {
    return Ok(());
    };
  if query.is_empty()
    {
    return Ok(());
    }
  for pair in query.split('&')
    {
    if pair.is_empty()
      {
      continue;
      }
    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
    let name = decode(name)?;
    let value = decode(value)?;
    if name == "access_token" || name == "token" || name == "api_key"
      {
      return Err(validation(&format!("/params/{name}"), "A token in the query string is not accepted."));
      }
    if !map.contains_key(&name)
      {
      map.insert(name, Value::String(value));
      }
    }
  Ok(())
  }

/// Parses the request body as JSON. A whitespace-only or `null` body is the
/// empty object, so `POST`/`DELETE` with no payload reach the handler the
/// same way as `{}`.
pub fn parse_body(bytes: &[u8]) -> Result<Value, Problem>
  {
  if bytes.iter().all(|byte| byte.is_ascii_whitespace())
    {
    return Ok(Value::Object(Map::new()));
    }
  let text = std::str::from_utf8(bytes).map_err(|_| validation("", "The body is not UTF-8."))?;
  let value: Value = serde_json::from_str(text).map_err(|_| validation("", "The body is not JSON."))?;
  if value.is_null()
    {
    Ok(Value::Object(Map::new()))
    }
  else
    {
    Ok(value)
    }
  }

/// Verifies the presented credential: a Bearer token (API key or JWT) or
/// the session cookie. Returns the caller, whether it came from the cookie,
/// and whether that cookie must be refreshed.
async fn identify(services: &HttpServices, headers: &HeaderMap, cookie: Option<&str>) -> Result<(Option<Caller>, bool, bool), Problem>
  {
  if let Some(token) = bearer(headers)?
    {
    let caller = if token.starts_with("ovk_")
      {
      services.auth.authenticate_api_key(&token).await
      }
    else
      {
      services.auth.verify_jwt(&token).await
      };
    return match caller
      {
      Ok(caller) => Ok((Some(caller), false, false)),
      Err(err) => Err(credential_problem(err)),
      };
    }
  if let Some(cookie) = cookie
    {
    return match services.auth.resume_session(cookie, unix_ms()).await
      {
      Ok((caller, refresh)) => Ok((Some(caller), true, refresh)),
      Err(err) => Err(credential_problem(err)),
      };
    }
  Ok((None, false, false))
  }

/// Maps an authentication failure to its problem answer, noting the WARN
/// for a presented-but-refused cookie (SPEC §13).
fn credential_problem(err: AuthError) -> Problem
  {
  match err
    {
    AuthError::Disabled => forbidden("account_disabled", "The account is disabled."),
    AuthError::Unavailable => crate::problem::unavailable("The server is too busy."),
    // The cookie was presented and refused (SPEC §13).
    AuthError::InvalidCredentials =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("invalid_token", "The credential is not valid.", true)
      }
    _ => unauthorized("invalid_token", "The credential is not valid.", true),
    }
  }

/// The Bearer token of the `Authorization` header, after scheme and octet
/// checks. A malformed header is a `401`, not an absent credential.
fn bearer(headers: &HeaderMap) -> Result<Option<String>, Problem>
  {
  let Some(value) = headers.get(header::AUTHORIZATION)
  else
    {
    return Ok(None);
    };
  let Ok(value) = value.to_str()
  else
    {
    crate::problem::note_auth_failed(false);
    return Err(unauthorized("invalid_token", "The Authorization header is not valid.", true));
    };
  let Some((scheme, token)) = value.split_once(' ')
  else
    {
    crate::problem::note_auth_failed(false);
    return Err(unauthorized("invalid_token", "The Authorization scheme is not Bearer.", true));
    };
  if !scheme.eq_ignore_ascii_case("bearer")
    {
    crate::problem::note_auth_failed(false);
    return Err(unauthorized("invalid_token", "The Authorization scheme is not Bearer.", true));
    }
  if token.is_empty() || token.as_bytes().iter().any(u8::is_ascii_whitespace)
    {
    crate::problem::note_auth_failed(false);
    return Err(unauthorized("invalid_token", "The bearer token is not valid.", true));
    }
  Ok(Some(token.to_string()))
  }

/// The value of the session cookie, when sent.
fn cookie_value(headers: &HeaderMap) -> Option<String>
  {
  cookie_named(headers, COOKIE)
  }

/// The value of one named cookie in the `Cookie` header. `None` when the
/// header is absent, the cookie is absent, or its value is empty.
fn cookie_named(headers: &HeaderMap, name: &str) -> Option<String>
  {
  let header = headers.get(header::COOKIE)?.to_str().ok()?;
  for part in header.split(';')
    {
    let part = part.trim();
    if let Some(value) = part.strip_prefix(name).and_then(|rest| rest.strip_prefix('='))
      && !value.is_empty()
      {
      return Some(value.to_string());
      }
    }
  None
  }

/// Whether the method can change server state, and so owes an Origin check.
fn changes_state(method: &Method) -> bool
  {
  matches!(*method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE)
  }

/// The content type a method with a body must carry (SPEC §9.2): `PATCH`
/// wants merge-patch+json, `PUT`/`POST`/`DELETE` with a body want JSON.
fn check_type(method: &Method, content_type: Option<&str>, body_empty: bool) -> Result<(), Problem>
  {
  let media = content_type.map(|value| value.split(';').next().unwrap_or(value).trim().to_ascii_lowercase());
  if *method == Method::PATCH
    {
    if media.as_deref() == Some("application/merge-patch+json")
      {
      return Ok(());
      }
    return Err(unsupported_media_type("PATCH requires application/merge-patch+json."));
    }
  if *method == Method::PUT || ((*method == Method::POST || *method == Method::DELETE) && !body_empty)
    {
    if media.as_deref() == Some("application/json")
      {
      return Ok(());
      }
    return Err(unsupported_media_type("The body requires application/json."));
    }
  Ok(())
  }

/// Decodes one `application/x-www-form-urlencoded` component: `%XX`
/// escapes and `+` as space. Invalid escapes or non-UTF-8 output are a
/// validation problem.
fn decode(text: &str) -> Result<String, Problem>
  {
  let bytes = text.as_bytes();
  let mut out = Vec::new();
  let mut index = 0;
  while index < bytes.len()
    {
    match bytes[index]
      {
      b'+' => out.push(b' '),
      b'%' if index + 2 < bytes.len() =>
        {
        let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
        let Some(value) = hex.and_then(|text| u8::from_str_radix(text, 16).ok())
        else
          {
          return Err(validation("", "The query string is not valid."));
          };
        out.push(value);
        index += 2;
        }
      b'%' => return Err(validation("", "The query string is not valid.")),
      byte => out.push(byte),
      }
    index += 1;
    }
  String::from_utf8(out).map_err(|_| validation("", "The query string is not UTF-8."))
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn bearer_scheme_ignores_case()
    {
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, "bearer abc.def.ghi".parse().expect("header"));
    assert_eq!(bearer(&headers).expect("scheme").as_deref(), Some("abc.def.ghi"));
    }
  }
