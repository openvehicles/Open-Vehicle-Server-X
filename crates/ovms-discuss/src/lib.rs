// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Forum and support (SPEC section 26): threads, posts, Markdown, follows,
//! mail, attachments and templates. The shared crate behind the `forum` and
//! `support` features of `ovms-server-x`; it is compiled only when one of
//! those features is built (SPEC section 26.1).

/// The v2 operation tables the guard test checks (SPEC section 26.3).
pub mod ops;

/// The avatar proxy: the server fetches and serves the authors' Gravatar
/// images itself (SPEC §26.12, §30 D15).
pub mod avatar;

/// The forum v2 operations (SPEC sections 26.3 to 26.7, 26.9, 26.14).
pub mod api_forum;

/// Category follow, category seen and the mail settings (SPEC §26.14).
pub mod api_follow;

/// Markdown rendering and length checks (SPEC section 26.4).
pub mod markdown;

/// Who gets mail after a post is stored (SPEC section 26.6).
pub mod mail;

/// Signed one-click unsubscribe tokens (SPEC section 26.6, RFC 8058).
pub mod unsubscribe;

/// The page shell: askama layout, `Page` context, cache control, Origin
/// rule and sign-in link (SPEC section 26.3, 26.10).
pub mod page;

/// The embedded stylesheet, JavaScript and font assets (SPEC section 26.3).
pub mod assets;

/// Placeholder until the later rounds wire the discussion services in. A
/// feature that is compiled reports itself as built.
pub fn built() -> bool
  {
  true
  }

/// Upload classification and image sanitising (SPEC section 26.8).
pub mod files;

/// "Delete as spammer" (SPEC section 26.7).
pub mod moderate;

/// Support tickets: opening, the queue, replies and status (SPEC section 26.5).
pub mod support;

/// The support v2 operations and the attachment routes (SPEC sections 26.5,
/// 26.8).
pub mod api_support;

/// The discussion routes: support pages, preview, attachments and assets
/// (SPEC sections 26.3, 26.5, 26.8).
pub mod web;

/// The three RSS feeds (SPEC section 26.14, feature `forum`).
pub mod feeds;
/// Server-side rendering of the public forum pages (SPEC section 26.14).
pub mod ssr;

#[cfg(test)]
mod tests
  {
  #[test]
  fn built_is_true()
    {
    assert!(super::built());
    }
  }
