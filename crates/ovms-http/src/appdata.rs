// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The app settings store (SPEC §33.9): `me.appdata.get|set|delete`. All
//! three act on the caller's own documents; the server stores the content
//! and never reads it, and never logs `data`.

use ovms_auth::Caller;
use ovms_store::
  {
  appdata_key_ok,
  NewAppData,
  StoreError,
  User,
  unix_ms,
  };
use serde_json::
  {
  json,
  Map,
  Value,
  };

use crate::handle::
  {
  object,
  store_problem,
  username_of,
  Ctx,
  };
use crate::problem::
  {
  conflict,
  internal,
  no_content,
  not_found,
  ok,
  payload_too_large,
  validation,
  Answer,
  Problem,
  };
use crate::time::rfc3339;

/// `me.appdata.get`: one document of the caller. An unknown key is `404`
/// `not_found` (SPEC §33.9).
pub(crate) async fn appdata_get(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let key = appdata_key(params)?;
  let user = user_of(ctx, caller).await?;
  match ctx.services.store.get_appdata(user.id, &key).await
    {
    Ok(doc) =>
      {
      // The stored text is the compact JSON the write put there; the
      // answer carries the value, not the text.
      let data: Value = serde_json::from_str(&doc.data).map_err(|_| internal())?;
      Ok(ok(json!(
        {
        "key": doc.key,
        "version": doc.version,
        "updated_at": rfc3339(doc.updated_at),
        "data": data,
        })))
      }
    Err(StoreError::NotFound) => Err(not_found("No such app settings document.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// `me.appdata.set`: creates or replaces one document. The compare and
/// the write are one transaction in the store; the caller names the
/// version it replaces, `0` to create (SPEC §33.9).
pub(crate) async fn appdata_set(ctx: &Ctx<'_>, caller: &Caller, params: &Value, body: &Value) -> Result<Answer, Problem>
  {
  let key = appdata_key(params)?;
  let map = object(body, &["version", "data"])?;
  let replaced_version = replaced_version(map)?;
  let data = map.get("data").ok_or_else(|| validation("/data", "Required."))?;
  // The serialised data is bounded by `[limits] appdata_bytes`, read live
  // so a reload applies (SPEC §33.9). The value is never logged.
  let data = serde_json::to_string(data).map_err(|_| internal())?;
  let user = user_of(ctx, caller).await?;
  let write = NewAppData
    {
    user_id: user.id,
    key,
    replaced_version,
    data,
    now: unix_ms(),
    // SPEC §33.9: the limits are read live so a reload applies; the config
    // load refuses a value below 1, so there is no clamp here.
    max_bytes: i64::try_from(ctx.snap.appdata_bytes).unwrap_or(i64::MAX),
    max_keys: i64::try_from(ctx.snap.appdata_keys).unwrap_or(i64::MAX),
    };
  match ctx.services.store.set_appdata(&write).await
    {
    Ok(doc) => Ok(ok(json!(
      {
      "key": doc.key,
      "version": doc.version,
      "updated_at": rfc3339(doc.updated_at),
      }))),
    Err(StoreError::StaleVersion) => Err(conflict("appdata_conflict", "The stored version is not the one replaced. Read the document, merge, and write again.")),
    Err(StoreError::LimitReached) => Err(conflict("limit_reached", "Too many app settings documents. Delete one first.")),
    Err(StoreError::TooLarge) => Err(payload_too_large()),
    Err(err) => Err(store_problem(err)),
    }
  }

/// `me.appdata.delete`: removes one document, `204`. An unknown key is
/// `404` `not_found` (SPEC §33.9).
pub(crate) async fn appdata_delete(ctx: &Ctx<'_>, caller: &Caller, params: &Value) -> Result<Answer, Problem>
  {
  let key = appdata_key(params)?;
  let user = user_of(ctx, caller).await?;
  match ctx.services.store.delete_appdata(user.id, &key).await
    {
    Ok(()) => Ok(no_content()),
    Err(StoreError::NotFound) => Err(not_found("No such app settings document.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// The caller's account row. All three operations act on the caller's own
/// documents (SPEC §33.9); there is no path to another user's row.
async fn user_of(ctx: &Ctx<'_>, caller: &Caller) -> Result<User, Problem>
  {
  let username = username_of(caller)?;
  match ctx.services.store.get_user_by_username(username).await
    {
    Ok(user) => Ok(user),
    Err(StoreError::NotFound) => Err(not_found("The user does not exist.")),
    Err(err) => Err(store_problem(err)),
    }
  }

/// The `{key}` path parameter with the pattern of section 33.9. Any other
/// key is `400` `validation` with the pointer `/params/key`.
fn appdata_key(params: &Value) -> Result<String, Problem>
  {
  let key = params.get("key").and_then(Value::as_str).unwrap_or("");
  if appdata_key_ok(key)
    {
    return Ok(key.to_string());
    }
  Err(validation("/params/key", "The key must match ^[a-z0-9][a-z0-9._-]{0,63}$."))
  }

/// The `version` body member: the version this write replaces, `0` to
/// create the document (SPEC §33.9).
fn replaced_version(map: &Map<String, Value>) -> Result<i64, Problem>
  {
  match map.get("version")
    {
    Some(Value::Number(value)) => value.as_i64().filter(|version| *version >= 0).ok_or_else(|| validation("/version", "Expected a non-negative integer.")),
    Some(_) => Err(validation("/version", "Expected a non-negative integer.")),
    None => Err(validation("/version", "Required.")),
    }
  }
