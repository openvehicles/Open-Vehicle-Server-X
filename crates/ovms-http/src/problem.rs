// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! RFC 9457 problem documents and the handler result the WebSocket dispatcher
//! will reuse. HTTP `204` sends no body; `body` is JSON `null` for that caller.

use serde_json::
  {
  json,
  Value,
  };

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError
  {
  pub pointer: String,
  pub detail: String,
  }

#[derive(Debug, Clone)]
pub struct Problem
  {
  pub status: u16,
  pub code: &'static str,
  pub title: &'static str,
  pub detail: Box<str>,
  pub errors: Box<[FieldError]>,
  pub authenticate: Option<Box<str>>,
  pub retry_after: Option<u64>,
  pub allow: Option<Box<str>>,
  }

/// Boxes a detail string.
fn boxed(text: impl Into<String>) -> Box<str>
  {
  text.into().into_boxed_str()
  }

/// SPEC §13: one WARN per authentication failure, inside the request's
/// connection span so the line carries `#<id>@<peer>/<proto>`. The message is
/// exactly `authentication failed`; no username, credential, or reason is
/// ever part of it.
pub(crate) fn note_auth_failed(ws: bool)
  {
  if ws
    {
    tracing::warn!(target: "ws", "authentication failed");
    }
  else
    {
    tracing::warn!(target: "http", "authentication failed");
    }
  }

impl Problem
  {
  /// The RFC 9457 JSON body: type, title, status, detail and code, plus
  /// the field errors when present.
  pub fn json(&self) -> Value
    {
    let mut body = json!(
      {
      "type": "about:blank",
      "title": self.title,
      "status": self.status,
      "detail": self.detail.as_ref(),
      "code": self.code,
      });
    if !self.errors.is_empty()
      {
      body["errors"] = json!(self.errors.iter().map(|item| json!({"pointer": item.pointer, "detail": item.detail})).collect::<Vec<_>>());
      }
    body
    }
  }

/// A `400` with one field error at a JSON pointer.
pub fn validation(pointer: &str, detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 400,
    code: "validation",
    title: "Bad Request",
    detail: boxed("The request is invalid."),
    errors: vec![FieldError
      {
      pointer: pointer.to_string(),
      detail: detail.into(),
      }]
      .into_boxed_slice(),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `401` with the `WWW-Authenticate: Bearer` header; `error="invalid_token"`
/// is added when a credential was presented and refused (SPEC §13).
pub fn unauthorized(code: &'static str, detail: impl Into<String>, presented: bool) -> Problem
  {
  let mut header = String::from("Bearer realm=\"ovms\"");
  if presented
    {
    header.push_str(", error=\"invalid_token\"");
    }
  Problem
    {
    status: 401,
    code,
    title: "Unauthorized",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: Some(boxed(header)),
    retry_after: None,
    allow: None,
    }
  }

/// A `403` without a scope error.
pub fn forbidden(code: &'static str, detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 403,
    code,
    title: "Forbidden",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `403` for a credential without the named permission, with the
/// `insufficient_scope` error in `WWW-Authenticate`.
pub fn insufficient_scope(permission: &str) -> Problem
  {
  Problem
    {
    status: 403,
    code: "insufficient_scope",
    title: "Forbidden",
    detail: boxed(format!("The credential does not include the {permission} permission.")),
    errors: Box::from([]),
    authenticate: Some(boxed(format!("Bearer realm=\"ovms\", error=\"insufficient_scope\", scope=\"{permission}\""))),
    retry_after: None,
    allow: None,
    }
  }

/// A `404` for a resource that does not exist (distinct from
/// [`feature_disabled`], which is a disabled operation).
pub fn not_found(detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 404,
    code: "not_found",
    title: "Not Found",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// The operation is disabled by configuration, for example password reset
/// without `http.public_url` (SPEC §9.1). The contract lists `feature_disabled`.
pub fn feature_disabled() -> Problem
  {
  Problem
    {
    status: 404,
    code: "feature_disabled",
    title: "Not Found",
    detail: boxed("The feature is disabled on this server."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A WebAuthn attestation failed verification. The contract lists
/// `passkey_invalid` among the `400` codes (`me.passkeys.create`).
pub fn passkey_invalid() -> Problem
  {
  Problem
    {
    status: 400,
    code: "passkey_invalid",
    title: "Bad Request",
    detail: boxed("The passkey attestation is not valid."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A verification or password reset link token is unknown, used, expired,
/// or malformed. One answer for every case, so a token cannot be probed.
pub fn link_token_invalid() -> Problem
  {
  Problem
    {
    status: 400,
    code: "link_token_invalid",
    title: "Bad Request",
    detail: boxed("The link token is not valid."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// The registration CAPTCHA payload is missing, wrong, expired or already
/// used (SPEC §9.1). The detail says nothing about which check failed.
pub fn captcha_invalid() -> Problem
  {
  Problem
    {
    status: 400,
    code: "captcha_invalid",
    title: "Bad Request",
    detail: boxed("The CAPTCHA answer is not valid."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// `auth.app.authorize`: `redirect` is not exactly an entry of
/// `[auth] app_redirects` (SPEC §33.3). The server never redirects to it.
pub fn app_redirect_invalid() -> Problem
  {
  Problem
    {
    status: 400,
    code: "app_redirect_invalid",
    title: "Bad Request",
    detail: boxed("The redirect address is not allowed."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// `auth.app.token`: the code is unknown, used or expired, the verifier is
/// wrong, the web session has ended or the user is disabled (SPEC §33.3).
/// One answer for all of them.
pub fn app_code_invalid() -> Problem
  {
  Problem
    {
    status: 400,
    code: "app_code_invalid",
    title: "Bad Request",
    detail: boxed("The sign-in code is not valid."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// The OIDC callback failed: bad `state`, `nonce` or code, an unverifiable
/// ID token, or the provider answered `error`. The contract lists
/// `oidc_failed` among the `400` codes; the detail explains the refusal
/// without leaking the provider's own `error_description`.
pub fn oidc_failed(detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 400,
    code: "oidc_failed",
    title: "Bad Request",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `405` carrying the path's allowed methods in `Allow`.
pub fn method_not_allowed(allow: String) -> Problem
  {
  Problem
    {
    status: 405,
    code: "method_not_allowed",
    title: "Method Not Allowed",
    detail: boxed("The method is not allowed for this path."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: Some(boxed(allow)),
    }
  }

/// A `409` for a state conflict (duplicate name, still-linked account...).
pub fn conflict(code: &'static str, detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 409,
    code,
    title: "Conflict",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `413` when the body or header block is over its cap.
pub fn payload_too_large() -> Problem
  {
  Problem
    {
    status: 413,
    code: "payload_too_large",
    title: "Payload Too Large",
    detail: boxed("The request body exceeds the limit."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `415` for a body with the wrong content type.
pub fn unsupported_media_type(detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 415,
    code: "unsupported_media_type",
    title: "Unsupported Media Type",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `429` with `Retry-After` (at least one second).
pub fn too_many(code: &'static str, detail: impl Into<String>, retry_after: u64) -> Problem
  {
  Problem
    {
    status: 429,
    code,
    title: "Too Many Requests",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: Some(retry_after.max(1)),
    allow: None,
    }
  }

/// A `408` when the body did not arrive inside the read window.
pub fn request_timeout() -> Problem
  {
  Problem
    {
    status: 408,
    code: "request_timeout",
    title: "Request Timeout",
    detail: boxed("The request body was not received in time."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `503` for a dependency that is down or a limit that is full.
pub fn unavailable(detail: impl Into<String>) -> Problem
  {
  Problem
    {
    status: 503,
    code: "unavailable",
    title: "Service Unavailable",
    detail: boxed(detail),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// Review M5: the CAPTCHA used set holds its cap of unexpired entries, so no
/// new challenge can be tracked. `503`, not `429`: the caller did nothing
/// wrong, the server is temporarily out of tracking slots.
pub fn captcha_busy() -> Problem
  {
  Problem
    {
    status: 503,
    code: "captcha_busy",
    title: "Service Unavailable",
    detail: boxed("The CAPTCHA is busy. Try again shortly."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// The contract lists no code for status 501. `unavailable` is a listed code;
/// the status stays 501 so a client can tell the operation is not built yet.
pub fn not_implemented() -> Problem
  {
  Problem
    {
    status: 501,
    code: "unavailable",
    title: "Not Implemented",
    detail: boxed("This operation is not implemented."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A `500`. The detail says nothing about the failure (SPEC §14).
pub fn internal() -> Problem
  {
  Problem
    {
    status: 500,
    code: "internal",
    title: "Internal Server Error",
    detail: boxed("The server could not complete the request."),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

#[derive(Debug, Clone)]
pub enum SessionCookie
  {
  Set(String),
  Clear,
  }

#[derive(Debug, Clone)]
pub struct Answer
  {
  pub status: u16,
  pub body: Value,
  pub location: Option<String>,
  pub cookie: Option<SessionCookie>,
  }

/// A `200` JSON answer.
pub fn ok(body: Value) -> Answer
  {
  Answer
    {
    status: 200,
    body,
    location: None,
    cookie: None,
    }
  }

/// A `201` with the new resource's `Location`.
pub fn created(location: String, body: Value) -> Answer
  {
  Answer
    {
    status: 201,
    body,
    location: Some(location),
    cookie: None,
    }
  }

/// A `202` with the accepted work's `Location`.
pub fn accepted(location: String, body: Value) -> Answer
  {
  Answer
    {
    status: 202,
    body,
    location: Some(location),
    cookie: None,
    }
  }

/// A `204` with no body (SPEC §13: JSON `null` on the WebSocket path).
pub fn no_content() -> Answer
  {
  Answer
    {
    status: 204,
    body: Value::Null,
    location: None,
    cookie: None,
    }
  }
