// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The support v2 operations (SPEC sections 26.3, 26.5, 26.6, 26.8) and the
//! shared attachment routes `files.create` and `files.get`. JSON only: the
//! HTML pages are gone.
//!
//! The ticket rules live in [`crate::support`]; this module turns them into
//! the contract's problem documents and schemas.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::
  {
  DefaultBodyLimit,
  Path,
  Query,
  Request,
  State,
  };
use axum::http::
  {
  header,
  HeaderMap,
  HeaderValue,
  Method,
  StatusCode,
  };
use axum::response::
  {
  IntoResponse,
  Response,
  };
use axum::routing::
  {
  get,
  post,
  };
use axum::Router;
use serde::Deserialize;
use serde_json::
  {
  json,
  Value,
  };

use ovms_auth::COOKIE;
use ovms_core::Principal;
use ovms_http::
  {
  conflict,
  forbidden,
  not_found,
  payload_too_large,
  request_timeout,
  too_many,
  unauthorized,
  unavailable,
  unsupported_media_type,
  validation,
  Problem,
  RawBody,
  };
use ovms_store::
  {
  Attachment,
  Grant,
  NewAttachment,
  Post,
  PostKind,
  Thread,
  ThreadKind,
  TicketStatus,
  };

use crate::files::
  {
  serve_headers,
  storage_path,
  Kind,
  UploadLimits,
  };
use crate::markdown::
  {
  render,
  AttachmentRef,
  LengthError,
  };
use crate::page::origin_ok;
// The revisions page parameters are shared with the forum (SPEC §31 N10).
use crate::api_forum::RevisionsQuery;
use crate::support::
  {
  self,
  Actor,
  Engineer,
  LinkedVehicle,
  Refused,
  StatusEvent,
  TicketMail,
  };
use crate::web::DiscussDeps;

/// The support routes and the attachment routes, nested so a path outside
/// them falls through to the HTTP app (SPEC section 26.1).
pub fn router<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  Router::new()
    .merge(crate::web::support_router(deps.clone()))
    .nest("/api/v2/support", support_routes(deps.clone()))
    .nest("/files", file_routes(deps))
  }

/// `files.create` and `files.get` alone (`x-feature: "forum,support"`):
/// a forum-only build mounts these, a support build gets them from
/// [`router`].
pub fn files_router<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  Router::new().nest("/files", file_routes(deps))
  }

/// The `/api/v2/support/...` routes, one handler per contracted operation
/// (SPEC sections 26.5, 26.8).
fn support_routes<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  Router::new()
    .route("/tickets", get(tickets_list::<M>).post(tickets_create::<M>))
    .route("/tickets/{ticket_id}", get(ticket_get::<M>).patch(ticket_update::<M>))
    .route("/engineers", get(engineers_list::<M>))
    .route("/tickets/{ticket_id}/posts", post(posts_create::<M>))
    .route("/tickets/{ticket_id}/read", post(read_mark::<M>))
    .route("/tickets/{ticket_id}/request-access", post(request_access::<M>))
    .route("/posts/{post_id}", axum::routing::patch(post_update::<M>).delete(post_delete::<M>))
    .route("/posts/{post_id}/revisions", get(post_revisions::<M>))
    .with_state(deps)
  }

/// The attachment routes: `POST /files` to upload, `GET /files/{id}/{name}`
/// to download (SPEC section 26.8).
fn file_routes<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  Router::new()
    .route("/", post(files_create::<M>))
    .route("/{attachment_id}/{name}", get(files_get::<M>))
    .layer(DefaultBodyLimit::disable())
    .with_state(deps)
  }

/// The multipart framing allowed above `attachment_max_bytes`.
const UPLOAD_FRAMING_BYTES: u64 = 64 * 1024;

/// SCL-06: the read chunk of a streamed attachment download. One read holds
/// this much, never the file.
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// The time an upload body may take (SPEC section 26.8).
const UPLOAD_SECONDS: std::time::Duration = std::time::Duration::from_secs(120);

/// One request access per ticket per hour (SPEC section 26.5).
const ACCESS_REQUEST_MS: i64 = 60 * 60 * 1000;

/// Grants ended within this window stay in `support.ticket.get` (the
/// contract: active, and ended in the last 7 days).
const GRANT_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Activity rows returned at most (the contract: at most 1000).
const ACTIVITY_LIMIT: i64 = 1000;

// -- the operations -------------------------------------------------------

#[derive(Deserialize, Default)]
struct ListParams
  {
  status: Option<String>,
  assignee: Option<String>,
  opener: Option<String>,
  limit: Option<i64>,
  cursor: Option<String>,
  }

/// `support.tickets.list` (SPEC section 26.5): the caller's own tickets, or
/// the whole queue for an engineer, with status, assignee and opener filters.
async fn tickets_list<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Query(params): Query<ListParams>, headers: HeaderMap) -> Response
  {
  let actor = match signed_in(&deps, &headers).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let status = match params.status.as_deref()
    {
    None => None,
    Some("open") => Some(TicketStatus::Open),
    Some("answered") => Some(TicketStatus::Answered),
    Some("closed") => Some(TicketStatus::Closed),
    Some(_) => return problem_response(validation("/params/status", "status is open, answered or closed.")),
    };
  if !actor.sees_queue() && (params.assignee.is_some() || params.opener.is_some())
    {
    let pointer = if params.assignee.is_some() { "/params/assignee" } else { "/params/opener" };
    return problem_response(validation(pointer, "Only a support engineer can filter the queue."));
    }
  let limit = match page_limit(params.limit, 50)
    {
    Ok(limit) => limit,
    Err(problem) => return problem_response(problem),
    };
  let cursor = match decode_ticket_cursor(params.cursor.as_deref())
    {
    Ok(cursor) => cursor,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  // A caller who is not an engineer sees only the tickets they opened, and
  // the queue filters are refused above. An unknown username lists nothing
  // (SPEC §26.5), filtered here rather than after the page.
  let (assignee_id, unassigned, unknown, author_id) = if actor.sees_queue()
    {
    let (assignee_id, unassigned, unknown) = match params.assignee.as_deref()
      {
      Some("none") => (None, true, false),
      Some("me") => (Some(actor.user_id), false, false),
      Some(name) => match name_id(&deps, name)
        {
        Some(id) => (Some(id), false, false),
        None => (None, false, true),
        },
      None => (None, false, false),
      };
    let author_id = match params.opener.as_deref()
      {
      Some(name) => match name_id(&deps, name)
        {
        Some(id) => Some(id),
        None => return ok(json!({"items": [], "next_cursor": Value::Null})),
        },
      None => None,
      };
    (assignee_id, unassigned, unknown, author_id)
    }
  else
    {
    (None, false, false, Some(actor.user_id))
    };
  if unknown
    {
    return ok(json!({"items": [], "next_cursor": Value::Null, "can": {"queue": actor.sees_queue()}}));
    }
  let filter = ovms_store::TicketFilter
    {
    status,
    assignee_id,
    unassigned,
    author_id,
    page: 1,
    per_page: limit,
    // SPEC §26.14: a deleted ticket leaves the opener's lists, and stays
    // in the queue for support engineers and admins.
    include_deleted: actor.sees_queue(),
    };
  let rows = match store.list_tickets_after(&filter, unassigned, cursor, limit + 1).await
    {
    Ok(rows) => rows,
    Err(err) => return problem_response(store_problem(&err)),
    };
  let more = rows.len() as i64 > limit;
  let page: Vec<_> = rows.into_iter().take(limit as usize).collect();
  let next = page.last().filter(|_| more).map(|thread| encode_ticket_cursor(thread.last_post_at, thread.id));
  let mut items = Vec::new();
  for thread in &page
    {
    let unread = store.unread_count(actor.user_id, thread.id).await.unwrap_or(0);
    items.push(ticket_json(&deps, thread, unread).await);
    }
  ok(json!({"items": items, "next_cursor": next, "can": {"queue": actor.sees_queue()}}))
  }

#[derive(Deserialize)]
struct TicketCreate
  {
  title: String,
  body: String,
  vehicle_id: Option<String>,
  attachments: Option<Vec<i64>>,
  /// SPEC §26.13: ask the module for a summary and record it on the first post.
  /// Defaults to true. Needs `vehicle_id`; with no vehicle it does nothing.
  #[serde(default = "summary_wanted")]
  module_summary: bool,
  /// The text of a module summary to store with the linked vehicle when it is
  /// offline (source `upload`, interface `ticket`; the section 8.6 upload
  /// rules). Absent uploads nothing.
  module_summary_upload: Option<String>,
  /// The access the opener offers the assignee. It needs a vehicle.
  support_access: Option<AccessOffer>,
  }

#[derive(Deserialize)]
struct AccessOffer
  {
  perms: String,
  hours: i64,
  }

/// `module_summary` defaults to true (SPEC §26.13): a ticket linked to a
/// vehicle asks for the summary unless the caller says not to.
fn summary_wanted() -> bool
  {
  true
  }

/// `perms` is `read` or `read,command` and `hours` is 24, 48 or 168 (SPEC
/// §26.13). Anything else is refused.
fn support_access_of(offer: &AccessOffer) -> Option<ovms_store::SupportAccess>
  {
  if offer.perms != "read" && offer.perms != "read,command"
    {
    return None;
    }
  if !matches!(offer.hours, 24 | 48 | 168)
    {
    return None;
    }
  Some(ovms_store::SupportAccess { perms: offer.perms.clone(), hours: offer.hours })
  }

/// `support.engineers.list` (SPEC §26.13): the assignment dropdown's
/// options. Engineers and admins only; everyone else gets `404`.
async fn engineers_list<M: TicketMail>(State(deps): State<DiscussDeps<M>>, headers: HeaderMap) -> Response
  {
  let actor = match signed_in(&deps, &headers).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  // SPEC §26.13: the Assignee select. Engineers and admins only; everyone
  // else cannot tell the list exists.
  if !actor.sees_queue()
    {
    return problem_response(not_found("Not found."));
    }
  let items: Vec<Value> = engineers_of(&deps).await.into_iter()
    .map(|engineer| json!({"username": engineer.username, "name": engineer.username}))
    .collect();
  ok(json!({"items": items}))
  }

/// `support.tickets.create` (SPEC section 26.5): open a ticket, link the
/// uploads, mail, and fetch the module summary when asked.
async fn tickets_create<M: TicketMail>(State(deps): State<DiscussDeps<M>>, request: Request) -> Response
  {
  let (parts, body) = request.into_parts();
  let actor = match writer(&deps, &parts, true).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let body = match json_body::<TicketCreate>(&parts.headers, Request::from_parts(parts.clone(), body), false).await
    {
    Ok(body) => body,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let owned = own_vehicle(&deps, &actor, body.vehicle_id.as_deref()).await;
  let access = match body.support_access.as_ref()
    {
    None => None,
    Some(offered) => Some(match support_access_of(offered)
      {
      Some(access) => access,
      None => return problem_response(validation("/support_access", "perms is read or read,command, and hours is 24, 48 or 168.")),
      }),
    };
  let now = support::now_ms();
  let thread = match support::open_ticket(&store, &actor, &body.title, &body.body, body.vehicle_id.as_deref(), owned, access, &deps.limits.tickets, now).await
    {
    Ok(thread) => thread,
    Err(err) => return problem_response(refused(&err)),
    };
  let post_id = first_post_id(&store, thread.id).await;
  if let Err(problem) = link_attachments(&store, &actor, thread.id, post_id, body.attachments.as_deref().unwrap_or(&[])).await
    {
    return problem_response(problem);
    }
  if let Some(post) = store.post(post_id).await.ok().flatten()
    {
    deps.mail.on_ticket_post(&thread, &post).await;
    }
  // SPEC §26.13: the module summary is fetched after the ticket exists, and
  // no transaction is held across the wait.
  let (summary, reason, summary_id) = if body.module_summary
    {
    module_summary(&deps, &actor, &thread, post_id, body.module_summary_upload.as_deref()).await
    }
  else
    {
    ("not_requested".to_string(), None, None)
    };
  let mut answer = ticket_json(&deps, &thread, 0).await;
  if let Some(object) = answer.as_object_mut()
    {
    object.insert("module_summary".to_string(), Value::String(summary));
    object.insert("module_summary_reason".to_string(), reason.map(Value::String).unwrap_or(Value::Null));
    object.insert("module_summary_id".to_string(), summary_id.map(|id| Value::Number(id.into())).unwrap_or(Value::Null));
    }
  created(&format!("/api/v2/support/tickets/{}", thread.id), answer)
  }

#[derive(Deserialize, Default)]
struct GetParams
  {
  limit: Option<i64>,
  cursor: Option<String>,
  }

/// `support.ticket.get` (SPEC section 26.5): the ticket page, one page of
/// posts, the grant panel and the activity for staff.
async fn ticket_get<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(ticket_id): Path<i64>, Query(params): Query<GetParams>, headers: HeaderMap) -> Response
  {
  let actor = match signed_in(&deps, &headers).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let limit = match page_limit(params.limit, 25)
    {
    Ok(limit) => limit,
    Err(problem) => return problem_response(problem),
    };
  let cursor = match decode_post_cursor(params.cursor.as_deref())
    {
    Ok(cursor) => cursor,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let thread = match visible(&store, &actor, ticket_id).await
    {
    Ok(thread) => thread,
    Err(problem) => return problem_response(problem),
    };
  let now = support::now_ms();
  let extras = ticket_extras(&deps, ticket_id, &thread).await;
  let _ = linked_vehicle(&deps, &thread).await;
  let posts = match store.posts_after(ticket_id, cursor, limit + 1).await
    {
    Ok(posts) => posts,
    Err(err) => return problem_response(store_problem(&err)),
    };
  let more = posts.len() as i64 > limit;
  let page: Vec<_> = posts.into_iter().take(limit as usize).collect();
  let next = page.last().filter(|_| more).map(|post| encode_post_cursor(post.id));
  let prev = match cursor
    {
    Some(_) => page.first().map(|post| encode_post_cursor(post.id - 1)),
    None => None,
    };
  let reveal = actor.sees_queue();
  let mut items = Vec::new();
  for post in &page
    {
    items.push(post_json(&deps, post, reveal || post.author_id == Some(actor.user_id), actor.sees_queue(), None).await);
    }
  // SPEC §26.14: a deleted post that nothing visible follows is not shown.
  items.retain(|item| !item.as_object().is_some_and(|object| object.is_empty()));
  let last_read = store.last_read(actor.user_id, ticket_id).await.ok().flatten();
  let unread = store.unread_count(actor.user_id, ticket_id).await.unwrap_or(0);
  let locked = thread.locked || locked_closed(&thread, now);
  let opener = thread.author_id == Some(actor.user_id);
  let active_grant = extras.grants.iter().any(|grant| grant.grantee_id == actor.user_id && grant.revoked_at.is_none() && grant.expires_at > now);
  let can_grant = opener && thread.vehicle_key.is_some() && thread.assignee_id.is_some() && thread.status != Some(TicketStatus::Closed);
  let can_request = thread.assignee_id == Some(actor.user_id) && thread.vehicle_key.is_some() && !active_grant;
  let can_summaries = thread.vehicle_key.as_deref().is_some_and(|vehicle| summary_readable(&deps, &actor, vehicle));
  let engineers: Option<Vec<Value>> = if actor.sees_queue()
    {
    Some(extras.engineers.iter().map(|engineer| json!({"username": engineer.username})).collect())
    }
  else
    {
    None
    };
  let grants: Vec<Value> = extras.grants.iter()
    .filter(|grant| grant.revoked_at.is_none_or(|at| now - at <= GRANT_WINDOW_MS) && grant.expires_at > now - GRANT_WINDOW_MS)
    .map(|grant| grant_json(&deps, grant))
    .collect();
  let activity: Vec<Value> = extras.activity.iter().take(ACTIVITY_LIMIT as usize).map(|row| json!(
    {
    "at": rfc3339(row.at),
    "kind": row.kind,
    "actor": row.actor,
    "detail": row.detail,
    })).collect();
  let can_reply = actor.may_write() && !locked && (opener || actor.sees_queue());
  // SPEC §26.12 "Reply reason", applied to a ticket: why the reply box is
  // closed. A closed ticket past the reopen window is `closed_locked`.
  let reply_blocked = if !actor.enabled { Some("account_disabled") }
    else if !actor.email_verified { Some("email_not_verified") }
    else if locked_closed(&thread, now) { Some("closed_locked") }
    else if locked { Some("locked") }
    else { None };
  let muted_until = store.settings(actor.user_id).await.ok().and_then(|settings| settings.muted_until).filter(|until| *until > now);
  ok(json!(
    {
    "ticket": ticket_json(&deps, &thread, unread).await,
    "posts": {"items": items, "next_cursor": next, "prev_cursor": prev},
    "activity": activity,
    "grants": grants,
    "engineers": engineers,
    "can":
      {
      "reply": can_reply,
      "reply_blocked": reply_blocked,
      "muted_until": muted_until.map(rfc3339),
      "close": actor.may_write() && thread.status != Some(TicketStatus::Closed) && (opener || actor.sees_queue()),
      "assign": actor.sees_queue(),
      "grant": can_grant,
      "request_access": can_request,
      "summaries": can_summaries,
      },
    "locked": locked,
    "last_read_post_id": last_read,
    }))
  }

#[derive(Deserialize)]
#[allow(dead_code)]
struct TicketPatch
  {
  status: Option<String>,
  assignee: Option<Option<String>>,
  }

/// `support.ticket.update` (SPEC section 26.5): a merge patch of `status`
/// (`closed` only), `assignee` (engineers only) and `support_access`
/// (opener only), with the grant and mail consequences of each.
async fn ticket_update<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(ticket_id): Path<i64>, request: Request) -> Response
  {
  let (parts, body) = request.into_parts();
  let actor = match writer(&deps, &parts, true).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let patch = match json_body::<Value>(&parts.headers, Request::from_parts(parts.clone(), body), true).await
    {
    Ok(patch) => patch,
    Err(problem) => return problem_response(problem),
    };
  let Some(object) = patch.as_object()
  else
    {
    return problem_response(validation("", "The body is a JSON object."));
    };
  if object.is_empty()
    {
    return problem_response(validation("", "At least one of status, assignee or support_access is required."));
    }
  for key in object.keys()
    {
    if key != "status" && key != "assignee" && key != "support_access"
      {
      return problem_response(validation(&format!("/{key}"), "Only status, assignee and support_access can be changed."));
      }
    }
  let status = match object.get("status")
    {
    None => None,
    Some(Value::String(value)) if value == "closed" => Some("closed"),
    Some(_) => return problem_response(validation("/status", "Only closed can be set.")),
    };
  let assignee_present = object.contains_key("assignee");
  if assignee_present && !actor.sees_queue()
    {
    return problem_response(forbidden("forbidden", "Only a support engineer can assign a ticket."));
    }
  let store = deps.store.discuss();
  let thread = match visible(&store, &actor, ticket_id).await
    {
    Ok(thread) => thread,
    Err(problem) => return problem_response(problem),
    };
  let now = support::now_ms();
  let mut events = Vec::new();
  // An assignee change on a closed ticket is refused before anything is
  // applied, so a patch that closes and assigns in one call cannot close
  // first and then assign (review RC-3).
  if assignee_present
    {
    let will_be_closed = status == Some("closed") || thread.status == Some(TicketStatus::Closed);
    let changes_assignee = match object.get("assignee")
      {
      Some(Value::String(_)) => true,
      Some(Value::Null) => thread.assignee_id.is_some(),
      _ => true,
      };
    if will_be_closed && changes_assignee
      {
      return problem_response(conflict("ticket_closed", "The ticket is closed."));
      }
    }
  // SPEC §26.13: only the opener changes the offer. Null withdraws it and
  // revokes the grant it created.
  if object.contains_key("support_access")
    {
    if thread.author_id != Some(actor.user_id)
      {
      return problem_response(forbidden("forbidden", "Only the opener can change the offered access."));
      }
    let offered = match object.get("support_access")
      {
      Some(Value::Null) => None,
      Some(value) => match serde_json::from_value::<AccessOffer>(value.clone()).ok().as_ref().and_then(support_access_of)
        {
        Some(access) => Some(access),
        None => return problem_response(validation("/support_access", "perms is read or read,command, and hours is 24, 48 or 168.")),
        },
      None => None,
      };
    if offered.is_some() && thread.vehicle_key.is_none()
      {
      return problem_response(validation("/support_access", "An offer needs a vehicle."));
      }
    // D10 (SPEC §30): an offer cannot be made or changed on a closed
    // ticket, one closed by this patch included — a grant from it would
    // outlive the close that revokes it.
    if offered.is_some() && (thread.status == Some(TicketStatus::Closed) || status == Some("closed"))
      {
      return problem_response(conflict("conflict", "An access offer cannot be made on a closed ticket."));
      }
    // Withdrawing revokes first and clears the offer only when the revoke
    // worked, so a failed revoke never leaves a live grant with no offer
    // behind it (review RC-7).
    if offered.is_none() && let Err(problem) = revoke_ticket_grants(&deps, ticket_id, Some(actor.user_id)).await
      {
      return problem_response(problem);
      }
    if let Err(err) = store.set_support_access(ticket_id, offered.as_ref()).await
      {
      return problem_response(store_problem(&err));
      }
    // Setting an offer on a ticket that already has an assignee issues the
    // grant now, from the offer just stored (review RC-8).
    if let Some(access) = offered.as_ref() && let Some(assignee_id) = thread.assignee_id
      {
      let mut fresh = thread.clone();
      fresh.support_access_perms = Some(access.perms.clone());
      fresh.support_access_hours = Some(access.hours);
      let engineers = engineers_of(&deps).await;
      if let Some(engineer) = engineers.iter().find(|engineer| engineer.user_id == assignee_id)
        && let Some(post) = issue_offer(&deps, &actor, &fresh, engineer, now, None).await
        {
        events.push(post);
        }
      }
    }
  if status == Some("closed") && thread.status != Some(TicketStatus::Closed)
    {
    let mut revoked = Vec::new();
    match support::close(&store, &actor, ticket_id, now, &mut |id| revoked.push(id)).await
      {
      Ok((_, post)) =>
        {
        revoke_grants(&deps, &revoked, None).await;
        events.push(post);
        // Closing clears the stored offer, so a later assignment of the
        // reopened ticket does not revive a grant the opener withdrew by
        // closing (review RC-3).
        if let Err(err) = store.set_support_access(ticket_id, None).await
          {
          tracing::error!(target: "discuss", "the offer of ticket {ticket_id} was not cleared on close: {err}");
          }
        }
      Err(err) => return problem_response(refused(&err)),
      }
    }
  if assignee_present
    {
    let chosen = match object.get("assignee").and_then(Value::as_str)
      {
      Some(name) =>
        {
        let engineers = engineers_of(&deps).await;
        match engineers.iter().find(|engineer| engineer.username.eq_ignore_ascii_case(name))
          {
          Some(engineer) => Some(engineer.clone()),
          None => return problem_response(validation("/assignee", "The assignee must be a support engineer.")),
          }
        }
      None => None,
      };
    let current = store.thread(ticket_id).await.ok().flatten().and_then(|thread| thread.assignee_id);
    if current != chosen.as_ref().map(|engineer| engineer.user_id)
      {
      let mut revoked = Vec::new();
      let mut offered: Option<(Thread, Engineer)> = None;
      match support::assign(&store, &actor, ticket_id, chosen.as_ref(), now, &mut |id| revoked.push(id), &mut |thread, engineer| { offered = Some((thread.clone(), engineer.clone())); true }).await
        {
        Ok((_, post)) =>
          {
          revoke_grants(&deps, &revoked, None).await;
          events.push(post);
          if let Some((thread, engineer)) = offered
            {
            // D9 (SPEC §30): the moved grant keeps the original expiry. The
            // deadline is the latest grant of this ticket with the offered
            // permissions, so an unassign and a new assignment never renew
            // it either; a longer grant needs a new offer from the opener.
            let deadline = offer_deadline(&deps, ticket_id, thread.support_access_perms.as_deref()).await;
            if let Some(post) = issue_offer(&deps, &actor, &thread, &engineer, now, deadline).await
              {
              events.push(post);
              }
            }
          }
        Err(err) => return problem_response(refused(&err)),
        }
      }
    }
  let thread = match store.thread(ticket_id).await
    {
    Ok(Some(thread)) => thread,
    _ => return problem_response(not_found("Not found.")),
    };
  let unread = store.unread_count(actor.user_id, ticket_id).await.unwrap_or(0);
  let mut posts = Vec::new();
  for post in &events
    {
    posts.push(post_json(&deps, post, true, actor.sees_queue(), None).await);
    }
  ok(json!({"posts": posts, "ticket": ticket_json(&deps, &thread, unread).await}))
  }

#[derive(Deserialize)]
struct PostCreate
  {
  body: String,
  attachments: Option<Vec<i64>>,
  }

/// `support.posts.create` (SPEC section 26.5): reply to a ticket, link the
/// uploads, mail the other side, and return the reply and its event post.
async fn posts_create<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(ticket_id): Path<i64>, request: Request) -> Response
  {
  let (parts, body) = request.into_parts();
  let actor = match writer(&deps, &parts, true).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let body = match json_body::<PostCreate>(&parts.headers, Request::from_parts(parts.clone(), body), false).await
    {
    Ok(body) => body,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let now = support::now_ms();
  let (thread, post, event) = match support::reply(&store, &actor, ticket_id, &body.body, &deps.limits.tickets, now).await
    {
    Ok(done) => done,
    Err(err) => return problem_response(refused(&err)),
    };
  if let Err(problem) = link_attachments(&store, &actor, thread.id, post.id, body.attachments.as_deref().unwrap_or(&[])).await
    {
    return problem_response(problem);
    }
  let post = store.post(post.id).await.ok().flatten().unwrap_or(post);
  // Only the reply mails the other side. A status change mails nobody
  // (SPEC §26.5), so the event post is returned and never mailed.
  deps.mail.on_ticket_post(&thread, &post).await;
  let mut posts = vec![post_json(&deps, &post, true, actor.sees_queue(), None).await];
  if event.is_some()
    && let Ok(rows) = store.posts_after(ticket_id, Some(ovms_store::PostCursor { id: post.id }), 1).await
    && let Some(event_post) = rows.into_iter().next()
    {
    posts.push(post_json(&deps, &event_post, true, actor.sees_queue(), None).await);
    }
  let unread = store.unread_count(actor.user_id, ticket_id).await.unwrap_or(0);
  created(&format!("/api/v2/support/tickets/{ticket_id}"), json!({"posts": posts, "ticket": ticket_json(&deps, &thread, unread).await}))
  }

#[derive(Deserialize)]
struct ReadMark
  {
  last_post_id: i64,
  }

/// `support.read.mark` (SPEC section 26.5): move the caller's read marker
/// to `last_post_id`; the post must belong to the ticket.
async fn read_mark<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(ticket_id): Path<i64>, request: Request) -> Response
  {
  let (parts, body) = request.into_parts();
  let actor = match writer(&deps, &parts, false).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let body = match json_body::<ReadMark>(&parts.headers, Request::from_parts(parts.clone(), body), false).await
    {
    Ok(body) => body,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  if visible(&store, &actor, ticket_id).await.is_err()
    {
    return problem_response(not_found("Not found."));
    }
  let post = match store.post(body.last_post_id).await
    {
    Ok(Some(post)) if post.thread_id == ticket_id => post,
    Ok(_) => return problem_response(validation("/last_post_id", "That post is not in this ticket.")),
    Err(err) => return problem_response(store_problem(&err)),
    };
  if let Err(err) = store.mark_read(actor.user_id, ticket_id, post.id).await
    {
    return problem_response(store_problem(&err));
    }
  no_content()
  }

/// `support.ticket.request_access` (SPEC section 26.5, §26.13): the
/// assignee asks for the vehicle; an event post and one mail to the opener.
async fn request_access<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(ticket_id): Path<i64>, request: Request) -> Response
  {
  let (parts, _body) = request.into_parts();
  let actor = match writer(&deps, &parts, false).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let thread = match visible(&store, &actor, ticket_id).await
    {
    Ok(thread) => thread,
    Err(problem) => return problem_response(problem),
    };
  if thread.assignee_id != Some(actor.user_id)
    {
    return problem_response(forbidden("forbidden", "Only the assignee can request access."));
    }
  let grants = deps.store.grants_for_ticket(ticket_id).await.unwrap_or_default();
  let now = support::now_ms();
  if thread.vehicle_key.is_none()
    || grants.iter().any(|grant| grant.grantee_id == actor.user_id && grant.revoked_at.is_none() && grant.expires_at > now)
    {
    return problem_response(conflict("conflict", "The ticket has no vehicle, or the assignee already holds a grant."));
    }
  if let Ok(Some(last)) = store.last_access_request(ticket_id).await
    && now - last.created_at < ACCESS_REQUEST_MS
    {
  let wait = ((ACCESS_REQUEST_MS - (now - last.created_at) + 999) / 1000).max(1) as u64;
    return problem_response(too_many("rate_limited", "Access was already requested this hour.", wait));
    }
  let (thread, post) = match support::request_access(&store, &actor, ticket_id, &grants, now).await
    {
    Ok(done) => done,
    Err(err) => return problem_response(refused(&err)),
    };
  deps.mail.on_ticket_post(&thread, &post).await;
  let unread = store.unread_count(actor.user_id, ticket_id).await.unwrap_or(0);
  ok(json!({"posts": [post_json(&deps, &post, true, actor.sees_queue(), None).await], "ticket": ticket_json(&deps, &thread, unread).await}))
  }

/// `support.post.update` (SPEC §26.14). The author is inside the window; a
/// support engineer or an admin edits any post of a ticket they can see, at
/// any time. A moderator who is not support gets `404`, as on every ticket.
async fn post_update<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (parts, body) = request.into_parts();
  let actor = match writer(&deps, &parts, true).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let body: Value = match json_body(&parts.headers, Request::from_parts(parts.clone(), body), true).await
    {
    Ok(body) => body,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let Some((mut post, thread)) = ticket_post(&deps, &actor, post_id).await
  else
    {
    return problem_response(not_found("Not found."));
    };
  if post.kind == PostKind::Event
    {
    return problem_response(conflict("conflict", "An event post cannot be edited."));
    }
  if post.deleted_at.is_some()
    {
    return problem_response(not_found("Not found."));
    }
  let author = post.author_id == Some(actor.user_id);
  if !author && !actor.sees_queue()
    {
    return problem_response(forbidden("forbidden", "Only the author or support can edit this post."));
    }
  // SPEC §31 N11: an edit uses the full create checks, tickets included.
  // A muted account cannot edit its ticket post; support engineers and
  // admins are not bound by their own mute, as moderators are not in the
  // forum.
  if !actor.sees_queue() && muted(&store, &actor, support::now_ms()).await
    {
    return problem_response(forbidden("muted", "The account is muted."));
    }
  if author && !actor.sees_queue() && !window_open(&deps, post.created_at)
    {
    return problem_response(forbidden("edit_window_closed", "The edit window has closed."));
    }
  if !actor.sees_queue() && thread.locked
    {
    return problem_response(conflict("thread_locked", "The ticket is closed."));
    }
  let text = body.get("body").and_then(Value::as_str);
  // EDT-8 (§31 L6): the ticket edit uses the create validator (SPEC §26.4):
  // CRLF becomes LF, and the body rules of `check_body` apply, so a body
  // the store would refuse is `400` `validation`, never a 503.
  let normalized = text.map(|text| text.replace("\r\n", "\n"));
  if let Some(text) = &normalized
    && let Err(err) = crate::markdown::check_body(text)
    {
    return problem_response(validation(length_pointer(&err), err.to_string()));
    }
  let attachments: Vec<i64> = match body.get("attachments")
    {
    None | Some(Value::Null) => Vec::new(),
    Some(Value::Array(items)) => match items.iter().enumerate().map(|(index, item)| item.as_i64().ok_or(index)).collect()
      {
      Ok(ids) => ids,
      Err(index) => return problem_response(validation(&format!("/attachments/{index}"), "An attachment id is an integer.")),
      },
    Some(_) => return problem_response(validation("/attachments", "Attachments are a list of ids.")),
    };
  // SPEC §26.14: a body equal to the stored one with no new attachment
  // stores no revision and answers 200. Anything that stores something is
  // an edit: it is charged to the ticket-post create rate, and a young
  // account keeps the link and attachment ban of a create (§30 D14,
  // §31 N11).
  let changed = normalized.as_ref().is_some_and(|text| *text != post.body);
  let attaching = !attachments.is_empty();
  if changed || attaching
    {
    if let Err(problem) = ticket_edit_rate_ok(&deps, &store, &actor, normalized.as_deref().unwrap_or(post.body.as_str()), &attachments).await
      {
      return problem_response(problem);
      }
    // §31 N6: the whole edit — body, revision with the cap, attachment
    // changes — is one transaction. A failed check stores nothing. Ticket
    // posts are never in the review queue, so no mark is cleared here.
    let cap = (deps.revisions_per_post)().max(2) as i64;
    match store.edit_post_checked(post.id, normalized.as_deref().unwrap_or(post.body.as_str()), actor.user_id, &actor.username, support::now_ms(), true, &attachments, actor.user_id, cap).await
      {
      Ok(updated) => post = updated,
      // The only in-transaction refusal the checks above cannot see is a
      // bad attachment id; anything else was refused before the store.
      Err(ovms_store::StoreError::Invalid(detail)) if detail == "attachment" => return problem_response(validation("/attachments/0", "An attachment is not an unattached upload of the caller.")),
      Err(err) => return problem_response(store_problem(&err)),
      }
    }
  if actor.sees_queue() && !author
    {
    tracing::info!(target: "discuss", "support {} edited post {} of ticket {}", actor.username, post.id, thread.id);
    }
  else
    {
    tracing::debug!(target: "discuss", "author {} edited post {}", actor.username, post.id);
    }
  let editor = (post.edited_by == Some(actor.user_id)).then_some(actor.username.as_str());
  ok(post_json(&deps, &post, true, actor.sees_queue(), editor).await)
  }

/// The create checks an edit is charged with (SPEC §30 D14, §31 N11): the
/// `ticket_posts_per_hour` rate, and the new-account link and attachment
/// ban. Only an edit that stores something reaches this.
async fn ticket_edit_rate_ok<M: TicketMail>(deps: &DiscussDeps<M>, store: &ovms_store::DiscussStore, actor: &Actor, body: &str, attachments: &[i64]) -> Result<(), Problem>
  {
  let since = support::now_ms() - 60 * 60 * 1000;
  let posts = store.ticket_posts_since(actor.user_id, since).await.map_err(|_| unavailable("The rate could not be read."))?;
  if posts >= deps.limits.tickets.ticket_posts_per_hour
    {
    return Err(too_many("rate_limited", "Too many posts. Try again later.", 3600));
    }
  // The account row carries `created_at` (SPEC §26.9). A missing row is
  // not young.
  let young = deps.store.get_user(actor.user_id).await.ok()
    .is_some_and(|user| support::now_ms().saturating_sub(user.created_at) < deps.limits.new_account_hours.saturating_mul(3_600_000) as i64);
  if young
    {
    if body.contains("http://") || body.contains("https://")
      {
      return Err(validation("/body", "A new account cannot post a link."));
      }
    if !attachments.is_empty()
      {
      return Err(validation("/attachments", "A new account cannot post an attachment."));
      }
    }
  Ok(())
  }

/// The account is muted until after `now` (SPEC §26.7).
async fn muted(store: &ovms_store::DiscussStore, actor: &Actor, now: i64) -> bool
  {
  store.settings(actor.user_id).await.ok().and_then(|settings| settings.muted_until).is_some_and(|until| until > now)
  }

/// `support.post.delete` (SPEC §26.14). Deleting the first post of a ticket
/// when nobody else has a visible post deletes the whole ticket, and that
/// closes it first so its grants are revoked (SPEC §26.5).
async fn post_delete<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (parts, _) = request.into_parts();
  let actor = match writer(&deps, &parts, true).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.store.discuss();
  let Some((post, thread)) = ticket_post(&deps, &actor, post_id).await
  else
    {
    return problem_response(not_found("Not found."));
    };
  if post.kind == PostKind::Event
    {
    return problem_response(conflict("conflict", "An event post cannot be deleted."));
    }
  let author = post.author_id == Some(actor.user_id);
  if !author && !actor.sees_queue()
    {
    return problem_response(forbidden("forbidden", "Only the author or support can delete this post."));
    }
  if author && !actor.sees_queue() && !window_open(&deps, post.created_at)
    {
    return problem_response(forbidden("edit_window_closed", "The edit window has closed."));
    }
  if !actor.sees_queue() && thread.locked
    {
    return problem_response(conflict("thread_locked", "The ticket is closed."));
    }
  // Deleting a post that is already deleted answers 204 and changes nothing,
  // but only for a caller who may delete it: the checks above come first
  // (SPEC §26.14, §31 I3).
  if post.deleted_at.is_some()
    {
    return no_content();
    }
  // L6 (SPEC §26.14, §31): the ticket is closed only when deleting this
  // post really deletes it — the first post and no other author's visible
  // post. A delete that leaves only a tombstone keeps the ticket open, so
  // its grants stand. The same store rule the `can.delete_thread` hint
  // reads.
  let whole = store.delete_removes_thread(post.id).await.unwrap_or(false);
  if whole && thread.status != Some(TicketStatus::Closed)
    {
    let mut revoked = Vec::new();
    if support::close(&store, &actor, thread.id, support::now_ms(), &mut |id| revoked.push(id)).await.is_err()
      {
      return problem_response(unavailable("The ticket could not be closed."));
      }
    revoke_grants(&deps, &revoked, None).await;
    }
  if store.delete_post(post.id, actor.user_id, support::now_ms()).await.is_err()
    {
    return problem_response(unavailable("The post could not be stored."));
    }
  let _ = store.unindex_post(post.id).await;
  if actor.sees_queue() && !author
    {
    tracing::info!(target: "discuss", "support {} deleted post {} of ticket {}", actor.username, post.id, thread.id);
    }
  else
    {
    tracing::debug!(target: "discuss", "author {} deleted post {}", actor.username, post.id);
    }
  no_content()
  }

/// `support.post.revisions.list` (SPEC §26.14, §31 N10): the earlier
/// versions, newest first, 20 per page, for the author, a support engineer
/// or an admin. Anyone else who can see the post gets `404`.
async fn post_revisions<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path(post_id): Path<i64>, Query(query): Query<RevisionsQuery>, headers: HeaderMap) -> Response
  {
  let actor = match signed_in(&deps, &headers).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  let Some((post, _)) = ticket_post(&deps, &actor, post_id).await
  else
    {
    return problem_response(not_found("Not found."));
    };
  if post.author_id != Some(actor.user_id) && !actor.sees_queue()
    {
    return problem_response(not_found("Not found."));
    }
  // §31 N10: `limit` (1 to 20, default 20) and `cursor` page to older
  // rows; `next_cursor` is null on the last page.
  let (limit, cursor) = match crate::api_forum::revisions_page_of(&query)
    {
    Ok(page) => page,
    Err(problem) => return problem_response(problem),
    };
  let (rows, more) = deps.store.discuss().post_revisions_page(post.id, cursor, limit).await.unwrap_or_default();
  let items: Vec<Value> = rows.iter().map(|row| json!(
    {
    "id": row.id,
    "body": row.body,
    "html": render(&row.body, &|_| None),
    "editor_name": row.editor_name,
    "edited_at": rfc3339(row.edited_at),
    })).collect();
  let next_cursor = if more { rows.last().map(|row| row.id.to_string()) } else { None };
  ok(json!({"items": items, "next_cursor": next_cursor}))
  }

/// The ticket post, when the caller may see its ticket (SPEC §26.5). A
/// stranger, and a moderator who is not support, gets nothing.
async fn ticket_post<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, post_id: i64) -> Option<(Post, Thread)>
  {
  let store = deps.store.discuss();
  let post = store.post(post_id).await.ok().flatten()?;
  let thread = store.thread(post.thread_id).await.ok().flatten()?;
  if thread.kind != ThreadKind::Ticket || !support::can_see(Some(actor), &thread)
    {
    return None;
    }
  // SPEC §26.14, §31 N7: every ticket operation answers 404 to the opener
  // of a deleted ticket; support and admins still see it.
  if thread.deleted_at.is_some() && !actor.sees_queue()
    {
    return None;
    }
  if post.hidden && !actor.sees_queue()
    {
    return None;
    }
  Some((post, thread))
  }

/// SPEC §26.14: the author may edit or delete within
/// `[limits] edit_window_hours` of `created_at`. `0` is no limit. The
/// arithmetic saturates, so an absurd configured value cannot overflow
/// (§31 I3).
fn window_open<M: TicketMail>(deps: &DiscussDeps<M>, created_at: i64) -> bool
  {
  let hours = (deps.edit_window_hours)();
  hours == 0 || support::now_ms().saturating_sub(created_at) <= hours.saturating_mul(3_600_000) as i64
  }

// -- files ----------------------------------------------------------------

/// `files.create` (SPEC section 26.8, D31): the guards run before the body
/// is read (Origin, sign-in, gate, rate, quota, `Content-Length`), then the
/// upload is classified, stored, and its row and Markdown snippet returned.
async fn files_create<M: TicketMail>(State(deps): State<DiscussDeps<M>>, request: Request) -> Response
  {
  // The order of checks is D31 (SPEC §26.8, §30): Origin, the sign-in, the
  // upload rate, the quota and `Content-Length` all run before any body is
  // read, the bytes are passed on as `Bytes` without copies, and at most
  // `[limits] uploads_concurrent` uploads run at once, one more answering
  // `503` without reading anything.
  let (parts, body) = request.into_parts();
  if !origin_checked(&deps, &parts)
    {
    return problem_response(forbidden("forbidden", "The Origin header does not match."));
    }
  let actor = match credential(&deps, &parts.headers).await
    {
    Ok(actor) => actor,
    Err(problem) => return problem_response(problem),
    };
  if !actor.email_verified
    {
    return problem_response(forbidden("email_not_verified", "A verified email is needed."));
    }
  if !actor.enabled
    {
    return problem_response(forbidden("account_disabled", "The account is disabled."));
    }
  let store = deps.store.discuss();
  // D31: the concurrency gate. One permit per upload, held to the end of
  // the handler (the binding keeps it); a further upload finds the gate
  // full and answers 503 before its body is read, so the bodies in memory
  // stay bounded.
  let gate = crate::files::uploads_gate(&store.cache_key(), deps.limits.uploads_concurrent);
  let _permit = match gate.try_acquire()
    {
    Ok(permit) => permit,
    Err(_) => return problem_response(unavailable("Too many uploads are running. Try again shortly.")),
    };
  let now = support::now_ms();
  // D31: the rate is checked before any body is read.
  if store.uploads_since(actor.user_id, now - 60 * 60 * 1000).await.unwrap_or(u64::MAX) >= deps.limits.uploads_per_hour
    {
    return problem_response(too_many("rate_limited", "Too many uploads this hour.", 3600));
    }
  // D31: the quota is checked from `Content-Length` before the body is
  // read. The declared length carries the multipart framing, so the framing
  // allowance comes off it; a chunked body has none and is checked after
  // the read, as before.
  let length = content_length(&parts.headers);
  if let Some(length) = length
    && store.uploader_bytes(actor.user_id).await.unwrap_or(0) + length.saturating_sub(UPLOAD_FRAMING_BYTES) > deps.limits.attachment_quota_bytes
    {
    return problem_response(forbidden("quota_exceeded", "The account's uploads would pass the quota."));
    }
  let cap = deps.limits.attachment_max_bytes.saturating_add(UPLOAD_FRAMING_BYTES);
  if length.is_some_and(|length| length > cap)
    {
    return problem_response(payload_too_large());
    }
  // The body middleware does not buffer `POST /files` (SPEC §26.8), so the
  // bytes are read here, after the Origin and sign-in checks, at most the
  // cap plus the framing within 120 s. A route that did get a buffered body
  // (a test router) reads those bytes instead. The `Bytes` go on to the
  // parser and the classifier without a copy.
  let buffered = parts.extensions.get::<RawBody>().map(|raw| axum::body::Bytes::from(raw.0.clone()));
  let read = match buffered
    {
    Some(bytes) => Ok(Ok(bytes)),
    None => tokio::time::timeout(UPLOAD_SECONDS, axum::body::to_bytes(body, usize::try_from(cap).unwrap_or(usize::MAX))).await,
    };
  let bytes = match read
    {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(_)) => return problem_response(payload_too_large()),
    Err(_) => return problem_response(request_timeout()),
    };
  let Some((name, file)) = upload_part(content_type(&parts.headers), bytes)
  else
    {
    return problem_response(file_rejected("The upload has no file part."));
    };
  if file.len() as u64 > deps.limits.attachment_max_bytes
    {
    return problem_response(payload_too_large());
    }
  let prepared = match crate::files::classify_blocking(&name, file, &UploadLimits { max_bytes: deps.limits.attachment_max_bytes }).await
    {
    Ok(prepared) => prepared,
    Err(_) => return problem_response(file_rejected("The file type is not allowed.")),
    };
  // E12 (SPEC §26.8, §30) is checked where an upload is attached to a forum
  // post (`api_forum::forum_files_allowed`): a ticket takes any allowed file.
  if store.uploader_bytes(actor.user_id).await.unwrap_or(0) + prepared.size > deps.limits.attachment_quota_bytes
    {
    return problem_response(forbidden("quota_exceeded", "The account's uploads would pass the quota."));
    }
  if store_bytes(&deps, &prepared.sha256, &prepared.bytes).is_err()
    {
    return problem_response(unavailable("The file could not be stored."));
    }
  let row = match store.add_attachment(&NewAttachment
    {
    uploader_id: Some(actor.user_id),
    thread_id: None,
    post_id: None,
    sha256: prepared.sha256,
    kind: kind_text(prepared.kind).to_string(),
    content_type: prepared.content_type.to_string(),
    size: prepared.size as i64,
    name: prepared.name.clone(),
    width: prepared.width.map(i64::from),
    height: prepared.height.map(i64::from),
    created_at: now,
    }).await
    {
    Ok(row) => row,
    Err(err) =>
      {
      tracing::error!(target: "discuss", "attachment row failed: {err}");
      return problem_response(unavailable("The file could not be stored."));
      }
    };
  ok(json!({"id": row.id, "markdown": markdown_of(&prepared.name, row.id)}))
  }

/// `files.get` (SPEC section 26.8): stream a stored attachment to a reader
/// who may see it, with the cache rule of its thread and post.
async fn files_get<M: TicketMail>(State(deps): State<DiscussDeps<M>>, Path((id, _name)): Path<(i64, String)>, headers: HeaderMap) -> Response
  {
  let store = deps.store.discuss();
  let Some(row) = store.attachment(id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let actor = actor_of(&deps, &headers).await;
  if !crate::web::attachment_visible(&store, actor.as_ref(), &row).await
    {
    return problem_response(not_found("Not found."));
    }
  let path = match storage_path(&deps.data_dir, &row.sha256)
    {
    Ok(path) => path,
    Err(_) => return problem_response(not_found("Not found.")),
    };
  // SCL-06 / SPEC §26.8 (decision D31): the file streams. `tokio::fs` and
  // `ReaderStream` keep every read off the blocking pool and never hold the
  // whole file in one buffer; `Content-Length` comes from the file's
  // metadata. The other headers are unchanged.
  let file = match tokio::fs::File::open(&path).await
    {
    Ok(file) => file,
    Err(_) => return problem_response(not_found("Not found.")),
    };
  let length = match file.metadata().await
    {
    Ok(metadata) => metadata.len(),
    Err(_) => return problem_response(not_found("Not found.")),
    };
  let stream = tokio_util::io::ReaderStream::with_capacity(file, DOWNLOAD_CHUNK_BYTES);
  let kind = if row.kind == "image" { Kind::Image } else { Kind::File };
  let thread = match row.thread_id
    {
    Some(thread_id) => store.thread(thread_id).await.ok().flatten(),
    None => None,
    };
  // F11 and E12 (SPEC §30, §26.8; REG-10): `public, immutable` only for an
  // attachment of a visible, reviewed post of a visible forum thread. An
  // attachment of a hidden, deleted or not-yet-reviewed post, and any
  // non-image file of an author with no reviewed post, is `private` — the
  // content can still change status, and a shared cache must not keep it.
  let mut public = false;
  if let Some(thread) = &thread
    && thread.kind == ThreadKind::Forum
    && !thread.hidden
    && thread.deleted_at.is_none()
    && let Some(post_id) = row.post_id
    && let Ok(Some(post)) = store.post(post_id).await
    && !post.hidden
    && post.deleted_at.is_none()
    && post.reviewed_at.is_some()
    {
    public = row.kind == "image";
    if !public
      && let Some(author) = post.author_id
      {
      public = store.reviewed_post_count(author).await.unwrap_or(0) > 0;
      }
    }
  let mut response = (StatusCode::OK, Body::from_stream(stream)).into_response();
  if let Ok(value) = HeaderValue::from_str(&length.to_string())
    {
    response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
  for (name, value) in serve_headers(kind, &row.name, public)
    {
    if let (Ok(name), Ok(value)) = (header::HeaderName::try_from(name), HeaderValue::try_from(value))
      {
      response.headers_mut().insert(name, value);
      }
    }
  response
  }

// -- auth -----------------------------------------------------------------

/// A signed-in user, or the problem the contract names. An API key and a
/// bearer token are `403` `forbidden`: the discussion operations take
/// interactive credentials only.
async fn signed_in<M: TicketMail>(deps: &DiscussDeps<M>, headers: &HeaderMap) -> Result<Actor, Problem>
  {
  credential(deps, headers).await
  }

/// A state-changing request: the Origin rule first, then the sign-in.
/// `verified` also requires an enabled account with a verified email.
async fn writer<M: TicketMail>(deps: &DiscussDeps<M>, parts: &axum::http::request::Parts, verified: bool) -> Result<Actor, Problem>
  {
  if !origin_checked(deps, parts)
    {
    return Err(forbidden("forbidden", "The Origin header does not match."));
    }
  let actor = credential(deps, &parts.headers).await?;
  if !actor.enabled
    {
    return Err(forbidden("account_disabled", "The account is disabled."));
    }
  if verified && !actor.email_verified
    {
    return Err(forbidden("email_not_verified", "A verified email is needed."));
    }
  Ok(actor)
  }

/// The session cookie, or the refusal. A presented API key or bearer token
/// is `403`; no credential at all is `401`.
async fn credential<M: TicketMail>(deps: &DiscussDeps<M>, headers: &HeaderMap) -> Result<Actor, Problem>
  {
  if headers.get(header::AUTHORIZATION).is_some()
    {
    return Err(forbidden("forbidden", "The discussion operations take a signed-in session."));
    }
  let Some(cookie) = cookie_of(headers)
  else
    {
    return Err(unauthorized("unauthenticated", "Sign in to continue.", false));
    };
  let caller = match deps.auth.session_open(&cookie, ovms_store::unix_ms()).await
    {
    Ok(caller) => caller,
    Err(_) => return Err(unauthorized("unauthenticated", "Sign in to continue.", true)),
    };
  if matches!(caller.principal, Principal::ApiKey { .. }) || !caller.interactive
    {
    return Err(forbidden("forbidden", "The discussion operations take a signed-in session."));
    }
  let Some(username) = caller.principal.username()
  else
    {
    return Err(unauthorized("unauthenticated", "Sign in to continue.", true));
    };
  let Some(cached) = deps.kernel.registry().user(username)
  else
    {
    return Err(unauthorized("unauthenticated", "Sign in to continue.", true));
    };
  let user = match deps.store.get_user(cached.id).await
    {
    Ok(user) => user,
    Err(_) => return Err(unavailable("The account could not be read.")),
    };
  Ok(Actor
    {
    user_id: user.id,
    username: user.username,
    enabled: !user.disabled,
    email_verified: user.email_verified,
    is_support: user.support || user.is_admin,
    is_moderator: user.moderator,
    is_admin: user.is_admin,
    principal: Some(caller.principal.clone()),
    })
  }

/// The session principal, for a read that is allowed with no credential
/// (`files.get` of a public forum attachment).
async fn actor_of<M: TicketMail>(deps: &DiscussDeps<M>, headers: &HeaderMap) -> Option<Actor>
  {
  credential(deps, headers).await.ok()
  }

/// The value of the server's own session cookie, when the request carries one.
fn cookie_of(headers: &HeaderMap) -> Option<String>
  {
  let header = headers.get(header::COOKIE)?.to_str().ok()?;
  for part in header.split(';')
    {
    let part = part.trim();
    if let Some(value) = part.strip_prefix(COOKIE).and_then(|rest| rest.strip_prefix('='))
      {
      return Some(value.to_string());
      }
    }
  None
  }

/// The Origin rule of SPEC section 9.2 as a support write applies it.
fn origin_checked<M: TicketMail>(deps: &DiscussDeps<M>, parts: &axum::http::request::Parts) -> bool
  {
  let origin = parts.headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
  origin_ok(origin, &deps.public_url, &own_origin(deps, parts))
  }

/// The `scheme://host` the request itself arrived with, one allowed Origin.
fn own_origin<M: TicketMail>(deps: &DiscussDeps<M>, parts: &axum::http::request::Parts) -> String
  {
  let host = parts.headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost");
  let scheme = crate::web::request_scheme_of(deps, parts);
  format!("{scheme}://{host}")
  }

// -- answers --------------------------------------------------------------

/// A `200` JSON answer.
fn ok(body: Value) -> Response
  {
  json_response(StatusCode::OK, body, None)
  }

/// A `201` JSON answer with the `Location` of the new resource.
fn created(location: &str, body: Value) -> Response
  {
  json_response(StatusCode::CREATED, body, Some(location))
  }

/// A `204` for an idempotent state change, never cached.
fn no_content() -> Response
  {
  (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, "no-store")]).into_response()
  }

/// A JSON response with its `Location` when given, never cached.
fn json_response(status: StatusCode, body: Value, location: Option<&str>) -> Response
  {
  let mut response = (status, [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], body.to_string()).into_response();
  if let Some(location) = location
    && let Ok(value) = HeaderValue::try_from(location)
    {
    response.headers_mut().insert(header::LOCATION, value);
    }
  response
  }

/// A problem document as a response, with `WWW-Authenticate`,
/// `Retry-After` and `Allow` when the problem carries them.
fn problem_response(problem: Problem) -> Response
  {
  let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
  let mut response = (status,
    [(header::CONTENT_TYPE, "application/problem+json"), (header::CACHE_CONTROL, "no-store")],
    problem.json().to_string()).into_response();
  if let Some(value) = problem.authenticate.as_deref().and_then(|text| HeaderValue::try_from(text).ok())
    {
    response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
  if let Some(seconds) = problem.retry_after
    && let Ok(value) = HeaderValue::try_from(seconds.to_string())
    {
    response.headers_mut().insert(header::RETRY_AFTER, value);
    }
  if let Some(allow) = problem.allow.as_deref()
    && let Ok(value) = HeaderValue::try_from(allow.to_string())
    {
    response.headers_mut().insert(header::ALLOW, value);
    }
  response
  }

/// The `400 file_rejected` problem of an upload the classifier refused.
fn file_rejected(detail: &str) -> Problem
  {
  Problem
    {
    status: 400,
    code: "file_rejected",
    title: "Bad Request",
    detail: detail.to_string().into_boxed_str(),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// A ticket the caller may not see is `404`, never `403` (SPEC section 26.5).
async fn visible(store: &ovms_store::DiscussStore, actor: &Actor, thread_id: i64) -> Result<Thread, Problem>
  {
  let thread = match store.thread(thread_id).await
    {
    Ok(Some(thread)) => thread,
    Ok(None) => return Err(not_found("Not found.")),
    Err(err) => return Err(store_problem(&err)),
    };
  if thread.kind != ThreadKind::Ticket || !support::can_see(Some(actor), &thread)
    {
    return Err(not_found("Not found."));
    }
  // SPEC §26.14: a deleted ticket is 404 for its opener, and still shown
  // to support engineers and admins.
  if thread.deleted_at.is_some() && !actor.sees_queue()
    {
    return Err(not_found("Not found."));
    }
  Ok(thread)
  }

/// A `Refused` as the problem the operation answers with.
fn refused(err: &Refused) -> Problem
  {
  match err
    {
    Refused::NotFound => not_found("Not found."),
    Refused::NotAllowed => forbidden("email_not_verified", "A verified email is needed."),
    Refused::Length(err) => validation(length_pointer(err), err.to_string()),
    Refused::Vehicle => validation("/vehicle_id", "That vehicle is not one of yours."),
    Refused::Limited => too_many("rate_limited", "Too many tickets or posts. Try again later.", 3600),
    Refused::Locked => conflict("ticket_locked", "This ticket is closed and can no longer be reopened."),
    Refused::Closed => conflict("ticket_closed", "The ticket is closed."),
    Refused::Store(err) => store_problem(err),
    }
  }

/// The JSON pointer of a length refusal: `/title` or `/body`.
fn length_pointer(err: &LengthError) -> &'static str
  {
  match err
    {
    LengthError::TitleTooShort | LengthError::TitleTooLong => "/title",
    LengthError::BodyEmpty | LengthError::BodyTooLong => "/body",
    }
  }

/// A store failure as a problem: `404`, a validation problem, or `503`,
/// with one ERROR line per failure.
fn store_problem(err: &ovms_store::StoreError) -> Problem
  {
  tracing::error!(target: "discuss", "store error: {err}");
  match err
    {
    ovms_store::StoreError::NotFound => not_found("Not found."),
    ovms_store::StoreError::Invalid(detail) => validation("", detail.clone()),
    _ => unavailable("The store could not complete the request."),
    }
  }

// -- JSON -----------------------------------------------------------------

/// One ticket as the list, get and write operations return it, names
/// resolved through the kernel registry.
async fn ticket_json<M: TicketMail>(deps: &DiscussDeps<M>, thread: &Thread, unread: i64) -> Value
  {
  let opener = match thread.author_id
    {
    Some(id) => deps.kernel.registry().user_by_id(id).map(|user| user.username),
    None => None,
    };
  let assignee = match thread.assignee_id
    {
    Some(id) => deps.kernel.registry().user_by_id(id).map(|user| user.username),
    None => None,
    };
  let vehicle = linked_vehicle(deps, thread).await;
  json!(
    {
    "id": thread.id,
    "title": thread.title,
    "status": status_text(thread.status),
    "status_at": rfc3339(thread.status_at.unwrap_or(thread.created_at)),
    "opener_name": thread.author_name,
    "opener": opener,
    "assignee": assignee,
    "vehicle": vehicle.as_ref().map(|vehicle| json!({"id": vehicle.id, "name": vehicle.name})),
    "vehicle_name": vehicle.and_then(|vehicle| vehicle.name),
    "support_access": match (&thread.support_access_perms, thread.support_access_hours)
      {
      (Some(perms), Some(hours)) => json!({"perms": perms, "hours": hours}),
      _ => Value::Null,
      },
    "created_at": rfc3339(thread.created_at),
    "last_post_at": rfc3339(thread.last_post_at),
    "post_count": thread.post_count,
    "unread": unread,
    "deleted": thread.deleted_at.is_some(),
    })
  }

/// One ticket post as the operations return it: the rendered HTML, event
/// JSON, tombstone and staff rules, and the `can` block.
async fn post_json<M: TicketMail>(deps: &DiscussDeps<M>, post: &Post, reveal_body: bool, staff: bool, editor: Option<&str>) -> Value
  {
  let store = deps.store.discuss();
  let event = post.kind == PostKind::Event;
  let thread = store.thread(post.thread_id).await.ok().flatten();
  let locked = thread.as_ref().is_some_and(|thread| thread.locked);
  // SPEC §26.14: a reader gets a tombstone when a visible post follows the
  // deleted one, and nothing when it does not. Support and admins get the
  // full post.
  let deleted = post.deleted_at.is_some();
  let tombstone = if deleted && !staff
    {
    if !store.visible_follows(post.thread_id, post.id).await.unwrap_or(false)
      {
      return json!({});
      }
    true
    }
  else
    {
    false
    };
  let rows = if event || tombstone { Vec::new() } else { post_attachments(&store, post).await };
  let html = if event || tombstone { Value::Null } else { Value::String(render(&post.body, &lookup_of(&rows))) };
  let author = post.author_id.map(|_| post.author_name.clone()).filter(|name| name != "support" || post.author_id.is_some());
  let mut body = json!(
    {
    "id": post.id,
    "thread_id": post.thread_id,
    "kind": if event { "event" } else { "post" },
    "author_name": post.author_name,
    "author": author,
    "html": html,
    "event": event_value(post.event.as_deref()),
    "created_at": rfc3339(post.created_at),
    "edited_at": post.edited_at.map(rfc3339),
    "edited_by": editor,
    "edited_by_other": post.edited_by.is_some() && post.edited_by != post.author_id,
    "hidden": post.hidden,
    "attachments": rows.iter().map(attachment_json).collect::<Vec<_>>(),
    });
  if deleted
    {
    body["deleted"] = json!(true);
    body["deleted_at"] = json!(post.deleted_at.map(rfc3339));
    body["deleted_by_role"] = json!(role_of(post.deleted_by, post.author_id));
    }
  if post.edited_at.is_some()
    {
    body["edited_by_role"] = json!(role_of(post.edited_by, post.author_id));
    }
  if staff || post.author_id.is_some() && reveal_body
    {
    body["revision_count"] = json!(store.revision_count(post.id).await.unwrap_or(0));
    }
  // L6 (SPEC §31): the hint uses the live `[limits] edit_window_hours`, not
  // the 24 hour default, so it matches what an edit would decide now.
  body["can"] = post_can(post, reveal_body, staff, locked, window_open_at(post.created_at, (deps.edit_window_hours)()));
  if body["can"]["delete"] == json!(true)
    {
    // SPEC §26.14: the store's own rule, so the confirm text matches what
    // the delete will do.
    body["can"]["delete_thread"] = json!(store.delete_removes_thread(post.id).await.unwrap_or(false));
    }
  if reveal_body && !event && !tombstone
    {
    body["body"] = json!(post.body);
    }
  body
  }

/// SPEC §26.14: `author` when the named user wrote the post, `support`
/// otherwise, `null` when the user is unknown.
fn role_of(by: Option<i64>, author_id: Option<i64>) -> Option<&'static str>
  {
  match by
    {
    None => None,
    Some(id) if Some(id) == author_id => Some("author"),
    Some(_) => Some("support"),
    }
  }

/// SPEC §26.14: `can.edit` and `can.delete` are true for the author inside
/// the window, or for support and admins, on a post that is neither an
/// event post nor deleted. A locked ticket closes them for the author and
/// not for support.
fn post_can(post: &Post, author: bool, staff: bool, locked: bool, window_open: bool) -> Value
  {
  let allowed = if staff
    {
    true
    }
  else
    {
    author && window_open && !locked
    };
  let allowed = allowed && post.kind != PostKind::Event && post.deleted_at.is_none();
  json!({"edit": allowed, "delete": allowed})
  }

/// The window check of the `can` hint, with the live `[limits]
/// edit_window_hours` (SPEC §26.14, §31 L6). `0` is no limit, as the write
/// path's check is. The arithmetic saturates (§31 I3).
fn window_open_at(created_at: i64, hours: u64) -> bool
  {
  hours == 0 || support::now_ms().saturating_sub(created_at) <= hours.saturating_mul(3_600_000) as i64
  }

/// One attachment row as the operations return it, with its `/files` URL.
fn attachment_json(row: &Attachment) -> Value
  {
  let mut body = json!(
    {
    "id": row.id,
    "name": row.name,
    "kind": row.kind,
    "content_type": row.content_type,
    "size": row.size,
    "url": format!("/files/{}/{}", row.id, row.name),
    });
  if let Some(width) = row.width
    {
    body["width"] = json!(width);
    }
  if let Some(height) = row.height
    {
    body["height"] = json!(height);
    }
  body
  }

/// One grant as the grant panel returns it, names resolved through the
/// kernel registry.
fn grant_json<M: TicketMail>(deps: &DiscussDeps<M>, grant: &Grant) -> Value
  {
  let grantee = deps.kernel.registry().user_name(grant.grantee_id);
  let vehicle = deps.kernel.registry().vehicle(&grant.vehicle_key).map(|row| row.vehicle_id).unwrap_or_else(|| grant.vehicle_key.clone());
  let mut body = json!(
    {
    "id": grant.id,
    "vehicle_id": vehicle,
    "grantee": grantee,
    "perms": grant.perms,
    "created_at": rfc3339(grant.created_at),
    "expires_at": rfc3339(grant.expires_at),
    "ticket_id": grant.ticket_id,
    });
  if let Some(by) = grant.created_by
    {
    let name = deps.kernel.registry().user_name(by);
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
    let name = deps.kernel.registry().user_name(by);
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

/// The event JSON the store keeps, as the contract's object. The stored
/// `assigned` event names its target `to`; the contract names it `assignee`.
fn event_value(event: Option<&str>) -> Value
  {
  let Some(event) = event
  else
    {
    return Value::Null;
    };
  let mut value: Value = serde_json::from_str(event).unwrap_or(Value::Null);
  if let Some(object) = value.as_object_mut()
    && object.get("kind").and_then(Value::as_str) == Some("assigned")
    && let Some(to) = object.remove("to")
    {
    let kind = if to.as_str() == Some("nobody") { "unassigned" } else { "assigned" };
    object.insert("kind".to_string(), json!(kind));
    if kind == "assigned"
      {
      object.insert("assignee".to_string(), to);
      }
    }
  value
  }

/// The status word of a ticket (`open`, `answered`, `closed`).
fn status_text(status: Option<TicketStatus>) -> &'static str
  {
  match status
    {
    Some(TicketStatus::Open) | None => "open",
    Some(TicketStatus::Answered) => "answered",
    Some(TicketStatus::Closed) => "closed",
    }
  }

/// Closed and past the reopen window (SPEC section 26.5).
fn locked_closed(thread: &Thread, now: i64) -> bool
  {
  thread.status == Some(TicketStatus::Closed)
    && now - thread.status_at.unwrap_or(thread.created_at) > support::REOPEN_DAYS * 24 * 60 * 60 * 1000
  }

/// Milliseconds since the epoch as an RFC 3339 UTC timestamp, for the
/// support API and its callers (`crate::api_forum`).
pub(crate) fn time_text(ms: i64) -> String
  {
  rfc3339(ms)
  }

/// Milliseconds since the epoch as an RFC 3339 UTC timestamp, with the
/// millisecond part only when it is not zero.
fn rfc3339(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400) as u32;
  let (year, month, day) = civil_from_days(days);
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  let millis = ms.rem_euclid(1000) as u32;
  if millis == 0
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }
  else
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
  }

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to a date.
fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
  let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
  let year = if month <= 2 { y + 1 } else { y };
  (year, month, day)
  }

/// The inverse of [`civil_from_days`]: a date to days since 1970-01-01
/// (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64
  {
  let y = if month <= 2 { year - 1 } else { year };
  let era = y.div_euclid(400);
  let yoe = (y - era * 400) as u64;
  let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
  let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
  let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  era * 146_097 + i64::try_from(doe).unwrap_or(0) - 719_468
  }

/// The days in a month of a (possibly leap) year; `0` for a bad month.
fn days_in_month(year: i64, month: u32) -> u32
  {
  match month
    {
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    4 | 6 | 9 | 11 => 30,
    2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
    2 => 28,
    _ => 0,
    }
  }

/// An RFC 3339 date-time as unix milliseconds (SPEC §26.7, the mute's
/// `until`). `Z` and a numeric offset are accepted; the answer is UTC.
pub(crate) fn time_of(text: &str) -> Option<i64>
  {
  let text = text.trim();
  let (date, rest) = text.split_once('T')?;
  let mut parts = date.split('-');
  let year: i64 = parts.next()?.parse().ok()?;
  let month: u32 = parts.next()?.parse().ok()?;
  let day: u32 = parts.next()?.parse().ok()?;
  if parts.next().is_some() || !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month)
    {
    return None;
    }
  let (clock, offset_seconds) = split_offset(rest)?;
  let mut clock_parts = clock.split(':');
  let hour: i64 = clock_parts.next()?.parse().ok()?;
  let minute: i64 = clock_parts.next()?.parse().ok()?;
  let second_text = clock_parts.next()?;
  if clock_parts.next().is_some() || hour > 23 || minute > 59
    {
    return None;
    }
  let (second, millis) = split_seconds(second_text)?;
  if second > 59
    {
    return None;
    }
  let days = days_from_civil(year, month, day);
  let tod = hour * 3600 + minute * 60 + second;
  Some((days * 86_400 + tod - offset_seconds) * 1000 + millis)
  }

/// The clock part and the UTC offset in seconds of what follows the `T`.
fn split_offset(rest: &str) -> Option<(&str, i64)>
  {
  if let Some(clock) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z'))
    {
    return Some((clock, 0));
    }
  let (sign, index) = if let Some(index) = rest.rfind('+')
    {
    (1_i64, index)
    }
  else
    {
    (-1_i64, rest.rfind('-')?)
    };
  if index == 0
    {
    return None;
    }
  let (hours, minutes) = rest[index + 1..].split_once(':')?;
  let hours: i64 = hours.parse().ok()?;
  let minutes: i64 = minutes.parse().ok()?;
  if hours > 23 || minutes > 59
    {
    return None;
    }
  Some((&rest[..index], sign * (hours * 3600 + minutes * 60)))
  }

/// The whole seconds and milliseconds of an RFC 3339 time field; the
/// fraction is truncated to milliseconds.
fn split_seconds(text: &str) -> Option<(i64, i64)>
  {
  let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
  let second: i64 = whole.parse().ok()?;
  if frac.is_empty()
    {
    return Some((second, 0));
    }
  if !frac.bytes().all(|byte| byte.is_ascii_digit()) || frac.len() > 9
    {
    return None;
    }
  let mut millis = String::new();
  for (index, ch) in frac.chars().enumerate()
    {
    if index == 3
      {
      break;
      }
    millis.push(ch);
    }
  while millis.len() < 3
    {
    millis.push('0');
    }
  Some((second, millis.parse().ok()?))
  }

// -- cursors --------------------------------------------------------------

/// The page size of a list, `limit` clamped to 1..=100 with a default.
fn page_limit(limit: Option<i64>, default: i64) -> Result<i64, Problem>
  {
  match limit
    {
    None => Ok(default),
    Some(limit) if (1..=100).contains(&limit) => Ok(limit),
    Some(_) => Err(validation("/params/limit", "limit is 1 to 100.")),
    }
  }

/// The ticket-list cursor of the last row: `<last_post_at>.<id>`.
fn encode_ticket_cursor(last_post_at: i64, id: i64) -> String
  {
  format!("{last_post_at}.{id}")
  }

/// Parse a `cursor` query value into a ticket cursor; absent or empty is
/// the first page, anything malformed is a validation problem.
fn decode_ticket_cursor(cursor: Option<&str>) -> Result<Option<ovms_store::TicketCursor>, Problem>
  {
  let Some(cursor) = cursor.filter(|value| !value.is_empty())
  else
    {
    return Ok(None);
    };
  let Some((at, id)) = cursor.split_once('.')
  else
    {
    return Err(validation("/params/cursor", "The cursor is not valid."));
    };
  match (at.parse::<i64>(), id.parse::<i64>())
    {
    (Ok(last_post_at), Ok(id)) => Ok(Some(ovms_store::TicketCursor { last_post_at, id })),
    _ => Err(validation("/params/cursor", "The cursor is not valid.")),
    }
  }

/// The post-list cursor of the last row: the post id.
fn encode_post_cursor(id: i64) -> String
  {
  id.to_string()
  }

/// Parse a `cursor` query value into a post cursor; absent or empty is
/// the first page, anything malformed is a validation problem.
fn decode_post_cursor(cursor: Option<&str>) -> Result<Option<ovms_store::PostCursor>, Problem>
  {
  let Some(cursor) = cursor.filter(|value| !value.is_empty())
  else
    {
    return Ok(None);
    };
  match cursor.parse::<i64>()
    {
    Ok(id) => Ok(Some(ovms_store::PostCursor { id })),
    Err(_) => Err(validation("/params/cursor", "The cursor is not valid.")),
    }
  }

// -- ticket extras --------------------------------------------------------

/// What `support.ticket.get` reads beyond the thread itself: the
/// engineers, the ticket's grants, and the grant activity rows.
struct Extras
  {
  engineers: Vec<Engineer>,
  grants: Vec<Grant>,
  activity: Vec<support::Activity>,
  }

/// Read the extras of one ticket page (SPEC section 26.5): the staff list,
/// the grants made from the ticket, and their access-log rows, newest first.
async fn ticket_extras<M: TicketMail>(deps: &DiscussDeps<M>, thread_id: i64, thread: &Thread) -> Extras
  {
  let engineers = engineers_of(deps).await;
  let grants = deps.store.grants_for_ticket(thread_id).await.unwrap_or_default();
  let mut activity = Vec::new();
  if let Some(vehicle) = thread.vehicle_key.as_deref()
    && !grants.is_empty()
    {
    let ids: Vec<&str> = grants.iter().map(|grant| grant.id.as_str()).collect();
    if let Ok(rows) = deps.store.list_access(vehicle, 0, None, ACTIVITY_LIMIT).await
      {
      activity = rows.into_iter().rev()
        .filter(|row| row.grant_id.as_deref().is_some_and(|id| ids.contains(&id)))
        .map(|row| support::Activity
          {
          at: row.last_at,
          kind: row.kind,
          actor: row.actor_name,
          detail: row.detail,
          })
        .collect();
      }
    }
  Extras { engineers, grants, activity }
  }

/// Every enabled support engineer and admin, for the assignment dropdown.
async fn engineers_of<M: TicketMail>(deps: &DiscussDeps<M>) -> Vec<Engineer>
  {
  deps.store.list_users().await.unwrap_or_default()
    .into_iter()
    .filter(|user| (user.support || user.is_admin) && !user.disabled)
    .map(|user| Engineer { user_id: user.id, username: user.username })
    .collect()
  }

/// Ask the opener's module for a summary and record it on the first post
/// (SPEC §26.13). The command goes through the same path
/// `vehicle.command.create` uses, with the opener as the actor, so the
/// access log and the rate limits apply. The captured summary is stored with
/// the vehicle by the command router; this only links it. The answer is
/// `included` or `unavailable`, with the stored id when it was included and
/// the reason when it is unavailable.
async fn module_summary<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, thread: &Thread, post_id: i64, upload: Option<&str>) -> (String, Option<String>, Option<i64>)
  {
  let Some(vehicle) = thread.vehicle_key.clone()
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the ticket has no vehicle")).await;
    };
  // Online means the module has an uplink. A vehicle that is not connected
  // cannot answer, so the command is not sent; the caller's upload is stored
  // instead when they supplied one.
  let key = vehicle.to_ascii_lowercase();
  let presence = deps.kernel.hubs().presence(&actor.username, &key);
  if presence.uplink == ovms_core::UplinkKind::None
    {
    return offline_summary(deps, actor, thread, post_id, upload).await;
    }
  let Some(principal) = actor.principal.clone()
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the command could not be sent")).await;
    };
  // A summary stored before the command was sent belongs to an earlier
  // answer. The link below only matches one stored after this.
  let sent_at = support::now_ms();
  let submitted = deps.kernel.submit_command(ovms_core::CommandRequest
    {
    username: actor.username.clone(),
    vehicle_id: vehicle.to_ascii_lowercase(),
    principal,
    interface: ovms_core::Interface::HttpV2,
    body: ovms_core::CommandBody::Text("module summary".to_string()),
    }).await;
  let (result, ticket) = match submitted
    {
    Ok(pair) => pair,
    Err(_) => return note_summary(deps, post_id, "unavailable", Some("the command could not be sent")).await,
    };
  let done = match result
    {
    ovms_core::SubmitResult::Answered(done) => Some(done),
    ovms_core::SubmitResult::Queued(_) => match ticket
      {
      Some(ticket) => match tokio::time::timeout(summary_wait(deps), ticket.done).await
        {
        Ok(Ok(done)) => Some(done),
        _ => None,
        },
      None => None,
      },
    ovms_core::SubmitResult::Offline => return offline_summary(deps, actor, thread, post_id, upload).await,
    ovms_core::SubmitResult::Rejected => return note_summary(deps, post_id, "unavailable", Some("the module refused the command")).await,
    ovms_core::SubmitResult::RateLimited => return note_summary(deps, post_id, "unavailable", Some("the command rate limit was reached")).await,
    ovms_core::SubmitResult::QueueFull => return note_summary(deps, post_id, "unavailable", Some("the command queue is full")).await,
    };
  let Some(done) = done
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the module did not answer in time")).await;
    };
  // An expired or failed command did not answer, whatever text the router
  // recorded as its reason.
  if done.state != ovms_core::CommandState::Completed
    {
    return note_summary(deps, post_id, "unavailable", Some("the module did not answer in time")).await;
    }
  link_captured(deps, post_id, &vehicle, &done.output, sent_at).await
  }

/// How long the ticket waits for the module. The command itself expires at
/// `limits.command_timeout`, and the ticket must not give up before that: a
/// reply that arrives inside the command's window has to be linked. The
/// configured `support.module_summary_timeout_s` is a floor, so a reload can
/// only lengthen the wait. Both are read live.
fn summary_wait<M: TicketMail>(deps: &DiscussDeps<M>) -> std::time::Duration
  {
  let configured = std::time::Duration::from_secs((deps.summary_timeout_s)());
  let command = deps.kernel.limits().command_timeout;
  configured.max(command)
  }

/// The summary the command router stored for this answer, linked from the
/// first post (SPEC §26.13). The post carries the link line and never the
/// output. An empty answer stored nothing, so there is nothing to link.
async fn link_captured<M: TicketMail>(deps: &DiscussDeps<M>, post_id: i64, vehicle: &str, output: &str, sent_at: i64) -> (String, Option<String>, Option<i64>)
  {
  if output.is_empty()
    {
    return note_summary(deps, post_id, "unavailable", Some("the module answered with nothing")).await;
    }
  let rows = match deps.store.list_summaries(vehicle).await
    {
    Ok(rows) => rows,
    Err(_) => return note_summary(deps, post_id, "unavailable", Some("the summary could not be stored")).await,
    };
  let Some(stored) = rows.into_iter().find(|row| row.output == ovms_core::summary_lines(output) && row.created_at >= sent_at)
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the summary could not be stored")).await;
    };
  let line = summary_link_line(&display_id(deps, &stored.vehicle_key), stored.id, stored.created_at);
  if deps.store.discuss().append_post_body(post_id, &line).await.is_err()
    {
    return note_summary(deps, post_id, "unavailable", Some("the summary could not be stored")).await;
    }
  ("included".to_string(), None, Some(stored.id))
  }

/// The vehicle is offline. The caller's upload is stored with the vehicle
/// (source `upload`, interface `ticket`) and linked, when it passes the
/// section 8.6 upload rules. Without one, the post records that no summary
/// is available.
async fn offline_summary<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, thread: &Thread, post_id: i64, upload: Option<&str>) -> (String, Option<String>, Option<i64>)
  {
  let Some(text) = upload.map(str::trim).filter(|text| !text.is_empty())
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the vehicle is offline")).await;
    };
  if let Some(detail) = summary_upload_problem(text)
    {
    return note_summary(deps, post_id, "unavailable", Some(detail)).await;
    }
  let Some(vehicle) = thread.vehicle_key.clone()
  else
    {
    return note_summary(deps, post_id, "unavailable", Some("the ticket has no vehicle")).await;
    };
  let keep = i64::try_from(deps.kernel.limits().module_summaries_per_vehicle).unwrap_or(i64::MAX);
  let saved = deps.store.insert_summary(&ovms_store::NewModuleSummary
    {
    vehicle_key: vehicle,
    created_at: support::now_ms(),
    source: "upload".to_string(),
    username: Some(actor.username.clone()),
    interface: Some("ticket".to_string()),
    output: ovms_core::summary_lines(text),
    }, keep).await;
  let saved = match saved
    {
    Ok(saved) => saved,
    Err(_) => return note_summary(deps, post_id, "unavailable", Some("the summary could not be stored")).await,
    };
  let line = summary_link_line(&display_id(deps, &saved.vehicle_key), saved.id, saved.created_at);
  if deps.store.discuss().append_post_body(post_id, &line).await.is_err()
    {
    return note_summary(deps, post_id, "unavailable", Some("the summary could not be stored")).await;
    }
  ("included".to_string(), None, Some(saved.id))
  }

/// The upload rules of SPEC §8.6, shared with `vehicle.summaries.upload`.
fn summary_upload_problem(text: &str) -> Option<&'static str>
  {
  if text.len() > 65_000
    {
    return Some("the summary must be at most 65,000 bytes");
    }
  if text.chars().any(|ch| ch.is_control() && ch != '\t' && ch != '\n' && ch != '\r')
    {
    return Some("the summary contains a control character");
    }
  let head = text.to_ascii_lowercase();
  if !(head.contains("ovms module summary") || text.contains("Version:"))
    {
    return Some("the upload does not look like the output of module summary");
    }
  None
  }

/// The line a ticket's first post gets when a summary was stored (SPEC
/// §26.13): one Markdown link that opens the summary on the vehicle page, and
/// never the output. The id in the link is the vehicle's display id.
fn summary_link_line(display: &str, id: i64, created_at: i64) -> String
  {
  format!("\n\nModule summary: [{}](/vehicles/{}?tab=summaries&summary={id})", rfc3339(created_at), path_segment(display))
  }

/// A vehicle id in a URL path segment, percent-encoded (review RC-6). The
/// same characters `encodeURIComponent` encodes, so an id that holds `?`, a
/// space or a bracket stays one segment and the query string stays the
/// query string.
fn path_segment(text: &str) -> String
  {
  let mut out = String::with_capacity(text.len());
  for byte in text.bytes()
    {
    match byte
      {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => out.push(byte as char),
      other => out.push_str(&format!("%{other:02X}")),
      }
    }
  out
  }

/// The vehicle's stored id (its display case) for a canonical key, from the
/// registry; the key itself when the registry does not know it.
fn display_id<M: TicketMail>(deps: &DiscussDeps<M>, key: &str) -> String
  {
  deps.kernel.registry().vehicle(key).map(|row| row.vehicle_id).unwrap_or_else(|| key.to_string())
  }

/// Record that the summary was not available, on the first post and in the
/// answer.
async fn note_summary<M: TicketMail>(deps: &DiscussDeps<M>, post_id: i64, outcome: &str, reason: Option<&str>) -> (String, Option<String>, Option<i64>)
  {
  let store = deps.store.discuss();
  if let Some(reason) = reason
    {
    let line = format!("\n\nModule summary: not available ({reason})");
    let _ = store.append_post_body(post_id, &line).await;
    }
  (outcome.to_string(), reason.map(str::to_string), None)
  }

/// Turn the opener's offer into a grant for the new assignee (SPEC §26.13).
/// The grant runs for the offered hours from now, except on a reassignment,
/// where `deadline` carries the expiry the offer's grant already ends at:
/// the new assignee then gets the remaining time only, and never past it
/// (SPEC §30 D9). One `grant_created` event post is written. No offer, no
/// grant hook, no vehicle, a closed ticket (D10) or no time left makes no
/// grant; a refusal is logged and the assignment stands.
async fn issue_offer<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, thread: &Thread, engineer: &Engineer, now: i64, deadline: Option<i64>) -> Option<Post>
  {
  // D10 (SPEC §30): an offer is never issued on a closed ticket. The route
  // refuses the change; this is the belt for the paths that reach here with
  // a stale thread.
  if thread.status == Some(TicketStatus::Closed)
    {
    return None;
    }
  let access = match (thread.support_access_perms.clone(), thread.support_access_hours)
    {
    (Some(perms), Some(hours)) => ovms_store::SupportAccess { perms, hours },
    _ => return None,
    };
  let (Some(hook), Some(vehicle)) = (deps.grants.clone(), thread.vehicle_key.clone())
  else
    {
    return None;
    };
  let caller = thread.author_id.unwrap_or(actor.user_id);
  let full = now.saturating_add(access.hours.saturating_mul(3_600_000));
  // D9 (SPEC §30): a reassignment never extends the grant. The moved grant
  // ends at the original expiry, or at the offered hours from now when that
  // is earlier (a panel grant of the ticket may outlive the offer).
  let until = deadline.map_or(full, |ends| ends.min(full));
  // A grant is at least one hour (SPEC §8.4); the hook refuses less. A move
  // with under an hour left makes no grant, like one with no time left.
  if until <= now
    {
    return None;
    }
  let created = if until < full
    {
    hook.create_until(caller, &vehicle, engineer.user_id, &access.perms, until, thread.id).await
    }
  else
    {
    hook.create(caller, &vehicle, engineer.user_id, &access.perms, duration_of(access.hours)?, thread.id).await
    };
  if let Err(detail) = created
    {
    tracing::error!(target: "discuss", "the offered grant could not be created, ticket={}: {detail}", thread.id);
    return None;
    }
  let store = deps.store.discuss();
  support::grant_event(&store, actor, thread.id, &engineer.username, &access.perms, access.hours, now).await.ok()
  }

/// The duration word of the grant panel (SPEC §8.4).
fn duration_of(hours: i64) -> Option<&'static str>
  {
  match hours
    {
    24 => Some("24h"),
    48 => Some("48h"),
    168 => Some("7d"),
    _ => None,
    }
  }

/// D9 (SPEC §26.5, §30): the expiry the offer's grant keeps across an
/// unassign and a new assignment — the latest grant of this ticket that
/// carries the offered permissions, whatever ended it. `None` when the
/// ticket has none, so the first issuance runs from now for the offered
/// hours.
async fn offer_deadline<M: TicketMail>(deps: &DiscussDeps<M>, ticket_id: i64, perms: Option<&str>) -> Option<i64>
  {
  let perms = perms?;
  deps.store.grants_for_ticket(ticket_id).await.unwrap_or_default().iter()
    .filter(|grant| grant.perms == perms)
    .map(|grant| grant.expires_at)
    .max()
  }

/// Revoke the active grants of one ticket, or fail with `503` when a revoke
/// does not take. The caller keeps the offer in that case (review RC-7).
async fn revoke_ticket_grants<M: TicketMail>(deps: &DiscussDeps<M>, ticket: i64, by: Option<i64>) -> Result<(), Problem>
  {
  let Some(hook) = deps.grants.clone()
  else
    {
    return Ok(());
    };
  let now = support::now_ms();
  let grants = deps.store.grants_for_ticket(ticket).await.unwrap_or_default();
  for id in support::ticket_grant_ids(&grants, now)
    {
    if hook.revoke(&id, by).await.is_err()
      {
      tracing::error!(target: "discuss", "grant revocation failed, grant={id}");
      return Err(unavailable("The grant could not be revoked."));
      }
    }
  Ok(())
  }

/// Revoke the active grants of the tickets a reassignment or a close names.
/// `by` is `None`: the revocation is recorded against the system, as the
/// auto-close sweep records it (SPEC section 26.5).
async fn revoke_grants<M: TicketMail>(deps: &DiscussDeps<M>, tickets: &[i64], by: Option<i64>)
  {
  let Some(hook) = deps.grants.clone()
  else
    {
    return;
    };
  let now = support::now_ms();
  for ticket in tickets
    {
    let grants = deps.store.grants_for_ticket(*ticket).await.unwrap_or_default();
    for id in support::ticket_grant_ids(&grants, now)
      {
      if hook.revoke(&id, by).await.is_err()
        {
        tracing::error!(target: "discuss", "grant revocation failed, grant={id}");
        }
      }
    }
  }

/// The linked vehicle of a ticket as the responses name it: id and title.
async fn linked_vehicle<M: TicketMail>(deps: &DiscussDeps<M>, thread: &Thread) -> Option<LinkedVehicle>
  {
  let key = thread.vehicle_key.as_deref()?;
  let found = deps.store.get_vehicle(key).await.ok()?;
  Some(LinkedVehicle { id: found.vehicle_id, name: found.name })
  }

/// Whether the caller may read the vehicle's stored module summaries (SPEC
/// §8.6, §26.13): the owner, an admin, or a grantee with an active grant.
/// The same answer `vehicle.summaries.list` gives, so the page can show the
/// link only to someone who can follow it.
fn summary_readable<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, vehicle: &str) -> bool
  {
  let Some(principal) = actor.principal.as_ref()
  else
    {
    return false;
    };
  matches!(deps.kernel.registry().vehicle_access(principal, vehicle, support::now_ms()), ovms_core::Access::Owner | ovms_core::Access::Admin | ovms_core::Access::Grant(_))
  }

/// The user id of a username, or `None` when the account is unknown.
fn name_id<M: TicketMail>(deps: &DiscussDeps<M>, name: &str) -> Option<i64>
  {
  deps.kernel.registry().user(name).map(|user| user.id)
  }

/// The vehicle id when it exists and belongs to the actor, else `None`.
async fn own_vehicle<M: TicketMail>(deps: &DiscussDeps<M>, actor: &Actor, vehicle: Option<&str>) -> Option<String>
  {
  let vehicle = vehicle.map(str::trim).filter(|value| !value.is_empty())?;
  let found = deps.store.get_vehicle(vehicle).await.ok()?;
  if found.owner_id == actor.user_id { Some(found.vehicle_id) } else { None }
  }

/// The id of a thread's first post, or `0` when it has none yet.
async fn first_post_id(store: &ovms_store::DiscussStore, thread_id: i64) -> i64
  {
  store.posts(thread_id, 1, 1).await.ok().and_then(|posts| posts.first().map(|post| post.id)).unwrap_or(0)
  }

/// Attach the caller's unattached uploads to the post. An id that is not one
/// is `400` `validation` (SPEC section 26.8).
async fn link_attachments(store: &ovms_store::DiscussStore, actor: &Actor, thread_id: i64, post_id: i64, ids: &[i64]) -> Result<(), Problem>
  {
  if ids.is_empty()
    {
    return Ok(());
    }
  for (index, id) in ids.iter().enumerate()
    {
    let row = store.attachment(*id).await.ok().flatten();
    let mine = row.is_some_and(|row| row.uploader_id == Some(actor.user_id) && row.post_id.is_none());
    if !mine
      {
      return Err(validation(&format!("/attachments/{index}"), "That upload is not yours, or a post already uses it."));
      }
    }
  let attached = store.attach_to_post(actor.user_id, ids, post_id, thread_id).await.map_err(|err| store_problem(&err))?;
  if attached != ids.len() as u64
    {
    return Err(validation("/attachments", "An upload could not be attached."));
    }
  Ok(())
  }

/// The attachment rows a post's body and its attachments name (SPEC
/// section 26.8, review sec5 M4), duplicates removed.
async fn post_attachments(store: &ovms_store::DiscussStore, post: &Post) -> Vec<Attachment>
  {
  let mut rows = Vec::new();
  for id in attachment_ids(&post.body)
    {
    if let Ok(Some(row)) = store.attachment(id).await
      {
      // `attachment:{id}` in a post resolves only to an upload the author
      // made or one already attached to this thread (review sec5 M4). A
      // foreign id is left as plain text, so it never renders as a link.
      let usable = row.uploader_id == post.author_id || row.thread_id == Some(post.thread_id);
      if usable && !rows.iter().any(|known: &Attachment| known.id == row.id)
        {
        rows.push(row);
        }
      }
    }
  if let Ok(attached) = store.post_attachments(post.id).await
    {
    for row in attached
      {
      if !rows.iter().any(|known| known.id == row.id)
        {
        rows.push(row);
        }
      }
    }
  rows
  }

/// The `attachment:{id}` ids named in a Markdown body.
fn attachment_ids(body: &str) -> Vec<i64>
  {
  let mut ids = Vec::new();
  let mut rest = body;
  while let Some(at) = rest.find("attachment:")
    {
    rest = &rest[at + "attachment:".len()..];
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if let Ok(id) = digits.parse::<i64>()
      {
      ids.push(id);
      }
    }
  ids
  }

/// The Markdown renderer's attachment lookup over one post's rows.
fn lookup_of(rows: &[Attachment]) -> impl Fn(&str) -> Option<AttachmentRef> + '_
  {
  move |key| key.parse::<i64>().ok().and_then(|id| rows.iter().find(|row| row.id == id)).map(|row| AttachmentRef
    {
    name: row.name.clone(),
    width: row.width.map(|value| value as u32),
    height: row.height.map(|value| value as u32),
    })
  }

// -- bodies ---------------------------------------------------------------

/// Parse and deserialize a request body of the expected JSON type; a wrong
/// content type or malformed JSON is a problem.
async fn json_body<T: for<'de> Deserialize<'de>>(headers: &HeaderMap, request: Request, patch: bool) -> Result<T, Problem>
  {
  let content_type = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("");
  let expected = if patch { "application/merge-patch+json" } else { "application/json" };
  if !content_type.starts_with(expected)
    {
    return Err(unsupported_media_type(format!("Content-Type must be {expected}.")));
    }
  let body_bytes = body_bytes(request).await?;
  serde_json::from_slice(&body_bytes).map_err(|_| validation("", "The body is not valid JSON."))
  }

/// The JSON body as `Bytes`, without the copies the old `to_vec` round
/// trip made (D31, SPEC §30). The buffered copy from `RawBody` stays: a
/// `RawBody` owns `Vec<u8>`.
async fn body_bytes(request: Request) -> Result<axum::body::Bytes, Problem>
  {
  let (parts, body) = request.into_parts();
  if let Some(raw) = parts.extensions.get::<RawBody>()
    {
    return Ok(axum::body::Bytes::from(raw.0.clone()));
    }
  match axum::body::to_bytes(body, 64 * 1024).await
    {
    Ok(bytes) => Ok(bytes),
    Err(_) => Err(payload_too_large()),
    }
  }

/// The `Content-Type` header, or empty when there is none.
fn content_type(headers: &HeaderMap) -> &str
  {
  headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("")
  }

/// The parsed `Content-Length`, if the request declares one.
fn content_length(headers: &HeaderMap) -> Option<u64>
  {
  headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.trim().parse().ok()
  }

/// The one `file` part of a multipart body, parsed by `multer`. The body
/// and the field bytes stay `Bytes` end to end; nothing is copied (D31,
/// SPEC §26.8).
fn upload_part(content_type: &str, bytes: axum::body::Bytes) -> Option<(String, axum::body::Bytes)>
  {
  let boundary = multer::parse_boundary(content_type).ok()?;
  let mut parser = multer::Multipart::new(futures_bytes(bytes), boundary);
  let mut found = None;
  while let Ok(Some(field)) = crate::web::futures_drive(parser.next_field())
    {
    if field.name() == Some("file")
      {
      let name = field.file_name().unwrap_or("file").to_string();
      let bytes = crate::web::futures_drive(field.bytes()).ok()?;
      found = Some((name, bytes));
      }
    }
  found
  }

/// The buffered body as the stream `multer` reads. A `Bytes` moves by
/// reference count, so this copies nothing. `web.rs` reuses it for the
/// small multipart forms it parses from already-buffered bytes.
pub(crate) fn futures_bytes(bytes: axum::body::Bytes) -> impl futures_util::Stream<Item = Result<axum::body::Bytes, std::io::Error>> + Send
  {
  futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes) })
  }

/// Store an upload's bytes under their digest, creating the bucket and
/// writing through a `.part` temp file; an existing file is kept.
fn store_bytes<M: TicketMail>(deps: &DiscussDeps<M>, sha256: &str, bytes: &[u8]) -> Result<(), ()>
  {
  let path = storage_path(&deps.data_dir, sha256).map_err(|_| ())?;
  if path.exists()
    {
    return Ok(());
    }
  if let Some(parent) = path.parent()
    {
    std::fs::create_dir_all(parent).map_err(|_| ())?;
    }
  let temp = path.with_extension("part");
  std::fs::write(&temp, bytes).map_err(|_| ())?;
  std::fs::rename(&temp, &path).map_err(|_| ())?;
  Ok(())
  }

/// The `discuss_attachments.kind` spelling of a classified upload.
fn kind_text(kind: Kind) -> &'static str
  {
  match kind
    {
    Kind::Image => "image",
    Kind::File => "file",
    }
  }

/// The Markdown snippet the upload answer returns: an image embeds via
/// `attachment:{id}`, a file links to its `/files` URL.
fn markdown_of(name: &str, id: i64) -> String
  {
  let image = matches!(name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
  if image
    {
    format!("![{name}](attachment:{id})")
    }
  else
    {
    format!("[{name}](/files/{id}/{name})")
    }
  }

/// The unused imports the compiler would flag: the method and the status
/// event are named so a reader can see which rules this module reuses.
#[allow(dead_code)]
fn _reused(event: StatusEvent, method: Method, body: Body, shared: Arc<()>)
  {
  let _ = (event, method, body, shared);
  }
