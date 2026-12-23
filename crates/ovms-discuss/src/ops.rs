// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The v2 operations the discussion features serve (SPEC section 26.3,
//! `docs/api/http-v2.openapi.yaml` operations with `x-feature`). The guard
//! test `tests/guard.rs` compares these tables with the contract, so a
//! handler and its row are added together.

/// One served operation: the contract row it must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscussOp
  {
  pub id: &'static str,
  pub method: &'static str,
  pub path: &'static str,
  }

/// The forum operations served (feature `forum`). The four stage 6
/// operations answer `501` `unavailable`, so every contracted route exists.
pub const FORUM_OPERATIONS: &[DiscussOp] = &[
  DiscussOp { id: "forum.categories.list", method: "GET", path: "/api/v2/forum/categories" },
  DiscussOp { id: "forum.following.count", method: "GET", path: "/api/v2/forum/following/count" },
  DiscussOp { id: "forum.category.follow", method: "POST", path: "/api/v2/forum/categories/{category_id}/follow" },
  DiscussOp { id: "forum.category.unfollow", method: "DELETE", path: "/api/v2/forum/categories/{category_id}/follow" },
  DiscussOp { id: "forum.category.seen", method: "POST", path: "/api/v2/forum/categories/{category_id}/seen" },
  DiscussOp { id: "forum.threads.list", method: "GET", path: "/api/v2/forum/threads" },
  DiscussOp { id: "forum.threads.create", method: "POST", path: "/api/v2/forum/threads" },
  DiscussOp { id: "forum.thread.get", method: "GET", path: "/api/v2/forum/threads/{thread_id}" },
  DiscussOp { id: "forum.posts.create", method: "POST", path: "/api/v2/forum/threads/{thread_id}/posts" },
  DiscussOp { id: "forum.thread.moderate", method: "POST", path: "/api/v2/forum/threads/{thread_id}/moderate" },
  DiscussOp { id: "forum.thread.follow", method: "POST", path: "/api/v2/forum/threads/{thread_id}/follow" },
  DiscussOp { id: "forum.thread.unfollow", method: "DELETE", path: "/api/v2/forum/threads/{thread_id}/follow" },
  DiscussOp { id: "forum.read.mark", method: "POST", path: "/api/v2/forum/threads/{thread_id}/read" },
  DiscussOp { id: "forum.read.mark_all", method: "POST", path: "/api/v2/forum/read/all" },
  DiscussOp { id: "forum.admin.categories.create", method: "POST", path: "/api/v2/forum/admin/categories" },
  DiscussOp { id: "forum.admin.categories.reorder", method: "POST", path: "/api/v2/forum/admin/categories/reorder" },
  DiscussOp { id: "forum.admin.category.update", method: "PATCH", path: "/api/v2/forum/admin/categories/{id}" },
  DiscussOp { id: "forum.admin.category.delete", method: "DELETE", path: "/api/v2/forum/admin/categories/{id}" },
  DiscussOp { id: "forum.post.get", method: "GET", path: "/api/v2/forum/posts/{post_id}" },
  DiscussOp { id: "forum.post.update", method: "PATCH", path: "/api/v2/forum/posts/{post_id}" },
  DiscussOp { id: "forum.post.delete", method: "DELETE", path: "/api/v2/forum/posts/{post_id}" },
  DiscussOp { id: "forum.post.moderate", method: "POST", path: "/api/v2/forum/posts/{post_id}/moderate" },
  DiscussOp { id: "forum.post.report", method: "POST", path: "/api/v2/forum/posts/{post_id}/report" },
  DiscussOp { id: "forum.post.revisions.list", method: "GET", path: "/api/v2/forum/posts/{post_id}/revisions" },
  DiscussOp { id: "forum.review.next", method: "GET", path: "/api/v2/forum/review/next" },
  DiscussOp { id: "forum.review.mark", method: "POST", path: "/api/v2/forum/review/{post_id}" },
  DiscussOp { id: "forum.user.mute", method: "POST", path: "/api/v2/forum/users/{username}/mute" },
  DiscussOp { id: "forum.user.spam_preview", method: "GET", path: "/api/v2/forum/users/{username}/spam" },
  DiscussOp { id: "forum.user.spam", method: "POST", path: "/api/v2/forum/users/{username}/spam" },
  DiscussOp { id: "forum.reports.list", method: "GET", path: "/api/v2/forum/reports" },
  DiscussOp { id: "forum.report.resolve", method: "POST", path: "/api/v2/forum/reports/{report_id}/resolve" },
  DiscussOp { id: "forum.mod.counts", method: "GET", path: "/api/v2/forum/mod/counts" },
  DiscussOp { id: "forum.search", method: "GET", path: "/api/v2/forum/search" },
  DiscussOp { id: "forum.settings.get", method: "GET", path: "/api/v2/forum/settings" },
  DiscussOp { id: "forum.settings.update", method: "PATCH", path: "/api/v2/forum/settings" },
  // The three RSS feeds (SPEC §26.14). Routes outside `/api/v2`, so they
  // are not nested under the forum API's prefix.
  DiscussOp { id: "forum.feed.site", method: "GET", path: "/forum/rss.xml" },
  DiscussOp { id: "forum.feed.category", method: "GET", path: "/forum/c/{slug}/rss.xml" },
  DiscussOp { id: "forum.feed.thread", method: "GET", path: "/forum/t/{id}/rss.xml" },
  // The avatar proxy (SPEC §26.12, §30 D15, stage 7 round x5). Also outside
  // `/api/v2`: the path is `<ui_path>avatar/{user_id}`, shown here for the
  // default `ui_path` of `/`.
  DiscussOp { id: "forum.avatar.get", method: "GET", path: "/avatar/{user_id}" },
  ];

/// The support operations served (feature `support`). Each row leaves
/// `PLANNED_SUPPORT` in the guard test.
pub const SUPPORT_OPERATIONS: &[DiscussOp] =
  &[
  DiscussOp { id: "support.tickets.list", method: "GET", path: "/api/v2/support/tickets" },
  DiscussOp { id: "support.engineers.list", method: "GET", path: "/api/v2/support/engineers" },
  DiscussOp { id: "support.tickets.create", method: "POST", path: "/api/v2/support/tickets" },
  DiscussOp { id: "support.ticket.get", method: "GET", path: "/api/v2/support/tickets/{ticket_id}" },
  DiscussOp { id: "support.ticket.update", method: "PATCH", path: "/api/v2/support/tickets/{ticket_id}" },
  DiscussOp { id: "support.posts.create", method: "POST", path: "/api/v2/support/tickets/{ticket_id}/posts" },
  DiscussOp { id: "support.read.mark", method: "POST", path: "/api/v2/support/tickets/{ticket_id}/read" },
  DiscussOp { id: "support.ticket.request_access", method: "POST", path: "/api/v2/support/tickets/{ticket_id}/request-access" },
  DiscussOp { id: "support.post.update", method: "PATCH", path: "/api/v2/support/posts/{post_id}" },
  DiscussOp { id: "support.post.delete", method: "DELETE", path: "/api/v2/support/posts/{post_id}" },
  DiscussOp { id: "support.post.revisions.list", method: "GET", path: "/api/v2/support/posts/{post_id}/revisions" },
  ];

/// The operations either feature serves (`x-feature: "forum,support"`):
/// `discuss.preview`, `files.create`, `files.get`. The forum API round adds
/// `discuss.preview` first; the support API round adds the two `files.*`
/// rows after it.
pub const SHARED_OPERATIONS: &[DiscussOp] = &[
  DiscussOp { id: "discuss.preview", method: "POST", path: "/api/v2/discuss/preview" },
  DiscussOp { id: "files.create", method: "POST", path: "/files" },
  DiscussOp { id: "files.get", method: "GET", path: "/files/{attachment_id}/{name}" },
  ];
