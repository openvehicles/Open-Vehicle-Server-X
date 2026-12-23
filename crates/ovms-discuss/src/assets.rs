// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The embedded assets of the discussion pages (SPEC section 26.3): one
//! stylesheet, one JavaScript file, and the Inter font files the web UI
//! ships (`@fontsource-variable/inter`, same bytes). A later round serves
//! them with `Cache-Control: public, max-age=31536000, immutable`;
//! [`asset_url`] puts a short content hash in the query so a redeploy busts
//! the browser cache.

use std::collections::HashMap;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

struct Asset
  {
  name: &'static str,
  bytes: &'static [u8],
  content_type: &'static str,
  }

static ASSETS: &[Asset] =
  &[
  Asset
    {
    name: "discuss.css",
    bytes: include_str!("../assets/discuss.css").as_bytes(),
    content_type: "text/css",
    },
  Asset
    {
    name: "discuss.js",
    bytes: include_str!("../assets/discuss.js").as_bytes(),
    content_type: "text/javascript",
    },
  Asset
    {
    name: "fonts/inter-cyrillic-ext-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-cyrillic-ext-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-cyrillic-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-cyrillic-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-greek-ext-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-greek-ext-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-greek-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-greek-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-latin-ext-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-latin-ext-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-latin-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-latin-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  Asset
    {
    name: "fonts/inter-vietnamese-wght-normal.woff2",
    bytes: include_bytes!("../assets/fonts/inter-vietnamese-wght-normal.woff2"),
    content_type: "font/woff2",
    },
  ];

/// The bytes and the content type of one embedded asset, by name.
pub fn asset(path: &str) -> Option<(&'static [u8], &'static str)>
  {
  ASSETS
    .iter()
    .find(|asset| asset.name == path)
    .map(|asset| (asset.bytes, asset.content_type))
  }

/// The URL of one asset: `/discuss/assets/<name>?v=<short sha256>`. The
/// hash is computed from the file bytes at first call and kept in a
/// [`OnceLock`]; an unknown name has no version to pin.
pub fn asset_url(name: &str) -> String
  {
  match versions().get(name)
    {
    Some(version) => format!("/discuss/assets/{name}?v={version}"),
    None => format!("/discuss/assets/{name}"),
    }
  }

/// The per-asset version strings, computed once.
fn versions() -> &'static HashMap<&'static str, String>
  {
  static VERSIONS: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
  VERSIONS.get_or_init(||
    {
    ASSETS
      .iter()
      .map(|asset| (asset.name, short_digest(asset.bytes)))
      .collect()
    })
  }

/// The first 12 hex digits of the SHA-256 of the bytes: short enough for a
/// URL, long enough that a collision is not a concern.
fn short_digest(bytes: &[u8]) -> String
  {
  let digest = Sha256::digest(bytes);
  let mut out = String::with_capacity(12);
  for byte in &digest[..6]
    {
    out.push_str(&format!("{byte:02x}"));
    }
  out
  }

#[cfg(test)]
mod tests
  {
  /// SPEC section 26.3: the pages ship one small JavaScript file, under
  /// 6 KiB, so it embeds with the page.
  #[test]
  fn discuss_js_stays_under_six_kib()
    {
    let (bytes, content_type) = super::asset("discuss.js").expect("discuss.js embedded");
    assert_eq!(content_type, "text/javascript");
    assert!(bytes.len() < 6 * 1024, "discuss.js is {} bytes", bytes.len());
    }
  }
