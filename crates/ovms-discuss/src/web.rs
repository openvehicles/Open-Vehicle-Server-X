// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The discussion routes (SPEC sections 26.3, 26.10): the shared Markdown
//! preview and the embedded assets. The support pages and the attachment
//! routes moved to the v2 operations in `api_support`.
//!
//! Mounted by the server when the `support` or `forum` feature is built.
//! The routes share the core pool through [`DiscussDeps`]; mail is a
//! [`TicketMail`] the server supplies, defaulting to no mail.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::
  {
  DefaultBodyLimit,
  Path,
  Request,
  State,
  };
use axum::http::
  {
  header,
  HeaderMap,
  HeaderValue,
  StatusCode,
  Uri,
  };
use axum::response::
  {
  IntoResponse,
  Response,
  };
use axum::routing::get;
use axum::Router;

use ovms_auth::COOKIE;
use ovms_store::
  {
  Attachment,
  ThreadKind,
  };

use crate::assets;
use crate::page::
  {
  cache_control,
  sign_in_url,
  Page,
  };
use crate::support::
  {
  self,
  Actor,
  NoMail,
  TicketGrants,
  TicketLimits,
  TicketMail,
  };

/// What the routes read. The server fills one of these from its config and
/// shares it with both listeners.
pub struct DiscussDeps<M: TicketMail = NoMail>
  {
  pub store: ovms_store::CoreStore,
  pub auth: ovms_auth::Auth,
  pub kernel: ovms_core::Core,
  /// `<server.data_dir>`, where uploads are stored (SPEC section 26.8).
  pub data_dir: PathBuf,
  /// `[http] public_url`, for the Origin rule (SPEC section 9.2).
  pub public_url: String,
  /// `[http] ui_path`, for the sign-in link (SPEC section 26.3).
  pub ui_path: String,
  /// Whether this listener's socket is TLS. The Origin check reads it
  /// (SPEC §9.2): a request that arrived on the TLS listener has scheme
  /// `https`, whatever `public_url` says.
  pub tls: bool,
  /// `[server] trusted_proxies`, so `X-Forwarded-Proto` counts only from a
  /// peer in the list (SPEC §9.2/§14).
  pub trusted: Vec<ovms_core::Cidr>,
  pub limits: DiscussLimits,
  pub mail: Arc<M>,
  /// The grant panel (SPEC section 26.5). The server fills this with the
  /// existing grant code; the routes never see the grant rules. `None` in a
  /// test that does not exercise grants.
  pub grants: Option<Arc<dyn TicketGrants>>,
  /// The 32-byte key that signs the unsubscribe tokens (SPEC section 26.6).
  /// `None` until the server derives it from `[auth] data_key_file`.
  pub unsubscribe_key: Option<[u8; 32]>,
  /// How long a ticket waits for the module summary, in seconds (SPEC
  /// §26.13, `support.module_summary_timeout_s`). Read on each request, so a
  /// reload changes it.
  pub summary_timeout_s: Arc<dyn Fn() -> u64 + Send + Sync>,
  /// `[limits] edit_window_hours` (SPEC §26.14). Read on each request, so a
  /// reload changes it. `0` is no limit.
  pub edit_window_hours: Arc<dyn Fn() -> u64 + Send + Sync>,
  // stage 7 x4b (N10): `[forum] revisions_per_post`, read on each request,
  // so a reload changes it; a value below 2 is raised to 2 at use.
  pub revisions_per_post: Arc<dyn Fn() -> u64 + Send + Sync>,
  }

impl<M: TicketMail> Clone for DiscussDeps<M>
  {
  /// A cheap clone: the stores and closures are shared handles.
  fn clone(&self) -> Self
    {
    Self
      {
      store: self.store.clone(),
      auth: self.auth.clone(),
      kernel: self.kernel.clone(),
      data_dir: self.data_dir.clone(),
      public_url: self.public_url.clone(),
      ui_path: self.ui_path.clone(),
      tls: self.tls,
      trusted: self.trusted.clone(),
      limits: self.limits,
      mail: self.mail.clone(),
      grants: self.grants.clone(),
      unsubscribe_key: self.unsubscribe_key,
      summary_timeout_s: self.summary_timeout_s.clone(),
      edit_window_hours: self.edit_window_hours.clone(),
      revisions_per_post: self.revisions_per_post.clone(),
      }
    }
  }

/// The limits the routes enforce (SPEC section 26.9).
#[derive(Debug, Clone, Copy)]
pub struct DiscussLimits
  {
  pub tickets: TicketLimits,
  /// `uploads_per_hour`, default 30.
  pub uploads_per_hour: u64,
  /// `attachment_max_bytes`, default 10 MiB. The body cap of `POST /files`.
  pub attachment_max_bytes: u64,
  /// `attachment_quota_bytes`, default 200 MiB.
  pub attachment_quota_bytes: u64,
  /// SPEC §26.8, §30 D31 (stage 7 round x7b): uploads that run at once on
  /// the server; one more answers 503. Read at startup (SPEC §14).
  pub uploads_concurrent: u64,
  // stage 7 x4b (N11): `new_account_hours`, default 24. A post edit of a
  // young account keeps the link and attachment ban of a create.
  pub new_account_hours: u64,
  }

impl Default for DiscussLimits
  {
  /// The SPEC §26.9 defaults.
  fn default() -> Self
    {
    Self
      {
      tickets: TicketLimits::default(),
      uploads_per_hour: 30,
      attachment_max_bytes: 10 * 1024 * 1024,
      attachment_quota_bytes: 200 * 1024 * 1024,
      uploads_concurrent: 4,
      new_account_hours: 24,
      }
    }
  }


/// The routes of a `support` build (SPEC section 26.5, 26.8).
pub fn support_router<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  nest_discuss(deps, true)
  }

/// The routes of a `forum`-only build: the unsubscribe link, the spammer
/// page and the embedded assets. The forum itself is the web app, so no
/// route claims `/forum` (SPEC section 15.1, 26.3).
pub fn forum_router<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  nest_discuss(deps, false)
  }

/// The discussion routes, nested under each prefix they use so a path
/// outside them falls through to the HTTP app, which serves the web UI
/// (SPEC section 26.1). A flat route whose path starts with `/{` makes the
/// whole router match every path, and a merged router wins over the app's
/// fallback. The routes are relative to the prefix the nest strips.
fn nest_discuss<M: TicketMail + 'static>(deps: DiscussDeps<M>, _support: bool) -> Router
  {
  Router::new()
    .nest("/discuss", discuss_routes(deps))
  }

/// The routes both feature builds share: the unsubscribe pages and the
/// embedded assets, under the `/discuss` nest.
fn discuss_routes<M: TicketMail + 'static>(deps: DiscussDeps<M>) -> Router
  {
  Router::new()
    .route("/unsubscribe", get(unsubscribe_get::<M>).post(unsubscribe_post::<M>))
    // F10 (SPEC §30, ROLE-11): the legacy HTML routes
    // `/discuss/u/{username}/spammer` are gone; only the JSON operation
    // `forum.user.spam` stays. The paths answer the normal not-found.
    .route("/assets/{*name}", get(asset_get))
    .layer(DefaultBodyLimit::disable())
    .with_state(deps)
  }

/// `GET /discuss/unsubscribe`: the confirm page (SPEC section 26.6).
async fn unsubscribe_get<M: TicketMail>(State(deps): State<DiscussDeps<M>>, headers: HeaderMap, uri: Uri) -> Response
  {
  let token = query_token(&uri);
  // SPEC §26.14: the page names what the link stops. The title comes from
  // the store and is escaped; an unknown token keeps the generic line.
  let named = match &token
    {
    Some(token) => unsubscribe_line(&deps, token).await,
    None => None,
    };
  let body = match token
    {
    Some(token) =>
      {
      let line = named.unwrap_or_else(|| "Stop the mail this link was sent with.".to_string());
      format!(
        "<section class=\"unsubscribe\"><h1>Unsubscribe</h1><p>{}</p>\
         <form method=\"post\" action=\"/discuss/unsubscribe\"><input type=\"hidden\" name=\"t\" value=\"{}\"><button type=\"submit\">Unsubscribe</button></form></section>",
        escape(&line), escape(&token))
      }
    None => "<section class=\"unsubscribe\"><h1>Unsubscribe</h1><p>This link is not valid.</p></section>".to_string(),
    };
  page_response(&deps, &headers, &uri, "Unsubscribe", &body, true, None)
  }

/// The `t=` value of a query string, percent-decoded. The confirm page
/// reads it from the link in the mail, and the one-click `POST` of a mail
/// client carries the same token in the query (SPEC §26.6, §31 N5).
fn query_token(uri: &Uri) -> Option<String>
  {
  uri.query().and_then(|query| query.split('&').find_map(|pair|
    {
    let (name, value) = pair.split_once('=')?;
    (name == "t").then(|| percent_decode(value))
    }))
  }

/// The line the confirm page shows: the thread title, or "new topics in
/// <category title>" (SPEC §26.14). `None` when the token cannot be read,
/// so the page keeps its generic line.
async fn unsubscribe_line<M: TicketMail>(deps: &DiscussDeps<M>, token: &str) -> Option<String>
  {
  let key = deps.unsubscribe_key?;
  let store = deps.store.discuss();
  let (_user, target, name) = crate::unsubscribe::describe(&store, &key, token).await.ok()?;
  match target
    {
    crate::unsubscribe::Target::Thread(id) => store.thread(id).await.ok().flatten().map(|thread| thread.title),
    crate::unsubscribe::Target::Category(_) => name.map(|title| format!("new topics in {title}")),
    // §31 L10: the digest's token turns category mail off; the page says
    // what that stops.
    crate::unsubscribe::Target::Settings => Some("new topics in the categories you follow".to_string()),
    }
  }

/// `POST /discuss/unsubscribe`: one click, no sign-in (RFC 8058, SPEC
/// section 26.6). A mail client's one-click POST carries the token in the
/// query string and only `List-Unsubscribe=One-Click` in the body, so the
/// token comes from the query when the body has none (SPEC §26.6, §31 N5).
async fn unsubscribe_post<M: TicketMail>(State(deps): State<DiscussDeps<M>>, request: Request) -> Response
  {
  let (parts, bytes) = read_body(request, 64 * 1024).await;
  let bytes = match bytes { Ok(bytes) => bytes, Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response() };
  let fields = form_of(content_type(&parts.headers), &bytes).fields;
  let token = match fields.get("t")
    {
    Some(token) if !token.is_empty() => token.clone(),
    _ => query_token(&parts.uri).unwrap_or_default(),
    };
  if token.is_empty()
    {
    return not_found();
    }
  let store = deps.store.discuss();
  let Some(key) = deps.unsubscribe_key
  else
    {
    return not_found();
    };
  match crate::unsubscribe::unsubscribe_one_click(&store, &key, &token).await
    {
    Ok(_) => page_response(&deps, &parts.headers, &parts.uri, "Unsubscribed",
      "<section class=\"unsubscribe\"><h1>Unsubscribed</h1><p>You will not get that mail again.</p></section>", false, None),
    Err(_) => not_found(),
    }
  }

/// `GET /discuss/assets/{name}`: one embedded asset, cache-busted by the
/// versioned URL [`crate::assets::asset_url`] hands the pages.
async fn asset_get(Path(name): Path<String>) -> Response
  {
  let Some((bytes, content_type)) = assets::asset(&name)
  else
    {
    return not_found();
    };
  (StatusCode::OK,
    [(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")],
    bytes).into_response()
  }

/// Render one page through the askama layout with its cache and noindex
/// headers (SPEC section 26.3).
fn page_response<M: TicketMail>(deps: &DiscussDeps<M>, headers: &HeaderMap, uri: &Uri, title: &str, body: &str, noindex: bool, signed_in: Option<crate::page::UserBadge>) -> Response
  {
  let path = uri.path_and_query().map(|value| value.as_str()).unwrap_or("/");
  let page = Page
    {
    title: title.to_string(),
    description: page_description(title),
    canonical: None,
    noindex,
    signed_in,
    sign_in_url: sign_in_url(&deps.ui_path, path),
    home_url: "/".to_string(),
    forum_url: None,
    support_url: Some("/support".to_string()),
    my_ovms_url: deps.ui_path.clone(),
    body_html: body.to_string(),
    list_html: Some("<!--list-->".to_string()),
    };
  let html = page.render().unwrap_or_default();
  let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
  // The unsubscribe page carries a token in the query (SPEC section 26.6,
  // review sec5 L11): it is never cached, never indexed and never named in
  // a Referer. The other discussion pages keep the signed-in cache rule.
  if noindex
    {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex"));
    response.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    }
  else
    {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control(cookie_of(headers).is_some())));
    }
  response
  }

/// The meta description of a discussion page.
fn page_description(title: &str) -> String
  {
  format!("{title} — openvehicles support and discussion.")
  }

// F10 (SPEC §30, ROLE-11): the legacy `/discuss/u/{username}/spammer`
// routes (GET and POST) and their helpers — the confirm form, the posted
// confirm, the target lookup, the refusal page and the redirect — are
// removed. The JSON operation `forum.user.spam` (SPEC §26.7) is the only
// way to delete an account as a spammer.

/// The not-found answer of the discussion routes, never cached.
fn not_found() -> Response
  {
  (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "private, no-store")], "Not found").into_response()
  }

// F10: the Origin helpers the spammer POST used went with it; the ticket
// and file routes keep their own (`api_support::origin_checked`), which
// uses [`request_scheme_of`].

/// The scheme this request arrived with, for the Origin rule (SPEC section
/// 9.2): the TLS listener, or `X-Forwarded-Proto: https` from a trusted
/// proxy. Not [`ovms_http::RequestSecure`]: that verdict also counts an
/// https `public_url` (for the cookie `Secure` flag), and would turn a plain
/// http request's own origin into https, refusing its matching Origin.
pub(crate) fn request_scheme_of<M: TicketMail>(deps: &DiscussDeps<M>, parts: &axum::http::request::Parts) -> &'static str
  {
  let peer = parts
    .extensions
    .get::<std::sync::Arc<ovms_http::ConnParts>>()
    .map(|conn| conn.peer.ip())
    .or_else(|| parts.extensions.get::<ovms_http::ConnParts>().map(|conn| conn.peer.ip()));
  ovms_http::request_scheme(deps.tls, peer, &deps.trusted, &parts.headers)
  }

// F10: the spammer pages were the only users of the session-actor helper
// here; `api_support` builds its own.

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


/// Whether the actor may see an attachment row (SPEC sections 26.5, 26.8,
/// 26.14): its uploader, the readers of its thread, with the hidden and
/// deleted rules of the thread and post applied.
pub(crate) async fn attachment_visible(store: &ovms_store::DiscussStore, actor: Option<&Actor>, row: &Attachment) -> bool
  {
  let Some(thread_id) = row.thread_id
  else
    {
    return actor.is_some_and(|actor| row.uploader_id == Some(actor.user_id));
    };
  let Some(thread) = store.thread(thread_id).await.ok().flatten()
  else
    {
    return false;
    };
  if thread.kind == ThreadKind::Ticket
    {
    // N7 (SPEC §26.8, §31): a ticket attachment is visible to its opener
    // and to support and admins (SPEC §26.5). An attachment of a deleted
    // ticket post, or of a deleted ticket, is visible only to support
    // engineers and admins — never to the opener. A hidden post's
    // attachment follows the post (SPEC §26.14).
    let Some(actor) = actor
    else
      {
      return false;
      };
    if !support::can_see(Some(actor), &thread)
      {
      return false;
      }
    if actor.sees_queue()
      {
      return true;
      }
    if thread.deleted_at.is_some()
      {
      return false;
      }
    if let Some(post_id) = row.post_id
      && let Ok(Some(post)) = store.post(post_id).await
      && (post.hidden || post.deleted_at.is_some())
      {
      return false;
      }
    return true;
    }
  // A hidden thread or post is shown to nobody but moderators and admins
  // (SPEC section 26.3). The attachment of a hidden post follows the post:
  // the public gets 404, and a moderator still sees it (review sec5 L8).
  if thread.hidden
    {
    return actor.is_some_and(|actor| actor.is_moderator || actor.is_admin);
    }
  // SPEC §26.14: an attachment of a deleted post or a deleted thread answers
  // 404 to everyone except moderators and admins.
  if thread.deleted_at.is_some()
    {
    return actor.is_some_and(|actor| actor.is_moderator || actor.is_admin);
    }
  if let Some(post_id) = row.post_id
    && let Ok(Some(post)) = store.post(post_id).await
    && (post.hidden || post.deleted_at.is_some())
    {
    return actor.is_some_and(|actor| actor.is_moderator || actor.is_admin);
    }
  true
  }


/// Read the request body up to `cap` bytes, from the HTTP middleware's
/// buffer when it is there, from the stream otherwise.
async fn read_body(request: Request, cap: u64) -> (axum::http::request::Parts, Result<Vec<u8>, ()>)
  {
  let (parts, body) = request.into_parts();
  let limit = usize::try_from(cap).unwrap_or(usize::MAX);
  // The HTTP body middleware buffers the body, stashes the bytes in the
  // request extensions and hands the handler an already-read stream. A
  // discussion route reads those bytes; a route reached without the
  // middleware falls back to the stream.
  if let Some(raw) = parts.extensions.get::<ovms_http::RawBody>()
    {
    let bytes = raw.0.clone();
    return (parts, if bytes.len() > limit { Err(()) } else { Ok(bytes) });
    }
  let read = axum::body::to_bytes(body, limit).await;
  (parts, read.map(|bytes| bytes.to_vec()).map_err(|_| ()))
  }

/// The `Content-Type` header, or empty when there is none.
fn content_type(headers: &HeaderMap) -> &str
  {
  headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("")
  }

/// One parsed body: the text fields.
struct Form
  {
  fields: HashMap<String, String>,
  }

/// The text fields and the file parts of a body. Multipart goes through
/// `multer` (the crate axum's `Multipart` uses); urlencoded goes through
/// `serde_urlencoded`. Both read the already-buffered bytes.
fn form_of(content_type: &str, bytes: &[u8]) -> Form
  {
  if let Ok(boundary) = multer::parse_boundary(content_type)
    {
    return multipart_of(boundary, bytes);
    }
  let fields = serde_urlencoded::from_bytes::<HashMap<String, String>>(bytes).unwrap_or_default();
  Form { fields }
  }

/// The multipart parts, parsed by `multer` from the already-read bytes.
fn multipart_of(boundary: String, bytes: &[u8]) -> Form
  {
  let mut fields = HashMap::new();
  let mut parser = multer::Multipart::new(crate::api_support::futures_bytes(bytes.to_vec().into()), boundary);
  // The bytes are already buffered, so the parser never waits on I/O: a
  // hand-rolled waker drives it without blocking the runtime.
  loop
    {
    let field = match futures_drive(parser.next_field())
      {
      Ok(Some(field)) => field,
      _ => break,
      };
    let name = field.name().unwrap_or("").to_string();
    let file_name = field.file_name().map(str::to_string);
    let data = futures_drive(field.bytes()).unwrap_or_default();
    if file_name.is_none()
      {
      fields.insert(name, String::from_utf8_lossy(&data).into_owned());
      }
    }
  Form { fields }
  }


/// Percent-decode one query value. `serde_urlencoded` does the same for a
/// form body; a query string is one field, so this is the small case.
fn percent_decode(value: &str) -> String
  {
  let bytes = value.replace('+', " ");
  serde_urlencoded::from_bytes::<HashMap<String, String>>(format!("v={bytes}").as_bytes())
    .ok()
    .and_then(|map| map.get("v").cloned())
    .unwrap_or(bytes)
  }

/// Drive one future to completion without a runtime. The future's only
/// input is the already-buffered bytes, so it is always ready.
pub(crate) fn futures_drive<T>(future: impl std::future::Future<Output = T>) -> T
  {
  use std::task::
    {
    Context,
    Poll,
    RawWaker,
    RawWakerVTable,
    Waker,
    };
  /// The waker's no-op: the future is always ready.
  fn noop(_: *const ()) {}
  /// The waker's clone: another handle to nothing.
  fn clone(data: *const ()) -> RawWaker
    {
    RawWaker::new(data, &VTABLE)
    }
  static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
  let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
  let mut future = std::pin::pin!(future);
  match future.as_mut().poll(&mut Context::from_waker(&waker))
    {
    Poll::Ready(value) => value,
    // The bytes are already in hand, so a pending poll is a broken body.
    Poll::Pending => panic!("a buffered body must not wait"),
    }
  }

/// HTML-escape the five characters that matter in a text node or an
/// attribute value.
fn escape(value: &str) -> String
  {
  let mut out = String::with_capacity(value.len());
  for ch in value.chars()
    {
    match ch
      {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      other => out.push(other),
      }
    }
  out
  }

