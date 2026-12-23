// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Tests of the discussion page shell (SPEC sections 26.3, 26.10, 14): the
//! layout carries no inline script or style attributes, the SEO fields
//! render, the sign-in link carries `return_to`, the cache control follows
//! sign-in, the Origin rule matches SPEC 9.2, the assets carry types and
//! versioned URLs, the header links follow the built features, and the
//! split view marks the pane and its links.

use ovms_discuss::assets::{asset, asset_url};
use ovms_discuss::page::{cache_control, origin_ok, sign_in_url, Page, UserBadge};

/// A plain page: signed out, indexed, single column.
fn new_page() -> Page
  {
  Page
    {
    title: "A thread".to_string(),
    description: "A thread about chargers.".to_string(),
    canonical: None,
    noindex: false,
    signed_in: None,
    sign_in_url: sign_in_url("/", "/forum"),
    home_url: "/".to_string(),
    forum_url: Some("/forum".to_string()),
    support_url: None,
    my_ovms_url: "/app".to_string(),
    body_html: "<p>Hello.</p>".to_string(),
    list_html: None,
    }
  }

/// True when a `<script>` tag carries no `src`: the layout must ship no
/// inline script (SPEC section 14).
fn has_inline_script(html: &str) -> bool
  {
  let lower = html.to_ascii_lowercase();
  let mut rest = lower.as_str();
  while let Some(at) = rest.find("<script")
    {
    let tag_end = rest[at..].find('>').map(|end| at + end).unwrap_or(rest.len());
    if !rest[at..tag_end].contains("src=")
      {
      return true;
      }
    rest = &rest[tag_end..];
    }
  false
  }

/// True when an ` on<letters>=` attribute appears anywhere: the layout must
/// ship no event-handler attributes (SPEC section 14).
fn has_event_attribute(html: &str) -> bool
  {
  let lower = html.to_ascii_lowercase();
  let bytes = lower.as_bytes();
  let mut at = 0;
  while at + 3 < bytes.len()
    {
    if bytes[at] == b' ' && bytes[at + 1] == b'o' && bytes[at + 2] == b'n'
      {
      let mut cursor = at + 3;
      while cursor < bytes.len() && bytes[cursor].is_ascii_lowercase()
        {
        cursor += 1;
        }
      if cursor > at + 3 && cursor < bytes.len() && bytes[cursor] == b'='
        {
        return true;
        }
      }
    at += 1;
    }
  false
  }

#[test]
fn base_layout_has_no_inline_script_or_style_attr()
  {
  let mut page = new_page();
  page.body_html = "<article><h3>Thread</h3><p>A body.</p></article>".to_string();
  let html = page.render().expect("render");
  assert!(html.contains(r#"<script src="/discuss/assets/discuss.js?v="#), "{html}");
  assert!(!has_inline_script(&html), "inline script found: {html}");
  assert!(!html.contains(" style="), "style attribute found: {html}");
  assert!(!has_event_attribute(&html), "event attribute found: {html}");
  }

#[test]
fn noindex_and_canonical_rendered()
  {
  let mut page = new_page();
  page.noindex = true;
  page.canonical = Some("https://ovms.example/forum/t/7-title".to_string());
  let html = page.render().expect("render");
  assert!(html.contains(r#"<meta name="robots" content="noindex">"#), "{html}");
  assert!(html.contains(r#"<link rel="canonical" href="https://ovms.example/forum/t/7-title">"#), "{html}");
  assert!(html.contains("<title>A thread</title>"), "{html}");
  assert!(html.contains(r#"<meta name="description" content="A thread about chargers.">"#), "{html}");
  // The defaults: no robots meta, no canonical link.
  let html = new_page().render().expect("render");
  assert!(!html.contains("robots"), "{html}");
  assert!(!html.contains("canonical"), "{html}");
  }

#[test]
fn sign_in_link_carries_return_to()
  {
  // The web UI's sign-in page under the UI path, `return_to` carrying the
  // current path and query, percent-encoded (SPEC sections 15, 26.3).
  assert_eq!(sign_in_url("/", "/forum/t/7-hello?page=2"), "/sign-in?return_to=/forum/t/7-hello%3Fpage%3D2");
  assert_eq!(sign_in_url("/app/", "/forum"), "/app/sign-in?return_to=/forum");
  let mut page = new_page();
  page.sign_in_url = sign_in_url("/app/", "/forum/t/7-hello?page=2");
  let html = page.render().expect("render");
  assert!(
    html.contains(r#"<a class="sign-in" href="/app/sign-in?return_to=/forum/t/7-hello%3Fpage%3D2">Sign in</a>"#),
    "{html}"
    );
  }

#[test]
fn cache_control_by_sign_in()
  {
  // SPEC section 26.3: anonymous pages are shared for a minute; signed-in
  // pages never reach a cache.
  assert_eq!(cache_control(false), "public, max-age=60");
  assert_eq!(cache_control(true), "private, no-cache");
  }

#[test]
fn origin_ok_rules()
  {
  let public = "https://ovms.example/app";
  // The public_url origin, with any path, query or fragment ignored.
  assert!(origin_ok(Some("https://ovms.example"), public, "http://127.0.0.1:6868"));
  // The request's own origin (scheme and host as the request arrived).
  assert!(origin_ok(Some("http://127.0.0.1:6868"), public, "http://127.0.0.1:6868"));
  assert!(origin_ok(Some("http://192.168.1.5:6868"), public, "http://192.168.1.5:6868"));
  // Any other origin is refused, and a missing or empty Origin with it.
  assert!(!origin_ok(Some("https://evil.example"), public, "http://127.0.0.1:6868"));
  assert!(!origin_ok(Some("https://ovms.example.evil"), public, "http://127.0.0.1:6868"));
  assert!(!origin_ok(None, public, "http://127.0.0.1:6868"));
  assert!(!origin_ok(Some(""), public, "http://127.0.0.1:6868"));
  assert!(!origin_ok(Some("   "), public, "http://127.0.0.1:6868"));
  // Hosts compare without regard to case.
  assert!(origin_ok(Some("https://OVMS.Example"), public, "http://127.0.0.1:6868"));
  assert!(origin_ok(Some("http://127.0.0.1:6868"), public, "HTTP://127.0.0.1:6868"));
  // No scheme or no host in public_url: only the request's own origin.
  assert!(origin_ok(Some("http://127.0.0.1:6868"), "", "http://127.0.0.1:6868"));
  assert!(!origin_ok(Some("https://ovms.example"), "", "http://127.0.0.1:6868"));
  assert!(!origin_ok(Some("https://ovms.example"), "ovms.example", "http://127.0.0.1:6868"));
  }

#[test]
fn assets_served_with_types_and_versioned_url()
  {
  let (css, css_type) = asset("discuss.css").expect("discuss.css embedded");
  assert_eq!(css_type, "text/css");
  assert!(css.starts_with(b"/*"), "stylesheet starts with its comment");
  let (_js, js_type) = asset("discuss.js").expect("discuss.js embedded");
  assert_eq!(js_type, "text/javascript");
  let (font, font_type) = asset("fonts/inter-latin-wght-normal.woff2").expect("font embedded");
  assert_eq!(font_type, "font/woff2");
  assert_eq!(font.len(), 48368);
  assert!(asset("nope.css").is_none());
  // The URL carries a short sha256 version, and the same bytes give the
  // same version again.
  let url = asset_url("discuss.css");
  let version = url.strip_prefix("/discuss/assets/discuss.css?v=").expect("versioned URL");
  assert_eq!(version.len(), 12, "{url}");
  assert!(version.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()), "{url}");
  assert_eq!(asset_url("discuss.css"), url);
  // Different bytes, different versions.
  assert_ne!(asset_url("discuss.css"), asset_url("discuss.js"));
  // An unknown name still gets a (plain) path a later round can 404.
  assert_eq!(asset_url("nope.css"), "/discuss/assets/nope.css");
  }

#[test]
fn header_links_follow_features()
  {
  // Forum and Support only appear when their feature is built (SPEC
  // section 26.3); Home and My OVMS are always there.
  let html = new_page().render().expect("render");
  assert!(html.contains(r#"<a class="brand" href="/">openvehicles</a>"#), "{html}");
  assert!(html.contains(r#"<a href="/forum">Forum</a>"#), "{html}");
  assert!(html.contains(r#"<a href="/app">My OVMS</a>"#), "{html}");
  assert!(!html.contains(">Support</a>"), "{html}");
  let mut page = new_page();
  page.support_url = Some("/support".to_string());
  let html = page.render().expect("render");
  assert!(html.contains(r#"<a href="/support">Support</a>"#), "{html}");
  let mut page = new_page();
  page.forum_url = None;
  let html = page.render().expect("render");
  assert!(!html.contains(">Forum</a>"), "{html}");
  // A signed-in reader sees their name, not the sign-in link.
  let mut page = new_page();
  page.signed_in = Some(UserBadge
    {
    name: "mark".to_string(),
    is_support: false,
    is_moderator: true,
    });
  let html = page.render().expect("render");
  assert!(html.contains(r#"<span class="who">mark · moderator</span>"#), "{html}");
  assert!(!html.contains("Sign in"), "{html}");
  }

#[test]
fn split_layout_marks_pane_and_links()
  {
  // SPEC section 26.10: the list on the left, the body in `<main
  // id="pane">` on the right, list items marked `data-pane`.
  let mut page = new_page();
  page.list_html = Some(r#"<a data-pane href="/forum/t/1-title">Thread</a>"#.to_string());
  page.body_html = "<article><h3>Thread</h3></article>".to_string();
  let html = page.render().expect("render");
  assert!(html.contains(r#"<main id="pane" class="split-pane">"#), "{html}");
  assert!(html.contains(r#"class="split-list""#), "{html}");
  assert!(html.contains(r#"<a data-pane href="/forum/t/1-title">Thread</a>"#), "{html}");
  assert!(html.contains("<article><h3>Thread</h3></article>"), "{html}");
  assert!(html.contains(r#"class="split""#), "{html}");
  // Without a list there is no pane: one column, one main.
  let html = new_page().render().expect("render");
  assert!(!html.contains(r#"id="pane""#), "{html}");
  assert!(!html.contains("split-list"), "{html}");
  assert!(html.contains(r#"<main class="content">"#), "{html}");
  assert_eq!(html.matches("<main").count(), 1);
  }
