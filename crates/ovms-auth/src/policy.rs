// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Pure checks the HTTP layer will call. Operation ids are the OpenAPI `operationId`s.

use std::time::
  {
  SystemTime,
  UNIX_EPOCH,
  };

use ovms_core::Principal;

use crate::error::AuthError;

/// API keys are refused. SPEC §8.4 "Interactive-only operations".
pub const INTERACTIVE_ONLY: &[&str] = &[
  "auth.reauth",
  "me.update",
  "me.delete",
  "me.password.set",
  "me.totp.setup",
  "me.totp.confirm",
  "me.totp.disable",
  "me.passkeys.create",
  "me.passkeys.delete",
  "me.identities.delete",
  "me.keys.create",
  "me.keys.delete",
  "me.sessions.delete",
  "me.sessions.deleteOthers",
  // SPEC §8.4 "Sign-in sessions only": creating a grant and listing one's
  // own grants are for the cookie and the JWT. An API key answers 403.
  "vehicle.grants.create",
  "me.grants.list",
  "vehicle.password.set",
  // SPEC §33.3: `auth.app.authorize` takes the cookie session only. An
  // API key answers 403.
  "auth.app.authorize",
  // SPEC §33.9, §8.4: the app settings store is for sign-in sessions too,
  // whatever an API key's permissions are.
  "me.appdata.get",
  "me.appdata.set",
  "me.appdata.delete",
];

/// Allowed while `must_change_password` is set. SPEC §8.4.
pub const PASSWORD_CHANGE_ALLOW: &[&str] = &["me.get", "me.password.set", "auth.logout", "auth.refresh"];

/// The recent re-authentication window, in seconds (SPEC §9.2, §14).
pub const REAUTH_WINDOW_SECS: i64 = 600;

const ALL_PERMISSIONS: &[&str] = &["read", "command", "vehicle", "push", "admin", "mqtt", "v2"];

#[derive(Clone)]
pub struct Caller
  {
  pub principal: Principal,
  pub credential_id: String,
  pub interactive: bool,
  pub must_change_password: bool,
  pub permissions: Vec<String>,
  /// Unix seconds of the access token, when this caller is a JWT.
  pub issued_at: Option<i64>,
  /// Unix seconds of the caller's last interactive credential check: the
  /// access token's `auth_time` claim, or the cookie session's column
  /// (SPEC §9.2). `None` for an API key, another interface, or a session
  /// from before the feature.
  pub auth_time: Option<i64>,
  /// The refresh-token family id the access token carries in `sid`.
  /// `None` for a cookie session, an API key, or an old token.
  pub sid: Option<String>,
  }

impl std::fmt::Debug for Caller
  {
  /// No principal detail: logs never show account names.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("Caller")
    }
  }

/// The access decision for one operation (SPEC §8.4): the forced password
/// change first, then the interactive-only list, then the API key's
/// permission map. An API key with no mapping is refused, never passed.
pub fn decide(caller: &Caller, operation: &str) -> Result<(), AuthError>
  {
  if caller.must_change_password && !PASSWORD_CHANGE_ALLOW.contains(&operation)
    {
    return Err(AuthError::PasswordChangeRequired);
    }
  if !caller.interactive && INTERACTIVE_ONLY.contains(&operation)
    {
    return Err(AuthError::Forbidden);
    }
  if let Principal::ApiKey { .. } = &caller.principal
    {
    // SPEC §30 D5: an operation with no mapping refuses every API key.
    // `None` is that refusal, not a pass. The discuss tables refuse keys in
    // their own handlers (`api_key_refused`), so they never reach here.
    let Some(need) = permission_for(operation)
    else
      {
      return Err(AuthError::Forbidden);
      };
    if !caller.permissions.iter().any(|item| item == need)
      {
      return Err(AuthError::InsufficientScope);
      }
    }
  Ok(())
  }

/// SPEC §9.2: the recent re-authentication check. An API key can never
/// satisfy it and keeps its `forbidden` answer. A session with no
/// `auth_time` (from before the feature) counts as too old.
pub fn require_recent(caller: &Caller) -> Result<(), AuthError>
  {
  if let Principal::ApiKey { .. } = caller.principal
    {
    return Err(AuthError::Forbidden);
    }
  match caller.auth_time
    {
    Some(auth_time) if unix_secs() - auth_time <= REAUTH_WINDOW_SECS => Ok(()),
    _ => Err(AuthError::ReauthRequired),
    }
  }

/// Unix seconds, the clock `auth_time` and the re-auth window live on.
fn unix_secs() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_secs() as i64).unwrap_or(0)
  }

/// A vehicle password a person sets: 1 to 255 printable ASCII characters,
/// 0x21-0x7E, no spaces (SPEC §9.1, §16). Anything else is `400` `validation`
/// with pointer `/password`.
pub fn vehicle_password_ok(password: &str) -> bool
  {
  (1..=255).contains(&password.len()) && password.bytes().all(|byte| (0x21..=0x7E).contains(&byte))
  }

/// Owner, or an admin. Password reveal, regenerate and set allow the admin.
pub fn owner_or_admin(caller: &Caller, owner: &str, admin_allowed: bool) -> Result<(), AuthError>
  {
  if caller_is(caller, owner)
    {
    return Ok(());
    }
  if admin_allowed && is_admin_key_or_user(caller)
    {
    return Ok(());
    }
  Err(AuthError::Forbidden)
  }

/// The scope an operation needs from an API key (SPEC §30 D5): `None`
/// means the operation is never reachable with one.
pub fn permission_for(operation: &str) -> Option<&'static str>
  {
  Some(match operation
    {
    "server.get" | "server.reload" | "users.list" | "users.create" | "user.get" | "user.update" | "user.delete" | "admin.vehicles.list" | "user.keys.list" | "user.keys.delete" | "user.sessions.list" | "user.sessions.delete" | "user.totp.reset" => "admin",
    // SPEC §33.12: the admin broadcast is an administrator's operation.
    "admin.push.broadcast.create" | "admin.push.broadcast.get" => "admin",
    "vehicles.create" | "vehicle.update" | "vehicle.delete" | "vehicle.password.reveal" | "vehicle.password.regenerate" | "vehicle.password.set" => "vehicle",
    "vehicle.commands.create" => "command",
    // SPEC §32 M3: the MCP endpoint itself needs `read`; the action tools
    // it offers need `command` as well.
    "mcp.post" => "read",
    "vehicle.notify.send" | "vehicle.push.create" | "vehicle.push.delete" | "vehicle.push.resend" | "push.deliver" => "push",
    "me.get" | "me.totp.get" | "me.passkeys.list" | "me.identities.list" | "me.keys.list" | "me.sessions.list" | "vehicles.list" | "vehicle.get" | "vehicle.metrics.list" | "vehicle.metrics.history" | "vehicle.apps.list" | "vehicle.notifications.list" | "vehicle.commands.list" | "vehicle.command.get" | "vehicle.history.summary" | "vehicle.history.list" | "vehicle.push.list" | "vehicle.grants.list" | "vehicle.summaries.list" | "vehicle.summary.get" | "vehicle.access.list" => "read",
    // `vehicle.grant.delete` is `vehicle` for an API key (the contract: an
    // API key acts as the owner or an admin, never as a grantee). The
    // summary upload and delete are `vehicle` too (SPEC §30 D5).
    "vehicle.grant.delete" | "vehicle.summaries.upload" | "vehicle.summary.delete" => "vehicle",
    _ => return None,
    })
  }

/// The API-key scopes a legacy OVMS v1 permit (`*`, `v2`, `v3`,
/// `token.admin`, `auth`) maps onto. An unknown permit is `None`.
pub fn legacy_permissions(permit: &str) -> Option<Vec<String>>
  {
  let mapped: &[&str] = match permit
    {
    "*" => ALL_PERMISSIONS,
    "v2" => &["v2"],
    "v3" | "mqtt" => &["mqtt"],
    "token.admin" | "admin" => &["admin"],
    "auth" => &["read"],
    _ => return None,
    };
  Some(mapped.iter().map(|item| (*item).to_string()).collect())
  }

/// Whether every named permission is one the server knows, and there is
/// at least one.
pub fn permissions_ok(permissions: &[String]) -> bool
  {
  !permissions.is_empty() && permissions.iter().all(|item| ALL_PERMISSIONS.contains(&item.as_str()))
  }

/// Whether the caller names this owner's account, case-insensitively.
fn caller_is(caller: &Caller, owner: &str) -> bool
  {
  caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case(owner))
  }

/// Whether the caller carries the admin scope (an admin user or a key
/// with `admin`).
fn is_admin_key_or_user(caller: &Caller) -> bool
  {
  caller.permissions.iter().any(|item| item == "admin")
  }
