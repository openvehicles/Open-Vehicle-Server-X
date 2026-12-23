// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The DiscussStore tests (SPEC section 26), on SQLite. The discuss tables
//! come from the real core migration (0012_stage5).

use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU32,
  Ordering,
  };

use sqlx::Row;

use ovms_store::
  {
  Attachment,
  CoreStore,
  DiscussStore,
  Engine,
  NewAttachment,
  NewPost,
  NewSettings,
  NewThread,
  NewUser,
  PostKind,
  TicketFilter,
  TicketStatus,
  ThreadKind,
  Thread,
  };

const T0: i64 = 1_700_000_000_000;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh SQLite store, migrated by the store itself.
async fn store(name: &str) -> (DiscussStore, String)
  {
  let n = NEXT.fetch_add(1, Ordering::SeqCst);
  let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.subsec_nanos()).unwrap_or(0);
  let dir = std::env::temp_dir().join(format!("ovms-discuss-{}-{}-{}-{}", name, std::process::id(), nanos, n));
  std::fs::create_dir_all(&dir).expect("temp dir");
  let path = dir.join("discuss.db");
  let url = format!("sqlite:{}", path.display());
  let (store, _) = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("connect");
  (store, url)
  }

/// A direct pool over the same file, for reading columns the store's model
/// structs do not carry (the `mailed` flag, the FTS table).
async fn raw_pool(url: &str) -> sqlx::SqlitePool
  {
  let path = url.strip_prefix("sqlite:").expect("sqlite url");
  let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path).create_if_missing(false);
  sqlx::sqlite::SqlitePool::connect_with(options).await.expect("raw pool")
  }

/// A core store over the same SQLite file, for the account and
/// deletion parts of the discuss tests.
async fn core(url: &str) -> CoreStore
  {
  let (core, _) = CoreStore::connect(Engine::Sqlite, url, "").await.expect("core");
  core
  }

/// One plain account; returns its row id.
async fn user(core: &CoreStore, name: &str) -> i64
  {
  core.create_user(&NewUser
    {
    username: name.to_string(),
    email: Some(format!("{name}@example.com")),
    email_verified: true,
    password_hash: Some("argon2id-hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: T0,
    }).await.expect("user").id
  }

/// A forum-thread fixture: real Markdown body, no category.
fn forum_thread(author_id: i64, title: &str, body: &str, at: i64) -> NewThread
  {
  NewThread
    {
    kind: ThreadKind::Forum,
    category_id: None,
    title: title.to_string(),
    slug: title.to_string(),
    author_id: Some(author_id),
    author_name: format!("author-{author_id}"),
    created_at: at,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: body.to_string(),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }
  }

/// A support-ticket fixture (SPEC §26.5).
fn ticket(author_id: i64, title: &str, at: i64) -> NewThread
  {
  NewThread
    {
    kind: ThreadKind::Ticket,
    category_id: None,
    title: title.to_string(),
    slug: title.to_string(),
    author_id: Some(author_id),
    author_name: format!("author-{author_id}"),
    created_at: at,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: format!("body of {title}"),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }
  }

/// A written-post fixture.
fn reply(thread_id: i64, author_id: i64, body: &str, at: i64) -> NewPost
  {
  NewPost
    {
    thread_id,
    kind: PostKind::Post,
    author_id: Some(author_id),
    author_name: format!("author-{author_id}"),
    body: body.to_string(),
    event: None,
    created_at: at,
    reviewed: None,
    legacy_cid: None,
    }
  }

/// A server-written event post (a status change), no author, no body.
fn event(thread_id: i64, at: i64) -> NewPost
  {
  NewPost
    {
    thread_id,
    kind: PostKind::Event,
    author_id: None,
    author_name: "support".to_string(),
    body: String::new(),
    event: Some("{\"kind\":\"status\",\"to\":\"answered\"}".to_string()),
    created_at: at,
    reviewed: None,
    legacy_cid: None,
    }
  }

/// An attachment fixture, optionally already attached to a post.
fn upload(uploader_id: i64, sha: &str, size: i64, at: i64, thread_id: Option<i64>, post_id: Option<i64>) -> NewAttachment
  {
  NewAttachment
    {
    uploader_id: Some(uploader_id),
    thread_id,
    post_id,
    sha256: sha.to_string(),
    kind: "image".to_string(),
    content_type: "image/png".to_string(),
    size,
    name: "log.png".to_string(),
    width: Some(10),
    height: Some(10),
    created_at: at,
    }
  }

/// A 64-character lower-case hex sha256 stand-in.
fn sha(byte: u8) -> String
  {
  format!("{byte:064x}")
  }

/// The `mailed` flag of a read marker.
async fn mailed_flag(url: &str, user_id: i64, thread_id: i64) -> i64
  {
  let pool = raw_pool(url).await;
  let mailed: i64 = sqlx::query_scalar("SELECT mailed FROM discuss_reads WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).fetch_one(&pool).await.expect("read row");
  pool.close().await;
  mailed
  }

#[tokio::test]
async fn discuss_thread_with_first_post()
  {
  let (store, url) = store("first-post").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "hello", "first body", T0)).await.expect("thread");
  assert_eq!(thread.kind, ThreadKind::Forum);
  assert_eq!(thread.post_count, 1, "the first post counts");
  assert_eq!(thread.last_post_at, T0);
  assert_eq!(thread.status, None, "a forum topic has no queue status");
  assert_eq!(thread.author_name, format!("author-{alice}"));
  let fetched = store.thread(thread.id).await.expect("read").expect("exists");
  assert_eq!(fetched, thread);
  let posts = store.posts(thread.id, 1, 25).await.expect("posts");
  assert_eq!(posts.len(), 1);
  assert_eq!(posts[0].body, "first body");
  assert_eq!(posts[0].kind, PostKind::Post);
  assert_eq!(posts[0].reviewed_by, None, "an ordinary first post is not reviewed");
  assert_eq!(posts[0].reviewed_at, None);
  // A later post bumps the count and the activity time; an older post
  // never moves the time back.
  let second = store.add_post(&reply(thread.id, alice, "second body", T0 + 1000)).await.expect("post");
  let older = store.add_post(&reply(thread.id, alice, "older body", T0 + 500)).await.expect("post");
  let after = store.thread(thread.id).await.expect("read").expect("exists");
  assert_eq!(after.post_count, 3);
  assert_eq!(after.last_post_at, T0 + 1000, "last_post_at never moves back");
  let posts = store.posts(thread.id, 1, 25).await.expect("posts");
  assert_eq!(posts.len(), 3);
  assert_eq!(posts[0].body, "first body", "posts are ordered by id");
  assert_eq!(posts[2].id, older.id);
  // The forum list: pinned first, then by last_post_at.
  let pinned = store.create_thread(&forum_thread(alice, "pinned", "pinned body", T0 + 2000)).await.expect("thread");
  store.set_flags(pinned.id, true, false, false).await.expect("pin");
  let listed = store.list_threads(None, 1, 50).await.expect("list");
  let pinned_ids: Vec<i64> = listed.iter().map(|row: &Thread| row.id).collect();
  assert_eq!(pinned_ids, vec![pinned.id, thread.id], "pinned first, then newest activity");
  // The search index follows the post (SQLite FTS5).
  store.index_post(&second).await.expect("index");
  let pool = raw_pool(&url).await;
  let found: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_search WHERE discuss_search MATCH 'second'").fetch_one(&pool).await.expect("fts");
  assert_eq!(found, 1, "the indexed body is found");
  store.unindex_post(second.id).await.expect("unindex");
  let found: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_search WHERE discuss_search MATCH 'second'").fetch_one(&pool).await.expect("fts");
  assert_eq!(found, 0, "the unindexed post is gone");
  // A thread can be deleted again; its posts go with it.
  store.delete_thread(pinned.id).await.expect("delete");
  assert_eq!(store.thread(pinned.id).await.expect("read"), None);
  assert_eq!(store.posts(pinned.id, 1, 25).await.expect("posts").len(), 0);
  assert!(matches!(store.set_status(pinned.id, Some(TicketStatus::Closed), T0).await, Err(ovms_store::StoreError::NotFound)));
  pool.close().await;
  }

/// The ticket ids one filter lists, newest activity first.
async fn ticket_ids(store: &DiscussStore, status: Option<TicketStatus>, assignee_id: Option<i64>, author_id: Option<i64>) -> Vec<i64>
  {
  let rows = store.list_tickets(&TicketFilter
    {
    status,
    assignee_id,
    unassigned: false,
    author_id,
    page: 1,
    per_page: 50,
    include_deleted: false,
    }).await.expect("queue");
  rows.iter().map(|row| row.id).collect()
  }

#[tokio::test]
async fn discuss_ticket_filters_status_assignee_author()
  {
  let (store, url) = store("ticket-filters").await;
  let core = core(&url).await;
  let opener1 = user(&core, "opener1").await;
  let opener2 = user(&core, "opener2").await;
  let sup1 = user(&core, "sup1").await;
  let sup2 = user(&core, "sup2").await;
  let t1 = store.create_thread(&ticket(opener1, "printer", T0 + 100)).await.expect("t1");
  let t2 = store.create_thread(&ticket(opener1, "modem", T0 + 200)).await.expect("t2");
  let t3 = store.create_thread(&ticket(opener2, "battery", T0 + 300)).await.expect("t3");
  let t4 = store.create_thread(&ticket(opener2, "antenna", T0 + 400)).await.expect("t4");
  store.set_assignee(t1.id, Some(sup1)).await.expect("assign");
  store.set_assignee(t2.id, Some(sup2)).await.expect("assign");
  store.set_assignee(t3.id, Some(sup1)).await.expect("assign");
  store.set_status(t2.id, Some(TicketStatus::Answered), T0 + 250).await.expect("status");
  store.set_status(t4.id, Some(TicketStatus::Closed), T0 + 450).await.expect("status");
  // The normal path first: the unfiltered queue returns every ticket.
  assert_eq!(ticket_ids(&store, None, None, None).await, vec![t4.id, t3.id, t2.id, t1.id], "the whole queue, newest activity first");
  assert_eq!(ticket_ids(&store, Some(TicketStatus::Open), None, None).await, vec![t3.id, t1.id]);
  assert_eq!(ticket_ids(&store, Some(TicketStatus::Answered), None, None).await, vec![t2.id]);
  assert_eq!(ticket_ids(&store, Some(TicketStatus::Closed), None, None).await, vec![t4.id]);
  assert_eq!(ticket_ids(&store, None, Some(sup1), None).await, vec![t3.id, t1.id]);
  assert_eq!(ticket_ids(&store, None, Some(sup2), None).await, vec![t2.id]);
  assert_eq!(ticket_ids(&store, None, None, Some(opener1)).await, vec![t2.id, t1.id]);
  assert_eq!(ticket_ids(&store, None, None, Some(opener2)).await, vec![t4.id, t3.id]);
  assert_eq!(ticket_ids(&store, Some(TicketStatus::Open), None, Some(opener1)).await, vec![t1.id], "the filters combine");
  assert_eq!(ticket_ids(&store, None, Some(sup2), Some(opener2)).await, Vec::<i64>::new(), "each filter returns only its rows");
  // The status change carried its time.
  let answered = store.thread(t2.id).await.expect("read").expect("exists");
  assert_eq!(answered.status, Some(TicketStatus::Answered));
  assert_eq!(answered.status_at, Some(T0 + 250));
  assert_eq!(answered.assignee_id, Some(sup2));
  // Pagination.
  let empty = store.list_tickets(&TicketFilter
    {
    status: None,
    assignee_id: None,
    unassigned: false,
    author_id: None,
    page: 2,
    per_page: 3,
    include_deleted: false,
    }).await.expect("queue");
  assert_eq!(empty.len(), 1, "the 4th ticket is on page 2 of 3");
  }

#[tokio::test]
async fn discuss_post_count_and_event_posts()
  {
  let (store, url) = store("post-count").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "counts", "first", T0)).await.expect("thread");
  let post2 = store.add_post(&reply(thread.id, alice, "second", T0 + 100)).await.expect("post");
  assert_eq!(store.thread(thread.id).await.expect("read").expect("exists").post_count, 2);
  // An event post does not count as conversation, but the activity time
  // moves (SPEC §26.5).
  let status1 = store.add_post(&event(thread.id, T0 + 200)).await.expect("event");
  let after = store.thread(thread.id).await.expect("read").expect("exists");
  assert_eq!(after.post_count, 2, "an event post is not a post");
  assert_eq!(after.last_post_at, T0 + 200, "an event post bumps last_post_at");
  let older_event = store.add_post(&event(thread.id, T0 + 50)).await.expect("event");
  assert_eq!(store.thread(thread.id).await.expect("read").expect("exists").last_post_at, T0 + 200, "last_post_at never moves back");
  let posts = store.posts(thread.id, 1, 25).await.expect("posts");
  assert_eq!(posts.len(), 4);
  assert_eq!(posts[2].kind, PostKind::Event);
  assert_eq!(posts[2].event.as_deref(), Some("{\"kind\":\"status\",\"to\":\"answered\"}"));
  // Pages of two: the last page holds the rest.
  assert_eq!(store.posts(thread.id, 1, 2).await.expect("posts").len(), 2);
  assert_eq!(store.posts(thread.id, 2, 2).await.expect("posts").len(), 2);
  assert_eq!(store.posts(thread.id, 3, 2).await.expect("posts").len(), 0);
  // The permalink page: two posts before it means page 2 of two.
  assert_eq!(store.post_page(posts[0].id, 2).await.expect("page"), (thread.id, 1));
  assert_eq!(store.post_page(post2.id, 2).await.expect("page"), (thread.id, 1));
  assert_eq!(store.post_page(status1.id, 2).await.expect("page"), (thread.id, 2));
  assert_eq!(store.post_page(older_event.id, 2).await.expect("page"), (thread.id, 2));
  assert!(matches!(store.post_page(99_999, 2).await, Err(ovms_store::StoreError::NotFound)));
  // Editing keeps the body and marks the edit.
  let edited = store.edit_post(post2.id, "second, edited", alice, T0 + 300).await.expect("edit");
  assert_eq!(edited.body, "second, edited");
  assert_eq!(edited.edited_at, Some(T0 + 300));
  assert_eq!(edited.edited_by, Some(alice));
  // Hiding and unhiding.
  store.hide_post(post2.id, alice).await.expect("hide");
  assert!(store.post(post2.id).await.expect("read").expect("exists").hidden);
  store.unhide_post(post2.id).await.expect("unhide");
  assert!(!store.post(post2.id).await.expect("read").expect("exists").hidden);
  assert!(matches!(store.unhide_post(99_999).await, Err(ovms_store::StoreError::NotFound)));
  }

#[tokio::test]
async fn discuss_mark_read_never_moves_back_and_clears_mailed()
  {
  let (store, url) = store("mark-read").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let reader = user(&core, "reader").await;
  let thread = store.create_thread(&forum_thread(alice, "read", "one", T0)).await.expect("thread");
  let post2 = store.add_post(&reply(thread.id, alice, "two", T0 + 100)).await.expect("post");
  let post3 = store.add_post(&reply(thread.id, alice, "three", T0 + 200)).await.expect("post");
  assert_eq!(store.last_read(reader, thread.id).await.expect("last read"), None);
  // A mail sent with no visit yet: the marker row is created, nothing is
  // read, and `mailed` is set (SPEC §26.6).
  store.set_mailed(reader, thread.id).await.expect("mail");
  assert_eq!(store.last_read(reader, thread.id).await.expect("last read"), None);
  assert_eq!(mailed_flag(&url, reader, thread.id).await, 1);
  // Viewing the page moves the marker to the last post shown and clears
  // the mail flag.
  store.mark_read(reader, thread.id, post3.id).await.expect("read");
  assert_eq!(store.last_read(reader, thread.id).await.expect("last read"), Some(post3.id));
  assert_eq!(mailed_flag(&url, reader, thread.id).await, 0);
  // Another mail, then a re-read of an older page: the marker stays at
  // `post3` and the flag clears again.
  store.set_mailed(reader, thread.id).await.expect("mail");
  assert_eq!(mailed_flag(&url, reader, thread.id).await, 1);
  store.mark_read(reader, thread.id, post2.id).await.expect("older read");
  assert_eq!(store.last_read(reader, thread.id).await.expect("last read"), Some(post3.id), "the marker never moves back");
  assert_eq!(mailed_flag(&url, reader, thread.id).await, 0, "viewing always clears mailed");
  store.mark_read(reader, thread.id, post3.id).await.expect("read");
  assert_eq!(mailed_flag(&url, reader, thread.id).await, 0);
  }

#[tokio::test]
async fn discuss_unread_count()
  {
  let (store, url) = store("unread").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let reader = user(&core, "reader").await;
  let stranger = user(&core, "stranger").await;
  let thread = store.create_thread(&forum_thread(alice, "unread", "one", T0)).await.expect("thread");
  let post2 = store.add_post(&reply(thread.id, alice, "two", T0 + 100)).await.expect("post");
  let post3 = store.add_post(&reply(thread.id, alice, "three", T0 + 200)).await.expect("post");
  let post1 = store.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  // No marker row: everything is unread.
  assert_eq!(store.unread_count(reader, thread.id).await.expect("unread"), 3);
  assert_eq!(store.unread_count(stranger, thread.id).await.expect("unread"), 3);
  store.mark_read(reader, thread.id, post2.id).await.expect("read");
  assert_eq!(store.unread_count(reader, thread.id).await.expect("unread"), 1, "only the newest post is unread");
  assert_eq!(store.unread_count(stranger, thread.id).await.expect("unread"), 3, "the other reader is untouched");
  // A marker that does not move back keeps the count.
  store.mark_read(reader, thread.id, post1.id).await.expect("older read");
  assert_eq!(store.unread_count(reader, thread.id).await.expect("unread"), 1);
  store.mark_read(reader, thread.id, post3.id).await.expect("read");
  assert_eq!(store.unread_count(reader, thread.id).await.expect("unread"), 0);
  // The author has read nothing by their own marker, not by the posts.
  assert_eq!(store.unread_count(alice, thread.id).await.expect("unread"), 3);
  }

#[tokio::test]
async fn discuss_follow_and_queue_followers()
  {
  let (store, url) = store("follows").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "follow", "one", T0)).await.expect("thread");
  assert!(store.thread_followers(thread.id).await.expect("followers").is_empty());
  store.follow_thread(alice, thread.id, T0).await.expect("follow");
  store.follow_thread(alice, thread.id, T0 + 1).await.expect("follow again");
  assert_eq!(store.thread_followers(thread.id).await.expect("followers"), vec![alice], "following twice is one row");
  store.follow_thread(bob, thread.id, T0 + 2).await.expect("follow");
  assert_eq!(store.thread_followers(thread.id).await.expect("followers"), vec![alice, bob]);
  store.unfollow_thread(alice, thread.id).await.expect("unfollow");
  assert_eq!(store.thread_followers(thread.id).await.expect("followers"), vec![bob]);
  // Unfollowing again is fine (the one-click unsubscribe of a mail whose
  // thread already went).
  store.unfollow_thread(alice, thread.id).await.expect("unfollow again");
  assert_eq!(store.thread_followers(thread.id).await.expect("followers"), vec![bob]);
  // The support queue.
  assert!(store.queue_followers().await.expect("queue").is_empty());
  store.follow_queue(alice, T0).await.expect("queue follow");
  store.follow_queue(bob, T0).await.expect("queue follow");
  store.follow_queue(alice, T0 + 1).await.expect("queue follow again");
  assert_eq!(store.queue_followers().await.expect("queue"), vec![alice, bob], "one row per engineer");
  assert_eq!(store.thread_followers(thread.id).await.expect("followers"), vec![bob], "a queue follow is not a thread follow");
  store.unfollow_queue(bob).await.expect("queue unfollow");
  assert_eq!(store.queue_followers().await.expect("queue"), vec![alice]);
  // The mail settings the follows ride on (SPEC §26.6).
  let defaults = store.settings(alice).await.expect("settings");
  assert!(defaults.forum_mail, "forum mail is on by default");
  assert!(defaults.queue_mail, "queue mail is on by default");
  assert_eq!(defaults.muted_until, None);
  store.set_settings(alice, &NewSettings
    {
    forum_mail: false,
    queue_mail: true,
    category_mail: None,
    }).await.expect("set");
  let set = store.settings(alice).await.expect("settings");
  assert!(!set.forum_mail);
  assert!(set.queue_mail);
  store.set_settings(alice, &NewSettings
    {
    forum_mail: true,
    queue_mail: false,
    category_mail: None,
    }).await.expect("set");
  assert!(store.settings(alice).await.expect("settings").forum_mail);
  // The settings are per user: Bob never touched his, so his are the
  // defaults while Alice's queue mail is off.
  let bobs = store.settings(bob).await.expect("settings");
  assert!(bobs.forum_mail);
  assert!(bobs.queue_mail);
  }

#[tokio::test]
async fn discuss_attach_only_own_unattached()
  {
  let (store, url) = store("attach-own").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "files", "one", T0)).await.expect("thread");
  let post = store.add_post(&reply(thread.id, alice, "with files", T0 + 100)).await.expect("post");
  let a1 = store.add_attachment(&upload(alice, &sha(1), 100, T0, None, None)).await.expect("upload");
  let a2 = store.add_attachment(&upload(alice, &sha(2), 200, T0, None, None)).await.expect("upload");
  let b1 = store.add_attachment(&upload(bob, &sha(3), 300, T0, None, None)).await.expect("upload");
  // The normal path first: the row came back with its fields.
  let stored: Attachment = store.attachment(a1.id).await.expect("read").expect("exists");
  assert_eq!(stored.sha256, sha(1));
  assert_eq!(stored.uploader_id, Some(alice));
  assert_eq!(stored.post_id, None, "an upload waits for its post");
  assert_eq!(stored.thread_id, None);
  assert_eq!(stored.size, 100);
  assert_eq!(stored.width, Some(10));
  // Alice asks for her two and Bob's one: only her own unattached rows go.
  let attached = store.attach_to_post(alice, &[a1.id, a2.id, b1.id], post.id, thread.id).await.expect("attach");
  assert_eq!(attached, 2, "only the uploader's rows are attached");
  assert_eq!(store.attachment(a1.id).await.expect("read").expect("exists").post_id, Some(post.id));
  assert_eq!(store.attachment(a2.id).await.expect("read").expect("exists").post_id, Some(post.id));
  assert_eq!(store.attachment(b1.id).await.expect("read").expect("exists").post_id, None, "Bob's upload is untouched");
  // An attached row is never attached twice.
  let again = store.attach_to_post(alice, &[a1.id], post.id, thread.id).await.expect("attach");
  assert_eq!(again, 0);
  // Bob can attach his own upload to his own post.
  let post2 = store.add_post(&reply(thread.id, bob, "my file", T0 + 200)).await.expect("post");
  let own = store.attach_to_post(bob, &[b1.id], post2.id, thread.id).await.expect("attach");
  assert_eq!(own, 1);
  assert_eq!(store.attachment(b1.id).await.expect("read").expect("exists").post_id, Some(post2.id));
  // An empty list attaches nothing and costs nothing.
  let none = store.attach_to_post(alice, &[], post.id, thread.id).await.expect("attach");
  assert_eq!(none, 0);
  }

#[tokio::test]
async fn discuss_unused_attachments_and_dedup_reference()
  {
  let (store, url) = store("attach-unused").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "dedup", "one", T0)).await.expect("thread");
  let post = store.add_post(&reply(thread.id, alice, "with a file", T0 + 100)).await.expect("post");
  // Two rows share one file (de-duplicated by content, SPEC §26.8); one
  // is used in a post, one still waits.
  let waiting = store.add_attachment(&upload(alice, &sha(7), 500, T0, None, None)).await.expect("upload");
  let used = store.add_attachment(&upload(alice, &sha(7), 500, T0, Some(thread.id), Some(post.id))).await.expect("upload");
  let other_file = store.add_attachment(&upload(alice, &sha(8), 10, T0 + 500, None, None)).await.expect("upload");
  let unused = store.unused_attachments_before(T0 + 2000).await.expect("unused");
  let unused_ids: Vec<i64> = unused.iter().map(|row: &Attachment| row.id).collect();
  assert_eq!(unused_ids, vec![waiting.id, other_file.id], "only uploads with no post are unused");
  assert!(store.unused_attachments_before(T0).await.expect("unused").is_empty(), "nothing before the first upload");
  // Deleting one row of a shared file leaves the file referenced.
  assert_eq!(store.delete_attachment(waiting.id).await.expect("delete"), Some(true), "the same sha256 is still referenced");
  assert_eq!(store.attachment(waiting.id).await.expect("read"), None);
  assert_eq!(store.attachment(used.id).await.expect("read").expect("exists").sha256, sha(7));
  // Deleting the last row of a file says so: the caller deletes the file.
  assert_eq!(store.delete_attachment(used.id).await.expect("delete"), Some(false), "the last row went");
  assert_eq!(store.delete_attachment(used.id).await.expect("delete"), None, "the row is already gone");
  assert_eq!(store.attachment(other_file.id).await.expect("read").expect("exists").sha256, sha(8));
  }

#[tokio::test]
async fn discuss_quota_and_hourly_counts()
  {
  let (store, url) = store("quota").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "quota", "one", T0)).await.expect("thread");
  let _post = store.add_post(&reply(thread.id, alice, "with files", T0)).await.expect("post");
  let first = store.add_attachment(&upload(alice, &sha(1), 100, T0, None, None)).await.expect("upload");
  let second = store.add_attachment(&upload(alice, &sha(2), 250, T0 + 1000, None, None)).await.expect("upload");
  let third = store.add_attachment(&upload(alice, &sha(3), 50, T0 + 3_600_000, None, None)).await.expect("upload");
  assert_eq!(store.uploader_bytes(alice).await.expect("bytes"), 400, "the quota sums every upload");
  assert_eq!(store.uploads_since(alice, T0).await.expect("uploads"), 3);
  assert_eq!(store.uploads_since(alice, T0 + 1000).await.expect("uploads"), 2, "the hourly count starts at the hour");
  assert_eq!(store.uploads_since(alice, T0 + 2 * 3_600_000).await.expect("uploads"), 0);
  // The counts are per account.
  assert_eq!(store.uploader_bytes(bob).await.expect("bytes"), 0);
  assert_eq!(store.uploads_since(bob, T0).await.expect("uploads"), 0);
  // Deleted uploads leave both counts.
  store.delete_attachment(first.id).await.expect("delete");
  store.delete_attachment(second.id).await.expect("delete");
  store.delete_attachment(third.id).await.expect("delete");
  assert_eq!(store.uploader_bytes(alice).await.expect("bytes"), 0);
  assert_eq!(store.uploads_since(alice, T0).await.expect("uploads"), 0);
  }

#[tokio::test]
async fn discuss_delete_user_tickets_and_anonymise_posts()
  {
  let (store, url) = store("account-removal").await;
  let core = core(&url).await;
  let opener = user(&core, "opener").await;
  let other = user(&core, "other").await;
  // The opener's two tickets, one forum thread, and a post in someone
  // else's ticket.
  let t1 = store.create_thread(&ticket(opener, "first ticket", T0 + 100)).await.expect("t1");
  let t2 = store.create_thread(&ticket(opener, "second ticket", T0 + 200)).await.expect("t2");
  let forum = store.create_thread(&forum_thread(opener, "my thread", "hello", T0 + 300)).await.expect("forum");
  let t3 = store.create_thread(&ticket(other, "not mine", T0 + 400)).await.expect("t3");
  let in_t1 = store.add_post(&reply(t1.id, opener, "more detail", T0 + 150)).await.expect("post");
  let in_t3 = store.add_post(&reply(t3.id, opener, "me too", T0 + 450)).await.expect("post");
  let in_forum = store.add_post(&reply(forum.id, opener, "and again", T0 + 350)).await.expect("post");
  // Attachments: one file only in t1, one file shared between t2 and the
  // forum thread.
  let only_t1 = store.add_attachment(&upload(opener, &sha(1), 10, T0, Some(t1.id), None)).await.expect("upload");
  let in_t2 = store.add_attachment(&upload(opener, &sha(2), 20, T0, Some(t2.id), None)).await.expect("upload");
  let forum_upload = store.add_attachment(&upload(opener, &sha(2), 20, T0, Some(forum.id), None)).await.expect("upload");
  // The tickets go, with their posts and attachment rows; the returned
  // hashes are the files whose last row went (SPEC §9.1).
  let gone = store.delete_user_tickets(opener).await.expect("delete tickets");
  assert_eq!(gone, vec![sha(1)], "the shared file is still referenced by the forum row");
  assert_eq!(store.thread(t1.id).await.expect("read"), None);
  assert_eq!(store.thread(t2.id).await.expect("read"), None);
  assert_eq!(store.thread(t3.id).await.expect("read").expect("other's ticket stays").author_id, Some(other));
  assert_eq!(store.attachment(only_t1.id).await.expect("read"), None, "the ticket's attachment rows went");
  assert_eq!(store.attachment(in_t2.id).await.expect("read"), None);
  assert_eq!(store.attachment(forum_upload.id).await.expect("read").expect("the forum row stays").sha256, sha(2));
  assert_eq!(store.post(in_t1.id).await.expect("read"), None, "the ticket's posts went");
  // The surviving posts keep a name: deleted user (SPEC §9.1).
  store.anonymise_user_posts(opener).await.expect("anonymise");
  let survivor = store.post(in_t3.id).await.expect("read").expect("a post in another's ticket stays");
  assert_eq!(survivor.author_id, None);
  assert_eq!(survivor.author_name, "deleted user");
  let forum_post = store.post(in_forum.id).await.expect("read").expect("exists");
  assert_eq!(forum_post.author_id, None);
  assert_eq!(forum_post.author_name, "deleted user");
  let thread_row = store.thread(forum.id).await.expect("read").expect("the forum thread stays");
  assert_eq!(thread_row.author_id, None);
  assert_eq!(thread_row.author_name, "deleted user");
  // The other user's own words are untouched.
  let other_post = store.add_post(&reply(t3.id, other, "still mine", T0 + 500)).await.expect("post");
  assert_eq!(store.post(other_post.id).await.expect("read").expect("exists").author_id, Some(other));
  // A user with no tickets deletes nothing.
  let stranger = user(&core, "stranger").await;
  assert!(store.delete_user_tickets(stranger).await.expect("delete").is_empty());
  }

#[tokio::test]
async fn discuss_moderator_post_created_reviewed()
  {
  let (store, url) = store("reviewed").await;
  let core = core(&url).await;
  let author = user(&core, "author").await;
  let moderator = user(&core, "moderator").await;
  // An ordinary thread: the first post is not reviewed (SPEC §26.7).
  let plain = store.create_thread(&forum_thread(author, "plain", "hello", T0)).await.expect("thread");
  let first = store.post(plain.id).await.expect("read").expect("exists");
  assert_eq!(first.reviewed_by, None);
  assert_eq!(first.reviewed_at, None);
  // A thread opened by a moderator is created reviewed.
  let mod_thread = store.create_thread(&NewThread
    {
    reviewed: Some(moderator),
    ..forum_thread(moderator, "by mod", "hello", T0)
    }).await.expect("thread");
  let mod_first = store.post(mod_thread.id).await.expect("read").expect("exists");
  assert_eq!(mod_first.reviewed_by, Some(moderator));
  assert_eq!(mod_first.reviewed_at, Some(T0));
  // An ordinary reply stays in the queue.
  let queue = store.add_post(&reply(plain.id, author, "from the author", T0 + 100)).await.expect("post");
  assert_eq!(queue.reviewed_by, None);
  assert_eq!(queue.reviewed_at, None);
  // A post by a moderator is created reviewed: the caller passes the mark.
  let marked = store.add_post(&NewPost
    {
    reviewed: Some(moderator),
    ..reply(plain.id, moderator, "from the moderator", T0 + 200)
    }).await.expect("post");
  assert_eq!(marked.reviewed_by, Some(moderator));
  assert_eq!(marked.reviewed_at, Some(T0 + 200));
  // An event post is created reviewed whatever the caller passes (SPEC
  // §26.7): nothing to review in a status change.
  let status = store.add_post(&event(plain.id, T0 + 300)).await.expect("event");
  assert_eq!(status.reviewed_at, Some(T0 + 300), "an event post is created already reviewed");
  // An event with a named reviewer keeps the name.
  let granted = store.add_post(&NewPost
    {
    reviewed: Some(moderator),
    ..event(plain.id, T0 + 400)
    }).await.expect("event");
  assert_eq!(granted.reviewed_by, Some(moderator));
  assert_eq!(granted.reviewed_at, Some(T0 + 400));
  // The queue reads the unreviewed posts oldest first (SPEC §26.7).
  let pool = raw_pool(&url).await;
  let unreviewed: Vec<i64> = sqlx::query("SELECT id FROM discuss_posts WHERE reviewed_at IS NULL ORDER BY id").fetch_all(&pool).await.expect("queue rows").iter().filter_map(|row| row.try_get::<i64, _>("id").ok()).collect();
  assert_eq!(unreviewed, vec![first.id, queue.id]);
  pool.close().await;
  }

/// SPEC §26.6: `mailed` reads the flag `set_mailed` writes, and
/// `category_followers` reads the category follows.
#[tokio::test]
async fn mailed_and_category_followers()
  {
  let (store, url) = store("mail-reads").await;
  let core = core(&url).await;
  let author = user(&core, "mailer").await;
  let follower = user(&core, "follower").await;
  let thread = store.create_thread(&forum_thread(author, "mail reads", "body text", T0)).await.expect("thread");
  assert!(!store.mailed(follower, thread.id).await.expect("read"), "no row reads as not mailed");
  store.set_mailed(follower, thread.id).await.expect("set");
  assert!(store.mailed(follower, thread.id).await.expect("read"), "set_mailed sets the flag");
  store.mark_read(follower, thread.id, 1).await.expect("read");
  assert!(!store.mailed(follower, thread.id).await.expect("read"), "mark_read clears the flag");
  // A category follow is its own row: the reader reads it back, and a
  // second follow stays one row. The category has to exist: the follow
  // references it.
  let pool = raw_pool(&url).await;
  sqlx::query("INSERT INTO discuss_categories (id, slug, title) VALUES (7, 'general', 'General')").execute(&pool).await.expect("category");
  store.follow_category(follower, 7, T0).await.expect("follow");
  store.follow_category(follower, 7, T0 + 1).await.expect("follow again");
  assert_eq!(store.category_followers(7).await.expect("followers"), vec![follower]);
  assert!(store.category_followers(8).await.expect("other").is_empty(), "another category has no followers");
  }

/// SPEC §26.5: the auto-close sweep reads the answered tickets whose
/// `status_at` is older than the cutoff, and no other ticket.
#[tokio::test]
async fn answered_before_is_the_auto_close_input()
  {
  let (store, url) = store("answered-before").await;
  let core = core(&url).await;
  let author = user(&core, "closer").await;
  let old = store.create_thread(&ticket(author, "old answered", T0)).await.expect("thread");
  store.set_status(old.id, Some(TicketStatus::Answered), T0).await.expect("status");
  let fresh = store.create_thread(&ticket(author, "fresh answered", T0 + 1)).await.expect("thread");
  store.set_status(fresh.id, Some(TicketStatus::Answered), T0 + 10_000).await.expect("status");
  let open = store.create_thread(&ticket(author, "still open", T0 + 2)).await.expect("thread");
  let due = store.answered_before(T0 + 5_000).await.expect("sweep");
  assert_eq!(due.iter().map(|thread| thread.id).collect::<Vec<_>>(), vec![old.id]);
  let _ = open;
  }

/// A row count from the raw pool.
async fn rows(url: &str, sql: &str) -> i64
  {
  let pool = raw_pool(url).await;
  let count: i64 = sqlx::query_scalar(sql).fetch_one(&pool).await.expect("count");
  pool.close().await;
  count
  }

/// SPEC §9.1: removing an account deletes the user's follows and read
/// markers, and the tickets the user opened with all their posts and
/// attachment rows. Another user's ticket, and the user's reply in it,
/// stay.
#[tokio::test]
async fn user_delete_removes_follows_markers_and_opened_tickets()
  {
  let (store, url) = store("removal-tickets").await;
  let core = core(&url).await;
  let owner = user(&core, "owner").await;
  let other = user(&core, "other").await;
  let opened = store.create_thread(&ticket(owner, "my ticket", T0)).await.expect("ticket");
  let post = store.add_post(&reply(opened.id, owner, "more detail", T0 + 1)).await.expect("post");
  store.index_post(&post).await.expect("index");
  let file = store.add_attachment(&upload(owner, &sha(1), 12, T0, Some(opened.id), Some(post.id))).await.expect("file");
  store.follow_thread(owner, opened.id, T0).await.expect("follow");
  store.mark_read(owner, opened.id, post.id).await.expect("read");
  // The other user's ticket must survive, including the owner's reply in
  // it: the removal deletes the tickets the user opened, not every ticket
  // the user wrote in.
  let theirs = store.create_thread(&ticket(other, "their ticket", T0)).await.expect("theirs");
  let reply_in = store.add_post(&reply(theirs.id, owner, "a reply", T0 + 2)).await.expect("reply");
  store.follow_thread(other, theirs.id, T0).await.expect("their follow");
  // The normal path ran: the rows exist before the removal.
  assert_eq!(rows(&url, "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows").await, 2);
  assert_eq!(rows(&url, "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_reads").await, 1);
  let deleted = core.delete_user(owner).await.expect("delete");
  assert_eq!(deleted.files, vec![file.sha256]);
  assert!(store.thread(opened.id).await.expect("read").is_none(), "the opened ticket is gone");
  assert!(store.post(post.id).await.expect("read").is_none(), "its posts are gone");
  assert!(store.attachment(file.id).await.expect("read").is_none(), "its attachment rows are gone");
  assert_eq!(rows(&url, &format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_search WHERE rowid = {}", post.id)).await, 0, "the search row of a deleted post goes");
  assert_eq!(rows(&url, "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows").await, 1, "only the other user's follow stays");
  assert_eq!(rows(&url, "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_reads").await, 0, "the read markers are gone");
  let kept = store.thread(theirs.id).await.expect("read").expect("their ticket stays");
  assert_eq!(kept.author_id, Some(other));
  let kept_reply = store.post(reply_in.id).await.expect("read").expect("the reply stays");
  assert_eq!(kept_reply.author_name, "deleted user");
  assert!(kept_reply.author_id.is_none(), "the reply keeps no author id");
  }

/// SPEC §9.1: the user's forum posts and threads stay, shown as
/// `deleted user`.
#[tokio::test]
async fn user_delete_keeps_forum_posts_as_deleted_user()
  {
  let (store, url) = store("removal-forum").await;
  let core = core(&url).await;
  let author = user(&core, "author").await;
  let reader = user(&core, "reader").await;
  let thread = store.create_thread(&forum_thread(author, "a question", "the body", T0)).await.expect("thread");
  let post = store.add_post(&reply(thread.id, author, "and more", T0 + 1)).await.expect("post");
  let answer = store.add_post(&reply(thread.id, reader, "an answer", T0 + 2)).await.expect("answer");
  core.delete_user(author).await.expect("delete");
  let kept = store.thread(thread.id).await.expect("read").expect("the thread stays");
  assert!(kept.author_id.is_none());
  assert_eq!(kept.author_name, "deleted user");
  let kept_post = store.post(post.id).await.expect("read").expect("the post stays");
  assert!(kept_post.author_id.is_none());
  assert_eq!(kept_post.author_name, "deleted user");
  let kept_answer = store.post(answer.id).await.expect("read").expect("the other post stays");
  assert_eq!(kept_answer.author_id, Some(reader), "another author's post is untouched");
  }

/// SPEC §9.1 and §26.8: uploads not used in a post are deleted, and the
/// sha256 list names every file whose last attachment row went.
#[tokio::test]
async fn user_delete_removes_unused_uploads_and_orphan_files()
  {
  let (store, url) = store("removal-uploads").await;
  let core = core(&url).await;
  let owner = user(&core, "owner").await;
  let ticket = store.create_thread(&ticket(owner, "with a log", T0)).await.expect("ticket");
  let post = store.add_post(&reply(ticket.id, owner, "see attached", T0 + 1)).await.expect("post");
  let used = store.add_attachment(&upload(owner, &sha(2), 20, T0, Some(ticket.id), Some(post.id))).await.expect("used");
  let unused = store.add_attachment(&upload(owner, &sha(3), 30, T0, None, None)).await.expect("unused");
  assert!(store.attachment(unused.id).await.expect("read").is_some(), "the upload exists before the removal");
  let deleted = core.delete_user(owner).await.expect("delete");
  assert!(store.attachment(unused.id).await.expect("read").is_none(), "an unused upload is deleted");
  assert!(store.attachment(used.id).await.expect("read").is_none(), "the ticket's attachment row is deleted with the ticket");
  let mut files = deleted.files.clone();
  files.sort();
  assert_eq!(files, vec![sha(2), sha(3)], "both files lost their last row");
  }

/// SPEC §26.8: a file still attached to another post is not in the list,
/// so the caller keeps it on disk.
#[tokio::test]
async fn user_delete_keeps_shared_file_used_by_other_post()
  {
  let (store, url) = store("removal-shared").await;
  let core = core(&url).await;
  let owner = user(&core, "owner").await;
  let other = user(&core, "other").await;
  let mine = store.create_thread(&ticket(owner, "mine", T0)).await.expect("ticket");
  let mine_post = store.add_post(&reply(mine.id, owner, "log", T0 + 1)).await.expect("post");
  let shared = sha(4);
  store.add_attachment(&upload(owner, &shared, 40, T0, Some(mine.id), Some(mine_post.id))).await.expect("mine");
  let theirs = store.create_thread(&ticket(other, "theirs", T0)).await.expect("ticket");
  let their_post = store.add_post(&reply(theirs.id, other, "same log", T0 + 1)).await.expect("post");
  let kept = store.add_attachment(&upload(other, &shared, 40, T0, Some(theirs.id), Some(their_post.id))).await.expect("theirs");
  let deleted = core.delete_user(owner).await.expect("delete");
  assert!(!deleted.files.contains(&shared), "a file another post still uses stays: {deleted:?}");
  assert!(store.attachment(kept.id).await.expect("read").is_some(), "the other post's attachment row stays");
  }

// forum API (round fapi)

#[tokio::test]
async fn category_slug_is_unique_in_the_tree()
  {
  let (store, _url) = store("category-slug").await;
  let first = store.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "charging".to_string(),
    title: "Charging".to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");
  let duplicate = store.add_category(&ovms_store::NewCategory
    {
    parent_id: Some(first.id),
    slug: "charging".to_string(),
    title: "Again".to_string(),
    description: String::new(),
    position: 1,
    read_only: false,
    legacy_tid: None,
    }).await;
  assert!(matches!(duplicate, Err(ovms_store::StoreError::Conflict)), "a slug is unique in the whole tree: {duplicate:?}");
  let rows = store.categories().await.expect("list");
  assert_eq!(rows.len(), 1, "{rows:?}");
  }

#[tokio::test]
async fn forum_search_finds_an_indexed_post()
  {
  let (store, _url) = store("forum-search").await;
  let core = core(&_url).await;
  let author = user(&core, "finder").await;
  let thread = store.create_thread(&forum_thread(author, "Search me", "The word xylophone is here.", T0)).await.expect("thread");
  let post = store.posts(thread.id, 1, 1).await.expect("posts").into_iter().next().expect("post");
  store.index_post(&post).await.expect("index");
  let (hits, total) = store.search_forum("xylophone", 0, 10).await.expect("search");
  assert_eq!(hits.len(), 1, "{hits:?}");
  assert_eq!(total, 1);
  assert_eq!(hits[0].post_id, post.id);
  store.unindex_post(post.id).await.expect("unindex");
  let (gone, gone_total) = store.search_forum("xylophone", 0, 10).await.expect("search");
  assert!(gone.is_empty(), "an unindexed post leaves search: {gone:?}");
  assert_eq!(gone_total, 0);
  // A query that holds FTS5 operators is a search for those characters, not a
  // syntax error (review RC-10).
  let (quoted, _) = store.search_forum("foo\"bar*", 0, 10).await.expect("a quoted query never fails");
  assert!(quoted.is_empty(), "nothing matches the operators: {quoted:?}");
  }


/// SPEC 26.11 "Size": an imported post keeps the import's size limit when
/// the import appends its image links; a normal post keeps 32 KiB.
#[tokio::test]
async fn append_to_an_imported_post_keeps_the_import_limit()
  {
  let (store, url) = store("append-import").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let big = "x".repeat(40 * 1024);
  let mut imported = forum_thread(alice, "imported", &big, T0);
  imported.legacy_nid = Some(7);
  let thread = store.create_thread(&imported).await.expect("imported thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.append_post_body(first, "\n\n[image.png](/api/v2/attachments/1)").await.expect("the import may add links to a long imported body");
  // SPEC §26.11 "Last activity": the import sets what Drupal shows as
  // "Last post". The UPDATE touches only that column.
  store.set_thread_last_post_at(thread.id, T0 + 5000).await.expect("last activity");
  let moved = store.thread(thread.id).await.expect("read").expect("exists");
  assert_eq!(moved.last_post_at, T0 + 5000, "last_post_at is what the import set");
  assert_eq!(moved.post_count, thread.post_count, "nothing else changes");
  assert_eq!(moved.title, thread.title);
  let err = store.set_thread_last_post_at(thread.id + 1000, T0).await.expect_err("no such thread");
  assert!(matches!(err, ovms_store::StoreError::NotFound));
  let mut comment = reply(thread.id, alice, &big, T0 + 1000);
  comment.legacy_cid = Some(9);
  let comment = store.add_post(&comment).await.expect("imported comment");
  store.append_post_body(comment.id, "\n\n[image.png](/api/v2/attachments/2)").await.expect("and to a long imported comment");
  let normal = store.create_thread(&forum_thread(alice, "normal", &"y".repeat(32 * 1024 - 8), T0 + 2000)).await.expect("normal thread");
  let normal_first = store.posts(normal.id, 1, 25).await.expect("posts")[0].id;
  assert!(matches!(store.append_post_body(normal_first, "\n\n[image.png](/api/v2/attachments/3)").await, Err(ovms_store::StoreError::Invalid(_))), "a normal post stays at 32 KiB");
  }

/// `ForumCategory.latest` is the thread of the category or a descendant with
/// the greatest `last_post_at` (SPEC §26.12), not the newest thread by id or
/// by `created_at`. The old query ordered by post id, so an older thread
/// whose activity was set later would lose.
#[tokio::test]
async fn category_latest_follows_last_post_at()
  {
  let (store, _url) = store("category-latest").await;
  let core = core(&_url).await;
  let alice = user(&core, "alice").await;
  let parent = store.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "parent".into(),
    title: "Parent".into(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("parent");
  let child = store.add_category(&ovms_store::NewCategory
    {
    parent_id: Some(parent.id),
    slug: "child".into(),
    title: "Child".into(),
    description: String::new(),
    position: 1,
    read_only: false,
    legacy_tid: None,
    }).await.expect("child");
  // The newer thread, by id and by created_at, with the older activity.
  let mut newer = forum_thread(alice, "newer", "The newer thread.", T0 + 5000);
  newer.category_id = Some(parent.id);
  let newer = store.create_thread(&newer).await.expect("newer");
  // The older thread, in a descendant, whose activity was set later.
  let mut older = forum_thread(alice, "older", "The older thread.", T0);
  older.category_id = Some(child.id);
  let older = store.create_thread(&older).await.expect("older");
  store.set_thread_last_post_at(older.id, T0 + 9000).await.expect("activity");
  let (_threads, _posts, latest) = store.category_counts(parent.id).await.expect("counts");
  let latest = latest.expect("a latest row");
  assert_eq!(latest.thread_id, older.id, "latest follows last_post_at, not id or created_at");
  assert_eq!(latest.at, T0 + 9000);
  assert_ne!(latest.thread_id, newer.id);
  }

/// The moderation store round (SPEC §26.7): the review queue and its
/// visibility rules, the shared mark, the reports and the spam counts.
#[tokio::test]
async fn review_queue_reports_and_spam_counts()
  {
  let (store, url) = store("moderation").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;

  // The normal path: an unreviewed forum post is queued, oldest first.
  let one = store.create_thread(&forum_thread(alice, "one", "First.", T0)).await.expect("thread");
  let two = store.create_thread(&forum_thread(bob, "two", "Second.", T0 + 1)).await.expect("thread");
  let queued = store.review_next(0).await.expect("queue").expect("a post");
  assert_eq!(queued.post.id, store.posts(one.id, 1, 25).await.expect("posts")[0].id, "oldest first");
  assert_eq!(queued.thread.id, one.id);
  assert!(queued.previous.is_none());
  assert_eq!(store.review_remaining(0).await.expect("count"), 2);

  // `after` skips; past the last post the queue is empty.
  let next = store.review_next(queued.post.id).await.expect("queue").expect("a post");
  assert_eq!(next.post.id, store.posts(two.id, 1, 25).await.expect("posts")[0].id);
  assert_eq!(store.review_remaining(next.post.id).await.expect("count"), 0);
  assert!(store.review_next(next.post.id).await.expect("queue").is_none());

  // The mark is idempotent and keeps the first reviewer.
  store.review_mark(next.post.id, alice, T0 + 10).await.expect("mark");
  store.review_mark(next.post.id, bob, T0 + 20).await.expect("mark again");
  let marked = store.post(next.post.id).await.expect("post").expect("post");
  assert_eq!(marked.reviewed_by, Some(alice), "the first reviewer stays");
  assert_eq!(marked.reviewed_at, Some(T0 + 10));
  assert!(store.review_next(0).await.expect("queue").unwrap().post.id == queued.post.id);

  // A hidden post and a post of a hidden thread are not visible; a ticket
  // post is never in the queue.
  store.hide_post(next.post.id, alice).await.expect("hide");
  let mut ticket = forum_thread(bob, "ticket", "A ticket.", T0 + 2);
  ticket.kind = ThreadKind::Ticket;
  ticket.slug = String::new();
  let ticket = store.create_thread(&ticket).await.expect("ticket");
  assert_eq!(store.review_remaining(0).await.expect("count"), 1, "only the visible post is queued");
  let mut hidden_thread = forum_thread(bob, "hidden", "Hidden.", T0 + 3);
  hidden_thread.hidden = true;
  let _hidden_thread = store.create_thread(&hidden_thread).await.expect("hidden thread");
  assert_eq!(store.review_remaining(0).await.expect("count"), 1, "a hidden thread's post is not queued");
  let _ = ticket;

  // Reports: one per reporter, resolved once, listed by state.
  let visible = store.posts(one.id, 1, 25).await.expect("posts")[0].id;
  store.add_report(visible, bob, "Advertising", T0 + 30).await.expect("report");
  assert!(matches!(store.add_report(visible, bob, "Again", T0 + 31).await, Err(ovms_store::StoreError::Conflict)), "a second report by the same user is a conflict");
  store.add_report(visible, alice, "Spam", T0 + 32).await.expect("second reporter");
  let (open, total) = store.list_reports(true, 1, 50).await.expect("list");
  assert_eq!(total, 2);
  assert_eq!(open[0].reason, "Advertising", "oldest first");
  assert_eq!(open[0].reporter_name.as_deref(), Some("bob"));
  assert_eq!(open[0].thread_id, one.id);
  assert!(open[0].resolved_at.is_none());
  assert_eq!(store.open_report_count().await.expect("count"), 2);
  store.resolve_report(open[0].id, alice, T0 + 40).await.expect("resolve");
  store.resolve_report(open[0].id, bob, T0 + 41).await.expect("resolve again");
  let resolved = store.post(open[0].id).await; // just to keep the handle used
  let _ = resolved;
  let (resolved_rows, total) = store.list_reports(false, 1, 50).await.expect("resolved list");
  assert_eq!(total, 1);
  assert_eq!(resolved_rows[0].resolved_by, Some(alice), "the first resolver stays");
  assert_eq!(resolved_rows[0].resolved_name.as_deref(), Some("alice"));
  assert_eq!(store.open_report_count().await.expect("count"), 1);
  assert!(matches!(store.resolve_report(99999, alice, T0).await, Err(ovms_store::StoreError::NotFound)));

  // The spam counts: the user's forum threads, posts and tickets.
  let counts = store.spam_counts(bob).await.expect("counts");
  assert_eq!(counts.threads, 2, "the two forum threads, the ticket counted separately");
  assert_eq!(counts.posts, 2, "the opening posts of the two forum threads");
  assert_eq!(counts.tickets, 1);
  }

/// SPEC §26.14: following a category sets `seen_at`, so the new-thread count
/// starts at 0; threads created after `seen_at` count, capped at 99; `seen`
/// resets the count; not following reads nothing.
#[tokio::test]
async fn category_follow_and_seen()
  {
  let (store, _url) = store("category-follow").await;
  let core = core(&_url).await;
  let alice = user(&core, "alice").await;
  let author = user(&core, "author").await;
  let category = store.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "charging".to_string(),
    title: "Charging".to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");

  // Not following reads nothing, and marking seen changes nothing.
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), None);
  store.mark_category_seen(alice, category.id, T0).await.expect("seen");
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), None, "seen on an unfollowed category changes nothing");

  // Following sets seen_at to now: a thread created before that does not count.
  let mut before = forum_thread(author, "before", "Before.", T0 - 1);
  before.category_id = Some(category.id);
  before.slug = "before".to_string();
  store.create_thread(&before).await.expect("thread");
  store.follow_category(alice, category.id, T0).await.expect("follow");
  assert!(store.follows_category(alice, category.id).await.expect("follows"));
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), Some(0), "following starts the count at 0");

  // A thread created after seen_at counts; one in another category does not.
  let mut after = forum_thread(author, "after", "After.", T0 + 1);
  after.category_id = Some(category.id);
  after.slug = "after".to_string();
  store.create_thread(&after).await.expect("thread");
  let other = store.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "other".to_string(),
    title: "Other".to_string(),
    description: String::new(),
    position: 1,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");
  let mut elsewhere = forum_thread(author, "elsewhere", "Elsewhere.", T0 + 2);
  elsewhere.category_id = Some(other.id);
  elsewhere.slug = "elsewhere".to_string();
  store.create_thread(&elsewhere).await.expect("thread");
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), Some(1));

  // seen resets the count; unfollowing is idempotent and clears it.
  store.mark_category_seen(alice, category.id, T0 + 3).await.expect("seen");
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), Some(0), "seen resets the count");
  store.unfollow_category(alice, category.id).await.expect("unfollow");
  store.unfollow_category(alice, category.id).await.expect("unfollow again");
  assert!(!store.follows_category(alice, category.id).await.expect("follows"));
  assert_eq!(store.category_new_thread_count(alice, category.id).await.expect("count"), None);
  }

/// SPEC §26.14: the digest queue keeps one row per (user, thread), and
/// clearing it after the digest is queued removes the rows and records
/// `digest_sent_at`, so a second sweep finds nothing.
#[tokio::test]
async fn category_queue_cleared_after_digest()
  {
  let (store, _url) = store("category-queue").await;
  let core = core(&_url).await;
  let alice = user(&core, "alice").await;
  let author = user(&core, "author").await;
  let category = store.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "charging".to_string(),
    title: "Charging".to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");
  store.follow_category(alice, category.id, T0).await.expect("follow");
  let mut first = forum_thread(author, "first", "First.", T0 + 1);
  first.category_id = Some(category.id);
  first.slug = "first".to_string();
  let first = store.create_thread(&first).await.expect("thread");
  store.queue_category_thread(alice, first.id, T0 + 1).await.expect("queue");
  store.queue_category_thread(alice, first.id, T0 + 2).await.expect("queue again");
  let queued = store.category_queue(alice).await.expect("queue");
  assert_eq!(queued.len(), 1, "queuing the same thread twice stays one row");
  assert!(!queued[0].dropped, "the thread is visible and the category followed");
  assert_eq!(queued[0].category_title, "Charging");
  assert_eq!(store.category_queue_users().await.expect("users"), vec![alice]);

  // A thread the user no longer follows is flagged for the digest to drop.
  store.unfollow_category(alice, category.id).await.expect("unfollow");
  assert!(store.category_queue(alice).await.expect("queue")[0].dropped, "no longer followed");

  // Clearing removes the rows and records the digest time.
  store.clear_category_queue(alice, T0 + 10).await.expect("clear");
  assert!(store.category_queue(alice).await.expect("queue").is_empty(), "the rows are gone");
  assert!(store.category_queue_users().await.expect("users").is_empty());
  let settings = store.settings(alice).await.expect("settings");
  assert_eq!(settings.digest_sent_at, Some(T0 + 10), "the digest time is recorded");
  }

/// SPEC §26.14: an edit keeps the old body as a revision and the search row
/// follows the new body.
#[tokio::test]
async fn post_edit_keeps_revision()
  {
  let (store, url) = store("edit-revision").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "edit-me", "The original\r\nline, with a café.", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].clone();
  let edited = store.edit_post_revision(first.id, "The revised\r\nline, still café.", alice, "alice", T0 + 5).await.expect("edit");
  store.index_post(&edited).await.expect("reindex");
  assert_eq!(edited.body, "The revised\r\nline, still café.");
  assert_eq!(edited.edited_by, Some(alice));
  assert_eq!(edited.edited_at, Some(T0 + 5));
  let revisions = store.post_revisions(first.id).await.expect("revisions");
  assert_eq!(revisions.len(), 1, "the old body is one revision");
  assert_eq!(revisions[0].body, "The original\r\nline, with a café.");
  assert_eq!(revisions[0].editor_name, "alice");
  let (hits, total) = store.search_forum("revised", 0, 25).await.expect("search");
  assert_eq!(total, 1, "the new body is searchable");
  assert_eq!(hits[0].post_id, first.id);
  let (old, old_total) = store.search_forum("original", 0, 25).await.expect("search");
  assert_eq!(old_total, 0, "the old body left the search index");
  assert!(old.is_empty());
  }

/// A deleted post that a visible post follows stays as a tombstone and is
/// still counted.
#[tokio::test]
async fn post_delete_tombstone_when_reply_follows()
  {
  let (store, url) = store("tombstone").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "tombstone", "first", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.add_post(&reply(thread.id, bob, "the reply", T0 + 1)).await.expect("reply");
  let outcome = store.delete_post(first, alice, T0 + 2).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Tombstone));
  let post = store.post(first).await.expect("post").expect("row stays");
  assert_eq!(post.deleted_at, Some(T0 + 2));
  assert_eq!(post.deleted_by, Some(alice));
  let counted = store.thread(thread.id).await.expect("thread").expect("thread stays");
  assert!(counted.deleted_at.is_none(), "the thread is not deleted");
  assert_eq!(counted.post_count, 2, "a tombstone is counted");
  }

/// Deleting the last post, with nothing visible after it, drops it from the
/// count.
#[tokio::test]
async fn post_delete_last_post_vanishes()
  {
  let (store, url) = store("vanish").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "vanish", "first", T0)).await.expect("thread");
  let reply_id = store.add_post(&reply(thread.id, bob, "the reply", T0 + 1)).await.expect("reply").id;
  let outcome = store.delete_post(reply_id, bob, T0 + 2).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Vanished));
  let counted = store.thread(thread.id).await.expect("thread").expect("thread stays");
  assert_eq!(counted.post_count, 1, "a vanished post is not counted");
  assert_eq!(counted.last_post_at, T0, "last_post_at follows the counted post");
  }

/// Deleting the first post when nobody else has a visible post deletes the
/// whole thread.
#[tokio::test]
async fn first_post_delete_without_replies_deletes_thread()
  {
  let (store, url) = store("thread-gone").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "alone", "only post", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  let outcome = store.delete_post(first, alice, T0 + 1).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Thread));
  let gone = store.thread(thread.id).await.expect("thread").expect("row stays");
  assert_eq!(gone.deleted_at, Some(T0 + 1));
  assert_eq!(gone.deleted_by, Some(alice));
  }

/// Deleting the first post while another author still has a visible post
/// keeps the thread and leaves a tombstone.
#[tokio::test]
async fn first_post_delete_with_replies_keeps_thread()
  {
  let (store, url) = store("thread-kept").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "kept", "first", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.add_post(&reply(thread.id, bob, "bob's reply", T0 + 1)).await.expect("reply");
  let outcome = store.delete_post(first, alice, T0 + 2).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Tombstone));
  let kept = store.thread(thread.id).await.expect("thread").expect("thread stays");
  assert!(kept.deleted_at.is_none(), "another author's post keeps the thread");
  }

/// Restoring a deleted post clears the mark, and restoring the first post of
/// a deleted thread brings the thread back.
#[tokio::test]
async fn post_restore_clears_deleted()
  {
  let (store, url) = store("restore").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "restore", "only post", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.delete_post(first, alice, T0 + 1).await.expect("delete");
  let restored = store.restore_post(first).await.expect("restore");
  assert!(restored.deleted_at.is_none());
  assert!(restored.deleted_by.is_none());
  let back = store.thread(thread.id).await.expect("thread").expect("thread stays");
  assert!(back.deleted_at.is_none(), "restoring the first post restores the thread");
  assert_eq!(back.post_count, 1);
  }

/// A deleted post, and every post of a deleted thread, leaves the search index.
#[tokio::test]
async fn deleted_post_leaves_search()
  {
  let (store, url) = store("search-gone").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "findme", "A quokka wanders past.", T0)).await.expect("thread");
  let first_post = store.posts(thread.id, 1, 25).await.expect("posts").into_iter().next().expect("post");
  store.index_post(&first_post).await.expect("index first");
  let first = first_post.id;
  let reply_post = store.add_post(&reply(thread.id, bob, "The quokka waves back.", T0 + 1)).await.expect("reply");
  store.index_post(&reply_post).await.expect("index reply");
  let reply_id = reply_post.id;
  let (before, total) = store.search_forum("quokka", 0, 25).await.expect("search");
  assert_eq!(total, 2, "both posts are found before the delete");
  assert_eq!(before.len(), 2);
  store.delete_post(reply_id, bob, T0 + 2).await.expect("delete reply");
  let (after, total) = store.search_forum("quokka", 0, 25).await.expect("search");
  assert_eq!(total, 1, "the deleted post left the index");
  assert_eq!(after[0].post_id, first);
  store.delete_post(first, alice, T0 + 3).await.expect("delete thread");
  let (none, total) = store.search_forum("quokka", 0, 25).await.expect("search");
  assert_eq!(total, 0, "a deleted thread's posts are not found");
  assert!(none.is_empty());
  }

/// SPEC §26.14 (`can.delete_thread`): the hint is the delete's own outcome.
/// A lone first post says true and the delete takes the thread; with another
/// author's reply it says false and the delete leaves a tombstone; a later
/// post always says false.
#[tokio::test]
async fn can_delete_thread_matches_delete_outcome()
  {
  let (store, url) = store("delete-hint").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let alone = store.create_thread(&forum_thread(alice, "alone", "only post", T0)).await.expect("thread");
  let alone_first = store.posts(alone.id, 1, 25).await.expect("posts")[0].id;
  assert!(store.delete_removes_thread(alone_first).await.expect("hint"), "a lone first post takes the thread");
  let outcome = store.delete_post(alone_first, alice, T0 + 1).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Thread));
  assert!(!store.delete_removes_thread(alone_first).await.expect("hint"), "a deleted post says false");
  let kept = store.create_thread(&forum_thread(alice, "kept", "first", T0)).await.expect("thread");
  let kept_first = store.posts(kept.id, 1, 25).await.expect("posts")[0].id;
  let answer = store.add_post(&reply(kept.id, bob, "bob's reply", T0 + 1)).await.expect("reply");
  assert!(!store.delete_removes_thread(kept_first).await.expect("hint"), "another author's reply keeps the thread");
  assert!(!store.delete_removes_thread(answer.id).await.expect("hint"), "a later post never takes the thread");
  let outcome = store.delete_post(kept_first, alice, T0 + 2).await.expect("delete");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Tombstone));
  assert!(!store.delete_removes_thread(999_999).await.expect("hint"), "an unknown post says false");
  }

// stage 7 x4b: the revision cap and the paged revisions read (SPEC §31 N10).

/// SPEC §31 N10: a post keeps at most `revisions_per_post` revisions; the
/// first (the original text) is always kept and the oldest after it is
/// dropped.
#[tokio::test]
async fn revisions_capped_first_kept()
  {
  let (store, url) = store("rev-cap").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "cap", "original", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].clone();
  // Five edits with a cap of three: the original and the two newest
  // drafts stay.
  for round in 0..5
    {
    store.edit_post_checked(first.id, &format!("draft {round}"), alice, "alice", T0 + 1 + round, true, &[], alice, 3).await.expect("edit");
    }
  let revisions = store.post_revisions(first.id).await.expect("revisions");
  assert_eq!(revisions.len(), 3, "the cap holds: {}", revisions.len());
  // Five edits store the old body each time: the original and drafts 0 to
  // 3; the cap keeps the original and the two newest.
  assert_eq!(revisions[0].body, "draft 3", "newest first");
  assert_eq!(revisions[1].body, "draft 2");
  assert_eq!(revisions[2].body, "original", "the first revision is kept");
  // A cap below 2 is raised to 2 at use.
  store.edit_post_checked(first.id, "draft 5", alice, "alice", T0 + 9, true, &[], alice, 1).await.expect("edit");
  let revisions = store.post_revisions(first.id).await.expect("revisions");
  assert_eq!(revisions.len(), 2, "the minimum cap is 2");
  assert_eq!(revisions[0].body, "draft 4", "the newest revision before this edit");
  assert_eq!(revisions[1].body, "original");
  }

/// SPEC §31 N10: the revisions read pages with `limit` and a cursor, and
/// reports whether an older page follows.
#[tokio::test]
async fn revisions_page_walks_older()
  {
  let (store, url) = store("rev-page").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "page", "original", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].clone();
  for round in 0..7
    {
    store.edit_post_checked(first.id, &format!("draft {round}"), alice, "alice", T0 + 1 + round, true, &[], alice, 50).await.expect("edit");
    }
  let (page, more) = store.post_revisions_page(first.id, i64::MAX, 5).await.expect("page");
  assert!(more, "an older page follows");
  assert_eq!(page.len(), 5, "the page holds at most the limit");
  assert_eq!(page[0].body, "draft 5", "newest first");
  let (rest, more) = store.post_revisions_page(first.id, page[4].id, 5).await.expect("page");
  assert!(!more, "the last page has no more");
  assert_eq!(rest.len(), 2, "{}", rest.len());
  assert_eq!(rest[1].body, "original", "the walk ends at the first revision");
  }

/// SPEC §31 N6: an edit whose attachment list fails stores nothing — no
/// body change, no revision.
#[tokio::test]
async fn edit_post_checked_attachment_failure_stores_nothing()
  {
  let (store, url) = store("edit-attach").await;
  let alice = user(&core(&url).await, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "attach", "first", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].clone();
  let failed = store.edit_post_checked(first.id, "rewritten", alice, "alice", T0 + 1, false, &[999_999], alice, 50).await;
  assert!(failed.is_err(), "a bad attachment id is refused");
  let after = store.post(first.id).await.expect("read").expect("post");
  assert_eq!(after.body, "first", "the body did not change");
  assert_eq!(after.edited_at, None, "no edited marker");
  let revisions = store.post_revisions(first.id).await.expect("revisions");
  assert!(revisions.is_empty(), "no revision was stored");
  }

/// SPEC §31 L4: deleting the last visible post of a thread whose first post
/// is a tombstone deletes the thread; the hint says so before the delete.
#[tokio::test]
async fn last_reply_delete_after_tombstone_deletes_thread()
  {
  let (store, url) = store("thread-empty").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "empty", "first", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  let reply = store.add_post(&reply(thread.id, bob, "the last reply", T0 + 1)).await.expect("reply").id;
  // The normal path: the first post's tombstone keeps the thread.
  let outcome = store.delete_post(first, alice, T0 + 2).await.expect("delete first");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Tombstone));
  // §31 L4: the hint already knows that deleting the last visible post of
  // a thread whose first post is a tombstone takes the thread.
  assert!(store.delete_removes_thread(reply).await.expect("hint"), "the last visible post would take the thread");
  // Deleting the last visible post takes the thread with it.
  let outcome = store.delete_post(reply, bob, T0 + 3).await.expect("delete reply");
  assert!(matches!(outcome, ovms_store::DeleteOutcome::Thread), "the emptied thread went: {outcome:?}");
  let gone = store.thread(thread.id).await.expect("read").expect("the row stays");
  assert_eq!(gone.deleted_at, Some(T0 + 3), "the thread is soft-deleted");
  }

// stage 8 round x2 (EDT-10, SPEC §31 N6): two edits of one post that race
// serialise on the post's row lock; each stores exactly one revision row,
// and the middle version survives. The SQLite half runs everywhere; the
// MariaDB half runs when a server is configured (the race was only
// reachable on MariaDB, which starts a plain transaction).

/// EDT-10: two edits of one post at the same moment each store exactly one
/// revision: the second edit reads the first edit's body, so the revisions
/// differ and each names its editor, and the post carries the last edit.
#[tokio::test]
async fn concurrent_edits_store_one_revision_each()
  {
  let (store, url) = store("edit-race").await;
  let core = core(&url).await;
  let raw = RawPool::Sqlite(raw_pool(&url).await);
  concurrent_edits_case(&store, &core, &raw).await;
  both_mysql_edit("edit_race", concurrent_edits_case).await;
  }

/// The store part of [`concurrent_edits_store_one_revision_each`], on one
/// open store of either engine.
async fn concurrent_edits_case(store: &DiscussStore, core: &CoreStore, _raw: &RawPool)
  {
  let alice = user(core, "alice").await;
  let bob = user(core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "race", "original\r\nline two café", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  // The normal path first: one uncontended edit stores one revision.
  let alone = store.edit_post_checked(first, "uncontended\r\ncafé edit", alice, "alice", T0 + 1, true, &[], alice, 50).await.expect("edit");
  assert_eq!(alone.body, "uncontended\r\ncafé edit");
  assert_eq!(alone.edited_by, Some(alice));
  assert_eq!(store.revision_count(first).await.expect("count"), 1, "the normal path stored one revision");

  // The race: a reply post edited by alice and by bob at the same moment.
  let raced = store.add_post(&reply(thread.id, bob, "raced body\r\ncafé", T0 + 2)).await.expect("reply").id;
  let (left, right) = tokio::join!(
    store.edit_post_checked(raced, "alice's racing body\r\ncafé", alice, "alice", T0 + 3, true, &[], alice, 50),
    store.edit_post_checked(raced, "bob's racing body\r\ncafé", bob, "bob", T0 + 4, true, &[], bob, 50),
  );
  let left = left.expect("alice's edit");
  let right = right.expect("bob's edit");
  assert_eq!(left.body, "alice's racing body\r\ncafé", "each edit saw its own text accepted");
  assert_eq!(left.edited_by, Some(alice));
  assert_eq!(right.body, "bob's racing body\r\ncafé", "each edit saw its own text accepted");
  assert_eq!(right.edited_by, Some(bob));
  // Exactly one revision per edit, and the middle version survived: the
  // two revisions are the original text and the first edit's body.
  let revisions = store.post_revisions(raced).await.expect("revisions");
  let stored: Vec<&str> = revisions.iter().map(|revision| revision.body.as_str()).collect();
  assert_eq!(revisions.len(), 2, "one revision row per edit: {stored:?}");
  assert_eq!(revisions[1].body, "raced body\r\ncafé", "the oldest revision is the original text");
  assert_ne!(revisions[0].body, revisions[1].body, "the two edits did not read the same old body: {stored:?}");
  let (first_editor, second_editor) = if revisions[1].edited_by == Some(alice) { (alice, bob) } else { (bob, alice) };
  assert_eq!(revisions[1].edited_by, Some(first_editor), "each revision names its editor");
  assert_eq!(revisions[0].edited_by, Some(second_editor), "each revision names its editor");
  let body_of = |editor: i64| if editor == alice { "alice's racing body\r\ncafé" } else { "bob's racing body\r\ncafé" };
  assert_eq!(revisions[0].body, body_of(first_editor), "the second edit stored the first edit's body");
  // The post carries the last edit.
  let post = store.post(raced).await.expect("read").expect("post");
  assert_eq!(post.body, body_of(second_editor), "the post holds the last edit");
  assert_eq!(post.edited_by, Some(second_editor));
  assert_eq!(store.revision_count(raced).await.expect("count"), 2);
  }

/// EDT-10: the edit transaction locks the post's row. While another
/// writer holds the lock and rewrites the body, the edit cannot finish;
/// once the lock is released, the edit's revision is that writer's body —
/// which proves the edit read the row only after the other transaction
/// committed. Observed through ordering, not sleeps.
#[tokio::test]
async fn edit_transaction_locks_post_row()
  {
  let (store, url) = store("edit-lock").await;
  let core = core(&url).await;
  let raw = RawPool::Sqlite(raw_pool(&url).await);
  locks_post_row_case(&store, &core, &raw).await;
  both_mysql_edit("edit_lock", locks_post_row_case).await;
  }

/// The store part of [`edit_transaction_locks_post_row`], on one open
/// store of either engine, with a raw second connection to the same
/// database.
async fn locks_post_row_case(store: &DiscussStore, core: &CoreStore, raw: &RawPool)
  {
  let alice = user(core, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "lock", "before\r\nthe lock café", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  // The normal path: an uncontended edit goes straight through.
  store.edit_post_checked(first, "uncontended\r\ncafé edit", alice, "alice", T0 + 1, true, &[], alice, 50).await.expect("edit");
  assert_eq!(store.revision_count(first).await.expect("count"), 1, "the normal path stored one revision");

  // Another writer locks the post's row and rewrites the body.
  let held = raw.lock_and_rewrite(first, "written under the lock\r\ncafé").await;
  let (send, mut done) = tokio::sync::oneshot::channel();
  let racing = store.clone();
  let task = tokio::spawn(async move
    {
    let edited = racing.edit_post_checked(first, "edit after the lock\r\ncafé", alice, "alice", T0 + 2, true, &[], alice, 50).await;
    let _ = send.send(edited);
    });
  // Committing the edit while the row is locked is impossible, so any
  // completion here means the lock is missing.
  for _ in 0..50
    {
    tokio::task::yield_now().await;
    assert!(done.try_recv().is_err(), "the edit finished while another writer held the post's row lock");
    }
  held.commit().await;
  let edited = done.await.expect("edit task").expect("edit after the lock");
  assert_eq!(edited.body, "edit after the lock\r\ncafé");
  task.await.expect("edit task joins");
  // The ordering proof: the edit's revision is the body the other writer
  // committed, so the edit read the row only after the lock was freed.
  // The oldest revision is still the original text (the uncontended
  // edit's); the raw writer's body is in no revision, since it wrote
  // outside the store.
  let revisions = store.post_revisions(first).await.expect("revisions");
  assert_eq!(revisions.len(), 2);
  assert_eq!(revisions[0].body, "written under the lock\r\ncafé", "the edit waited for the row lock");
  assert_eq!(revisions[1].body, "before\r\nthe lock café", "the oldest revision is the original text");
  assert_eq!(revisions[0].editor_name, "alice");
  }

/// EDT-10 with the §31 N10 cap: after several edits of one post at the
/// same moment the cap still holds exactly — the first revision is kept,
/// every kept body is one edit's old body and no body is stored twice,
/// and the post's body (the last edit's) is in no revision.
#[tokio::test]
async fn revision_cap_trim_still_correct_after_concurrent_edits()
  {
  let (store, url) = store("edit-cap-race").await;
  let core = core(&url).await;
  let raw = RawPool::Sqlite(raw_pool(&url).await);
  cap_trim_concurrent_case(&store, &core, &raw).await;
  both_mysql_edit("edit_cap_race", cap_trim_concurrent_case).await;
  }

/// The store part of [`revision_cap_trim_still_correct_after_concurrent_edits`],
/// on one open store of either engine.
async fn cap_trim_concurrent_case(store: &DiscussStore, core: &CoreStore, _raw: &RawPool)
  {
  let alice = user(core, "alice").await;
  let thread = store.create_thread(&forum_thread(alice, "cap race", "original\r\ncafé body", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  // The normal path: one edit under a cap of three keeps one revision.
  store.edit_post_checked(first, "warm-up\r\ncafé body", alice, "alice", T0 + 1, true, &[], alice, 3).await.expect("edit");
  assert_eq!(store.revision_count(first).await.expect("count"), 1, "the normal path stored one revision");

  // Six edits of one post at the same moment, cap three.
  let drafts = ["draft one\r\ncafé", "draft two\r\ncafé", "draft three\r\ncafé", "draft four\r\ncafé", "draft five\r\ncafé", "draft six\r\ncafé"];
  let (one, two, three, four, five, six) = tokio::join!(
    store.edit_post_checked(first, drafts[0], alice, "alice", T0 + 2, true, &[], alice, 3),
    store.edit_post_checked(first, drafts[1], alice, "alice", T0 + 3, true, &[], alice, 3),
    store.edit_post_checked(first, drafts[2], alice, "alice", T0 + 4, true, &[], alice, 3),
    store.edit_post_checked(first, drafts[3], alice, "alice", T0 + 5, true, &[], alice, 3),
    store.edit_post_checked(first, drafts[4], alice, "alice", T0 + 6, true, &[], alice, 3),
    store.edit_post_checked(first, drafts[5], alice, "alice", T0 + 7, true, &[], alice, 3),
  );
  for (edited, draft) in [(one, drafts[0]), (two, drafts[1]), (three, drafts[2]), (four, drafts[3]), (five, drafts[4]), (six, drafts[5])]
    {
    let edited = edited.expect("edit");
    assert_eq!(edited.body, draft, "each edit saw its own text accepted");
    }
  assert_eq!(store.revision_count(first).await.expect("count"), 3, "the cap holds after the race");
  let revisions = store.post_revisions(first).await.expect("revisions");
  assert_eq!(revisions.len(), 3);
  assert_eq!(revisions[2].body, "original\r\ncafé body", "the first revision is kept");
  let mut bodies: Vec<&str> = revisions.iter().map(|revision| revision.body.as_str()).collect();
  assert!(bodies.iter().all(|body| *body == "original\r\ncafé body" || drafts.contains(body)), "every kept revision is one edit's old body: {bodies:?}");
  bodies.sort_unstable();
  bodies.dedup();
  assert_eq!(bodies.len(), 3, "no revision was stored twice: {bodies:?}");
  let post = store.post(first).await.expect("read").expect("post");
  assert!(drafts.contains(&post.body.as_str()), "the post holds one of the raced edits: {}", post.body);
  assert!(!revisions.iter().any(|revision| revision.body == post.body), "the last edit's text is in no revision");
  }

/// A second raw connection to the same database, for the lock check: it
/// holds the post's row lock across an await, the way another writer's
/// transaction would.
enum RawPool
  {
  Sqlite(sqlx::SqlitePool),
  Mysql(sqlx::MySqlPool),
  }

/// The lock one raw writer holds. Dropping it without [`HeldLock::commit`]
/// rolls the write back.
enum HeldLock
  {
  Sqlite(sqlx::pool::PoolConnection<sqlx::Sqlite>),
  Mysql(sqlx::Transaction<'static, sqlx::MySql>),
  }

impl RawPool
  {
  /// Lock the post's row and rewrite its body, keeping the lock until
  /// [`HeldLock::commit`]. On MariaDB the lock is `SELECT ... FOR
  /// UPDATE`; SQLite's `BEGIN IMMEDIATE` holds the write lock, which is
  /// the same serialisation.
  async fn lock_and_rewrite(&self, post: i64, body: &str) -> HeldLock
    {
    match self
      {
      RawPool::Sqlite(pool) =>
        {
        let mut conn = pool.acquire().await.expect("raw connection");
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await.expect("raw begin");
        let written = sqlx::query("UPDATE discuss_posts SET body = ? WHERE id = ?").bind(body).bind(post).execute(&mut *conn).await.expect("raw write");
        assert_eq!(written.rows_affected(), 1, "the raw writer found the post");
        HeldLock::Sqlite(conn)
        }
      RawPool::Mysql(pool) =>
        {
        let mut tx = pool.begin().await.expect("raw begin");
        let locked: i64 = sqlx::query_scalar("SELECT id FROM discuss_posts WHERE id = ? FOR UPDATE").bind(post).fetch_one(&mut *tx).await.expect("the raw writer locked the post row");
        let _ = locked;
        let written = sqlx::query("UPDATE discuss_posts SET body = ? WHERE id = ?").bind(body).bind(post).execute(&mut *tx).await.expect("raw write");
        assert_eq!(written.rows_affected(), 1, "the raw writer found the post");
        HeldLock::Mysql(tx)
        }
      }
    }
  }

impl HeldLock
  {
  /// Let the waiting edit in.
  async fn commit(self)
    {
    match self
      {
      HeldLock::Sqlite(mut conn) =>
        {
        sqlx::query("COMMIT").execute(&mut *conn).await.expect("raw commit");
        }
      HeldLock::Mysql(tx) =>
        {
        tx.commit().await.expect("raw commit");
        }
      }
    }
  }

// --- The MariaDB gate, as `suite.rs` and `owner_move.rs` drive it ---

/// The MariaDB half of an edit check: it runs when `config/local-mariadb.toml`
/// or `OVMS_TEST_MYSQL_URL` names a server, and skips with a note otherwise.
async fn both_mysql_edit(label: &str, run: impl AsyncFn(&DiscussStore, &CoreStore, &RawPool))
  {
  let Some(target) = mysql_target()
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: {label} MariaDB half skipped");
    return;
    };
  let _mysql = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name(label);
  create_db(&admin, &name).await;
  let url = mysql_url(&target, &name);
  let (store, _) = DiscussStore::connect(Engine::Mysql, &url, &target.password_file).await.expect("mysql discuss");
  let (core, _) = CoreStore::connect(Engine::Mysql, &url, &target.password_file).await.expect("mysql core");
  let raw = RawPool::Mysql(raw_db_pool(&target, &name).await);
  run(&store, &core, &raw).await;
  store.close().await;
  drop(store);
  drop(core);
  drop_db(&admin, &name).await;
  }

/// The one gate the MariaDB halves of a test file serialise on.
fn mysql_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

/// Whether the environment demands the MariaDB half: set, a missing server
/// fails the suite instead of skipping it.
fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1")
    || std::env::var("OVMS_REQUIRE_MYSQL").ok().as_deref() == Some("1")
  }

struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// The MariaDB server under test: `OVMS_TEST_MYSQL_URL`, or
/// `config/local-mariadb.toml`; `None` skips the MariaDB halves.
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = workspace_root().join("config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// The repository root, for the local config paths.
fn workspace_root() -> PathBuf
  {
  PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
  }

/// A password-file path, made absolute against the repository root.
fn resolve_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute()
    {
    path.display().to_string()
    }
  else
    {
    workspace_root().join(path).display().to_string()
    }
  }

/// Splits a `mysql://user@host:port/database` URL into a target; a URL
/// carrying a password is refused — the password comes from a file.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  if user.contains(':')
    {
    return None;
    }
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

/// Percent-encodes a URL component.
fn encode(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
      {
      out.push(char::from(byte));
      }
    else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// A `mysql://` URL without a password; the pool reads the password file.
fn mysql_url(target: &MysqlTarget, database: &str) -> String
  {
  format!("mysql://{}@{}:{}/{}", encode(&target.user), target.host, target.port, database)
  }

/// A pool on the server's own admin database.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  raw_db_pool(target, &target.database).await
  }

/// A raw pool over one database: the admin database for the gate, or a
/// created test database for the lock check.
async fn raw_db_pool(target: &MysqlTarget, database: &str) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// A unique per-run database name, safe for the identifier check below.
fn db_name(label: &str) -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis();
  format!("ovms_test_{label}_{stamp:x}_{}", std::process::id())
  }

/// Creates a `utf8mb4_bin` test database, dropping any earlier one.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

/// Drops one test database.
async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }

// --- The deleted-content purge (stage 8 round x8, owner decisions 2026-12-22) ---

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Owner decision 2026-12-22 (Q1 = C): the purge removes the body, the
/// revisions and the attachments of a soft-deleted post older than the
/// window, forum posts and ticket posts alike, and reports the files whose
/// last attachment row went (SPEC §26.8). The tombstone stays exactly as it
/// was, a newer deleted post is untouched, and a file another post still
/// uses keeps its row.
#[tokio::test]
async fn purge_sweep_removes_old_deleted_post_content()
  {
  let (store, url) = store("purge-old").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "purge", "the first post\r\ncafé", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  // The old post: an edit history (one revision) and two attachments, one
  // shared with a surviving post. CRLF and non-ASCII in the bodies.
  let old = store.add_post(&reply(thread.id, bob, "the old reply\r\nwith café text", T0 + 1)).await.expect("reply");
  store.edit_post_checked(old.id, "the edited reply\r\nstill café", bob, "bob", T0 + 2, false, &[], bob, 50).await.expect("edit");
  store.add_attachment(&upload(bob, &sha(1), 10, T0, Some(thread.id), Some(old.id))).await.expect("own file");
  // The same file sits on the old post and on the surviving first post.
  store.add_attachment(&upload(bob, &sha(2), 11, T0, Some(thread.id), Some(old.id))).await.expect("shared row on the old post");
  store.add_attachment(&upload(bob, &sha(2), 11, T0, Some(thread.id), Some(first))).await.expect("shared row on the first post");
  // A ticket post purges the same way (both kinds).
  let opened = store.create_thread(&ticket(alice, "a ticket", T0 + 3)).await.expect("ticket");
  let ticket_post = store.add_post(&reply(opened.id, bob, "ticket body\r\nlog attached", T0 + 4)).await.expect("ticket post");
  store.add_attachment(&upload(bob, &sha(3), 12, T0, Some(opened.id), Some(ticket_post.id))).await.expect("ticket file");
  // A reply deleted inside the window stays whole.
  let fresh = store.add_post(&reply(thread.id, bob, "a fresh reply", T0 + 5)).await.expect("reply");
  store.edit_post_checked(fresh.id, "a fresh edited reply", bob, "bob", T0 + 6, false, &[], bob, 50).await.expect("edit");
  store.delete_post(old.id, bob, T0 + 7).await.expect("delete old");
  store.delete_post(ticket_post.id, bob, T0 + 8).await.expect("delete ticket post");
  let fresh_deleted_at = T0 + 40 * DAY_MS;
  store.delete_post(fresh.id, bob, fresh_deleted_at).await.expect("delete fresh");
  // The normal path ran: the bodies, the revisions and the attachment rows
  // are all still there before the sweep.
  let before = store.post(old.id).await.expect("read").expect("post");
  assert_eq!(before.body, "the edited reply\r\nstill café");
  assert_eq!(before.deleted_at, Some(T0 + 7));
  assert_eq!(before.deleted_by, Some(bob));
  assert_eq!(store.revision_count(old.id).await.expect("count"), 1);
  assert_eq!(store.post_attachments(old.id).await.expect("attachments").len(), 2);
  assert_eq!(store.revision_count(fresh.id).await.expect("count"), 1);
  // The window is 30 days: the sweep at T0 + 62 days is due for everything
  // deleted before T0 + 32 days; the fresh tombstone (T0 + 40 days) is not.
  let purged = store.purge_deleted_content(T0 + 32 * DAY_MS, T0 + 62 * DAY_MS, 500).await.expect("purge");
  assert_eq!(purged.posts, 2, "the old forum reply and the ticket post");
  assert_eq!(purged.attachments, 3);
  let mut files = purged.files.clone();
  files.sort();
  assert_eq!(files, vec![sha(1), sha(3)], "the shared file keeps its last row");
  // The tombstones stay exactly as they were; only the content went.
  let tombstone = store.post(old.id).await.expect("read").expect("tombstone");
  assert_eq!(tombstone.deleted_at, Some(T0 + 7));
  assert_eq!(tombstone.deleted_by, Some(bob));
  assert_eq!(tombstone.body, "", "the body is gone");
  assert_eq!(store.revision_count(old.id).await.expect("count"), 0);
  assert!(store.post_attachments(old.id).await.expect("attachments").is_empty());
  let ticket_tombstone = store.post(ticket_post.id).await.expect("read").expect("tombstone");
  assert_eq!(ticket_tombstone.body, "");
  assert!(store.post_attachments(ticket_post.id).await.expect("attachments").is_empty());
  // The shared file keeps its surviving row, so the caller keeps the file.
  assert_eq!(store.post_attachments(first).await.expect("attachments").len(), 1);
  // The fresh tombstone is untouched: body, revision and time all stay.
  let fresh_after = store.post(fresh.id).await.expect("read").expect("fresh tombstone");
  assert_eq!(fresh_after.body, "a fresh edited reply");
  assert_eq!(fresh_after.deleted_at, Some(fresh_deleted_at));
  assert_eq!(store.revision_count(fresh.id).await.expect("count"), 1);
  // A second pass finds nothing left.
  let again = store.purge_deleted_content(T0 + 32 * DAY_MS, T0 + 62 * DAY_MS, 500).await.expect("second pass");
  assert_eq!(again, ovms_store::PurgedContent::default());
  }

/// Owner decision 2026-12-22 (Q1 = C): one pass takes at most `limit`
/// posts, oldest delete first; the rest wait for the next pass.
#[tokio::test]
async fn purge_sweep_bounded_per_run()
  {
  let (store, url) = store("purge-bounded").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "bounded", "the first post", T0)).await.expect("thread");
  // Four replies, deleted in order, each with a revision.
  let mut deleted = Vec::new();
  for round in 0..4
    {
    let post = store.add_post(&reply(thread.id, bob, &format!("reply {round}\r\nbody"), T0 + 1 + round)).await.expect("reply");
    store.edit_post_checked(post.id, &format!("edited {round}\r\ncafé"), bob, "bob", T0 + 5 + round, false, &[], bob, 50).await.expect("edit");
    store.delete_post(post.id, bob, T0 + 10 + round).await.expect("delete");
    deleted.push(post.id);
    }
  let survivor = store.add_post(&reply(thread.id, bob, "still visible", T0 + 20)).await.expect("reply");
  // The normal path ran: four tombstones are due, each with one revision.
  for id in &deleted
    {
    assert_eq!(store.revision_count(*id).await.expect("count"), 1);
    }
  // A pass of two takes the two oldest, by deleted_at.
  let first_pass = store.purge_deleted_content(T0 + 100 * DAY_MS, T0 + 100 * DAY_MS, 2).await.expect("purge");
  assert_eq!(first_pass.posts, 2);
  assert_eq!(store.post(deleted[0]).await.expect("read").expect("tombstone").body, "");
  assert_eq!(store.post(deleted[1]).await.expect("read").expect("tombstone").body, "");
  assert_eq!(store.post(deleted[2]).await.expect("read").expect("tombstone").body, "edited 2\r\ncafé", "the third waits for the next pass");
  assert_eq!(store.post(deleted[3]).await.expect("read").expect("tombstone").body, "edited 3\r\ncafé");
  assert_eq!(store.revision_count(deleted[0]).await.expect("count"), 0);
  assert_eq!(store.revision_count(deleted[2]).await.expect("count"), 1);
  // The next pass takes the rest; a pass after that finds nothing.
  let second_pass = store.purge_deleted_content(T0 + 100 * DAY_MS, T0 + 100 * DAY_MS, 2).await.expect("purge");
  assert_eq!(second_pass.posts, 2);
  let third_pass = store.purge_deleted_content(T0 + 100 * DAY_MS, T0 + 100 * DAY_MS, 2).await.expect("purge");
  assert_eq!(third_pass.posts, 0);
  // The visible post is untouched throughout.
  assert_eq!(store.post(survivor.id).await.expect("read").expect("post").body, "still visible");
  }

/// Round x11 (review 02 §5, B1): the purge pass is guarded. A post restored
/// between the candidate selection and the pass keeps its body, its
/// revision and its attachment, and is not stamped — the old sweep
/// selected its ids on the pool and then emptied whatever it found, so a
/// `restore_post` committing in between lost its content for good.
/// Deterministic: the candidates are selected the way the old sweep did
/// (on the pool), the post is restored, and the guarded pass runs over the
/// now-stale ids. The still-deleted post in the same pass purges exactly
/// as before.
#[tokio::test]
async fn purge_pass_leaves_a_restored_post_whole()
  {
  let (store, url) = store("purge-restored").await;
  let core = core(&url).await;
  let raw = RawPool::Sqlite(raw_pool(&url).await);
  purge_restored_case(&store, &core, &raw).await;
  both_mysql_edit("purge_restored", purge_restored_case).await;
  }

/// The store part of [`purge_pass_leaves_a_restored_post_whole`], on one
/// open store of either engine.
async fn purge_restored_case(store: &DiscussStore, core: &CoreStore, raw: &RawPool)
  {
  let alice = user(core, "alice").await;
  let bob = user(core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "restored", "the first post\r\ncafé", T0)).await.expect("thread");
  let doomed = store.add_post(&reply(thread.id, bob, "the doomed reply\r\nwith café text", T0 + 1)).await.expect("reply");
  store.edit_post_checked(doomed.id, "the edited doomed reply\r\nstill café", bob, "bob", T0 + 2, false, &[], bob, 50).await.expect("edit");
  store.add_attachment(&upload(bob, &sha(1), 10, T0, Some(thread.id), Some(doomed.id))).await.expect("file");
  // A second tombstone that stays deleted: the pass is not a blanket
  // refusal, it purges exactly the posts that are still gone.
  let stays = store.add_post(&reply(thread.id, bob, "the staying reply\r\nlog attached", T0 + 3)).await.expect("reply");
  store.edit_post_checked(stays.id, "the edited staying reply", bob, "bob", T0 + 4, false, &[], bob, 50).await.expect("edit");
  store.add_attachment(&upload(bob, &sha(2), 11, T0, Some(thread.id), Some(stays.id))).await.expect("staying file");
  store.delete_post(doomed.id, bob, T0 + 10).await.expect("delete doomed");
  store.delete_post(stays.id, bob, T0 + 11).await.expect("delete stays");
  // The normal path ran: both tombstones are due, oldest delete first,
  // each with one revision and one attachment.
  let due = store.purge_candidates(T0 + 40 * DAY_MS, 500).await.expect("candidates");
  let mut due = due;
  let mut expected = vec![doomed.id, stays.id];
  due.sort_unstable();
  expected.sort_unstable();
  assert_eq!(due, expected, "the selection saw both tombstones");
  // The race, deterministic: the post comes back between the selection
  // and the pass.
  store.restore_post(doomed.id).await.expect("restore");
  let purged = store.purge_selected_posts(&due, T0 + 60 * DAY_MS).await.expect("pass");
  assert_eq!(purged.posts, 1, "only the still-deleted post was purged");
  assert_eq!(purged.attachments, 1);
  assert_eq!(purged.files, vec![sha(2)], "the restored post's file keeps its row");
  // The restored post is whole: body, revision, attachment, no stamp.
  let live = store.post(doomed.id).await.expect("read").expect("post");
  assert_eq!(live.body, "the edited doomed reply\r\nstill café");
  assert_eq!(live.deleted_at, None, "the tombstone was cleared before the pass ran");
  assert_eq!(store.revision_count(doomed.id).await.expect("count"), 1);
  assert_eq!(store.post_attachments(doomed.id).await.expect("attachments").len(), 1);
  assert_eq!(purged_at(raw, doomed.id).await, None, "the restored post was not stamped");
  // The still-deleted post purged exactly as the sweep always did.
  let tombstone = store.post(stays.id).await.expect("read").expect("tombstone");
  assert_eq!(tombstone.body, "");
  assert_eq!(tombstone.deleted_at, Some(T0 + 11));
  assert_eq!(store.revision_count(stays.id).await.expect("count"), 0);
  assert!(store.post_attachments(stays.id).await.expect("attachments").is_empty());
  }

/// The `purged_at` stamp of one post, straight from the table (the model
/// carries no `purged_at`).
async fn purged_at(raw: &RawPool, post: i64) -> Option<i64>
  {
  match raw
    {
    RawPool::Sqlite(pool) =>
      {
      let stamp: Option<i64> = sqlx::query_scalar("SELECT purged_at FROM discuss_posts WHERE id = ?").bind(post).fetch_one(pool).await.expect("stamp");
      stamp
      }
    RawPool::Mysql(pool) =>
      {
      let stamp: Option<i64> = sqlx::query_scalar("SELECT purged_at FROM discuss_posts WHERE id = ?").bind(post).fetch_one(pool).await.expect("stamp");
      stamp
      }
    }
  }

/// Owner decision 2026-12-22 (Q2 = A): removing an account sets every
/// revision row it edited to `deleted user` with no editor id; another
/// editor's revision keeps its name (SPEC §9.1, like the post authors).
#[tokio::test]
async fn account_removal_anonymises_revision_editors()
  {
  let (store, url) = store("rev-editors").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let carol = user(&core, "carol").await;
  let thread = store.create_thread(&forum_thread(alice, "edited", "original body", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.edit_post_checked(first, "bob's edit\r\ncafé", bob, "bob", T0 + 1, true, &[], bob, 50).await.expect("bob edit");
  store.edit_post_checked(first, "carol's edit\r\ncafé", carol, "carol", T0 + 2, true, &[], carol, 50).await.expect("carol edit");
  // The removed user also edited their own post once.
  let own = store.add_post(&reply(thread.id, bob, "bob's own reply", T0 + 3)).await.expect("reply");
  store.edit_post_checked(own.id, "bob's own edit", bob, "bob", T0 + 4, false, &[], bob, 50).await.expect("self edit");
  // The normal path ran: every revision carries its editor's name and id.
  let revisions = store.post_revisions(first).await.expect("revisions");
  assert_eq!(revisions.len(), 2, "newest first");
  assert_eq!(revisions[0].editor_name, "carol");
  assert_eq!(revisions[0].edited_by, Some(carol));
  assert_eq!(revisions[1].editor_name, "bob");
  assert_eq!(revisions[1].edited_by, Some(bob));
  let bob_revision_id = revisions.iter().find(|revision| revision.edited_by == Some(bob)).expect("bob's revision").id;
  core.delete_user(bob).await.expect("delete bob");
  let revisions = store.post_revisions(first).await.expect("revisions");
  let bob_revision = revisions.iter().find(|revision| revision.id == bob_revision_id).expect("bob's revision stays");
  assert_eq!(bob_revision.editor_name, "deleted user");
  assert_eq!(bob_revision.edited_by, None);
  let carol_revision = revisions.iter().find(|revision| revision.editor_name == "carol").expect("carol's revision stays");
  assert_eq!(carol_revision.edited_by, Some(carol), "another editor's revision keeps its name and id");
  // The revisions on the removed user's own post are anonymised too.
  let own_revisions = store.post_revisions(own.id).await.expect("revisions");
  assert_eq!(own_revisions.len(), 1);
  assert_eq!(own_revisions[0].editor_name, "deleted user");
  assert_eq!(own_revisions[0].edited_by, None);
  }

/// Owner decision 2026-12-22 (Q2 = A): the removal changes the attribution
/// only — no revision row goes, and no body changes.
#[tokio::test]
async fn revisions_survive_account_removal()
  {
  let (store, url) = store("rev-survive").await;
  let core = core(&url).await;
  let alice = user(&core, "alice").await;
  let bob = user(&core, "bob").await;
  let thread = store.create_thread(&forum_thread(alice, "survive", "original", T0)).await.expect("thread");
  let first = store.posts(thread.id, 1, 25).await.expect("posts")[0].id;
  store.edit_post_checked(first, "draft 1\r\ncafé", bob, "bob", T0 + 1, true, &[], bob, 50).await.expect("edit");
  store.edit_post_checked(first, "draft 2\r\ncafé", bob, "bob", T0 + 2, true, &[], bob, 50).await.expect("edit");
  let own = store.add_post(&reply(thread.id, bob, "own reply", T0 + 3)).await.expect("reply");
  store.edit_post_checked(own.id, "own edit", bob, "bob", T0 + 4, false, &[], bob, 50).await.expect("edit");
  let before = store.post_revisions(first).await.expect("revisions");
  let before_own = store.post_revisions(own.id).await.expect("revisions");
  assert_eq!(before.len(), 2);
  assert_eq!(before_own.len(), 1);
  // The normal path ran: every row names bob.
  assert!(before.iter().chain(before_own.iter()).all(|revision| revision.editor_name == "bob" && revision.edited_by == Some(bob)));
  core.delete_user(bob).await.expect("delete bob");
  let after = store.post_revisions(first).await.expect("revisions");
  let after_own = store.post_revisions(own.id).await.expect("revisions");
  assert_eq!(after.len(), before.len(), "no revision row went");
  assert_eq!(after_own.len(), before_own.len(), "no revision row went");
  assert_eq!(after.iter().map(|revision| revision.body.clone()).collect::<Vec<_>>(), before.iter().map(|revision| revision.body.clone()).collect::<Vec<_>>(), "the bodies are untouched");
  assert_eq!(after_own[0].body, before_own[0].body, "the bodies are untouched");
  assert!(after.iter().chain(after_own.iter()).all(|revision| revision.editor_name == "deleted user" && revision.edited_by.is_none()));
  }
