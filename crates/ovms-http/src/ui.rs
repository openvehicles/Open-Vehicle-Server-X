// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Embedded web UI. Hashed build assets are cached immutably. Other paths
//! that are not files fall back to `index.html`. The UI, its assets and its
//! client routes are served under `[http] ui_path` (SPEC §12, §15); the
//! caller hands over the route with `ui_path` already stripped and writes
//! the matching `<base href>` into the index page.

use axum::response::
  {
  IntoResponse,
  Response,
  };
use http::
  {
  header,
  HeaderValue,
  StatusCode,
  };
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct Ui;

/// The embedded index page with `<base href>` applied (SPEC section 15),
/// for a caller that writes its own content into the page (SPEC section
/// 26.14). `None` when the build embedded no index page.
pub fn index_html(ui_path: &str) -> Option<String>
  {
  Ui::get("index.html").map(|file|
    {
    let html = String::from_utf8_lossy(file.data.as_ref()).into_owned();
    with_base_href(&html, ui_path)
    })
  }

/// An index-page response (SPEC section 15, 26.14): `text/html` and the
/// index cache rule. The caller sets the status and any further headers.
pub fn html_response(status: StatusCode, html: String) -> Response
  {
  let mut response = (status, html).into_response();
  let headers = response.headers_mut();
  headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type("index.html")));
  headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control("index.html")));
  response
  }

/// Serves a UI path: an embedded asset by name, or `index.html` for a
/// client route (no dot in the last segment), else `404`. `..` is refused.
pub fn serve(path: &str, ui_path: &str) -> Response
  {
  let relative = path.trim_start_matches('/');
  if relative.contains("..")
    {
    return StatusCode::NOT_FOUND.into_response();
    }
  let name = if relative.is_empty()
    {
    "index.html"
    }
  else
    {
    relative
    };
  if let Some(file) = Ui::get(name)
    {
    return file_response(name, file.data.as_ref(), ui_path);
    }
  if name.rsplit('/').next().is_some_and(|part| part.contains('.'))
    {
    return StatusCode::NOT_FOUND.into_response();
    }
  if let Some(file) = Ui::get("index.html")
    {
    return file_response("index.html", file.data.as_ref(), ui_path);
    }
  StatusCode::NOT_FOUND.into_response()
  }

/// One asset response: `200`, the file's content type and its cache rule,
/// with the `<base href>` written into the index page (SPEC §15).
fn file_response(name: &str, bytes: &[u8], ui_path: &str) -> Response
  {
  // SPEC §15: the index page carries a `<base href>` matching `ui_path`, so
  // the UI's relative asset URLs and router resolve under the base. Hashed
  // assets go out unchanged.
  let body = if name == "index.html"
    {
    let html = String::from_utf8_lossy(bytes).into_owned();
    with_base_href(&html, ui_path).into_bytes()
    }
  else
    {
    bytes.to_vec()
    };
  let mut response = (StatusCode::OK, body).into_response();
  let headers = response.headers_mut();
  headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(name)));
  headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control(name)));
  response
  }

/// SPEC §15: an index page whose `<head>` carries `<base href="{ui_path}">`.
/// An existing `<base>` is replaced; otherwise the tag is inserted right
/// after `<head>` (or as early as the document allows, for a page without a
/// head element).
pub(crate) fn with_base_href(html: &str, ui_path: &str) -> String
  {
  let tag = format!("<base href=\"{}\">", attribute_escaped(ui_path));
  if let Some((start, end)) = base_span(html)
    {
    let mut out = String::with_capacity(html.len() + tag.len());
    out.push_str(&html[..start]);
    out.push_str(&tag);
    out.push_str(&html[end..]);
    return out;
    }
  if let Some(at) = after_tag(html, "<head")
    {
    return insert_at(html, at, &tag);
    }
  if let Some(at) = after_tag(html, "<html")
    {
    return insert_at(html, at, &tag);
    }
  // No `<html>` either (the build-skipped placeholder): as early as the
  // document allows, so the base still governs the whole page.
  let at = after_tag(html, "<!doctype").unwrap_or(0);
  insert_at(html, at, &tag)
  }

/// The span of an existing `<base …>` tag: the tag's start and the index
/// after its `>`.
fn base_span(html: &str) -> Option<(usize, usize)>
  {
  let start = html.find("<base")?;
  let rest = &html[start + "<base".len()..];
  if !rest.starts_with(|ch: char| ch.is_ascii_whitespace() || ch == '>' || ch == '/')
    {
    return None;
    }
  let end = start + "<base".len() + rest.find('>')? + 1;
  Some((start, end))
  }

/// The index just after the `>` of the first `<tag …>` element.
fn after_tag(html: &str, tag: &str) -> Option<usize>
  {
  let start = html.find(tag)?;
  let open = start + tag.len();
  Some(html[open..].find('>')? + open + 1)
  }

/// Splices `tag` into the page at byte offset `at`.
fn insert_at(html: &str, at: usize, tag: &str) -> String
  {
  let mut out = String::with_capacity(html.len() + tag.len());
  out.push_str(&html[..at]);
  out.push_str(tag);
  out.push_str(&html[at..]);
  out
  }

/// The attribute value of an href, quoted: the four HTML-sensitive
/// characters are escaped, so a `ui_path` cannot break out of the tag.
fn attribute_escaped(value: &str) -> String
  {
  value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
  }

/// SPEC §15: a UI route (`verify-email`, `/sign-in`, `/`) as the same-origin
/// path under `ui_path`: `/app/verify-email` for `/app/`, unchanged for `/`.
/// No doubled slash; the bare root of a sub-path UI keeps its trailing
/// slash. The server's links to UI pages (mails, the OIDC return) all go
/// through this.
pub(crate) fn link(ui_path: &str, route: &str) -> String
  {
  let base = ui_path.trim().trim_end_matches('/');
  let route = route.trim_start_matches('/');
  if route.is_empty()
    {
    if base.is_empty()
      {
      return "/".to_string();
      }
    return format!("{base}/");
    }
  format!("{base}/{route}")
  }

/// The `Content-Type` of a built file, by extension.
pub(crate) fn content_type(name: &str) -> &'static str
  {
  match name.rsplit('.').next()
    {
    Some("html") => "text/html; charset=utf-8",
    Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
    Some("css") => "text/css; charset=utf-8",
    Some("json") => "application/json",
    Some("png") => "image/png",
    Some("svg") => "image/svg+xml",
    Some("woff2") => "font/woff2",
    Some("ico") => "image/x-icon",
    _ => "application/octet-stream",
    }
  }

/// `immutable` for content-hashed assets, `no-cache` for the rest
/// (SPEC §15).
pub(crate) fn cache_control(name: &str) -> &'static str
  {
  if hashed(name)
    {
    "public, max-age=31536000, immutable"
    }
  else
    {
    "no-cache"
    }
  }

/// Whether the file name carries a content hash: a last `-` segment of at
/// least eight alphanumeric/underscore characters (Vite's naming).
fn hashed(name: &str) -> bool
  {
  let file = name.rsplit('/').next().unwrap_or(name);
  let Some((stem, _)) = file.rsplit_once('.')
  else
    {
    return false;
    };
  let Some((_, hash)) = stem.rsplit_once('-')
  else
    {
    return false;
    };
  hash.len() >= 8 && hash.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn hashed_assets_are_immutable_and_html_is_not()
    {
    assert_eq!(cache_control("assets/index-Ab12cd34.js"), "public, max-age=31536000, immutable");
    assert_eq!(cache_control("index.html"), "no-cache");
    assert_eq!(cache_control("theme.js"), "no-cache");
    assert_eq!(content_type("assets/index-Ab12cd34.css"), "text/css; charset=utf-8");
    }

  #[test]
  fn base_href_is_inserted_after_head_and_replaces_an_existing_base()
    {
    // The built index: the tag goes right after `<head>`.
    let page = with_base_href("<!doctype html><html><head><title>OVMS</title></head><body></body></html>", "/app/");
    assert_eq!(page, "<!doctype html><html><head><base href=\"/app/\"><title>OVMS</title></head><body></body></html>");
    // An existing base is replaced, wherever it sits in the head.
    let page = with_base_href("<!doctype html><html><head><base href=\"/\"><title>OVMS</title></head></html>", "/app/");
    assert!(page.contains("<head><base href=\"/app/\"><title>"), "{page}");
    assert!(!page.contains("href=\"/\""), "{page}");
    // The attribute value is escaped, so a `ui_path` cannot break out.
    let page = with_base_href("<!doctype html><html><head></head></html>", "/a\"<b>/");
    assert!(page.contains("<base href=\"/a&quot;&lt;b&gt;/\">"), "{page}");
    // A page with no head (the build-skipped placeholder) still gets the
    // base, as early as possible.
    let page = with_base_href("<!doctype html><title>OVMS</title><p>UI build skipped.</p>\n", "/app/");
    assert!(page.starts_with("<!doctype html><base href=\"/app/\">"), "{page}");
    }

  #[test]
  fn ui_routes_join_without_a_doubled_slash()
    {
    assert_eq!(link("/app/", "verify-email"), "/app/verify-email");
    assert_eq!(link("/app/", "/sign-in"), "/app/sign-in");
    assert_eq!(link("/", "verify-email"), "/verify-email");
    assert_eq!(link("/", "/"), "/");
    assert_eq!(link("/app/", "/"), "/app/");
    assert_eq!(link("/app/", ""), "/app/");
    }
  }
