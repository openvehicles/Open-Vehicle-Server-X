// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The three RSS 2.0 feeds (SPEC §26.14): the newest threads of the site
//! and of one category, and the newest posts of one thread. Server routes,
//! not React pages: they take no credential, ignore `Authorization` and
//! the session cookie, and answer `GET` and `HEAD` only. Absolute URLs use
//! the live `[http] public_url`; without it the routes answer `404`. Each
//! document is cached in memory for 5 minutes, per URL, in the one cache
//! of [`ovms_http::site`]; a `404` is never cached.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::
  {
  Path,
  State,
  };
use axum::http::
  {
  header,
  HeaderValue,
  StatusCode,
  };
use axum::response::
  {
  IntoResponse,
  Response,
  };
use axum::routing::get;
use axum::Router;

use ovms_http::
  {
  not_found,
  unavailable,
  Problem,
  };
use ovms_store::
  {
  CoreStore,
  Thread,
  };

use crate::markdown::render;

/// The newest 50 items of every feed (SPEC §26.14).
const FEED_ITEMS: i64 = 50;

/// What the feed routes read: the discussion store and `[http] public_url`,
/// read on each request so a reload applies (SPEC §26.14).
#[derive(Clone)]
pub struct FeedDeps
  {
  pub store: CoreStore,
  pub public_url: Arc<dyn Fn() -> String + Send + Sync>,
  }

/// The feed routes, merged beside the forum API when the `forum` feature
/// is built (SPEC §26.14). A build without it never mounts them.
pub fn router(deps: FeedDeps) -> Router
  {
  Router::new()
    .route("/forum/rss.xml", get(site_feed))
    .route("/forum/c/{slug}/rss.xml", get(category_feed))
    .route("/forum/t/{id}/rss.xml", get(thread_feed))
    .with_state(deps)
  }

/// `forum.feed.site`: the newest 50 visible threads of all categories, by
/// `created_at` (SPEC §26.14).
async fn site_feed(State(deps): State<FeedDeps>) -> Response
  {
  let store = deps.store.discuss();
  answer(&deps, "/forum/rss.xml", move |base|
    {
    let store = store.clone();
    async move
      {
      let threads = store.feed_threads(None, FEED_ITEMS).await.map_err(store_failed)?;
      let mut items = String::new();
      for thread in &threads
        {
        // SPEC §31 L3: the item shows the thread's first visible post with
        // that post's own author, so a deleted first post never shows a
        // reply as the thread text under the thread author's name.
        let first = store.first_visible_post(thread.id).await.ok().flatten();
        let html = first.as_ref().map(|post| render(&post.body, &|_| None)).unwrap_or_default();
        let creator = first.as_ref().map(|post| post.author_name.as_str()).unwrap_or(thread.author_name.as_str());
        items.push_str(&item(&thread.title, &thread_link(&base, thread), creator, thread.created_at, &html));
        }
      Ok(document(
        &channel("Forums – Open Vehicles", &format!("{base}/forum"), "The newest topics in the Open Vehicles forums."),
        &items,
        ))
      }
    })
  .await
  }

/// `forum.feed.category`: the newest 50 visible threads of that category
/// only, not its sub-categories (SPEC §26.14). An unknown category is `404`.
async fn category_feed(State(deps): State<FeedDeps>, Path(slug): Path<String>) -> Response
  {
  let store = deps.store.discuss();
  answer(&deps, &format!("/forum/c/{slug}/rss.xml"), move |base|
    {
    let store = store.clone();
    async move
      {
      let category = store.category_by_slug(&slug).await.map_err(store_failed)?;
      let Some(category) = category
      else
        {
        return Err(not_found_response());
        };
      let threads = store.feed_threads(Some(category.id), FEED_ITEMS).await.map_err(store_failed)?;
      let mut items = String::new();
      for thread in &threads
        {
        // SPEC §31 L3, as in the site feed: the first visible post, with
        // its own author.
        let first = store.first_visible_post(thread.id).await.ok().flatten();
        let html = first.as_ref().map(|post| render(&post.body, &|_| None)).unwrap_or_default();
        let creator = first.as_ref().map(|post| post.author_name.as_str()).unwrap_or(thread.author_name.as_str());
        items.push_str(&item(&thread.title, &thread_link(&base, thread), creator, thread.created_at, &html));
        }
      let description = if category.description.trim().is_empty()
        {
        format!("The newest topics in {}.", category.title)
        }
      else
        {
        category.description.clone()
        };
      Ok(document(
        &channel(&format!("{} – Open Vehicles", category.title), &format!("{base}/forum/c/{}", category.slug), &description),
        &items,
        ))
      }
    })
  .await
  }

/// `forum.feed.thread`: the newest 50 visible posts of that thread, newest
/// first; tombstones are left out (SPEC §26.14). An unknown, hidden or
/// deleted thread, and a ticket, is `404`.
async fn thread_feed(State(deps): State<FeedDeps>, Path(id): Path<i64>) -> Response
  {
  let store = deps.store.discuss();
  answer(&deps, &format!("/forum/t/{id}/rss.xml"), move |base|
    {
    let store = store.clone();
    async move
      {
      let thread = store.feed_thread(id).await.map_err(store_failed)?;
      let Some(thread) = thread
      else
        {
        return Err(not_found_response());
        };
      let posts = store.feed_posts(thread.id, FEED_ITEMS).await.map_err(store_failed)?;
      let mut items = String::new();
      for post in &posts
        {
        let html = render(&post.body, &|_| None);
        let link = format!("{}?post={}", thread_link(&base, &thread), post.id);
        items.push_str(&item(&format!("Re: {}", thread.title), &link, &post.author_name, post.created_at, &html));
        }
      Ok(document(
        &channel(&format!("{} – Open Vehicles", thread.title), &thread_link(&base, &thread), &format!("The newest posts in {}.", thread.title)),
        &items,
        ))
      }
    })
  .await
  }

/// One feed answer: the cache first, then the store. A document is cached
/// for 5 minutes per URL; a `404` and a store failure are not (SPEC §26.14).
/// One request fills an empty entry while the concurrent requests for the
/// same feed wait for it (single flight, SPEC §31 N8): they all pass
/// through [`ovms_http::site::once`] under the feed's key, and a waiter's
/// first act there is to read what the first request cached.
async fn answer<F, Fut>(deps: &FeedDeps, path: &str, build: F) -> Response
where
  F: FnOnce(String) -> Fut,
  Fut: std::future::Future<Output = Result<Vec<u8>, Response>>,
  {
  let url = (deps.public_url)();
  let base = base_of(&url);
  if base.is_empty()
    {
    return not_found_response();
    }
  let key = format!("{base}|{path}");
  if let Some(bytes) = ovms_http::site::cache().get(&key)
    {
    return feed_document(bytes.to_vec());
    }
  let built = ovms_http::site::once(&key, ||
    {
    let key = key.clone();
    let build = build(base.clone());
    async move
      {
      // A waiter of the single flight reads the document the first
      // request just cached, and does not build again.
      if let Some(bytes) = ovms_http::site::cache().get(&key)
        {
        return Ok(bytes);
        }
      note_build(&key);
      match build.await
        {
        Ok(bytes) =>
          {
          ovms_http::site::cache().put(key, bytes.clone());
          Ok(bytes.into())
          }
        Err(response) => Err(response),
        }
      }
    })
    .await;
  match built
    {
    Ok(bytes) => feed_document(bytes.to_vec()),
    Err(response) => response,
    }
  }

/// Test hook (SPEC §31 N8): how many documents were rendered for one cache
/// key. A cache hit and a single-flight wait do not count; one build
/// counts one.
#[doc(hidden)]
pub fn builds_of(key: &str) -> usize
  {
  BUILDS.lock().expect("builds").get(key).copied().unwrap_or(0)
  }

/// Record one document build for the test counter of [`builds_of`].
fn note_build(key: &str)
  {
  *BUILDS.lock().expect("builds").entry(key.to_string()).or_insert(0) += 1;
  }

static BUILDS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, usize>>> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// `public_url` without a trailing slash, or empty when there is none
/// (SPEC §26.14: without it the feed routes answer `404`).
fn base_of(url: &str) -> String
  {
  url.trim().trim_end_matches('/').to_string()
  }

/// The thread path of an item link and guid (SPEC §26.14).
fn thread_link(base: &str, thread: &Thread) -> String
  {
  format!("{base}/forum/t/{}/{}", thread.id, thread.slug)
  }

/// The channel head: title, link, description and `lastBuildDate`.
fn channel(title: &str, link: &str, description: &str) -> String
  {
  format!(
    "<title>{}</title>\n<link>{}</link>\n<description>{}</description>\n<lastBuildDate>{}</lastBuildDate>\n",
    escape(title),
    escape(link),
    escape(description),
    rfc822(ovms_store::unix_ms()),
    )
  }

/// One item: title, link and guid, `dc:creator`, `pubDate` and the
/// rendered, sanitised HTML as escaped text (SPEC §26.14).
fn item(title: &str, link: &str, creator: &str, published_at: i64, html: &str) -> String
  {
  format!(
    "<item>\n<title>{}</title>\n<link>{}</link>\n<guid>{}</guid>\n<dc:creator>{}</dc:creator>\n<pubDate>{}</pubDate>\n<description>{}</description>\n</item>\n",
    escape(title),
    escape(link),
    escape(link),
    escape(creator),
    rfc822(published_at),
    escape(html),
    )
  }

/// The whole RSS 2.0 document.
fn document(channel: &str, items: &str) -> Vec<u8>
  {
  format!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n<channel>\n{channel}{items}</channel>\n</rss>\n"
    )
  .into_bytes()
  }

/// The five XML characters, for text elements and attribute values. The
/// post HTML goes into `<description>` escaped, not as CDATA, so `]]>`
/// in a post cannot break the document. A code point XML 1.0 forbids —
/// U+FFFE and U+FFFF, and every control beyond tab, line feed and
/// carriage return — is dropped, not emitted (SPEC §31 I1).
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
      '\'' => out.push_str("&#39;"),
      other if is_xml_char(other) => out.push(other),
      _ => {}
      }
    }
  out
  }

/// The code points XML 1.0 allows: `#x9 | #xA | #xD | #x20-#xD7FF |
/// #xE000-#xFFFD | #x10000-#x10FFFF`.
fn is_xml_char(ch: char) -> bool
  {
  matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}') || (ch as u32) >= 0x1_0000
  }

/// Milliseconds since the epoch as an RFC 822 date (`pubDate`, SPEC §26.14).
/// `time` formats RFC 2822, which is RFC 822 with a four-digit year.
pub fn rfc822(ms: i64) -> String
  {
  let Ok(moment) = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
  else
    {
    return String::new();
    };
  moment
    .format(&time::format_description::well_known::Rfc2822)
    .unwrap_or_default()
  }

/// Milliseconds since the epoch as a W3C datetime in UTC, the `lastmod` of
/// the sitemap's thread entries (SPEC §26.14).
pub fn w3c(ms: i64) -> String
  {
  let Ok(moment) = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
  else
    {
    return String::new();
    };
  format!(
    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
    u16::try_from(moment.year()).unwrap_or(0),
    u8::from(moment.month()),
    moment.day(),
    moment.hour(),
    moment.minute(),
    moment.second(),
    )
  }

/// Wrap a cached document as the `200` RSS response; `max-age=300` matches
/// the 5-minute document cache of SPEC §26.14.
fn feed_document(bytes: Vec<u8>) -> Response
  {
  let mut response = (StatusCode::OK, bytes).into_response();
  let headers = response.headers_mut();
  headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/rss+xml; charset=utf-8"));
  headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
  response
  }

/// `404` `not_found` (SPEC §26.14), never cached.
fn not_found_response() -> Response
  {
  problem(not_found("Not found."))
  }

/// `503` when the store read fails (the contract's ServiceUnavailable).
fn store_failed(_: ovms_store::StoreError) -> Response
  {
  problem(unavailable("The feed could not be read."))
  }

/// A problem document as a response, never cached.
fn problem(problem: Problem) -> Response
  {
  let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
  let mut response = (status, [(header::CONTENT_TYPE, "application/problem+json")], problem.json().to_string()).into_response();
  response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
  response
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn dates_are_rfc_822_and_w3c()
    {
    // 1970-01-01T00:00:00Z.
    assert_eq!(rfc822(0), "Thu, 01 Jan 1970 00:00:00 +0000", "{}", rfc822(0));
    assert_eq!(w3c(0), "1970-01-01T00:00:00Z");
    // 2026-12-20T08:45:00Z, a Sunday.
    let ms = 1_797_756_300 * 1000;
    assert_eq!(rfc822(ms), "Sun, 20 Dec 2026 08:45:00 +0000", "{}", rfc822(ms));
    assert_eq!(w3c(ms), "2026-12-20T08:45:00Z");
    // Milliseconds never leak into either format.
    assert_eq!(w3c(ms + 999), "2026-12-20T08:45:00Z");
    assert_eq!(rfc822(ms + 999), "Sun, 20 Dec 2026 08:45:00 +0000");
    }

  #[test]
  fn escaping_covers_the_five_characters()
    {
    assert_eq!(escape("<a href=\"x\" y='z'>&"), "&lt;a href=&quot;x&quot; y=&#39;z&#39;&gt;&amp;");
    }

  #[test]
  fn xml_escape_drops_fffe()
    {
    // The normal path first: allowed text goes through, controls and all
    // three line endings.
    assert_eq!(escape("tab\tnewline\nreturn\rend"), "tab\tnewline\nreturn\rend");
    // The two noncharacters, and the C0 controls beyond tab, line feed and
    // carriage return, are dropped (SPEC §31 I1).
    assert_eq!(escape("a\u{FFFE}b\u{FFFF}c"), "abc", "{:?}", escape("a\u{FFFE}b\u{FFFF}c"));
    assert_eq!(escape("x\u{1}\u{B}\u{1F}y"), "xy", "{:?}", escape("x\u{1}\u{B}\u{1F}y"));
    // U+007F and the C1 controls are inside `#x20-#xD7FF`, which XML 1.0
    // allows; the store refuses them at create time (SPEC §26.14, SSR-7).
    assert_eq!(escape("x\u{7F}\u{85}y"), "x\u{7F}\u{85}y");
    // The neighbours stay: U+FFFD is the last one-character code point.
    assert_eq!(escape("\u{FFFD}\u{D7FF}\u{E000}"), "\u{FFFD}\u{D7FF}\u{E000}");
    }

  #[test]
  fn a_closing_cdata_bracket_is_escaped_with_the_rest()
    {
    // The document never carries a raw `]]>`: the `>` is escaped.
    assert_eq!(escape("before ]]> after"), "before ]]&gt; after");
    }

  #[test]
  fn base_of_trims_the_slash_and_the_space()
    {
    assert_eq!(base_of("https://www.openvehicles.com/"), "https://www.openvehicles.com");
    assert_eq!(base_of(" https://www.openvehicles.com "), "https://www.openvehicles.com");
    assert_eq!(base_of("   "), "");
    }
  }
