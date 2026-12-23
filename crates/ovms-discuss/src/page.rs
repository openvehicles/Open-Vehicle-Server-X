// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The page shell of the discussion pages (SPEC section 26.3): an askama
//! base layout, the [`Page`] context every page renders with, and the small
//! helpers the routes of a later round use (cache control, the Origin rule,
//! the sign-in link). Library only: no routes, no database.

use askama::Template;

use crate::assets::asset_url;

/// A signed-in reader, shown in the header (SPEC section 26.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserBadge
  {
  pub name: String,
  pub is_support: bool,
  pub is_moderator: bool,
  }

/// The context of one page render. `body_html` and `list_html` are
/// server-built HTML (the Markdown renderer's output, SPEC section 26.4),
/// so the layout prints them unescaped; every other field is escaped.
#[derive(Debug, Clone, Default)]
pub struct Page
  {
  pub title: String,
  pub description: String,
  /// Absolute canonical URL, or none (SPEC section 26.3, SEO).
  pub canonical: Option<String>,
  pub noindex: bool,
  pub signed_in: Option<UserBadge>,
  /// The web UI sign-in link with `return_to`, from [`sign_in_url`].
  pub sign_in_url: String,
  /// The website home (`/`).
  pub home_url: String,
  /// The forum root, when the `forum` feature is built.
  pub forum_url: Option<String>,
  /// The support root, when the `support` feature is built.
  pub support_url: Option<String>,
  /// The web UI path ("My OVMS").
  pub my_ovms_url: String,
  pub body_html: String,
  /// Some(list) renders the split view (SPEC section 26.10): the list on
  /// the left, the body in `<main id="pane">` on the right.
  pub list_html: Option<String>,
  }

/// The askama context; [`Page::render`] fills the versioned asset URLs.
#[derive(Template)]
#[template(path = "page.html")]
struct Layout<'a>
  {
  page: &'a Page,
  css_url: String,
  js_url: String,
  }

impl Page
  {
  /// Renders the whole page (SPEC section 26.3: server-rendered HTML, no
  /// inline script).
  pub fn render(&self) -> askama::Result<String>
    {
    Layout
      {
      page: self,
      css_url: asset_url("discuss.css"),
      js_url: asset_url("discuss.js"),
      }
      .render()
    }
  }

/// `Cache-Control` of a discussion page (SPEC section 26.3): an anonymous
/// reader's page may be shared for a minute; a signed-in page never lands
/// in a cache.
pub fn cache_control(signed_in: bool) -> &'static str
  {
  if signed_in
    {
    "private, no-cache"
    }
  else
    {
    "public, max-age=60"
    }
  }

/// The Origin rule of SPEC section 9.2, as a discussion form applies it: a
/// state-changing POST carries an `Origin` that is the origin of
/// `public_url` or the request's own origin (`own_origin`, `scheme://host`
/// as the request arrived, device checkpoint of 2026-12-17). A missing or
/// empty `Origin` is refused. Hosts compare without regard to case.
pub fn origin_ok(origin: Option<&str>, public_url: &str, own_origin: &str) -> bool
  {
  let Some(origin) = origin.map(str::trim).filter(|value| !value.is_empty())
    else
    {
    return false;
    };
  let mut allowed = vec![own_origin.trim().to_string()];
  if let Some(public) = origin_of(public_url)
    {
    allowed.push(public);
    }
  allowed.iter().any(|value| origin.eq_ignore_ascii_case(value))
  }

/// The `scheme://host` of a `public_url`, or none when it has no scheme or
/// no host. The path, query and fragment never take part.
fn origin_of(public_url: &str) -> Option<String>
  {
  let trimmed = public_url.trim().trim_end_matches('/');
  let (scheme, rest) = trimmed.split_once("://")?;
  if scheme != "http" && scheme != "https"
    {
    return None;
    }
  let host = rest.split(['/', '?', '#']).next().unwrap_or("");
  if host.is_empty()
    {
    return None;
    }
  Some(format!("{scheme}://{host}"))
  }

/// The sign-in link of a discussion page (SPEC sections 15 and 26.3): the
/// web UI's sign-in page under `ui_path`, with `return_to` set to the path
/// the reader is on, query included, percent-encoded.
pub fn sign_in_url(ui_path: &str, current_path_and_query: &str) -> String
  {
  let base = ui_path.trim_end_matches('/');
  format!("{base}/sign-in?return_to={}", encode(current_path_and_query))
  }

/// Percent-encodes a query value: every byte outside the unreserved set and
/// `/` becomes `%XX`, so the `?` and `&` of the carried query stay inside
/// the `return_to` parameter.
fn encode(value: &str) -> String
  {
  const HEX: &[u8; 16] = b"0123456789ABCDEF";
  let mut out = String::with_capacity(value.len());
  for byte in value.bytes()
    {
    match byte
      {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(byte as char),
      other =>
        {
        out.push('%');
        out.push(HEX[(other >> 4) as usize] as char);
        out.push(HEX[(other & 0xF) as usize] as char);
        }
      }
    }
  out
  }
