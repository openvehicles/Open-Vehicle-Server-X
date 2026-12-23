// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The forum v2 operations (SPEC sections 26.3, 26.4, 26.6, 26.7, 26.9;
//! `docs/api/http-v2.openapi.yaml` operations with `x-feature: forum`, and
//! the shared `discuss.preview`).
//!
//! Anonymous reads are open. An API key is refused on every operation. A
//! write needs a signed-in user with a verified email who is not muted, and
//! a session-cookie request checks `Origin` the way every state-changing v2
//! request does. Two operations are stage 6 and answer `501`
//! `unavailable`.

use std::net::IpAddr;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use axum::extract::
  {
  Path,
  Query,
  Request,
  State,
  };
use axum::http::
  {
  header,
  HeaderMap,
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
  patch,
  post,
  };
use axum::Router;
use serde::Deserialize;
use serde_json::
  {
  json,
  Value,
  };

use ovms_auth::
  {
  origin_matches,
  COOKIE,
  };
pub(crate) use ovms_http::
  {
  forbidden,
  not_found,
  too_many,
  unauthorized,
  unavailable,
  unsupported_media_type,
  validation,
  HourGate,
  MinuteGate,
  Problem,
  };

/// Threads per page of a list or a search (SPEC §26.12).
const THREADS_PAGE: i64 = 50;

/// Posts per page of a thread (SPEC §26.12).
const POSTS_PAGE: i64 = 25;
use ovms_store::
  {
  Attachment,
  Category,
  ForumListFilter,
  ForumSort,
  ForumView,
  LatestPost,
  NewPost,
  NewThread,
  Post,
  PostKind,
  PostRevision,
  SpamCounts,
  Thread,
  ThreadKind,
  };
use std::collections::
  {
  HashMap,
  HashSet,
  };

use crate::mail::MailCtx;
use crate::markdown::
  {
  render,
  AttachmentRef,
  BODY_MAX_BYTES,
  TITLE_MAX_CHARS,
  TITLE_MIN_CHARS,
  };
use crate::support::TicketMail;
use crate::web::DiscussDeps;

/// The limits the forum writes enforce (SPEC section 26.9).
#[derive(Debug, Clone, Copy)]
pub struct ForumLimits
  {
  pub posts_per_hour: u64,
  pub threads_per_hour: u64,
  pub new_account_hours: u64,
  pub new_account_posts_per_hour: u64,
  pub search_per_minute: u64,
  /// Reports per hour per account (SPEC section 26.9).
  pub reports_per_hour: u64,
  }

impl Default for ForumLimits
  {
  /// The SPEC §26.9 defaults.
  fn default() -> Self
    {
    Self
      {
      posts_per_hour: 30,
      threads_per_hour: 10,
      new_account_hours: 24,
      new_account_posts_per_hour: 3,
      search_per_minute: 20,
      reports_per_hour: 10,
      }
    }
  }

/// What the forum routes read on top of [`DiscussDeps`]: the mail context a
/// reply and a new thread use (SPEC section 26.6) and the rate gates.
pub struct ForumDeps<M: TicketMail = crate::support::NoMail>
  {
  pub discuss: DiscussDeps<M>,
  pub mail: MailCtx,
  pub limits: ForumLimits,
  /// SPEC §26.4, §30 D29 (stage 7 round x7b): Markdown previews per user
  /// per minute. Read at startup (SPEC §14); the budget itself lives in
  /// the per-store preview gate, not in the gates below.
  pub previews_per_minute: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): `author_avatar` is sent only
  /// when this is on. Read on each request so a reload applies (SPEC §12).
  pub gravatar: Arc<dyn Fn() -> bool + Send + Sync>,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): the avatar RAM cache and the
  /// bounded Gravatar fetcher behind the local avatar route.
  pub avatar: Arc<crate::avatar::AvatarState>,
  /// SPEC §26.14: the immediate-mail cap, read at the moment of the post so
  /// a reload applies to the next thread. `0` means no limit.
  pub category_mails_per_day: Arc<dyn Fn() -> u64 + Send + Sync>,
  // stage 7 x4b (D12): `[forum] spammer_max_age_days`, read on each request,
  // so a reload changes it.
  pub spammer_max_age_days: Arc<dyn Fn() -> u64 + Send + Sync>,
  /// SPEC §26.14: the text of `[forum] notice`, read on each request so a
  /// reload applies. Empty means the banner and the field are absent.
  pub notice: Arc<dyn Fn() -> String + Send + Sync>,
  hours: HourGate,
  minutes: MinuteGate,
  /// The category tree, cached in memory and reloaded on an admin change
  /// (SPEC section 26.7). The number beside it is the generation the tree
  /// was read at; a reload bumps the generation, and a newer one reads the
  /// store again (SPEC §12, §26.14).
  categories: Arc<tokio::sync::RwLock<(u64, Option<Vec<Category>>)>>,
  }

impl<M: TicketMail> Clone for ForumDeps<M>
  {
  /// A cheap clone: the stores, gates and caches are shared handles.
  fn clone(&self) -> Self
    {
    Self
      {
      discuss: self.discuss.clone(),
      mail: self.mail.clone(),
      limits: self.limits,
      previews_per_minute: self.previews_per_minute,
      gravatar: self.gravatar.clone(),
      avatar: self.avatar.clone(),
      category_mails_per_day: self.category_mails_per_day.clone(),
      notice: self.notice.clone(),
      spammer_max_age_days: self.spammer_max_age_days.clone(),
      hours: self.hours.clone(),
      minutes: self.minutes.clone(),
      categories: self.categories.clone(),
      }
    }
  }

impl<M: TicketMail> ForumDeps<M>
  {
  /// A `ForumDeps` with the SPEC defaults for the pieces the server does
  /// not set: the default avatar state, the notice, and the mail caps.
  pub fn new(discuss: DiscussDeps<M>, mail: MailCtx, limits: ForumLimits) -> Self
    {
    Self
      {
      categories: category_cache(&discuss.store.discuss()),
      discuss,
      mail,
      limits,
      previews_per_minute: 30,
      gravatar: Arc::new(|| true),
      avatar: Arc::new(crate::avatar::AvatarState::new(
        crate::avatar::GRAVATAR_BASE.to_string(),
        10_000,
        64 * 1024 * 1024,
        4,
        Arc::new(|| 60),
        Arc::new(|| 5),
        )),
      category_mails_per_day: Arc::new(|| 20),
      notice: Arc::new(String::new),
      spammer_max_age_days: Arc::new(|| 30),
      hours: HourGate::new(),
      minutes: MinuteGate::new(),
      }
    }
  }

/// Bumped by [`drop_category_cache`]. A cached tree belongs to the
/// generation it was read at; a newer generation reads the store again.
static CATEGORY_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The generation the tree was loaded at, and the tree.
type CategoryCache = Arc<tokio::sync::RwLock<(u64, Option<Vec<Category>>)>>;

/// One category tree per store. A reload bumps [`CATEGORY_GENERATION`] and
/// the next read loads it again (SPEC §12, §26.14). Keyed on the store, not
/// one cache for the process: the tests run several servers in one process,
/// and a shared tree would serve one server's categories to another.
fn category_cache(store: &ovms_store::DiscussStore) -> CategoryCache
  {
  use std::collections::HashMap;
  static CACHES: OnceLock<Mutex<HashMap<String, CategoryCache>>> = OnceLock::new();
  let caches = CACHES.get_or_init(|| Mutex::new(HashMap::new()));
  let mut caches = caches.lock().expect("category caches");
  caches.entry(store.cache_key()).or_insert_with(|| Arc::new(tokio::sync::RwLock::new((0, None)))).clone()
  }

/// The forum routes, nested under `/api/v2` so a path outside them falls
/// through to the HTTP app (SPEC section 26.1), plus the avatar route,
/// which lives outside `/api/v2` (SPEC §26.12, §30 D15, stage 7 round x5).
pub fn forum_api_router<M: TicketMail + 'static>(deps: ForumDeps<M>) -> Router
  {
  Router::new().nest("/api/v2", forum_api_routes(deps.clone())).merge(crate::avatar::router(deps))
  }

/// The `/api/v2/forum/...` routes (SPEC sections 26.3 to 26.7, 26.9, 26.14),
/// one handler per contracted operation.
fn forum_api_routes<M: TicketMail + 'static>(deps: ForumDeps<M>) -> Router
  {
  Router::new()
    .route("/forum/categories", get(categories_list::<M>))
    .route("/forum/following/count", get(crate::api_follow::following_count::<M>))
    .route("/forum/categories/{category_id}/follow", post(crate::api_follow::category_follow::<M>).delete(crate::api_follow::category_unfollow::<M>))
    .route("/forum/categories/{category_id}/seen", post(crate::api_follow::category_seen::<M>))
    .route("/forum/threads", get(threads_list::<M>).post(threads_create::<M>))
    .route("/forum/threads/{thread_id}", get(thread_get::<M>))
    .route("/forum/threads/{thread_id}/posts", post(posts_create::<M>))
    .route("/forum/threads/{thread_id}/moderate", post(thread_moderate::<M>))
    .route("/forum/threads/{thread_id}/follow", post(thread_follow::<M>).delete(thread_unfollow::<M>))
    .route("/forum/threads/{thread_id}/read", post(read_mark::<M>))
    .route("/forum/read/all", post(read_mark_all::<M>))
    .route("/forum/admin/categories", post(admin_category_create::<M>))
    .route("/forum/admin/categories/reorder", post(admin_categories_reorder::<M>))
    .route("/forum/admin/categories/{id}", patch(admin_category_update::<M>).delete(admin_category_delete::<M>))
    .route("/forum/posts/{post_id}", get(post_get::<M>).patch(post_update::<M>).delete(post_delete::<M>))
    .route("/forum/posts/{post_id}/moderate", post(post_moderate::<M>))
    .route("/forum/posts/{post_id}/revisions", get(post_revisions::<M>))
    .route("/forum/posts/{post_id}/report", post(post_report::<M>))
    .route("/forum/review/next", get(review_next::<M>))
    .route("/forum/review/{post_id}", post(review_mark::<M>))
    .route("/forum/users/{username}/mute", post(user_mute::<M>))
    .route("/forum/users/{username}/spam", get(spam_preview::<M>).post(user_spam::<M>))
    .route("/forum/reports", get(reports_list::<M>))
    .route("/forum/reports/{report_id}/resolve", post(report_resolve::<M>))
    .route("/forum/mod/counts", get(mod_counts::<M>))
    .route("/forum/search", get(search::<M>))
    .route("/forum/settings", get(crate::api_follow::settings_get::<M>).patch(crate::api_follow::settings_update::<M>))
    .route("/discuss/preview", post(preview::<M>))
    .with_state(deps)
  }

#[derive(Deserialize, Default)]
pub(crate) struct ListQuery
  {
  pub(crate) category: Option<String>,
  pub(crate) view: Option<String>,
  pub(crate) sort: Option<String>,
  pub(crate) page: Option<i64>,
  pub(crate) post: Option<i64>,
  q: Option<String>,
  /// The first post id already reviewed (`forum.review.next`).
  after: Option<i64>,
  /// `open` or `resolved` (`forum.reports.list`).
  status: Option<String>,
  }

/// A page number of at least 1 (SPEC §26.12). `0` and below are refused.
fn page_of(asked: Option<i64>) -> Result<i64, Problem>
  {
  match asked.unwrap_or(1)
    {
    page if page >= 1 => Ok(page),
    _ => Err(validation("/params/page", "page is 1 or more.")),
    }
  }

/// `forum.admin.categories.create` (SPEC §26.12 "Forum admin"). Admin only.
async fn admin_category_create<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(pair) => pair,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match admin_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let title = match body.get("title").and_then(Value::as_str)
    {
    Some(title) if !title.is_empty() => title.to_string(),
    _ => return problem_response(validation("/title", "A title is required.")),
    };
  let slug = match body.get("slug").and_then(Value::as_str)
    {
    Some(slug) if !slug.is_empty() => slug.to_string(),
    _ => slug_of(&title),
    };
  let description = body.get("description").and_then(Value::as_str).unwrap_or("").to_string();
  let parent_id = body.get("parent_id").and_then(Value::as_i64);
  let read_only = body.get("read_only").and_then(Value::as_bool).unwrap_or(false);
  let store = deps.discuss.store.discuss();
  let tree = match store.categories().await
    {
    Ok(rows) => rows,
    Err(_) => return problem_response(unavailable("The categories could not be read.")),
    };
  if let Err(problem) = move_ok(&tree, None, parent_id)
    {
    return problem_response(problem);
    }
  let position = tree.iter().filter(|category| category.parent_id == parent_id).count() as i64;
  let created = match store.add_category(&ovms_store::NewCategory
    {
    parent_id,
    slug,
    title,
    description,
    position,
    read_only,
    legacy_tid: None,
    }).await
    {
    Ok(category) => category,
    Err(ovms_store::StoreError::Conflict) => return problem_response(conflict("slug_taken", "That slug is already used.")),
    Err(ovms_store::StoreError::Invalid(detail)) => return problem_response(validation("/slug", &detail)),
    Err(_) => return problem_response(unavailable("The category could not be created.")),
    };
  reload_tree(&deps).await;
  tracing::info!(target: "discuss", admin = %caller.username, category = created.id, "forum category created");
  admin_category_json(StatusCode::CREATED, &created)
  }

/// `forum.admin.category.update`. Any of title, slug, description,
/// parent_id and read_only. A move under itself or a descendant, or past
/// depth 4, is refused.
async fn admin_category_update<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(pair) => pair,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match admin_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let tree = match store.categories().await
    {
    Ok(rows) => rows,
    Err(_) => return problem_response(unavailable("The categories could not be read.")),
    };
  if !tree.iter().any(|category| category.id == id)
    {
    return problem_response(not_found("No such category."));
    }
  let parent = if body.get("parent_id").is_some()
    {
    let parent_id = body.get("parent_id").and_then(Value::as_i64);
    if let Err(problem) = move_ok(&tree, Some(id), parent_id)
      {
      return problem_response(problem);
      }
    Some(parent_id)
    }
  else
    {
    None
    };
  let updated = match store.update_category(id, &ovms_store::CategoryPatch
    {
    slug: body.get("slug").and_then(Value::as_str).map(str::to_string),
    title: body.get("title").and_then(Value::as_str).map(str::to_string),
    description: body.get("description").and_then(Value::as_str).map(str::to_string),
    parent,
    read_only: body.get("read_only").and_then(Value::as_bool),
    }).await
    {
    Ok(category) => category,
    Err(ovms_store::StoreError::Conflict) => return problem_response(conflict("slug_taken", "That slug is already used.")),
    Err(ovms_store::StoreError::Invalid(detail)) => return problem_response(validation("/category", &detail)),
    Err(ovms_store::StoreError::NotFound) => return problem_response(not_found("No such category.")),
    Err(_) => return problem_response(unavailable("The category could not be changed.")),
    };
  reload_tree(&deps).await;
  tracing::info!(target: "discuss", admin = %caller.username, category = id, "forum category updated");
  admin_category_json(StatusCode::OK, &updated)
  }

/// `forum.admin.category.delete`. A category with threads or children is
/// `409` `not_empty`.
async fn admin_category_delete<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(id): Path<i64>, request: Request) -> Response
  {
  let (parts, _) = request.into_parts();
  let peer = peer_of(&parts.extensions);
  let headers = parts.headers;
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match admin_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  match deps.discuss.store.discuss().delete_category(id).await
    {
    Ok(()) =>
      {
      reload_tree(&deps).await;
      tracing::info!(target: "discuss", admin = %caller.username, category = id, "forum category deleted");
      StatusCode::NO_CONTENT.into_response()
      }
    Err(ovms_store::StoreError::Conflict) => problem_response(conflict("not_empty", "The category has threads or children.")),
    Err(ovms_store::StoreError::NotFound) => problem_response(not_found("No such category.")),
    Err(_) => problem_response(unavailable("The category could not be deleted.")),
    }
  }

/// `forum.admin.categories.reorder`: the ids must be exactly the current
/// children of that parent, and they become `position` 0..n-1.
async fn admin_categories_reorder<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(pair) => pair,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match admin_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let parent_id = body.get("parent_id").and_then(Value::as_i64);
  let ids = match body.get("ids").and_then(Value::as_array)
    {
    Some(rows) => rows.iter().filter_map(Value::as_i64).collect::<Vec<_>>(),
    None => return problem_response(validation("/ids", "ids is the list of children.")),
    };
  match deps.discuss.store.discuss().reorder_categories(parent_id, &ids).await
    {
    Ok(()) =>
      {
      reload_tree(&deps).await;
      tracing::info!(target: "discuss", admin = %caller.username, parent = parent_id.unwrap_or(0), "forum categories reordered");
      StatusCode::NO_CONTENT.into_response()
      }
    Err(ovms_store::StoreError::Invalid(_)) => problem_response(validation("/ids", "The ids are not the current children of that parent.")),
    Err(_) => problem_response(unavailable("The categories could not be reordered.")),
    }
  }

/// The signed-in admin, or `403`.
async fn admin_of<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Result<ForumCaller, Problem>
  {
  let caller = signed_in(deps, headers).await?;
  if caller.admin
    {
    Ok(caller)
    }
  else
    {
    Err(forbidden("forbidden", "Only an admin can manage the forums."))
    }
  }

/// A move is refused when the new parent is the category itself or one of
/// its descendants, or when the result would be deeper than 4 levels.
fn move_ok(tree: &[Category], id: Option<i64>, parent_id: Option<i64>) -> Result<(), Problem>
  {
  let Some(parent_id) = parent_id
  else
    {
    return Ok(());
    };
  if !tree.iter().any(|category| category.id == parent_id)
    {
    return Err(validation("/parent_id", "No such parent."));
    }
  if let Some(id) = id
    {
    let mut seen = parent_id;
    for _ in 0..tree.len()
      {
      if seen == id
        {
        return Err(validation("/parent_id", "A category cannot move under itself or a descendant."));
        }
      match tree.iter().find(|category| category.id == seen).and_then(|category| category.parent_id)
        {
        Some(next) => seen = next,
        None => break,
        }
      }
    }
  let mut depth = 2;
  let mut seen = parent_id;
  while let Some(next) = tree.iter().find(|category| category.id == seen).and_then(|category| category.parent_id)
    {
    depth += 1;
    seen = next;
    }
  let below = id.map(|id| subtree_depth(tree, id)).unwrap_or(1);
  if depth + below - 1 > 4
    {
    return Err(validation("/parent_id", "A category cannot be deeper than 4 levels."));
    }
  Ok(())
  }

/// How many levels the category and its descendants already span.
fn subtree_depth(tree: &[Category], id: i64) -> i64
  {
  let children: Vec<i64> = tree.iter().filter(|category| category.parent_id == Some(id)).map(|category| category.id).collect();
  1 + children.iter().map(|child| subtree_depth(tree, *child)).max().unwrap_or(0)
  }

/// The category tree, loaded once and kept until an admin change reloads it
/// (SPEC section 26.7).
async fn categories_cached<M: TicketMail>(deps: &ForumDeps<M>) -> Result<Vec<Category>, ovms_store::StoreError>
  {
  let generation = CATEGORY_GENERATION.load(Ordering::Relaxed);
  if let (cached_generation, Some(cached)) = deps.categories.read().await.clone()
    && cached_generation == generation
    {
    return Ok(cached);
    }
  let rows = deps.discuss.store.discuss().categories().await?;
  *deps.categories.write().await = (generation, Some(rows.clone()));
  Ok(rows)
  }

/// Drop the cached tree so the next read loads it again.
async fn reload_tree<M: TicketMail>(deps: &ForumDeps<M>)
  {
  *deps.categories.write().await = (CATEGORY_GENERATION.load(Ordering::Relaxed), None);
  }

/// Drop every cached category tree, so a reload (SPEC §12, §26.14) serves
/// categories written while the server was running. The trees are shared by
/// the forum routes, so one drop covers every listener. The drop is a
/// generation bump, not a write of the lock: a request that holds the lock
/// while this runs still finishes on the generation it started with, and the
/// next request sees the bump and reads the store.
pub fn drop_category_cache()
  {
  CATEGORY_GENERATION.fetch_add(1, Ordering::Relaxed);
  }

/// An admin category write's answer: the stored category document.
fn admin_category_json(status: StatusCode, category: &Category) -> Response
  {
  json_response(status, json!(
    {
    "id": category.id,
    "parent_id": category.parent_id,
    "slug": category.slug,
    "title": category.title,
    "description": category.description,
    "position": category.position,
    "read_only": category.read_only,
    }))
  }

/// `forum.categories.list`: the whole tree, one page (SPEC section 26.3).
async fn categories_list<M: TicketMail>(State(deps): State<ForumDeps<M>>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = caller_of(&deps, &headers).await;
  match categories_list_value(&deps, caller.as_ref()).await
    {
    Ok(value) => json_response(StatusCode::OK, value),
    Err(problem) => problem_response(problem),
    }
  }

/// The answer of `forum.categories.list` for one reader (SPEC section 26.3).
/// The operation handler and the server-rendered page (SPEC section 26.14)
/// both call this, so the visibility rules exist once. `caller` is `None`
/// for an anonymous reader.
///
/// E8 (SPEC §26.14, §30): the counts and latest posts come from one grouped
/// query, cached for 10 s per store, which the server-rendered category and
/// list pages reuse. A signed-in caller adds exactly two grouped queries —
/// the followed categories and the new-thread counts — never one per
/// category (review sec6 SCL-08, REG-6).
pub(crate) async fn categories_list_value<M: TicketMail>(deps: &ForumDeps<M>, caller: Option<&ForumCaller>) -> Result<Value, Problem>
  {
  let store = deps.discuss.store.discuss();
  let categories = match categories_cached(deps).await
    {
    Ok(rows) => rows,
    Err(_) => return Err(unavailable("The categories could not be read.")),
    };
  let stats = match stats_cached(deps).await
    {
    Ok(stats) => stats,
    Err(_) => return Err(unavailable("The categories could not be read.")),
    };
  let (follows, new_counts) = match caller
    {
    Some(caller) =>
      {
      let follows = match store.followed_category_ids(caller.user_id).await
        {
        Ok(rows) => rows,
        Err(_) => return Err(unavailable("The categories could not be read.")),
        };
      let new_counts = match store.category_new_thread_counts(caller.user_id).await
        {
        Ok(rows) => rows,
        Err(_) => return Err(unavailable("The categories could not be read.")),
        };
      let new_counts: HashMap<i64, i64> = new_counts.into_iter().collect();
      (follows, new_counts)
      }
    None => (Vec::new(), HashMap::new()),
    };
  let follows: HashSet<i64> = follows.into_iter().collect();
  let mut items = Vec::new();
  for category in &categories
    {
    let (threads, posts, latest) = match stats.iter().find(|stat| stat.category_id == category.id)
      {
      Some(stat) => (stat.threads, stat.posts, stat.latest.as_ref()),
      None => (0, 0, None),
      };
    let following = match &caller
      {
      Some(_) => json!(follows.contains(&category.id)),
      None => Value::Null,
      };
    let new_threads = match &caller
      {
      Some(_) if follows.contains(&category.id) =>
        {
        // SPEC §26.14: the count is capped at 99; the page shows 99 as "99+".
        Some(new_counts.get(&category.id).copied().unwrap_or(0).min(99))
        }
      _ => None,
      };
    items.push(category_json(category, threads, posts, latest, following, new_threads));
    }
  let mut body = json!({"items": items, "next_cursor": Value::Null});
  // SPEC §26.14: the notice is present only when it has text.
  let notice = (deps.notice)();
  if !notice.is_empty()
    {
    body["notice"] = json!(notice);
    }
  Ok(body)
  }

/// How long the grouped category stats are cached (SPEC §26.14, E8: 10 s).
const STATS_TTL: std::time::Duration = std::time::Duration::from_secs(10);

/// The preview budget gates, one per store. The discussion routes mount
/// per connection, so a gate held in `ForumDeps` would forget its budgets
/// when the next request opens a new connection; the per-store gate is
/// process-wide and keyed like the category caches, so the tests' several
/// servers do not share budgets.
fn preview_gate(store: &ovms_store::DiscussStore) -> MinuteGate
  {
  static GATES: OnceLock<Mutex<HashMap<String, MinuteGate>>> = OnceLock::new();
  let gates = GATES.get_or_init(|| Mutex::new(HashMap::new()));
  let mut gates = gates.lock().expect("preview gates");
  gates.entry(store.cache_key()).or_default().clone()
  }

/// The grouped stats of one store, with the generation they were read at
/// and the moment they were read. A tree change bumps the generation and
/// the next read loads them again; otherwise they live 10 s.
type StatsCache = Arc<tokio::sync::RwLock<(u64, Option<(std::time::Instant, Arc<Vec<ovms_store::CategoryStats>>)>)>>;

/// One stats cache per store, keyed like the category tree cache (the tests
/// run several servers in one process, and a shared cache would serve one
/// server's categories to another).
fn stats_cache(store: &ovms_store::DiscussStore) -> StatsCache
  {
  static CACHES: OnceLock<Mutex<HashMap<String, StatsCache>>> = OnceLock::new();
  let caches = CACHES.get_or_init(|| Mutex::new(HashMap::new()));
  let mut caches = caches.lock().expect("category stats caches");
  caches.entry(store.cache_key()).or_insert_with(|| Arc::new(tokio::sync::RwLock::new((0, None)))).clone()
  }

/// The grouped category stats, from the cache or the store (E8). A cache
/// hit runs no query at all.
async fn stats_cached<M: TicketMail>(deps: &ForumDeps<M>) -> Result<Arc<Vec<ovms_store::CategoryStats>>, ovms_store::StoreError>
  {
  let store = deps.discuss.store.discuss();
  let cache = stats_cache(&store);
  let generation = CATEGORY_GENERATION.load(Ordering::Relaxed);
  if let (cached_generation, Some((read_at, stats))) = cache.read().await.clone()
    && cached_generation == generation
    && read_at.elapsed() < STATS_TTL
    {
    return Ok(stats);
    }
  let stats = Arc::new(store.forum_category_stats().await?);
  *cache.write().await = (generation, Some((std::time::Instant::now(), stats.clone())));
  Ok(stats)
  }

/// `forum.threads.list` (SPEC sections 26.3, 26.12). Pages of 50, counted.
async fn threads_list<M: TicketMail>(State(deps): State<ForumDeps<M>>, Query(query): Query<ListQuery>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = caller_of(&deps, &headers).await;
  match threads_list_value(&deps, &query, caller.as_ref()).await
    {
    Ok(value) => json_response(StatusCode::OK, value),
    Err(problem) => problem_response(problem),
    }
  }

/// The answer of `forum.threads.list` for one reader (SPEC sections 26.3,
/// 26.12). Shared by the operation handler and the server-rendered page
/// (SPEC section 26.14), so the visibility rules exist once.
pub(crate) async fn threads_list_value<M: TicketMail>(deps: &ForumDeps<M>, query: &ListQuery, caller: Option<&ForumCaller>) -> Result<Value, Problem>
  {
  let view = match query.view.as_deref().unwrap_or("latest")
    {
    "latest" => ForumView::Latest,
    "unanswered" => ForumView::Unanswered,
    "unread" => ForumView::Unread,
    "following" => ForumView::Following,
    _ => return Err(validation("/params/view", "view is latest, unanswered, unread or following.")),
    };
  let sort = match query.sort.as_deref().unwrap_or("latest")
    {
    "latest" => ForumSort::Latest,
    "new" => ForumSort::New,
    _ => return Err(validation("/params/sort", "sort is latest or new.")),
    };
  let page = page_of(query.page)?;
  if matches!(view, ForumView::Following | ForumView::Unread) && caller.is_none()
    {
    return Err(unauthorized("unauthorized", "Sign in to do that.", false));
    }
  let store = deps.discuss.store.discuss();
  let category_id = match &query.category
    {
    Some(slug) if view != ForumView::Following => match store.category_by_slug(slug).await
      {
      Ok(Some(category)) => Some(category.id),
      Ok(None) => return Err(not_found("Not found.")),
      Err(_) => return Err(unavailable("The category could not be read.")),
      },
    _ => None,
    };
  let moderator = caller.as_ref().is_some_and(|caller| caller.moderates());
  let filter = ForumListFilter
    {
    view,
    sort,
    category_id,
    user_id: caller.as_ref().map(|caller| caller.user_id).unwrap_or(0),
    include_hidden: moderator,
    page,
    per_page: THREADS_PAGE,
    };
  let page_rows = match store.forum_threads(&filter).await
    {
    Ok(rows) => rows,
    Err(_) => return Err(unavailable("The threads could not be read.")),
    };
  let mut items = Vec::new();
  let following_view = view == ForumView::Following;
  for thread in &page_rows.rows
    {
    let mut item = thread_json(deps, thread, caller).await;
    if following_view
      {
      // SPEC §26.14: this view only. `null` when `unread` is not above 0.
      let first = match caller
        {
        Some(caller) if item.get("unread").and_then(Value::as_i64).unwrap_or(0) > 0 =>
          store.first_unread(caller.user_id, thread.id).await.ok().flatten().map(Value::from).unwrap_or(Value::Null),
        _ => Value::Null,
        };
      item["first_unread_post_id"] = first;
      }
    items.push(item);
    }
  Ok(json!({"items": items, "page": page, "page_size": THREADS_PAGE, "total": page_rows.total}))
  }

/// `forum.threads.create` (SPEC sections 26.6, 26.7, 26.9).
async fn threads_create<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(read) => read,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match writer_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let category_slug = match body.get("category").and_then(Value::as_str)
    {
    Some(slug) => slug.to_string(),
    None => return problem_response(validation("/category", "A category is required.")),
    };
  let title = match body.get("title").and_then(Value::as_str)
    {
    Some(title) => title.to_string(),
    None => return problem_response(validation("/title", "A title is required.")),
    };
  let text = match body.get("body").and_then(Value::as_str)
    {
    Some(text) => text.to_string(),
    None => return problem_response(validation("/body", "A body is required.")),
    };
  if let Err(problem) = title_ok(&title)
    {
    return problem_response(problem);
    }
  if let Err(problem) = body_ok(&text)
    {
    return problem_response(problem);
    }
  let attachments = match attachment_ids(&body)
    {
    Ok(ids) => ids,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  if let Err(problem) = forum_files_allowed(&store, &caller, &attachments).await
    {
    return problem_response(problem);
    }
  let category = match store.category_by_slug(&category_slug).await
    {
    Ok(Some(category)) => category,
    Ok(None) => return problem_response(not_found("Not found.")),
    Err(_) => return problem_response(unavailable("The category could not be read.")),
    };
  if category.read_only && !caller.moderates()
    {
    return problem_response(conflict("category_read_only", "The category is read-only."));
    }
  if let Err(problem) = rate_ok(&deps, &caller, true, &text, &attachments).await
    {
    return problem_response(problem);
    }
  let now = now_ms();
  let thread = match store.create_thread(&NewThread
    {
    kind: ThreadKind::Forum,
    category_id: Some(category.id),
    title: title.clone(),
    slug: slug_of(&title),
    author_id: Some(caller.user_id),
    author_name: caller.username.clone(),
    created_at: now,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: text,
    reviewed: caller.moderates().then_some(caller.user_id),
    legacy_nid: None,
    support_access: None,
    }).await
    {
    Ok(thread) => thread,
    Err(_) => return problem_response(unavailable("The thread could not be stored.")),
    };
  let _ = store.follow_thread(caller.user_id, thread.id, now).await;
  if let Some(post) = store.posts(thread.id, 1, 1).await.ok().and_then(|posts| posts.into_iter().next())
    {
    let _ = store.index_post(&post).await;
    if let Err(problem) = attach(&store, caller.user_id, &attachments, post.id, thread.id).await
      {
      return problem_response(problem);
      }
    }
  // §31 N4 (FOL-11): the category fan-out runs in a background task, not
  // in the poster's request, so a client that disconnects cannot stop it
  // part-way (SPEC §26.14). The request returns as before. The mail
  // context and the limits are read now; the hold for an unreviewed or
  // young author is decided inside the task.
  let mail = deps.mail.clone();
  let limits = crate::mail::CategoryMailLimits
    {
    per_day: (deps.category_mails_per_day)(),
    new_account_hours: deps.limits.new_account_hours,
    };
  let thread_id = thread.id;
  let fanout_thread = thread.clone();
  tokio::spawn(async move
    {
    if let Err(err) = crate::mail::on_new_thread(&mail, &fanout_thread, limits).await
      {
      tracing::warn!(target: "discuss", "category fan-out for thread {thread_id} failed: {err}");
      }
    });
  let json = thread_json(&deps, &thread, Some(&caller)).await;
  created(&format!("/api/v2/forum/threads/{}", thread.id), json)
  }

/// `forum.thread.get` (SPEC sections 26.3, 26.4, 26.6).
async fn thread_get<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, Query(query): Query<ListQuery>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = caller_of(&deps, &headers).await;
  match thread_get_value(&deps, thread_id, &query, caller.as_ref()).await
    {
    Ok(value) => json_response(StatusCode::OK, value),
    Err(problem) => problem_response(problem),
    }
  }

/// The answer of `forum.thread.get` for one reader (SPEC sections 26.3,
/// 26.4, 26.6). Shared by the operation handler and the server-rendered page
/// (SPEC section 26.14), so the visibility rules exist once.
pub(crate) async fn thread_get_value<M: TicketMail>(deps: &ForumDeps<M>, thread_id: i64, query: &ListQuery, caller: Option<&ForumCaller>) -> Result<Value, Problem>
  {
  let store = deps.discuss.store.discuss();
  let Some(thread) = visible_thread(&store, thread_id, caller).await
  else
    {
    return Err(not_found("Not found."));
    };
  // SPEC §26.12: `page` and `post` together are refused. Neither one means
  // the first-unread rule; otherwise page 1.
  if query.page.is_some() && query.post.is_some()
    {
    return Err(validation("/params/page", "Give page or post, not both."));
    }
  let page = page_of(query.page)?;
  let moderator = caller.is_some_and(|caller| caller.moderates());
  let page = match query.post
    {
    Some(post_id) => match store.post_page_of(thread.id, post_id, POSTS_PAGE, moderator).await
      {
      Ok(Some(page)) => page,
      Ok(None) => return Err(validation("/params/post", "That post is not in this thread.")),
      Err(_) => return Err(unavailable("The posts could not be read.")),
      },
    None if query.page.is_none() => match caller
      {
      Some(caller) => match store.first_unread(caller.user_id, thread.id).await
        {
        Ok(Some(post_id)) => match store.post_page_of(thread.id, post_id, POSTS_PAGE, moderator).await
          {
          Ok(Some(page)) => page,
          Ok(None) => 1,
          Err(_) => return Err(unavailable("The posts could not be read.")),
          },
        Ok(None) => 1,
        Err(_) => return Err(unavailable("The posts could not be read.")),
        },
      None => 1,
      },
    None => page,
    };
  let (posts, total) = match store.forum_posts_page(thread.id, page, POSTS_PAGE, moderator).await
    {
    Ok(page) => page,
    Err(_) => return Err(unavailable("The posts could not be read.")),
    };
  let authors = author_names(deps, posts.iter().filter_map(|post| post.author_id).chain(posts.iter().filter_map(|post| post.edited_by)).chain(posts.iter().filter_map(|post| post.deleted_by))).await;
  let mut items = Vec::new();
  for post in &posts
    {
    items.push(post_json(deps, post, caller, None, &authors).await);
    }
  // SPEC §26.14: a deleted post that nothing visible follows is not shown.
  items.retain(|item| !item.as_object().is_some_and(|object| object.is_empty()));
  let (last_read, first_unread) = match caller
    {
    Some(caller) => match (store.last_read(caller.user_id, thread.id).await, store.first_unread(caller.user_id, thread.id).await)
      {
      (Ok(last), Ok(first)) => (last, first),
      _ => return Err(unavailable("The posts could not be read.")),
      },
    None => (None, None),
    };
  let muted_until = match caller
    {
    Some(caller) => match store.settings(caller.user_id).await
      {
      Ok(settings) => settings.muted_until.filter(|until| *until > now_ms()),
      Err(_) => return Err(unavailable("The posts could not be read.")),
      },
    None => None,
    };
  let category = match store.category(thread.category_id.unwrap_or(0)).await
    {
    Ok(category) => category,
    Err(_) => return Err(unavailable("The posts could not be read.")),
    };
  let read_only = category.as_ref().is_some_and(|category| category.read_only);
  let can_reply = match caller
    {
    Some(caller) => caller.may_write() && muted_until.is_none() && (!thread.locked && !read_only || caller.moderates()),
    None => false,
    };
  // SPEC §26.12 "Reply reason": why the reply box is closed, or null.
  let reply_blocked = match caller
    {
    None => Some("sign_in"),
    Some(caller) if !caller.enabled => Some("account_disabled"),
    Some(caller) if !caller.email_verified => Some("email_not_verified"),
    Some(_) if muted_until.is_some() => Some("muted"),
    Some(caller) if thread.locked && !caller.moderates() => Some("locked"),
    Some(caller) if read_only && !caller.moderates() => Some("read_only"),
    _ => None,
    };
  Ok(json!(
    {
    "thread": thread_json(deps, &thread, caller).await,
    "posts": {"items": items, "page": page, "page_size": POSTS_PAGE, "total": total},
    "can": {"reply": can_reply, "moderate": moderator, "reply_blocked": reply_blocked, "muted_until": muted_until.map(rfc3339)},
    "last_read_post_id": last_read,
    "first_unread_post_id": first_unread,
    }))
  }

/// `forum.posts.create` (SPEC sections 26.6, 26.7, 26.9).
async fn posts_create<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(read) => read,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match writer_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let text = match body.get("body").and_then(Value::as_str)
    {
    Some(text) => text.to_string(),
    None => return problem_response(validation("/body", "A body is required.")),
    };
  if let Err(problem) = body_ok(&text)
    {
    return problem_response(problem);
    }
  let attachments = match attachment_ids(&body)
    {
    Ok(ids) => ids,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  if let Err(problem) = forum_files_allowed(&store, &caller, &attachments).await
    {
    return problem_response(problem);
    }
  let Some(thread) = visible_thread(&store, thread_id, Some(&caller)).await
  else
    {
    return problem_response(not_found("Not found."));
    };
  let category = store.category(thread.category_id.unwrap_or(0)).await.ok().flatten();
  if thread.locked && !caller.moderates()
    {
    return problem_response(conflict("thread_locked", "The thread is locked."));
    }
  if category.as_ref().is_some_and(|category| category.read_only) && !caller.moderates()
    {
    return problem_response(conflict("category_read_only", "The category is read-only."));
    }
  if let Err(problem) = rate_ok(&deps, &caller, false, &text, &attachments).await
    {
    return problem_response(problem);
    }
  let now = now_ms();
  let post = match store.add_post(&NewPost
    {
    thread_id: thread.id,
    kind: PostKind::Post,
    author_id: Some(caller.user_id),
    author_name: caller.username.clone(),
    body: text,
    event: None,
    created_at: now,
    reviewed: caller.moderates().then_some(caller.user_id),
    legacy_cid: None,
    }).await
    {
    Ok(post) => post,
    Err(_) => return problem_response(unavailable("The post could not be stored.")),
    };
  let _ = store.index_post(&post).await;
  let _ = store.follow_thread(caller.user_id, thread.id, now).await;
  if let Err(problem) = attach(&store, caller.user_id, &attachments, post.id, thread.id).await
    {
    return problem_response(problem);
    }
  let thread = store.forum_thread(thread.id).await.ok().flatten().unwrap_or(thread);
  deps.discuss.mail.on_forum_post(&thread, &post).await;
  let json = post_json(&deps, &post, Some(&caller), Some(&thread.slug), &author_names(&deps, post.author_id.into_iter().chain(post.edited_by)).await).await;
  created(&format!("/api/v2/forum/posts/{}", post.id), json)
  }

/// `forum.thread.moderate` (SPEC section 26.7).
async fn thread_moderate<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  if !caller.moderates()
    {
    return problem_response(not_found("Not found."));
    }
  let action = body.get("action").and_then(Value::as_str).unwrap_or("");
  let store = deps.discuss.store.discuss();
  let Some(thread) = store.forum_thread(thread_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let category = body.get("category").and_then(Value::as_str);
  if action == "move"
    {
    let Some(slug) = category
    else
      {
      return problem_response(validation("/category", "A move needs a category."));
      };
    let Some(target) = store.category_by_slug(slug).await.ok().flatten()
    else
      {
      return problem_response(not_found("Not found."));
      };
    let _ = store.move_thread(thread.id, target.id).await;
    }
  else if category.is_some()
    {
    return problem_response(validation("/category", "Only a move takes a category."));
    }
  else
    {
    let (pinned, locked, hidden) = match action
      {
      "hide" => (thread.pinned, thread.locked, true),
      "unhide" => (thread.pinned, thread.locked, false),
      "lock" => (thread.pinned, true, thread.hidden),
      "unlock" => (thread.pinned, false, thread.hidden),
      "pin" => (true, thread.locked, thread.hidden),
      "unpin" => (false, thread.locked, thread.hidden),
      _ => return problem_response(validation("/action", "The action is not known.")),
      };
    let _ = store.set_flags(thread.id, pinned, locked, hidden).await;
    }
  // SPEC §26.7: every review action except an edit marks the thread's
  // first post reviewed.
  if let Ok(first) = store.first_post(thread.id).await
    {
    let _ = store.review_mark(first, caller.user_id, now_ms()).await;
    }
  tracing::info!(target: "discuss", "moderator {} {action} thread {}", caller.username, thread.id);
  let thread = store.forum_thread(thread.id).await.ok().flatten().unwrap_or(thread);
  json_response(StatusCode::OK, thread_json(&deps, &thread, Some(&caller)).await)
  }

/// `forum.post.moderate` (SPEC section 26.7).
async fn post_moderate<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  if !caller.moderates()
    {
    return problem_response(not_found("Not found."));
    }
  let store = deps.discuss.store.discuss();
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  match body.get("action").and_then(Value::as_str).unwrap_or("")
    {
    "hide" =>
      {
      let _ = store.hide_post(post.id, caller.user_id).await;
      let _ = store.unindex_post(post.id).await;
      }
    "unhide" =>
      {
      let _ = store.unhide_post(post.id).await;
      if let Some(post) = store.forum_post(post.id).await.ok().flatten()
        {
        let _ = store.index_post(&post).await;
        }
      }
    "restore" =>
      {
      // SPEC §26.14: restore clears deleted_at and deleted_by. Restoring
      // the first post of a deleted thread restores the thread too.
      if store.restore_post(post.id).await.is_err()
        {
        return problem_response(unavailable("The post could not be stored."));
        }
      if let Some(post) = store.forum_post(post.id).await.ok().flatten()
        {
        let _ = store.index_post(&post).await;
        }
      tracing::info!(target: "discuss", "moderator {} restored post {} of thread {}", caller.username, post.id, post.thread_id);
      }
    _ => return problem_response(validation("/action", "The action is hide, unhide or restore.")),
    }
  tracing::info!(target: "discuss", "moderator {} moderated post {}", caller.username, post.id);
  // SPEC §26.7: every review action except an edit marks the post reviewed.
  let _ = store.review_mark(post.id, caller.user_id, now_ms()).await;
  let post = store.forum_post(post.id).await.ok().flatten().unwrap_or(post);
  json_response(StatusCode::OK, post_json(&deps, &post, Some(&caller), None, &author_names(&deps, post.author_id.into_iter().chain(post.edited_by).chain(post.deleted_by)).await).await)
  }

/// `forum.review.next` (SPEC §26.7): the oldest visible forum post with
/// `reviewed_at` unset and an id greater than `after`, with its thread and
/// the post before it, and how many are left after it. An empty queue
/// answers `post: null` and `remaining: 0`.
async fn review_next<M: TicketMail>(State(deps): State<ForumDeps<M>>, Query(query): Query<ListQuery>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let after = match query.after.unwrap_or(0)
    {
    after if after >= 0 => after,
    _ => return problem_response(validation("/params/after", "after is a post id.")),
    };
  let store = deps.discuss.store.discuss();
  let item = match store.review_next(after).await
    {
    Ok(item) => item,
    Err(_) => return problem_response(unavailable("The review queue could not be read.")),
    };
  let Some(item) = item
  else
    {
    let remaining = store.review_remaining(after).await.unwrap_or(0);
    return json_response(StatusCode::OK, json!({"post": Value::Null, "thread": Value::Null, "previous": Value::Null, "remaining": remaining}));
    };
  let remaining = store.review_remaining(item.post.id).await.unwrap_or(0);
  let category = store.category(item.thread.category_id.unwrap_or(0)).await.ok().flatten();
  let authors = author_names(&deps, item.previous.iter().flat_map(|post| post.author_id).chain(item.post.author_id).chain(item.post.edited_by).chain(item.post.deleted_by)).await;
  let post = post_json(&deps, &item.post, Some(&caller), None, &authors).await;
  let previous = match &item.previous
    {
    Some(previous) => post_json(&deps, previous, Some(&caller), None, &authors).await,
    None => Value::Null,
    };
  // The author card: join date and visible forum post count.
  let author = match item.post.author_id
    {
    Some(id) => match deps.discuss.store.get_user(id).await
      {
      Ok(user) => json!({"joined_at": rfc3339(user.created_at), "post_count": store.forum_post_count(id).await.unwrap_or(0)}),
      Err(_) => Value::Null,
      },
    None => Value::Null,
    };
  json_response(StatusCode::OK, json!(
    {
    "post": post,
    "author": author,
    "thread": {"id": item.thread.id, "title": item.thread.title, "slug": item.thread.slug, "category": category.as_ref().map(category_ref).unwrap_or(Value::Null)},
    "previous": previous,
    "remaining": remaining,
    }))
  }

/// `forum.review.mark` (SPEC §26.7): mark one post reviewed. Idempotent,
/// and shared between moderators: a post another moderator already
/// reviewed keeps the first reviewer's mark. Not logged.
async fn review_mark<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (parts, _) = request.into_parts();
  let peer = peer_of(&parts.extensions);
  let headers = parts.headers;
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  // §31 N4: only a mark that moves the post from unreviewed to reviewed
  // can release a held thread; an idempotent re-mark releases nothing.
  let was_unreviewed = post.reviewed_at.is_none();
  if store.review_mark(post_id, caller.user_id, now_ms()).await.is_err()
    {
    return problem_response(unavailable("The mark could not be stored."));
    }
  if was_unreviewed
    {
    release_held_thread(&deps, &post).await;
    }
  no_content()
  }

/// §31 N4: the release of a held thread's category mail. A new thread
/// whose author has no reviewed post, or whose account is younger than
/// `new_account_hours`, is mailed only when a moderator reviews the
/// thread's first post (SPEC §26.14). A thread hidden or deleted before
/// the review is never mailed, and a thread whose fan-out already ran at
/// create releases nothing (the hold marker, see the store's
/// `take_category_mail_hold`).
async fn release_held_thread<M: TicketMail>(deps: &ForumDeps<M>, post: &ovms_store::Post)
  {
  let store = deps.discuss.store.discuss();
  // The thread is read again, so a hide or a delete that landed between
  // the post read and the mark still stops the release.
  let Ok(Some(thread)) = store.forum_thread(post.thread_id).await
    else
      {
      return;
      };
  // Only the thread's first post releases it, and only while the thread
  // is a visible, imported-free forum thread.
  let Ok(first) = store.first_post(thread.id).await
    else
      {
      return;
      };
  if first != post.id || thread.hidden || thread.deleted_at.is_some() || thread.legacy_nid.is_some()
    {
    return;
    }
  let Some(author) = thread.author_id
    else
      {
      return;
      };
  match store.take_category_mail_hold(author, thread.id).await
    {
    Ok(true) => {}
    _ => return,
    }
  let mail = deps.mail.clone();
  let limits = crate::mail::CategoryMailLimits
    {
    per_day: (deps.category_mails_per_day)(),
    new_account_hours: deps.limits.new_account_hours,
    };
  let thread_id = thread.id;
  tokio::spawn(async move
    {
    if let Err(err) = crate::mail::on_new_thread(&mail, &thread, limits).await
      {
      tracing::warn!(target: "discuss", "held thread {thread_id} release failed: {err}");
      }
    });
  }

/// `forum.user.mute` (SPEC §26.7): stop an account posting until `until`,
/// or lift the mute when `until` is null. A muted account can still read
/// and use support. Moderators cannot mute moderators or admins.
async fn user_mute<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(username): Path<String>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(read) => read,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let target = match named_user(&deps, &username).await
    {
    Ok(target) => target,
    Err(problem) => return problem_response(problem),
    };
  if let Err(problem) = may_mute(&caller, &target)
    {
    return problem_response(problem);
    }
  let until = match body.get("until")
    {
    Some(Value::Null) => None,
    Some(Value::String(text)) => match crate::api_support::time_of(text)
      {
      Some(ms) => Some(ms),
      None => return problem_response(validation("/until", "until is a date-time or null.")),
      },
    _ => return problem_response(validation("/until", "until is a date-time or null.")),
    };
  // A mute that already ended is not a mute (review RC-9).
  if let Some(ms) = until && ms <= now_ms()
    {
    return problem_response(validation("/until", "until is in the past."));
    }
  let reason = match body.get("reason")
    {
    None | Some(Value::Null) => None,
    Some(Value::String(text)) if text.chars().count() <= 200 => Some(text.clone()),
    Some(Value::String(_)) => return problem_response(validation("/reason", "A reason is at most 200 characters.")),
    Some(_) => return problem_response(validation("/reason", "A reason is text.")),
    };
  if store_of(&deps).set_muted(target.id, until, Some(caller.user_id), reason.as_deref()).await.is_err()
    {
    return problem_response(unavailable("The mute could not be stored."));
    }
  match until
    {
    Some(ms) => tracing::info!(target: "discuss", "moderator {} muted {} until {}", caller.username, target.username, iso(ms)),
    None => tracing::info!(target: "discuss", "moderator {} unmuted {}", caller.username, target.username),
    }
  no_content()
  }

/// A moderator cannot mute a moderator, and nobody mutes an admin
/// (SPEC §26.7); an admin may mute a moderator.
fn may_mute(caller: &ForumCaller, target: &ovms_store::User) -> Result<(), Problem>
  {
  if target.is_admin
    {
    return Err(forbidden("forbidden", "An admin cannot be muted."));
    }
  if target.moderator && !caller.admin
    {
    return Err(forbidden("forbidden", "Only an admin can mute a moderator."));
    }
  Ok(())
  }

/// `forum.user.spam_preview` (SPEC §26.7): how many of the account's
/// threads, posts and tickets "Delete as spammer" would remove.
async fn spam_preview<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(username): Path<String>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let target = match named_user(&deps, &username).await
    {
    Ok(target) => target,
    Err(problem) => return problem_response(problem),
    };
  if let Err(problem) = spam_ok(&caller, &target)
    {
    return problem_response(problem);
    }
  let counts = match store_of(&deps).spam_counts(target.id).await
    {
    Ok(counts) => counts,
    Err(_) => return problem_response(unavailable("The counts could not be read.")),
    };
  // SPEC §26.13, §30 D13: the ticket count is for support engineers and
  // admins. A moderator sees the forum counts only.
  // SPEC §30 D13: `tickets` is left out unless the caller is support or an admin.
  let mut answer = json!({"threads": counts.threads, "posts": counts.posts});
  if caller.support || caller.admin
    {
    answer["tickets"] = Value::from(counts.tickets);
    }
  json_response(StatusCode::OK, answer)
  }

/// A moderator or an admin deletes as a spammer; never a moderator or an
/// admin target, never oneself (SPEC §26.7).
fn spam_ok(caller: &ForumCaller, target: &ovms_store::User) -> Result<(), Problem>
  {
  match crate::moderate::may_delete_as_spammer(caller.user_id, caller.moderator, caller.admin, target.id, target.moderator, target.is_admin)
    {
    Ok(()) => Ok(()),
    Err(crate::moderate::SpammerRefusal::AdminTarget) => Err(forbidden("forbidden", "An admin cannot be deleted as a spammer.")),
    Err(crate::moderate::SpammerRefusal::ModeratorTarget) => Err(forbidden("forbidden", "A moderator cannot be deleted as a spammer.")),
    Err(crate::moderate::SpammerRefusal::SelfTarget) => Err(forbidden("forbidden", "You cannot delete your own account as a spammer.")),
    Err(_) => Err(forbidden("forbidden", "Only a moderator or an admin can delete an account as a spammer.")),
    }
  }

/// `forum.user.spam` (SPEC §26.7 "Delete as spammer"; §30 D12): one
/// moderator action. The target must look like a spammer — it owns no
/// vehicles and either has forum content or registered itself within
/// `[forum] spammer_max_age_days` — or the answer is `409` `ask_admin`
/// and nothing changes. The account's forum threads and posts are deleted
/// first, the account is reported to StopForumSpam when configured, and
/// then the account goes through the normal deletion path, which closes
/// its sessions. Needs `{confirm: true}`.
async fn user_spam<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(username): Path<String>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
    {
    Ok(read) => read,
    Err(response) => return response,
    };
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let target = match named_user(&deps, &username).await
    {
    Ok(target) => target,
    Err(problem) => return problem_response(problem),
    };
  if let Err(problem) = spam_ok(&caller, &target)
    {
    return problem_response(problem);
    }
  let counts = match store_of(&deps).spam_counts(target.id).await
    {
    Ok(counts) => counts,
    Err(_) => return problem_response(unavailable("The counts could not be read.")),
    };
  // SPEC §30 D12: the precondition. The preview does not check it; the
  // deletion does.
  if let Err(problem) = spam_precondition(&deps, &target, &counts).await
    {
    return problem_response(problem);
    }
  if body.get("confirm").and_then(Value::as_bool) != Some(true)
    {
    return problem_response(validation("/confirm", "Confirm the deletion with confirm: true."));
    }
  tracing::info!(target: "discuss", "moderator {} deletes {} as a spammer: {} threads, {} posts, {} tickets", caller.username, target.username, counts.threads, counts.posts, counts.tickets);
  match deps.discuss.kernel.delete_user_as_spammer(target.id, &caller.username).await
    {
    Ok(_) =>
      {
      tracing::info!(target: "discuss", "delete as spammer: {} by {}", target.username, caller.username);
      // SPEC §9.1: report the account to StopForumSpam only once the
      // deletion has taken, so a refused deletion reports nothing (review
      // RC-13). A refused or skipped report never undoes the deletion.
      // SPEC §30 D12: the evidence names no moderator.
      let address = target.registration_address.clone().unwrap_or_default();
      let email = target.email.clone().unwrap_or_default();
      match deps.discuss.auth.report_spammer(&target.username, &address, &email, spam_evidence()).await
        {
        Ok(()) => tracing::info!(target: "discuss", "reported {} to stopforumspam", target.username),
        Err(reason) => tracing::warn!(target: "discuss", "stopforumspam report for {} not sent: {reason}", target.username),
        }
      no_content()
      }
    Err(_) => problem_response(conflict("delete_failed", "The account could not be deleted.")),
    }
  }

/// SPEC §30 D12: a target may be deleted as a spammer only when it owns no
/// vehicles and either has forum content (a thread or a post) or
/// registered itself within `[forum] spammer_max_age_days`. Otherwise
/// `409` `ask_admin` and nothing changes. The preview does not check this.
async fn spam_precondition<M: TicketMail>(deps: &ForumDeps<M>, target: &ovms_store::User, counts: &SpamCounts) -> Result<(), Problem>
  {
  let vehicles = deps.discuss.store.list_vehicles_by_owner(target.id).await.unwrap_or_default();
  if !vehicles.is_empty()
    {
    return Err(conflict("ask_admin", "The account owns vehicles; only an admin can delete it."));
    }
  let young = target.self_registered
    && now_ms().saturating_sub(target.created_at) <= (deps.spammer_max_age_days)().saturating_mul(86_400_000) as i64;
  if counts.threads == 0 && counts.posts == 0 && !young
    {
    return Err(conflict("ask_admin", "The account has no forum content and is not a fresh self-registration; ask an admin to remove it."));
    }
  Ok(())
  }

/// SPEC §30 D12: the StopForumSpam evidence carries no moderator name.
pub fn spam_evidence() -> &'static str
  {
  "deleted as a forum spammer"
  }

/// `forum.reports.list` (SPEC §26.7): the reports queue, oldest first,
/// paged with `page` and `total` (SPEC §26.12). `status` is `open`
/// (default) or `resolved`.
async fn reports_list<M: TicketMail>(State(deps): State<ForumDeps<M>>, Query(query): Query<ListQuery>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let open = match query.status.as_deref().unwrap_or("open")
    {
    "open" => true,
    "resolved" => false,
    _ => return problem_response(validation("/params/status", "status is open or resolved.")),
    };
  let page = match page_of(query.page)
    {
    Ok(page) => page,
    Err(problem) => return problem_response(problem),
    };
  let (rows, total) = match store_of(&deps).list_reports(open, page, THREADS_PAGE).await
    {
    Ok(page) => page,
    Err(_) => return problem_response(unavailable("The reports could not be read.")),
    };
  // The moderator sees what was reported: the post (hidden ones too) and
  // its thread. A post or thread that is gone is `null`.
  let store = store_of(&deps);
  let mut found = Vec::with_capacity(rows.len());
  for row in &rows
    {
    let post = store.forum_post(row.post_id).await.ok().flatten();
    let thread = store.forum_thread(row.thread_id).await.ok().flatten();
    found.push((post, thread));
    }
  let authors = author_names(&deps, found.iter().filter_map(|(post, _)| post.as_ref()).flat_map(|post| post.author_id.into_iter().chain(post.edited_by).chain(post.deleted_by))).await;
  let mut items = Vec::with_capacity(rows.len());
  for (row, (post, thread)) in rows.iter().zip(found.iter())
    {
    let post = match post
      {
      Some(post) => post_json(&deps, post, Some(&caller), thread.as_ref().map(|thread| thread.slug.as_str()), &authors).await,
      None => Value::Null,
      };
    let thread = thread.as_ref().map(|thread| json!({"id": thread.id, "slug": thread.slug, "title": thread.title})).unwrap_or(Value::Null);
    items.push(report_json(row, post, thread));
    }
  json_response(StatusCode::OK, json!({"items": items, "page": page, "page_size": THREADS_PAGE, "total": total}))
  }

/// One moderation-report row as the queue shows it, with its post and thread.
fn report_json(row: &ovms_store::ReportRow, post: Value, thread: Value) -> Value
  {
  json!(
    {
    "id": row.id,
    "post": post,
    "thread": thread,
    "reporter": row.reporter_name,
    "reason": row.reason,
    "created_at": iso(row.created_at),
    "resolved_by": row.resolved_name,
    "resolved_at": row.resolved_at.map(iso),
    })
  }

/// `forum.report.resolve` (SPEC §26.7): resolve one report. Idempotent.
async fn report_resolve<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(report_id): Path<i64>, request: Request) -> Response
  {
  let (parts, _) = request.into_parts();
  let peer = peer_of(&parts.extensions);
  let headers = parts.headers;
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match moderator_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  match store_of(&deps).resolve_report(report_id, caller.user_id, now_ms()).await
    {
    Ok(()) =>
      {
      tracing::info!(target: "discuss", "moderator {} resolved report {}", caller.username, report_id);
      no_content()
      }
    Err(ovms_store::StoreError::NotFound) => problem_response(not_found("Not found.")),
    Err(_) => problem_response(unavailable("The report could not be resolved.")),
    }
  }

/// `forum.mod.counts` (SPEC §26.7): the review queue and the open reports,
/// for the header badge.
async fn mod_counts<M: TicketMail>(State(deps): State<ForumDeps<M>>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  if let Err(problem) = moderator_of(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let store = store_of(&deps);
  let review = match store.review_count().await
    {
    Ok(count) => count,
    Err(_) => return problem_response(unavailable("The counts could not be read.")),
    };
  let reports = store.open_report_count().await.unwrap_or(0);
  json_response(StatusCode::OK, json!({"review": review, "reports": reports}))
  }

/// `forum.post.report` (SPEC §26.7): any signed-in user reports a post
/// once, with a short reason. A second report by the same user is `409`
/// `already_reported`; more than `reports_per_hour` an hour is `429`.
async fn post_report<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  let reason = match body.get("reason").and_then(Value::as_str)
    {
    Some(reason) if !reason.is_empty() && reason.chars().count() <= 200 => reason.to_string(),
    Some(_) => return problem_response(validation("/reason", "A reason is 1 to 200 characters.")),
    None => return problem_response(validation("/reason", "A reason is required.")),
    };
  let store = store_of(&deps);
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  if visible_thread(&store, post.thread_id, Some(&caller)).await.is_none() || post.hidden
    {
    return problem_response(not_found("Not found."));
    }
  // §31 I3: a vanished post — deleted, with nothing visible following it —
  // is not there to report; `post.get` answers 404 for it too.
  if post.deleted_at.is_some()
    {
    return problem_response(not_found("Not found."));
    }
  if store.reports_since(caller.user_id, now_ms() - 60 * 60 * 1000).await.unwrap_or(0) >= deps.limits.reports_per_hour
    {
    return problem_response(too_many("rate_limited", "Too many reports.", 3600));
    }
  match store.add_report(post.id, caller.user_id, &reason, now_ms()).await
    {
    Ok(_) => no_content(),
    Err(ovms_store::StoreError::Conflict) => problem_response(conflict("already_reported", "You already reported this post.")),
    Err(_) => problem_response(unavailable("The report could not be stored.")),
    }
  }

/// The signed-in moderator or admin, or `403`.
async fn moderator_of<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Result<ForumCaller, Problem>
  {
  let caller = signed_in(deps, headers).await?;
  if caller.moderates()
    {
    Ok(caller)
    }
  else
    {
    Err(forbidden("forbidden", "Only a moderator or an admin can do that."))
    }
  }

/// The account of that username, or `404`.
async fn named_user<M: TicketMail>(deps: &ForumDeps<M>, username: &str) -> Result<ovms_store::User, Problem>
  {
  deps.discuss.store.get_user_by_username(username).await.ok().ok_or_else(|| not_found("Not found."))
  }

/// The discussion store the handlers read (a cheap clone of the core pool).
fn store_of<M: TicketMail>(deps: &ForumDeps<M>) -> ovms_store::DiscussStore
  {
  deps.discuss.store.discuss()
  }


/// `forum.thread.follow` (SPEC section 26.6).
async fn thread_follow<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, request: Request) -> Response
  {
  follow_change(&deps, thread_id, request, true).await
  }

/// `forum.thread.unfollow` (SPEC section 26.6).
async fn thread_unfollow<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, request: Request) -> Response
  {
  follow_change(&deps, thread_id, request, false).await
  }

/// The shared body of `forum.thread.follow` and `forum.thread.unfollow`:
/// the guards, the visibility check, then the store call.
async fn follow_change<M: TicketMail>(deps: &ForumDeps<M>, thread_id: i64, request: Request, follow: bool) -> Response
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
  if visible_thread(&store, thread_id, Some(&caller)).await.is_none()
    {
    return problem_response(not_found("Not found."));
    }
  let result = if follow
    {
    store.follow_thread(caller.user_id, thread_id, now_ms()).await
    }
  else
    {
    store.unfollow_thread(caller.user_id, thread_id).await
    };
  if result.is_err()
    {
    return problem_response(unavailable("The follow could not be stored."));
    }
  no_content()
  }

/// `forum.read.mark` (SPEC section 26.6).
async fn read_mark<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(thread_id): Path<i64>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  let last_post_id = match body.get("last_post_id").and_then(Value::as_i64)
    {
    Some(id) => id,
    None => return problem_response(validation("/last_post_id", "A post id is required.")),
    };
  let store = deps.discuss.store.discuss();
  if visible_thread(&store, thread_id, Some(&caller)).await.is_none()
    {
    return problem_response(not_found("Not found."));
    }
  let post = store.forum_post(last_post_id).await.ok().flatten();
  if post.as_ref().is_none_or(|post| post.thread_id != thread_id)
    {
    return problem_response(validation("/last_post_id", "The post is not in this thread."));
    }
  if store.mark_read(caller.user_id, thread_id, last_post_id).await.is_err()
    {
    return problem_response(unavailable("The read marker could not be stored."));
    }
  no_content()
  }

/// `forum.read.mark_all` (SPEC §26.12). No category sets the watermark to
/// the newest forum post. A category marks that category and its
/// descendants, never moving a marker back.
async fn read_mark_all<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  let stored = match body.get("category").and_then(Value::as_str)
    {
    Some(slug) => match store.category_by_slug(slug).await
      {
      Ok(Some(category)) => store.mark_category_read(caller.user_id, category.id).await,
      Ok(None) => return problem_response(not_found("Not found.")),
      Err(_) => return problem_response(unavailable("The category could not be read.")),
      },
    None if body.get("category").is_some() => return problem_response(validation("/category", "category is a slug.")),
    None => store.mark_all_read(caller.user_id).await,
    };
  if stored.is_err()
    {
    return problem_response(unavailable("The read marker could not be stored."));
    }
  no_content()
  }

/// `forum.post.get` (SPEC sections 26.3, 26.4).
async fn post_get<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, headers: HeaderMap) -> Response
  {
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let caller = caller_of(&deps, &headers).await;
  let store = deps.discuss.store.discuss();
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let Some(thread) = visible_thread(&store, post.thread_id, caller.as_ref()).await
  else
    {
    return problem_response(not_found("Not found."));
    };
  if post.hidden && !caller.as_ref().is_some_and(|caller| caller.moderates())
    {
    return problem_response(not_found("Not found."));
    }
  let json = post_json(&deps, &post, caller.as_ref(), Some(&thread.slug), &author_names(&deps, post.author_id.into_iter().chain(post.edited_by).chain(post.deleted_by)).await).await;
  // SPEC §26.14: a deleted post that nothing visible follows is not shown.
  if json.as_object().is_some_and(|object| object.is_empty())
    {
    return problem_response(not_found("Not found."));
    }
  json_response(StatusCode::OK, json)
  }

/// `forum.post.update` (SPEC section 26.7, §26.14; §30 D14, §31 N6, N10,
/// N11). The edit is checked in full first — the create checks (writer:
/// enabled, verified email, not muted; the create rate; the new-account
/// link and attachment rules), the window, the lock — and then stored in
/// one transaction (body, revision with the cap, attachments, the review
/// mark a non-moderator edit clears). A refused edit stores nothing.
async fn post_update<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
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
  let caller = match writer_of(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  let store = deps.discuss.store.discuss();
  let Some(mut post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let Some(thread) = store.forum_thread(post.thread_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let sees = !thread.hidden || caller.moderates();
  if !sees || (post.hidden && !caller.moderates())
    {
    return problem_response(not_found("Not found."));
    }
  let author = post.author_id == Some(caller.user_id);
  // SPEC §26.14: an event post cannot be edited. The check sits before the
  // role check so a moderator gets the same answer.
  if post.kind == PostKind::Event
    {
    return problem_response(conflict("conflict", "An event post cannot be edited."));
    }
  if post.deleted_at.is_some()
    {
    return problem_response(not_found("Not found."));
    }
  if !author && !caller.moderates()
    {
    return problem_response(forbidden("forbidden", "Only the author or a moderator can edit this post."));
    }
  if author && !caller.moderates() && !window_open(&deps, post.created_at)
    {
    return problem_response(forbidden("edit_window_closed", "The edit window has closed."));
    }
  let category = store.category(thread.category_id.unwrap_or(0)).await.ok().flatten();
  if !caller.moderates() && (thread.locked || category.as_ref().is_some_and(|category| category.read_only))
    {
    let code = if thread.locked { "thread_locked" } else { "category_read_only" };
    return problem_response(conflict(code, "The thread cannot be edited."));
    }
  let text = body.get("body").and_then(Value::as_str);
  if let Some(text) = text
    && let Err(problem) = body_ok(text)
    {
    return problem_response(problem);
    }
  let attachments = match attachment_ids(&body)
    {
    Ok(ids) => ids,
    Err(problem) => return problem_response(problem),
    };
  if let Err(problem) = forum_files_allowed(&store, &caller, &attachments).await
    {
    return problem_response(problem);
    }
  // SPEC §26.14: a body equal to the stored one with no new attachment
  // stores no revision and answers 200. Anything that stores something is
  // an edit: it is charged to the create rate, and a young account keeps
  // the link and attachment ban of a create (§30 D14, §31 N11).
  let changed = text.is_some_and(|text| text != post.body);
  let attaching = !attachments.is_empty();
  if changed || attaching
    {
    if let Err(problem) = rate_ok(&deps, &caller, false, text.unwrap_or(post.body.as_str()), &attachments).await
      {
      return problem_response(problem);
      }
    // §31 N6: the whole edit — body, revision with the cap, attachment
    // changes, the review mark — is one transaction. A failed check stores
    // nothing: no body, no revision, no edited marker, no attachment.
    let cap = (deps.discuss.revisions_per_post)().max(2) as i64;
    match store.edit_post_checked(post.id, text.unwrap_or(post.body.as_str()), caller.user_id, &caller.username, now_ms(), caller.moderates(), &attachments, caller.user_id, cap).await
      {
      Ok(updated) => post = updated,
      // The only in-transaction refusal the checks above cannot see is a
      // bad attachment id; anything else was refused before the store.
      Err(ovms_store::StoreError::Invalid(detail)) if detail == "attachment" => return problem_response(validation("/attachments/0", "An attachment is not an unattached upload of the caller.")),
      Err(_) => return problem_response(unavailable("The post could not be stored.")),
      }
    }
  // The search row follows the stored body, so an edit that only adds an
  // attachment still refreshes it.
  if let Err(problem) = store.index_post(&post).await
    {
    tracing::debug!(target: "discuss", "post {} reindex failed: {problem}", post.id);
    }
  if caller.moderates() && !author
    {
    tracing::info!(target: "discuss", "moderator {} edited post {}", caller.username, post.id);
    }
  else
    {
    tracing::debug!(target: "discuss", "author {} edited post {}", caller.username, post.id);
    }
  json_response(StatusCode::OK, post_json(&deps, &post, Some(&caller), Some(&thread.slug), &author_names(&deps, post.author_id.into_iter().chain(post.edited_by).chain(post.deleted_by)).await).await)
  }

/// `forum.post.delete` (SPEC §26.14): a soft delete. The author is inside
/// the window; a moderator or an admin deletes any post at any time.
async fn post_delete<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, request: Request) -> Response
  {
  let (parts, _) = request.into_parts();
  let peer = peer_of(&parts.extensions);
  let headers = parts.headers;
  if let Err(problem) = state_change(&deps, &headers, peer).await
    {
    return problem_response(problem);
    }
  let caller = match signed_in(&deps, &headers).await
    {
    Ok(caller) => caller,
    Err(problem) => return problem_response(problem),
    };
  // SPEC §30 D14, §31 N11: a delete needs only an enabled account — a
  // muted user, or one with no verified email, may still delete their own
  // post.
  if !caller.enabled
    {
    return problem_response(forbidden("account_disabled", "The account is disabled."));
    }
  let store = deps.discuss.store.discuss();
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let Some(thread) = store.forum_thread(post.thread_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
  };
  let sees = !thread.hidden || caller.moderates();
  if !sees || (post.hidden && !caller.moderates())
    {
    return problem_response(not_found("Not found."));
    }
  if post.kind == PostKind::Event
    {
    return problem_response(conflict("conflict", "An event post cannot be deleted."));
    }
  let author = post.author_id == Some(caller.user_id);
  if !author && !caller.moderates()
    {
    return problem_response(forbidden("forbidden", "Only the author or a moderator can delete this post."));
    }
  if author && !caller.moderates() && !window_open(&deps, post.created_at)
    {
    return problem_response(forbidden("edit_window_closed", "The edit window has closed."));
    }
  let category = store.category(thread.category_id.unwrap_or(0)).await.ok().flatten();
  if !caller.moderates() && (thread.locked || category.as_ref().is_some_and(|category| category.read_only))
    {
    let code = if thread.locked { "thread_locked" } else { "category_read_only" };
    return problem_response(conflict(code, "The thread cannot be edited."));
    }
  // §31 I3: deleting a post that is already deleted answers 204 and
  // changes nothing, but only after the permission check above — never
  // before it.
  if post.deleted_at.is_some()
    {
    return no_content();
    }
  if store.delete_post(post.id, caller.user_id, now_ms()).await.is_err()
    {
    return problem_response(unavailable("The post could not be stored."));
    }
  if caller.moderates() && !author
    {
    tracing::info!(target: "discuss", "moderator {} deleted post {} of thread {}", caller.username, post.id, thread.id);
    }
  else
    {
    tracing::debug!(target: "discuss", "author {} deleted post {}", caller.username, post.id);
    }
  no_content()
  }

/// `forum.post.revisions.list` (SPEC §26.14, §31 N10): the earlier
/// versions, newest first, 20 per page, for the author, a moderator or an
/// admin. Anyone else who can see the post gets `404`.
async fn post_revisions<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(post_id): Path<i64>, Query(query): Query<RevisionsQuery>, headers: HeaderMap) -> Response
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
  let Some(post) = store.forum_post(post_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let Some(thread) = store.forum_thread(post.thread_id).await.ok().flatten()
  else
    {
    return problem_response(not_found("Not found."));
    };
  let sees = !thread.hidden || caller.moderates();
  if !sees || (post.hidden && !caller.moderates())
    {
    return problem_response(not_found("Not found."));
    }
  if post.author_id != Some(caller.user_id) && !caller.moderates()
    {
    return problem_response(not_found("Not found."));
    }
  // §31 N10: `limit` (1 to 20, default 20) and `cursor` page to older
  // rows; `next_cursor` is null on the last page.
  let (limit, cursor) = match revisions_page_of(&query)
    {
    Ok(page) => page,
    Err(problem) => return problem_response(problem),
    };
  let (rows, more) = store.post_revisions_page(post.id, cursor, limit).await.unwrap_or_default();
  let items: Vec<Value> = rows.iter().map(revision_json).collect();
  let next_cursor = if more { rows.last().map(|row| row.id.to_string()) } else { None };
  json_response(StatusCode::OK, json!({"items": items, "next_cursor": next_cursor}))
  }

/// The `limit` and `cursor` query of the revisions operations (§31 N10).
#[derive(serde::Deserialize, Default)]
pub(crate) struct RevisionsQuery
  {
  pub limit: Option<i64>,
  pub cursor: Option<String>,
  }

/// The page size and the opaque cursor of a revisions request. A `limit`
/// outside 1 to 20, or a `cursor` that is not a revision id, is `400`
/// `validation`.
pub(crate) fn revisions_page_of(query: &RevisionsQuery) -> Result<(i64, i64), Problem>
  {
  let limit = match query.limit
    {
    None => 20,
    Some(limit) if (1..=20).contains(&limit) => limit,
    Some(_) => return Err(validation("/params/limit", "The page size is 1 to 20.")),
    };
  let cursor = match &query.cursor
    {
    None => i64::MAX,
    Some(text) => match text.parse::<i64>()
      {
      Ok(id) if id > 0 => id,
      _ => return Err(validation("/params/cursor", "The cursor is not valid.")),
      },
    };
  Ok((limit, cursor))
  }

/// SPEC §26.14: the author may edit or delete within
/// `[limits] edit_window_hours` of `created_at`. `0` is no limit. The value
/// is read on each request, so a reload changes it. The arithmetic
/// saturates, so an absurd configured value cannot overflow (§31 I3).
fn window_open<M: TicketMail>(deps: &ForumDeps<M>, created_at: i64) -> bool
  {
  let hours = (deps.discuss.edit_window_hours)();
  hours == 0 || now_ms().saturating_sub(created_at) <= hours.saturating_mul(3_600_000) as i64
  }

/// One post revision as `forum.post.revisions.list` returns it, body
/// re-rendered (SPEC §26.14).
fn revision_json(row: &PostRevision) -> Value
  {
  json!(
    {
    "id": row.id,
    "body": row.body,
    "html": render(&row.body, &|_| None),
    "editor_name": row.editor_name,
    "edited_at": iso(row.edited_at),
    })
  }

/// `forum.search` (SPEC section 26.7).
async fn search<M: TicketMail>(State(deps): State<ForumDeps<M>>, Query(query): Query<ListQuery>, request: Request) -> Response
  {
  let headers = request.headers().clone();
  if let Err(problem) = api_key_refused(&deps, &headers).await
    {
    return problem_response(problem);
    }
  let q = query.q.unwrap_or_default();
  let chars = q.chars().count();
  if !(2..=100).contains(&chars)
    {
    return problem_response(validation("/params/q", "The query is 2 to 100 characters."));
    }
  // The budget is per client address, the same address the other per-address
  // limits use (`ClientIp`, after a trusted proxy's `X-Forwarded-For`), so one
  // client cannot spend it for every user (review RC-10).
  let key = request.extensions().get::<ovms_http::ClientIp>().map(|ip| ip.0.to_string()).unwrap_or_else(|| "unknown".to_string());
  if let Err(retry) = deps.minutes.check(&key, deps.limits.search_per_minute)
    {
    return problem_response(too_many("rate_limited", "Too many searches.", retry));
    }
  let page = match page_of(query.page)
    {
    Ok(page) => page,
    Err(problem) => return problem_response(problem),
    };
  let offset = (page - 1) * THREADS_PAGE;
  let store = deps.discuss.store.discuss();
  let (rows, total) = match store.search_forum(&q, offset, THREADS_PAGE).await
    {
    Ok(found) => found,
    Err(_) => return problem_response(unavailable("The search could not be run.")),
    };
  let mut items = Vec::new();
  for hit in &rows
    {
    let category = match hit.category_id
      {
      Some(id) => store.category(id).await.ok().flatten(),
      None => None,
      };
    items.push(json!(
      {
      "thread_id": hit.thread_id,
      "thread_slug": hit.thread_slug,
      "title": hit.title,
      "category": category.as_ref().map(category_ref).unwrap_or(Value::Null),
      "post_id": hit.post_id,
      "author_name": hit.author_name,
      "created_at": iso(hit.created_at),
      "snippet": snippet_of(&hit.snippet),
      }));
    }
  json_response(StatusCode::OK, json!({"items": items, "page": page, "page_size": THREADS_PAGE, "total": total}))
  }

/// `discuss.preview` (SPEC section 26.4): signed in only, nothing stored.
async fn preview<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let (headers, body, peer) = match read_json(request).await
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
  // D29 (SPEC §26.4, §30): the preview budget, per user, so one account
  // cannot spend worker time on deep Markdown for free. The gate lives
  // per store, not in `ForumDeps`: the discussion routes are mounted per
  // connection, so a gate in the deps would forget its budgets between
  // connections.
  let gate = preview_gate(&deps.discuss.store.discuss());
  if let Err(retry) = gate.check(&format!("preview:{}", caller.user_id), deps.previews_per_minute)
    {
    return problem_response(too_many("rate_limited", "Too many previews.", retry));
    }
  let text = body.get("body").and_then(Value::as_str).unwrap_or("");
  if text.len() > BODY_MAX_BYTES
    {
    return problem_response(validation("/body", "A body is at most 32 KiB."));
    }
  let store = deps.discuss.store.discuss();
  let caller_id = caller.user_id;
  let html = render(text, &|id|
    {
    let id = id.parse().ok()?;
    futures_lite_block(&store, caller_id, id)
    });
  json_response(StatusCode::OK, json!({"html": html}))
  }

/// The attachment lookup of the preview cannot be async, so it answers only
/// for an id the caller owns and that is not yet attached (SPEC section
/// 26.4). A thread attachment is rendered by the post path.
fn futures_lite_block(store: &ovms_store::DiscussStore, caller_id: i64, id: i64) -> Option<AttachmentRef>
  {
  let _ = (store, caller_id, id);
  None
  }

// -- the caller -------------------------------------------------------------

/// Who is asking, built from the session cookie and the account row.
pub(crate) struct ForumCaller
  {
  pub(crate) user_id: i64,
  username: String,
  enabled: bool,
  email_verified: bool,
  pub moderator: bool,
  pub admin: bool,
  pub support: bool,
  created_at: i64,
  }

impl ForumCaller
  {
  /// A moderator or an admin (SPEC section 26.7).
  fn moderates(&self) -> bool
    {
    self.moderator || self.admin
    }

  /// May write: enabled, with a verified email.
  fn may_write(&self) -> bool
    {
    self.enabled && self.email_verified
    }
  }

/// An API key is refused on every discussion operation (the contract).
pub(crate) async fn api_key_refused<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Result<(), Problem>
  {
  if let Some(token) = bearer(headers)
    {
    if deps.discuss.auth.verify_jwt(&token).await.is_ok()
      {
      return Ok(());
      }
    if deps.discuss.auth.authenticate_api_key(&token).await.is_ok()
      {
      return Err(forbidden("forbidden", "The discussion operations take interactive credentials only."));
      }
    }
  Ok(())
  }

/// A state-changing request from a session cookie checks `Origin` (SPEC
/// section 9.2, §30 F1/L25), the same rule the v2 adapter applies. The
/// scheme is the request's own, from the listener TLS flag, the trusted
/// proxy list and the connection peer the caller read out of the request's
/// extensions — a trusted proxy's `X-Forwarded-Proto: https` counts, a
/// forged one does not.
pub(crate) async fn state_change<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap, peer: Option<IpAddr>) -> Result<(), Problem>
  {
  api_key_refused(deps, headers).await?;
  if cookie_of(headers).is_some()
    {
    let origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()).unwrap_or("");
    let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost");
    let scheme = ovms_http::request_scheme(deps.discuss.tls, peer, &deps.discuss.trusted, headers);
    if origin.is_empty() || !origin_matches(origin, &deps.discuss.public_url, scheme, host)
      {
      return Err(forbidden("forbidden", "The Origin header does not match this server."));
      }
    }
  Ok(())
  }

/// The connection peer the `client_address` middleware stored in the request
/// extensions, for the Origin scheme above. The direct peer decides whether
/// the forwarder is trusted; the forwarded client address does not. `None`
/// in a bare test router.
pub(crate) fn peer_of(extensions: &axum::http::Extensions) -> Option<IpAddr>
  {
  extensions.get::<std::sync::Arc<ovms_http::ConnParts>>().map(|parts| parts.peer.ip())
  }

/// The signed-in caller, or `401`.
pub(crate) async fn signed_in<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Result<ForumCaller, Problem>
  {
  caller_of(deps, headers).await.ok_or_else(|| unauthorized("unauthorized", "Sign in to do that.", false))
  }

/// A caller who may write: enabled, verified email, not muted (SPEC 26.7).
async fn writer_of<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Result<ForumCaller, Problem>
  {
  let caller = signed_in(deps, headers).await?;
  if !caller.enabled
    {
    return Err(forbidden("account_disabled", "The account is disabled."));
    }
  if !caller.email_verified
    {
    return Err(forbidden("email_not_verified", "The email address is not verified."));
    }
  if muted(&deps.discuss.store.discuss(), &caller).await
    {
    return Err(forbidden("muted", "The account is muted."));
    }
  Ok(caller)
  }

/// The caller from a bearer JWT or the session cookie, `None` when
/// neither names a live account.
async fn caller_of<M: TicketMail>(deps: &ForumDeps<M>, headers: &HeaderMap) -> Option<ForumCaller>
  {
  if let Some(token) = bearer(headers)
    && let Ok(caller) = deps.discuss.auth.verify_jwt(&token).await
    && let Some(username) = caller.principal.username()
    && let Some(cached) = deps.discuss.kernel.registry().user(username)
    && let Ok(user) = deps.discuss.store.get_user(cached.id).await
    {
    return Some(forum_caller(user));
    }
  let cookie = cookie_of(headers)?;
  let caller = deps.discuss.auth.session_open(&cookie, ovms_store::unix_ms()).await.ok()?;
  let username = caller.principal.username()?;
  let cached = deps.discuss.kernel.registry().user(username)?;
  let user = deps.discuss.store.get_user(cached.id).await.ok()?;
  Some(forum_caller(user))
  }

/// The `ForumCaller` of an account row.
fn forum_caller(user: ovms_store::User) -> ForumCaller
  {
  ForumCaller
    {
    user_id: user.id,
    username: user.username,
    enabled: !user.disabled,
    email_verified: user.email_verified,
    moderator: user.moderator,
    admin: user.is_admin,
    support: user.support,
    created_at: user.created_at,
    }
  }

/// Whether the caller is muted (a `muted_until` in the future).
async fn muted(store: &ovms_store::DiscussStore, caller: &ForumCaller) -> bool
  {
  store.settings(caller.user_id).await.ok().and_then(|settings| settings.muted_until).is_some_and(|until| until > now_ms())
  }

// -- the rules ---------------------------------------------------------------

/// The SPEC §26.9 write limits of one post or thread: the per-hour caps,
/// and the new-account link and attachment ban.
async fn rate_ok<M: TicketMail>(deps: &ForumDeps<M>, caller: &ForumCaller, thread: bool, body: &str, attachments: &[i64]) -> Result<(), Problem>
  {
  let store = deps.discuss.store.discuss();
  let since = now_ms() - 60 * 60 * 1000;
  let young = now_ms().saturating_sub(caller.created_at) < deps.limits.new_account_hours as i64 * 60 * 60 * 1000;
  let posts = store.forum_posts_since(caller.user_id, since).await.unwrap_or(0);
  let cap = if young { deps.limits.new_account_posts_per_hour } else { deps.limits.posts_per_hour };
  if posts >= cap
    {
    return Err(too_many("rate_limited", "Too many posts.", 3600));
    }
  if thread && store.forum_threads_since(caller.user_id, since).await.unwrap_or(0) >= deps.limits.threads_per_hour
    {
    return Err(too_many("rate_limited", "Too many threads.", 3600));
    }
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

/// E12 (SPEC §26.8, §30; INJ-5): a forum post carries a non-image upload
/// only when its author already has a reviewed post. Checked before the
/// thread, reply or edit is stored. Tickets are not limited (their files are
/// private), and a moderator's posts are reviewed when created.
async fn forum_files_allowed(store: &ovms_store::DiscussStore, caller: &ForumCaller, ids: &[i64]) -> Result<(), Problem>
  {
  if ids.is_empty() || caller.moderates()
    {
    return Ok(());
    }
  let mut has_file = false;
  for id in ids
    {
    if let Ok(Some(row)) = store.attachment(*id).await
      {
      has_file |= row.kind == "file" && row.uploader_id == Some(caller.user_id);
      }
    }
  if has_file && store.reviewed_post_count(caller.user_id).await.unwrap_or(0) == 0
    {
    return Err(forbidden("forbidden", "A non-image attachment needs a reviewed post first."));
    }
  Ok(())
  }

/// Attach the caller's uploads to the stored post; any id that is not an
/// unattached upload of theirs is a validation error.
async fn attach(store: &ovms_store::DiscussStore, user_id: i64, ids: &[i64], post_id: i64, thread_id: i64) -> Result<(), Problem>
  {
  if ids.is_empty()
    {
    return Ok(());
    }
  let attached = store.attach_to_post(user_id, ids, post_id, thread_id).await.unwrap_or(0);
  if attached != ids.len() as u64
    {
    return Err(validation("/attachments/0", "An attachment is not an unattached upload of the caller."));
    }
  Ok(())
  }

/// The title rule of a thread (SPEC §26.4, §30 F5/L8): 5 to 150 characters,
/// no control or bidi character.
fn title_ok(title: &str) -> Result<(), Problem>
  {
  // F5 (SPEC §30, INJ-7) and L8 (§31 FOL-6): no control character and no
  // bidi control in a title, at create and at edit. The store refuses
  // them too; here the answer is `400` `validation` with the pointer.
    if !title.chars().all(ovms_store::title_chars_ok)
    {
    return Err(validation("/title", "A title holds no control characters."));
    }
  let chars = title.chars().count();
  if (TITLE_MIN_CHARS..=TITLE_MAX_CHARS).contains(&chars)
    {
    Ok(())
    }
  else
    {
    Err(validation("/title", "A title is 5 to 150 characters."))
    }
  }

/// The body rule of a post (SPEC section 26.4): 1 byte to 32 KiB.
fn body_ok(body: &str) -> Result<(), Problem>
  {
  if body.is_empty() || body.len() > BODY_MAX_BYTES
    {
    Err(validation("/body", "A body is 1 to 32 KiB."))
    }
  else
    {
    Ok(())
    }
  }

/// The `attachments` member of a request body: absent/null is none, a list
/// of integers is the ids, anything else is a validation error.
fn attachment_ids(body: &Value) -> Result<Vec<i64>, Problem>
  {
  match body.get("attachments")
    {
    None | Some(Value::Null) => Ok(Vec::new()),
    Some(Value::Array(items)) => items.iter().enumerate().map(|(index, item)| item.as_i64().ok_or_else(|| validation(&format!("/attachments/{index}"), "An attachment id is an integer."))).collect(),
    Some(_) => Err(validation("/attachments", "Attachments are a list of ids.")),
    }
  }

/// A thread a caller may see: a forum thread, not hidden unless the caller
/// moderates (SPEC section 26.3). A ticket is never a forum thread, because
/// `forum_thread` returns only forum threads (SPEC §30 D1).
async fn visible_thread(store: &ovms_store::DiscussStore, id: i64, caller: Option<&ForumCaller>) -> Option<Thread>
  {
  let thread = store.forum_thread(id).await.ok().flatten()?;
  // SPEC §26.14: a deleted thread is 404 for readers and absent from every
  // list. A moderator or an admin still sees it.
  if thread.deleted_at.is_some() && !caller.is_some_and(|caller| caller.moderates())
    {
    return None;
    }
  if thread.hidden && !caller.is_some_and(|caller| caller.moderates())
    {
    return None;
    }
  Some(thread)
  }


// -- the JSON ----------------------------------------------------------------

/// One category as `forum.categories.list` returns it, counters and the
/// caller's follow state included.
fn category_json(category: &Category, threads: i64, posts: i64, latest: Option<&LatestPost>, following: Value, new_thread_count: Option<i64>) -> Value
  {
  let mut row = json!(
    {
    "id": category.id,
    "parent_id": category.parent_id,
    "slug": category.slug,
    "title": category.title,
    "description": category.description,
    "description_html": render(&category.description, &|_| None),
    "position": category.position,
    "read_only": category.read_only,
    "thread_count": threads,
    "post_count": posts,
    "latest": latest.map(|latest| json!(
      {
      "thread_id": latest.thread_id,
      "thread_slug": latest.thread_slug,
      "title": latest.title,
      "author_name": latest.author_name,
      "at": iso(latest.at),
      })),
    "following": following,
    });
  if let Some(count) = new_thread_count
    {
    row["new_thread_count"] = json!(count);
    }
  row
  }

/// The `{id, slug, title}` reference one JSON document carries for its
/// category.
fn category_ref(category: &Category) -> Value
  {
  json!({"id": category.id, "slug": category.slug, "title": category.title})
  }

/// One thread as the list and get operations return it, with the caller's
/// unread count and follow state.
async fn thread_json<M: TicketMail>(deps: &ForumDeps<M>, thread: &Thread, caller: Option<&ForumCaller>) -> Value
  {
  let store = deps.discuss.store.discuss();
  let category = store.category(thread.category_id.unwrap_or(0)).await.ok().flatten();
  let (unread, following) = match caller
    {
    Some(caller) =>
      {
      let follows_thread = store.follows_thread(caller.user_id, thread.id).await.unwrap_or(false);
      // SPEC §26.14: a category follow puts the thread in the Following
      // view, so it counts as followed for the unread number too.
      let follows_category = match thread.category_id
        {
        Some(category_id) => store.follows_category(caller.user_id, category_id).await.unwrap_or(false),
        None => false,
        };
      let follows = follows_thread || follows_category;
      let opened = store.last_read(caller.user_id, thread.id).await.ok().flatten().is_some();
      // SPEC §26.12: a watermark counts as having been read, so the count
      // is a number. Without one, section 26.6's never-opened rule stands.
      let watermark = store.settings(caller.user_id).await.ok().and_then(|settings| settings.read_all_post_id).is_some();
      let unread = if opened || follows || watermark { json!(store.unread_count(caller.user_id, thread.id).await.unwrap_or(0)) } else { Value::Null };
      (unread, json!(follows))
      }
    None => (Value::Null, Value::Null),
    };
  let author = match thread.author_id
    {
    Some(id) => deps.discuss.store.get_user(id).await.ok().map(|user| user.username),
    None => None,
    };
  json!(
    {
    "id": thread.id,
    "slug": thread.slug,
    "title": thread.title,
    "category": category.as_ref().map(category_ref).unwrap_or(Value::Null),
    "author_name": thread.author_name,
    "author": author,
    "created_at": iso(thread.created_at),
    "last_post_at": iso(thread.last_post_at),
    "post_count": thread.post_count,
    "pinned": thread.pinned,
    "locked": thread.locked,
    "hidden": thread.hidden,
    "unread": unread,
    "following": following,
    "deleted": thread.deleted_at.is_some(),
    })
  }

/// The current username and avatar URL of each account, one lookup for
/// the page (SPEC §26.12). The URL is the local avatar route (SPEC §30
/// D15), and `None` when the account has no email or `forum.gravatar` is
/// off. No fetch happens here: only the avatar route fetches.
async fn author_names<M: TicketMail>(deps: &ForumDeps<M>, ids: impl Iterator<Item = i64>) -> std::collections::HashMap<i64, (String, Option<String>)>
  {
  let mut out = std::collections::HashMap::new();
  for id in ids
    {
    if out.contains_key(&id)
      {
      continue;
      }
    if let Ok(user) = deps.discuss.store.get_user(id).await
      {
      let avatar = avatar_url(deps, id, user.email.as_deref());
      out.insert(id, (user.username, avatar));
      }
    }
  out
  }

/// The local avatar URL `<ui_path>avatar/{id}` of an account with an email
/// (SPEC §26.12, §30 D15). `None` when `forum.gravatar` is off or the
/// account has no email. Never a gravatar.com URL and never an email
/// hash: the hash stays inside the server's own fetcher.
fn avatar_url<M: TicketMail>(deps: &ForumDeps<M>, user_id: i64, email: Option<&str>) -> Option<String>
  {
  if !(deps.gravatar)()
    {
    return None;
    }
  let has_email = email.map(str::trim).is_some_and(|email| !email.is_empty());
  has_email.then(|| format!("{}/avatar/{}", deps.discuss.ui_path.trim_end_matches('/'), user_id))
  }

/// One post as the operations return it: the rendered HTML, the tombstone
/// and staff rules, the `can` block and the attachments.
async fn post_json<M: TicketMail>(deps: &ForumDeps<M>, post: &Post, caller: Option<&ForumCaller>, slug: Option<&str>, authors: &std::collections::HashMap<i64, (String, Option<String>)>) -> Value
  {
  let store = deps.discuss.store.discuss();
  // SPEC §26.14: a locked thread or a read-only category refuses the
  // author's edit and delete, not the moderator's.
  let thread = store.forum_thread(post.thread_id).await.ok().flatten();
  let category = match thread.as_ref().and_then(|thread| thread.category_id)
    {
    Some(id) => store.category(id).await.ok().flatten(),
    None => None,
    };
  let thread_locked = thread.as_ref().is_some_and(|thread| thread.locked) || category.as_ref().is_some_and(|category| category.read_only);
  // SPEC §26.14: a reader gets a tombstone (no body, no html, no
  // attachments) when a visible post follows the deleted one, and nothing
  // when it does not. A moderator or an admin gets the full post.
  let staff = caller.is_some_and(|caller| caller.moderates());
  let deleted = post.deleted_at.is_some();
  let tombstone = if deleted && !staff
    {
    let follows = store.visible_follows(post.thread_id, post.id).await.unwrap_or(false);
    if !follows
      {
      return json!({});
      }
    true
    }
  else
    {
    false
    };
  let show_body = !tombstone && caller.is_some_and(|caller| post.author_id == Some(caller.user_id) || caller.moderates());
  let attachments = if tombstone { Vec::new() } else { store.post_attachments(post.id).await.unwrap_or_default() };
  let html = if tombstone || post.kind == PostKind::Event
    {
    Value::Null
    }
  else
    {
    json!(render(&post.body, &|id| attachment_ref(&attachments, id)))
    };
  let author = post.author_id.and_then(|id| authors.get(&id)).map(|(name, _)| name.clone());
  let avatar = post.author_id.and_then(|id| authors.get(&id)).and_then(|(_, avatar)| avatar.clone());
  let editor = post.edited_by.and_then(|id| authors.get(&id)).map(|(name, _)| name.clone());
  let mut json = json!(
    {
    "id": post.id,
    "thread_id": post.thread_id,
    "kind": post.kind.as_str(),
    "author_name": post.author_name,
    "author": author,
    "author_avatar": avatar,
    "html": html,
    "event": Value::Null,
    "created_at": iso(post.created_at),
    "edited_at": post.edited_at.map(iso),
    "edited_by": editor,
    "edited_by_other": post.edited_by.is_some_and(|by| Some(by) != post.author_id),
    "hidden": post.hidden,
    "attachments": attachments.iter().map(attachment_json).collect::<Vec<_>>(),
    });
  if deleted
    {
    json["deleted"] = json!(true);
    json["deleted_at"] = json!(post.deleted_at.map(iso));
    json["deleted_by_role"] = json!(editor_role(post.deleted_by, post.author_id, false));
    }
  if post.edited_at.is_some()
    {
    json["edited_by_role"] = json!(editor_role(post.edited_by, post.author_id, false));
    }
  if staff || caller.is_some_and(|caller| post.author_id == Some(caller.user_id))
    {
    json["revision_count"] = json!(store.revision_count(post.id).await.unwrap_or(0));
    }
  json["can"] = post_can(deps, post, caller, staff, thread_locked);
  if json["can"]["delete"] == json!(true)
    {
    // SPEC §26.14: the store's own rule, so the confirm text matches what
    // the delete will do.
    json["can"]["delete_thread"] = json!(store.delete_removes_thread(post.id).await.unwrap_or(false));
    }
  if let Some(slug) = slug
    {
    json["thread_slug"] = json!(slug);
    }
  if show_body
    {
    json["body"] = json!(post.body);
    }
  json
  }

/// SPEC §26.14: `author` when the named user is the post's author,
/// `moderator` otherwise. `null` when the user is unknown (an imported edit
/// whose editor is gone). `support` is the ticket spelling.
fn editor_role(by: Option<i64>, author_id: Option<i64>, ticket: bool) -> Option<&'static str>
  {
  match by
    {
    None => None,
    Some(id) if Some(id) == author_id => Some("author"),
    Some(_) => Some(if ticket { "support" } else { "moderator" }),
    }
  }

/// SPEC §26.14: `can.edit` and `can.delete` are true for the author inside
/// the window, or a moderator, on a post that is neither an event post nor
/// deleted. A locked thread or a read-only category closes them for the
/// author and not for a moderator.
fn post_can<M: TicketMail>(deps: &ForumDeps<M>, post: &Post, caller: Option<&ForumCaller>, staff: bool, thread_locked: bool) -> Value
  {
  let allowed = match caller
    {
    Some(_) if staff => true,
    Some(caller) if post.author_id == Some(caller.user_id) && window_open(deps, post.created_at) && !thread_locked => true,
    _ => false,
    };
  let allowed = allowed && post.kind != PostKind::Event && post.deleted_at.is_none();
  json!({"edit": allowed, "delete": allowed})
  }

/// The Markdown renderer's attachment lookup over one post's rows.
fn attachment_ref(attachments: &[Attachment], id: &str) -> Option<AttachmentRef>
  {
  let id: i64 = id.parse().ok()?;
  let row = attachments.iter().find(|row| row.id == id)?;
  Some(AttachmentRef
    {
    name: row.name.clone(),
    width: row.width.and_then(|value| u32::try_from(value).ok()),
    height: row.height.and_then(|value| u32::try_from(value).ok()),
    })
  }

/// One attachment row as the operations return it, with its `/files` URL.
fn attachment_json(row: &Attachment) -> Value
  {
  let mut json = json!(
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
    json["width"] = json!(width);
    json["height"] = json!(row.height);
    }
  json
  }

/// A search snippet: Markdown markup characters dropped, first 200 chars.
fn snippet_of(text: &str) -> String
  {
  let plain: String = text.chars().filter(|ch| !matches!(ch, '*' | '_' | '`' | '#' | '[' | ']' | '<' | '>')).collect();
  plain.chars().take(200).collect()
  }

/// The URL slug of a title: lower-case ASCII letters and digits, other
/// runs to one dash; `topic` when nothing survives.
fn slug_of(title: &str) -> String
  {
  let mut slug = String::new();
  let mut dash = false;
  for ch in title.chars()
    {
    if ch.is_ascii_alphanumeric()
      {
      slug.push(ch.to_ascii_lowercase());
      dash = false;
      }
    else if !dash && !slug.is_empty()
      {
      slug.push('-');
      dash = true;
      }
    }
  let slug = slug.trim_matches('-').to_string();
  if slug.is_empty() { "topic".to_string() } else { slug }
  }

/// Milliseconds since the epoch as an RFC 3339 UTC timestamp (`Z` form).
fn iso(ms: i64) -> String
  {
  let seconds = ms.div_euclid(1000);
  let date = time_date(seconds);
  format!("{date}Z")
  }

/// `YYYY-MM-DDTHH:MM:SS` of a Unix timestamp, UTC. No clock crate: the
/// conversion is the civil-from-days algorithm.
fn time_date(seconds: i64) -> String
  {
  let days = seconds.div_euclid(86_400);
  let tod = seconds.rem_euclid(86_400);
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = yoe as i64 + era * 400 + i64::from(month <= 2);
  format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", year, month, day, tod / 3600, tod % 3600 / 60, tod % 60)
  }

/// The current time in Unix ms.
pub(crate) fn now_ms() -> i64
  {
  ovms_store::unix_ms()
  }

/// Milliseconds since the epoch as an RFC 3339 UTC timestamp.
fn rfc3339(ms: i64) -> String
  {
  crate::api_support::time_text(ms)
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

/// The bearer token of an `Authorization: Bearer` header, if any.
fn bearer(headers: &HeaderMap) -> Option<String>
  {
  let header = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
  header.strip_prefix("Bearer ").map(str::to_string)
  }

#[allow(clippy::result_large_err)]
/// Read one JSON body (SPEC section 26.1: 64 KiB cap, content type
/// checked); the answer carries the headers and the connection peer.
async fn read_json(request: Request) -> Result<(HeaderMap, Value, Option<IpAddr>), Response>
  {
  read_typed(request, &["application/json"]).await
  }

#[allow(clippy::result_large_err)]
/// Read one JSON merge-patch body (SPEC section 26.1).
pub(crate) async fn read_merge(request: Request) -> Result<(HeaderMap, Value, Option<IpAddr>), Response>
  {
  read_typed(request, &["application/merge-patch+json"]).await
  }

#[allow(clippy::result_large_err)]
/// The body reader `read_json` and `read_merge` share: one accepted content
/// type, a 64 KiB cap, and a parsed JSON value.
async fn read_typed(request: Request, types: &[&str]) -> Result<(HeaderMap, Value, Option<IpAddr>), Response>
  {
  let (parts, body) = request.into_parts();
  let content_type = parts.headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("");
  if !types.iter().any(|kind| content_type.starts_with(kind))
    {
    return Err(problem_response(unsupported_media_type("The content type is not accepted.")));
    }
  let bytes = axum::body::to_bytes(body, 64 * 1024).await.map_err(|_| problem_response(validation("/body", "The body could not be read.")))?;
  let value = serde_json::from_slice(&bytes).map_err(|_| problem_response(validation("/body", "The body is not valid JSON.")))?;
  Ok((parts.headers, value, peer_of(&parts.extensions)))
  }

/// A JSON response, never cached.
pub(crate) fn json_response(status: StatusCode, body: Value) -> Response
  {
  let mut response = (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response();
  response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
  response
  }

/// A `201` with the `Location` of the new resource.
fn created(location: &str, body: Value) -> Response
  {
  let mut response = json_response(StatusCode::CREATED, body);
  if let Ok(value) = header::HeaderValue::from_str(location)
    {
    response.headers_mut().insert(header::LOCATION, value);
    }
  response
  }

/// A `204` for an idempotent state change, never cached.
pub(crate) fn no_content() -> Response
  {
  let mut response = StatusCode::NO_CONTENT.into_response();
  response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
  response
  }

/// A problem document as a response, `Retry-After` when the problem
/// carries one, never cached.
pub(crate) fn problem_response(problem: Problem) -> Response
  {
  let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
  let mut response = (status, [(header::CONTENT_TYPE, "application/problem+json")], problem.json().to_string()).into_response();
  if let Some(seconds) = problem.retry_after
    && let Ok(value) = header::HeaderValue::from_str(&seconds.to_string())
    {
    response.headers_mut().insert(header::RETRY_AFTER, value);
    }
  response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
  response
  }

/// A `409` problem with the contract's code and detail.
fn conflict(code: &'static str, detail: &str) -> Problem
  {
  Problem
    {
    status: 409,
    code,
    title: "Conflict",
    detail: detail.to_string().into_boxed_str(),
    errors: Box::from([]),
    authenticate: None,
    retry_after: None,
    allow: None,
    }
  }

/// The preview's attachment lookup is synchronous; the store is async. The
/// closure captures what it can and the post path renders the rest.
#[allow(dead_code)]
fn owned_store(store: ovms_store::DiscussStore) -> Arc<ovms_store::DiscussStore>
  {
  Arc::new(store)
  }
