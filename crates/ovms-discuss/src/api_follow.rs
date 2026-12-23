// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Category follow, category seen and the mail settings (SPEC §26.14).
//!
//! `forum.category.follow`, `forum.category.unfollow` and
//! `forum.category.seen` answer `204`. An unknown category is `404`. Follow
//! and unfollow are idempotent; `seen` on a category the caller does not
//! follow changes nothing and still answers `204`.
//!
//! `forum.settings.get` and `forum.settings.update` carry `forum_mail`,
//! `category_mail` and, for a support engineer or an admin, `queue_mail`.
//! A caller who is neither gets `queue_mail` as `null`, and a patch of it
//! is `403`.

use axum::extract::
  {
  Path,
  Request,
  State,
  };
use axum::http::
  {
  HeaderMap,
  StatusCode,
  };
use axum::response::Response;
use ovms_store::CategoryMail;
use serde_json::
  {
  json,
  Value,
  };

use crate::api_forum::
  {
  api_key_refused,
  forbidden,
  json_response,
  no_content,
  not_found,
  now_ms,
  peer_of,
  problem_response,
  read_merge,
  signed_in,
  state_change,
  unavailable,
  validation,
  ForumDeps,
  Problem,
  };
use crate::support::TicketMail;

/// `forum.following.count` (SPEC §26.6, §26.14): the two numbers the header
/// shows next to "Following". Signed in only; anyone else is `401`.
pub async fn following_count<M: TicketMail>(State(deps): State<ForumDeps<M>>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = match signed_in(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let threads = match store.followed_unread_threads(caller.user_id).await
    {
    Ok(count) => count,
    Err(_) => return problem_response(unavailable("The count could not be read.")),
    };
  let categories = match store.followed_categories_with_new(caller.user_id).await
    {
    Ok(count) => count,
    Err(_) => return problem_response(unavailable("The count could not be read.")),
    };
  json_response(StatusCode::OK, json!({"threads": threads.max(0), "categories": categories.max(0)}))
  }

/// `forum.category.follow` (SPEC §26.14).
pub async fn category_follow<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(category_id): Path<i64>, request: Request) -> Response
  {
  category_change(&deps, category_id, request, CategoryChange::Follow).await
  }

/// `forum.category.unfollow` (SPEC §26.14).
pub async fn category_unfollow<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(category_id): Path<i64>, request: Request) -> Response
  {
  category_change(&deps, category_id, request, CategoryChange::Unfollow).await
  }

/// `forum.category.seen` (SPEC §26.14).
pub async fn category_seen<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(category_id): Path<i64>, request: Request) -> Response
  {
  category_change(&deps, category_id, request, CategoryChange::Seen).await
  }

/// What the three category routes do.
enum CategoryChange
  {
  Follow,
  Unfollow,
  Seen,
  }

/// The shared body of the three category routes: the state-change guard,
/// the signed-in check, the category lookup, then the store call.
async fn category_change<M: TicketMail>(deps: &ForumDeps<M>, category_id: i64, request: Request, change: CategoryChange) -> Response
  {
  let (parts, _) = request.into_parts();
  let peer = peer_of(&parts.extensions);
  let headers = parts.headers;
  if let Err(problem) = state_change(deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match signed_in(deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let known = match store.category(category_id).await
    {
    Ok(Some(_)) => true,
    Ok(None) => false,
    Err(_) => return problem_response(unavailable("The category could not be read.")),
    };
  if !known
    {
    return problem_response(not_found("Not found."));
    }
  let now = now_ms();
  let result = match change
    {
    CategoryChange::Follow => store.follow_category(caller.user_id, category_id, now).await,
    CategoryChange::Unfollow => store.unfollow_category(caller.user_id, category_id).await,
    // SPEC §26.14: a caller who does not follow changes nothing.
    CategoryChange::Seen => store.mark_category_seen(caller.user_id, category_id, now).await,
    };
  if result.is_err()
    {
    return problem_response(unavailable("The follow could not be stored."));
    }
  no_content()
  }

/// `forum.settings.get` (SPEC §26.2, §26.6, §26.14). A read: it runs the
/// API-key refusal but no `Origin` check, so a cookie `GET` without an
/// `Origin` header is answered (SPEC §31 L12). `forum.settings.update`
/// keeps the check.
pub async fn settings_get<M: TicketMail>(State(deps): State<ForumDeps<M>>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = match signed_in(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let settings = match deps.discuss.store.discuss().settings(caller.user_id).await
    {
    Ok(settings) => settings,
    Err(_) => return problem_response(unavailable("The settings could not be read.")),
    };
  json_response(axum::http::StatusCode::OK, settings_json(&settings, caller.support || caller.admin))
  }

/// `forum.settings.update` (SPEC §26.14): a merge patch of `forum_mail`,
/// `queue_mail` and `category_mail`.
pub async fn settings_update<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_merge(request).await
    {
    Ok(read) => read,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match signed_in(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let current = match store.settings(caller.user_id).await
    {
    Ok(settings) => settings,
    Err(_) => return problem_response(unavailable("The settings could not be read.")),
    };
  let staff = caller.support || caller.admin;
  if body.get("queue_mail").is_some() && !staff
    {
    // SPEC §26.14: queue_mail is refused for anyone who is not a support
    // engineer or an admin.
    return problem_response(forbidden("forbidden", "queue_mail is for support engineers and admins."));
    }
  let forum_mail = match bool_of(&body, "forum_mail")
    {
    Ok(value) => value.unwrap_or(current.forum_mail),
    Err(problem) => return problem_response(problem),
    };
  let queue_mail = match bool_of(&body, "queue_mail")
    {
    Ok(value) => value.unwrap_or(current.queue_mail),
    Err(problem) => return problem_response(problem),
    };
  let category_mail = match body.get("category_mail")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(text)) => match CategoryMail::parse(text)
      {
      Some(mode) => Some(mode),
      None => return problem_response(validation("/category_mail", "category_mail is immediate, digest or off.")),
      },
    Some(_) => return problem_response(validation("/category_mail", "category_mail is immediate, digest or off.")),
    };
  // SPEC §26.6: ticket mail cannot be turned off while the user is a
  // participant. The queue flag is the support-engineer setting; a caller
  // who is not staff never reaches here with it set.
  let new = ovms_store::NewSettings
    {
    forum_mail,
    queue_mail,
    category_mail,
    };
  let stored = match store.set_settings(caller.user_id, &new).await
    {
    Ok(settings) => settings,
    Err(_) => return problem_response(unavailable("The settings could not be stored.")),
    };
  json_response(axum::http::StatusCode::OK, settings_json(&stored, staff))
  }

/// The settings a caller sees (SPEC §26.14). `queue_mail` is `null` for
/// anyone who is not a support engineer or an admin.
fn settings_json(settings: &ovms_store::Settings, staff: bool) -> Value
  {
  json!(
    {
    "forum_mail": settings.forum_mail,
    "queue_mail": if staff { Value::from(settings.queue_mail) } else { Value::Null },
    "category_mail": settings.category_mail.as_str(),
    })
  }

/// A boolean member of a merge patch, or `None` when the member is absent.
/// A present member of the wrong type is `400`.
fn bool_of(body: &Value, member: &'static str) -> Result<Option<bool>, Problem>
  {
  match body.get(member)
    {
    None | Some(Value::Null) => Ok(None),
    Some(Value::Bool(value)) => Ok(Some(*value)),
    Some(_) => Err(validation(&format!("/{member}"), format!("{member} is true or false."))),
    }
  }
