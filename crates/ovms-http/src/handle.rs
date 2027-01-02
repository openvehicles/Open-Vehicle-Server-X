// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Operation handlers. Each one is `(ctx, principal, params, body)` and does
//! not touch HTTP types, so the WebSocket dispatcher can call `invoke` by
//! `operationId`.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use ovms_auth::
  {
  decide,
  ip_key,
  password_ok,
  permission_for,
  permissions_ok,
  require_recent,
  set_cookie,
  clear_state_cookie,
  state_cookie,
  app_hash,
  challenge_ok,
  AuthError,
  Caller,
  OidcProfile,
  PasskeyView,
  Secret,
  SLIDING,
  };
use ovms_core::
  {
  metric_path_to_name,
  username_ok,
  vehicle_id_ok,
  escape_log_message,
  escape_peer_text,
  Access,
  CommandBody,
  CommandRequest,
  CommandState,
  CommandView,
  CoreError,
  Interface,
  LiveWrite,
  PeerRole,
  Principal,
  NotifyKind,
  Reserve,
  Source,
  SubmitResult,
  UplinkKind,
  };
use ovms_store::
  {
  unix_ms,
  AccessCursor,
  AccessLogRow,
  ApiKey,
  Appearance,
  EmailPurpose,
  HistoryFilter,
  Identity,
  NewGrant,
  NewIdentity,
  NewModuleSummary,
  NewPush,
  NewUser,
  NewVehicle,
  StoreError,
  User,
  UserFilter,
  UserQuery,
  UserSession,
  UserSort,
  UserUpdate,
  Vehicle,
  VehicleQuery,
  VehicleSort,
  VehicleStatus,
  VehicleUpdate,
  ListOrder,
  };
use serde_json::
  {
  json,
  Map,
  Value,
  };

use crate::ops::
  {
  operation,
  Authn,
  };
use crate::problem::
  {
  accepted,
  conflict,
  created,
  captcha_busy,
  captcha_invalid,
  app_code_invalid,
  app_redirect_invalid,
  feature_disabled,
  forbidden,
  insufficient_scope,
  internal,
  link_token_invalid,
  no_content,
  not_found,
  not_implemented,
  ok,
  oidc_failed,
  passkey_invalid,
  too_many,
  unauthorized,
  unavailable,
  validation,
  Answer,
  Problem,
  SessionCookie,
  };
use crate::state::HttpServices;
use crate::time::
  {
  parse_rfc3339,
  rfc3339,
  };
use crate::HttpSnapshot;

const DEMO_VEHICLE: &str = "DEMO";
const PAGE_DEFAULT: usize = 100;

/// The subscription snapshot of `vehicle.access.list`: the newest 100 rows
/// (`http-v2.openapi.yaml`, "the snapshot is the newest 100 rows").
const ACCESS_SNAPSHOT: i64 = 100;

// A `Set-Cookie` a problem response should carry. The OIDC callback sets
// it so a failed callback still clears the state cookie (review S15). It
// lives here, not on Problem, because Problem is returned from every
// handler and a cookie field pushes it past the size clippy allows. The
// slot is shared rather than a task-local: the handler and the response
// builder do not always run on the same task.
pub(crate) type ProblemCookie = std::sync::Arc<std::sync::Mutex<Option<String>>>;

pub struct Ctx<'a>
  {
  pub services: &'a HttpServices,
  pub snap: &'a HttpSnapshot,
  pub ip: &'a str,
  // SPEC §9.2/§14 (SB-8): the cookie `Secure` rule — the request came over
  // TLS directly, or through a trusted proxy X-Forwarded-Proto: https, or
  // `http.public_url` is https. Not the listener socket alone.
  pub secure: bool,
  /// Present when the `ovms_session` cookie was sent, even if Bearer won.
  pub cookie: Option<&'a str>,
  /// The `ovms_oidc_state` cookie when sent: the OIDC callback's `state`
  /// binding (SPEC §9.2).
  pub oidc_state: Option<&'a str>,
  /// Where a problem response's `Set-Cookie` is left. The router reads it
  /// back after the handler returns.
  pub problem_cookie: &'a ProblemCookie,
  /// The `User-Agent` header when it was sent. Sign-in stores it with the
  /// session, cut at 256 octets (SPEC §14).
  pub user_agent: Option<&'a str>,
  /// The request's host, without the port. `api.get`'s `connect` falls back
  /// to it when `http.public_url` is unset (SPEC §15). Empty on a
  /// connection that carried no `Host` header.
  pub host: &'a str,
  /// A subscription snapshot returns every row. REST and `call` stay paged.
  pub unpaged: bool,
  /// SPEC §25 decision 20: the app peer this WebSocket owns per vehicle id,
  /// so `vehicle.apps.list` marks the caller's own row `current`. `None` on
  /// a REST call.
  pub ws_peers: Option<std::sync::Arc<std::collections::HashMap<String, u64>>>,
  }

/// The dispatcher for every v2 operation, REST and WebSocket alike: table
/// lookup, the authentication gates, then the per-operation handler
/// (SPEC §9).
pub async fn invoke(ctx: &Ctx<'_>, principal: Option<&Caller>, operation_id: &str, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let Some(op) = operation(operation_id)
  else
    {
    return Err(not_found("The operation does not exist."));
    };
  let live;
  let principal = if let Some(caller) = principal
    {
    live = ctx.services.auth.live(caller).map_err(|err| decide_problem(err, op.id))?;
    Some(&live)
    }
  else
    {
    None
    };
  if reserved_owner(ctx, body) && !principal.is_some_and(|caller| is_admin(ctx, caller)) && (op.id == "auth.register" || (op.id == "users.create" && principal.is_some()))
    {
    return Err(conflict("conflict", "That username is reserved."));
    }
  if let Some(caller) = principal
    {
    decide(caller, op.id).map_err(|err| decide_problem(err, op.id))?;
    if permission_for(op.id) == Some("admin")
      {
      require_admin(ctx, caller)?;
      }
    // SPEC §8.4: a grant covers exactly the allow-list, and a grantee who
    // asks for anything else gets the same `404` as a stranger. Owner and
    // admin pass through; `vehicle.grant.delete` also lets the grantee
    // through so the handler can check it is their own grant.
    if let Some(vehicle_id) = params.get("vehicle_id").and_then(Value::as_str)
      && op.id.starts_with("vehicle.")
      && !matches!(reach(ctx, caller, vehicle_id), Access::Owner | Access::Admin)
      && !(op.id == "vehicle.grant.delete" && matches!(reach(ctx, caller, vehicle_id), Access::Grant(_)))
      // SPEC §8.4, §30 D6: an administrator's key without `admin` reaches the
      // password handlers, which refuse it as itself (403), not as a stranger.
      && !(admin_key_user(ctx, caller) && matches!(op.id, "vehicle.password.reveal" | "vehicle.password.regenerate" | "vehicle.password.set"))
      && !grant_allows(op.id, grant_perms(&reach(ctx, caller, vehicle_id)))
      {
      return Err(not_found("The vehicle does not exist."));
      }
    }
  else if op.authn == Authn::Required
    {
    return Err(unauthorized("unauthenticated", "Sign in is required.", false));
    }
  match op.id
    {
    "api.get" => api_get(ctx),
    "server.get" => server_get(ctx, need(principal)?).await,
    "server.reload" => server_reload(ctx),
    "auth.login" => auth_login(ctx, body).await,
    "auth.refresh" => auth_refresh(ctx, body).await,
    "auth.logout" => auth_logout(ctx, principal, body).await,
    "auth.reauth" => auth_reauth(ctx, need(principal)?, body).await,
    "auth.captcha" => auth_captcha(ctx),
    "auth.register" => auth_register(ctx, body).await,
    "auth.verifyEmail" => auth_verify_email(ctx, body).await,
    "auth.resendVerification" => auth_resend_verification(ctx, body).await,
    "auth.passwordReset" => auth_password_reset(ctx, body).await,
    "auth.passwordResetConfirm" => auth_password_reset_confirm(ctx, body).await,
    "me.get" => me_get(ctx, need(principal)?).await,
    "me.update" => me_update(ctx, need(principal)?, body).await,
    "me.password.set" => me_password(ctx, need(principal)?, body).await,
    "me.totp.get" => me_totp_get(ctx, need(principal)?).await,
    "me.totp.setup" => me_totp_setup(ctx, need(principal)?).await,
    "me.totp.confirm" => me_totp_confirm(ctx, need(principal)?, body).await,
    "me.totp.disable" => me_totp_disable(ctx, need(principal)?, body).await,
    "auth.passkey.options" => auth_passkey_options(ctx, principal, body).await,
    "auth.passkey.verify" => auth_passkey_verify(ctx, body).await,
    "auth.oidc.start" => auth_oidc_start(ctx, params).await,
    "auth.oidc.callback" => auth_oidc_callback(ctx, params).await,
    "auth.app.authorize" => auth_app_authorize(ctx, principal, body).await,
    "auth.app.token" => auth_app_token(ctx, body).await,
    "me.passkeys.list" => me_passkeys_list(ctx, need(principal)?, params).await,
    "me.passkeys.create" => me_passkeys_create(ctx, need(principal)?, body).await,
    "me.passkeys.delete" => me_passkeys_delete(ctx, need(principal)?, params).await,
    "me.identities.list" => me_identities_list(ctx, need(principal)?, params).await,
    "me.identities.delete" => me_identities_delete(ctx, need(principal)?, params).await,
    "me.keys.list" => me_keys_list(ctx, need(principal)?, params).await,
    "me.keys.create" => me_keys_create(ctx, need(principal)?, body).await,
    "me.keys.delete" => me_keys_delete(ctx, need(principal)?, params).await,
    "me.sessions.list" => me_sessions_list(ctx, need(principal)?, params).await,
    "me.sessions.delete" => me_sessions_delete(ctx, need(principal)?, params).await,
    "me.sessions.deleteOthers" => me_sessions_delete_others(ctx, need(principal)?).await,
    "me.delete" => me_delete(ctx, need(principal)?).await,
    // SPEC §33.9: the app settings store. Sign-in sessions only; the
    // handlers live in `appdata.rs`.
    "me.appdata.get" => crate::appdata::appdata_get(ctx, need(principal)?, params).await,
    "me.appdata.set" => crate::appdata::appdata_set(ctx, need(principal)?, params, body).await,
    "me.appdata.delete" => crate::appdata::appdata_delete(ctx, need(principal)?, params).await,
    "vehicles.list" => vehicles_list(ctx, need(principal)?, params).await,
    "vehicles.create" => vehicles_create(ctx, need(principal)?, body).await,
    "vehicle.get" => vehicle_get(ctx, need(principal)?, params).await,
    "vehicle.update" => vehicle_update(ctx, need(principal)?, params, body).await,
    "vehicle.delete" => vehicle_delete(ctx, need(principal)?, params).await,
    "vehicle.password.reveal" => vehicle_password(ctx, need(principal)?, params, false).await,
    "vehicle.password.regenerate" => vehicle_password(ctx, need(principal)?, params, true).await,
    "vehicle.password.set" => vehicle_password_set(ctx, need(principal)?, params, body).await,
    "vehicle.metrics.list" => vehicle_metrics(ctx, need(principal)?, params).await,
    "vehicle.metrics.history" => vehicle_metrics_history(ctx, need(principal)?, params).await,
    "vehicle.apps.list" => vehicle_apps(ctx, need(principal)?, params).await,
    "vehicle.notifications.list" => vehicle_notes(ctx, need(principal)?, params).await,
    "vehicle.commands.create" => vehicle_command_create(ctx, need(principal)?, params, body).await,
    "vehicle.commands.list" => vehicle_commands(ctx, need(principal)?, params).await,
    "vehicle.command.get" => vehicle_command_get(ctx, need(principal)?, params).await,
    "vehicle.history.summary" => vehicle_history_summary(ctx, need(principal)?, params).await,
    "vehicle.history.list" => vehicle_history_list(ctx, need(principal)?, params).await,
    "vehicle.push.list" => vehicle_push_list(ctx, need(principal)?, params).await,
    "vehicle.push.create" => vehicle_push_create(ctx, need(principal)?, params, body).await,
    "vehicle.push.delete" => vehicle_push_delete(ctx, need(principal)?, params).await,
    "vehicle.push.resend" => vehicle_push_resend(ctx, need(principal)?, params).await,
    "vehicle.grants.list" => vehicle_grants_list(ctx, need(principal)?, params).await,
    "vehicle.grants.create" => vehicle_grants_create(ctx, need(principal)?, params, body).await,
    "vehicle.grant.delete" => vehicle_grant_delete(ctx, need(principal)?, params).await,
    "vehicle.summaries.list" => vehicle_summaries_list(ctx, need(principal)?, params).await,
    "vehicle.summaries.upload" => vehicle_summaries_upload(ctx, need(principal)?, params, body).await,
    "vehicle.summary.get" => vehicle_summary_get(ctx, need(principal)?, params).await,
    "vehicle.summary.delete" => vehicle_summary_delete(ctx, need(principal)?, params).await,
    "vehicle.access.list" => vehicle_access_list(ctx, need(principal)?, params).await,
    "me.grants.list" => me_grants_list(ctx, need(principal)?, params).await,
    "vehicle.notify.send" => vehicle_notify_send(ctx, need(principal)?, params, body).await,
    "push.deliver" => push_deliver(ctx, need(principal)?, body).await,
    "push.email.verify" => push_email_verify(ctx, body).await,
    "users.list" => users_list(ctx, params).await,
    "users.create" => users_create(ctx, body).await,
    "user.get" => user_get(ctx, params).await,
    "user.update" => user_update(ctx, params, body).await,
    "user.delete" => user_delete(ctx, need(principal)?, params).await,
    "admin.vehicles.list" => admin_vehicles(ctx, need(principal)?, params).await,
    "admin.push.broadcast.create" => broadcast_create(ctx, need(principal)?, body).await,
    "admin.push.broadcast.get" => broadcast_get(ctx).await,
    "user.keys.list" => user_keys_list(ctx, params).await,
    "user.keys.delete" => user_keys_delete(ctx, params).await,
    "user.sessions.list" => user_sessions_list(ctx, params).await,
    "user.sessions.delete" => user_sessions_delete(ctx, params).await,
    "user.totp.reset" => user_totp_reset(ctx, params).await,
    _ => Err(not_implemented()),
    }
  }

/// `api.get` (SPEC §15): the API's own description — identity, connect
/// ports, WebSocket hello limits and the operation list.
fn api_get(ctx: &Ctx<'_>) -> Result<Answer, Problem>
  {
  let hello = &ctx.snap.hello;
  Ok(ok(json!(
    {
    "api_version": "2",
    "server": {"name": ctx.snap.public_name, "version": ctx.services.version},
    "ws_path": "/api/v2/ws",
    "websocket":
      {
      "path": "/api/v2/ws",
      "subprotocol": "ovms.jsonrpc.v1",
      "limits":
        {
        "concurrent_calls": hello.concurrent_calls,
        "subscriptions": hello.subscriptions,
        "inbound_message_bytes": hello.inbound_message_bytes,
        "outbound_message_bytes": hello.outbound_message_bytes,
        "outbound_queue_bytes": hello.outbound_queue_bytes,
        "credit_default": hello.credit_default,
        "credit_max": hello.credit_max,
        "min_interval_ms_default": hello.min_interval_ms_default,
        "min_interval_ms_min": hello.min_interval_ms_min,
        "ping_interval_s": hello.ping_interval_s,
        "idle_timeout_s": hello.idle_timeout_s,
        "hello_timeout_s": hello.hello_timeout_s,
        },
      },
    "auth":
      {
      "registration": ctx.snap.registration,
      "password_reset": ctx.snap.password_reset,
      "email_verification": ctx.snap.email_verification,
      "passkeys": ctx.services.auth.passkeys_enabled(),
      "oidc": ctx.services.auth.oidc_provider_names(),
      // SPEC §25 decision 22: true when `[mail]` is set up, so the web UI
      // can hide the Add email form.
      "mail": ctx.snap.mail,
      // SPEC §9.1: true when the CAPTCHA is on, so the web UI shows the
      // widget only then.
      "captcha": ctx.snap.captcha,
      },
    // SPEC §15: where a module or app connects. The host is `http.public_url`'s
    // when it is set, else the request's host, without a port.
    "connect":
      {
      "host": connect_host(ctx),
      "mp":
        {
        "port": ctx.snap.connect.mp,
        "tls_port": ctx.snap.connect.mp_tls,
        },
      "mqtt":
        {
        "port": ctx.snap.connect.mqtt,
        "tls_port": ctx.snap.connect.mqtt_tls,
        },
      },
    // SPEC §15, §25 decision 20: the location map's tile URL and
    // attribution, or `null` when `http.map_tile_url` is empty.
    "map": map_json(ctx),
    // SPEC §33.14: the list of the vehicle pictures, or `null` when off.
    "catalogue_url": Some(ctx.snap.catalogue_url.trim()).filter(|url| !url.is_empty()),
    // SPEC §17, §26.1: the built feature names, empty in a default build.
    "features": ctx.snap.features,
    // SPEC §33: what the OVMS-X app is offered, one member per feature. A
    // client that does not find a member treats the feature as absent.
    "app":
      {
      "command_ref": true,
      "list_metrics": true,
      "sign_in_url": app_sign_in_url(ctx),
      // SPEC §33.6: true only while the sampler is on — `sample_minutes`
      // above 0, a non-empty `sample_metrics` and a history backend. With
      // the sampler off the series of every name are empty, so the member
      // reports the sampler, not the operation.
      "metric_history": ctx.snap.metric_history,
      "push": true,
      "appdata": true,
      "named_commands": true,
      },
    })))
  }

/// The `api.get` `app.sign_in_url` (SPEC §33.3): the absolute page address
/// without a query, or `null`.
fn app_sign_in_url(ctx: &Ctx<'_>) -> Value
  {
  if !ctx.services.auth.app_sign_in_enabled()
    {
    return Value::Null;
    }
  let base = ctx.snap.public_url.trim().trim_end_matches('/');
  if base.is_empty()
    {
    return Value::Null;
    }
  json!(format!("{base}{}", crate::ui::link(&ctx.snap.ui_path, "app-sign-in")))
  }

/// The `api.get` `map` object: the tile URL and attribution, or `null` when
/// the map is off (`http.map_tile_url` empty).
fn map_json(ctx: &Ctx<'_>) -> Value
  {
  if ctx.snap.map_tile_url.trim().is_empty()
    {
    return Value::Null;
    }
  json!(
    {
    "tile_url": ctx.snap.map_tile_url,
    "attribution": ctx.snap.map_attribution,
    })
  }

/// `connect.host` (contract `ApiInfo.connect`): the host of `http.public_url`
/// when it is set, else the request's host. Never a port.
fn connect_host(ctx: &Ctx<'_>) -> String
  {
  url_host(&ctx.snap.public_url).unwrap_or_else(|| ctx.host.to_string())
  }

/// The host of a URL: the authority between `://` and the first `/`, `?` or
/// `#`, without userinfo or port. IPv6 keeps its brackets.
fn url_host(url: &str) -> Option<String>
  {
  let (_, authority) = url.trim().split_once("://")?;
  let authority = authority.split(['/', '?', '#']).next().unwrap_or(authority);
  let authority = authority.rsplit_once('@').map(|(_, host)| host).unwrap_or(authority);
  if authority.starts_with('[')
    {
    let end = authority.find(']')?;
    return Some(authority[..=end].to_string());
    }
  Some(authority.split(':').next().unwrap_or(authority).to_string())
  }

/// `server.get` (SPEC §12): the server's configuration view and features.
async fn server_get(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  let _ = caller;
  let users = ctx.services.store.list_users().await.map_err(store_problem)?;
  let vehicles = ctx.services.store.list_vehicles().await.map_err(store_problem)?;
  let mut online = 0_u64;
  for vehicle in &vehicles
    {
    let owner = owner_name(ctx, vehicle).await;
    if ctx.services.kernel.hubs().active(&owner, &vehicle.vehicle_id) != UplinkKind::None
      {
      online += 1;
      }
    }
  let uptime = unix_ms().saturating_sub(ctx.services.started_at) / 1000;
  Ok(ok(json!(
    {
    "version": ctx.services.version,
    "public_name": ctx.snap.public_name,
    "boot": ctx.services.boot,
    "started_at": rfc3339(ctx.services.started_at),
    "uptime_seconds": uptime,
    "connections":
      {
      "mp": ctx.services.mp.load(Ordering::Relaxed),
      "mqtt": ctx.services.mqtt.load(Ordering::Relaxed),
      "http": ctx.services.http.load(Ordering::Relaxed),
      "ws": ctx.services.ws.load(Ordering::Relaxed),
      },
    "counts":
      {
      "users": users.len(),
      "vehicles": vehicles.len(),
      "vehicles_online": online,
      "live_entries": ctx.services.kernel.live().count(),
      },
    "counters":
      {
      "values_truncated": ctx.services.kernel.live().truncated(),
      "records_dropped": ctx.services.kernel.history_dropped(),
      "entries_refused": ctx.services.kernel.live().refused(),
      // SPEC §8.2, decision D24: the projection dirty set. `projection_resyncs`
      // is the old global resync counter under its old name, so the load gate
      // can compare; the dirty set replaced the resync, so it stays 0.
      "projection_dirty": ctx.services.kernel.hubs().projector().dirty_size(),
      "projection_projected": ctx.services.kernel.hubs().projector().projected(),
      "projection_skipped_unchanged": ctx.services.kernel.hubs().projector().skipped_unchanged(),
      "projection_notes_dropped": ctx.services.kernel.hubs().projector().notes_dropped(),
      "projection_resyncs": ctx.services.kernel.hubs().projector().resyncs(),
      "push_dropped": ctx.services.kernel.push_dropped(),
      "push_delivery_dropped": ctx.services.push.load_full().as_ref().as_ref().map(|push| push.dropped()).unwrap_or(0),
      "push_delivery_deleted": ctx.services.push.load_full().as_ref().as_ref().map(|push| push.deleted()).unwrap_or(0),
      "push_delivery_refused": ctx.services.push.load_full().as_ref().as_ref().map(|push| push.refused()).unwrap_or(0),
      },
    "mqtt":
      {
      "port": ctx.services.mqtt_port.load(Ordering::Relaxed),
      "tls_port": ctx.services.mqtt_tls_port.load(Ordering::Relaxed),
      },
    })))
  }

/// `server.reload` (SPEC §12): rereads the configuration through the
/// reload hook.
fn server_reload(ctx: &Ctx<'_>) -> Result<Answer, Problem>
  {
  match ctx.services.reload.call()
    {
    Ok(()) => Ok(ok(json!(
      {
      "reloaded_at": rfc3339(unix_ms()),
      "applied": ["config"],
      "warnings": [],
      }))),
    Err(err) =>
      {
      tracing::error!(target: "config", "{err}");
      Err(conflict("reload_refused", "The reload was refused."))
      }
    }
  }

/// `auth.login` (SPEC §9.1): password (+ optional TOTP) sign-in, returning
/// a session cookie or a token pair, under the per-address login throttle.
async fn auth_login(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["username", "password", "totp", "session"])?;
  let username = req_string(map, "username")?;
  let password = req_string(map, "password")?;
  if !username_ok(username)
    {
    return Err(validation("/username", "The username is invalid."));
    }
  if password.len() > 1024
    {
    return Err(validation("/password", "The password is too long."));
    }
  let totp_code = match opt_string(map, "totp")?
    {
    Some(code) if !totp_shape_ok(code) => return Err(validation("/totp", "The code is invalid.")),
    other => other,
    };
  let session = opt_bool(map, "session")?.unwrap_or(false);
  let caller = ctx.services.auth.authenticate_account(username, password, ctx.ip, Interface::HttpV2).await.map_err(login_problem)?;
  let user = load_user(ctx, caller.principal.username().unwrap_or(username)).await?;
  if ctx.snap.email_verification_required && user.email.as_ref().is_some_and(|email| !email.is_empty() && !user.email_verified)
    {
    return Err(forbidden("email_not_verified", "The email address is not verified."));
    }
  // SPEC §9.2: the second factor. Web and v2 logins only; a missing code is
  // `totp_required`, a wrong or replayed one `totp_invalid`.
  // Review S1: with TOTP on, the second factor is rate limited per account —
  // the gate spends one place per attempt, so every `totp_invalid` counts.
  // SPEC §14 (d58aa14): only a request that carries a code guesses at
  // something, so setup and the code-less first step do not count.
  let totp_on = totp_enabled(ctx, user.id).await;
  if totp_on && totp_code.is_some()
    {
    totp_gate(ctx, &user)?;
    }
  // SPEC §9.2 (D17): the owner's one lock mail goes out whether the check
  // answered the lock or went through; `totp_lock_fresh` fires once.
  let checked = ctx.services.auth.totp_login_check(user.id, totp_code).await;
  totp_lock_mail(ctx, &user).await;
  checked.map_err(login_problem)?;
  if totp_on
    {
    ctx.services.auth.note_login_success(&user.username, ctx.ip);
    }
  // SPEC §9.2 (decision 19 G5): the sign-in time, batched for the store.
  ctx.services.kernel.registry().note_login(&user.username);
  if session
    {
    let secret = ctx.services.auth.open_session(&user, ctx.ip, &stored_agent(ctx.user_agent)).await.map_err(auth_problem)?;
    let mut answer = ok(json!(
      {
      "username": user.username,
      "expires_at": rfc3339(unix_ms() + SLIDING.as_millis() as i64),
      }));
    answer.cookie = Some(SessionCookie::Set(set_cookie(secret.expose(), ctx.secure)));
    return Ok(answer);
    }
  Ok(ok(token_pair(ctx, &user).await?))
  }

/// `auth.refresh`: a refresh token swapped for a new token pair.
async fn auth_refresh(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["refresh_token"])?;
  let token = req_string(map, "refresh_token")?;
  match ctx.services.auth.refresh_tokens(token).await
    {
    Ok((access, refresh, scope)) => Ok(ok(pair_json(&access, &refresh, &scope))),
    Err(AuthError::InvalidCredentials) =>
      {
      crate::problem::note_auth_failed(false);
      Err(unauthorized("invalid_token", "The refresh token is not valid.", true))
      }
    Err(AuthError::Disabled) => Err(forbidden("account_disabled", "The account is disabled.")),
    Err(err) => Err(auth_problem(err)),
    }
  }

/// SPEC §9.2: `auth.reauth` — prove a credential again for the signed-in
/// session and set `auth_time` to now. The body is a login credential shape:
/// `password` (with `totp` when the account has TOTP) or a passkey
/// assertion. A wrong credential is an authentication failure exactly like
/// one in `auth.login`: the same codes, one WARN line, and a count against
/// the login throttle and the per-IP limit. A cookie session's `auth_time`
/// is updated in its row; a token session gets a new access token carrying
/// the new `auth_time`, and the family's `auth_time` is updated so the next
/// `auth.refresh` keeps it. The refresh token is not changed.
async fn auth_reauth(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["password", "totp", "challenge_id", "credential"])?;
  let user = self_user(ctx, caller).await?;
  let password = match opt_string(map, "password")?
    {
    Some(password) if password.len() > 1024 => return Err(validation("/password", "The password is too long.")),
    other => other,
    };
  let totp_code = match opt_string(map, "totp")?
    {
    Some(code) if !totp_shape_ok(code) => return Err(validation("/totp", "The code is invalid.")),
    other => other,
    };
  let challenge_id = opt_string(map, "challenge_id")?;
  let credential = map.get("credential").filter(|value| value.is_object());
  match (password.is_some(), credential.is_some())
    {
    (true, true) => return Err(validation("", "Give a password or a passkey assertion, not both.")),
    (false, false) => return Err(validation("", "The body needs a password or a passkey assertion.")),
    _ =>
      {}
    }
  // An OIDC-only account has no credential this operation can check; it
  // signs in again through OIDC, which sets `auth_time` (SPEC §9.2).
  if password.is_none() && !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  if password.is_none()
    {
    let passkeys = ctx.services.store.list_passkeys(user.id).await.map_err(store_problem)?;
    if passkeys.is_empty()
      {
      return Err(forbidden("forbidden", "The account has no password or passkey to check. Sign in again through OIDC, which sets auth_time."));
      }
    }
  if let Some(password) = password
    {
    // The same path as `auth.login`: the throttle key, the per-IP limit,
    // the `$S$` rehash, and the codes all come from `authenticate_account`.
    ctx.services.auth.authenticate_account(&user.username, password, ctx.ip, Interface::HttpV2).await.map_err(login_problem)?;
    let totp_on = totp_enabled(ctx, user.id).await;
    if totp_on && totp_code.is_some()
      {
      totp_gate(ctx, &user)?;
      }
    let checked = ctx.services.auth.totp_login_check(user.id, totp_code).await;
    totp_lock_mail(ctx, &user).await;
    checked.map_err(login_problem)?;
    if totp_on
      {
      ctx.services.auth.note_login_success(&user.username, ctx.ip);
      }
    }
  else
    {
    let challenge_id = challenge_id.ok_or_else(|| validation("/challenge_id", "Required with a passkey assertion."))?;
    let credential = credential.ok_or_else(|| validation("/credential", "Required with a passkey assertion."))?;
    ctx.services.auth.login_throttle_check(&user.username, ctx.ip).map_err(login_problem)?;
    let checked = ctx.services.auth.passkey_finish_authenticate(challenge_id, credential).await;
    let who = match checked
      {
      Err(AuthError::PasskeyInvalid) =>
        {
        // A passkey of another account, or a failed assertion, is an
        // authentication failure like a wrong password (SPEC §9.2).
        ctx.services.auth.login_throttle_fail(&user.username, ctx.ip);
        crate::problem::note_auth_failed(false);
        return Err(unauthorized("passkey_invalid", "The passkey assertion is not valid.", false));
        }
      other => other.map_err(login_problem)?,
      };
    // SPEC §9.2: the assertion must belong to the caller. A session of A
    // plus another account's passkey never refreshes A's auth_time — the
    // same refusal, throttle and WARN line as a failed assertion, and
    // auth_time is unchanged.
    if who.id != user.id
      {
      ctx.services.auth.login_throttle_fail(&user.username, ctx.ip);
      crate::problem::note_auth_failed(false);
      return Err(unauthorized("passkey_invalid", "The passkey assertion is not valid.", false));
      }
    }
  let now = unix_ms();
  let now_secs = now / 1000;
  if caller.credential_id.starts_with("session:")
    {
    // The cookie session's row. Its sliding expiry never advances auth_time.
    if let Some(cookie) = ctx.cookie
      {
      ctx.services.auth.set_session_auth_time(cookie, now_secs).await.map_err(auth_problem)?;
      }
    return Ok(ok(json!({ "auth_time": rfc3339(now) })));
    }
  // A token session: the family's auth_time is updated, and the new access
  // token carries it. The refresh token is not changed.
  if let Some(family) = &caller.sid
    {
    ctx.services.store.set_refresh_family_auth_time(family, now_secs).await.map_err(store_problem)?;
    }
  let scope = caller.permissions.join(" ");
  let access = ctx.services.auth.issue_jwt_for(&user.username, &scope, caller.sid.as_deref(), Some(now_secs)).map_err(auth_problem)?;
  Ok(ok(json!(
    {
    "auth_time": rfc3339(now),
    "access_token": access.expose(),
    "token_type": "Bearer",
    "expires_in": 900,
    "scope": scope,
    })))
  }

/// `auth.logout` (SPEC §9.1): revokes the presented token or session and
/// clears the session cookie.
async fn auth_logout(ctx: &Ctx<'_>, caller: Option<&Caller>, body: &Value) -> Result<Answer, Problem>
  {
  if let Some(jti) = caller.and_then(|caller| caller.credential_id.strip_prefix("jwt:"))
    {
    ctx.services.auth.revoke_jti(jti);
    }
  // SPEC §9.2: a Bearer logout revokes the token's whole refresh family —
  // the rows go away and the `sid` joins the revocation set, so the
  // family's other access tokens stop at once. Deleting the current session
  // (`me.sessions.delete`) answers the same way.
  if let Some(caller) = caller
    && let Some(family) = &caller.sid
    && let Some(username) = caller.principal.username()
    {
    // SPEC §9.2, §33.1: the family's rows go away and its phone
    // registrations are deleted with it, inside `revoke_family`.
    ctx.services.auth.revoke_family(username, family).await.map_err(auth_problem)?;
    }
  let map = if body.as_object().is_some_and(|map| map.is_empty()) || body.is_null()
    {
    None
    }
  else
    {
    Some(object(body, &["refresh_token"])?)
    };
  if let Some(cookie) = ctx.cookie
    {
    ctx.services.auth.end_session(cookie).await.map_err(auth_problem)?;
    }
  if let Some(map) = map
    && let Some(token) = opt_string(map, "refresh_token")?
    {
    ctx.services.auth.revoke_presented_refresh(token).await.map_err(auth_problem)?;
    }
  let mut answer = no_content();
  answer.cookie = Some(SessionCookie::Clear);
  Ok(answer)
}

/// SPEC §9.1: `auth.captcha`. With the CAPTCHA off the operation answers
/// `404 not_found`. Otherwise it hands out a fresh challenge, rate limited
/// per source address by the same pre-auth budget as `auth.oidc.start`. A
/// used set full of unexpired entries answers `503 captcha_busy`: a new
/// challenge could not be tracked, and an unexpired entry is never evicted
/// to make room (review M5).
fn auth_captcha(ctx: &Ctx<'_>) -> Result<Answer, Problem>
  {
  if !ctx.snap.captcha
    {
    return Err(not_found("The CAPTCHA is off."));
    }
  if let Err(retry) = ctx.services.ceremony_gate.check(&ip_key(ctx.ip), ctx.snap.ceremony_per_minute)
    {
    return Err(too_many("rate_limited", "Too many ceremony requests.", retry));
    }
  match ctx.services.auth.captcha_challenge()
    {
    Ok(challenge) => Ok(ok(json!({"parameters": challenge.parameters, "signature": challenge.signature}))),
    Err(ovms_auth::CaptchaError::Full) => Err(captcha_busy()),
    Err(ovms_auth::CaptchaError::Invalid) => Err(unavailable("The server cannot make a challenge right now.")),
    }
  }

/// SPEC §9.1: registration. The username is unique without regard to case,
/// the password needs at least 10 characters and must not equal the username,
/// and the email is stored lower-cased and unique. With verification on, a
/// one-time token is issued and queued for the mail outbox (review S4); a
/// send that fails synchronously removes the account again, so no
/// unverifiable account is left behind by a refused send. A delivery failure
/// after the queue is logged by the mailer.
async fn auth_register(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.snap.registration
    {
    return Err(forbidden("registration_closed", "Registration is closed."));
    }
  // Review S9: the gate keys the client address the way the login throttle
  // does — IPv6 by its /64 prefix, IPv4-mapped folded — so one /64 owner
  // cannot claim the budget once per address.
  if let Err(retry) = ctx.services.registration_gate.check(&ip_key(ctx.ip), ctx.snap.registration_per_hour)
    {
    return Err(too_many("rate_limited", "Too many registrations.", retry));
    }
  let map = object(body, &["username", "password", "email", "captcha"])?;
  let username = req_string(map, "username")?;
  if !username_ok(username)
    {
    return Err(validation("/username", "The username is invalid."));
    }
  let password = req_string(map, "password")?;
  if password.len() > 1024 || !password_ok(password, username)
    {
    return Err(validation("/password", "The password must be at least 10 characters, must not equal the username, and must not start with the reserved prefix ovk_."));
    }
  let email = req_string(map, "email")?;
  check_email(email)?;
  let email = email.to_ascii_lowercase();
  // SPEC §9.1: with the CAPTCHA on, the solved payload is required and
  // checked before anything is created. A missing, wrong, expired or reused
  // payload is the same `400`, with no detail about which step failed. With
  // the CAPTCHA off the member is ignored.
  if ctx.snap.captcha
    {
    let payload = opt_string(map, "captcha")?.filter(|value| !value.is_empty()).ok_or_else(captcha_invalid)?;
    ctx.services.auth.captcha_verify(payload).map_err(|_| captcha_invalid())?;
    }
  // SPEC §9.1: the StopForumSpam check, when it is enabled. A hit on the
  // source address or the email refuses the registration; a timeout or an
  // error lets it through (the check logs its own rate-limited WARN).
  if let Err(verdict) = ctx.services.auth.registration_allowed(ctx.ip, &email, username).await
    {
    if let ovms_auth::SpamVerdict::Refused { field, confidence } = verdict
      {
      tracing::info!(target: "auth", "registration refused by stopforumspam: {field} confidence {confidence:.0} for {}", ovms_auth::mask_email(&email));
      }
    return Err(forbidden("registration_refused", "The registration was refused."));
    }
  if ctx.services.store.get_user_by_username(username).await.is_ok()
    {
    return Err(conflict("username_taken", "That username is already taken."));
    }
  if ctx.services.store.get_user_by_email(&email).await.is_ok()
    {
    return Err(conflict("email_taken", "That email address is already registered."));
    }
  let hash = hash_password(ctx, password).await?;
  let user = match ctx.services.kernel.registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: Some(email.clone()),
    email_verified: !ctx.snap.email_verification,
    password_hash: Some(hash),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    // Review S2 / SPEC §9.1: `auth.register` is one of the two paths the
    // 7-day purge covers.
    self_registered: true,
    // SPEC §9.1: the source address, after trusted-proxy processing. The
    // daily sweeper clears it 90 days after created_at.
    registration_address: Some(ctx.ip.to_string()),
    created_at: unix_ms(),
    })
    .await
    {
    Ok(user) => user,
    Err(CoreError::Store(StoreError::Conflict)) => return Err(conflict("conflict", "That username or email is already taken.")),
    Err(err) => return Err(core_problem(err)),
    };
  if ctx.snap.email_verification
    {
    let token = ctx.services.auth.issue_email_token(user.id, EmailPurpose::VerifyEmail).await.map_err(auth_problem)?;
    let link = mail_link(ctx, "verify-email", token.expose());
    let subject = format!("{}: verify your email address", ctx.snap.public_name);
    let text = format!(
      "Hi {},\n\nWelcome to {}.\n\nConfirm {email} by opening this link within 30 minutes:\n\n{link}\n\nIf you did not register, ignore this message.\n",
      user.username,
      ctx.snap.public_name
      );
    if let Err(err) = ctx.services.mail.send(&email, &subject, &text).await
      {
      // The account cannot be verified without the link, so remove it again
      // and answer 503. The mailer has already logged the failure.
      tracing::warn!(target: "http", "registration rolled back: mail failed for user {}: {err}", user.username);
      let _ = ctx.services.kernel.registry().delete_user(user.id).await;
      return Err(unavailable("The server cannot send mail right now."));
      }
    }
  Ok(created("/api/v2/me".to_string(), json!({"username": user.username, "email_verification_required": ctx.snap.email_verification_required})))
  }

/// SPEC §9.1: consume a verification token once. Both families flow through
/// here (round s3h): a `VerifyEmail` token marks the account's email
/// verified, and an `EmailChange` token — the confirmation link of a
/// `me.update` email change — makes the parked pending address the
/// account's email, verified, and clears the pending value. The peek keeps a
/// wrong-family token from being spent; unknown, used, expired, and
/// reset-family tokens all answer the same 400, so a token cannot be probed.
async fn auth_verify_email(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.snap.email_verification
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["token"])?;
  let token = req_string(map, "token")?;
  let purpose = match ctx.services.auth.peek_email_token_purpose(token).await
    {
    Ok(purpose) => purpose,
    Err(_) => return Err(link_token_invalid()),
    };
  match purpose
    {
    EmailPurpose::VerifyEmail =>
      {
      let taken = match ctx.services.auth.take_email_token(token, EmailPurpose::VerifyEmail).await
        {
        Ok(taken) => taken,
        Err(_) => return Err(link_token_invalid()),
        };
      let user = match ctx.services.store.get_user(taken.user_id).await
        {
        Ok(user) => user,
        Err(_) => return Err(link_token_invalid()),
        };
      save_user(ctx, user.id, &UserUpdate
        {
        email: user.email.clone(),
        email_verified: true,
        // SPEC §9.1/§9.2 (SB-6): the verification mail proved the address.
        email_proven: Some(true),
        password_hash: user.password_hash.clone(),
        must_change_password: user.must_change_password,
        disabled: user.disabled,
        is_admin: user.is_admin,
        updated_at: unix_ms(),
        last_login_at: user.last_login_at,
        })
        .await?;
      }
    EmailPurpose::EmailChange =>
      {
      let taken = match ctx.services.auth.take_email_token(token, EmailPurpose::EmailChange).await
        {
        Ok(taken) => taken,
        Err(_) => return Err(link_token_invalid()),
        };
      // The pending address becomes the account's email, verified, and the
      // pending value clears. An address another account took in the
      // meantime answers the same 400 as every other failure.
      ctx.services.kernel.registry().apply_pending_email(taken.user_id, unix_ms()).await.map_err(|err| match err
        {
        CoreError::Store(StoreError::Conflict) | CoreError::Store(StoreError::NotFound) => link_token_invalid(),
        other => core_problem(other),
        })?;
      }
    EmailPurpose::PasswordReset | EmailPurpose::PushTarget => return Err(link_token_invalid()),
    }
  Ok(no_content())
  }

/// Round s3h / review S8: always 204, whether or not the account exists, is
/// already verified, or is disabled, so the answer never reveals an account.
/// The mail actually goes only to an enabled account whose email is still
/// unverified — that is the point of a resend. It shares the per-account
/// budget of `auth.passwordReset` (SPEC §14), keyed on the identifier as
/// typed, lower-cased, for known and unknown alike (review S3).
async fn auth_resend_verification(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  // Disabled when email verification, `[mail]` or `public_url` is off — the
  // snapshot flag already carries all three conditions.
  if !ctx.snap.email_verification
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["identifier"])?;
  let identifier = req_string(map, "identifier")?;
  if identifier.is_empty() || identifier.len() > 320
    {
    return Err(validation("/identifier", "The identifier is invalid."));
    }
  // SPEC §9.1, §30 D18: at most one mail per identifier per
  // `reset_mail_minutes`, and the answer is always 204. The gate keys on the
  // identifier as typed, lower-cased, before the lookup, so a known and an
  // unknown identifier take the same path and the same time.
  let due = ctx.services.auth.reset_mail_due(identifier);
  if let Some(user) = lookup_identifier(ctx, identifier).await?.filter(|user| !user.disabled && user.email.is_some() && !user.email_verified)
    && due
    {
    let email = user.email.clone().unwrap_or_default();
    if let Ok(token) = ctx.services.auth.issue_email_token(user.id, EmailPurpose::VerifyEmail).await
      {
      let link = mail_link(ctx, "verify-email", token.expose());
      let subject = format!("{}: verify your email address", ctx.snap.public_name);
      let text = format!(
        "Hi {},\n\nHere is your verification link for {email}. Open it within 30 minutes:\n\n{link}\n\nIf you did not request this, ignore this message.\n",
        user.username
        );
      // A send failure is logged by the mailer and still answers 204: the
      // response must not reveal whether the account exists (SPEC §9.1).
      // `mail.send` enqueues; it does not deliver inline.
      let _ = ctx.services.mail.send(&email, &subject, &text).await;
      }
    }
  Ok(no_content())
  }

/// SPEC §9.1: always 204, whether or not the account exists and whether or
/// not the mail went out, so the answer never reveals an account. The
/// identifier is a username or an email address.
async fn auth_password_reset(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.snap.password_reset
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["identifier"])?;
  let identifier = req_string(map, "identifier")?;
  if identifier.is_empty() || identifier.len() > 320
    {
    return Err(validation("/identifier", "The identifier is invalid."));
    }
  // SPEC §9.1, §30 D18: at most one mail per identifier per
  // `reset_mail_minutes`. A request inside the window still answers 204, with
  // no mail, so nobody can use up a victim's allowance and the answer never
  // reveals an account. The gate keys on the identifier as typed, lower-cased,
  // before the lookup.
  let due = ctx.services.auth.reset_mail_due(identifier);
  // Review S6: the mail goes only to a verified address of an enabled
  // account. An unknown identifier, an account whose address was never
  // verified, and a disabled account all get the very same 204 — and no
  // mail. A mailbox that never proved itself must not receive reset links.
  let user = match lookup_identifier(ctx, identifier).await?
    {
    Some(user) if !user.disabled && user.email_verified && user.email.is_some() => Some(user),
    _ => None,
    };
  if let Some(user) = user
    && due
    {
    let email = user.email.clone().unwrap_or_default();
    if let Ok(token) = ctx.services.auth.issue_email_token(user.id, EmailPurpose::PasswordReset).await
      {
      // The public UI route is `reset/confirm` (stage 3 decision D3-4); the
      // verification links keep their own route (`verify-email`).
      let link = mail_link(ctx, "reset/confirm", token.expose());
      let subject = format!("{}: reset your password", ctx.snap.public_name);
      let text = format!(
        "Hi {},\n\nA password reset was requested for your {} account.\n\nChoose a new password by opening this link within 30 minutes:\n\n{link}\n\nIf you did not request this, ignore this message; your password stays unchanged.\n",
        user.username,
        ctx.snap.public_name
        );
      // A send failure is logged by the mailer and still answers 204: the
      // response must not reveal whether the account exists (SPEC §9.1).
      // `mail.send` enqueues; it does not deliver inline.
      let _ = ctx.services.mail.send(&email, &subject, &text).await;
      }
    }
  Ok(no_content())
  }

/// SPEC §9.1 and §9.2: validate the new password first, then spend the reset
/// token in the same store call that writes the hash, and revoke everything
/// issued before it. Sessions and refresh families die, the session floor
/// rises (JWTs issued before it die), and live sessions close through the
/// stage-2 event path.
async fn auth_password_reset_confirm(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.snap.password_reset
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["token", "password"])?;
  let token = req_string(map, "token")?;
  let password = req_string(map, "password")?;
  if password.len() > 1024
    {
    return Err(validation("/password", "The password is too long."));
    }
  // Review S2: peek the link without spending it, validate the new password
  // against the policy, and only then spend the link — in the same store
  // call that writes the hash. A policy failure answers 400 and leaves the
  // token usable.
  let peeked = match ctx.services.auth.peek_email_token(token, EmailPurpose::PasswordReset).await
    {
    Ok(peeked) => peeked,
    Err(_) => return Err(link_token_invalid()),
    };
  let user = match ctx.services.store.get_user(peeked.user_id).await
    {
    Ok(user) => user,
    Err(_) => return Err(link_token_invalid()),
    };
  if !password_ok(password, &user.username)
    {
    return Err(validation("/password", "The password must be at least 10 characters, must not equal the username, and must not start with the reserved prefix ovk_."));
    }
  ctx.services.auth.confirm_password_reset(&user, password, token, unix_ms() / 1000).await.map_err(|err| match err
    {
    // The link died between the peek and the spend: one answer, as ever.
    AuthError::Store(StoreError::NotFound) | AuthError::Store(StoreError::Used) | AuthError::Store(StoreError::Expired) => link_token_invalid(),
    other => auth_problem(other),
    })?;
  // SPEC §9.2: a password reset revokes the v1 sessions too (`set_password`
  // and `confirm_password_reset` revoked the legacy tokens and the v2
  // sessions; the v1 cookie map lives in the HTTP layer).
  ctx.services.v1_sessions.drop_user(&user.username, |vehicle, peer| ctx.services.kernel.remove_peer(&user.username, vehicle, peer));
  Ok(no_content())
  }

/// A link built from `public_url`, `ui_path`, and the UI route (SPEC §9.1,
/// §15). With no `public_url` the link stays a relative path, under
/// `ui_path` like every other link the server builds to a UI page.
fn mail_link(ctx: &Ctx<'_>, path: &str, token: &str) -> String
  {
  let base = ctx.snap.public_url.trim().trim_end_matches('/');
  format!("{base}{}?token={token}", crate::ui::link(&ctx.snap.ui_path, path))
  }

/// SPEC §9.2 (D17): one mail when a TOTP lock begins, and none for the rest
/// of the hour. The lock itself is answered by `login_problem`; this only
/// tells the owner. A send failure is logged by the mailer.
async fn totp_lock_mail(ctx: &Ctx<'_>, user: &User)
  {
  if !ctx.services.auth.totp_lock_fresh(user.id)
    {
    return;
    }
  let Some(email) = user.email.as_deref().filter(|email| !email.is_empty())
  else
    {
    return;
    };
  let subject = format!("{}: sign-in locked for one hour", ctx.snap.public_name);
  let text = format!(
    "Hi {},\n\nToo many wrong authenticator codes were entered for your {} account today, so sign-in is locked for one hour.\n\nIf this was not you, change your password once the hour has passed.\n",
    user.username,
    ctx.snap.public_name
    );
  let _ = ctx.services.mail.send(email, &subject, &text).await;
  }

/// A username or an email address. The username is tried first: a Drupal
/// username may contain `@` (stage 5 SEC0-7a), so the shape of the identifier
/// cannot pick the lookup. An identifier that matches neither is `None`; the
/// caller answers the same 204 either way.
async fn lookup_identifier(ctx: &Ctx<'_>, identifier: &str) -> Result<Option<User>, Problem>
  {
  let by_name = match ctx.services.store.get_user_by_username(identifier).await
    {
    Ok(user) => return Ok(Some(user)),
    Err(StoreError::NotFound) | Err(StoreError::Invalid(_)) => None,
    Err(err) => return Err(store_problem(err)),
    };
  if !identifier.contains('@')
    {
    return Ok(by_name);
    }
  match ctx.services.store.get_user_by_email(identifier).await
    {
    Ok(user) => Ok(Some(user)),
    Err(StoreError::NotFound) | Err(StoreError::Invalid(_)) => Ok(None),
    Err(err) => Err(store_problem(err)),
    }
  }

/// `me.get`: the signed-in account's profile.
async fn me_get(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  Ok(ok(user_json(&user, totp_enabled(ctx, user.id).await)))
  }

/// SPEC §9.1 "Email change" (review S5/S6): changing the email proves the
/// current password first and does not take effect at once. The new address
/// is parked as pending and receives a confirmation link that
/// `auth.verifyEmail` spends; the old address stays in place and verified
/// until then. Without the confirmation machinery (verification, `[mail]`
/// or `public_url` off) the change cannot wait for a link, so it applies at
/// once exactly as before. `null` removes the address at once — there is no
/// new address to confirm. The answer follows the `me.get` shape, which has
/// no member for the pending change.
async fn me_update(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["email", "current_password", "totp"])?;
  if map.is_empty()
    {
    return Err(validation("", "The patch is empty."));
    }
  let user = self_user(ctx, caller).await?;
  let email = match map.get("email")
    {
    Some(Value::Null) => None,
    Some(Value::String(email)) =>
      {
      check_email(email)?;
      Some(email.to_ascii_lowercase())
      }
    Some(_) => return Err(validation("/email", "Expected a string or null.")),
    None => return Err(validation("/email", "Expected a string or null.")),
    };
  // Nothing changes: answer the account as it is, writing nothing.
  if email == user.email
    {
    return Ok(ok(user_json(&user, totp_enabled(ctx, user.id).await)));
    }
  // Review S6: every email change proves the current password — or, SPEC
  // §9.2, the session's own `auth_time` within the window, so a client that
  // has just called `auth.reauth` keeps working. Without either the answer
  // is 403 `reauth_required`; a wrong one answers like a wrong sign-in, and
  // no mail goes out either way. Review S5: an account with no password hash
  // (a passkey-only or OIDC-only account) cannot change its email at all —
  // there is nothing to prove against, so the change is refused and the
  // account sets a password first.
  let inline = match map.get("current_password")
    {
    Some(Value::String(text)) if !text.is_empty() && text.len() <= 1024 => Some(text.to_string()),
    Some(_) => return Err(forbidden("forbidden", "The current password is required when the email changes.")),
    None => None,
    };
  if inline.is_none()
    {
    // SPEC §9.2: without the inline proof the session's `auth_time` must be
    // within the window; the client calls `auth.reauth` first otherwise.
    require_recent(caller).map_err(|err| decide_problem(err, "me.update"))?;
    }
  let hash = match user.password_hash.clone()
    {
    Some(hash) => hash,
    None => return Err(forbidden("forbidden", "The account has no password. Set one with auth.passwordReset, which proves control of the mailbox, or ask an admin to set one.")),
    };
  if let Some(current) = inline
    {
    // SPEC §9.2: the inline proof is a login — the same throttle as
    // `auth.login`, the same 401 `invalid_credentials` and WARN for a wrong
    // password, and the same TOTP requirement. The check is
    // `me.password.set`'s, not a second copy.
    ctx.services.auth.login_throttle_check(&user.username, ctx.ip).map_err(login_problem)?;
    let hasher = ctx.services.auth.hasher().clone();
    let verdict = ctx.services.auth.hasher().run(move || hasher.verify(&current, &hash)).await.map_err(auth_problem)?;
    let verdict = verdict.map_err(auth_problem)?;
    if matches!(verdict, ovms_auth::Verdict::No)
      {
      ctx.services.auth.login_throttle_fail(&user.username, ctx.ip);
      crate::problem::note_auth_failed(false);
      return Err(unauthorized("invalid_credentials", "The username or password is wrong.", false));
      }
    // SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-5): the check inside
    // `me.update` replaces a `$S$` hash through the same compare-and-set
    // the sign-in paths use.
    if let ovms_auth::Verdict::Rehash(hash) = verdict
      {
      ctx.services.auth.replace_checked_hash(&user, hash).await;
      }
    inline_totp_check(ctx, &user, map).await?;
    }
  match email
    {
    // Removing the address takes effect at once.
    None =>
      {
      let saved = save_user(ctx, user.id, &UserUpdate
        {
        email: None,
        email_verified: user.email_verified,
        email_proven: None,
        password_hash: user.password_hash.clone(),
        must_change_password: user.must_change_password,
        disabled: user.disabled,
        is_admin: user.is_admin,
        updated_at: unix_ms(),
        last_login_at: user.last_login_at,
        })
        .await?;
      Ok(ok(user_json(&saved, totp_enabled(ctx, saved.id).await)))
      }
    Some(new_email) =>
      {
      // The owner's uniqueness rule: the address must be free. The very
      // same address is handled above as "nothing changes".
      if let Ok(other) = ctx.services.store.get_user_by_email(&new_email).await
        && other.id != user.id
        {
        return Err(conflict("email_taken", "That email address is already registered."));
        }
      if !ctx.snap.email_verification
        {
        // No confirmation link can be built or delivered, so the change
        // cannot wait: apply it as it always did.
        let saved = save_user(ctx, user.id, &UserUpdate
          {
          email: Some(new_email),
          email_verified: !ctx.snap.email_verification_required,
          // SPEC §9.1/§9.2 (SB-6): the owner typed this address; only a
          // verification mail or an admin proves it. Nothing here does.
          email_proven: Some(false),
          password_hash: user.password_hash.clone(),
          must_change_password: user.must_change_password,
          disabled: user.disabled,
          is_admin: user.is_admin,
          updated_at: unix_ms(),
          last_login_at: user.last_login_at,
          })
          .await?;
        return Ok(ok(user_json(&saved, totp_enabled(ctx, saved.id).await)));
        }
      // Issue the link first: a refused send leaves the account untouched
      // (no pending value) and answers 503, exactly as registration does.
      let token = ctx.services.auth.issue_email_token(user.id, EmailPurpose::EmailChange).await.map_err(auth_problem)?;
      let link = mail_link(ctx, "verify-email", token.expose());
      let subject = format!("{}: confirm your new email address", ctx.snap.public_name);
      let text = format!(
        "Hi {},\n\nConfirm {new_email} as the email address of your {} account by opening this link within 30 minutes:\n\n{link}\n\nYour current address stays in place until you do. If you did not request this, ignore this message.\n",
        user.username,
        ctx.snap.public_name
        );
      if let Err(err) = ctx.services.mail.send(&new_email, &subject, &text).await
        {
        tracing::warn!(target: "http", "email change refused: mail failed for user {}: {err}", user.username);
        return Err(unavailable("The server cannot send mail right now."));
        }
      let saved = ctx.services.kernel.registry().set_pending_email(user.id, &new_email, unix_ms()).await.map_err(core_problem)?;
      Ok(ok(user_json(&saved, totp_enabled(ctx, saved.id).await)))
      }
    }
  }

/// `me.password.set`: change the account password with the current one
/// (and TOTP when enabled).
async fn me_password(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["current_password", "new_password", "totp"])?;
  let new_password = req_string(map, "new_password")?;
  let user = self_user(ctx, caller).await?;
  if new_password.len() > 1024 || !password_ok(new_password, &user.username)
    {
    return Err(validation("/new_password", "The password must be at least 10 characters, must not equal the username, and must not start with the reserved prefix ovk_."));
    }
  // Review 3, S2: an account with no password hash cannot set its first
  // password here. There is nothing to prove against, so the first password
  // comes from password reset (which proves mailbox control) or an admin.
  let Some(stored) = user.password_hash.clone()
  else
    {
    return Err(forbidden("forbidden", "The account has no password. Set the first one with auth.passwordReset, which proves control of the mailbox, or ask an admin to set one."));
    };
  // SPEC §9.2: a correct inline `current_password` is the proof of a recent
  // credential check. Without it the session's own `auth_time` must be
  // within the window; a too-old or pre-feature session answers
  // 403 `reauth_required` and the client calls `auth.reauth` first.
  let current = match map.get("current_password")
    {
    Some(Value::String(text)) => Some(text.clone()),
    _ => None,
    };
  let Some(current) = current
  else
    {
    require_recent(caller).map_err(|err| decide_problem(err, "me.password.set"))?;
    return me_password_change(ctx, caller, &user, new_password).await;
    };
  // SPEC §9.2: the inline `current_password` is a login, not a bare verify.
  // It goes through the same throttle as `auth.login`, for (account,
  // source): a throttled account answers 429 even for the right password, a
  // wrong password counts against the throttle, answers 401
  // `invalid_credentials`, and logs one WARN. An account with TOTP must
  // also send a valid code (`inline_totp_check`).
  ctx.services.auth.login_throttle_check(&user.username, ctx.ip).map_err(login_problem)?;
  let hasher = ctx.services.auth.hasher().clone();
  let verdict = ctx.services.auth.hasher().run(move || hasher.verify(&current, &stored)).await.map_err(auth_problem)?;
  let verdict = verdict.map_err(auth_problem)?;
  if matches!(verdict, ovms_auth::Verdict::No)
    {
    ctx.services.auth.login_throttle_fail(&user.username, ctx.ip);
    crate::problem::note_auth_failed(false);
    return Err(unauthorized("invalid_credentials", "The username or password is wrong.", false));
    }
  // SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-5): the check inside
  // `me.password.set` replaces a `$S$` hash through the same compare-and-set
  // the sign-in paths use.
  if let ovms_auth::Verdict::Rehash(hash) = verdict
    {
    ctx.services.auth.replace_checked_hash(&user, hash).await;
    }
  inline_totp_check(ctx, &user, map).await?;
  me_password_change(ctx, caller, &user, new_password).await
  }

/// SPEC §9.2: the second factor of an inline `current_password` proof, in
/// `me.password.set` and an email change through `me.update`. An account
/// with TOTP must also send a valid code: a missing one is 401
/// `totp_required`, a wrong or replayed one 401 `totp_invalid` — the same
/// answers `auth.login` gives, through the same `totp_login_check`, behind
/// the same per-account gate. The throttle success is recorded here, once
/// the whole proof has passed, the way `auth.login` defers it while TOTP is
/// pending.
async fn inline_totp_check(ctx: &Ctx<'_>, user: &User, map: &Map<String, Value>) -> Result<(), Problem>
  {
  let totp_code = match map.get("totp")
    {
    Some(Value::String(code)) if totp_shape_ok(code) => Some(code.as_str()),
    Some(_) => return Err(validation("/totp", "The code is invalid.")),
    None => None,
    };
  let totp_on = totp_enabled(ctx, user.id).await;
  if totp_on && totp_code.is_some()
    {
    totp_gate(ctx, user)?;
    }
  let checked = ctx.services.auth.totp_login_check(user.id, totp_code).await;
  totp_lock_mail(ctx, user).await;
  checked.map_err(login_problem)?;
  if totp_on
    {
    ctx.services.auth.note_login_success(&user.username, ctx.ip);
    }
  else
    {
    ctx.services.auth.login_throttle_success(&user.username, ctx.ip);
    }
  Ok(())
  }

/// The password is proven; apply it. SPEC §9.2, §30 D16: a cookie session
/// keeps its row, other sessions and refresh families are revoked, and a
/// JWT caller — whose family just died — gets a fresh token pair (`200`),
/// the way the contract's `me.password.set` describes; a cookie caller
/// gets `204`.
async fn me_password_change(ctx: &Ctx<'_>, caller: &Caller, user: &User, new_password: &str) -> Result<Answer, Problem>
  {
  let keep = if caller.credential_id.starts_with("session:")
    {
    ctx.cookie
    }
  else
    {
    None
    };
  let floor = caller.issued_at.unwrap_or(unix_ms() / 1000);
  ctx.services.auth.set_password(user, new_password, keep, floor).await.map_err(auth_problem)?;
  // SPEC §9.2: a password change revokes the v1 sessions too. The v1 cookie
  // map lives in the HTTP layer, so the drop happens here; the legacy
  // tokens died in `set_password`.
  ctx.services.v1_sessions.drop_user(&user.username, |vehicle, peer| ctx.services.kernel.remove_peer(&user.username, vehicle, peer));
  if keep.is_some()
    {
    return Ok(no_content());
    }
  Ok(ok(token_pair(ctx, user).await?))
  }

/// SPEC §9.2: the TOTP status. Never carries the secret.
async fn me_totp_get(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  let status = ctx.services.auth.totp_status(user.id).await.map_err(auth_problem)?;
  Ok(ok(json!(
    {
    "enabled": status.enabled,
    "recovery_codes_remaining": status.recovery_codes_remaining,
    "enabled_at": status.enabled_at.map(rfc3339),
    })))
  }

/// SPEC §9.2: start enrolment. The pending secret is shown once; TOTP is
/// active only after `me.totp.confirm`. A recent re-authentication is
/// needed first (SPEC §9.2): a stolen session must not plant a second
/// factor. Rate limited per account.
async fn me_totp_setup(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  require_recent(caller).map_err(|err| decide_problem(err, "me.totp.setup"))?;
  let user = self_user(ctx, caller).await?;
  // SPEC §14 (d58aa14): setup carries no code, so it does not spend the
  // TOTP budget; only the confirm that checks a code does.
  let out = ctx.services.auth.totp_setup(user.id, &user.username, &ctx.snap.public_name).await.map_err(auth_problem)?;
  Ok(created("/api/v2/me/totp".to_string(), json!(
    {
    "secret": out.secret.expose(),
    "otpauth_uri": out.otpauth_uri,
    "algorithm": "SHA1",
    "digits": ovms_auth::TOTP_DIGITS,
    "period": ovms_auth::TOTP_STEP,
    })))
  }

/// SPEC §9.2: confirm enrolment with one code; the eight recovery codes are
/// shown only this once. A recent re-authentication is needed first, like
/// `me.totp.setup`. Rate limited per account.
async fn me_totp_confirm(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  require_recent(caller).map_err(|err| decide_problem(err, "me.totp.confirm"))?;
  let user = self_user(ctx, caller).await?;
  totp_gate(ctx, &user)?;
  let code = totp_code_param(body)?;
  let codes = ctx.services.auth.totp_confirm(user.id, code).await.map_err(auth_problem)?;
  Ok(ok(json!({ "recovery_codes": codes })))
  }

/// SPEC §9.2: disable TOTP. The body carries a current TOTP or recovery
/// code, so a stolen access token alone cannot remove the second factor.
/// Rate limited per account.
async fn me_totp_disable(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  totp_gate(ctx, &user)?;
  let code = totp_code_param(body)?;
  ctx.services.auth.totp_disable(user.id, code).await.map_err(auth_problem)?;
  Ok(no_content())
  }

/// SPEC §14: the TOTP gate, five attempts per minute per account. The key is
/// the lower-cased canonical account name.
fn totp_gate(ctx: &Ctx<'_>, user: &User) -> Result<(), Problem>
  {
  if let Err(retry) = ctx.services.totp_gate.check(&user.username.to_ascii_lowercase(), ctx.snap.totp_per_minute)
    {
    return Err(too_many("rate_limited", "Too many TOTP requests.", retry));
    }
  Ok(())
  }

/// The `code` member of a `TotpCodeRequest` body, shape-checked.
fn totp_code_param(body: &Value) -> Result<&str, Problem>
  {
  let map = object(body, &["code"])?;
  let code = req_string(map, "code")?;
  if !totp_shape_ok(code)
    {
    return Err(validation("/code", "The code is invalid."));
    }
  Ok(code)
  }

/// The `LoginRequest.totp` and `TotpCodeRequest.code` pattern: six digits,
/// or 8 to 32 letters, digits, and dashes (a recovery code).
fn totp_shape_ok(code: &str) -> bool
  {
  (code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()))
    || ((8..=32).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
  }

/// SPEC §9.2: `auth.passkey.options` — start a WebAuthn ceremony. Disabled
/// without `http.public_url` (404 `feature_disabled`, SPEC §9.1). The
/// `register` purpose needs a signed-in user; `authenticate` needs none,
/// because credentials are discoverable.
async fn auth_passkey_options(ctx: &Ctx<'_>, principal: Option<&Caller>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  // Review S4: the unauthenticated ceremony start is budgeted per source
  // address, so a flood cannot evict other callers' challenges. The budget
  // follows the per-address login limit; SPEC §14 names none for this start.
  if let Err(retry) = ctx.services.ceremony_gate.check(&ip_key(ctx.ip), ctx.snap.ceremony_per_minute)
    {
    return Err(too_many("rate_limited", "Too many ceremony requests.", retry));
    }
  let map = object(body, &["purpose", "username"])?;
  let purpose = req_string(map, "purpose")?;
  // Review S3 / SPEC §9.2: `username` is accepted and ignored. The
  // authenticate ceremony is always discoverable, so the answer is the same
  // shape for every name and reveals nothing about accounts. A malformed
  // name is not even refused: a refusal for one name and not another would
  // itself be a difference.
  let (challenge_id, options) = match purpose
    {
    "authenticate" => ctx.services.auth.passkey_begin_authenticate(None).await.map_err(auth_problem)?,
    "register" =>
      {
      let caller = need(principal)?;
      let user = self_user(ctx, caller).await?;
      ctx.services.auth.passkey_begin_register(&user).await.map_err(auth_problem)?
      }
    _ => return Err(validation("/purpose", "The purpose is invalid.")),
    };
  Ok(ok(json!({ "challenge_id": challenge_id, "options": options })))
  }

/// SPEC §9.2: `auth.passkey.verify` — sign in with a passkey. The session
/// and token shapes are exactly `auth.login`'s; a passkey is a complete
/// factor, so there is no TOTP step. A failed assertion is 401
/// `passkey_invalid` with the plain challenge.
async fn auth_passkey_verify(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["challenge_id", "credential", "session"])?;
  let challenge_id = req_string(map, "challenge_id")?;
  let credential = map
    .get("credential")
    .filter(|value| value.is_object())
    .ok_or_else(|| validation("/credential", "Expected the PublicKeyCredential JSON."))?;
  let session = opt_bool(map, "session")?.unwrap_or(false);
  let user = ctx
    .services
    .auth
    .passkey_finish_authenticate(challenge_id, credential)
    .await
    .map_err(|err| match err
      {
      AuthError::PasskeyInvalid =>
        {
        crate::problem::note_auth_failed(false);
        unauthorized("passkey_invalid", "The passkey assertion is not valid.", false)
        }
      other => login_problem(other),
      })?;
  if ctx.snap.email_verification_required && user.email.as_ref().is_some_and(|email| !email.is_empty() && !user.email_verified)
    {
    return Err(forbidden("email_not_verified", "The email address is not verified."));
    }
  // SPEC §9.2 (decision 19 G5): a passkey sign-in sets last_login_at too.
  ctx.services.kernel.registry().note_login(&user.username);
  if session
    {
    let secret = ctx.services.auth.open_session(&user, ctx.ip, &stored_agent(ctx.user_agent)).await.map_err(auth_problem)?;
    let mut answer = ok(json!(
      {
      "username": user.username,
      "expires_at": rfc3339(unix_ms() + SLIDING.as_millis() as i64),
      }));
    answer.cookie = Some(SessionCookie::Set(set_cookie(secret.expose(), ctx.secure)));
    return Ok(answer);
    }
  Ok(ok(token_pair(ctx, &user).await?))
  }

/// A stored passkey as the contract's `Passkey` schema exposes it. The
/// public key and the WebAuthn user handle never leave the server.
fn passkey_json(row: &PasskeyView) -> Value
  {
  json!(
    {
    "id": row.id,
    "name": row.name,
    "created_at": rfc3339(row.created_at),
    "last_used_at": row.last_used_at.map(rfc3339),
    })
  }

/// SPEC §9.2: `me.passkeys.list` — the caller's passkeys, paged like the
/// other lists.
async fn me_passkeys_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  if !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  let user = self_user(ctx, caller).await?;
  let rows = ctx.services.auth.passkey_list(user.id).await.map_err(auth_problem)?;
  let listed = rows
    .into_iter()
    .map(|row| (row.id.clone(), passkey_json(&row)))
    .collect();
  page(ctx, listed, params)
  }

/// SPEC §9.2: `me.passkeys.create` — complete a registration ceremony
/// started with `auth.passkey.options`. A failed attestation is 400
/// `passkey_invalid`. API keys are refused by `decide` (403 `forbidden`).
async fn me_passkeys_create(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  // SPEC §9.2: enrolling a credential needs a recent re-authentication; a
  // stolen session must not plant a passkey, which survives a password
  // change and a session wipe.
  require_recent(caller).map_err(|err| decide_problem(err, "me.passkeys.create"))?;
  if !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["challenge_id", "name", "credential"])?;
  let challenge_id = req_string(map, "challenge_id")?;
  let name = opt_string(map, "name")?.unwrap_or("Passkey");
  if name.chars().count() > 64
    {
    return Err(validation("/name", "The name is too long."));
    }
  let credential = map
    .get("credential")
    .filter(|value| value.is_object())
    .ok_or_else(|| validation("/credential", "Expected the PublicKeyCredential JSON."))?;
  let user = self_user(ctx, caller).await?;
  let row = ctx
    .services
    .auth
    .passkey_finish_register(&user, challenge_id, credential, name)
    .await
    .map_err(|err| match err
      {
      AuthError::PasskeyInvalid => passkey_invalid(),
      other => auth_problem(other),
      })?;
  Ok(created(format!("/api/v2/me/passkeys/{}", row.id), passkey_json(&row)))
  }

/// SPEC §9.2: `me.passkeys.delete` — remove one passkey. The account's only
/// credential is refused with 409 `last_credential`. API keys are refused
/// by `decide` (403 `forbidden`).
async fn me_passkeys_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  // SPEC §9.2: removing a credential needs a recent re-authentication.
  require_recent(caller).map_err(|err| decide_problem(err, "me.passkeys.delete"))?;
  if !ctx.services.auth.passkeys_enabled()
    {
    return Err(feature_disabled());
    }
  let user = self_user(ctx, caller).await?;
  let id = param(params, "passkey_id")?;
  ctx.services.auth.passkey_delete(user.id, id).await.map_err(|err| match err
    {
    AuthError::PasskeyNotFound => not_found("That passkey does not exist."),
    AuthError::PasskeyLastCredential => conflict("last_credential", "The passkey is the account's only credential."),
    other => auth_problem(other),
    })?;
  Ok(no_content())
  }

  /// SPEC §9.2: `auth.oidc.start` — redirect the browser to the provider
  /// with the code flow, PKCE (S256), `state`, and `nonce`. Disabled
  /// without `http.public_url` (404 `feature_disabled`, SPEC §9.1); an
  /// unknown provider is 404.
  async fn auth_oidc_start(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
    {
    if !ctx.services.auth.oidc_enabled()
      {
      return Err(feature_disabled());
      }
    let provider = param(params, "provider")?;
    let return_to = params.get("return_to").and_then(Value::as_str).unwrap_or("/");
    if !return_to_ok(return_to)
      {
      return Err(validation("/return_to", "The return path must be relative and start with a single `/`."));
      }
    // Review S4: the same per-address budget as `auth.passkey.options`. The
    // check runs after the validation, so a bad `return_to` is not a spent
    // attempt.
    if let Err(retry) = ctx.services.ceremony_gate.check(&ip_key(ctx.ip), ctx.snap.ceremony_per_minute)
      {
      return Err(too_many("rate_limited", "Too many ceremony requests.", retry));
      }
    let out = ctx.services.auth.oidc_start(provider, return_to).await.map_err(oidc_problem)?;
    let mut answer = Answer
      {
      status: 302,
      body: Value::Null,
      location: Some(out.authorize_url),
      cookie: None,
      };
    answer.cookie = Some(SessionCookie::Set(state_cookie(&out.state, ctx.secure)));
    Ok(answer)
    }

  /// SPEC §9.2: `auth.oidc.callback` — the provider's redirect. The `state`
  /// is checked against the cookie bound at start, the code is exchanged
  /// with the PKCE verifier, and the ID token is verified against the
  /// issuer's JWKS. The identity then resolves: an existing subject signs
  /// in; a provider-verified email links to a matching account; otherwise
  /// an open registration creates one. Success sets the session cookie and
  /// redirects to `return_to`. A failed sign-in redirects too, with an
  /// `oidc_error` query parameter (SPEC §25 item 19).
  async fn auth_oidc_callback(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
    {
    if !ctx.services.auth.oidc_enabled()
      {
      return Err(feature_disabled());
      }
    // Transport-level refusals keep their problem document: a request
    // without the parameters of a sign-in attempt is no page navigation
    // the UI can land (the non-form POST is refused 415 in the router).
    let provider = param(params, "provider")?;
    let state = param(params, "state")?;
    let code = params.get("code").and_then(Value::as_str);
    let error = params.get("error").and_then(Value::as_str);
    // The provider's `error_description` is never shown and never logged at
    // `info` (the contract); it goes to `debug`, escaped.
    if let Some(description) = params.get("error_description").and_then(Value::as_str)
      {
      tracing::debug!(target: "http", "oidc: provider error for {}: {} — {}", escape_peer_text(provider), escape_peer_text(error.unwrap_or("-")), escape_peer_text(description));
      }
    // Every failure past here is a failed sign-in reached as a page
    // navigation (the GET redirect and Apple's form POST alike), so it
    // answers the contract's 302 with `?oidc_error=<code>`, never a raw
    // problem document.
    let profile = match ctx.services.auth.oidc_complete(provider, ctx.oidc_state, state, code, error).await
      {
      Ok(profile) => profile,
      Err(err) =>
        {
        // The state's `return_to` is spent with the ceremony — `take` is
        // single-use, and a failed take leaves nothing — so the redirect
        // falls back to `/`.
        return Ok(oidc_failure_redirect(ctx, "/", oidc_problem(err)));
        }
      };
    let user = match oidc_signin_user(ctx, &profile).await
      {
      Ok(user) => user,
      Err(problem) => return Ok(oidc_failure_redirect(ctx, &profile.return_to, problem)),
      };
    // The same sign-in gate as `auth.login` and `auth.passkey.verify`
    // (SPEC §9.1): an account whose address is not verified cannot sign in
    // while verification is required.
    if ctx.snap.email_verification_required && user.email.as_ref().is_some_and(|email| !email.is_empty() && !user.email_verified)
      {
      return Ok(oidc_failure_redirect(ctx, &profile.return_to, forbidden("email_not_verified", "The email address is not verified.")));
      }
    // SPEC §9.2 (decision 19 G5): an OIDC sign-in sets last_login_at too.
    ctx.services.kernel.registry().note_login(&user.username);
    let secret = match ctx.services.auth.open_session(&user, ctx.ip, &stored_agent(ctx.user_agent)).await
      {
      Ok(secret) => secret,
      Err(err) => return Ok(oidc_failure_redirect(ctx, &profile.return_to, auth_problem(err))),
      };
    // SPEC §15: the return lands under `ui_path`, like every link the
    // server builds to a UI page.
    let mut answer = Answer
      {
      status: 302,
      body: Value::Null,
      location: Some(crate::ui::link(&ctx.snap.ui_path, &profile.return_to)),
      cookie: None,
      };
    // The session cookie and the cleared state cookie ride together: the
    // ceremony is spent, so the browser must drop the state cookie.
    answer.cookie = Some(SessionCookie::Set(format!("{}, {}", clear_state_cookie(ctx.secure), set_cookie(secret.expose(), ctx.secure))));
    Ok(answer)
    }

  /// Map an OIDC auth error to the problem code the failed callback
  /// carries in its `oidc_error` redirect parameter (SPEC §25 item 19): an
  /// unknown provider is `not_found`, a failed callback is `oidc_failed`,
  /// and an unreachable provider is `unavailable`.
  fn oidc_problem(err: AuthError) -> Problem
    {
    match err
      {
      AuthError::OidcNotFound => not_found("No such OIDC provider."),
      AuthError::OidcFailed => oidc_failed("The OIDC sign-in failed; start it again."),
      AuthError::Unavailable => unavailable("The identity provider is not reachable right now."),
      other => auth_problem(other),
      }
    }

  /// The contract's failed-callback answer (SPEC §25 item 19): a `302` to
  /// `return_to` — or `/` where the sign-in died before the profile was
  /// resolved, because the state's `return_to` is spent with the ceremony —
  /// carrying `?oidc_error=<problem code>`. The web UI maps the code to a
  /// friendly message and strips the parameter, so the browser lands on a
  /// page of the app, never on a raw problem document. No session is set,
  /// and the state cookie is cleared: the ceremony is spent either way.
  fn oidc_failure_redirect(ctx: &Ctx<'_>, return_to: &str, problem: Problem) -> Answer
    {
    let base = crate::ui::link(&ctx.snap.ui_path, return_to);
    // A `return_to` may carry its own query (it is any relative path), so
    // the parameter joins with the right separator.
    let joiner = if base.contains('?')
      {
      "&"
      }
    else
      {
      "?"
      };
    Answer
      {
      status: 302,
      body: Value::Null,
      location: Some(format!("{base}{joiner}oidc_error={}", problem.code)),
      cookie: Some(SessionCookie::Set(clear_state_cookie(ctx.secure))),
      }
    }

/// `auth.app.authorize` (SPEC §33.3): the cookie session approves or
/// refuses the app sign-in and answers the address the browser goes to.
/// Without a credential it can only refuse: Cancel on the sign-in form.
async fn auth_app_authorize(ctx: &Ctx<'_>, caller: Option<&Caller>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.services.auth.app_sign_in_enabled()
    {
    return Err(feature_disabled());
    }
  // SPEC §33.3: the cookie session only. A bearer JWT is `403`, as for
  // `support.*`. An API key is already refused by the interactive-only list.
  if caller.is_some_and(|caller| !caller.credential_id.starts_with("session:"))
    {
    return Err(forbidden("forbidden", "The credential cannot call this operation."));
    }
  let map = object(body, &["redirect", "state", "code_challenge", "approve"])?;
  let redirect = req_string(map, "redirect")?;
  if redirect.len() > 2048
    {
    return Err(validation("/redirect", "The redirect address is too long."));
    }
  // SPEC §33.3: a redirect that is not exactly an entry is refused; the
  // server never redirects to it.
  if !ctx.services.auth.app_redirect_allowed(redirect)
    {
    return Err(app_redirect_invalid());
    }
  let state = req_string(map, "state")?;
  let state_len = state.chars().count();
  if !(1..=512).contains(&state_len)
    {
    return Err(validation("/state", "The state must be 1 to 512 characters."));
    }
  let challenge = req_string(map, "code_challenge")?;
  if !challenge_ok(challenge)
    {
    return Err(validation("/code_challenge", "The code challenge must be 43 base64url characters."));
    }
  let approve = match map.get("approve")
    {
    Some(Value::Bool(value)) => *value,
    Some(_) => return Err(validation("/approve", "Expected a boolean.")),
    None => return Err(validation("/approve", "Required.")),
    };
  if !approve
    {
    return Ok(ok(json!(
      {
      "redirect_to": app_redirect_to(redirect, &[("error", "access_denied"), ("state", state)]),
      })));
    }
  let (Some(caller), Some(cookie)) = (caller, ctx.cookie)
  else
    {
    return Err(unauthorized("unauthenticated", "Sign in is required.", false));
    };
  let user = load_user(ctx, username_of(caller)?).await?;
  let code = ctx.services.auth.issue_app_code(user.id, challenge, app_hash(cookie), caller.auth_time);
  Ok(ok(json!(
    {
    "redirect_to": app_redirect_to(redirect, &[("code", &code), ("state", state)]),
    })))
  }

/// `auth.app.token` (SPEC §33.3): the one-time code and the PKCE verifier
/// become a token pair. Every failure is `app_code_invalid`. The call
/// counts in the per-address login limit. The code and the verifier are
/// never logged.
async fn auth_app_token(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if !ctx.services.auth.app_sign_in_enabled()
    {
    return Err(feature_disabled());
    }
  ctx.services.auth.login_ip_charge(ctx.ip).map_err(login_problem)?;
  // SPEC §33.3: every failure of this operation is `app_code_invalid`.
  let Ok(map) = object(body, &["code", "code_verifier"])
  else
    {
    return Err(app_code_invalid());
    };
  let Ok(code) = req_string(map, "code")
  else
    {
    return Err(app_code_invalid());
    };
  let Ok(verifier) = req_string(map, "code_verifier")
  else
    {
    return Err(app_code_invalid());
    };
  if code.len() > 128
    {
    return Err(app_code_invalid());
    }
  let (user, auth_time) = ctx.services.auth.redeem_app_code(code, verifier).await.map_err(|_| app_code_invalid())?;
  ctx.services.kernel.registry().note_login(&user.username);
  Ok(ok(token_pair_at(ctx, &user, auth_time).await?))
  }

/// `<redirect>?code=…&state=…` or the deny form, with `&` when `redirect`
/// already has a query (SPEC §33.3). `code` and `state` are percent-encoded.
/// The custom scheme `com.openvehicles.ovmsx:/sign-in` has no host.
fn app_redirect_to(redirect: &str, pairs: &[(&str, &str)]) -> String
  {
  let mut out = redirect.to_string();
  out.push(if redirect.contains('?') { '&' } else { '?' });
  for (index, (name, value)) in pairs.iter().enumerate()
    {
    if index > 0
      {
      out.push('&');
      }
    out.push_str(name);
    out.push('=');
    out.push_str(&percent_encode_query(value));
    }
  out
  }

/// RFC 3986 percent-encoding of a query value: unreserved characters stay,
/// everything else is `%HH`. Space is `%20`, never `+`.
fn percent_encode_query(value: &str) -> String
  {
  percent_encoding::utf8_percent_encode(value, APP_QUERY_ENCODE).to_string()
  }

/// The encode set of a query value (SPEC §33.3): RFC 3986 unreserved
/// characters are left as they are.
const APP_QUERY_ENCODE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

  /// The contract's `return_to` rule: a relative path that starts with `/`
  /// and not `//`. Backslashes and control characters are refused too —
  /// some browsers fold `\` into `/`, which would turn the path
  /// protocol-relative.
  /// 2048 characters is the cap. A longer value is refused rather than
  /// stored in the state cookie.
  fn return_to_ok(value: &str) -> bool
    {
    value.len() <= 2048 && value.starts_with('/') && !value.starts_with("//") && !value.contains('\\') && value.chars().all(|c| !c.is_control() && !c.is_whitespace())
    }

  /// Resolve the verified profile against the accounts (SPEC §9.2): an
  /// existing subject signs its account in; a provider-verified email links
  /// a new identity to a matching account; otherwise an open registration
  /// creates one. Only the subject identifier is stored.
  async fn oidc_signin_user(ctx: &Ctx<'_>, profile: &OidcProfile) -> Result<User, Problem>
    {
    // 1. The subject already has an identity: that account signs in.
    match ctx.services.store.get_identity(&profile.provider, &profile.subject).await
      {
      Ok(identity) =>
        {
        let user = ctx.services.store.get_user(identity.user_id).await.map_err(store_problem)?;
        if user.disabled
          {
          return Err(forbidden("account_disabled", "The account is disabled."));
          }
        return Ok(user);
        }
      Err(StoreError::NotFound) => (),
      Err(err) => return Err(store_problem(err)),
      }
    // 2. A provider-verified email links the identity to a matching account.
    if profile.email_verified
      && let Some(email) = profile.email.as_deref()
      {
      match ctx.services.store.get_user_by_email(email).await
        {
        Ok(user) =>
          {
          if user.disabled
            {
            return Err(forbidden("account_disabled", "The account is disabled."));
            }
          // Review S1 / SPEC §9.2 (SB-6): a provider-verified email links
          // only to an account whose own address was proven — a
          // verification or reset mail completed, or an admin set it. A
          // merely self-claimed address (verified only because
          // `email_verification = off` marks it so) is refused outright —
          // nothing is linked and no account is created from the provider
          // profile, which would hand the attacker the account they
          // pre-registered.
          if !user.email_proven
            {
            return Err(forbidden("email_not_verified", "The email address is not verified."));
            }
          link_oidc_identity(ctx, user.id, profile).await?;
          return Ok(user);
          }
        Err(StoreError::NotFound) => (),
        Err(err) => return Err(store_problem(err)),
        }
      }
    // 3. A first sign-in creates an account when registration is open.
    if !ctx.snap.registration
      {
      return Err(forbidden("registration_closed", "Registration is closed."));
      }
    // An unverified (or missing) address is never trusted: it can neither
    // create nor link an account (SPEC §9.2).
    let email = match profile.email.clone().filter(|_| profile.email_verified)
      {
      Some(email) => email,
      None => return Err(oidc_failed("The provider did not return a verified email address, so no account can be created.")),
      };
    let username = oidc_username(ctx, &profile.provider, &profile.subject, &email).await?;
    // SPEC §9.1: a first OIDC sign-in needs no CAPTCHA, but it is checked
    // against StopForumSpam exactly as auth.register is. A hit refuses the
    // sign-in before any account is created.
    if let Err(verdict) = ctx.services.auth.registration_allowed(ctx.ip, &email, &username).await
      {
      if let ovms_auth::SpamVerdict::Refused { field, confidence } = verdict
        {
        tracing::info!(target: "auth", "registration refused by stopforumspam: {field} confidence {confidence:.0} for {}", ovms_auth::mask_email(&email));
        }
      return Err(forbidden("registration_refused", "The registration was refused."));
      }
    let user = ctx
      .services
      .kernel
      .registry()
      .create_user(&NewUser
        {
        username,
        email: Some(email),
        // The provider vouched for the address; the account starts verified.
        email_verified: true,
        password_hash: None,
        must_change_password: false,
        disabled: false,
        is_admin: false,
        // Review S2 / SPEC §9.1: an OIDC first sign-in is the other path the
        // 7-day purge covers. The account starts verified, so the purge only
        // reaches it if verification is later required and the address is
        // not.
        self_registered: true,
        // SPEC §9.1: the source address of the callback, after trusted-proxy
        // processing. A first OIDC sign-in needs no CAPTCHA.
        registration_address: Some(ctx.ip.to_string()),
        created_at: unix_ms(),
        })
      .await
      .map_err(core_problem)?;
    // SPEC §9.1/§9.2 (SB-6): the provider verified this address, which
    // proves it as a verification mail would, so a later subject with the
    // same verified address may link to this account.
    let user = save_user(ctx, user.id, &UserUpdate
      {
      email: user.email.clone(),
      email_verified: user.email_verified,
      email_proven: Some(true),
      password_hash: user.password_hash.clone(),
      must_change_password: user.must_change_password,
      disabled: user.disabled,
      is_admin: user.is_admin,
      updated_at: unix_ms(),
      last_login_at: user.last_login_at,
      })
      .await?;
    link_oidc_identity(ctx, user.id, profile).await?;
    Ok(user)
    }

  /// Link the provider's subject to the account. A concurrent sign-in that
  /// linked the same subject first wins the store race; the identity stands
  /// and this account simply signs in without it.
  async fn link_oidc_identity(ctx: &Ctx<'_>, user_id: i64, profile: &OidcProfile) -> Result<(), Problem>
    {
    match ctx.services.store.create_identity(&NewIdentity
      {
      user_id,
      provider: profile.provider.clone(),
      subject: profile.subject.clone(),
      created_at: unix_ms(),
      })
      .await
      {
      Ok(_) => Ok(()),
      Err(StoreError::Conflict) => Ok(()),
      Err(err) => Err(store_problem(err)),
      }
    }

  /// The username alphabet (SPEC §9.1): ASCII alphanumerics, `.`, `_`, and
  /// `-` stand; every other character becomes `-`, and the result is cut to
  /// the 60-character cap (`USERNAME_MAX_LENGTH`; the store refuses longer
  /// names, so 64 would create a name no account can carry).
  fn oidc_username_sanitize(value: &str) -> String
    {
    const USERNAME_MAX_LENGTH: usize = 60;
    value.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '-' }).take(USERNAME_MAX_LENGTH).collect()
    }

  /// The derived username (SPEC §9.2): the suggested name is the lower-cased
  /// local part of the profile's verified email, sanitized to the username
  /// alphabet and truncated to the 60-character cap. A local part that
  /// sanitizes below three characters — or to a reserved name (`+`, `.`,
  /// `..`; unreachable after sanitize, asserted anyway) — falls back to
  /// `<provider>-<subject>`, sanitized the same way. Collisions get a
  /// `-2`…`-9` suffix while the name is taken (the demo owner counts as
  /// taken); the base is cut so the suffixed name stays within the cap, too.
  /// Ten attempts, then 503.
  async fn oidc_username(ctx: &Ctx<'_>, provider: &str, subject: &str, email: &str) -> Result<String, Problem>
    {
    let suggested = oidc_username_sanitize(&email.split('@').next().unwrap_or_default().to_ascii_lowercase());
    let base = if suggested.chars().count() >= 3 && !matches!(suggested.as_str(), "+" | "." | "..")
      {
      suggested
      }
    else
      {
      oidc_username_sanitize(&format!("{provider}-{subject}"))
      };
    for attempt in 0..10
      {
      let candidate = if attempt == 0
        {
        base.clone()
        }
      else
        {
        let suffix = format!("-{}", attempt + 1);
        let keep = 60 - suffix.len();
        format!("{}{suffix}", base.chars().take(keep).collect::<String>())
        };
      if candidate == ctx.snap.demo_owner
        {
        continue;
        }
      match ctx.services.store.get_user_by_username(&candidate).await
        {
        Err(StoreError::NotFound) => return Ok(candidate),
        Ok(_) => continue,
        Err(err) => return Err(store_problem(err)),
        }
      }
    Err(unavailable("The server cannot derive a username right now."))
    }

  /// One linked identity as the contract's `Identity` schema exposes it.
  /// The store's row id is the identity id (migration 0001:
  /// `user_identities.id` is an integer key; the contract's `id` is a
  /// string).
  fn identity_json(row: &Identity) -> Value
    {
    json!(
      {
      "id": row.id.to_string(),
      "provider": row.provider,
      "subject": row.subject,
      "created_at": rfc3339(row.created_at),
      })
    }

  /// SPEC §9.2: `me.identities.list` — the caller's linked OIDC identities,
  /// paged like the other lists. Only the provider and the subject are
  /// shown; the subject identifier is all that is stored.
  async fn me_identities_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
    {
    let user = self_user(ctx, caller).await?;
    let rows = ctx.services.store.list_identities(user.id).await.map_err(store_problem)?;
    let listed = rows.into_iter().map(|row| (row.id.to_string(), identity_json(&row))).collect();
    page(ctx, listed, params)
    }

  /// SPEC §9.2: `me.identities.delete` — unlink one identity. The account's
  /// only credential is refused with 409 `last_credential`. API keys are
  /// refused by `decide` (403 `forbidden`).
  async fn me_identities_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
    {
    // SPEC §9.2: unlinking a credential needs a recent re-authentication.
    require_recent(caller).map_err(|err| decide_problem(err, "me.identities.delete"))?;
    let user = self_user(ctx, caller).await?;
    let id = param(params, "identity_id")?;
    let Ok(id) = id.parse::<i64>() else
      {
      return Err(validation("/identity_id", "The identity id is not valid."));
      };
    let identity = match ctx.services.store.get_identity_by_id(id).await
      {
      Ok(identity) => identity,
      Err(StoreError::NotFound) => return Err(not_found("That identity does not exist.")),
      Err(err) => return Err(store_problem(err)),
      };
    // Another account's identity is not found, not refused: no existence leak.
    if identity.user_id != user.id
      {
      return Err(not_found("That identity does not exist."));
      }
    // The contract: refusing the account's only credential. The credentials
    // are the password, the passkeys, and the linked identities; TOTP is a
    // second factor, never a credential on its own.
    let passkeys = ctx.services.store.list_passkeys(user.id).await.map_err(store_problem)?;
    let identities = ctx.services.store.list_identities(user.id).await.map_err(store_problem)?;
    if user.password_hash.is_none() && passkeys.is_empty() && identities.len() <= 1
      {
      return Err(conflict("last_credential", "The identity is the account's only credential."));
      }
    ctx.services.store.delete_identity(id).await.map_err(store_problem)?;
    Ok(no_content())
    }

/// `me.keys.list`: the account's API keys, paged.
async fn me_keys_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  keys_page(ctx, &user, params).await
  }

/// `me.keys.create`: mint an API key after a recent re-authentication
/// (SPEC §9.2).
async fn me_keys_create(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  // SPEC §9.2: minting a key needs a recent re-authentication.
  require_recent(caller).map_err(|err| decide_problem(err, "me.keys.create"))?;
  let map = object(body, &["name", "permissions"])?;
  let name = req_string(map, "name")?;
  if name.chars().count() > 64
    {
    return Err(validation("/name", "The name is too long."));
    }
  let permissions = string_array(map, "permissions")?;
  if !permissions_ok(&permissions)
    {
    return Err(validation("/permissions", "Permissions must be a non-empty list of known values."));
    }
  if permissions.iter().any(|item| item == "admin" || item == "push") && !is_admin(ctx, caller)
    {
    return Err(forbidden("forbidden", "Only an administrator can grant admin or push."));
    }
  let user = self_user(ctx, caller).await?;
  // SPEC §14 (owner 2026-12-19): modern keys and legacy v1 tokens count
  // together. `0` is no limit. The value is read per request, so a reload
  // applies at once.
  key_limit(ctx, user.id).await?;
  let (id, secret) = ctx.services.auth.create_api_key(user.id, name, &permissions).await.map_err(auth_problem)?;
  let body = json!(
    {
    "id": id,
    "name": name,
    "permissions": permissions,
    "format": "modern",
    "created_at": rfc3339(unix_ms()),
    "last_used_at": Value::Null,
    "username": user.username,
    "key": secret.expose(),
    });
  Ok(created(format!("/api/v2/me/keys/{id}"), body))
  }

/// SPEC §14 (owner 2026-12-19): at or above `limits.api_keys_per_user` the
/// user cannot create another key. `0` is no limit. The count is the user's
/// modern keys and legacy v1 tokens together.
async fn key_limit(ctx: &Ctx<'_>, user_id: i64) -> Result<(), Problem>
  {
  let limit = ctx.snap.api_keys_per_user;
  if limit == 0
    {
    return Ok(());
    }
  let held = ctx.services.store.count_api_keys(user_id).await.map_err(store_problem)?;
  if held >= limit as i64
    {
    return Err(conflict("limit_reached", "Too many API keys. Delete unused keys first."));
    }
  Ok(())
  }

/// `me.keys.delete`: revoke one of the account's API keys.
async fn me_keys_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  delete_key(ctx, &user, param(params, "key_id")?).await
  }

/// `me.sessions.list`: the account's active sign-in sessions, newest first.
async fn me_sessions_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  let rows = ctx.services.store.list_sessions_for_user(user.id).await.map_err(store_problem)?;
  let listed = sessions_rows(Some(caller), rows, false);
  page(ctx, listed, params)
  }

/// SPEC §9.2 (decision 20): rows ordered by `last_used_at`, newest first,
/// ties by `created_at`, newest first. The `page` helper sorts by its key,
/// so the key encodes the order: the largest key first means the sort
/// ascending puts the newest on top. `admin` forces `current` false.
fn sessions_rows(caller: Option<&Caller>, rows: Vec<UserSession>, admin: bool) -> Vec<(String, Value)>
  {
  rows
    .into_iter()
    .map(|row|
      {
      let last = session_order_key(row.last_used_at, row.created_at);
      let body = session_json(caller, &row, admin);
      (last, body)
      })
    .collect()
  }

/// The page key of a session row: the newest `last_used_at` first, ties by
/// the newest `created_at`.
fn session_order_key(last_used_at: i64, created_at: i64) -> String
  {
  format!("{:020}.{:020}", u64::MAX - last_used_at.max(0) as u64, u64::MAX - created_at.max(0) as u64)
  }

/// SPEC §9.2: `current` is the caller's own cookie session, or the family
/// the access token's `sid` names; an API key has no current row. An admin
/// listing another user's sessions never sees a `current` row.
fn session_json(caller: Option<&Caller>, row: &UserSession, admin: bool) -> Value
  {
  let current = !admin && caller.is_some_and(|caller| if row.token
    {
    row.id.strip_prefix("t_").is_some_and(|family| caller.sid.as_deref() == Some(family))
    }
  else
    {
    caller.credential_id == row.close_key
    });
  json!(
    {
    "id": row.id,
    "kind": if row.token
      {
      "token"
      }
    else
      {
      "cookie"
      },
    "created_at": rfc3339(row.created_at),
    "last_used_at": rfc3339(row.last_used_at),
    "address": row.client_address,
    "user_agent": row.user_agent,
    "current": current,
    })
  }

/// The one session revoke both `me.sessions.delete` and
/// `user.sessions.delete` go through: the family or the cookie row goes,
/// the family's `sid` joins the revocation set, and the socket board closes
/// the session's WebSockets with 4401 (SPEC §9.2).
async fn revoke_session(ctx: &Ctx<'_>, user_id: i64, row: &UserSession) -> Result<(), Problem>
  {
  if row.token
    {
    let Some(family) = row.id.strip_prefix("t_")
    else
      {
      return Err(not_found("The session does not exist."));
      };
    ctx.services.store.delete_refresh_family(user_id, family).await.map_err(store_problem)?;
    // The family's still-valid access tokens stop working at once; the
    // `sid` leaves the revocation set when the longest access token of the
    // family can have expired (15 min), then the sweep prunes it.
    ctx.services.auth.revoke_family_access(family);
    // SPEC §33.1: `me.sessions.delete` and `user.sessions.delete` delete
    // the phone registrations of that `sid`.
    ctx.services.store.delete_push_by_sid(family).await.map_err(store_problem)?;
    }
  else
    {
    let hash = row.id.strip_prefix("c_").and_then(|hex|
      {
      if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
        return None;
        }
      (0..32).map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>()
      });
    let Some(hash) = hash
    else
      {
      return Err(not_found("The session does not exist."));
      };
    ctx.services.store.delete_session_hash(user_id, &hash).await.map_err(store_problem)?;
    // The in-memory session cache drops with the row (SPEC §9.2, E1), so a
    // deleted cookie stops answering at once.
    ctx.services.auth.forget_session(&hash);
    // The live MP and MQTT sessions that hold the cookie end at once.
    ctx.services.kernel.close_credential(&row.close_key);
    }
  // The sockets of the deleted session close with 4401 (SPEC §9.2).
  ctx.services.ws_board.session(&row.close_key);
  Ok(())
  }

/// `me.sessions.delete`: sign out one session of the account; its sockets
/// close with 4401 (SPEC §9.2).
async fn me_sessions_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  let id = param(params, "session_id")?;
  let rows = ctx.services.store.list_sessions_for_user(user.id).await.map_err(store_problem)?;
  // Another user's id and an unknown id are the same answer (SPEC §9.2).
  let Some(row) = rows.iter().find(|row| row.id == id)
  else
    {
    return Err(not_found("The session does not exist."));
    };
  revoke_session(ctx, user.id, row).await?;
  let mut answer = no_content();
  // SPEC §25 decision 20: the `204` clears `ovms_session` only when the
  // deleted session is the caller's own cookie session — the session the
  // request's cookie names, which for a cookie caller is also the
  // credential. Any other session, and any token or API-key caller, never
  // gets a `Set-Cookie`.
  let own_cookie = !row.token && caller.credential_id == row.close_key;
  if caller.credential_id == row.close_key || caller.sid.as_deref() == row.id.strip_prefix("t_")
    {
    // Deleting the current session is the same as `auth.logout`: the live
    // access token dies with its `jti`.
    if let Some(jti) = caller.credential_id.strip_prefix("jwt:")
      {
      ctx.services.auth.revoke_jti(jti);
      }
    }
  if own_cookie
    {
    answer.cookie = Some(SessionCookie::Clear);
    }
  Ok(answer)
  }

/// SPEC §25 decision 21: `me.sessions.deleteOthers` — revoke every session
/// of the caller except the current one. Never a `Set-Cookie`; `204` also
/// when there was nothing else. One INFO audit line names the user and the
/// number of sessions revoked.
async fn me_sessions_delete_others(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  let rows = ctx.services.store.list_sessions_for_user(user.id).await.map_err(store_problem)?;
  let mut revoked = 0_usize;
  for row in rows
    {
    let current = if row.token
      {
      row.id.strip_prefix("t_").is_some_and(|family| caller.sid.as_deref() == Some(family))
      }
    else
      {
      caller.credential_id == row.close_key
      };
    if current
      {
      continue;
      }
    revoke_session(ctx, user.id, &row).await?;
    revoked += 1;
    }
  // SPEC §33.1: every row of the user whose `sid` is not null and is not
  // the current `sid`, whether that session still exists or not.
  ctx.services.store.delete_push_sids_except(user.id, caller.sid.as_deref()).await.map_err(store_problem)?;
  tracing::info!(target: "audit", user = %user.username, "sessions revoked: {revoked} other session(s) signed out");
  Ok(no_content())
  }

/// `vehicles.list`: the caller's own vehicles, paged.
async fn vehicles_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  // SPEC §33.5: the asked metrics, one comma-separated string, read per row
  // straight from the live store.
  let metrics = metric_names_of(params, "metrics", 0, ctx.snap.list_metrics_max)?;
  let rows = ctx.services.store.list_vehicles_by_owner(user.id).await.map_err(store_problem)?;
  let mut listed = Vec::new();
  for row in rows
    {
    listed.push((row.vehicle_id.clone(), listed_vehicle(ctx, caller, &row, metrics.as_deref()).await?));
    }
  // SPEC §8.4 "Lists": a grantee's list carries the vehicles granted to them.
  for grant in ctx.services.kernel.registry().active_grants_for_grantee(user.id, unix_ms())
    {
    if let Ok(row) = vehicle_row(ctx, &grant.vehicle_key).await
      {
      listed.push((row.vehicle_id.clone(), listed_vehicle(ctx, caller, &row, metrics.as_deref()).await?));
      }
    }
  page(ctx, listed, params)
  }

/// One `vehicles.list` row: the vehicle body, plus, when the call asked for
/// metrics, the `metrics` array and the grantee's access-log view (SPEC
/// §33.5).
async fn listed_vehicle(ctx: &Ctx<'_>, caller: &Caller, row: &Vehicle, metrics: Option<&[String]>) -> Result<Value, Problem>
  {
  let mut body = render_vehicle(ctx, caller, row).await?;
  let Some(names) = metrics
    else
    {
    return Ok(body);
    };
  let owner = owner_name(ctx, row).await;
  body["metrics"] = asked_metrics(ctx, &owner, &row.vehicle_id, names);
  // SPEC §33.5: a list that carries `metrics` is a metrics read of each
  // granted vehicle in the answer, logged like `vehicle.metrics.list` is.
  // The owner's own reads and an admin's own list are not logged, as before.
  let access = reach(ctx, caller, &row.vehicle_id);
  record_view(ctx, caller, &access, "vehicles.list", &row.vehicle_id).await;
  Ok(body)
  }

/// `vehicles.create`: register a vehicle owned by the caller (SPEC §8).
async fn vehicles_create(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["id", "name", "username", "password", "phone"])?;
  let id = req_string(map, "id")?;
  if !vehicle_id_ok(id)
    {
    return Err(validation("/id", "The vehicle id is invalid."));
    }
  if id.eq_ignore_ascii_case(DEMO_VEHICLE) && !is_admin(ctx, caller)
    {
    return Err(conflict("conflict", "That vehicle id is reserved."));
    }
  let name = opt_string(map, "name")?;
  if let Some(name) = name
    && name.chars().count() > 64
    {
    return Err(validation("/name", "The name is too long."));
    }
  // SPEC §9.1: the optional `phone`, the module's SIM number. Free text of
  // digits, spaces and `+ - ( )`, at most 32 characters; empty means none.
  let phone = opt_string(map, "phone")?.unwrap_or_default();
  if !ovms_store::phone_ok(phone)
    {
    return Err(validation("/phone", "The phone must be at most 32 characters of digits, spaces and + - ( )."));
    }
  let owner_name = match opt_string(map, "username")?
    {
    Some(username) =>
      {
      if !username_ok(username)
        {
        return Err(validation("/username", "The username is invalid."));
        }
      if !is_admin(ctx, caller) && caller.principal.username().is_none_or(|name| !name.eq_ignore_ascii_case(username))
        {
        return Err(forbidden("forbidden", "Only an administrator can assign another owner."));
        }
      username.to_string()
      }
    None => username_of(caller)?.to_string(),
    };
  // SPEC §16: no vehicle other than DEMO is ever owned by the demo-car
  // owner, for admins too.
  if !id.eq_ignore_ascii_case(DEMO_VEHICLE) && !ctx.snap.demo_owner.trim().is_empty() && owner_name.eq_ignore_ascii_case(ctx.snap.demo_owner.trim())
    {
    return Err(conflict("owner_reserved", "The demo-car owner cannot own another vehicle."));
    }
  let owner = load_user(ctx, &owner_name).await?;
  if owner.disabled
    {
    return Err(forbidden("account_disabled", "The owner is disabled."));
    }
  // SPEC §9.1: the caller may choose the password; without one the server
  // generates it. Either way the answer carries it once.
  let secret = match opt_string(map, "password")?
    {
    Some(password) if ovms_auth::vehicle_password_ok(password) => ovms_auth::Secret::new(password.to_string()),
    Some(_) => return Err(validation("/password", "The password must be 1 to 255 printable ASCII characters with no spaces.")),
    None => ovms_auth::Auth::generate_vehicle_password(),
    };
  let (nonce, ciphertext) = ctx.services.auth.seal_vehicle_password(id, secret.expose()).map_err(auth_problem)?;
  let saved = ctx.services.kernel.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner.id,
    name: name.map(str::to_string),
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: phone.to_string(),
    })
    .await;
  let row = match saved
    {
    Ok(row) => row,
    Err(CoreError::Invalid(text)) if text == "vehicles_per_user" => return Err(conflict("vehicle_limit_reached", "The user has reached the vehicle limit.")),
    Err(CoreError::Store(StoreError::Conflict)) => return Err(conflict("vehicle_id_taken", "That vehicle id is already taken.")),
    Err(err) => return Err(core_problem(err)),
    };
  let body = render_vehicle(ctx, caller, &row).await?;
  let body = match body
    {
    Value::Object(mut map) =>
      {
      map.insert("vehicle_password".to_string(), Value::String(secret.expose().to_string()));
      Value::Object(map)
      }
    body => body,
    };
  Ok(created(format!("/api/v2/vehicles/{}", row.vehicle_id), body))
  }

/// `vehicle.get`: one vehicle the caller may read.
async fn vehicle_get(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.get").await?.0;
  Ok(ok(render_vehicle(ctx, caller, &row).await?))
  }

/// `vehicle.update`: merge-patch the vehicle's name, module login or flags.
async fn vehicle_update(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["name", "username", "disabled", "phone", "appearance"])?;
  if map.is_empty()
    {
    return Err(validation("", "The patch is empty."));
    }
  let cached = writable_cached(ctx, caller, param(params, "vehicle_id")?)?;
  let row = vehicle_row(ctx, &cached.vehicle_id).await?;
  if (map.contains_key("username") || map.contains_key("disabled")) && !is_admin(ctx, caller)
    {
    return Err(forbidden("forbidden", "Only an administrator can change the owner or the disabled flag."));
    }
  let name = match map.get("name")
    {
    None => row.name.clone(),
    Some(Value::Null) => None,
    Some(Value::String(name)) =>
      {
      if name.chars().count() > 64
        {
        return Err(validation("/name", "The name is too long."));
        }
      Some(name.clone())
      }
    Some(_) => return Err(validation("/name", "Expected a string or null.")),
    };
  let mut owner_id = row.owner_id;
  if let Some(username) = opt_string(map, "username")?
    {
    if !username_ok(username)
      {
      return Err(validation("/username", "The username is invalid."));
      }
    // SPEC §16: no vehicle other than DEMO is ever owned by the demo-car
    // owner, for admins too.
    if !row.vehicle_id.eq_ignore_ascii_case(DEMO_VEHICLE) && !ctx.snap.demo_owner.trim().is_empty() && username.eq_ignore_ascii_case(ctx.snap.demo_owner.trim())
      {
      return Err(conflict("owner_reserved", "The demo-car owner cannot own another vehicle."));
      }
    let owner = load_user(ctx, username).await?;
    if owner.disabled
      {
      return Err(forbidden("account_disabled", "The owner is disabled."));
      }
    if owner.id != row.owner_id
      {
      let owned = ctx.services.store.list_vehicles_by_owner(owner.id).await.map_err(store_problem)?;
      // SPEC §7.1: the owner change applies the target user's
      // `vehicles_per_user` limit only when it is above 0 (`0` = no limit,
      // the Perl default; section 25 decision 18).
      let cap = ctx.services.kernel.limits().vehicles_per_user;
      if cap > 0 && owned.len() as u64 >= cap
        {
        return Err(conflict("vehicle_limit_reached", "The user has reached the vehicle limit."));
        }
      }
    owner_id = owner.id;
    }
  let disabled = match opt_bool(map, "disabled")?
    {
    Some(value) => value,
    None => row.disabled,
    };
  // SPEC §9.1: `phone` is a merge-patch member; `""` or `null` clears it.
  let phone = match map.get("phone")
    {
    None => row.phone.clone(),
    Some(Value::Null) => String::new(),
    Some(Value::String(phone)) =>
      {
      if !ovms_store::phone_ok(phone)
        {
        return Err(validation("/phone", "The phone must be at most 32 characters of digits, spaces and + - ( )."));
        }
      phone.clone()
      }
    Some(_) => return Err(validation("/phone", "Expected a string or null.")),
    };
  let appearance = patched_appearance(map.get("appearance"), &row.appearance)?;
  let saved = ctx.services.kernel.registry().update_vehicle(&row.vehicle_id, &VehicleUpdate
    {
    owner_id,
    name,
    password_nonce: row.password_nonce,
    password_ciphertext: row.password_ciphertext,
    is_public: row.is_public,
    disabled,
    updated_at: unix_ms(),
    phone,
    appearance,
    })
    .await
    .map_err(core_problem)?;
  // SPEC §25 decision 22: an owner change closes the module's MP and MQTT
  // sessions and the old owner's app sessions for the vehicle; the module
  // reconnects by itself. `row` still carries the previous owner.
  if saved.owner_id != row.owner_id
    {
    let old_owner = ctx.services.kernel.registry().user_name(row.owner_id);
    ctx.services.kernel.moved_vehicle(&saved.vehicle_id, &old_owner);
    // SPEC §9.1 (SEC0-6): the owner change revoked every active grant. The
    // registry dropped them and told each grantee; the subscriptions end here.
    for grantee in ctx.services.kernel.registry().grantee_ids_of(&saved.vehicle_id)
      {
      let name = ctx.services.kernel.registry().user_name(grantee);
      end_grant_access(ctx, &name, &saved.vehicle_id);
      }
    }
  if disabled
    {
    ctx.services.kernel.close_vehicle(&saved.vehicle_id);
    }
  // SPEC §25 decision 3: an admin's `vehicle.update` on another user's
  // vehicle is logged, an owner change included.
  if !is_owner(caller, &cached)
    {
    write_admin_access(ctx, caller, &saved.vehicle_id, "vehicle.update").await;
    }
  Ok(ok(render_vehicle(ctx, caller, &saved).await?))
  }

/// The `appearance` of a `vehicle.update` (SPEC §33.14), a merge patch like
/// the rest: an absent member stays, `null` clears one member, and `null`
/// for the whole object clears all three.
fn patched_appearance(patch: Option<&Value>, now: &Appearance) -> Result<Appearance, Problem>
  {
  let map = match patch
    {
    None => return Ok(now.clone()),
    Some(Value::Null) => return Ok(Appearance::default()),
    Some(Value::Object(map)) => map,
    Some(_) => return Err(validation("/appearance", "Expected an object or null.")),
    };
  let mut next = now.clone();
  for (key, value) in map
    {
    let slot = match key.as_str()
      {
      "model" => &mut next.model,
      "paint" => &mut next.paint,
      "wheels" => &mut next.wheels,
      _ => return Err(validation(&format!("/appearance/{key}"), "Unknown member.")),
      };
    *slot = match value
      {
      Value::Null => None,
      Value::String(text) => Some(text.clone()),
      _ => return Err(validation(&format!("/appearance/{key}"), "Expected a string or null.")),
      };
    }
  match next.invalid()
    {
    None => Ok(next),
    Some("paint") => Err(validation("/appearance/paint", "The paint must be # and six hexadecimal digits in lower case.")),
    Some(member) => Err(validation(&format!("/appearance/{member}"), "The value must be a catalogue id: at most 64 lower-case letters, digits and hyphens.")),
    }
  }

/// `vehicle.delete`: remove the vehicle from the registry (owner or admin).
async fn vehicle_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let cached = writable_cached(ctx, caller, param(params, "vehicle_id")?)?;
  ctx.services.kernel.delete_vehicle(&cached.vehicle_id).await.map_err(core_problem)?;
  Ok(no_content())
  }

/// `vehicle.password.reveal` and `.regenerate` (SPEC §8.4): show or mint
/// the module's MP password; an admin acting on another user's vehicle is
/// refused.
async fn vehicle_password(ctx: &Ctx<'_>, caller: &Caller, params: &Value, regenerate: bool) -> Result<Answer, Problem>
  {
  let id = param(params, "vehicle_id")?;
  let cached = cached_vehicle(ctx, id)?;
  // SPEC §8.4: the owner or an admin. An admin acting on another user's
  // vehicle also needs the `admin` permission on an API key (`is_admin`
  // reads it); everyone else cannot tell the vehicle exists.
  if !is_owner(caller, &cached) && !is_admin(ctx, caller)
    {
    return Err(password_refusal(ctx, caller));
    }
  let secret = if regenerate
    {
    ctx.services.auth.regenerate_vehicle_password(caller, &cached.vehicle_id, Interface::HttpV2).await
    }
  else
    {
    ctx.services.auth.reveal_vehicle_password(caller, &cached.vehicle_id, Interface::HttpV2).await
    };
  let secret = match secret
    {
    Ok(secret) => secret,
    Err(AuthError::Forbidden) => return Err(password_refusal(ctx, caller)),
    Err(AuthError::InvalidCredentials) => return Err(not_found("The vehicle does not exist.")),
    Err(err) => return Err(auth_problem(err)),
    };
  // SPEC §25 decision 3: an admin on another user's vehicle is logged.
  if !is_owner(caller, &cached)
    {
    let operation = if regenerate { "vehicle.password.regenerate" } else { "vehicle.password.reveal" };
    write_admin_access(ctx, caller, &cached.vehicle_id, operation).await;
    }
  Ok(ok(json!({"vehicle_password": secret.expose()})))
  }

/// `vehicle.password.set`. SPEC §8.4, §9.1, §9.2: the owner or an admin
/// chooses the password; the person-set rules apply (`400` `validation`,
/// pointer `/password`); a recent re-authentication is required and an API
/// key is refused (`decide`, then `require_recent`); the module sessions
/// close like `regenerate` closes them. Answers `204`.
async fn vehicle_password_set(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["password"])?;
  let password = req_string(map, "password")?;
  if !ovms_auth::vehicle_password_ok(password)
    {
    return Err(validation("/password", "The password must be 1 to 255 printable ASCII characters with no spaces."));
    }
  let cached = cached_vehicle(ctx, param(params, "vehicle_id")?)?;
  if !is_owner(caller, &cached) && !is_admin(ctx, caller)
    {
    return Err(password_refusal(ctx, caller));
    }
  // SPEC §9.2: the re-authentication gate. An API key was already refused
  // by `decide`; a session whose credential check is older than the window
  // answers `reauth_required`.
  require_recent(caller).map_err(|err| decide_problem(err, "vehicle.password.set"))?;
  ctx.services.auth.set_vehicle_password(caller, &cached.vehicle_id, password, Interface::HttpV2).await
    .map_err(|err| match err
      {
      AuthError::Forbidden => forbidden("forbidden", "Only the vehicle's owner or an administrator can set the vehicle password."),
      AuthError::InvalidCredentials => not_found("The vehicle does not exist."),
      err => auth_problem(err),
      })?;
  // SPEC §25 decision 3: an admin on another user's vehicle is logged.
  if !is_owner(caller, &cached)
    {
    write_admin_access(ctx, caller, &cached.vehicle_id, "vehicle.password.set").await;
    }
  Ok(no_content())
  }

/// `vehicle.metrics.list`: the vehicle's live metrics from the kernel,
/// paged and prefix-filtered (SPEC §7.1), or filtered by exact names
/// (SPEC §33.5).
async fn vehicle_metrics(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.metrics.list").await?.0;
  let owner = owner_name(ctx, &row).await;
  let prefix = prefix_of(params)?;
  // SPEC §33.5: `names` is the exact-name alternative to `prefix`; both
  // together are refused.
  let names = metric_names_of(params, "names", 0, ctx.snap.metric_names_max)?;
  if prefix.is_some() && names.is_some()
    {
    return Err(validation("/params/names", "Use prefix or names, not both."));
    }
  let admin = is_admin(ctx, caller);
  let mut rows = Vec::new();
  if let Some(names) = names
    {
    // SPEC §33.5: the asked metrics straight from the live store, one
    // lookup per name, the metrics the vehicle does not have left out.
    for name in names
      {
      let path = ovms_core::metric_name_to_path(&name).expect("a checked name");
      let Some(entry) = ctx.services.kernel.live().metric(&owner, &row.vehicle_id, &path)
        else
        {
        continue;
        };
      let mut body = json!(
        {
        "name": name,
        "value": entry.value,
        "updated": rfc3339(entry.updated),
        "stale": entry.stale,
        });
      if admin
        {
        body["source"] = json!(source_name(entry.source));
        }
      rows.push((name, body));
      }
    }
  else
    {
    for item in ctx.services.kernel.live().metrics(&owner, &row.vehicle_id)
      {
      let LiveWrite::Metric(entry) = item.entry
        else
        {
        continue;
        };
      let path = item.topic.split("/metric/").nth(1).unwrap_or("");
      let Some(name) = metric_path_to_name(path).filter(|name| !crate::feed::internal_metric(name))
        else
        {
        continue;
        };
      if prefix.as_ref().is_some_and(|prefix| !name.starts_with(prefix.as_str()))
        {
        continue;
        }
      let mut body = json!(
        {
        "name": name,
        "value": entry.value,
        "updated": rfc3339(entry.updated),
        "stale": entry.stale,
        });
      if admin
        {
        body["source"] = json!(source_name(entry.source));
        }
      rows.push((name, body));
      }
    }
  page(ctx, rows, params)
  }

/// `vehicle.apps.list`: the connected apps (MP peers) of the vehicle, the
/// caller's own row marked `current`.
async fn vehicle_apps(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = readable_vehicle(ctx, caller, param(params, "vehicle_id")?).await?;
  let owner = owner_name(ctx, &row).await;
  let show = is_admin(ctx, caller) || is_owner(caller, &cached_vehicle(ctx, &row.vehicle_id)?);
  // SPEC §25 decision 20: over the WebSocket the caller's own peer is
  // marked `current`. The dispatch hands the socket's peers over.
  let own = ctx.ws_peers.as_ref().and_then(|peers| peers.get(&row.vehicle_id).copied());
  let mut rows = Vec::new();
  for peer in ctx.services.kernel.hubs().peers(&owner, &row.vehicle_id)
    {
    if peer.role != PeerRole::App || peer.interface == Interface::HttpV2
      {
      continue;
      }
    let mut body = json!(
      {
      "id": peer.id.to_string(),
      "interface": peer.interface.as_str(),
      "kind": peer.kind.as_str(),
      "connected_at": rfc3339(peer.connected_at),
      "last_message_at": rfc3339(peer.last_message_at),
      "client_id": peer.client_id,
      });
    if !peer.client_name.is_empty()
      {
      body["client_name"] = json!(peer.client_name);
      }
    if !peer.client_version.is_empty()
      {
      body["client_version"] = json!(peer.client_version);
      }
    if peer.interface == Interface::WsV2 && !peer.user_agent.is_empty()
      {
      body["user_agent"] = json!(peer.user_agent);
      }
    if own == Some(peer.id)
      {
      body["current"] = json!(true);
      }
    if show
      {
      body["address"] = json!(peer.address);
      }
    // Newest `connected_at` first (decision 20); the peer id grows with
    // time, so the descending id orders the rows and breaks ties.
    rows.push((format!("{:020}", u64::MAX - peer.id), body));
    }
  page(ctx, rows, params)
  }

/// `vehicle.notifications.list`: the stored notifications with a history
/// backend, else the kernel's ring buffer.
async fn vehicle_notes(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.notifications.list").await?.0;
  let owner = owner_name(ctx, &row).await;
  // SPEC §26.14: with a history backend the list reads the stored
  // `*-Log-Notification` records, newest first, paged and filtered. With
  // `backend = "none"` it answers the last 50 held in memory.
  if ctx.services.history.enabled()
    {
    return stored_notes(ctx, &row.vehicle_id, row.created_at, params).await;
    }
  let mut notes: Vec<_> = ctx.services.kernel.hubs().notifications(&owner, &row.vehicle_id).into_iter().enumerate().collect();
  if let Some(kind) = note_type(params)?
    {
    notes.retain(|(_, note)| note.kind == kind);
    }
  if let Some(query) = note_query(params)?
    {
    let query = query.to_lowercase();
    notes.retain(|(_, note)| note.text.to_lowercase().contains(&query));
    }
  // Newest first (SPEC §26.14). The order was oldest first before stage 6.
  // The key is the time, so the page sort puts the newest row first; the
  // index breaks a tie and keeps the order stable.
  notes.reverse();
  let mut rows = Vec::new();
  for (index, note) in notes
    {
    rows.push((format!("{:020}-{:04}", i64::MAX - note.at, index), memory_note(&note)));
    }
  let mut answer = page(ctx, rows, params)?;
  answer.body["persisted"] = json!(false);
  Ok(answer)
  }

/// One in-memory notification, in the list shape. Its id is the one the
/// core decided, the counter that increases within the vehicle (contract
/// `Notification.id`, SPEC §33.2).
fn memory_note(note: &ovms_core::Notification) -> Value
  {
  json!(
    {
    "id": note.id,
    "type": note.kind.as_str(),
    "subtype": note.subtype,
    "text": note.text,
    "at": rfc3339(note.at),
    })
  }

/// The stored notifications, newest first (SPEC §26.14). `limit` is 1 to
/// 200, default 50; `cursor` pages to older rows; `q` is a case-insensitive
/// substring of the text and `type` keeps one type. A stored row carries
/// the `subtype` of its notification (SPEC §33.7), and its id is
/// `<unix seconds>-<record number>`.
async fn stored_notes(ctx: &Ctx<'_>, vehicle_id: &str, created_at: i64, params: &Value) -> Result<Answer, Problem>
  {
  let limit = note_limit(params)?;
  let letter = note_type(params)?.map(|kind| kind.letter());
  let filter = HistoryFilter
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: Some(ovms_core::LOG_NOTIFICATION.to_string()),
    from: None,
    to: None,
    now: unix_ms(),
    limit: (limit as i64).saturating_add(1),
    after: history_cursor(params)?,
    data_contains: note_query(params)?.map(str::to_string),
    data_letter: letter,
    since: Some(created_at),
    };
  let mut records = ctx.services.history.query_newest_first(&filter).await.map_err(store_problem)?;
  let next = if records.len() > limit
    {
    records.truncate(limit);
    records.last().map(history_cursor_of)
    }
  else
    {
    None
    };
  let items: Vec<Value> = records.iter().map(stored_note).collect();
  Ok(ok(json!({"items": items, "next_cursor": next, "persisted": true})))
  }

/// One stored notification. A row whose data does not start with a letter
/// and a comma is shown as `info`, with the whole data as its text
/// (SPEC §26.14). The `subtype` member is present only when the record
/// carries one (SPEC §33.7).
fn stored_note(record: &ovms_store::HistoryRecord) -> Value
  {
  let (kind, text) = match record.data.split_once(',')
    {
    Some(("A", rest)) => ("alert", rest),
    Some(("I", rest)) => ("info", rest),
    Some(("E", rest)) => ("error", rest),
    _ => ("info", record.data.as_str()),
    };
  let seconds = record.timestamp.div_euclid(1000);
  let mut row = json!(
    {
    "id": format!("{seconds}-{}", record.record_number),
    "type": kind,
    "text": text,
    "at": rfc3339(record.timestamp),
    });
  if let Some(subtype) = &record.subtype
    {
    row["subtype"] = json!(subtype);
    }
  row
  }

/// `limit` of `vehicle.notifications.list`: 1 to 200, default 50
/// (contract `NotificationLimit`).
fn note_limit(params: &Value) -> Result<usize, Problem>
  {
  match params.get("limit")
    {
    None | Some(Value::Null) => Ok(50),
    Some(Value::String(text)) => note_limit_number(text.parse().map_err(|_| validation("/params/limit", "limit must be an integer from 1 to 200."))?),
    Some(Value::Number(number)) => note_limit_number(number.as_u64().ok_or_else(|| validation("/params/limit", "limit must be an integer from 1 to 200."))?),
    _ => Err(validation("/params/limit", "limit must be an integer from 1 to 200.")),
    }
  }

/// Range check for a notification `limit` (1..=200).
fn note_limit_number(value: u64) -> Result<usize, Problem>
  {
  if (1..=200).contains(&value)
    {
    Ok(value as usize)
    }
  else
    {
    Err(validation("/params/limit", "limit must be an integer from 1 to 200."))
    }
  }

/// `q`: a case-insensitive substring of the text, at most 200 characters
/// (contract `NotificationQuery`).
fn note_query(params: &Value) -> Result<Option<&str>, Problem>
  {
  match params.get("q")
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if text.chars().count() <= 200 => Ok(Some(text)),
    Some(Value::String(_)) => Err(validation("/params/q", "q must be at most 200 characters.")),
    _ => Err(validation("/params/q", "Expected a string.")),
    }
  }

/// `type`: `info`, `alert` or `error` (contract `NotificationType`).
fn note_type(params: &Value) -> Result<Option<NotifyKind>, Problem>
  {
  match params.get("type")
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if text == "info" => Ok(Some(NotifyKind::Info)),
    Some(Value::String(text)) if text == "alert" => Ok(Some(NotifyKind::Alert)),
    Some(Value::String(text)) if text == "error" => Ok(Some(NotifyKind::Error)),
    _ => Err(validation("/params/type", "Expected info, alert or error.")),
    }
  }

/// `vehicle.commands.create`: queue a command for the vehicle's module
/// (SPEC §8.1); `monitor` is WebSocket-only.
async fn vehicle_command_create(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  if params.get("monitor").is_some()
    {
    return Err(validation("/params/monitor", "monitor is only available over the WebSocket."));
    }
  let cached = cached_vehicle(ctx, param(params, "vehicle_id")?)?;
  // SPEC §8.4: the owner, an admin, or a grantee with the `command`
  // permission. Anyone else cannot tell the vehicle exists.
  let reach = reach(ctx, caller, &cached.vehicle_id);
  let allowed = match &reach
    {
    Access::Owner | Access::Admin => true,
    Access::Grant(grant) => grant_allows("vehicle.commands.create", &grant.perms),
    Access::None => false,
    };
  if !allowed
    {
    return Err(not_found("The vehicle does not exist."));
    }
  let map = object(body, &["text", "code", "params", "name", "args", "client_ref"])?;
  // SPEC §33.4: the optional `client_ref`, a UUID in its text form; the
  // server compares references in lower case. The access checks above ran
  // first, so a caller who may not command the vehicle gets the usual
  // answer, never the stored command.
  let client_ref = match map.get("client_ref")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(text)) =>
      {
      let parsed = uuid::Uuid::parse_str(text).map_err(|_| validation("/client_ref", "The client_ref must be a UUID."))?;
      Some((parsed, text.clone()))
      }
    Some(_) => return Err(validation("/client_ref", "The client_ref must be a UUID.")),
    };
  let user = username_of(caller)?.to_string();
  let refs = ctx.services.kernel.commands().client_refs();
  // The limits are read live, so a reload applies at once (SPEC §33.4).
  let limits = ctx.services.kernel.limits();
  let minutes = limits.command_ref_minutes;
  let per_user = limits.command_refs_per_user;
  let command_body = command_body_of(map)?;
  // SPEC §33.4: the reference is reserved before the command is sent, so two
  // requests with the same key at the same moment send one command. With
  // `command_ref_minutes = 0` the member is accepted and ignored; a user at
  // `[limits] command_refs_per_user` is refused a new reference with `429`
  // and nothing is sent (SPEC §33.4).
  let reservation = match &client_ref
    {
    Some((reference, text)) if minutes > 0 =>
      match refs.reserve(&user, &cached.vehicle_id, *reference, &command_body, u64::from(minutes), per_user).await
        {
        Reserve::First(reservation) => Some(reservation),
        Reserve::Repeat(existing) => return repeat_command(ctx, existing, text).await,
        Reserve::Conflict => return Err(conflict("command_ref_conflict", "The client_ref is already held with a different body.")),
        Reserve::Limited(retry) => return Err(too_many("rate_limited", "Too many command references are held.", retry)),
        },
    _ => None,
    };
  let request = CommandRequest
    {
    username: user,
    vehicle_id: cached.vehicle_id.clone(),
    principal: caller.principal.clone(),
    interface: Interface::HttpV2,
    body: command_body,
    };
  // A task of its own: a client that goes away while the command is being
  // sent must not free the reference of a command that still goes out
  // (SPEC §33.4).
  let kernel = ctx.services.kernel.clone();
  let sent = tokio::spawn(async move
    {
    let outcome = kernel.submit_command(request).await;
    if let Some(reservation) = reservation
      {
      match &outcome
        {
        Ok((SubmitResult::Queued(id) | SubmitResult::Answered(ovms_core::CommandDone { id, .. }), _)) => kernel.commands().client_refs().confirm(reservation, *id),
        _ => kernel.commands().client_refs().release(reservation),
        }
      }
    outcome
    });
  let (result, _) = sent.await.map_err(|_| internal())?.map_err(core_problem)?;
  match result
    {
    SubmitResult::Queued(id) | SubmitResult::Answered(ovms_core::CommandDone { id, .. }) =>
      {
      let view = ctx.services.kernel.commands().command(id).ok_or_else(internal)?;
      let mut answer = command_json(&view);
      // SPEC §33.4: the create answer carries the reference, on the first
      // request and on a repeat alike.
      if let Some((_, text)) = &client_ref
        {
        answer["client_ref"] = json!(text);
        }
      Ok(accepted(format!("/api/v2/vehicles/{}/commands/{id}", cached.vehicle_id), answer))
      }
    SubmitResult::Offline => Err(conflict("vehicle_offline", "The vehicle is not connected.")),
    SubmitResult::QueueFull => Err(too_many("command_queue_full", "The command queue is full.", 1)),
    SubmitResult::RateLimited => Err(too_many("rate_limited", "The command rate limit was reached.", 60)),
    SubmitResult::Rejected => Err(forbidden("forbidden", "The credential cannot command this vehicle.")),
    }
  }

/// The parsed command body of `vehicle.commands.create`: exactly one of
/// `text`, `code` and `name` (SPEC §7.4, §33.8). The `client_ref` member is
/// handled by the caller (SPEC §33.4).
fn command_body_of(map: &serde_json::Map<String, Value>) -> Result<CommandBody, Problem>
  {
  let text = opt_string(map, "text")?;
  let code = opt_u64(map, "code")?;
  let name = opt_string(map, "name")?;
  // SPEC §33.8: exactly one of `text`, `code` and `name`; anything else is
  // a `validation` error at `/text`, as before the named form existed.
  let forms = usize::from(text.is_some()) + usize::from(code.is_some()) + usize::from(name.is_some());
  if forms != 1
    {
    return Err(validation("/text", "Give exactly one of text, code and name."));
    }
  // SPEC §33.8: `args` belongs to the named form, `params` to a code
  // command; each is refused with the other forms, before the values.
  if name.is_some() && map.contains_key("params")
    {
    return Err(validation("/params", "params belongs to a code command."));
    }
  if name.is_none() && map.contains_key("args")
    {
    return Err(validation("/args", "args belongs to a named command."));
    }
  let command_params = opt_string(map, "params")?.unwrap_or("");
  if command_params.chars().count() > 512
    {
    return Err(validation("/params", "The parameters are too long."));
    }
  match (text, code, name)
    {
    (Some(text), None, None) =>
      {
      if text.is_empty() || text.chars().count() > 512
        {
        return Err(validation("/text", "The command text must be 1 to 512 characters."));
        }
      Ok(CommandBody::Text(text.to_string()))
      }
    (None, Some(code), None) =>
      {
      let code = u32::try_from(code).map_err(|_| validation("/code", "The code is out of range."))?;
      if matches!(code, 30..=32)
        {
        return Err(validation("/code", "Codes 30, 31, and 32 are answered on the MP session."));
        }
      if matches!(code, 7 | 15 | 20..=23 | 49) && command_params.trim().is_empty()
        {
        return Err(validation("/params", "This code needs a parameter."));
        }
      Ok(CommandBody::Code
        {
        code,
        params: command_params.to_string(),
        })
      }
    // SPEC §33.8: the named form. The server turns the name into a code
    // and parameters, then sends the code command of §7.4; the command is
    // stored and shown as a code command, never as a name.
    (None, None, Some(name)) =>
      {
      let (code, params) = crate::named::resolve(name, map.get("args"))?;
      if params.chars().count() > 512
        {
        return Err(validation("/args", "The parameters are too long."));
        }
      Ok(CommandBody::Code
        {
        code,
        params,
        })
      }
    _ => Err(validation("/text", "Give exactly one of text, code and name.")),
    }
  }

/// The repeat answer of a `client_ref`: the first command in its present
/// state, with the reference echoed (SPEC §33.4). Nothing is sent to the
/// module, nothing is charged to the rate limits, and no second audit row
/// or access log row is written.
async fn repeat_command(ctx: &Ctx<'_>, id: uuid::Uuid, reference: &str) -> Result<Answer, Problem>
  {
  let view = ctx.services.kernel.commands().load(id).await.map_err(core_problem)?.ok_or_else(internal)?;
  let mut body = command_json(&view);
  body["client_ref"] = json!(reference);
  Ok(accepted(format!("/api/v2/vehicles/{}/commands/{id}", view.vehicle_id), body))
  }

/// `vehicle.commands.list`: the vehicle's command log since it was created.
async fn vehicle_commands(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.commands.list").await?.0;
  let views = ctx.services.kernel.commands().listed_since(&row.vehicle_id, Some(row.created_at)).await.map_err(core_problem)?;
  let own = grant_filter(ctx, caller, &row.vehicle_id);
  let mut rows = Vec::new();
  for view in views
    {
    if own.as_ref().is_some_and(|name| !view.username.eq_ignore_ascii_case(name))
      {
      continue;
      }
    let key = format!("{:020}-{}", i64::MAX.saturating_sub(view.created_at), view.id);
    rows.push((key, command_json(&view)));
    }
  page(ctx, rows, params)
  }

/// `vehicle.command.get`: one command by its UUID.
async fn vehicle_command_get(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.command.get").await?.0;
  let id = param(params, "command_id")?;
  let id = uuid::Uuid::parse_str(id).map_err(|_| validation("/params/command_id", "The command id is not a UUID."))?;
  let view = ctx.services.kernel.commands().load_since(id, Some(row.created_at)).await.map_err(core_problem)?.ok_or_else(|| not_found("The command does not exist."))?;
  if !view.vehicle_id.eq_ignore_ascii_case(&row.vehicle_id)
    {
    return Err(not_found("The command does not exist."));
    }
  // SPEC §8.4: a grantee sees only the commands they sent.
  if let Some(name) = grant_filter(ctx, caller, &row.vehicle_id)
    && !view.username.eq_ignore_ascii_case(&name)
    {
    return Err(not_found("The command does not exist."));
    }
  Ok(ok(command_json(&view)))
  }

/// `vehicle.history.summary`: the stored record types and counts since the
/// vehicle was created.
async fn vehicle_history_summary(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.history.summary").await?.0;
  let types = ctx.services.history.summary_since(&row.vehicle_id, unix_ms(), Some(row.created_at)).await.map_err(store_problem)?;
  let total: i64 = types.iter().map(|item| item.count).sum();
  Ok(ok(json!(
    {
    "vehicle": row.vehicle_id,
    "total": total,
    "types": types.iter().map(|item| json!(
      {
      "type": item.record_type,
      "count": item.count,
      "oldest": rfc3339(item.oldest),
      "newest": rfc3339(item.newest),
      }))
      .collect::<Vec<_>>(),
    })))
  }

/// `vehicle.history.list`: the stored records, cursor-paged (SPEC §8.2).
async fn vehicle_history_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.history.list").await?.0;
  let record_type = match params.get("type")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(text)) => Some(text.clone()),
    Some(_) => return Err(validation("/params/type", "Expected a string.")),
    };
  let from = time_param(params, "from")?;
  let to = time_param(params, "to")?;
  let limit = limit_of(params)?;
  let after = history_cursor(params)?;
  let newest_first = match params.get("order")
    {
    None | Some(Value::Null) => false,
    Some(Value::String(text)) if text == "asc" => false,
    Some(Value::String(text)) if text == "desc" => true,
    Some(_) => return Err(validation("/params/order", "Expected asc or desc.")),
    };
  let filter = HistoryFilter
    {
    vehicle_id: row.vehicle_id.clone(),
    record_type,
    from,
    to,
    now: unix_ms(),
    limit: (limit as i64).saturating_add(1),
    after,
    data_contains: None,
    data_letter: None,
    // SPEC §7.5, §31 L13: the history starts at the current vehicle row's
    // `created_at`. A grantee sees the same floor (L20).
    since: Some(row.created_at),
    };
  let found = if newest_first
    {
    ctx.services.history.query_newest_first(&filter).await
    }
  else
    {
    ctx.services.history.query(&filter).await
    };
  let mut records = found
    .map_err(|err| match err
      {
      StoreError::Invalid(_) => validation("/params/type", "The record type is invalid."),
      other => store_problem(other),
      })?;
  let next = if records.len() > limit
    {
    records.truncate(limit);
    records.last().map(history_cursor_of)
    }
  else
    {
    None
    };
  let items: Vec<Value> = records.iter().map(|record| json!(
    {
    "vehicle": record.vehicle_id,
    "type": record.record_type,
    "record_number": record.record_number,
    "timestamp": rfc3339(record.timestamp),
    "lifetime": record.lifetime,
    "data": record.data,
    })).collect();
  Ok(ok(json!({"items": items, "next_cursor": next})))
  }

/// `vehicle.metrics.history`: series of recorded metric values (SPEC §33.6).
async fn vehicle_metrics_history(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = granted_vehicle(ctx, caller, param(params, "vehicle_id")?, "vehicle.metrics.history").await?.0;
  let names = history_metric_names(params)?;
  let to = time_param(params, "to")?.unwrap_or_else(unix_ms);
  let from = match time_param(params, "from")?
    {
    Some(from) => from,
    None => to.saturating_sub(7 * 86_400_000),
    };
  if from >= to
    {
    return Err(validation("/params/from", "from must be before to."));
    }
  let max_points = max_points_of(params)?;
  // SPEC §7.5, §33.6: `to` is exclusive. The store filter is inclusive, so
  // the query asks for `to - 1`.
  let to_inclusive = to.saturating_sub(1);
  let mut points: Vec<Vec<(i64, Value)>> = vec![Vec::new(); names.len()];
  let mut after = None;
  loop
    {
    let filter = HistoryFilter
      {
      vehicle_id: row.vehicle_id.clone(),
      record_type: Some("*-OVM-Metrics".to_string()),
      from: Some(from),
      to: Some(to_inclusive),
      now: unix_ms(),
      limit: 10_000,
      after,
      data_contains: None,
      data_letter: None,
      // SPEC §7.5, §31 L13: the history starts at the current vehicle row's
      // `created_at`.
      since: Some(row.created_at),
      };
    let page = ctx.services.history.query(&filter).await.map_err(store_problem)?;
    let last = page.last().map(|record| (record.timestamp, record.record_number, record.id));
    let done = page.len() < 10_000;
    for record in &page
      {
      let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&record.data)
      else
        {
        continue;
        };
      for (index, name) in names.iter().enumerate()
        {
        if let Some(raw) = map.get(name).and_then(Value::as_str)
          {
          points[index].push((record.timestamp, metric_history_value(raw)));
          }
        }
      }
    if done
      {
      break;
      }
    after = last;
    }
  let mut series = Vec::new();
  for (name, points) in names.iter().zip(points)
    {
    let thinned = thin_series(&points, from, to, max_points);
    series.push(json!(
      {
      "name": name,
      "points": thinned.into_iter().map(|(time, value)| json!([rfc3339(time), value])).collect::<Vec<_>>(),
      }));
    }
  Ok(ok(json!({"series": series})))
  }

/// `names` of `vehicle.metrics.history`: 1 to 8 exact names, one
/// comma-separated string (SPEC §33.6, §33.5).
fn history_metric_names(params: &Value) -> Result<Vec<String>, Problem>
  {
  Ok(metric_names_of(params, "names", 1, 8)?.unwrap_or_default())
  }

/// `max_points`: 2 to 5000, default 500 (SPEC §33.6).
fn max_points_of(params: &Value) -> Result<usize, Problem>
  {
  let value = match params.get("max_points")
    {
    None | Some(Value::Null) => return Ok(500),
    Some(Value::String(text)) => text.parse::<u64>().map_err(|_| validation("/params/max_points", "max_points must be an integer from 2 to 5000."))?,
    Some(Value::Number(number)) => number.as_u64().ok_or_else(|| validation("/params/max_points", "max_points must be an integer from 2 to 5000."))?,
    _ => return Err(validation("/params/max_points", "max_points must be an integer from 2 to 5000.")),
    };
  if (2..=5000).contains(&value)
    {
    Ok(value as usize)
    }
  else
    {
    Err(validation("/params/max_points", "max_points must be an integer from 2 to 5000."))
    }
  }

/// A stored metric value as a JSON number when it is a finite number, else
/// the string (SPEC §33.6). `NaN` and infinities stay strings.
fn metric_history_value(text: &str) -> Value
  {
  if let Ok(number) = text.parse::<f64>()
    && number.is_finite()
    && let Some(json) = serde_json::Number::from_f64(number)
    {
    return Value::Number(json);
    }
  Value::String(text.to_string())
  }

/// Thin one series so peaks survive (SPEC §33.6). At most `max_points`
/// points: the range is cut into `max_points / 2` buckets, and each bucket
/// keeps its smallest and largest numeric value, or its first and last
/// point when the values are not numbers. `points` is in time order.
fn thin_series(points: &[(i64, Value)], from: i64, to: i64, max_points: usize) -> Vec<(i64, Value)>
  {
  if points.len() <= max_points
    {
    return points.to_vec();
    }
  let buckets = (max_points / 2).max(1) as i64;
  let span = to.saturating_sub(from).max(1);
  let mut kept: Vec<(i64, Value)> = Vec::new();
  let mut rest = points;
  for bucket in 1..=buckets
    {
    // The points are in time order, so each bucket is the head of the rest.
    let end = if bucket == buckets { i64::MAX } else { from.saturating_add(span.saturating_mul(bucket) / buckets) };
    let (slice, later) = rest.split_at(rest.partition_point(|(time, _)| *time < end));
    rest = later;
    if slice.is_empty()
      {
      continue;
      }
    if slice.len() == 1
      {
      kept.push(slice[0].clone());
      continue;
      }
    let numeric: Option<Vec<f64>> = slice.iter().map(|(_, value)| value.as_f64()).collect();
    if let Some(numbers) = numeric
      {
      let mut min_at = 0;
      let mut max_at = 0;
      for (index, number) in numbers.iter().enumerate()
        {
        if *number < numbers[min_at]
          {
          min_at = index;
          }
        if *number > numbers[max_at]
          {
          max_at = index;
          }
        }
      kept.push(slice[min_at].clone());
      if max_at != min_at
        {
        kept.push(slice[max_at].clone());
        }
      }
    else
      {
      kept.push(slice[0].clone());
      kept.push(slice[slice.len() - 1].clone());
      }
    }
  kept.sort_by_key(|(time, _)| *time);
  kept.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1);
  kept
  }

/// `vehicle.push.list`. Tokens are masked (contract `PushTarget.value`).
/// The rows carry the last delivery attempt (`last_used_at`, `last_error`)
/// and, for mail, `verified` (SPEC §11, decisions 19 and 21).
async fn vehicle_push_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = readable_vehicle(ctx, caller, param(params, "vehicle_id")?).await?;
  let registrations = ctx.services.kernel.registry().list_push(&row.vehicle_id).await.map_err(core_problem)?;
  let mut rows = Vec::new();
  for registration in registrations
    {
    let kind = push_channel(&registration.push_type);
    let mut body = json!(
      {
      "id": push_public_id(registration.id),
      "type": kind,
      "app_id": registration.app_id,
      "key_type": registration.key_type,
      "value": ovms_push::masked_value(kind, &registration.token),
      "created_at": rfc3339(registration.created_at),
      "last_used_at": registration.last_used_at.map(rfc3339).map(Value::String).unwrap_or(Value::Null),
      "last_error": registration.last_error.map(Value::String).unwrap_or(Value::Null),
      });
    if kind == "mail"
      {
      body["verified"] = json!(registration.verified);
      }
    // SPEC §33.1: `name` and `types` are shown when they are set; absent
    // means none was set, and every type is delivered.
    if let Some(name) = &registration.name
      {
      body["name"] = json!(name);
      }
    if let Some(types) = push_types_json(registration.types.as_deref())
      {
      body["types"] = types;
      }
    rows.push((format!("{:020}", registration.id), body));
    }
  page(ctx, rows, params)
  }

/// `vehicle.push.create`. `type: mail` is unchanged (SPEC §11, §25
/// decision 21). `type: expo` registers a phone (SPEC §33.1). The
/// `feature_disabled` check for a missing `[mail]` or `http.public_url`
/// applies to `type: mail` only.
async fn vehicle_push_create(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let cached = writable_cached(ctx, caller, vehicle)?;
  let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
  if kind == "expo"
    {
    return vehicle_push_create_expo(ctx, caller, &cached, body).await;
    }
  if !ctx.services.mail.configured()
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["type", "value"])?;
  let kind = req_string(map, "type")?;
  if kind != "mail"
    {
    return Err(validation("/type", "Only an email or Expo registration can be added here."));
    }
  let value = req_string(map, "value")?;
  check_email_at(value, "/value")?;
  let address = value.to_ascii_lowercase();
  let owner = cached.owner_username.clone();
  // The vehicle user's own verified account address needs no confirmation.
  let owner_email = ctx.services.store.get_user_by_username(&owner).await.ok().filter(|user| user.email_verified).and_then(|user| user.email).map(|email| email.to_ascii_lowercase());
  let verified = owner_email.as_deref() == Some(address.as_str());
  let saved = ctx.services.kernel.registry().save_push(&NewPush
    {
    vehicle_id: cached.vehicle_id.clone(),
    app_id: format!("mail:{address}"),
    push_type: "mail".to_string(),
    key_type: "email".to_string(),
    token: address.clone(),
    at: unix_ms(),
    verified,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    })
    .await
    .map_err(core_problem)?;
  let id = push_public_id(saved.id);
  let mut answer_body = json!(
    {
    "id": id,
    "type": "mail",
    "app_id": saved.app_id,
    "key_type": saved.key_type,
    "value": saved.token,
    "verified": verified,
    "created_at": rfc3339(saved.created_at),
    });
  if !verified
    {
    // Stage 5 SEC0-3: the confirmation budget is per user per hour, shared
    // with the resend and the MP/MQTT path. Over it the target stays stored
    // unverified and the answer is 429.
    if let Err(err) = ovms_push::send_confirmation(&ctx.services.auth, &ctx.services.store, &ctx.services.mail, ctx.services.push_resend_gate.confirm(), &ovms_push::ui_base(&ctx.snap.public_url, &ctx.snap.ui_path), &ctx.snap.public_name, &owner, &cached.vehicle_id, &saved, &address).await
      {
      return Err(confirm_problem(err));
      }
    }
  else
    {
    answer_body["verified"] = json!(true);
    }
  Ok(created(format!("/api/v2/vehicles/{}/push/{id}", cached.vehicle_id), answer_body))
  }

/// SPEC §33.1: Expo registration over HTTP v2. Only the owner, with a
/// token session (JWT with a `sid`) or an API key. A cookie session and
/// an admin who is not the owner get `403`. The first call answers `201`;
/// a repeat for the same `app_id` answers `200` with the same `id`.
async fn vehicle_push_create_expo(ctx: &Ctx<'_>, caller: &Caller, cached: &ovms_core::CachedVehicle, body: &Value) -> Result<Answer, Problem>
  {
  if !is_owner(caller, cached)
    {
    return Err(forbidden("forbidden", "Only the vehicle owner can register a phone."));
    }
  let api_key_id = match &caller.principal
    {
    Principal::ApiKey { id, .. } => Some(id.clone()),
    _ => None,
    };
  if api_key_id.is_none() && caller.sid.is_none()
    {
    return Err(forbidden("forbidden", "A phone is registered with a token session or an API key."));
    }
  let map = object(body, &["type", "value", "app_id", "name", "types"])?;
  let value = req_string(map, "value")?;
  if !expo_token_ok(value)
    {
    return Err(validation("/value", "The Expo push token is invalid."));
    }
  // SPEC §33.1: the store refuses a token over 512 characters; the handler
  // answers `400` `validation` before the store sees it.
  if value.chars().count() > 512
    {
    return Err(validation("/value", "The Expo push token is too long."));
    }
  let app_id = req_string(map, "app_id")?;
  // SPEC §33.1: 1 to 128 characters, no control character, never the
  // `mail:` prefix of an email target.
  if app_id.chars().count() > 128 || app_id.starts_with("mail:") || app_id.chars().any(|ch| ch.is_control())
    {
    return Err(validation("/app_id", "The app id is invalid."));
    }
  // SPEC §33.1: at most 64 characters, no control character; an empty name
  // counts as absent.
  let name = match opt_string(map, "name")?
    {
    Some(text) if text.chars().count() > 64 => return Err(validation("/name", "The name is too long.")),
    Some(text) if text.chars().any(|ch| ch.is_control()) => return Err(validation("/name", "The name has a control character.")),
    Some("") => None,
    Some(text) => Some(text.to_string()),
    None => None,
    };
  let types = parse_push_types(map)?;
  let user = self_user(ctx, caller).await?;
  // SPEC §33.1: `[limits] push_registrations_per_minute_per_user`, read
  // live. `0` is no limit. Repeat calls count.
  let limit = ctx.snap.push_registrations_per_minute_per_user;
  if limit > 0
    && let Err(retry) = ctx.services.push_register_gate.check(&format!("push-reg:{}", user.id), limit)
    {
    return Err(too_many("rate_limited", "Too many phone registrations.", retry));
    }
  let existing = ctx.services.kernel.registry().list_push(&cached.vehicle_id).await.map_err(core_problem)?;
  let repeat = existing.iter().any(|row| row.app_id == app_id);
  let saved = ctx.services.kernel.registry().save_push(&NewPush
    {
    vehicle_id: cached.vehicle_id.clone(),
    app_id: app_id.to_string(),
    push_type: "expo".to_string(),
    key_type: "expo".to_string(),
    token: value.to_string(),
    at: unix_ms(),
    verified: true,
    sid: caller.sid.clone(),
    api_key_id: api_key_id.clone(),
    types: types.clone(),
    name: name.clone(),
    via: Some("http-v2".to_string()),
    })
    .await;
  // SPEC §33.1: the authentication passed before the session was revoked or
  // the key deleted, so the row can be saved after the delete. The check
  // runs again after the save; a registration of a revoked session or a
  // deleted key is removed, and the caller is answered `401`.
  let revoked = match (&caller.sid, &api_key_id)
    {
    (Some(sid), _) => ctx.services.kernel.registry().is_revoked("sid", sid),
    (None, Some(key_id)) =>
      ctx.services.kernel.registry().is_revoked("apikey", key_id)
        || matches!(ctx.services.store.get_api_key(key_id).await, Err(ovms_store::StoreError::NotFound)),
    (None, None) => false,
    };
  if revoked
    {
    // Without a saved row, the end of the session has removed it already.
    if let Ok(saved) = &saved
      {
      let _ = ctx.services.store.delete_push(saved.id).await;
      }
    return Err(unauthorized("invalid_token", "The credential that made the registration is gone.", true));
    }
  let saved = saved.map_err(core_problem)?;
  let id = push_public_id(saved.id);
  let mut answer_body = json!(
    {
    "id": id,
    "type": "expo",
    "app_id": saved.app_id,
    "key_type": saved.key_type,
    "value": ovms_push::masked_value("expo", &saved.token),
    "created_at": rfc3339(saved.created_at),
    "last_used_at": saved.last_used_at.map(rfc3339).map(Value::String).unwrap_or(Value::Null),
    "last_error": saved.last_error.map(Value::String).unwrap_or(Value::Null),
    });
  if let Some(name) = &saved.name
    {
    answer_body["name"] = json!(name);
    }
  if let Some(types) = push_types_json(saved.types.as_deref())
    {
    answer_body["types"] = types;
    }
  if repeat
    {
    Ok(ok(answer_body))
    }
  else
    {
    Ok(created(format!("/api/v2/vehicles/{}/push/{id}", cached.vehicle_id), answer_body))
    }
  }

/// SPEC §33.1: `ExponentPushToken[...]` or `ExpoPushToken[...]`.
fn expo_token_ok(value: &str) -> bool
  {
  let inner = if let Some(rest) = value.strip_prefix("ExponentPushToken[")
    {
    rest
    }
  else if let Some(rest) = value.strip_prefix("ExpoPushToken[")
    {
    rest
    }
  else
    {
    return false;
    };
  inner.strip_suffix(']').is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'[' | b']' | b',')))
  }

/// SPEC §33.1: optional `types`, one to three of `alert`, `error`, `info`,
/// without duplicates. Stored as a comma list; absent means all.
fn parse_push_types(map: &Map<String, Value>) -> Result<Option<String>, Problem>
  {
  let Some(value) = map.get("types")
  else
    {
    return Ok(None);
    };
  let Some(items) = value.as_array()
  else
    {
    return Err(validation("/types", "Expected a list."));
    };
  if items.is_empty() || items.len() > 3
    {
    return Err(validation("/types", "The types list is invalid."));
    }
  let mut seen = Vec::new();
  for item in items
    {
    let Some(text) = item.as_str()
    else
      {
      return Err(validation("/types", "Expected a list of strings."));
      };
    if !matches!(text, "alert" | "error" | "info")
      {
      return Err(validation("/types", "A type is alert, error or info."));
      }
    if seen.contains(&text)
      {
      return Err(validation("/types", "The types list has a duplicate."));
      }
    seen.push(text);
    }
  Ok(Some(seen.join(",")))
  }

/// The stored comma list as the contract's `types` array, or `None` when
/// the row has no filter.
fn push_types_json(types: Option<&str>) -> Option<Value>
  {
  let types = types.filter(|text| !text.is_empty())?;
  let items: Vec<Value> = types.split(',').filter(|part| !part.is_empty()).map(|part| json!(part)).collect();
  if items.is_empty()
    {
    None
    }
  else
    {
    Some(Value::Array(items))
    }
  }

/// The confirmation mail of a new email target (SPEC §25 decision 21). The
/// text, the token and the per-user budget live in `ovms_push`, shared with
/// the MP and MQTT registrations (stage 5 SEC0-2, SEC0-3); this only maps
/// the outcome onto the REST answers.
fn confirm_problem(err: ovms_push::ConfirmError) -> Problem
  {
  match err
    {
    ovms_push::ConfirmError::NoPublicUrl => feature_disabled(),
    ovms_push::ConfirmError::RateLimited { retry_after } => too_many("rate_limited", "Too many confirmation requests.", retry_after),
    ovms_push::ConfirmError::Send(_) => unavailable("The server cannot send mail right now."),
    }
  }

/// `vehicle.push.delete`.
async fn vehicle_push_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let cached = writable_cached(ctx, caller, vehicle)?;
  let id = push_row_id(param(params, "push_id")?)?;
  let rows = ctx.services.kernel.registry().list_push(&cached.vehicle_id).await.map_err(core_problem)?;
  if !rows.iter().any(|row| row.id == id)
    {
    return Err(not_found("That registration does not exist."));
    }
  ctx.services.store.delete_push(id).await.map_err(store_problem)?;
  Ok(no_content())
  }

/// `vehicle.push.resend` (SPEC §25 decision 21): a new confirmation mail
/// for an unverified email target; the earlier token dies with the new one
/// (`create_email_token` clears the outstanding ones). Limited to 3 per
/// hour per target. On an already-verified target `204` and no mail; a
/// target that is not an email one, or not of this vehicle, is `404`.
async fn vehicle_push_resend(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let cached = writable_cached(ctx, caller, vehicle)?;
  if !ctx.services.mail.configured()
    {
    return Err(feature_disabled());
    }
  let id = push_row_id(param(params, "push_id")?)?;
  let rows = ctx.services.kernel.registry().list_push(&cached.vehicle_id).await.map_err(core_problem)?;
  let Some(row) = rows.iter().find(|row| row.id == id)
  else
    {
    return Err(not_found("That registration does not exist."));
    };
  if row.push_type != "mail"
    {
    return Err(not_found("That registration does not exist."));
    }
  if row.verified
    {
    return Ok(no_content());
    }
  // Stage 5 SEC0-3: the resend gate keys on the vehicle and the address, not
  // the row id, so deleting and recreating the same target does not reset
  // it. The per-user confirmation budget is the same one `vehicle.push.create`
  // and the MP/MQTT path spend.
  let gate_key = format!("{}:{}", cached.vehicle_id.to_ascii_lowercase(), row.token.to_ascii_lowercase());
  if let Err(retry) = ctx.services.push_resend_gate.check(&gate_key, 3)
    {
    return Err(too_many("rate_limited", "Too many confirmation requests for this target.", retry));
    }
  let owner = cached.owner_username.clone();
  if let Err(err) = ovms_push::send_confirmation(&ctx.services.auth, &ctx.services.store, &ctx.services.mail, ctx.services.push_resend_gate.confirm(), &ovms_push::ui_base(&ctx.snap.public_url, &ctx.snap.ui_path), &ctx.snap.public_name, &owner, &cached.vehicle_id, row, &row.token).await
    {
    return Err(confirm_problem(err));
    }
  Ok(no_content())
  }

/// `push.email.verify` (SPEC §25 decision 21): the public confirmation of
/// an email notification target. REST only, no credential. A bad, used or
/// expired token is `400` `link_token_invalid`. Disabled without
/// `http.public_url`.
async fn push_email_verify(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  if ctx.snap.public_url.trim().is_empty()
    {
    return Err(feature_disabled());
    }
  let map = object(body, &["token"])?;
  let token = req_string(map, "token")?;
  let taken = match ctx.services.auth.take_email_token(token, EmailPurpose::PushTarget).await
    {
    Ok(taken) => taken,
    Err(_) => return Err(link_token_invalid()),
    };
  // The token row named the registration; a target deleted in the
  // meantime is the same invalid answer as any other failure.
  match taken.target_id
    {
    Some(id) => ctx.services.store.verify_push(id).await.map_err(store_problem)?,
    None => return Err(link_token_invalid()),
    }
  Ok(no_content())
  }

/// `vehicle.notify.send`. The core fans the notification out to the
/// vehicle's registrations; the push workers deliver them.
async fn vehicle_notify_send(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let cached = writable_cached(ctx, caller, vehicle)?;
  let map = object(body, &["type", "subtype", "text"])?;
  let text = req_string(map, "text")?;
  if text.chars().count() > 4000
    {
    return Err(validation("/text", "The message is too long."));
    }
  let kind = match map.get("type").and_then(Value::as_str).unwrap_or("info")
    {
    "info" => NotifyKind::Info,
    "error" => NotifyKind::Error,
    "alert" => NotifyKind::Alert,
    _ => return Err(validation("/type", "The type is not one of info, error, alert.")),
    };
  let subtype = map.get("subtype").and_then(Value::as_str).unwrap_or("");
  if subtype.chars().count() > 64
    {
    return Err(validation("/subtype", "The subtype is too long."));
    }
  // SPEC §14: `notification_sends_per_minute_per_vehicle`. The cap lives in
  // `Kernel::notify`, shared with the MP and MQTT uplinks (review 4, F5).
  let at = unix_ms();
  // SPEC §33.2: the answer carries the id the core decided, the same one
  // the live row, the stored row and the push show.
  let id = match ctx.services.kernel.notify(&cached.vehicle_id, kind, subtype, text, at, Source::Server)
    {
    Ok(Some(id)) => id,
    Ok(None) => return Err(validation("/text", "The message was dropped.")),
    Err(CoreError::Limit(_)) => return Err(too_many("rate_limited", "Too many notifications for this vehicle.", 60)),
    Err(err) => return Err(core_problem(err)),
    };
  Ok(created(format!("/api/v2/vehicles/{}/notifications", cached.vehicle_id), json!(
    {
    "id": id,
    "type": kind.as_str(),
    "subtype": subtype,
    "text": text,
    "at": rfc3339(at),
    })))
  }

/// `push.deliver`, the hub (SPEC §8.5). REST only. A `queued` row is final.
async fn push_deliver(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let Principal::ApiKey { id, username, .. } = &caller.principal
  else
    {
    return Err(forbidden("forbidden", "The push hub takes an API key."));
    };
  if !ctx.snap.push_allowed_users.iter().any(|name| name.eq_ignore_ascii_case(username))
    {
    return Err(forbidden("forbidden", "This account cannot deliver push."));
    }
  let map = object(body, &["vehicle_id", "alert_type", "message", "targets"])?;
  let vehicle_id = req_string(map, "vehicle_id")?;
  if !vehicle_id_ok(vehicle_id)
    {
    return Err(validation("/vehicle_id", "The vehicle id is not valid."));
    }
  // Review 3, S20: a delivery for a vehicle that does not exist is a 404,
  // not a 202 with the work queued for nobody.
  if ctx.services.kernel.registry().vehicle(vehicle_id).is_none()
    {
    return Err(not_found("That vehicle does not exist."));
    }
  let alert_type = map.get("alert_type").and_then(Value::as_str).unwrap_or("A");
  if !matches!(alert_type, "I" | "E" | "A")
    {
    return Err(validation("/alert_type", "The alert type is not one of I, E, A."));
    }
  let message = req_string(map, "message")?;
  if message.chars().count() > 4000
    {
    return Err(validation("/message", "The message is too long."));
    }
  let rows = map.get("targets").and_then(Value::as_array).ok_or_else(|| validation("/targets", "Expected an array."))?;
  if rows.is_empty()
    {
    return Err(validation("/targets", "At least one target is required."));
    }
  let cap = ctx.snap.push_targets_per_delivery as usize;
  if rows.len() > cap
    {
    return Err(validation("/targets", format!("At most {cap} targets.")));
    }
  let mut targets = Vec::with_capacity(rows.len());
  for (index, row) in rows.iter().enumerate()
    {
    let Some(row) = row.as_object()
    else
      {
      return Err(validation(&format!("/targets/{index}"), "Expected an object."));
      };
    for key in row.keys()
      {
      if !matches!(key.as_str(), "app_id" | "push_type" | "push_key_type" | "push_key_value")
        {
        return Err(validation(&format!("/targets/{index}/{key}"), "Unknown member."));
        }
      }
    let push_type = row.get("push_type").and_then(Value::as_str).map(|text| text.trim().to_ascii_lowercase()).filter(|text| !text.is_empty()).ok_or_else(|| validation(&format!("/targets/{index}/push_type"), "The push type is required."))?;
    if push_type == "mail"
      {
      return Err(validation(&format!("/targets/{index}/push_type"), "Mail targets are not accepted by the hub."));
      }
    if !matches!(push_type.as_str(), "apns" | "fcm" | "gcm" | "expo")
      {
      return Err(validation(&format!("/targets/{index}/push_type"), "The push type is not supported."));
      }
    let token = row.get("push_key_value").and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).ok_or_else(|| validation(&format!("/targets/{index}/push_key_value"), "The token is required."))?;
    let mut key_type = row.get("push_key_type").and_then(Value::as_str).map(|text| text.trim().to_ascii_lowercase()).unwrap_or_default();
    if push_type == "apns" && key_type.is_empty()
      {
      key_type = "production".to_string();
      }
    targets.push(ovms_push::HubTarget
      {
      app_id: row.get("app_id").and_then(Value::as_str).unwrap_or("").trim().to_string(),
      push_type,
      key_type,
      token: token.to_string(),
      });
    }
  // The normal path is counted too: the first deliveries succeed, the one
  // past the budget is refused.
  if let Err(retry) = ctx.services.push_gate.check(&format!("push:{id}"), ctx.snap.push_deliveries_per_minute)
    {
    return Err(too_many("rate_limited", "Too many push deliveries.", retry));
    }
  let Some(push) = ctx.services.push.load_full().as_ref().clone()
  else
    {
    return Err(unavailable("Push delivery is not running."));
    };
  let settings = push.current();
  let sent = unix_ms() / 1000;
  let results = ovms_push::accept(&push, &settings, vehicle_id, alert_type, message, &targets, sent);
  let body = json!(
    {
    "id": format!("dlv_{}", uuid::Uuid::now_v7().simple()),
    "results": results.iter().map(|row| json!(
      {
      "app_id": row.app_id,
      "push_type": row.push_type,
      "push_key_value": row.token,
      "status": row.status,
      "reason": row.reason,
      })).collect::<Vec<_>>(),
    }
  );
  Ok(Answer { status: 202, body, location: None, cookie: None })
  }

/// The public id of a registration. The store id is numeric; the contract's
/// example is `push_<id>`.
fn push_public_id(id: i64) -> String
  {
  format!("push_{id}")
  }

/// The stored row id behind a `push_<n>` registration id.
fn push_row_id(text: &str) -> Result<i64, Problem>
  {
  let bare = text.strip_prefix("push_").unwrap_or(text);
  bare.parse::<i64>().map_err(|_| validation("/params/push_id", "The registration id is not valid."))
  }

/// The contract's channel names. `gcm` is the prototype's alias for `fcm`.
fn push_channel(stored: &str) -> &str
  {
  match stored
    {
    "gcm" => "fcm",
    "apns" | "fcm" | "expo" | "mail" =>
      {
      if stored == "apns"
        {
        "apns"
        }
      else if stored == "fcm"
        {
        "fcm"
        }
      else if stored == "expo"
        {
        "expo"
        }
      else
        {
        "mail"
        }
      }
    _ => "expo",
    }
  }

/// The shared email shape check at a given JSON pointer: length, control
/// characters, and exactly one `@`.
fn check_email_at(email: &str, pointer: &str) -> Result<(), Problem>
  {
  if email.len() > 254 || email.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == '<' || ch == '>')
    {
    return Err(validation(pointer, "The email address is invalid."));
    }
  match email.parse::<lettre::Address>()
    {
    Ok(_) => Ok(()),
    Err(_) => Err(validation(pointer, "The email address is invalid.")),
    }
  }

/// `users.list` (admin): every account, cursor- or offset-paged.
async fn users_list(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  // SPEC §8.4 (owner 2026-12-19): `offset` and `cursor` are exclusive. The
  // cursor path is the one existing callers use, and it is unchanged.
  if params.get("offset").is_some() && params.get("cursor").is_some()
    {
    return Err(validation("/params/offset", "Give offset or cursor, not both."));
    }
  if params.get("offset").is_some() || params.get("filter").is_some() || params.get("sort").is_some() || params.get("order").is_some()
    {
    return users_list_offset(ctx, params).await;
    }
  let query = search_query(params)?;
  let users = ctx.services.store.list_users().await.map_err(store_problem)?;
  // The `q` search reaches the ids and names of the user's vehicles, so the
  // vehicles are grouped by owner once (SPEC §8.4, decision 19 G3).
  let vehicles = if query.is_some()
    {
    ctx.services.store.list_vehicles().await.map_err(store_problem)?
    }
  else
    {
    Vec::new()
    };
  let counts = ctx.services.store.vehicle_counts(&users.iter().map(|user| user.id).collect::<Vec<_>>()).await.map_err(store_problem)?;
  let mut rows = Vec::with_capacity(users.len());
  for user in &users
    {
    if let Some(query) = &query
      {
      let mut haystack = vec![user.username.clone()];
      if let Some(email) = &user.email
        {
        haystack.push(email.clone());
        }
      for vehicle in vehicles.iter().filter(|vehicle| vehicle.owner_id == user.id)
        {
        haystack.push(vehicle.vehicle_id.clone());
        if let Some(name) = &vehicle.name
          {
          haystack.push(name.clone());
          }
        }
      if !haystack.iter().any(|text| text.to_lowercase().contains(query.as_str()))
        {
        continue;
        }
      }
    let enabled = totp_enabled(ctx, user.id).await;
    rows.push((user.username.to_ascii_lowercase(), with_vehicle_count(user_json(user, enabled), &counts, user.id)));
    }
  let total = rows.len();
  page_counted(ctx, rows, params, total)
  }

/// The offset page of `users.list`. `q`, `filter`, `sort` and `order` run in
/// the database (SPEC §8.4), so a server with thousands of users does not
/// load them all. `total` is the matching count, independent of the page.
async fn users_list_offset(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let (limit, offset) = page_window(ctx, params)?;
  let query = UserQuery
    {
    q: search_query(params)?,
    filter: user_filter(params)?,
    sort: user_sort(params)?,
    order: list_order(params)?,
    limit: limit as i64,
    offset: offset as i64,
    };
  let page = ctx.services.store.search_users(&query).await.map_err(store_problem)?;
  let total = page.total.max(0) as usize;
  let counts = ctx.services.store.vehicle_counts(&page.items.iter().map(|user| user.id).collect::<Vec<_>>()).await.map_err(store_problem)?;
  let mut items = Vec::with_capacity(page.items.len());
  for user in &page.items
    {
    items.push(with_vehicle_count(user_json(user, totp_enabled(ctx, user.id).await), &counts, user.id));
    }
  offset_page(items, total, offset, limit)
  }

/// `users.list` rows carry `vehicle_count`, the vehicles the user owns
/// (owner, 2026-12-20). `user.get` does not.
fn with_vehicle_count(mut row: Value, counts: &std::collections::HashMap<i64, i64>, user_id: i64) -> Value
  {
  if let Some(object) = row.as_object_mut()
    {
    object.insert("vehicle_count".to_string(), json!(counts.get(&user_id).copied().unwrap_or(0)));
    }
  row
  }

/// `users.create` (admin): create an account, optionally with a pre-set
/// password hash (SPEC §8.4).
async fn users_create(ctx: &Ctx<'_>, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["username", "email", "email_verified", "password", "password_hash", "admin", "disabled", "must_change_password", "moderator", "support"])?;
  let username = req_string(map, "username")?;
  if !username_ok(username)
    {
    return Err(validation("/username", "The username is invalid."));
    }
  let has_password = map.contains_key("password");
  let has_hash = map.contains_key("password_hash");
  if has_password == has_hash
    {
    return Err(validation("/password", "Give exactly one of password and password_hash."));
    }
  let password_hash = if has_password
    {
    let password = req_string(map, "password")?;
    if password.len() > 1024 || !password_ok(password, username)
      {
      return Err(validation("/password", "The password must be at least 10 characters, must not equal the username, and must not start with the reserved prefix ovk_."));
      }
    hash_password(ctx, password).await?
    }
  else
    {
    let hash = req_string(map, "password_hash")?;
    if !ovms_auth::drupal_hash_ok(hash)
      {
      return Err(validation("/password_hash", "The hash must be a 55-character Drupal $S$ hash with a count from 7 to 20."));
      }
    hash.to_string()
    };
  let email = opt_string(map, "email")?;
  if let Some(email) = email
    {
    check_email(email)?;
    }
  // The email is unique without regard to case (owner 2026-12-14); answer
  // the specific conflict instead of letting the index surface it as a
  // generic store conflict.
  if let Some(email) = email
    && ctx.services.store.get_user_by_email(email).await.is_ok()
    {
    return Err(conflict("email_taken", "That email address is already registered."));
    }
  let saved = ctx.services.kernel.registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: email.map(str::to_string),
    email_verified: opt_bool(map, "email_verified")?.unwrap_or(true),
    password_hash: Some(password_hash),
    must_change_password: opt_bool(map, "must_change_password")?.unwrap_or(false),
    disabled: opt_bool(map, "disabled")?.unwrap_or(false),
    is_admin: opt_bool(map, "admin")?.unwrap_or(false),
    // An administrator creates this account, so it is not self-registered
    // and the unverified purge never reaches it. It has no registration
    // address (SPEC §9.1: only the two self-registration paths set one).
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    })
    .await;
  let user = match saved
    {
    Ok(user) => user,
    Err(CoreError::Store(StoreError::Conflict)) => return Err(conflict("username_taken", "That username is already taken.")),
    Err(err) => return Err(core_problem(err)),
    };
  // Stage 5 / SPEC §9.1 "Account flags": an admin may create the account
  // with the moderator or support powers. Only `users.create` and
  // `user.update` set them, and both are admin operations, so a non-admin
  // caller is refused by the operation guard (`403` `forbidden`) before it
  // reaches the body. Absent keys leave the default `false`.
  //
  // Review P2-19: the store writes the user and the flags in two steps and
  // exposes no transaction that spans both. If the flag write fails, the
  // user just created is rolled back, so the caller never sees an account
  // that is missing the flags it asked for.
  let user = if map.contains_key("moderator") || map.contains_key("support")
    {
    let moderator = opt_bool(map, "moderator")?.unwrap_or(user.moderator);
    let support = opt_bool(map, "support")?.unwrap_or(user.support);
    match ctx.services.kernel.registry().set_user_flags(user.id, moderator, support).await
      {
      Ok(flagged) => flagged,
      Err(err) =>
        {
        if let Err(rollback) = ctx.services.kernel.registry().delete_user(user.id).await
          {
          tracing::error!(target: "http", "users.create flag write failed and the rollback failed, user={}: {rollback}", user.id);
          }
        return Err(core_problem(err));
        }
      }
    }
  else
    {
    user
    };
  // SPEC §9.1: the username in the location path is a percent-encoded path
  // segment, so a name with a space or `@` builds a valid URL.
  Ok(created(format!("/api/v2/users/{}", crate::v1::encode_path_segment(&user.username)), user_json(&user, totp_enabled(ctx, user.id).await)))
  }

/// `user.get` (admin): one account.
async fn user_get(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  Ok(ok(user_json(&user, totp_enabled(ctx, user.id).await)))
  }

/// `user.update` (admin): merge-patch an account (SPEC §8.4, audited).
async fn user_update(ctx: &Ctx<'_>, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["email", "email_verified", "admin", "disabled", "must_change_password", "password", "moderator", "support"])?;
  if map.is_empty()
    {
    return Err(validation("", "The patch is empty."));
    }
  let user = load_user(ctx, param(params, "username")?).await?;
  let email = match map.get("email")
    {
    None => user.email.clone(),
    Some(Value::Null) => None,
    Some(Value::String(email)) =>
      {
      check_email(email)?;
      Some(email.clone())
      }
    Some(_) => return Err(validation("/email", "Expected a string or null.")),
    };
  let email_verified = if !ctx.snap.email_verification
    {
    true
    }
  else if let Some(flag) = opt_bool(map, "email_verified")?
    {
    flag
    }
  else if map.contains_key("email")
    {
    false
    }
  else
    {
    user.email_verified
    };
  let is_admin = opt_bool(map, "admin")?.unwrap_or(user.is_admin);
  let disabled = opt_bool(map, "disabled")?.unwrap_or(user.disabled);
  let mut must_change = opt_bool(map, "must_change_password")?.unwrap_or(user.must_change_password);
  if user.is_admin && !user.disabled && (!is_admin || disabled) && other_admins(ctx, user.id).await? == 0
    {
    return Err(conflict("last_admin", "The last enabled administrator cannot be removed."));
    }
  if let Some(password) = opt_string(map, "password")?
    {
    if password.len() > 1024 || !password_ok(password, &user.username)
      {
      return Err(validation("/password", "The password must be at least 10 characters, must not equal the username, and must not start with the reserved prefix ovk_."));
      }
    ctx.services.auth.set_password(&user, password, None, unix_ms() / 1000).await.map_err(auth_problem)?;
    // SPEC §9.2: the admin password change revokes the v1 sessions too
    // (`set_password` revoked the legacy tokens).
    ctx.services.v1_sessions.drop_user(&user.username, |vehicle, peer| ctx.services.kernel.remove_peer(&user.username, vehicle, peer));
    if !map.contains_key("must_change_password")
      {
      must_change = false;
      }
    }
  let current = load_user(ctx, &user.username).await?;
  // SPEC §9.1/§9.2 (SB-6): an address the admin sets or vouches for is
  // proven; untouched, the stored proof stands.
  let email_proven = if map.contains_key("email") || map.contains_key("email_verified")
    {
    Some(email.is_some())
    }
  else
    {
    None
    };
  let saved = save_user(ctx, current.id, &UserUpdate
    {
    email,
    email_verified,
    email_proven,
    password_hash: current.password_hash.clone(),
    must_change_password: must_change,
    disabled,
    is_admin,
    updated_at: unix_ms(),
    last_login_at: current.last_login_at,
    })
    .await?;
  if disabled && !user.disabled
    {
    ctx.services.auth.disable_user(saved.id).await.map_err(auth_problem)?;
    // A v1 cookie is not a row in `sessions`, so the session revocation
    // above does not reach it (review 3, S5).
    ctx.services.v1_sessions.drop_user(&user.username, |vehicle, peer| ctx.services.kernel.remove_peer(&user.username, vehicle, peer));
    // SPEC §8.4: disabling a grantee ends the grants they hold. The registry
    // dropped them; the subscriptions end here, the same way a revoke does.
    for vehicle in ctx.services.kernel.registry().drop_grantee_grants(saved.id)
      {
      end_grant_access(ctx, &user.username, &vehicle);
      }
    }
  let saved = load_user(ctx, &user.username).await?;
  // Stage 5 / SPEC §9.1 "Account flags": only an admin changes them, and
  // `user.update` is an admin operation, so a non-admin caller is refused by
  // the operation guard (`403` `forbidden`) before it reaches the body. An
  // absent key leaves the stored flag.
  let saved = if map.contains_key("moderator") || map.contains_key("support")
    {
    let moderator = opt_bool(map, "moderator")?.unwrap_or(saved.moderator);
    let support = opt_bool(map, "support")?.unwrap_or(saved.support);
    // SPEC §30 D11: a support flag that goes from true to false revokes the
    // account's ticket grants (inside `set_user_flags`); the subscriptions
    // on those vehicles end here at once, as a revoke does (SPEC §8.4).
    let ticket_vehicles = if saved.support && !support
      {
      ctx.services.kernel.registry().grants_for_grantee(saved.id).iter()
        .filter(|grant| grant.ticket_id.is_some() && grant.revoked_at.is_none() && grant.expires_at > unix_ms())
        .map(|grant| grant.vehicle_key.clone())
        .collect::<Vec<_>>()
      }
    else
      {
      Vec::new()
      };
    let saved = ctx.services.kernel.registry().set_user_flags(saved.id, moderator, support).await.map_err(core_problem)?;
    for vehicle in ticket_vehicles
      {
      end_grant_access(ctx, &saved.username, &vehicle);
      }
    saved
    }
  else
    {
    saved
    };
  Ok(ok(user_json(&saved, totp_enabled(ctx, saved.id).await)))
  }

/// SPEC §9.1: `me.delete` deletes the caller's own account through the same
/// cascade as `user.delete`. A recent re-authentication is needed first
/// (SPEC §9.2): an API key keeps its `403` `forbidden`, an old session gets
/// `403` `reauth_required` and calls `auth.reauth` first.
async fn me_delete(ctx: &Ctx<'_>, caller: &Caller) -> Result<Answer, Problem>
  {
  require_recent(caller).map_err(|err| decide_problem(err, "me.delete"))?;
  let user = self_user(ctx, caller).await?;
  if user.is_admin && !user.disabled && other_admins(ctx, user.id).await? == 0
    {
    return Err(conflict("last_admin", "The last enabled administrator cannot be removed."));
    }
  // A cookie caller loses the cookie with the account: the 204 carries the
  // same `Set-Cookie` clear header `me.sessions.delete` sends when the
  // caller deletes their own cookie session (SPEC §9.1, round A5-2).
  let cookie_caller = caller.credential_id.starts_with("session:");
  ctx.services.auth.delete_user(user.id, "self").await.map_err(auth_problem)?;
  let mut answer = no_content();
  if cookie_caller
    {
    answer.cookie = Some(SessionCookie::Clear);
    }
  Ok(answer)
  }

/// `user.delete` (admin): delete the account and end its sessions; the
/// last enabled admin is protected.
async fn user_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  if user.is_admin && !user.disabled && other_admins(ctx, user.id).await? == 0
    {
    return Err(conflict("last_admin", "The last enabled administrator cannot be removed."));
    }
  let by = username_of(caller)?.to_string();
  ctx.services.auth.delete_user(user.id, &by).await.map_err(auth_problem)?;
  Ok(no_content())
  }

/// The push delivery service, or `unavailable` when the server has not
/// started it.
fn running_push(ctx: &Ctx<'_>) -> Result<ovms_push::Push, Problem>
  {
  ctx.services.push.load_full().as_ref().clone().ok_or_else(|| unavailable("Push delivery is not running."))
  }

/// The `phones` object of the broadcast state (SPEC §33.12, contract
/// `PushBroadcastState.phones`).
fn phones_json(counts: ovms_push::PhoneCounts) -> Value
  {
  json!
    ({
    "total": counts.total,
    "apns": counts.apns,
    "fcm": counts.fcm,
    "expo": counts.expo,
    "not_configured": counts.not_configured,
    })
  }

/// The `last` object of the broadcast state (SPEC §33.12).
fn progress_json(progress: ovms_push::Progress) -> Value
  {
  json!
    ({
    "type": progress.kind,
    "total": progress.total,
    "sent": progress.sent,
    "failed": progress.failed,
    "started_at": rfc3339(progress.started_at),
    "finished_at": progress.finished_at.map(rfc3339),
    "by": progress.by,
    })
  }

/// The refusal codes of a broadcast that did not start (SPEC §33.12).
fn broadcast_problem(error: ovms_push::BroadcastError) -> Problem
  {
  match error
    {
    ovms_push::BroadcastError::Running => conflict("broadcast_running", "A broadcast is still running."),
    ovms_push::BroadcastError::Empty => conflict("broadcast_empty", "No phone would be reached."),
    ovms_push::BroadcastError::Store(err) => store_problem(err),
    }
  }

/// `admin.push.broadcast.create` (admin): start one broadcast (SPEC §33.12).
/// The answer is the state taken at the start; the message then runs in the
/// background.
async fn broadcast_create(ctx: &Ctx<'_>, caller: &Caller, body: &Value) -> Result<Answer, Problem>
  {
  let map = object(body, &["type", "text"])?;
  let kind = ovms_push::BroadcastKind::of(req_string(map, "type")?)
    .ok_or_else(|| validation("/type", "The type is not one of info, alert."))?;
  let text = req_string(map, "text")?;
  // SPEC §33.12: 1 to 1,000 characters, several lines allowed.
  let chars = text.chars().count();
  if text.trim().is_empty() || chars > ovms_push::TEXT_MAX_CHARS
    {
    return Err(validation("/text", format!("The text is 1 to {} characters.", ovms_push::TEXT_MAX_CHARS)));
    }
  let by = username_of(caller)?.to_string();
  let push = running_push(ctx)?;
  let started = push.broadcast_start(kind, text.to_string(), &by).await.map_err(broadcast_problem)?;
  // SPEC §33.12: each car the broadcast goes to lists the message.
  let note = match kind
    {
    ovms_push::BroadcastKind::Info => NotifyKind::Info,
    ovms_push::BroadcastKind::Alert => NotifyKind::Alert,
    };
  ctx.services.kernel.record_broadcast(&started.vehicles, note, text, started.progress.started_at);
  Ok(Answer
    {
    status: 202,
    body: json!({"phones": phones_json(started.phones), "last": progress_json(started.progress)}),
    location: None,
    cookie: None,
    })
  }

/// `admin.push.broadcast.get` (admin): the broadcast state (SPEC §33.12).
async fn broadcast_get(ctx: &Ctx<'_>) -> Result<Answer, Problem>
  {
  let push = running_push(ctx)?;
  let phones = push.broadcast_phones().await.map_err(store_problem)?;
  let last = push.broadcast_last().map(progress_json).unwrap_or(Value::Null);
  Ok(ok(json!({"phones": phones_json(phones), "last": last})))
  }

/// `admin.vehicles.list` (admin): every vehicle, filtered, sorted and
/// paged (SPEC §8.4).
async fn admin_vehicles(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  // SPEC §8.4 (owner 2026-12-19): `offset` and `cursor` are exclusive.
  if params.get("offset").is_some() && params.get("cursor").is_some()
    {
    return Err(validation("/params/offset", "Give offset or cursor, not both."));
    }
  if params.get("offset").is_some() || params.get("status").is_some() || params.get("sort").is_some() || params.get("order").is_some()
    {
    return admin_vehicles_offset(ctx, caller, params).await;
    }
  let owner = match params.get("username")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(name)) =>
      {
      // "Only vehicles of this user": an unknown name matches nothing, so
      // the answer is an empty list, not a 404 for the filter value.
      match ctx.services.store.get_user_by_username(name).await
        {
        Ok(user) => Some(user.id),
        Err(StoreError::NotFound) => return page_counted(ctx, Vec::new(), params, 0),
        Err(err) => return Err(store_problem(err)),
        }
      }
    Some(_) => return Err(validation("/params/username", "Expected a string.")),
    };
  let query = search_query(params)?;
  let rows = ctx.services.store.list_vehicles().await.map_err(store_problem)?;
  // The owner's username and email are part of the `q` search, so the
  // accounts are read once when a query is given (SPEC §8.4, decision 19).
  let mut owners: HashMap<i64, (String, Option<String>)> = HashMap::new();
  if query.is_some()
    {
    for user in ctx.services.store.list_users().await.map_err(store_problem)?
      {
      owners.insert(user.id, (user.username, user.email));
      }
    }
  let mut listed = Vec::new();
  for row in rows
    {
    if let Some(owner_id) = owner
      && row.owner_id != owner_id
      {
      continue;
      }
    if let Some(query) = &query
      {
      let owner = owners.get(&row.owner_id);
      let mut haystack = vec![row.vehicle_id.clone(), row.phone.clone()];
      if let Some(name) = &row.name
        {
        haystack.push(name.clone());
        }
      if let Some((username, email)) = owner
        {
        haystack.push(username.clone());
        if let Some(email) = email
          {
          haystack.push(email.clone());
          }
        }
      if !haystack.iter().any(|text| text.to_lowercase().contains(query.as_str()))
        {
        continue;
        }
      }
    listed.push((row.vehicle_id.to_ascii_lowercase(), render_vehicle(ctx, caller, &row).await?));
    }
  let total = listed.len();
  page_counted(ctx, listed, params, total)
  }

/// The offset page of `admin.vehicles.list`. `q`, `username`, `status`,
/// `sort` and `order` run in the database (SPEC §8.4). `online` is the
/// connection state the server holds in memory, so the connected vehicle ids
/// are passed into the query; `total` stays exact.
async fn admin_vehicles_offset(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let (limit, offset) = page_window(ctx, params)?;
  let owner_id = match params.get("username")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(name)) => match ctx.services.store.get_user_by_username(name).await
      {
      Ok(user) => Some(user.id),
      Err(StoreError::NotFound) => return offset_page(Vec::new(), 0, offset, limit),
      Err(err) => return Err(store_problem(err)),
      },
    Some(_) => return Err(validation("/params/username", "Expected a string.")),
    };
  let status = vehicle_status(params)?;
  // `online` keeps the connected ids; `offline` drops them. The other
  // statuses do not look at the connection state.
  let online = match status
    {
    VehicleStatus::Online => Some(online_vehicle_ids(ctx)),
    VehicleStatus::Offline => Some(online_vehicle_ids(ctx)),
    _ => None,
    };
  let query = VehicleQuery
    {
    q: search_query(params)?,
    owner_id,
    status,
    online,
    sort: vehicle_sort(params)?,
    order: list_order(params)?,
    limit: limit as i64,
    offset: offset as i64,
    };
  let page = ctx.services.store.search_vehicles(&query).await.map_err(store_problem)?;
  let total = page.total.max(0) as usize;
  let mut items = Vec::with_capacity(page.items.len());
  for row in &page.items
    {
    items.push(render_vehicle(ctx, caller, row).await?);
    }
  offset_page(items, total, offset, limit)
  }

/// The vehicle ids a module is connected to, read from the in-memory hubs.
/// `online` is connection state, not a stored column (SPEC §8.4).
fn online_vehicle_ids(ctx: &Ctx<'_>) -> Vec<String>
  {
  let mut ids = Vec::new();
  for (username, vehicle) in ctx.services.kernel.hubs().vehicles()
    {
    if ctx.services.kernel.hubs().presence(&username, &vehicle).uplink != UplinkKind::None
      {
      ids.push(vehicle);
      }
    }
  ids.sort();
  ids.dedup();
  ids
  }

/// `filter` of `users.list`: `admin`, `disabled`, `no_email`, or absent.
fn user_filter(params: &Value) -> Result<UserFilter, Problem>
  {
  match word_param(params, "filter", &["admin", "disabled", "no_email"])?
    {
    None => Ok(UserFilter::All),
    Some("admin") => Ok(UserFilter::Admin),
    Some("disabled") => Ok(UserFilter::Disabled),
    _ => Ok(UserFilter::NoEmail),
    }
  }

/// `sort` of `users.list`. Absent is `username`.
fn user_sort(params: &Value) -> Result<UserSort, Problem>
  {
  match word_param(params, "sort", &["username", "email", "created", "last_login"])?
    {
    None | Some("username") => Ok(UserSort::Username),
    Some("email") => Ok(UserSort::Email),
    Some("created") => Ok(UserSort::Created),
    _ => Ok(UserSort::LastLogin),
    }
  }

/// `status` of `admin.vehicles.list`: `online`, `offline`, `disabled`, or absent.
fn vehicle_status(params: &Value) -> Result<VehicleStatus, Problem>
  {
  match word_param(params, "status", &["online", "offline", "disabled"])?
    {
    None => Ok(VehicleStatus::All),
    Some("online") => Ok(VehicleStatus::Online),
    Some("offline") => Ok(VehicleStatus::Offline),
    _ => Ok(VehicleStatus::Disabled),
    }
  }

/// `sort` of `admin.vehicles.list`. Absent is `id`.
fn vehicle_sort(params: &Value) -> Result<VehicleSort, Problem>
  {
  match word_param(params, "sort", &["id", "name", "owner", "last_seen"])?
    {
    None | Some("id") => Ok(VehicleSort::Id),
    Some("name") => Ok(VehicleSort::Name),
    Some("owner") => Ok(VehicleSort::Owner),
    _ => Ok(VehicleSort::LastSeen),
    }
  }

/// `order`: `asc` (the default) or `desc`.
fn list_order(params: &Value) -> Result<ListOrder, Problem>
  {
  match word_param(params, "order", &["asc", "desc"])?
    {
    Some("desc") => Ok(ListOrder::Desc),
    _ => Ok(ListOrder::Asc),
    }
  }

/// A query word from a fixed set. Absent is fine; anything else is a
/// validation error naming the parameter.
fn word_param<'a>(params: &'a Value, name: &str, allowed: &[&str]) -> Result<Option<&'a str>, Problem>
  {
  match params.get(name)
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if allowed.contains(&text.as_str()) => Ok(Some(text.as_str())),
    _ => Err(validation(&format!("/params/{name}"), format!("{name} must be one of {}.", allowed.join(", ")))),
    }
  }

/// `limit` and `offset` of an offset page. A subscription snapshot is not
/// paged: it asks for every matching row.
fn page_window(ctx: &Ctx<'_>, params: &Value) -> Result<(usize, usize), Problem>
  {
  if ctx.unpaged
    {
    return Ok((i64::MAX as usize, 0));
    }
  Ok((limit_of(params)?, offset_of(params)?))
  }

/// The offset envelope. `next_cursor` stays, so a caller that follows it
/// still works; it names the last row of this page.
fn offset_page(items: Vec<Value>, total: usize, offset: usize, _limit: usize) -> Result<Answer, Problem>
  {
  let end = offset.saturating_add(items.len());
  let next = if end < total && !items.is_empty()
    {
    Value::String(encode_cursor(&sort_key_of(items.last())))
    }
  else
    {
    Value::Null
    };
  Ok(ok(json!({"items": items, "next_cursor": next, "total": total})))
  }

/// The cursor key of a row: its `username` or its `id`, lower-cased, which
/// is what the cursor path compares. An offset page's cursor is only a
/// convenience; the offset itself is how the UI jumps.
fn sort_key_of(item: Option<&Value>) -> String
  {
  item.and_then(|value| value.get("username").or_else(|| value.get("id"))).and_then(Value::as_str).unwrap_or("").to_ascii_lowercase()
  }

/// The `q` search parameter (SPEC §8.4, decision 19 G3): a case-insensitive
/// substring, at most 64 characters; an empty value is no filter. The
/// comparison lower-cases with the stored keys.
fn search_query(params: &Value) -> Result<Option<String>, Problem>
  {
  match params.get("q")
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if text.is_empty() => Ok(None),
    Some(Value::String(text)) if text.chars().count() <= 64 => Ok(Some(text.to_lowercase())),
    Some(_) => Err(validation("/params/q", "The search text is too long.")),
    }
  }

/// `user.keys.list` (admin): an account's API keys.
async fn user_keys_list(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  keys_page(ctx, &user, params).await
  }

/// `user.keys.delete` (admin): revoke one of an account's API keys.
async fn user_keys_delete(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  delete_key(ctx, &user, param(params, "key_id")?).await
  }

/// SPEC §9.2 (decision 19, G7): the admin's view of a user's sign-in
/// sessions. The same members as `me.sessions.list`; `current` is always
/// `false`; newest `last_used_at` first.
async fn user_sessions_list(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  let rows = ctx.services.store.list_sessions_for_user(user.id).await.map_err(store_problem)?;
  // The admin view: `current` is always false, whoever calls.
  let listed = sessions_rows(None, rows, true);
  page(ctx, listed, params)
  }

/// SPEC §9.2 (decision 19, G7): revoke one of the user's sessions, with the
/// same effects as `me.sessions.delete`. An id of another user is `404`.
/// One INFO audit line names the admin, the user and the session id.
async fn user_sessions_delete(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  let id = param(params, "session_id")?;
  let rows = ctx.services.store.list_sessions_for_user(user.id).await.map_err(store_problem)?;
  let Some(row) = rows.iter().find(|row| row.id == id)
  else
    {
    return Err(not_found("The session does not exist."));
    };
  revoke_session(ctx, user.id, row).await?;
  tracing::info!(target: "audit", user = %user.username, session = %escape_peer_text(id), "admin revoked a session");
  Ok(no_content())
  }

/// SPEC §9.2 (decision 19, G7): clear a user's TOTP — the secret, any
/// pending enrolment and the recovery codes go with the row, so the user
/// signs in with the password alone. `204` also when there was no TOTP. It
/// leaves the sessions alone. One INFO audit line names the admin and the
/// user.
async fn user_totp_reset(ctx: &Ctx<'_>, params: &Value) -> Result<Answer, Problem>
  {
  let user = load_user(ctx, param(params, "username")?).await?;
  // Deleting the row covers both states: an enabled secret and a pending
  // enrolment are one row. A user without TOTP answers 204 all the same.
  let _ = ctx.services.store.delete_totp(user.id).await;
  tracing::info!(target: "audit", user = %user.username, "admin reset TOTP");
  Ok(no_content())
  }

/// The access/refresh token pair of a signed-in user, with the admin scope
/// for an admin account.
async fn token_pair(ctx: &Ctx<'_>, user: &User) -> Result<Value, Problem>
  {
  token_pair_at(ctx, user, Some(unix_ms() / 1000)).await
  }

/// The token pair of SPEC §33.3: the same scope as `auth.login`, a new
/// refresh family, and the `auth_time` of the web session that approved
/// the code.
async fn token_pair_at(ctx: &Ctx<'_>, user: &User, auth_time: Option<i64>) -> Result<Value, Problem>
  {
  let scope = if user.is_admin
    {
    "read command vehicle push admin"
    }
  else
    {
    "read command vehicle"
    };
  let (refresh, family) = ctx.services.auth.issue_refresh(user.id, ctx.ip, &stored_agent(ctx.user_agent)).await.map_err(auth_problem)?;
  let access = ctx.services.auth.issue_jwt_for(&user.username, scope, Some(&family), auth_time).map_err(auth_problem)?;
  Ok(pair_json(&access, &refresh, scope))
  }

/// SPEC §14: the stored `User-Agent` is cut at 256 octets at a UTF-8
/// boundary, with control characters removed. The client address is kept
/// as the router computed it, after trusted proxies.
fn stored_agent(raw: Option<&str>) -> String
  {
  let text = raw.unwrap_or("");
  let mut cut = text.len().min(256);
  while cut > 0 && !text.is_char_boundary(cut)
    {
    cut -= 1;
    }
  text[..cut].chars().filter(|ch| !ch.is_control()).collect()
  }

/// The token-pair response body (SPEC §9.1 lifetimes).
fn pair_json(access: &Secret, refresh: &Secret, scope: &str) -> Value
  {
  json!(
    {
    "access_token": access.expose(),
    "token_type": "Bearer",
    "expires_in": 900,
    "refresh_token": refresh.expose(),
    "refresh_expires_in": 2_592_000,
    "scope": scope,
    })
  }

/// The account's JSON body, TOTP state included.
fn user_json(user: &User, totp_enabled: bool) -> Value
  {
  json!(
    {
    "username": user.username,
    "email": user.email,
    "email_verified": user.email_verified,
    "admin": user.is_admin,
    // Stage 5 / SPEC §9.1 "Account flags": `user.get`, `users.list` and
    // `me.get` return them.
    "moderator": user.moderator,
    "support": user.support,
    "disabled": user.disabled,
    "must_change_password": user.must_change_password,
    "has_password": user.password_hash.is_some(),
    "totp_enabled": totp_enabled,
    "created_at": rfc3339(user.created_at),
    "last_login_at": user.last_login_at.map(rfc3339),
    })
  }

/// One API key's JSON body; the token itself is never sent back.
fn key_json(key: &ApiKey, username: &str) -> Value
  {
  json!(
    {
    "id": key.id,
    "name": key.name,
    "permissions": key.permissions,
    "format": key.format.as_str(),
    "created_at": rfc3339(key.created_at),
    "last_used_at": key.last_used_at.map(rfc3339),
    "username": username,
    })
  }

/// One command row: its state, the command text and the module's answer.
pub(crate) fn command_json(view: &CommandView) -> Value
  {
  let mut body = json!(
    {
    "id": view.id.to_string(),
    "vehicle": view.vehicle_id,
    "username": view.username,
    "interface": view.interface,
    "state": view.state.as_str(),
    "created_at": rfc3339(view.created_at),
    "updated_at": rfc3339(view.updated_at),
    });
  if let Some(text) = &view.text
    {
    body["text"] = json!(text);
    }
  if let Some(code) = view.code
    {
    body["code"] = json!(code);
    }
  if let Some(params) = &view.params
    {
    body["params"] = json!(params);
    }
  if view.state != CommandState::Pending
    {
    if let Some(result) = view.result
      {
      body["result"] = json!(result);
      }
    body["output"] = json!(line_breaks(&view.output));
    }
  body
  }

/// MP modules end the lines of a reply with CR (LF ends the protocol line);
/// the API gives LF line ends whatever the uplink (owner, 2026-12-19).
/// Normalises CR and CRLF line ends to LF for a module summary's text.
fn line_breaks(text: &str) -> String
  {
  text.replace("\r\n", "\n").replace('\r', "\n")
  }

/// A vehicle's JSON body: identity, owner, connection state, and the
/// metrics summary for a viewer with access.
async fn render_vehicle(ctx: &Ctx<'_>, caller: &Caller, row: &Vehicle) -> Result<Value, Problem>
  {
  let owner = owner_name(ctx, row).await;
  let show = is_admin(ctx, caller) || caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case(&owner));
  let mut body = json!(
    {
    "id": row.vehicle_id,
    "name": row.name,
    "username": owner,
    "disabled": row.disabled,
    "created_at": rfc3339(row.created_at),
    "connection": connection_json(ctx, &owner, &row.vehicle_id, show),
    });
  // SPEC §33.5: the car type, the value of the metric `v.type`, live or
  // persisted (SPEC §7.6). A metric that is missing or empty is `null`.
  body["vehicle_type"] = live_metric_json(ctx, &owner, &row.vehicle_id, "v.type");
  // SPEC §33.14: everyone who sees the vehicle sees it as its owner drew it.
  body["appearance"] = json!(
    {
    "model": row.appearance.model,
    "paint": row.appearance.paint,
    "wheels": row.appearance.wheels,
    });
  // SPEC §9.1: `phone` is the module's SIM number. Only the owner and an
  // admin see it; a grantee and a public DEMO viewer do not (review L1).
  if show
    {
    body["phone"] = json!(row.phone);
    }
  // SPEC §8.4 "Lists": `access` says how the caller reaches the vehicle, and
  // a grant also carries `grant {id, perms, expires_at, owner}`.
  match reach(ctx, caller, &row.vehicle_id)
    {
    Access::Owner =>
      {
      body["access"] = json!("owner");
      body["vin"] = live_metric_json(ctx, &owner, &row.vehicle_id, "v.vin");
      }
    Access::Admin =>
      {
      body["access"] = json!("admin");
      body["vin"] = live_metric_json(ctx, &owner, &row.vehicle_id, "v.vin");
      }
    Access::Grant(grant) =>
      {
      body["access"] = json!("grant");
      body["grant"] = json!(
        {
        "id": grant.id,
        "perms": grant.perms,
        "expires_at": rfc3339(grant.expires_at),
        "owner": grant.owner,
        });
      // SPEC §33.5: a grantee gets the VIN too.
      body["vin"] = live_metric_json(ctx, &owner, &row.vehicle_id, "v.vin");
      }
    // SPEC §33.5: a public viewer of the demo car gets the type but not the
    // VIN: the member is left out, not `null`.
    Access::None => {}
    }
  Ok(body)
  }

/// One metric's value as JSON, straight from the live store: the stored
/// value, or `null` when the vehicle has none (SPEC §33.5). The persisted
/// metrics of an offline module sit in the same store (SPEC §7.6).
fn live_metric_json(ctx: &Ctx<'_>, owner: &str, vehicle: &str, name: &str) -> Value
  {
  let Some(path) = ovms_core::metric_name_to_path(name)
    else
    {
    return Value::Null;
    };
  match ctx.services.kernel.live().metric(owner, vehicle, &path)
    {
    Some(entry) if !entry.value.is_empty() => Value::String(entry.value),
    _ => Value::Null,
    }
  }

/// The `metrics` array of one `vehicles.list` row: the asked metrics the
/// vehicle has, in the order asked, each `{name, value, updated, stale}`
/// without `source` (SPEC §33.5).
fn asked_metrics(ctx: &Ctx<'_>, owner: &str, vehicle: &str, names: &[String]) -> Value
  {
  let mut rows = Vec::new();
  for name in names
    {
    let Some(path) = ovms_core::metric_name_to_path(name)
      else
      {
      continue;
      };
    let Some(entry) = ctx.services.kernel.live().metric(owner, vehicle, &path)
      else
      {
      continue;
      };
    rows.push(json!(
      {
      "name": name,
      "value": entry.value,
      "updated": rfc3339(entry.updated),
      "stale": entry.stale,
      }));
    }
  Value::Array(rows)
  }

/// The `connection` object of a rendered vehicle: uplink kind, the module
/// address (owner and admin only), and the app count.
fn connection_json(ctx: &Ctx<'_>, username: &str, vehicle: &str, show_address: bool) -> Value
  {
  let presence = ctx.services.kernel.hubs().presence(username, vehicle);
  let kind = match presence.uplink
    {
    UplinkKind::None => "none",
    UplinkKind::Mp => "mp",
    UplinkKind::Mqtt => "mqtt",
    };
  let link = match presence.uplink
    {
    UplinkKind::Mp => presence.mp.as_ref(),
    UplinkKind::Mqtt => presence.mqtt.as_ref(),
    UplinkKind::None => None,
    };
  let mut uplink = json!({"kind": kind, "disconnected_at": ctx.services.kernel.hubs().disconnected_at(username, vehicle).map(rfc3339).map(Value::String).unwrap_or(Value::Null)});
  if let Some(link) = link
    {
    uplink["connected_at"] = json!(rfc3339(link.connected_at));
    uplink["last_message_at"] = json!(rfc3339(link.last_message_at));
    if show_address && presence.uplink == UplinkKind::Mp && let Some(address) = &link.peer
      {
      uplink["address"] = json!(address);
      }
    }
  else if let Some(at) = ctx.services.kernel.hubs().last_offline_at(username, vehicle)
    {
    // The module has spoken and gone: the timestamp stays (contract
    // `Uplink.last_message_at`). A vehicle that never connected has none.
    uplink["last_message_at"] = json!(rfc3339(at));
    }
  json!(
    {
    "online": presence.uplink != UplinkKind::None,
    "uplink": uplink,
    "app_count": ctx.services.kernel.hubs().app_peer_count(username, vehicle),
    })
  }

/// The metric source's stream name (SPEC §7.1).
fn source_name(source: Source) -> &'static str
  {
  match source
    {
    Source::Mp => "mp",
    Source::Mqtt => "mqtt",
    Source::Democar => "demo",
    Source::Server => "server",
    Source::Store => "store",
    }
  }

/// The vehicle owner's username, from the live registry or the store.
async fn owner_name(ctx: &Ctx<'_>, row: &Vehicle) -> String
  {
  if let Some(cached) = ctx.services.kernel.registry().vehicle(&row.vehicle_id)
    {
    return cached.owner_username;
    }
  ctx.services.store.get_user(row.owner_id).await.ok().map(|user| user.username).unwrap_or_default()
  }

/// An account's API keys as a paged answer (shared by `me.keys.*` and
/// `user.keys.*`).
async fn keys_page(ctx: &Ctx<'_>, user: &User, params: &Value) -> Result<Answer, Problem>
  {
  let keys = ctx.services.store.list_api_keys(user.id).await.map_err(store_problem)?;
  let rows = keys.into_iter().map(|key| (key.id.clone(), key_json(&key, &user.username))).collect();
  page(ctx, rows, params)
  }

/// Revokes one API key and drops the user's v1 cookies (review 3, S5).
async fn delete_key(ctx: &Ctx<'_>, user: &User, id: &str) -> Result<Answer, Problem>
  {
  let keys = ctx.services.store.list_api_keys(user.id).await.map_err(store_problem)?;
  if !keys.iter().any(|key| key.id == id)
    {
    return Err(not_found("The API key does not exist."));
    }
  ctx.services.kernel.revoke_api_key(id).await.map_err(core_problem)?;
  // A v1 cookie obtained with this token keeps working until resume re-reads
  // the token row. Drop the user's cookies now as well (review 3, S5).
  ctx.services.v1_sessions.drop_user(&user.username, |vehicle, peer| ctx.services.kernel.remove_peer(&user.username, vehicle, peer));
  Ok(no_content())
  }

/// Argon2id hashing on the auth pool, so a slow hash never stalls a handler.
async fn hash_password(ctx: &Ctx<'_>, password: &str) -> Result<String, Problem>
  {
  let hasher = ctx.services.auth.hasher().clone();
  let password = password.to_string();
  match ctx.services.auth.hasher().run(move || hasher.hash(&password)).await
    {
    Ok(Ok(hash)) => Ok(hash),
    Ok(Err(err)) | Err(err) => Err(auth_problem(err)),
    }
  }

/// Applies a user update through the registry.
async fn save_user(ctx: &Ctx<'_>, id: i64, patch: &UserUpdate) -> Result<User, Problem>
  {
  ctx.services.kernel.registry().update_user(id, patch).await.map_err(core_problem)
  }

/// How many other enabled admins exist: the last-admin guard.
async fn other_admins(ctx: &Ctx<'_>, user_id: i64) -> Result<usize, Problem>
  {
  let users = ctx.services.store.list_users().await.map_err(store_problem)?;
  Ok(users.iter().filter(|user| user.id != user_id && user.is_admin && !user.disabled).count())
  }

/// The account of the signed-in caller.
async fn self_user(ctx: &Ctx<'_>, caller: &Caller) -> Result<User, Problem>
  {
  load_user(ctx, username_of(caller)?).await
  }

/// One account by username, case-insensitive.
async fn load_user(ctx: &Ctx<'_>, username: &str) -> Result<User, Problem>
  {
  match ctx.services.store.get_user_by_username(username).await
    {
    Ok(user) => Ok(user),
    Err(StoreError::NotFound) => Err(not_found("The user does not exist.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// The `totp_enabled` flag of a user payload. The flag is display-only, so
/// a store error reads as "not enabled".
/// Whether the account has TOTP enabled.
async fn totp_enabled(ctx: &Ctx<'_>, user_id: i64) -> bool
  {
  matches!(ctx.services.store.get_totp(user_id).await, Ok(row) if row.enabled)
  }

/// A vehicle row the caller may read: owner, admin, grantee or the public
/// demo car.
async fn readable_vehicle(ctx: &Ctx<'_>, caller: &Caller, id: &str) -> Result<Vehicle, Problem>
  {
  let cached = cached_vehicle(ctx, id)?;
  if !can_view(ctx, caller, &cached)
    {
    return Err(not_found("The vehicle does not exist."));
    }
  vehicle_row(ctx, &cached.vehicle_id).await
  }

/// The cached vehicle when the caller is its owner or an admin.
fn writable_cached(ctx: &Ctx<'_>, caller: &Caller, id: &str) -> Result<ovms_core::CachedVehicle, Problem>
  {
  let cached = cached_vehicle(ctx, id)?;
  if is_admin(ctx, caller) || is_owner(caller, &cached)
    {
    Ok(cached)
    }
  else
    {
    Err(not_found("The vehicle does not exist."))
    }
  }

/// The registry's cached vehicle, or `not_found`.
fn cached_vehicle(ctx: &Ctx<'_>, id: &str) -> Result<ovms_core::CachedVehicle, Problem>
  {
  ctx.services.kernel.registry().vehicle(id).ok_or_else(|| not_found("The vehicle does not exist."))
  }

/// The stored vehicle row, or `not_found`.
async fn vehicle_row(ctx: &Ctx<'_>, id: &str) -> Result<Vehicle, Problem>
  {
  match ctx.services.store.get_vehicle(id).await
    {
    Ok(row) => Ok(row),
    Err(StoreError::NotFound) => Err(not_found("The vehicle does not exist.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// Whether the caller may see the vehicle at all: an enabled vehicle with
/// an enabled owner, plus the owner, an admin, or the public demo car.
fn can_view(ctx: &Ctx<'_>, caller: &Caller, vehicle: &ovms_core::CachedVehicle) -> bool
  {
  let owner_disabled = ctx.services.kernel.registry().user(&vehicle.owner_username).is_some_and(|user| user.disabled);
  if vehicle.disabled || owner_disabled
    {
    return is_admin(ctx, caller);
    }
  is_admin(ctx, caller) || is_owner(caller, vehicle) || (ctx.snap.democar_public && vehicle.vehicle_id.eq_ignore_ascii_case(DEMO_VEHICLE))
  }

/// Whether the caller's username is the vehicle's owner.
fn is_owner(caller: &Caller, vehicle: &ovms_core::CachedVehicle) -> bool
  {
  caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case(&vehicle.owner_username))
  }

/// Whether the caller is an API key of an admin user (SPEC §30 D6). The
/// dispatch guard lets such a key through, so the handler can answer 403
/// instead of the stranger's 404.
fn admin_key_user(ctx: &Ctx<'_>, caller: &Caller) -> bool
  {
  let Principal::ApiKey { username, .. } = &caller.principal
  else
    {
    return false;
    };
  ctx.services.kernel.registry().user(username).is_some_and(|user| user.is_admin && !user.disabled)
  }

/// The refusal for a password operation on a vehicle that is not the
/// caller's. An administrator whose API key lacks the `admin` permission is
/// refused as themselves (SPEC §8.4); anyone else cannot tell the vehicle
/// exists.
fn password_refusal(ctx: &Ctx<'_>, caller: &Caller) -> Problem
  {
  // SPEC §30 D6: an administrator whose credential lacks the `admin`
  // permission (an API key, or a token issued with a narrower scope) is
  // refused as themselves (403), not hidden behind the 404 a stranger gets.
  // `is_admin` already demands the permission; this only picks the answer.
  let admin_user = match &caller.principal
    {
    Principal::ApiKey { username, .. } | Principal::User { username } => ctx.services.kernel.registry().user(username).is_some_and(|user| user.is_admin && !user.disabled),
    _ => false,
    };
  if admin_user
    {
    forbidden("forbidden", "An administrator's key needs the admin permission for another user's vehicle.")
    }
  else
    {
    not_found("The vehicle does not exist.")
    }
  }

/// Whether the body's username is the reserved `democar.owner` (SPEC §15).
fn reserved_owner(ctx: &Ctx<'_>, body: &Value) -> bool
  {
  let Some(name) = body.get("username").and_then(|value| value.as_str())
  else
    {
    return false;
    };
  let reserved = ctx.snap.demo_owner.trim();
  !reserved.is_empty() && name.eq_ignore_ascii_case(reserved)
  }

/// Whether the credential is an admin session, JWT or API key (SPEC §8.4).
fn is_admin(ctx: &Ctx<'_>, caller: &Caller) -> bool
  {
  match &caller.principal
    {
    Principal::ApiKey
      {
      username,
      permissions,
      ..
      } => permissions.iter().any(|item| item == "admin") && ctx.services.kernel.registry().user(username).is_some_and(|user| user.is_admin && !user.disabled),
    Principal::User
      {
      username,
      } => ctx.services.kernel.registry().user(username).is_some_and(|user| user.is_admin),
    Principal::Vehicle
      {
      ..
      } => false,
    }
  }

/// `forbidden` unless the caller is an admin.
fn require_admin(ctx: &Ctx<'_>, caller: &Caller) -> Result<(), Problem>
  {
  if is_admin(ctx, caller)
    {
    Ok(())
    }
  else
    {
    Err(forbidden("forbidden", "An administrator is required."))
    }
  }

/// The caller's username, or `forbidden` for a credential without one.
pub(crate) fn username_of(caller: &Caller) -> Result<&str, Problem>
  {
  caller.principal.username().ok_or_else(|| forbidden("forbidden", "This credential has no user."))
  }

/// `unauthenticated` unless a caller is present.
fn need(caller: Option<&Caller>) -> Result<&Caller, Problem>
  {
  caller.ok_or_else(|| unauthorized("unauthenticated", "Sign in is required.", false))
  }

/// A paged answer without a known total: `items` and the next cursor.
fn page(ctx: &Ctx<'_>, rows: Vec<(String, Value)>, params: &Value) -> Result<Answer, Problem>
  {
  page_counted(ctx, rows, params, usize::MAX)
  }

/// The paged envelope. `total` is the number of matching rows over all
/// pages; it rides the answer only when the contract carries it
/// (`users.list` and `admin.vehicles.list`, SPEC §8.4 decision 19 G3).
fn page_counted(ctx: &Ctx<'_>, mut rows: Vec<(String, Value)>, params: &Value, total: usize) -> Result<Answer, Problem>
  {
  let (limit, cursor) = if ctx.unpaged
    {
    (usize::MAX, None)
    }
  else
    {
    (limit_of(params)?, cursor_of(params)?)
    };
  rows.sort_by(|left, right| left.0.cmp(&right.0));
  let start = if let Some(cursor) = cursor
    {
    let key = decode_cursor(&cursor)?;
    rows.iter().position(|(item, _)| item == &key).map(|index| index + 1).ok_or_else(|| validation("/params/cursor", "The cursor is not valid."))?
    }
  else
    {
    0
    };
  let end = start.saturating_add(limit).min(rows.len());
  let next = if end < rows.len()
    {
    Value::String(encode_cursor(&rows[end - 1].0))
    }
  else
    {
    Value::Null
    };
  let items: Vec<Value> = rows[start..end].iter().map(|(_, value)| value.clone()).collect();
  let mut body = json!({"items": items, "next_cursor": next});
  if total != usize::MAX
    {
    body["total"] = json!(total);
    }
  Ok(ok(body))
  }

/// The `h1.<timestamp>.<record_number>.<id>` history cursor, decoded and
/// validated.
fn history_cursor(params: &Value) -> Result<Option<(i64, i64, i64)>, Problem>
  {
  let Some(text) = cursor_of(params)?
  else
    {
    return Ok(None);
    };
  let rest = text.strip_prefix("h1.").ok_or_else(|| validation("/params/cursor", "The cursor is not valid."))?;
  let mut parts = rest.split('.');
  let timestamp = parts.next().and_then(|part| part.parse().ok());
  let record_number = parts.next().and_then(|part| part.parse().ok());
  let id = parts.next().and_then(|part| part.parse().ok());
  match (timestamp, record_number, id, parts.next())
    {
    (Some(timestamp), Some(record_number), Some(id), None) => Ok(Some((timestamp, record_number, id))),
    _ => Err(validation("/params/cursor", "The cursor is not valid.")),
    }
  }

/// The history cursor value of one record.
fn history_cursor_of(record: &ovms_store::HistoryRecord) -> Value
  {
  Value::String(format!("h1.{}.{}.{}", record.timestamp, record.record_number, record.id))
  }

/// The wire form of an opaque cursor.
fn encode_cursor(key: &str) -> String
  {
  format!("v1.{key}")
  }

/// The opaque cursor back from the wire, validated.
fn decode_cursor(cursor: &str) -> Result<String, Problem>
  {
  cursor.strip_prefix("v1.").filter(|key| !key.is_empty()).map(str::to_string).ok_or_else(|| validation("/params/cursor", "The cursor is not valid."))
  }

/// The `limit` parameter: `PAGE_DEFAULT` when absent, else 1..=1000.
fn limit_of(params: &Value) -> Result<usize, Problem>
  {
  match params.get("limit")
    {
    None | Some(Value::Null) => Ok(PAGE_DEFAULT),
    Some(Value::String(text)) => limit_number(text.parse().map_err(|_| validation("/params/limit", "limit must be an integer from 1 to 1000."))?),
    Some(Value::Number(number)) => limit_number(number.as_u64().ok_or_else(|| validation("/params/limit", "limit must be an integer from 1 to 1000."))?),
    _ => Err(validation("/params/limit", "limit must be an integer from 1 to 1000.")),
    }
  }

/// Range check for a limit value (1..=1000).
fn limit_number(value: u64) -> Result<usize, Problem>
  {
  if (1..=1000).contains(&value)
    {
    Ok(value as usize)
    }
  else
    {
    Err(validation("/params/limit", "limit must be an integer from 1 to 1000."))
    }
  }

/// The `cursor` parameter, when present.
fn cursor_of(params: &Value) -> Result<Option<String>, Problem>
  {
  match params.get("cursor")
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
    _ => Err(validation("/params/cursor", "The cursor is not valid.")),
    }
  }

/// `offset` of `users.list` and `admin.vehicles.list`: 0 or more (SPEC §8.4).
fn offset_of(params: &Value) -> Result<usize, Problem>
  {
  match params.get("offset")
    {
    None | Some(Value::Null) => Ok(0),
    Some(Value::String(text)) => offset_number(text.parse().map_err(|_| validation("/params/offset", "offset must be an integer, 0 or more."))?),
    Some(Value::Number(number)) => offset_number(number.as_u64().ok_or_else(|| validation("/params/offset", "offset must be an integer, 0 or more."))?),
    _ => Err(validation("/params/offset", "offset must be an integer, 0 or more.")),
    }
  }

/// Range check for an offset value (0 or more).
fn offset_number(value: u64) -> Result<usize, Problem>
  {
  usize::try_from(value).map_err(|_| validation("/params/offset", "offset must be an integer, 0 or more."))
  }

/// The `prefix` parameter: a short dotted metric path segment.
fn prefix_of(params: &Value) -> Result<Option<String>, Problem>
  {
  match params.get("prefix")
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) if text.len() <= 256 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')) => Ok(Some(text.clone())),
    _ => Err(validation("/params/prefix", "The prefix is invalid.")),
    }
  }

/// The exact metric names of a list parameter: ONE comma-separated string
/// (SPEC §33.5, §33.6). The order asked is kept; a name asked twice counts
/// once, at its first place. An empty name, a name of another form, a
/// `v2.*` name and a count outside `min` to `max` are `400` `validation`
/// with the parameter's pointer. With `min` 0 the parameter is optional
/// and an absent one answers `None`.
fn metric_names_of(params: &Value, param: &str, min: u64, max: u64) -> Result<Option<Vec<String>>, Problem>
  {
  let pointer = format!("/params/{param}");
  let text = match params.get(param)
    {
    None | Some(Value::Null) =>
      {
      return if min == 0
        {
        Ok(None)
        }
      else
        {
        Err(validation(&pointer, "Required."))
        };
      }
    Some(Value::String(text)) => text,
    Some(_) => return Err(validation(&pointer, "Expected one comma-separated string of metric names.")),
    };
  if text.is_empty()
    {
    return Err(validation(&pointer, "At least one name is required."));
    }
  let mut names: Vec<String> = Vec::new();
  for part in text.split(',')
    {
    if part.is_empty() || ovms_core::metric_name_to_path(part).is_none() || crate::feed::internal_metric(part)
      {
      return Err(validation(&pointer, "A name must be a metric name and must not start with v2."));
      }
    if !names.iter().any(|asked| asked == part)
      {
      names.push(part.to_string());
      }
    }
  if (names.len() as u64) < min
    {
    let message = format!("{param} holds {min} to {max} metric names.");
    return Err(validation(&pointer, &message));
    }
  if (names.len() as u64) > max
    {
    return Err(validation(&pointer, "Too many metric names."));
    }
  Ok(Some(names))
  }

/// An RFC 3339 timestamp parameter, as unix milliseconds.
fn time_param(params: &Value, name: &str) -> Result<Option<i64>, Problem>
  {
  match params.get(name)
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::String(text)) => parse_rfc3339(text).map(Some).ok_or_else(|| validation(&format!("/params/{name}"), "Expected an RFC 3339 time.")),
    _ => Err(validation(&format!("/params/{name}"), "Expected an RFC 3339 time.")),
    }
  }

/// A required, non-empty path parameter.
fn param<'a>(params: &'a Value, name: &str) -> Result<&'a str, Problem>
  {
  params.get(name).and_then(Value::as_str).filter(|text| !text.is_empty()).ok_or_else(|| validation(&format!("/params/{name}"), "Required."))
  }

/// The body as a JSON object, refusing unknown fields (SPEC §9.1).
pub(crate) fn object<'a>(body: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, Problem>
  {
  let Some(map) = body.as_object()
  else
    {
    return Err(validation("", "The body must be a JSON object."));
    };
  for key in map.keys()
    {
    if !allowed.contains(&key.as_str())
      {
      return Err(validation(&format!("/{key}"), "Unknown member."));
      }
    }
  Ok(map)
  }

/// A required non-empty string field.
fn req_string<'a>(map: &'a Map<String, Value>, name: &str) -> Result<&'a str, Problem>
  {
  match map.get(name)
    {
    Some(Value::String(text)) if !text.is_empty() => Ok(text),
    Some(Value::String(_)) => Err(validation(&format!("/{name}"), "Must not be empty.")),
    Some(_) => Err(validation(&format!("/{name}"), "Expected a string.")),
    None => Err(validation(&format!("/{name}"), "Required.")),
    }
  }

/// An optional string field.
fn opt_string<'a>(map: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, Problem>
  {
  match map.get(name)
    {
    None => Ok(None),
    Some(Value::String(text)) => Ok(Some(text)),
    Some(_) => Err(validation(&format!("/{name}"), "Expected a string.")),
    }
  }

/// An optional boolean field.
fn opt_bool(map: &Map<String, Value>, name: &str) -> Result<Option<bool>, Problem>
  {
  match map.get(name)
    {
    None => Ok(None),
    Some(Value::Bool(value)) => Ok(Some(*value)),
    Some(_) => Err(validation(&format!("/{name}"), "Expected a boolean.")),
    }
  }

/// An optional non-negative integer field.
fn opt_u64(map: &Map<String, Value>, name: &str) -> Result<Option<u64>, Problem>
  {
  match map.get(name)
    {
    None => Ok(None),
    Some(Value::Number(value)) => value.as_u64().map(Some).ok_or_else(|| validation(&format!("/{name}"), "Expected a non-negative integer.")),
    Some(_) => Err(validation(&format!("/{name}"), "Expected a non-negative integer.")),
    }
  }

/// An optional array of short strings.
fn string_array(map: &Map<String, Value>, name: &str) -> Result<Vec<String>, Problem>
  {
  let Some(Value::Array(items)) = map.get(name)
  else
    {
    return Err(validation(&format!("/{name}"), "Expected an array of strings."));
    };
  let mut out = Vec::new();
  for item in items
    {
    let Some(text) = item.as_str()
    else
      {
      return Err(validation(&format!("/{name}"), "Expected an array of strings."));
      };
    if out.iter().any(|seen| seen == text)
      {
      return Err(validation(&format!("/{name}"), "Duplicate value."));
      }
    out.push(text.to_string());
    }
  Ok(out)
  }

/// SPEC §9.1 / review S7: a bare `local@domain` that lettre's `Address`
/// accepts — no display name, no angle brackets, no control characters,
/// nothing with whitespace. The stored value is the lower-cased form and
/// the mailer delivers to the same string, so the uniqueness rule holds.
fn check_email(email: &str) -> Result<(), Problem>
  {
  if email.len() > 254 || email.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == '<' || ch == '>')
    {
    return Err(validation("/email", "The email address is invalid."));
    }
  match email.parse::<lettre::Address>()
    {
    Ok(_) => Ok(()),
    Err(_) => Err(validation("/email", "The email address is invalid.")),
    }
  }

/// Maps a login failure to its problem, keeping the throttle answer
/// (SPEC §14).
fn login_problem(err: AuthError) -> Problem
  {
  match err
    {
    AuthError::InvalidCredentials =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("invalid_credentials", "The username or password is wrong.", false)
      }
    AuthError::Disabled => forbidden("account_disabled", "The account is disabled."),
    AuthError::Unavailable => unavailable("The server cannot check the password right now."),
    AuthError::RateLimited
      {
      retry_after,
      } => too_many("rate_limited", "Too many sign-in attempts.", retry_after.as_secs()),
    other => auth_problem(other),
    }
  }

/// Maps an auth error in an operation context: scope, disabled account,
/// or the reauth requirement (SPEC §8.4). The MCP entry reuses it for its
/// own `mcp.post` decision (SPEC §32 M3).
pub(crate) fn decide_problem(err: AuthError, operation: &str) -> Problem
  {
  match err
    {
    AuthError::InsufficientScope => insufficient_scope(permission_for(operation).unwrap_or("read")),
    AuthError::PasswordChangeRequired => forbidden("password_change_required", "Change the password before calling this operation."),
    AuthError::Forbidden => forbidden("forbidden", "The credential cannot call this operation."),
    AuthError::Disabled => forbidden("account_disabled", "The account is disabled."),
    // SPEC §9.2: the last credential check is older than the window, or
    // there is none. The client calls `auth.reauth` and repeats.
    AuthError::ReauthRequired => forbidden("reauth_required", "The last credential check is older than 10 minutes. Call auth.reauth and repeat."),
    other => auth_problem(other),
    }
  }

/// The generic auth-error mapping; a refused credential also notes the
/// WARN (SPEC §13).
fn auth_problem(err: AuthError) -> Problem
  {
  match err
    {
    // A presented credential refused, a wrong second factor, or a failed
    // passkey assertion: SPEC §13, one WARN per failed request. `TotpRequired`
    // is only a pending step, and throttling or a disabled account is not a
    // rejected credential, so none of those warns.
    AuthError::InvalidCredentials =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("invalid_token", "The credential is not valid.", true)
      }
    AuthError::TotpInvalid =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("totp_invalid", "The TOTP or recovery code is wrong or was used before.", false)
      }
    // SPEC §25 decision 19 (G1): the code is right but was spent in its
    // 30 s step. The web UI shows this text. A refused credential, so one
    // WARN (SPEC §13).
    AuthError::TotpReplayed =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("totp_replayed", "This code was just used. Wait for the next code.", false)
      }
    AuthError::PasskeyInvalid =>
      {
      crate::problem::note_auth_failed(false);
      unauthorized("passkey_invalid", "The passkey credential is not valid.", false)
      }
    AuthError::Disabled => forbidden("account_disabled", "The account is disabled."),
    AuthError::Unavailable => unavailable("The server is too busy."),
    AuthError::RateLimited
      {
      retry_after,
      } => too_many("rate_limited", "Too many attempts.", retry_after.as_secs()),
    AuthError::Forbidden => forbidden("forbidden", "The credential cannot do that."),
    AuthError::PasswordChangeRequired => forbidden("password_change_required", "Change the password before calling this operation."),
    AuthError::InsufficientScope => insufficient_scope("read"),
    AuthError::TotpRequired => unauthorized("totp_required", "The account has TOTP enabled; send a code.", false),
    AuthError::TotpConflict => conflict("conflict", "The TOTP state does not allow this operation."),
    AuthError::PasskeyNotFound => not_found("Not found."),
    AuthError::PasskeyLastCredential => conflict("last_credential", "The passkey is the account's only credential."),
    // The OIDC handlers map these through `oidc_problem`; these arms keep
    // the match exhaustive for any other caller.
    AuthError::OidcNotFound => not_found("No such OIDC provider."),
    AuthError::OidcFailed => oidc_failed("The OIDC sign-in failed; start it again."),
    // Only reachable through a generic mapping; the guarded operations map
    // it through `decide_problem` to 403 `reauth_required` (SPEC §9.2).
    AuthError::ReauthRequired => forbidden("reauth_required", "The last credential check is older than 10 minutes. Call auth.reauth and repeat."),
    AuthError::Invalid(_) => validation("/password", "The password is not acceptable."),
    AuthError::Store(err) => store_problem(err),
    }
  }

/// Maps a kernel error to its problem answer.
fn core_problem(err: CoreError) -> Problem
  {
  match err
    {
    CoreError::NotFound => not_found("Not found."),
    CoreError::Disabled => forbidden("account_disabled", "The account is disabled."),
    CoreError::Forbidden => forbidden("forbidden", "The credential cannot do that."),
    CoreError::Invalid(text) if text == "vehicles_per_user" => conflict("vehicle_limit_reached", "The user has reached the vehicle limit."),
    CoreError::Store(err) => store_problem(err),
    CoreError::Limit(_) | CoreError::Invalid(_) =>
      {
      tracing::error!(target: "http", "core: {err}");
      internal()
      }
    }
  }

/// Maps a store error to its problem answer.
pub(crate) fn store_problem(err: StoreError) -> Problem
  {
  match err
    {
    StoreError::NotFound => not_found("Not found."),
    StoreError::Conflict => conflict("conflict", "The resource already exists."),
    // The account-removal transaction refuses the last enabled admin
    // (SPEC §9.1). The handlers pre-check it; this arm keeps a race
    // between the check and the transaction on the contract's answer.
    StoreError::LastAdmin => conflict("last_admin", "The last enabled administrator cannot be removed."),
    other =>
      {
      tracing::error!(target: "http", "store: {other}");
      unavailable("The store is unavailable.")
      }
    }
  }

/// SPEC §8.4 "Allow-list": the vehicle-scoped operations a grantee may call,
/// and whether `read,command` is needed. `vehicle.grant.delete` is on the
/// list so a grantee can give the grant up; the handler checks it is the
/// caller's own grant. Every operation absent from the table answers `404`
/// to a grantee, the same answer as a vehicle the caller cannot reach.
fn grant_perms(access: &Access) -> &str
  {
  match access
    {
    Access::Grant(grant) => grant.perms.as_str(),
    _ => "",
    }
  }

/// Whether a grant's permission list covers the operation (SPEC §8.4).
fn grant_allows(operation: &str, perms: &str) -> bool
  {
  let command = perms.split(',').any(|item| item.trim() == "command");
  match operation
    {
    "vehicle.get" | "vehicle.metrics.list" | "vehicle.metrics.history" | "vehicle.history.summary" | "vehicle.history.list" | "vehicle.notifications.list" | "vehicle.commands.list" | "vehicle.command.get" | "vehicle.grant.delete" | "vehicle.summaries.list" | "vehicle.summary.get" => true,
    "vehicle.commands.create" => command,
    _ => false,
    }
  }

/// How the caller reaches the vehicle, from the registry cache (SPEC §8.4
/// "Registry"). `None` is the caller's answer: a vehicle the caller cannot
/// reach does not exist for them.
fn reach(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str) -> Access
  {
  ctx.services.kernel.registry().vehicle_access(&caller.principal, vehicle_id, unix_ms())
  }

/// The caller's username when the caller reaches the vehicle only through a
/// grant, so a command list can be cut down to the commands they sent.
fn grant_filter(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str) -> Option<String>
  {
  match reach(ctx, caller, vehicle_id)
    {
    Access::Grant(_) => caller.principal.username().map(str::to_string),
    _ => None,
    }
  }

/// The vehicle row for a caller the allow-list admits. A grantee outside the
/// allow-list, and anyone else who cannot reach the vehicle, gets the same
/// `404` as an unknown vehicle (SPEC §8.4).
async fn granted_vehicle(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str, operation: &str) -> Result<(Vehicle, Access), Problem>
  {
  match reach(ctx, caller, vehicle_id)
    {
    Access::None if public_demo(ctx, caller, vehicle_id, operation) =>
      {
      let row = vehicle_row(ctx, vehicle_id).await?;
      // SPEC §16: a public viewer may read DEMO, never command it. The
      // read is not a grant, so `render_vehicle` leaves `access` off.
      Ok((row, Access::None))
      }
    Access::Grant(grant) if !grant_allows(operation, &grant.perms) => Err(not_found("The vehicle does not exist.")),
    access @ (Access::Owner | Access::Admin | Access::Grant(_)) =>
      {
      let row = vehicle_row(ctx, vehicle_id).await?;
      record_view(ctx, caller, &access, operation, &row.vehicle_id).await;
      Ok((row, access))
      }
    Access::None => Err(not_found("The vehicle does not exist.")),
    }
  }

/// SPEC §8.4 "Access log": every allow-listed read by a grantee — REST, a
/// WebSocket subscription start and its updates — and every read of another
/// user's vehicle by an admin lands in the coalescing access log. The
/// owner's own reads are not logged, and a public viewer of the demo car
/// has no actor kind, so neither is recorded. `detail` keeps the short
/// name of the operation used.
async fn record_view(ctx: &Ctx<'_>, caller: &Caller, access: &Access, operation: &str, vehicle_id: &str)
  {
  let op = match operation
    {
    "vehicle.get" => "status",
    "vehicle.metrics.list" => "metrics",
    // SPEC §33.5: a grantee's `vehicles.list` that carries `metrics` is a
    // metrics read of each granted vehicle, so the detail is `metrics`.
    "vehicles.list" => "metrics",
    "vehicle.history.summary" | "vehicle.history.list" | "vehicle.metrics.history" => "history",
    "vehicle.notifications.list" => "notifications",
    "vehicle.commands.list" | "vehicle.command.get" => "commands",
    _ => return,
    };
  let (kind, grant_id) = match access
    {
    Access::Grant(grant) => ("grant", Some(grant.id.clone())),
    Access::Admin => ("admin", None),
    _ => return,
    };
  let name = caller.principal.username().unwrap_or_default().to_string();
  if name.is_empty()
    {
    return;
    }
  let actor = ovms_core::AccessActor
    {
    id: ctx.services.kernel.registry().user(&name).map(|user| user.id),
    name,
    kind,
    grant_id,
    };
  ctx.services.kernel.access_log().record_view(vehicle_id, &actor, op, unix_ms()).await;
  }

/// SPEC §16: while the demo car is public, every signed-in user may view it.
/// Viewing is the vehicle and its metrics; commands, history and the rest
/// stay the owner's. An API key is not a sign-in session.
/// SPEC §16 public viewing: a signed-in viewer reads `DEMO` with the read
/// set of a `read` grant (SPEC §8.4), minus the command lists; never the
/// owner's push registrations, apps or settings.
fn public_demo(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str, operation: &str) -> bool
  {
  if !(ctx.snap.democar_public && vehicle_id.eq_ignore_ascii_case(DEMO_VEHICLE) && matches!(caller.principal, Principal::User { .. }) && matches!(operation, "vehicle.get" | "vehicle.metrics.list" | "vehicle.metrics.history" | "vehicle.history.summary" | "vehicle.history.list" | "vehicle.notifications.list"))
    {
    return false;
    }
  // SPEC §16: a disabled owner or vehicle hides DEMO from non-admin viewers.
  let Some(cached) = ctx.services.kernel.registry().vehicle(vehicle_id)
  else
    {
    return false;
    };
  let owner_disabled = ctx.services.kernel.registry().user(&cached.owner_username).is_some_and(|user| user.disabled);
  !cached.disabled && !owner_disabled
  }

/// `vehicle.grants.list`: the vehicle's active grants and those ended in the
/// last 7 days, newest first (SPEC §8.4). A grantee is outside the
/// allow-list and gets `404`.
async fn vehicle_grants_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  match reach(ctx, caller, vehicle)
    {
    Access::Owner | Access::Admin => {}
    _ => return Err(not_found("The vehicle does not exist.")),
    }
  let row = vehicle_row(ctx, vehicle).await?;
  let since = unix_ms().saturating_sub(7 * 24 * 60 * 60 * 1000);
  let grants = ctx.services.store.grants_for_vehicle_since(&row.vehicle_id, since).await.map_err(store_problem)?;
  let mut rows = Vec::new();
  for grant in grants
    {
    if grant.revoked_at.is_none() && grant.expires_at <= unix_ms()
      {
      // Past its expiry but not yet swept: the list treats it as ended, and
      // the 7-day window counts from the expiry (SPEC §8.4).
      if grant.expires_at < since
        {
        continue;
        }
      }
    let key = format!("{:020}-{}", i64::MAX.saturating_sub(grant.created_at), grant.id);
    rows.push((key, grant_json(ctx, &grant)));
    }
  page(ctx, rows, params)
  }

/// SPEC §8.4 (review P1-6): the ticket a grant names. It must exist, be a
/// ticket, not be closed, have been opened by the caller, and be linked to
/// this vehicle; the grantee must be its assignee. Every failure is the same
/// `400` `grant_ticket`, so the answer never says which check failed. The
/// ticket is read through `CoreStore::discuss`, the same read the ticket
/// pages use.
async fn check_grant_ticket(ctx: &Ctx<'_>, ticket_id: i64, caller_id: i64, grantee_id: i64, vehicle_id: &str) -> Result<(), Problem>
  {
  let thread = ctx.services.store.discuss().thread(ticket_id).await.map_err(store_problem)?;
  let fits = thread.is_some_and(|thread|
    {
    thread.kind == ovms_store::ThreadKind::Ticket
      && thread.status != Some(ovms_store::TicketStatus::Closed)
      && thread.author_id == Some(caller_id)
      && thread.assignee_id == Some(grantee_id)
      && thread.vehicle_key.as_deref().is_some_and(|key| key.eq_ignore_ascii_case(vehicle_id))
    });
  if fits
    {
    Ok(())
    }
  else
    {
    Err(bad("grant_ticket", "ticket_id must name an open ticket the caller opened, linked to this vehicle, assigned to the grantee."))
    }
  }

/// `vehicle.grants.create`. Owner and admin, sign-in session only (an API key
/// is refused by `decide` before it reaches here). The grantee is an existing,
/// enabled user other than the owner and the caller (SPEC §8.4).
async fn vehicle_grants_create(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  match reach(ctx, caller, vehicle)
    {
    Access::Owner | Access::Admin => {}
    _ => return Err(not_found("The vehicle does not exist.")),
    }
  let row = vehicle_row(ctx, vehicle).await?;
  let map = object(body, &["grantee", "perms", "expires_at", "note", "ticket_id"])?;
  let grantee_name = req_string(map, "grantee")?;
  if !username_ok(grantee_name)
    {
    return Err(not_found_code("grantee_unknown", "No user has that name."));
    }
  let grantee = match ctx.services.store.get_user_by_username(grantee_name).await
    {
    Ok(user) => user,
    Err(StoreError::NotFound) => return Err(not_found_code("grantee_unknown", "No user has that name.")),
    Err(err) => return Err(store_problem(err)),
    };
  let caller_user = self_user(ctx, caller).await?;
  if grantee.id == row.owner_id || grantee.id == caller_user.id || grantee.disabled
    {
    return Err(bad("grantee_invalid", "The grantee must be an enabled user other than the caller and the vehicle's owner."));
    }
  let perms = req_string(map, "perms")?;
  if perms != "read" && perms != "read,command"
    {
    return Err(validation("/perms", "perms must be read or read,command."));
    }
  let expires_text = req_string(map, "expires_at")?;
  let expires_at = parse_rfc3339(expires_text).ok_or_else(|| validation("/expires_at", "Expected a date-time."))?;
  let now = unix_ms();
  let hour = 60 * 60 * 1000;
  let furthest = now.saturating_add((ctx.snap.grant_max_days as i64).saturating_mul(24 * hour));
  // The lower bound is inclusive (SPEC §8.4): a grant of exactly one hour
  // stands. The handler's clock is later than the caller's, so a timestamp
  // built as `now + 1 h` can arrive a few milliseconds short; that slack is
  // not a shorter grant.
  if expires_at + 5_000 < now.saturating_add(hour) || expires_at > furthest
    {
    return Err(bad("grant_duration", "The grant must last at least 1 hour and at most the configured maximum."));
    }
  let note = opt_string(map, "note")?;
  if let Some(note) = note
    && note.chars().count() > 200
    {
    return Err(validation("/note", "The note must be at most 200 characters."));
    }
  let ticket_id = match map.get("ticket_id")
    {
    None | Some(Value::Null) => None,
    // SPEC §8.4: `ticket_id` is an integer. A numeric string is refused, so
    // a caller cannot smuggle a value past the type check.
    Some(Value::String(_)) => return Err(bad("grant_ticket", "ticket_id must be an integer.")),
    Some(Value::Number(number)) => Some(number.as_i64().ok_or_else(|| bad("grant_ticket", "ticket_id must be an integer."))?),
    Some(_) => return Err(bad("grant_ticket", "ticket_id must be an integer.")),
    };
  // SPEC §8.4 (review P1-6): a present `ticket_id` must be a ticket that
  // exists, is not closed, was opened by the caller, and is linked to this
  // vehicle; the grantee must be its assignee. Anything else is the same
  // `400`, with no detail about which check failed.
  if let Some(ticket_id) = ticket_id
    {
    check_grant_ticket(ctx, ticket_id, caller_user.id, grantee.id, &row.vehicle_id).await?;
    }
  // SPEC §8.4 "One per person": the earlier grant of this grantee is replaced,
  // so it does not count toward the per-vehicle cap.
  let active = ctx.services.kernel.registry().grants_for_vehicle(&row.vehicle_id);
  let replacing = active.iter().any(|grant| grant.grantee_id == grantee.id && grant.revoked_at.is_none() && grant.expires_at > now);
  let live = active.iter().filter(|grant| grant.revoked_at.is_none() && grant.expires_at > now).count() as u64;
  if live.saturating_sub(u64::from(replacing)) >= ctx.snap.grants_per_vehicle
    {
    return Err(conflict("grant_limit", "The vehicle has reached its grant limit."));
    }
  // SPEC §14 (review P2-18): `grants_per_hour` is charged only when the
  // create succeeds. A refused create must not burn a slot, and a create
  // past the budget is still refused — the peek decides, the charge lands
  // after the write. `0` means no limit.
  let budget = format!("grant:{}", row.owner_id);
  if ctx.snap.grants_per_hour > 0
    && let Err(retry) = ctx.services.registration_gate.peek(&budget, ctx.snap.grants_per_hour)
    {
    return Err(too_many("rate_limited", "Too many grants were created this hour.", retry));
    }
  let saved = ctx.services.kernel.registry().create_grant(&NewGrant
    {
    id: uuid::Uuid::now_v7().to_string(),
    vehicle_key: row.vehicle_id.clone(),
    grantee_id: grantee.id,
    perms: perms.to_string(),
    created_by: Some(caller_user.id),
    created_at: now,
    expires_at,
    ticket_id,
    note: note.map(str::to_string),
    })
    .await
    .map_err(core_problem)?;
  if ctx.snap.grants_per_hour > 0
    && let Err(retry) = ctx.services.registration_gate.check(&budget, ctx.snap.grants_per_hour)
    {
    // The peek passed, so the charge should pass. A loss here means the
    // budget filled between the two; the grant stands and is logged.
    tracing::warn!(target: "core", "grant created past grants_per_hour for owner {}, retry after {retry}s", row.owner_id);
    }
  grant_log(&row.vehicle_id, &grantee.username, "grant created");
  write_access(ctx, &row.vehicle_id, Some(grantee.id), &grantee.username, "grant", Some(&saved.id), "grant.created", now, &format!("grantee={} perms={} expires_at={}", grantee.username, perms, rfc3339(expires_at))).await;
  grant_mail(ctx, &grantee, &caller_user.username, perms, expires_at).await;
  Ok(created(format!("/api/v2/vehicles/{}/grants/{}", row.vehicle_id, saved.id), grant_json(ctx, &saved)))
  }

/// `vehicle.grant.delete`: the owner, an admin, or the grantee giving the
/// grant up (SPEC §8.4 "Revoking"). The grantee's subscriptions on the
/// vehicle end at once with reason `unavailable`.
async fn vehicle_grant_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let grant_id = param(params, "grant_id")?;
  let access = reach(ctx, caller, vehicle);
  let row = match &access
    {
    Access::Owner | Access::Admin => vehicle_row(ctx, vehicle).await?,
    Access::Grant(grant) if grant.id == grant_id => vehicle_row(ctx, vehicle).await?,
    _ => return Err(not_found("The vehicle does not exist.")),
    };
  let grants = ctx.services.kernel.registry().grants_for_vehicle(&row.vehicle_id);
  let Some(grant) = grants.iter().find(|grant| grant.id == grant_id)
  else
    {
    return Err(not_found("The grant does not exist."));
    };
  if grant.revoked_at.is_some() || grant.expires_at <= unix_ms()
    {
    return Err(not_found("The grant does not exist."));
    }
  let caller_user = self_user(ctx, caller).await?;
  let ended = ctx.services.kernel.registry().revoke_grant(grant_id, Some(caller_user.id), unix_ms()).await.map_err(|err|
    {
    // A revocation that does not land leaves the grantee with access. The
    // failure is logged with the grant id; the caller still gets the error.
    tracing::error!(target: "core", "grant revocation failed, grant={grant_id}: {err}");
    core_problem(err)
    })?;
  let grantee = ctx.services.kernel.registry().user_name(ended.grantee_id);
  grant_log(&row.vehicle_id, &grantee, "grant revoked");
  write_access(ctx, &row.vehicle_id, Some(ended.grantee_id), &grantee, "grant", Some(&ended.id), "grant.revoked", unix_ms(), &format!("revoked_by={}", caller_user.username)).await;
  // SPEC §8.4 "Revoking": the grantee's subscriptions on the vehicle end at
  // once. The owner's and an admin's do not — only the lost access ends.
  end_grant_access(ctx, &grantee, &row.vehicle_id);
  // SPEC §26.5 (review spec5 P1-12): a grant made from a ticket records its
  // revocation as an event post on that ticket. The event is written by the
  // server, which owns the discussion store; the revocation stands even when
  // the event cannot be written.
  if let Some(ticket_id) = ended.ticket_id
    && let Some(hook) = grant_event_hook()
    {
    hook(&ctx.services.store, ticket_id, caller_user.id, grantee);
    }
  Ok(no_content())
  }

/// SPEC §26.5 (review spec5 P1-12): the server registers this so a grant
/// revocation made from a ticket can add the ticket's event post. The HTTP
/// crate does not own the discussion store, so it only forwards the facts.
/// The hook is keyed on the store: tests run several servers in one process,
/// and each revocation must land in the store that holds the ticket.
type GrantEventHook = Box<dyn Fn(&ovms_store::CoreStore, i64, i64, String) + Send + Sync>;

static GRANT_EVENT_HOOK: std::sync::OnceLock<GrantEventHook> = std::sync::OnceLock::new();

/// Register the hook once, at server start. A second call is ignored.
pub fn set_grant_event_hook(hook: GrantEventHook)
  {
  let _ = GRANT_EVENT_HOOK.set(hook);
  }

/// The installed grant-event hook, if any.
fn grant_event_hook() -> Option<&'static GrantEventHook>
  {
  GRANT_EVENT_HOOK.get()
  }

/// The grant rules of `vehicle.grants.create` (SPEC §8.4), callable from the
/// support ticket panel (SPEC §26.5) without an HTTP context. The rules are
/// the handler's, unchanged: an enabled grantee other than the owner and the
/// caller, `perms` of `read` or `read,command`, a duration of at least one
/// hour and at most `grant_max_days`, at most `grants_per_vehicle` active
/// grants, and at most `grants_per_hour` per owner. A refusal carries the
/// contract code (`grantee_unknown`, `grantee_invalid`, `grant_duration`,
/// `grant_limit`).
pub struct TicketGrant
  {
  pub services: HttpServices,
  pub grants_per_hour: u64,
  pub grants_per_vehicle: u64,
  pub grant_max_days: u64,
  /// SPEC §8.4, §30 D21 (stage 7 x4a): grant mails per grantee per UTC day.
  /// `0` means no limit. Like the other grant limits here, a value of the
  /// start-up snapshot; `vehicle.grants.create` reads the live one.
  pub grant_mails_per_grantee_day: u64,
  /// The web UI address the fixed grant-mail template links to (D21),
  /// `http.public_url` with `[http] ui_path` appended.
  pub ui_link: String,
  }

/// Why a ticket grant was refused, in the words the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRefusal
  {
  /// The contract code (SPEC §8.4).
  pub code: &'static str,
  pub detail: String,
  }

/// Create one grant the way `vehicle.grants.create` does, with `ticket_id`
/// set (SPEC §26.5). `caller_id` is the opener; the vehicle must be theirs.
pub async fn create_ticket_grant(grant: &TicketGrant, caller_id: i64, vehicle_id: &str, grantee_id: i64, perms: &str, expires_at: i64, ticket_id: i64)
  -> Result<ovms_store::Grant, GrantRefusal>
  {
  let row = match grant.services.store.get_vehicle(vehicle_id).await
    {
    Ok(row) => row,
    Err(_) => return Err(GrantRefusal { code: "not_found", detail: "The vehicle does not exist.".to_string() }),
    };
  if row.owner_id != caller_id
    {
    return Err(GrantRefusal { code: "not_found", detail: "The vehicle does not exist.".to_string() });
    }
  let grantee = match grant.services.store.get_user(grantee_id).await
    {
    Ok(user) => user,
    Err(_) => return Err(GrantRefusal { code: "grantee_unknown", detail: "No user has that name.".to_string() }),
    };
  let caller_user = match grant.services.store.get_user(caller_id).await
    {
    Ok(user) => user,
    Err(_) => return Err(GrantRefusal { code: "not_found", detail: "The vehicle does not exist.".to_string() }),
    };
  if grantee.id == row.owner_id || grantee.id == caller_user.id || grantee.disabled
    {
    return Err(GrantRefusal { code: "grantee_invalid", detail: "The grantee must be an enabled user other than the caller and the vehicle's owner.".to_string() });
    }
  if perms != "read" && perms != "read,command"
    {
    return Err(GrantRefusal { code: "validation", detail: "perms must be read or read,command.".to_string() });
    }
  let now = unix_ms();
  let hour = 60 * 60 * 1000;
  let furthest = now.saturating_add((grant.grant_max_days as i64).saturating_mul(24 * hour));
  // The lower bound is inclusive (SPEC §8.4): a grant of exactly one hour
  // stands. The handler's clock is later than the caller's, so a timestamp
  // built as `now + 1 h` can arrive a few milliseconds short; that slack is
  // not a shorter grant.
  if expires_at + 5_000 < now.saturating_add(hour) || expires_at > furthest
    {
    return Err(GrantRefusal { code: "grant_duration", detail: "The grant must last at least 1 hour and at most the configured maximum.".to_string() });
    }
  // SPEC §8.4 "One per person": the earlier grant of this grantee is replaced,
  // so it does not count toward the per-vehicle cap.
  let active = grant.services.kernel.registry().grants_for_vehicle(&row.vehicle_id);
  let replacing = active.iter().any(|row| row.grantee_id == grantee.id && row.revoked_at.is_none() && row.expires_at > now);
  let live = active.iter().filter(|row| row.revoked_at.is_none() && row.expires_at > now).count() as u64;
  if live.saturating_sub(u64::from(replacing)) >= grant.grants_per_vehicle
    {
    return Err(GrantRefusal { code: "grant_limit", detail: "The vehicle has reached its grant limit.".to_string() });
    }
  // SPEC §14 (review P2-18): peek first, charge only after the create
  // succeeds, so a refused create does not burn a slot and a create past
  // the budget is still refused. `0` means no limit.
  let budget = format!("grant:{}", row.owner_id);
  if grant.grants_per_hour > 0 && let Err(_retry) = grant.services.registration_gate.peek(&budget, grant.grants_per_hour)
    {
    return Err(GrantRefusal { code: "rate_limited", detail: "Too many grants were created this hour.".to_string() });
    }
  let saved = grant.services.kernel.registry().create_grant(&NewGrant
    {
    id: uuid::Uuid::now_v7().to_string(),
    vehicle_key: row.vehicle_id.clone(),
    grantee_id: grantee.id,
    perms: perms.to_string(),
    created_by: Some(caller_user.id),
    created_at: now,
    expires_at,
    ticket_id: Some(ticket_id),
    note: None,
    })
    .await
    .map_err(|_| GrantRefusal { code: "unavailable", detail: "The grant could not be saved.".to_string() })?;
  if grant.grants_per_hour > 0 && grant.services.registration_gate.check(&budget, grant.grants_per_hour).is_err()
    {
    tracing::warn!(target: "core", "grant created past grants_per_hour for owner {}", row.owner_id);
    }
  grant_log(&row.vehicle_id, &grantee.username, "grant created");
  write_access_row(&grant.services.store, &row.vehicle_id, Some(grantee.id), &grantee.username, "grant", Some(&saved.id), "grant.created", now, &format!("grantee={} perms={} expires_at={}", grantee.username, perms, rfc3339(expires_at))).await;
  grant_mail_to(&grant.services.store, &grant.services.mail, &grantee, &caller_user.username, perms, expires_at, grant.grant_mails_per_grantee_day, &grant.ui_link).await;
  Ok(saved)
  }

/// Revoke one grant the way `vehicle.grants.revoke` does, for the ticket
/// panel and for a reassignment or a close (SPEC §26.5). The caller has
/// already checked that the grant belongs to the ticket and that the actor
/// may end it. The grantee's WebSocket subscriptions on the vehicle end at
/// once; the owner's and an admin's stay. `by` is the revoking user, or
/// `None` for a system revocation (the auto-close sweep has no user): the
/// `revoked_by` column is nullable, and no user has id 0.
pub async fn revoke_ticket_grant(kernel: &ovms_core::Core, store: &ovms_store::CoreStore, board: &crate::WsBoard, grant_id: &str, by: Option<i64>, at: i64)
  -> Result<ovms_store::Grant, GrantRefusal>
  {
  let ended = kernel.registry().revoke_grant(grant_id, by, at).await
    .map_err(|err|
      {
      // A revocation that does not land leaves the grantee with access
      // after the ticket closed or was reassigned. The failure is logged
      // with the grant id; the caller still gets the refusal.
      tracing::error!(target: "core", "grant revocation failed, grant={grant_id}: {err}");
      GrantRefusal { code: "not_found", detail: "The grant does not exist.".to_string() }
      })?;
  let grantee = kernel.registry().user_name(ended.grantee_id);
  grant_log(&ended.vehicle_key, &grantee, "grant revoked");
  let who = match by
    {
    Some(by) => kernel.registry().user_name(by),
    None => "system".to_string(),
    };
  write_access_row(store, &ended.vehicle_key, Some(ended.grantee_id), &grantee, "grant", Some(&ended.id), "grant.revoked", at, &format!("revoked_by={who}")).await;
  kernel.access_log().notify(&ended.vehicle_key);
  if !grantee.is_empty()
    {
    board.grant_ended(&grantee, &ended.vehicle_key);
    }
  Ok(ended)
  }

/// `me.grants.list`: the caller's active grants as grantee, from the registry
/// cache (SPEC §8.4). An API key is refused by `decide` before it arrives.
async fn me_grants_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let user = self_user(ctx, caller).await?;
  let grants = ctx.services.kernel.registry().active_grants_for_grantee(user.id, unix_ms());
  let mut rows = Vec::new();
  for grant in grants
    {
    let key = format!("{:020}-{}", i64::MAX.saturating_sub(grant.created_at), grant.id);
    rows.push((key, grant_json(ctx, &grant)));
    }
  page(ctx, rows, params)
  }

/// One `Grant` object. `revoked_by` and `note` are absent when unset; a
/// username the cache no longer holds is left out rather than invented.
fn grant_json(ctx: &Ctx<'_>, grant: &ovms_store::Grant) -> Value
  {
  let registry = ctx.services.kernel.registry();
  let grantee = registry.user_name(grant.grantee_id);
  let vehicle = registry.vehicle(&grant.vehicle_key).map(|row| row.vehicle_id).unwrap_or_else(|| grant.vehicle_key.clone());
  let mut body = json!(
    {
    "id": grant.id,
    "vehicle_id": vehicle,
    "grantee": grantee,
    "perms": grant.perms,
    "created_at": rfc3339(grant.created_at),
    "expires_at": rfc3339(grant.expires_at),
    "ticket_id": grant.ticket_id.map(|id| id.to_string()).map(Value::String).unwrap_or(Value::Null),
    });
  if let Some(by) = grant.created_by
    {
    let name = registry.user_name(by);
    if !name.is_empty()
      {
      body["created_by"] = json!(name);
      }
    }
  if let Some(at) = grant.revoked_at
    {
    body["revoked_at"] = json!(rfc3339(at));
    }
  if let Some(by) = grant.revoked_by
    {
    let name = registry.user_name(by);
    if !name.is_empty()
      {
      body["revoked_by"] = json!(name);
      }
    }
  if let Some(note) = &grant.note
    {
    body["note"] = json!(note);
    }
  body
  }

/// SPEC §8.4 "Logs": one INFO line, component `core`, subject
/// `<vehicle>/u:<grantee>`. The line writer escapes the subject (section 13).
fn grant_log(vehicle: &str, grantee: &str, message: &str)
  {
  let span = tracing::info_span!(target: "core", "grant", vehicle = %vehicle, user = %grantee);
  let _entered = span.enter();
  tracing::info!(target: "core", "{}", escape_log_message(message));
  }

/// SPEC §8.4 "Access log": one row for a grant event. A store error is logged
/// and does not fail the caller's answer — the grant itself already stands.
#[allow(clippy::too_many_arguments)]
async fn write_access(ctx: &Ctx<'_>, vehicle: &str, actor_id: Option<i64>, actor_name: &str, actor_kind: &str, grant_id: Option<&str>, kind: &str, at: i64, detail: &str)
  {
  let row = ovms_store::AccessLogRow
    {
    id: 0,
    vehicle_key: vehicle.to_string(),
    actor_id,
    actor_name: actor_name.to_string(),
    actor_kind: actor_kind.to_string(),
    grant_id: grant_id.map(str::to_string),
    kind: kind.to_string(),
    started_at: at,
    last_at: at,
    detail: detail.to_string(),
    command_id: None,
    };
  if let Err(err) = ctx.services.store.insert_access(&row).await
    {
    tracing::error!(target: "core", "access log write failed: {err}");
    }
  ctx.services.kernel.access_log().notify(vehicle);
  }

/// `vehicle.access.list`: the vehicle's access log, owner and admin only —
/// a grantee or a stranger gets the same `404` as an unknown vehicle (SPEC
/// §8.4). Newest `last_at` first, `from` filters on `last_at`, and the
/// cursor pages keyset-style. As a subscription (`ctx.unpaged`) the
/// snapshot is the newest 100 rows with `next_cursor` `null`, and a change
/// re-sends the row with the same id as a `replace`.
async fn vehicle_access_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  match reach(ctx, caller, vehicle)
    {
    Access::Owner | Access::Admin => {}
    _ => return Err(not_found("The vehicle does not exist.")),
    }
  let row = vehicle_row(ctx, vehicle).await?;
  let from = time_param(params, "from")?.unwrap_or(0);
  if ctx.unpaged
    {
    let rows = ctx.services.store.list_access(&row.vehicle_id, from, None, ACCESS_SNAPSHOT).await.map_err(store_problem)?;
    let items = rows.iter().map(access_json).collect::<Vec<_>>();
    return Ok(ok(json!({"items": items, "next_cursor": Value::Null})));
    }
  let limit = limit_of(params)?;
  let cursor = access_cursor(params)?;
  let mut rows = ctx.services.store.list_access(&row.vehicle_id, from, cursor, limit as i64 + 1).await.map_err(store_problem)?;
  // The keyset cursor of the next page is the `(last_at, id)` of the last
  // row this page returns.
  let next = if rows.len() > limit
    {
    let last = &rows[limit - 1];
    Some(Value::String(format!("a1.{}.{}", last.last_at, last.id)))
    }
  else
    {
    None
    };
  rows.truncate(limit);
  let items = rows.iter().map(access_json).collect::<Vec<_>>();
  Ok(ok(json!({"items": items, "next_cursor": next})))
  }

/// The keyset cursor of `vehicle.access.list`: `a1.<last_at>.<id>`.
fn access_cursor(params: &Value) -> Result<Option<AccessCursor>, Problem>
  {
  let Some(text) = cursor_of(params)?
    else
      {
      return Ok(None);
      };
  let rest = text.strip_prefix("a1.").ok_or_else(|| validation("/params/cursor", "The cursor is not valid."))?;
  let mut parts = rest.split('.');
  let last_at = parts.next().and_then(|part| part.parse().ok());
  let id = parts.next().and_then(|part| part.parse().ok());
  match (last_at, id, parts.next())
    {
    (Some(last_at), Some(id), None) => Ok(Some(AccessCursor { last_at, id })),
    _ => Err(validation("/params/cursor", "The cursor is not valid.")),
    }
  }

/// One row of the access log, as the contract's `AccessLogEntry`. `id` is
/// opaque; `grant_id` and `command_id` are absent when unset, as the
/// contract requires for the kinds that have none.
fn access_json(row: &AccessLogRow) -> Value
  {
  let mut body = json!(
    {
    "id": access_row_id(row.id),
    "vehicle_id": row.vehicle_key,
    "actor": row.actor_name,
    "actor_kind": row.actor_kind,
    "kind": row.kind,
    "started_at": rfc3339(row.started_at),
    "last_at": rfc3339(row.last_at),
    "detail": row.detail,
    });
  if let Some(grant_id) = &row.grant_id
    {
    body["grant_id"] = json!(grant_id);
    }
  if let Some(command_id) = &row.command_id
    {
    body["command_id"] = json!(command_id);
    }
  body
  }

/// The public id of an access log row. The store id is numeric; the
/// contract's example is `acc_<id>`.
fn access_row_id(id: i64) -> String
  {
  format!("acc_{id}")
  }

/// SPEC §8.4, §25 decision 3: an admin's `vehicle.password.reveal`,
/// `vehicle.password.set`, `vehicle.password.regenerate` or `vehicle.update`
/// on another user's vehicle writes one row of kind `admin`, `detail` the
/// operation. Admin list operations are not logged.
async fn write_admin_access(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str, operation: &str)
  {
  let name = caller.principal.username().unwrap_or_default().to_string();
  if name.is_empty()
    {
    return;
    }
  let actor_id = ctx.services.kernel.registry().user(&name).map(|user| user.id);
  write_access(ctx, vehicle_id, actor_id, &name, "admin", None, "admin", unix_ms(), operation).await;
  }

/// The access-log row of a ticket grant, written the same way as the
/// handler's (SPEC §8.4). A store error is logged and does not fail the
/// grant — it already stands.
#[allow(clippy::too_many_arguments)]
async fn write_access_row(store: &ovms_store::CoreStore, vehicle: &str, actor_id: Option<i64>, actor_name: &str, actor_kind: &str, grant_id: Option<&str>, kind: &str, at: i64, detail: &str)
  {
  let row = ovms_store::AccessLogRow
    {
    id: 0,
    vehicle_key: vehicle.to_string(),
    actor_id,
    actor_name: actor_name.to_string(),
    actor_kind: actor_kind.to_string(),
    grant_id: grant_id.map(str::to_string),
    kind: kind.to_string(),
    started_at: at,
    last_at: at,
    detail: detail.to_string(),
    command_id: None,
    };
  if let Err(err) = store.insert_access(&row).await
    {
    tracing::error!(target: "core", "access log write failed: {err}");
    }
  }

/// The grantee–UTC-day pairs whose over-cap skip already logged one WARN
/// (D21, SPEC §8.4). Logging state only: the cap itself is counted in the
/// store, so a restart keeps it.
static GRANT_MAIL_SKIPPED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(i64, i64)>>> =
  std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// D21 (SPEC §8.4): whether a grant mail to this grantee may go out this UTC
/// day. The day's sent count is persisted in the store (`grant_mail_days`,
/// migration 0019), so a restart keeps the cap. A mail over the `[limits]
/// grant_mails_per_grantee_day` cap is skipped, and the day's first skip
/// logs one WARN. `cap` of `0` means no limit. A count that cannot be read
/// lets the mail through: the cap is a courtesy, not a security bound, and
/// the grant stands either way.
async fn grant_mail_allowed(store: &ovms_store::CoreStore, grantee_id: i64, cap: u64) -> bool
  {
  if cap == 0
    {
    return true;
    }
  let day = ovms_store::unix_ms() / 86_400_000;
  let sent = match store.grant_mail_count(grantee_id, day).await
    {
    Ok(sent) => sent,
    Err(err) =>
      {
      tracing::warn!(target: "mail", "grant-mail count read failed, the mail goes out: {err}");
      return true;
      }
    };
  if sent < cap as i64
    {
    return true;
    }
  let warned = GRANT_MAIL_SKIPPED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert((grantee_id, day));
  if warned
    {
    tracing::warn!(target: "mail", "grant mail to grantee {grantee_id} skipped: the {cap} grant mails of this UTC day are sent");
    }
  false
  }

/// D21: charge one sent grant mail to the grantee's UTC day. The count is
/// persisted, so a restart keeps the cap. A write that fails is logged: the
/// mail went out, and the cap is a courtesy, not a security bound.
async fn grant_mail_charged(store: &ovms_store::CoreStore, grantee_id: i64)
  {
  let day = ovms_store::unix_ms() / 86_400_000;
  if let Err(err) = store.note_grant_mail(grantee_id, day).await
    {
    tracing::warn!(target: "mail", "grant-mail count write failed: {err}");
    }
  }

/// SPEC §8.4 "Mail" (D21): one mail to a grantee whose address is verified,
/// and no other grant mail. The template is fixed: the owner's username, the
/// permission, the end time and a link to the web UI. It carries no vehicle
/// id, no vehicle name and no `note`, because those are chosen by the owner.
/// Without `[mail]` the grant still stands.
#[allow(clippy::too_many_arguments)]
async fn grant_mail_to(store: &ovms_store::CoreStore, mail: &ovms_mail::Mailer, grantee: &User, by: &str, perms: &str, expires_at: i64, cap: u64, ui_link: &str)
  {
  let Some(email) = grantee.email.as_deref().filter(|_| grantee.email_verified)
  else
    {
    return;
    };
  if !mail.configured()
    {
    return;
    }
  if !grant_mail_allowed(store, grantee.id, cap).await
    {
    return;
    }
  let subject = "Vehicle access granted";
  let text = format!("{by} granted you {perms} access until {}.\n\nOpen the web UI: {ui_link}\n", rfc3339(expires_at));
  if let Err(err) = mail.send(email, subject, &text).await
    {
    tracing::warn!(target: "mail", "grant mail failed: {err}");
    return;
    }
  grant_mail_charged(store, grantee.id).await;
  }

/// End one grantee's WebSocket subscriptions on one vehicle, with reason
/// `unavailable` (SPEC §8.4 "Revoking"). The owner's and an admin's
/// subscriptions stay: only the access that was lost ends.
fn end_grant_access(ctx: &Ctx<'_>, grantee: &str, vehicle: &str)
  {
  if !grantee.is_empty()
    {
    ctx.services.ws_board.grant_ended(grantee, vehicle);
    }
  }

/// SPEC §8.4 "Mail" (D21): the `vehicle.grants.create` path. The cap and the
/// link are read from the live snapshot, so a reload applies at once.
async fn grant_mail(ctx: &Ctx<'_>, grantee: &User, by: &str, perms: &str, expires_at: i64)
  {
  if grantee.email.as_deref().is_none_or(|_| !grantee.email_verified) || !ctx.services.mail.configured()
    {
    return;
    }
  let ui_link = format!("{}{}", ctx.snap.public_url.trim_end_matches('/'), ctx.snap.ui_path);
  grant_mail_to(&ctx.services.store, &ctx.services.mail, grantee, by, perms, expires_at, ctx.snap.grant_mails_per_grantee_day, &ui_link).await;
  }

/// A `400` problem with a contract code other than `validation`.
fn bad(code: &'static str, detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 400,
    code,
    title: "Bad Request",
    detail: detail.into().into_boxed_str(),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `404` problem with a contract code other than `not_found`.
fn not_found_code(code: &'static str, detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 404,
    code,
    title: "Not Found",
    detail: detail.into().into_boxed_str(),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// SPEC §8.6: the stored module summaries, newest first. The owner, an admin
/// and a grantee with an active grant may read; everyone else gets the same
/// `404` as a vehicle that does not exist. A list read is not logged.
async fn vehicle_summaries_list(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let row = summary_reader(ctx, caller, param(params, "vehicle_id")?).await?;
  let rows = ctx.services.store.list_summaries(&row.vehicle_id).await.map_err(store_problem)?;
  let items = rows.iter().map(|row| summary_json(row, false)).collect::<Vec<_>>();
  Ok(ok(json!({ "items": items })))
  }

/// `vehicle.summary.get`. The same readers as the list. A read by a grantee,
/// or by an admin who is not the owner, writes one access-log row of kind
/// `summary` (SPEC §8.6).
async fn vehicle_summary_get(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  let row = summary_reader(ctx, caller, vehicle).await?;
  let id = summary_id(params)?;
  let summary = ctx.services.store.get_summary(&row.vehicle_id, id).await.map_err(store_problem)?.ok_or_else(|| not_found("The summary does not exist."))?;
  note_summary_read(ctx, caller, &row.vehicle_id).await;
  Ok(ok(summary_json(&summary, true)))
  }

/// `vehicle.summaries.upload`. The owner and an admin; a grantee and everyone
/// else get `404`. The text is at most 65,000 bytes of UTF-8, may carry tab,
/// CR and LF and no other control character, and must look like a summary
/// (SPEC §8.6).
async fn vehicle_summaries_upload(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  match reach(ctx, caller, vehicle)
    {
    Access::Owner | Access::Admin => {}
    _ => return Err(not_found("The vehicle does not exist.")),
    }
  let row = vehicle_row(ctx, vehicle).await?;
  let map = object(body, &["output"])?;
  let output = req_string(map, "output")?;
  if let Some(detail) = summary_text_problem(output)
    {
    return Err(validation("/output", detail));
    }
  let saved = ctx.services.store.insert_summary(&NewModuleSummary
    {
    vehicle_key: row.vehicle_id.clone(),
    created_at: unix_ms(),
    source: "upload".to_string(),
    username: caller.principal.username().map(str::to_string),
    interface: Some("http-v2".to_string()),
    output: ovms_core::summary_lines(output),
    }, ctx.services.kernel.limits().module_summaries_per_vehicle as i64).await.map_err(store_problem)?;
  Ok(created(format!("/api/v2/vehicles/{}/summaries/{}", row.vehicle_id, saved.id), summary_json(&saved, true)))
  }

/// `vehicle.summary.delete`. The owner and an admin. An unknown id, and an id
/// of another vehicle, is `404` (SPEC §8.6).
async fn vehicle_summary_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let vehicle = param(params, "vehicle_id")?;
  match reach(ctx, caller, vehicle)
    {
    Access::Owner | Access::Admin => {}
    _ => return Err(not_found("The vehicle does not exist.")),
    }
  let row = vehicle_row(ctx, vehicle).await?;
  let id = summary_id(params)?;
  match ctx.services.store.delete_summary(&row.vehicle_id, id).await
    {
    Ok(()) => Ok(no_content()),
    Err(StoreError::NotFound) => Err(not_found("The summary does not exist.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// The vehicle for a caller who may read its summaries: the owner, an admin,
/// or a grantee with an active grant. Read is enough. Everyone else, and a
/// grant that has expired, gets `404` (SPEC §8.6).
async fn summary_reader(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str) -> Result<Vehicle, Problem>
  {
  match reach(ctx, caller, vehicle_id)
    {
    Access::Owner | Access::Admin | Access::Grant(_) => vehicle_row(ctx, vehicle_id).await,
    Access::None => Err(not_found("The vehicle does not exist.")),
    }
  }

/// One access-log row of kind `summary` for a non-owner read (SPEC §8.6).
/// The owner's own reads are not logged.
async fn note_summary_read(ctx: &Ctx<'_>, caller: &Caller, vehicle_id: &str)
  {
  let access = reach(ctx, caller, vehicle_id);
  let (kind, grant_id) = match &access
    {
    Access::Grant(grant) => ("grant", Some(grant.id.as_str())),
    Access::Admin => ("admin", None),
    _ => return,
    };
  let name = caller.principal.username().unwrap_or_default();
  if name.is_empty()
    {
    return;
    }
  let id = ctx.services.kernel.registry().user(name).map(|user| user.id).unwrap_or(0);
  let actor = ovms_core::AccessActor
    {
    id: Some(id),
    name: name.to_string(),
    kind,
    grant_id: grant_id.map(str::to_string),
    };
  ctx.services.kernel.access_log().record_view(vehicle_id, &actor, "summary", unix_ms()).await;
  }

/// A summary id path parameter: an integer of 1 or more.
fn summary_id(params: &Value) -> Result<i64, Problem>
  {
  let text = param(params, "summary_id")?;
  text.parse::<i64>().ok().filter(|id| *id >= 1).ok_or_else(|| validation("/params/summary_id", "Expected an integer of 1 or more."))
  }

/// The upload rules of SPEC §8.6, or `None` when the text may be stored. The
/// byte cap is 65,000. Tab, CR and LF are the only control characters allowed.
/// The text must contain `OVMS MODULE SUMMARY` (without regard to case) or
/// `Version:`.
fn summary_text_problem(text: &str) -> Option<&'static str>
  {
  if text.len() > 65_000
    {
    return Some("The summary must be at most 65,000 bytes.");
    }
  if text.chars().any(|ch| ch.is_control() && ch != '\t' && ch != '\n' && ch != '\r')
    {
    return Some("The summary must not contain a control character other than tab, CR and LF.");
    }
  let head = text.to_ascii_lowercase();
  if !(head.contains("ovms module summary") || text.contains("Version:"))
    {
    return Some("This does not look like the output of module summary.");
    }
  None
  }

/// The value of the `Version:` line of a summary, or `None` when there is
/// none (SPEC §8.6). The first such line wins.
fn summary_firmware(output: &str) -> Option<String>
  {
  for line in output.split(['\n', '\r'])
    {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix("Version:").or_else(|| trimmed.strip_prefix("version:"))
    else
      {
      continue;
      };
    // "Version:  3.3.006-587-g230e2de9/ota_1/edge (build idf ...)": the
    // first word is the firmware version.
    if let Some(value) = rest.split_whitespace().next()
      {
      return Some(value.to_string());
      }
    }
  None
  }

/// One `ModuleSummary`. `output` is present on a get and an upload, and
/// absent from a list item (SPEC §8.6).
fn summary_json(row: &ovms_store::ModuleSummary, with_output: bool) -> Value
  {
  let mut body = json!(
    {
    "id": row.id,
    "created_at": rfc3339(row.created_at),
    "source": row.source,
    "username": row.username,
    "interface": row.interface,
    "bytes": row.output.len(),
    "firmware": summary_firmware(&row.output),
    });
  if with_output
    {
    body["output"] = json!(row.output);
    }
  body
  }

#[cfg(test)]
mod output_lines
  {
  #[test]
  fn module_line_ends_become_lf()
    {
    assert_eq!(super::line_breaks("OVMS MODULE SUMMARY\r\rModule\r  Version: 3.3\r"), "OVMS MODULE SUMMARY\n\nModule\n  Version: 3.3\n");
    assert_eq!(super::line_breaks("a\r\nb\nc"), "a\nb\nc");
    }
  }

