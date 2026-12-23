// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Server-side rendering of the public forum pages (SPEC section 26.14).
//!
//! A GET of `/forum`, the two lists, a category or a thread answers the web
//! UI's index page with a title, a description, a canonical link, Open Graph
//! tags, the content as semantic HTML and the data the page would fetch as
//! one JSON script element. Every visitor gets the anonymous answer, even
//! with a session cookie. A hidden, deleted or unknown thread or category,
//! and a ticket id on a forum URL, get the plain index page with status 404
//! and a noindex meta. A store read that fails gets the plain index page
//! with status 503.
//!
//! The landing pages are served by `ovms-http`'s `site` feature (SPEC
//! §26.14, §15), not here: they go under `ui_path` from the live snapshot.
//! Every other path is not routed here, so it keeps the plain index page.

use std::collections::HashMap;

use axum::extract::
  {
  Path,
  Request,
  State,
  };
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::
  {
  json,
  Value,
  };

use ovms_http::
  {
  html_response,
  index_html,
  serve_ui,
  };
use ovms_store::ThreadKind;

use crate::api_forum::
  {
  categories_list_value,
  thread_get_value,
  threads_list_value,
  ForumDeps,
  ListQuery,
  };
use crate::markdown::render;
use crate::support::TicketMail;

/// The fixed description of the forum index and the two lists (SPEC section
/// 26.14: one fixed sentence each).
const FORUM_DESCRIPTION: &str = "The Open Vehicles forums: categories, the latest threads and the unanswered ones.";

/// The title suffix of every rendered forum page (SPEC section 26.14).
const TITLE_SUFFIX: &str = " – Open Vehicles";

/// The public forum pages (SPEC section 26.14). Merged onto the HTTP app
/// of a `forum` build; a default build never mounts it, so those paths
/// keep the plain index page. The landing pages are not routed here: they
/// live under `ui_path` like the web UI they belong to (SPEC §15), and the
/// HTTP crate's `site::landing` serves them from the live snapshot on the
/// request path — at `/app/aboutus` under a sub-path UI, never at the
/// absolute path.
pub fn router<M: TicketMail + 'static>(deps: ForumDeps<M>) -> Router
  {
  Router::new()
    .route("/forum", get(|state, request| forum_index::<M>(state, request)))
    .route("/forum/latest", get(|state, request| forum_list::<M>(state, request)))
    .route("/forum/unanswered", get(|state, request| forum_list::<M>(state, request)))
    .route("/forum/c/{slug}", get(|state, slug, request| forum_category::<M>(state, slug, request)))
    .nest("/forum/t", Router::new()
      .route("/{id}", get(forum_thread::<M>))
      .route("/{id}/{slug}", get(forum_thread_slugged::<M>)))
    .with_state(deps)
  }

/// `/forum`: the category tree and the latest threads below it (SPEC
/// section 26.3).
async fn forum_index<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let path = path_of(&request);
  let page = match page_of(request.uri().query())
    {
    Ok(page) => page,
    Err(_) => return noindex_page(&deps, StatusCode::BAD_REQUEST),
    };
  let categories = match categories_list_value(&deps, None).await
    {
    Ok(value) => value,
    Err(_) => return plain(&deps, request.uri().path(), StatusCode::SERVICE_UNAVAILABLE),
    };
  let mut threads_query = ListQuery::default();
  threads_query.view = Some("latest".to_string());
  threads_query.page = page;
  let threads = match threads_list_value(&deps, &threads_query, None).await
    {
    Ok(value) => value,
    Err(_) => return plain(&deps, request.uri().path(), StatusCode::SERVICE_UNAVAILABLE),
    };
  let page_n = threads.get("page").and_then(Value::as_i64).unwrap_or(1);
  if past_the_last(page_n, list_size(&threads), list_total(&threads))
    {
    return noindex_page(&deps, StatusCode::NOT_FOUND);
    }
  let canonical = canonical_of(&deps.discuss.public_url, "/forum", page_n);
  let body = format!("{}{}", categories_html(&categories), threads_html(&threads, "/forum", page_n));
  let ops = json!(
    {
    "forum.categories.list": {"params": {}, "result": categories},
    "forum.threads.list": {"params": list_params(&threads_query), "result": threads},
    });
  forum_page(&deps, &path, &Head { title: "Forums", description: FORUM_DESCRIPTION, canonical: &canonical, og_type: "website", feed: Some("/forum/rss.xml") }, &body, &ops)
  }

/// `/forum/latest` and `/forum/unanswered` (SPEC section 26.3).
async fn forum_list<M: TicketMail>(State(deps): State<ForumDeps<M>>, request: Request) -> Response
  {
  let path = path_of(&request);
  let page = match page_of(request.uri().query())
    {
    Ok(page) => page,
    Err(_) => return noindex_page(&deps, StatusCode::BAD_REQUEST),
    };
  let view = request.uri().path().rsplit('/').next().unwrap_or("latest");
  let mut list_query = ListQuery::default();
  list_query.view = Some(view.to_string());
  list_query.page = page;
  let threads = match threads_list_value(&deps, &list_query, None).await
    {
    Ok(value) => value,
    Err(_) => return plain(&deps, request.uri().path(), StatusCode::SERVICE_UNAVAILABLE),
    };
  let title = if view == "unanswered" { "Unanswered" } else { "Latest" };
  let page_n = threads.get("page").and_then(Value::as_i64).unwrap_or(1);
  if past_the_last(page_n, list_size(&threads), list_total(&threads))
    {
    return noindex_page(&deps, StatusCode::NOT_FOUND);
    }
  let route = format!("/forum/{view}");
  let canonical = canonical_of(&deps.discuss.public_url, &route, page_n);
  let body = format!("<h1>{}</h1>{}", text(title), threads_html(&threads, &route, page_n));
  let ops = json!({"forum.threads.list": {"params": list_params(&list_query), "result": threads}});
  forum_page(&deps, &path, &Head { title, description: FORUM_DESCRIPTION, canonical: &canonical, og_type: "website", feed: None }, &body, &ops)
  }

/// `/forum/c/{slug}`: the category, its sub-categories and its threads
/// (SPEC section 26.3). An unknown slug is the plain index page, 404.
async fn forum_category<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(slug): Path<String>, request: Request) -> Response
  {
  let path = path_of(&request);
  let page = match page_of(request.uri().query())
    {
    Ok(page) => page,
    Err(_) => return noindex_page(&deps, StatusCode::BAD_REQUEST),
    };
  let categories = match categories_list_value(&deps, None).await
    {
    Ok(value) => value,
    Err(_) => return plain(&deps, request.uri().path(), StatusCode::SERVICE_UNAVAILABLE),
    };
  let Some(category) = categories.get("items").and_then(Value::as_array).and_then(|items| items.iter().find(|item| item.get("slug").and_then(Value::as_str) == Some(slug.as_str())))
  else
    {
    return not_indexed(&deps, request.uri().path());
    };
  let mut list_query = ListQuery::default();
  list_query.category = Some(slug.clone());
  list_query.page = page;
  let threads = match threads_list_value(&deps, &list_query, None).await
    {
    Ok(value) => value,
    Err(_) => return plain(&deps, request.uri().path(), StatusCode::SERVICE_UNAVAILABLE),
    };
  let title = category.get("title").and_then(Value::as_str).unwrap_or(&slug);
  let description = plain_text(category.get("description").and_then(Value::as_str).unwrap_or(""));
  let page_n = threads.get("page").and_then(Value::as_i64).unwrap_or(1);
  if past_the_last(page_n, list_size(&threads), list_total(&threads))
    {
    return noindex_page(&deps, StatusCode::NOT_FOUND);
    }
  let route = format!("/forum/c/{slug}");
  let canonical = canonical_of(&deps.discuss.public_url, &route, page_n);
  let id = category.get("id").and_then(Value::as_i64).unwrap_or(0);
  let children = categories.get("items").and_then(Value::as_array).map(|items|
    {
    items.iter().filter(|item| item.get("parent_id").and_then(Value::as_i64) == Some(id)).fold(String::new(), |mut out, child|
      {
      let child_slug = child.get("slug").and_then(Value::as_str).unwrap_or("");
      let child_title = child.get("title").and_then(Value::as_str).unwrap_or("");
      out.push_str(&format!("<li><a href=\"/forum/c/{}\">{}</a></li>", attr(child_slug), text(child_title)));
      out
      })
    }).unwrap_or_default();
  let children = if children.is_empty() { String::new() } else { format!("<ul>{children}</ul>") };
  let body = format!("<h1>{}</h1>{}{}", text(title), children, threads_html(&threads, &route, page_n));
  let ops = json!(
    {
    "forum.categories.list": {"params": {}, "result": categories},
    "forum.threads.list": {"params": list_params(&list_query), "result": threads},
    });
  let feed = format!("/forum/c/{slug}/rss.xml");
  forum_page(&deps, &path, &Head { title, description: &description, canonical: &canonical, og_type: "website", feed: Some(&feed) }, &body, &ops)
  }

/// `/forum/t/{id}` and `/forum/t/{id}/{slug}` (SPEC section 26.3). The id
/// decides: a wrong slug is the same page, and the canonical link carries
/// the right slug. The id is read from the path, so one handler serves both
/// forms.
fn forum_thread_slugged<M: TicketMail + 'static>(State(deps): State<ForumDeps<M>>, request: Request) -> std::pin::Pin<Box<dyn std::future::Future<Output = axum::response::Response> + Send>>
  {
  forum_thread(State(deps), request)
  }

/// The axum handler form of the thread page: box the async body.
fn forum_thread<M: TicketMail + 'static>(State(deps): State<ForumDeps<M>>, request: Request) -> std::pin::Pin<Box<dyn std::future::Future<Output = axum::response::Response> + Send>>
  {
  Box::pin(async move { serve_thread(deps, request).await })
  }

/// The thread page body: parse the id and query, then render it or answer
/// the noindex/plain page the failure calls for.
async fn serve_thread<M: TicketMail>(deps: ForumDeps<M>, request: Request) -> axum::response::Response
  {
  let id = request.uri().path().trim_matches('/').split('/').next().unwrap_or("").to_string();
  let path = path_of(&request);
  let full = format!("/forum/t{path}");
  // SPEC §31 L1: a malformed `page` answers `400`, before any store read.
  let (page, post) = match page_post_of(request.uri().query())
    {
    Ok(parsed) => parsed,
    Err(_) => return noindex_page(&deps, StatusCode::BAD_REQUEST),
    };
  let mut query = ListQuery::default();
  query.page = page;
  query.post = post;
  thread_of(&deps, &id, &query, &full).await
  }

/// `page` of a list page's query (SPEC §31 L1): a whole number from 1, or
/// none. A malformed value — `0`, a negative number, text, junk — is `Err`
/// and answers `400`, not the store-failure answer.
fn page_of(query: Option<&str>) -> Result<Option<i64>, ()>
  {
  page_post_of(query).map(|(page, _)| page)
  }

/// `page` and `post` of a thread page's query (SPEC §26.14, §31 L1). A
/// malformed `page` is `Err` (`400`); a `post` that is not a number is
/// ignored, as a thread page always has.
fn page_post_of(query: Option<&str>) -> Result<(Option<i64>, Option<i64>), ()>
  {
  let mut page = None;
  let mut post = None;
  for pair in query.unwrap_or("").split('&')
    {
    let Some((name, value)) = pair.split_once('=')
    else
      {
      continue;
      };
    match name
      {
      "page" =>
        {
        let Ok(number) = value.parse::<i64>()
        else
          {
          return Err(());
          };
        if number < 1
          {
          return Err(());
          }
        page = Some(number);
        }
      "post" =>
        {
        if let Ok(number) = value.parse::<i64>()
          {
          post = Some(number);
          }
        }
      _ => {}
      }
    }
  Ok((page, post))
  }

/// A page past the last one (SPEC §31 L1): `page` above 1 with nothing on
/// it, measured against the total and the page size the list answered. The
/// arithmetic saturates, so a huge `page` cannot overflow into a small
/// offset.
fn past_the_last(page: i64, page_size: i64, total: i64) -> bool
  {
  page > 1 && (page - 1).saturating_mul(page_size.max(1)) >= total
  }

/// The `total` and `page_size` of a list answer, for `past_the_last`.
fn list_total(list: &Value) -> i64
  {
  list.get("total").and_then(Value::as_i64).unwrap_or(0)
  }

/// The `page_size` of a list answer, for `past_the_last`.
fn list_size(list: &Value) -> i64
  {
  list.get("page_size").and_then(Value::as_i64).unwrap_or(50)
  }

/// One forum thread page: the visibility, hidden and deleted rules decide
/// between the rendered page, the noindex page and the plain 503.
async fn thread_of<M: TicketMail>(deps: &ForumDeps<M>, id: &str, query: &ListQuery, path: &str) -> Response
  {
  let path = path.to_string();
  let Ok(thread_id) = id.parse::<i64>()
  else
    {
    return not_indexed(deps, &path);
    };
  // A ticket's id on a forum URL is not a forum thread (SPEC section 26.3).
  match deps.discuss.store.discuss().thread(thread_id).await
    {
    Ok(Some(thread)) if thread.kind != ThreadKind::Forum => return not_indexed(deps, &path),
    Ok(_) => {}
    Err(_) => return plain(deps, &path, StatusCode::SERVICE_UNAVAILABLE),
    }
  // SPEC section 26.14: a deleted thread is not shown. The store read is
  // the column migration 0016 adds; the thread object does not carry it.
  match deps.discuss.store.discuss().thread_deleted(thread_id).await
    {
    Ok(true) => return not_indexed(deps, &path),
    Ok(false) => {}
    Err(_) => return plain(deps, &path, StatusCode::SERVICE_UNAVAILABLE),
    }
  let thread = match thread_get_value(deps, thread_id, query, None).await
    {
    Ok(value) => value,
    Err(problem) if problem.status == 404 => return not_indexed(deps, &path),
    // A validation problem (`page` with `post`, a `post` outside the
    // thread) is a client error, not a store failure (SPEC §31 L1).
    Err(problem) if problem.status == 400 => return noindex_page(deps, StatusCode::BAD_REQUEST),
    Err(_) => return plain(deps, &path, StatusCode::SERVICE_UNAVAILABLE),
    };
  let title = thread.get("thread").and_then(|thread| thread.get("title")).and_then(Value::as_str).unwrap_or("");
  let slug = thread.get("thread").and_then(|thread| thread.get("slug")).and_then(Value::as_str).unwrap_or("");
  let page_n = thread.get("posts").and_then(|posts| posts.get("page")).and_then(Value::as_i64).unwrap_or(1);
  if past_the_last(page_n, list_size(thread.get("posts").unwrap_or(&Value::Null)), list_total(thread.get("posts").unwrap_or(&Value::Null)))
    {
    return noindex_page(deps, StatusCode::NOT_FOUND);
    }
  let route = format!("/forum/t/{thread_id}/{slug}");
  let canonical = canonical_of(&deps.discuss.public_url, &route, page_n);
  let description = first_post_text(&thread);
  let body = posts_html(&thread, &route, page_n);
  // The params the page sends: the path's thread id, then the query as on
  // the wire (`page` only above 1).
  let mut params = HashMap::new();
  params.insert("thread_id".to_string(), json!(thread_id));
  if let Some(page) = query.page.filter(|page| *page > 1)
    {
    params.insert("page".to_string(), json!(page));
    }
  if let Some(post) = query.post
    {
    params.insert("post".to_string(), json!(post));
    }
  let ops = json!({"forum.thread.get": {"params": params, "result": thread}});
  let feed = format!("/forum/t/{thread_id}/rss.xml");
  forum_page(deps, &path, &Head { title, description: &description, canonical: &canonical, og_type: "article", feed: Some(&feed) }, &body, &ops)
  }

/// One rendered forum page: the index page with the head, the content and
/// the embedded JSON (SPEC section 26.14).
/// The head fields of a rendered page.
struct Head<'a>
  {
  title: &'a str,
  description: &'a str,
  canonical: &'a str,
  og_type: &'a str,
  feed: Option<&'a str>,
  }

/// Render one forum page: head tags, the server-built body, and the JSON
/// the SPA hydrates from (SPEC section 26.14).
fn forum_page<M: TicketMail>(deps: &ForumDeps<M>, path: &str, head: &Head<'_>, body: &str, ops: &Value) -> Response
  {
  let description = head.description.chars().take(160).collect::<String>();
  let title = head.title;
  let canonical = head.canonical;
  let mut head_html = format!("{}{}", meta_title(&format!("{title}{TITLE_SUFFIX}")), meta_description(&description));
  if !canonical.is_empty()
    {
    head_html.push_str(&format!("<link rel=\"canonical\" href=\"{}\">", attr(canonical)));
    }
  head_html.push_str(&og("og:title", &format!("{title}{TITLE_SUFFIX}")));
  head_html.push_str(&og("og:description", &description));
  if !canonical.is_empty()
    {
    head_html.push_str(&og("og:url", canonical));
    }
  head_html.push_str(&og("og:type", head.og_type));
  if let Some(feed) = head.feed
    {
    let href = absolute(&deps.discuss.public_url, feed);
    head_html.push_str(&format!("<link rel=\"alternate\" type=\"application/rss+xml\" href=\"{}\">", attr(&href)));
    }
  let data = json!({"path": path, "ops": ops});
  let script = format!("<script type=\"application/json\" id=\"ovms-ssr\">{}</script>", script_json(&data));
  // SPEC §26.14: the notice is one line above the content, and only when it
  // has text. The text is escaped; it is not Markdown.
  let notice = (deps.notice)();
  let banner = if notice.is_empty()
    {
    String::new()
    }
  else
    {
    format!("<p class=\"forum-notice\">{}</p>", text(&notice))
    };
  let content = format!("<main class=\"mx-auto w-full max-w-6xl px-4 py-8\">{banner}{body}{script}</main>");
  page(deps, &head_html, &content, StatusCode::OK)
  }

/// The plain index page, for a path this module does not render and for a
/// store read that failed (SPEC section 26.14: status 503).
fn plain<M: TicketMail>(deps: &ForumDeps<M>, path: &str, status: StatusCode) -> Response
  {
  let mut response = serve_ui(path, &deps.discuss.ui_path);
  *response.status_mut() = status;
  response
  }

/// The plain index page with a status and a noindex meta (SPEC §26.14,
/// §31 L1): an unknown, hidden or deleted thread or category, a ticket id,
/// and a malformed or past-the-last `page`.
fn noindex_page<M: TicketMail>(deps: &ForumDeps<M>, status: StatusCode) -> Response
  {
  page(deps, "<meta name=\"robots\" content=\"noindex\">", "", status)
  }

/// The plain index page with status `404` and a noindex meta.
fn not_indexed<M: TicketMail>(deps: &ForumDeps<M>, _path: &str) -> Response
  {
  noindex_page(deps, StatusCode::NOT_FOUND)
  }

/// The index page with `head` inserted into `<head>` and `content` inserted
/// into the root element (SPEC section 26.14).
fn page<M: TicketMail>(deps: &ForumDeps<M>, head: &str, content: &str, status: StatusCode) -> Response
  {
  let Some(html) = index_html(&deps.discuss.ui_path)
  else
    {
    return plain(deps, "/", status);
    };
  let html = insert_head(&html, head);
  let html = insert_root(&html, content);
  html_response(status, html)
  }

/// Put the page's head tags before `</head>`; no head, no change.
fn insert_head(html: &str, head: &str) -> String
  {
  if head.is_empty()
    {
    return html.to_string();
    }
  // A rendered page brings its own title: drop the index page's generic
  // one, so the page has exactly one `<title>` (SPEC section 26.14).
  let stripped;
  let html = if head.contains("<title>")
    {
    stripped = drop_title(html);
    stripped.as_str()
    }
  else
    {
    html
    };
  if let Some(at) = html.find("</head>")
    {
    let mut out = String::with_capacity(html.len() + head.len());
    out.push_str(&html[..at]);
    out.push_str(head);
    out.push_str(&html[at..]);
    return out;
    }
  format!("{head}{html}")
  }

/// The index page without its first `<title>…</title>` inside `<head>`.
fn drop_title(html: &str) -> String
  {
  let head_end = html.find("</head>").unwrap_or(html.len());
  match (html[..head_end].find("<title>"), html[..head_end].find("</title>"))
    {
    (Some(start), Some(end)) if end > start => format!("{}{}", &html[..start], &html[end + "</title>".len()..]),
    _ => html.to_string(),
    }
  }

/// The content goes inside the root element (`<div id="root">`, the one the
/// SPA mounts on), so the SPA's render replaces it.
fn insert_root(html: &str, content: &str) -> String
  {
  if content.is_empty()
    {
    return html.to_string();
    }
  let Some(start) = html.find("id=\"root\"")
  else
    {
    return format!("{html}{content}");
    };
  let Some(open) = html[start..].find('>')
  else
    {
    return format!("{html}{content}");
    };
  let at = start + open + 1;
  let mut out = String::with_capacity(html.len() + content.len());
  out.push_str(&html[..at]);
  out.push_str(content);
  out.push_str(&html[at..]);
  out
  }

/// The `<title>` element of a page's head.
fn meta_title(title: &str) -> String
  {
  format!("<title>{}</title>", text(title))
  }

/// The `<meta name="description">` of a page's head.
fn meta_description(description: &str) -> String
  {
  format!("<meta name=\"description\" content=\"{}\">", attr(description))
  }

/// One Open Graph `<meta property>` tag.
fn og(property: &str, value: &str) -> String
  {
  format!("<meta property=\"{property}\" content=\"{}\">", attr(value))
  }

/// `public_url` plus the canonical path, with `?page=n` above page 1 (SPEC
/// section 26.14). Empty without a `public_url`, so the link is omitted.
fn canonical_of(public_url: &str, route: &str, page: i64) -> String
  {
  if public_url.is_empty()
    {
    return String::new();
    }
  let mut url = absolute(public_url, route);
  if page > 1
    {
    url.push_str(&format!("?page={page}"));
    }
  url
  }

/// `public_url` plus a site-relative route; the route alone without a
/// `public_url` (the link is then omitted by the callers).
fn absolute(public_url: &str, route: &str) -> String
  {
  if public_url.is_empty()
    {
    return route.to_string();
    }
  format!("{}{route}", public_url.trim_end_matches('/'))
  }

/// The request path and query, as the embedded `path` (SPEC section 26.14).
fn path_of(request: &Request) -> String
  {
  request.uri().path_and_query().map(|value| value.as_str().to_string()).unwrap_or_else(|| request.uri().path().to_string())
  }

/// The params the page sends to `forum.threads.list` (SPEC section 26.14:
/// exactly what the page sends).
fn list_params(query: &ListQuery) -> Value
  {
  let mut params = json!({});
  // The page leaves the default view out of its query, so the block does too.
  if let Some(view) = query.view.as_deref().filter(|view| *view != "latest")
    {
    params["view"] = json!(view);
    }
  if let Some(category) = &query.category
    {
    params["category"] = json!(category);
    }
  if let Some(page) = query.page.filter(|page| *page > 1)
    {
    params["page"] = json!(page);
    }
  params
  }

/// The category tree as a list of links (SPEC section 26.14).
fn categories_html(categories: &Value) -> String
  {
  let Some(items) = categories.get("items").and_then(Value::as_array)
  else
    {
    return String::new();
    };
  let mut out = String::from("<h1>Forums</h1><ul>");
  for item in items
    {
    let slug = item.get("slug").and_then(Value::as_str).unwrap_or("");
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let description = item.get("description").and_then(Value::as_str).unwrap_or("");
    out.push_str(&format!("<li><a href=\"/forum/c/{}\">{}</a>", attr(slug), text(title)));
    if !description.is_empty()
      {
      out.push_str(&format!("<p>{}</p>", text(description)));
      }
    out.push_str("</li>");
    }
  out.push_str("</ul>");
  out
  }

/// A thread list as a list of links with the author and the time (SPEC
/// section 26.14), and the pagination links.
fn threads_html(threads: &Value, route: &str, page: i64) -> String
  {
  let Some(items) = threads.get("items").and_then(Value::as_array)
  else
    {
    return String::new();
    };
  let mut out = String::from("<ul>");
  for item in items
    {
    let id = item.get("id").and_then(Value::as_i64).unwrap_or(0);
    let slug = item.get("slug").and_then(Value::as_str).unwrap_or("");
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let author = item.get("author_name").and_then(Value::as_str).unwrap_or("");
    let at = item.get("last_post_at").and_then(Value::as_str).unwrap_or("");
    out.push_str(&format!("<li><a href=\"/forum/t/{id}/{}\">{}</a> <span>{}</span> <time datetime=\"{}\">{}</time></li>", attr(slug), text(title), text(author), attr(at), text(at)));
    }
  out.push_str("</ul>");
  let total = threads.get("total").and_then(Value::as_i64).unwrap_or(0);
  let page_size = threads.get("page_size").and_then(Value::as_i64).unwrap_or(50);
  out.push_str(&pager(route, page, page_size, total));
  out
  }

/// The posts of a thread as articles (SPEC section 26.14): the author, the
/// time and the server-rendered post HTML.
fn posts_html(thread: &Value, route: &str, page: i64) -> String
  {
  let title = thread.get("thread").and_then(|thread| thread.get("title")).and_then(Value::as_str).unwrap_or("");
  let mut out = format!("<h1>{}</h1>", text(title));
  let Some(items) = thread.get("posts").and_then(|posts| posts.get("items")).and_then(Value::as_array)
  else
    {
    return out;
    };
  for item in items
    {
    let author = item.get("author_name").and_then(Value::as_str).unwrap_or("");
    let at = item.get("created_at").and_then(Value::as_str).unwrap_or("");
    let html = item.get("html").and_then(Value::as_str).unwrap_or("");
    out.push_str(&format!("<article><header><span>{}</span> <time datetime=\"{}\">{}</time></header><div data-post-html>{}</div></article>", text(author), attr(at), text(at), html));
    }
  let total = thread.get("posts").and_then(|posts| posts.get("total")).and_then(Value::as_i64).unwrap_or(0);
  let page_size = thread.get("posts").and_then(|posts| posts.get("page_size")).and_then(Value::as_i64).unwrap_or(25);
  out.push_str(&pager(route, page, page_size, total));
  out
  }

/// `<a rel="next">` and `<a rel="prev">` (SPEC section 26.14). Page 1 has no
/// query; a page above 1 carries `?page=n`.
fn pager(route: &str, page: i64, page_size: i64, total: i64) -> String
  {
  let mut out = String::new();
  if page > 1
    {
    out.push_str(&format!("<a rel=\"prev\" href=\"{}\">Previous</a>", attr(&page_href(route, page - 1))));
    }
  let pages = total.div_euclid(page_size.max(1)) + i64::from(total.rem_euclid(page_size.max(1)) != 0);
  if page < pages
    {
    out.push_str(&format!("<a rel=\"next\" href=\"{}\">Next</a>", attr(&page_href(route, page + 1))));
    }
  out
  }

/// A page's link: the route on page 1, `?page=n` above it.
fn page_href(route: &str, page: i64) -> String
  {
  if page <= 1
    {
    route.to_string()
    }
  else
    {
    format!("{route}?page={page}")
    }
  }

/// The first 160 characters of the first post's text: the plain text of its
/// rendered HTML, spaces collapsed (SPEC section 26.14).
fn first_post_text(thread: &Value) -> String
  {
  let html = thread.get("posts").and_then(|posts| posts.get("items")).and_then(Value::as_array)
    .and_then(|items| items.first()).and_then(|post| post.get("html")).and_then(Value::as_str).unwrap_or("");
  plain_text(html)
  }

/// HTML to plain text: tags dropped, entities decoded, spaces collapsed.
fn plain_text(html: &str) -> String
  {
  let mut out = String::new();
  let mut tag = false;
  let mut entity = String::new();
  let mut in_entity = false;
  for ch in html.chars()
    {
    if tag
      {
      if ch == '>'
        {
        tag = false;
        }
      continue;
      }
    if in_entity
      {
      if ch == ';'
        {
        out.push(entity_char(&entity));
        entity.clear();
        in_entity = false;
        }
      else if entity.len() > 8
        {
        out.push('&');
        out.push_str(&entity);
        out.push(ch);
        entity.clear();
        in_entity = false;
        }
      else
        {
        entity.push(ch);
        }
      continue;
      }
    match ch
      {
      '<' => tag = true,
      '&' => in_entity = true,
      ch if ch.is_whitespace() => out.push(' '),
      ch => out.push(ch),
      }
    }
  let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
  collapsed.chars().take(160).collect()
  }

/// The character of a named HTML entity the description renderer meets;
/// unknown or partial entities become a space.
fn entity_char(entity: &str) -> char
  {
  match entity
    {
    "amp" => '&',
    "lt" => '<',
    "gt" => '>',
    "quot" => '"',
    "nbsp" => ' ',
    _ => ' ',
    }
  }

/// HTML-escape text content.
fn text(value: &str) -> String
  {
  value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
  }

/// HTML-escape an attribute value.
fn attr(value: &str) -> String
  {
  text(value).replace('"', "&quot;")
  }

/// JSON for a script element (SPEC section 26.14): `<`, `>`, `&`, U+2028
/// and U+2029 are written as their `\u` escapes, so the element cannot be
/// closed early and the JSON cannot carry a line separator.
fn script_json(value: &Value) -> String
  {
  let raw = value.to_string();
  let mut out = String::with_capacity(raw.len());
  for ch in raw.chars()
    {
    match ch
      {
      '<' => out.push_str("\\u003c"),
      '>' => out.push_str("\\u003e"),
      '&' => out.push_str("\\u0026"),
      '\u{2028}' => out.push_str("\\u2028"),
      '\u{2029}' => out.push_str("\\u2029"),
      ch => out.push(ch),
      }
    }
  out
  }

/// The rendered HTML of a post, used when the description wants the plain
/// text of the rendered HTML rather than the source. Kept so the renderer
/// the operations use is the one the page uses.
#[allow(dead_code)]
fn rendered(markdown: &str) -> String
  {
  render(markdown, &|_| None)
  }
