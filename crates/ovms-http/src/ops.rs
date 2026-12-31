// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One row per `operationId` in `docs/api/http-v2.openapi.yaml`.
//! Axum routes and the guard test both read this table.

use http::Method;
use serde_json::
  {
  Map,
  Value,
  };

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Authn
  {
  /// Ignore `Authorization` and the session cookie.
  None,
  /// A missing credential is allowed. A presented credential must be valid.
  Optional,
  Required,
  }

pub struct Op
  {
  pub id: &'static str,
  pub method: Method,
  pub path: &'static str,
  pub websocket: bool,
  pub subscribable: bool,
  pub access: &'static str,
  pub authn: Authn,
  }

/// Builds one operation-table row.
const fn op(id: &'static str, method: Method, path: &'static str, websocket: bool, subscribable: bool, access: &'static str, authn: Authn) -> Op
  {
  Op
    {
    id,
    method,
    path,
    websocket,
    subscribable,
    access,
    authn,
    }
  }

pub static OPERATIONS: &[Op] = &[
  op("api.get", Method::GET, "/api/v2", true, false, "read", Authn::Optional),
  op("server.get", Method::GET, "/api/v2/server", true, true, "read", Authn::Required),
  op("server.reload", Method::POST, "/api/v2/server/reload", true, false, "write", Authn::Required),
  op("auth.login", Method::POST, "/api/v2/auth/login", false, false, "write", Authn::None),
  op("auth.refresh", Method::POST, "/api/v2/auth/refresh", false, false, "write", Authn::None),
  op("auth.logout", Method::POST, "/api/v2/auth/logout", false, false, "write", Authn::Optional),
  op("auth.register", Method::POST, "/api/v2/auth/register", false, false, "write", Authn::None),
  op("auth.captcha", Method::GET, "/api/v2/auth/captcha", false, false, "read", Authn::None),
  op("auth.verifyEmail", Method::POST, "/api/v2/auth/verify-email", false, false, "write", Authn::None),
  op("auth.resendVerification", Method::POST, "/api/v2/auth/resend-verification", false, false, "write", Authn::None),
  op("auth.passwordReset", Method::POST, "/api/v2/auth/password-reset", false, false, "write", Authn::None),
  op("auth.passwordResetConfirm", Method::POST, "/api/v2/auth/password-reset/confirm", false, false, "write", Authn::None),
  op("auth.reauth", Method::POST, "/api/v2/auth/reauth", false, false, "write", Authn::Required),
  op("auth.oidc.start", Method::GET, "/api/v2/auth/oidc/{provider}", false, false, "read", Authn::None),
  op("auth.oidc.callback", Method::GET, "/api/v2/auth/oidc/{provider}/callback", false, false, "write", Authn::None),
  // Optional: the authenticate purpose needs no caller, the register
  // purpose needs a signed-in one, and the handler decides which.
  op("auth.passkey.options", Method::POST, "/api/v2/auth/passkey/options", false, false, "write", Authn::Optional),
  op("auth.passkey.verify", Method::POST, "/api/v2/auth/passkey/verify", false, false, "write", Authn::None),
  // SPEC §33.3: browser sign-in for the app. REST only.
  op("auth.app.authorize", Method::POST, "/api/v2/auth/app/authorize", false, false, "write", Authn::Required),
  op("auth.app.token", Method::POST, "/api/v2/auth/app/token", false, false, "write", Authn::None),
  op("me.get", Method::GET, "/api/v2/me", true, true, "read", Authn::Required),
  op("me.update", Method::PATCH, "/api/v2/me", true, false, "write", Authn::Required),
  op("me.delete", Method::DELETE, "/api/v2/me", true, false, "write", Authn::Required),
  op("me.password.set", Method::PUT, "/api/v2/me/password", true, false, "write", Authn::Required),
  op("me.totp.get", Method::GET, "/api/v2/me/totp", true, false, "read", Authn::Required),
  op("me.totp.setup", Method::POST, "/api/v2/me/totp", true, false, "write", Authn::Required),
  op("me.totp.disable", Method::DELETE, "/api/v2/me/totp", true, false, "write", Authn::Required),
  op("me.totp.confirm", Method::POST, "/api/v2/me/totp/confirm", true, false, "write", Authn::Required),
  op("me.passkeys.list", Method::GET, "/api/v2/me/passkeys", true, false, "read", Authn::Required),
  op("me.passkeys.create", Method::POST, "/api/v2/me/passkeys", true, false, "write", Authn::Required),
  op("me.passkeys.delete", Method::DELETE, "/api/v2/me/passkeys/{passkey_id}", true, false, "write", Authn::Required),
  op("me.identities.list", Method::GET, "/api/v2/me/identities", true, false, "read", Authn::Required),
  op("me.identities.delete", Method::DELETE, "/api/v2/me/identities/{identity_id}", true, false, "write", Authn::Required),
  op("me.keys.list", Method::GET, "/api/v2/me/keys", true, false, "read", Authn::Required),
  op("me.keys.create", Method::POST, "/api/v2/me/keys", true, false, "write", Authn::Required),
  op("me.keys.delete", Method::DELETE, "/api/v2/me/keys/{key_id}", true, false, "write", Authn::Required),
  op("me.sessions.list", Method::GET, "/api/v2/me/sessions", true, false, "read", Authn::Required),
  op("me.sessions.delete", Method::DELETE, "/api/v2/me/sessions/{session_id}", true, false, "write", Authn::Required),
  // SPEC §25 decision 21: POST on an action path, like `auth.logout`; a
  // DELETE on /me/sessions would read as "delete all, current one too".
  op("me.sessions.deleteOthers", Method::POST, "/api/v2/me/sessions/sign-out-others", true, false, "write", Authn::Required),
  // SPEC §33.9: the app settings store. Sign-in sessions only (SPEC §8.4
  // lists the three as interactive-only); callable over WebSocket, not
  // subscribable.
  op("me.appdata.get", Method::GET, "/api/v2/me/appdata/{key}", true, false, "read", Authn::Required),
  op("me.appdata.set", Method::PUT, "/api/v2/me/appdata/{key}", true, false, "write", Authn::Required),
  op("me.appdata.delete", Method::DELETE, "/api/v2/me/appdata/{key}", true, false, "write", Authn::Required),
  op("me.grants.list", Method::GET, "/api/v2/me/grants", true, true, "read", Authn::Required),
  op("vehicles.list", Method::GET, "/api/v2/vehicles", true, true, "read", Authn::Required),
  op("vehicles.create", Method::POST, "/api/v2/vehicles", true, false, "write", Authn::Required),
  op("vehicle.get", Method::GET, "/api/v2/vehicles/{vehicle_id}", true, true, "read", Authn::Required),
  op("vehicle.update", Method::PATCH, "/api/v2/vehicles/{vehicle_id}", true, false, "write", Authn::Required),
  op("vehicle.delete", Method::DELETE, "/api/v2/vehicles/{vehicle_id}", true, false, "write", Authn::Required),
  op("vehicle.password.reveal", Method::POST, "/api/v2/vehicles/{vehicle_id}/password/reveal", true, false, "write", Authn::Required),
  op("vehicle.password.regenerate", Method::POST, "/api/v2/vehicles/{vehicle_id}/password/regenerate", true, false, "write", Authn::Required),
  op("vehicle.password.set", Method::PUT, "/api/v2/vehicles/{vehicle_id}/password", true, false, "write", Authn::Required),
  op("vehicle.metrics.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/metrics", true, true, "read", Authn::Required),
  op("vehicle.metrics.history", Method::GET, "/api/v2/vehicles/{vehicle_id}/metrics/history", true, false, "read", Authn::Required),
  op("vehicle.apps.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/apps", true, true, "read", Authn::Required),
  op("vehicle.notifications.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/notifications", true, true, "read", Authn::Required),
  op("vehicle.notify.send", Method::POST, "/api/v2/vehicles/{vehicle_id}/notifications", true, false, "write", Authn::Required),
  op("vehicle.commands.create", Method::POST, "/api/v2/vehicles/{vehicle_id}/commands", true, false, "write", Authn::Required),
  op("vehicle.commands.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/commands", true, false, "read", Authn::Required),
  op("vehicle.command.get", Method::GET, "/api/v2/vehicles/{vehicle_id}/commands/{command_id}", true, true, "read", Authn::Required),
  op("vehicle.history.summary", Method::GET, "/api/v2/vehicles/{vehicle_id}/history/summary", true, false, "read", Authn::Required),
  op("vehicle.history.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/history", true, false, "read", Authn::Required),
  op("vehicle.push.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/push", true, false, "read", Authn::Required),
  op("vehicle.push.create", Method::POST, "/api/v2/vehicles/{vehicle_id}/push", true, false, "write", Authn::Required),
  op("vehicle.push.delete", Method::DELETE, "/api/v2/vehicles/{vehicle_id}/push/{push_id}", true, false, "write", Authn::Required),
  // SPEC §25 decision 21: the confirmation of an email notification target.
  op("vehicle.push.resend", Method::POST, "/api/v2/vehicles/{vehicle_id}/push/{push_id}/resend", true, false, "write", Authn::Required),
  op("vehicle.grants.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/grants", true, true, "read", Authn::Required),
  op("vehicle.grants.create", Method::POST, "/api/v2/vehicles/{vehicle_id}/grants", true, false, "write", Authn::Required),
  op("vehicle.grant.delete", Method::DELETE, "/api/v2/vehicles/{vehicle_id}/grants/{grant_id}", true, false, "write", Authn::Required),
  op("vehicle.summaries.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/summaries", false, false, "read", Authn::Required),
  op("vehicle.summaries.upload", Method::POST, "/api/v2/vehicles/{vehicle_id}/summaries", false, false, "write", Authn::Required),
  op("vehicle.summary.get", Method::GET, "/api/v2/vehicles/{vehicle_id}/summaries/{summary_id}", false, false, "read", Authn::Required),
  op("vehicle.summary.delete", Method::DELETE, "/api/v2/vehicles/{vehicle_id}/summaries/{summary_id}", false, false, "write", Authn::Required),
  op("vehicle.access.list", Method::GET, "/api/v2/vehicles/{vehicle_id}/access", true, true, "read", Authn::Required),
  op("push.email.verify", Method::POST, "/api/v2/push/email/verify", false, false, "write", Authn::None),
  op("push.deliver", Method::POST, "/api/v2/push/deliver", false, false, "write", Authn::Required),
  op("users.list", Method::GET, "/api/v2/users", true, false, "read", Authn::Required),
  op("users.create", Method::POST, "/api/v2/users", true, false, "write", Authn::Required),
  op("user.get", Method::GET, "/api/v2/users/{username}", true, false, "read", Authn::Required),
  op("user.update", Method::PATCH, "/api/v2/users/{username}", true, false, "write", Authn::Required),
  op("user.delete", Method::DELETE, "/api/v2/users/{username}", true, false, "write", Authn::Required),
  op("admin.vehicles.list", Method::GET, "/api/v2/admin/vehicles", true, false, "read", Authn::Required),
  // SPEC §33.12: the admin broadcast. Both operations take the WebSocket
  // method names; neither is subscribable.
  op("admin.push.broadcast.create", Method::POST, "/api/v2/admin/push/broadcast", true, false, "write", Authn::Required),
  op("admin.push.broadcast.get", Method::GET, "/api/v2/admin/push/broadcast", true, false, "read", Authn::Required),
  op("user.keys.list", Method::GET, "/api/v2/users/{username}/keys", true, false, "read", Authn::Required),
  op("user.keys.delete", Method::DELETE, "/api/v2/users/{username}/keys/{key_id}", true, false, "write", Authn::Required),
  // SPEC §25 decision 19 (G7): the admin's account actions, audited.
  op("user.sessions.list", Method::GET, "/api/v2/users/{username}/sessions", true, false, "read", Authn::Required),
  op("user.sessions.delete", Method::DELETE, "/api/v2/users/{username}/sessions/{session_id}", true, false, "write", Authn::Required),
  op("user.totp.reset", Method::DELETE, "/api/v2/users/{username}/totp", true, false, "write", Authn::Required),
  // SPEC §32: the MCP endpoint. REST only; the body is one JSON-RPC 2.0
  // message. The router answers it before the generic REST path.
  op("mcp.post", Method::POST, "/api/v2/mcp", false, false, "write", Authn::Required),
  // SPEC §26.14: the site routes of every build. No credential, GET and
  // HEAD only; the handler sits before the UI fallback (crate::site).
  op("site.sitemap", Method::GET, "/sitemap.xml", false, false, "read", Authn::None),
  op("site.sitemap.part", Method::GET, "/sitemap-{n}.xml", false, false, "read", Authn::None),
  op("site.robots", Method::GET, "/robots.txt", false, false, "read", Authn::None),
];

/// The operation row of an `operationId`, or `None`.
pub fn operation(id: &str) -> Option<&'static Op>
  {
  OPERATIONS.iter().find(|item| item.id == id)
  }

pub enum RouteHit
  {
  Found
    {
    op: &'static Op,
    params: Value,
    },
  MethodNotAllowed
    {
    allow: String,
    },
  Miss,
  }

/// Matches a method and path against the operation table: the found
/// operation with its captured path parameters, the methods one path
/// allows, or no match. Prefers the template with the most literal
/// segments, so `/sitemap-{n}.xml` never shadows a whole-segment template.
pub fn match_route(method: &Method, path: &str) -> RouteHit
  {
  let concrete = segments(path);
  let mut best: Option<(i32, &'static str)> = None;
  for item in OPERATIONS
    {
    let template = segments(item.path);
    if template.len() != concrete.len()
      {
      continue;
      }
    let Some(score) = score(&template, &concrete)
    else
      {
      continue;
      };
    match best
      {
      Some((prev, _)) if prev > score => {}
      Some((prev, path)) if prev == score && path != item.path => {}
      _ => best = Some((score, item.path)),
      }
    }
  let Some((_, template)) = best
  else
    {
    return RouteHit::Miss;
    };
  let mut allow = String::new();
  let mut found = None;
  for item in OPERATIONS.iter().filter(|item| item.path == template)
    {
    if !allow.is_empty()
      {
      allow.push_str(", ");
      }
    allow.push_str(item.method.as_str());
    if item.method == *method
      {
      found = Some(item);
      }
    }
  match found
    {
    Some(op) => RouteHit::Found
      {
      params: capture(template, path),
      op,
      },
    None => RouteHit::MethodNotAllowed
      {
      allow,
      },
    }
  }

/// Splits a path (or template) into its `/`-separated segments.
fn segments(path: &str) -> Vec<&str>
  {
  path.split('/').collect()
  }

/// How well a template matches concrete segments, or `None` on a mismatch.
/// Literal segments score higher than parameter segments, so the most
/// specific template wins.
fn score(template: &[&str], concrete: &[&str]) -> Option<i32>
  {
  let mut score = 0;
  for (left, right) in template.iter().zip(concrete.iter())
    {
    if left.starts_with('{') && left.ends_with('}') && !right.is_empty()
      {
      score += 1;
      }
    else if left == right
      {
      score += 2;
      }
    else
      {
      return None;
      }
    }
  Some(score)
  }

/// Captures the template's `{param}` segments from the concrete path,
/// percent-decoded (SPEC §9.1).
fn capture(template: &str, path: &str) -> Value
  {
  let mut params = Map::new();
  for (left, right) in segments(template).into_iter().zip(segments(path))
    {
    if let Some(name) = left.strip_prefix('{').and_then(|item| item.strip_suffix('}'))
      {
      // SPEC §9.1: a path parameter travels as a standard percent-encoded
      // path segment, so a username with a space or a vehicle id with `%`
      // reaches the handler as it is stored. `+` is a plus sign in a path.
      params.insert(name.to_string(), Value::String(crate::v1::decode_path_segment(right)));
      }
    }
  Value::Object(params)
  }

/// Paths registered with Axum. Several operations share a path. A
/// parameter inside a segment (`/sitemap-{n}.xml`) is not a matchit route;
/// the app's fallback serves it, and `match_route` still finds the row.
pub fn paths() -> Vec<&'static str>
  {
  let mut out = Vec::new();
  for item in OPERATIONS
    {
    if !out.contains(&item.path) && routable(item.path)
      {
      out.push(item.path);
      }
    }
  out
  }

/// Whether every parameter of the template owns a whole segment, which is
/// the only shape matchit routes (`/sitemap-{n}.xml` is not one).
fn routable(path: &str) -> bool
  {
  path.split('/').all(|segment| !segment.contains('{') || (segment.starts_with('{') && segment.ends_with('}')))
  }
