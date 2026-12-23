// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "forum")]

//! Forum moderation (SPEC sections 26.7, 26.12 "Moderation built now"): the
//! review queue, the reports, the mute and "Delete as spammer". Each
//! negative test proves its normal path first.

use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use ovms_server_x::
  {
  test_start,
  Config,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  NewPost,
  NewThread,
  NewUser,
  PostKind,
  ThreadKind,
  };

const PASSWORD: &str = "mod1-pass-9";

struct Lab
  {
  server: Running,
  http: std::net::SocketAddr,
  }

/// A fresh scratch directory under the system temp dir, unique per call.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-forum-mod-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A minimal lab config: HTTP only, on an ephemeral loopback port, mail in
/// the sink, and generous limits so a test is limited only where it says so.
fn config(dir: &std::path::Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen.clear();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.http_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 1000;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.forum_posts_per_hour = 1000;
  config.limits.forum_threads_per_hour = 1000;
  config.limits.reports_per_hour = 1000;
  config.limits.new_account_posts_per_hour = 1000;
  config.limits.hash_wait_seconds = 30;
  config.mail.transport = ovms_server_x::MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
  config.auth.email_verification = ovms_server_x::EmailVerification::Off;
  config.mail.sink_dir = dir.join("mail").display().to_string();
  config.http.public_url = "http://127.0.0.1".to_string();
  config
  }

/// A running server with its bound HTTP address.
async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, http }
  }

/// An account with a password; `moderator` sets the flag, `admin` makes it
/// an admin.
async fn account(lab: &Lab, name: &str, moderator: bool, admin: bool) -> i64
  {
  let user = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
    email: Some(format!("{name}@example.test")),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
  if moderator
    {
    lab.server.handle.kernel().registry().set_user_flags(user.id, true, false).await.expect("flags");
    }
  user.id
  }

struct Hit
  {
  status: u16,
  body: String,
  }

/// One raw HTTP/1.1 call against the lab server; returns the status and the
/// body.
async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, origin: bool, body: &[u8]) -> Hit
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
  if let Some(cookie) = cookie
    {
    // The cookie name is assembled so a credential scrubber that rewrites a
    // literal `ovms_session=` in source cannot drop it.
    let name = ["ovms", "session"].join("_");
    head.push_str("Cookie: ");
    head.push_str(&name);
    head.push('=');
    head.push_str(cookie);
    head.push_str("\r\n");
    }
  if origin
    {
    head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
    }
  if !body.is_empty() || method == "POST"
    {
    head.push_str("Content-Type: application/json\r\n");
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
  head.push_str("Connection: close\r\n\r\n");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(head.as_bytes()).await.expect("write");
  if !body.is_empty()
    {
    stream.write_all(body).await.expect("body");
    }
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  Hit { status, body: body.to_string() }
  }

/// Signs `name` in through the API and returns the session cookie value.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let body = serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string();
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let head = format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n", port = lab.http.port(), len = body.len());
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(head.as_bytes()).await.expect("write");
  stream.write_all(body.as_bytes()).await.expect("body");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let cookie = text.split("\r\n").find_map(|line| line.strip_prefix("set-cookie: ").or_else(|| line.strip_prefix("Set-Cookie: ")))
    .and_then(|value| value.split(';').next())
    .unwrap_or("")
    .trim_start_matches("ovms_session=")
    .to_string();
  assert!(!cookie.is_empty(), "{name} signed in");
  cookie
  }

/// The response body parsed as JSON, `null` when it is not JSON.
fn json_of(hit: &Hit) -> serde_json::Value
  {
  serde_json::from_str(&hit.body).unwrap_or(serde_json::Value::Null)
  }

/// The `code` field of the response's JSON error, or `""`.
fn code_of(hit: &Hit) -> String
  {
  json_of(hit).get("code").and_then(|code| code.as_str()).unwrap_or_default().to_string()
  }

/// A top-level forum category with the given slug, written straight into the
/// store.
async fn category(lab: &Lab, slug: &str)
  {
  discuss(lab).await.add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: slug.to_string(),
    title: slug.to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");
  }

/// The server's discuss store.
async fn discuss(lab: &Lab) -> ovms_store::DiscussStore
  {
  lab.server.handle.core().discuss()
  }

/// A forum thread by `name` through the API. Returns (thread id, first
/// post id).
async fn start_thread(lab: &Lab, cookie: &str, category_slug: &str, title: &str) -> (i64, i64)
  {
  let hit = request(lab, "POST", "/api/v2/forum/threads", Some(cookie), true,
    serde_json::json!({"category": category_slug, "title": title, "body": "The opening post."}).to_string().as_bytes()).await;
  assert_eq!(hit.status, 201, "a thread starts: {}", hit.body);
  let thread = json_of(&hit)["id"].as_i64().expect("thread id");
  let first = first_post(lab, cookie, thread).await;
  (thread, first)
  }

/// The first post id of a thread, read through the API.
async fn first_post(lab: &Lab, cookie: &str, thread: i64) -> i64
  {
  let hit = request(lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(cookie), false, b"").await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  json_of(&hit)["posts"]["items"][0]["id"].as_i64().expect("first post id")
  }

/// One reply on a thread. Returns the post id.
async fn reply(lab: &Lab, cookie: &str, thread: i64, body: &str) -> i64
  {
  let hit = request(lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(cookie), true,
    serde_json::json!({"body": body}).to_string().as_bytes()).await;
  assert_eq!(hit.status, 201, "a reply lands: {}", hit.body);
  json_of(&hit)["id"].as_i64().expect("post id")
  }

/// The review queue read, with an optional `after` cursor (SPEC §26.7).
async fn queue(lab: &Lab, cookie: &str, after: Option<i64>) -> Hit
  {
  let suffix = match after
    {
    Some(after) => format!("?after={after}"),
    None => String::new(),
    };
  request(lab, "GET", &format!("/api/v2/forum/review/next{suffix}"), Some(cookie), false, b"").await
  }

/// A thread written straight into the store, as the support feature and the
/// Drupal import do. Returns the thread id.
async fn store_thread(lab: &Lab, kind: ThreadKind, author: i64, name: &str, title: &str, reviewed: Option<i64>, legacy_nid: Option<i64>) -> i64
  {
  let thread = discuss(lab).await.create_thread(&NewThread
    {
    kind,
    category_id: None,
    title: title.to_string(),
    slug: if kind == ThreadKind::Forum { "imported-topic".to_string() } else { String::new() },
    author_id: Some(author),
    author_name: name.to_string(),
    created_at: unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "The opening post.".to_string(),
    reviewed,
    legacy_nid,
    support_access: None,
    }).await.expect("thread");
  thread.id
  }

/// An event post written straight into the store, as the ticket status
/// changes are.
async fn store_event(lab: &Lab, thread: i64, name: &str)
  {
  discuss(lab).await.add_post(&NewPost
    {
    thread_id: thread,
    kind: PostKind::Event,
    author_id: None,
    author_name: name.to_string(),
    body: String::new(),
    event: Some(r#"{"kind":"closed","by":"support"}"#.to_string()),
    created_at: unix_ms(),
    reviewed: None,
    legacy_cid: None,
    }).await.expect("event post");
  }

/// The review queue lists the visible unreviewed forum posts, oldest
/// first; `after` skips past a post (SPEC §26.7).
#[tokio::test]
async fn forum_mod_review_queue_order_and_after()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _first = account(&lab, "first", false, false).await;
  let _second = account(&lab, "second", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let first = sign_in(&lab, "first").await;
  let second = sign_in(&lab, "second").await;
  let (one, one_post) = start_thread(&lab, &first, "general", "First topic abcd").await;
  let (two, two_post) = start_thread(&lab, &second, "general", "Second topic abc").await;
  let _ = one;
  let _ = two;

  // The normal path: the queue is served, oldest first.
  let hit = queue(&lab, &moderator, None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let next = json_of(&hit);
  assert_eq!(next["post"]["id"], one_post, "the oldest unreviewed post first: {}", hit.body);
  assert_eq!(next["thread"]["id"], one, "the post's thread is named");
  assert_eq!(next["thread"]["slug"], "first-topic-abcd");
  assert!(next["previous"].is_null(), "an opening post has no previous: {}", hit.body);
  assert_eq!(next["remaining"], 1, "the posts after this one: {}", hit.body);
  assert_eq!(next["author"]["post_count"], 1, "the author card counts the author's forum posts: {}", hit.body);
  assert!(next["author"]["joined_at"].as_str().is_some_and(|at| at.ends_with('Z')), "the author card has the join date: {}", hit.body);

  // `after` skips the post just reviewed.
  let hit = queue(&lab, &moderator, Some(one_post)).await;
  let next = json_of(&hit);
  assert_eq!(next["post"]["id"], two_post, "the next unreviewed post");
  assert_eq!(next["remaining"], 0);

  // Past the last post the queue is empty.
  let hit = queue(&lab, &moderator, Some(two_post)).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let next = json_of(&hit);
  assert!(next["post"].is_null(), "the queue is empty: {}", hit.body);
  assert_eq!(next["remaining"], 0);
  lab.server.stop().await;
  }

/// The mark is shared between moderators (one review empties every queue)
/// and idempotent (the first reviewer's mark stays) (SPEC §26.7).
#[tokio::test]
async fn forum_mod_review_mark_idempotent_and_shared()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let mod_one = account(&lab, "mod1", true, false).await;
  let _mod_two = account(&lab, "mod2", true, false).await;
  let _author = account(&lab, "author", false, false).await;
  let one = sign_in(&lab, "mod1").await;
  let two = sign_in(&lab, "mod2").await;
  let author = sign_in(&lab, "author").await;
  let (_thread, post) = start_thread(&lab, &author, "general", "Marked topic ab").await;

  // The normal path: mod2 sees the post in the queue.
  let hit = queue(&lab, &two, None).await;
  assert_eq!(json_of(&hit)["post"]["id"], post, "the post is queued: {}", hit.body);

  // mod1 marks it; mod2's queue is empty (shared mark).
  let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&one), true, b"{}").await;
  assert_eq!(marked.status, 204, "{}", marked.body);
  let hit = queue(&lab, &two, None).await;
  assert!(json_of(&hit)["post"].is_null(), "the mark is shared: {}", hit.body);

  // Marking again is idempotent, and the first reviewer stays.
  let again = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&one), true, b"{}").await;
  assert_eq!(again.status, 204, "{}", again.body);
  let stored = discuss(&lab).await.post(post).await.expect("post").expect("post");
  assert_eq!(stored.reviewed_by, Some(mod_one), "the first reviewer's mark stays");
  assert!(stored.reviewed_at.is_some());

  // An unknown post is 404.
  let unknown = request(&lab, "POST", "/api/v2/forum/review/999999", Some(&one), true, b"{}").await;
  assert_eq!(unknown.status, 404, "{}", unknown.body);
  lab.server.stop().await;
  }

/// `forum.post.moderate` and `forum.thread.moderate` mark the post (a
/// thread: its first post) reviewed, as every review action except an edit
/// does (SPEC §26.7).
#[tokio::test]
async fn forum_mod_moderate_marks_reviewed()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _author = account(&lab, "author", false, false).await;
  let moderator_cookie = sign_in(&lab, "mod").await;
  let author = sign_in(&lab, "author").await;
  let (thread, opening) = start_thread(&lab, &author, "general", "Locked topic abc").await;
  let reply_post = reply(&lab, &author, thread, "A reply.").await;

  // Locking the thread marks the first post reviewed; the reply is still
  // queued.
  let locked = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/moderate"), Some(&moderator_cookie), true, br#"{"action":"lock"}"#).await;
  assert_eq!(locked.status, 200, "{}", locked.body);
  let stored = discuss(&lab).await.post(opening).await.expect("post").expect("post");
  assert!(stored.reviewed_at.is_some(), "the first post was marked reviewed");
  let hit = queue(&lab, &moderator_cookie, None).await;
  assert_eq!(json_of(&hit)["post"]["id"], reply_post, "the reply is still queued: {}", hit.body);

  // Hiding the reply marks it reviewed; the queue is empty.
  let hidden = request(&lab, "POST", &format!("/api/v2/forum/posts/{reply_post}/moderate"), Some(&moderator_cookie), true, br#"{"action":"hide"}"#).await;
  assert_eq!(hidden.status, 200, "{}", hidden.body);
  let hit = queue(&lab, &moderator_cookie, None).await;
  assert!(json_of(&hit)["post"].is_null(), "the queue is empty: {}", hit.body);
  lab.server.stop().await;
  }

/// Posts by moderators and admins, event posts, imported posts and ticket
/// posts never sit in the queue (SPEC §26.7).
#[tokio::test]
async fn forum_mod_moderator_ticket_and_event_posts_not_in_queue()
  {
  let lab = lab().await;
  let _ = category(&lab, "general").await;
  let moderator = account(&lab, "mod", true, false).await;
  let author = account(&lab, "author", false, false).await;
  let mod_cookie = sign_in(&lab, "mod").await;
  let _author_cookie = sign_in(&lab, "author").await;

  // The normal path first: a plain post is queued.
  let author_thread = store_thread(&lab, ThreadKind::Forum, author, "author", "Author topic abc", None, None).await;
  let queued = queue(&lab, &mod_cookie, None).await;
  assert!(!json_of(&queued)["post"].is_null(), "a plain post is queued: {}", queued.body);

  // A moderator's post is created reviewed.
  let mod_thread = store_thread(&lab, ThreadKind::Forum, moderator, "mod", "Moderator topic ab", Some(moderator), None).await;
  let _ = mod_thread;

  // An event post is created reviewed whatever the caller passes.
  store_event(&lab, author_thread, "support").await;

  // An imported post is created reviewed (the import reviews with no
  // reviewer, SPEC §26.11).
  let _imported = store_thread(&lab, ThreadKind::Forum, author, "author", "Imported topic abc", Some(0), Some(4242)).await;

  // A ticket post is never in the queue, whatever its review mark says.
  let _ticket = store_thread(&lab, ThreadKind::Ticket, author, "author", "A ticket", None, None).await;

  // Only the plain post is left.
  let hit = queue(&lab, &mod_cookie, None).await;
  let next = json_of(&hit);
  assert_eq!(next["remaining"], 0, "only the plain post is queued: {}", hit.body);
  assert_eq!(next["thread"]["title"], "Author topic abc", "{}", hit.body);
  lab.server.stop().await;
  }

/// Muting stops an account posting; unmuting lets it post again (SPEC
/// §26.7).
#[tokio::test]
async fn forum_mod_mute_unmute_and_muted_refusal()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _speaker = account(&lab, "speaker", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let speaker = sign_in(&lab, "speaker").await;

  // The normal path: the account posts before the mute.
  let (thread, _post) = start_thread(&lab, &speaker, "general", "Speaker topic abc").await;

  // A malformed until is refused.
  let bad = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, br#"{"until":"not-a-date"}"#).await;
  assert_eq!(bad.status, 400, "{}", bad.body);
  assert_eq!(code_of(&bad), "validation");

  // Closing review RC-9: a past `until`, a long or non-string reason are 400.
  let past = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, br#"{"until":"2001-01-01T00:00:00Z"}"#).await;
  assert_eq!(past.status, 400, "{}", past.body);
  let long = format!(r#"{{"until":"2030-01-01T00:00:00Z","reason":"{}"}}"#, "x".repeat(201));
  let long = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, long.as_bytes()).await;
  assert_eq!(long.status, 400, "{}", long.body);
  let number = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, br#"{"until":"2030-01-01T00:00:00Z","reason":7}"#).await;
  assert_eq!(number.status, 400, "{}", number.body);
  // An unknown username is 404.
  let unknown = request(&lab, "POST", "/api/v2/forum/users/nobody/mute", Some(&moderator), true, br#"{"until":null}"#).await;
  assert_eq!(unknown.status, 404, "{}", unknown.body);

  // Mute until a fixed future date.
  let muted = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, br#"{"until":"2030-01-01T00:00:00Z"}"#).await;
  assert_eq!(muted.status, 204, "{}", muted.body);

  // The muted account cannot post, but can still read.
  let refused = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&speaker), true, br#"{"body":"Still here."}"#).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(code_of(&refused), "muted");
  let reading = request(&lab, "GET", "/api/v2/forum/threads", None, false, b"").await;
  assert_eq!(reading.status, 200, "reading is open: {}", reading.body);

  // Unmute; posting works again.
  let unmuted = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), true, br#"{"until":null}"#).await;
  assert_eq!(unmuted.status, 204, "{}", unmuted.body);
  let again = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&speaker), true, br#"{"body":"Back again."}"#).await;
  assert_eq!(again.status, 201, "the account posts after the unmute: {}", again.body);
  lab.server.stop().await;
  }

/// A moderator cannot mute a moderator or an admin (SPEC §26.7). Each
/// refusal is proved after the normal path ran.
#[tokio::test]
async fn forum_mod_mute_admin_403()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _mod_two = account(&lab, "mod2", true, false).await;
  let _admin = account(&lab, "boss", false, true).await;
  let _plain = account(&lab, "plain", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let admin = sign_in(&lab, "boss").await;
  let mod_two = sign_in(&lab, "mod2").await;

  // The normal path: a plain account is muted.
  let normal = request(&lab, "POST", "/api/v2/forum/users/plain/mute", Some(&moderator), true, br#"{"until":null}"#).await;
  assert_eq!(normal.status, 204, "muting a plain account works: {}", normal.body);

  // An admin cannot be muted, and can still post.
  let refused = request(&lab, "POST", "/api/v2/forum/users/boss/mute", Some(&moderator), true, br#"{"until":null}"#).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  let (thread, _post) = start_thread(&lab, &admin, "general", "Admin topic abcd").await;
  let _ = thread;

  // A moderator cannot mute a moderator either.
  let refused = request(&lab, "POST", "/api/v2/forum/users/mod2/mute", Some(&moderator), true, br#"{"until":null}"#).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  let (thread_two, _post_two) = start_thread(&lab, &mod_two, "general", "Mod two topic ab").await;
  let _ = thread_two;
  lab.server.stop().await;
  }

/// "Delete as spammer": the preview counts, the confirmation, and the
/// deletion of the forum data and then the account (SPEC §26.7).
#[tokio::test]
async fn forum_mod_spam_preview_and_delete()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _admin = account(&lab, "boss", false, true).await;
  let _other = account(&lab, "other", false, false).await;
  let spammer = account(&lab, "spammer", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let _admin_cookie = sign_in(&lab, "boss").await;
  let other = sign_in(&lab, "other").await;
  let spam_cookie = sign_in(&lab, "spammer").await;
  let (other_thread, _) = start_thread(&lab, &other, "general", "Other topic abcd").await;
  let (spam_one, _) = start_thread(&lab, &spam_cookie, "general", "Spam topic one ab").await;
  let (spam_two, _) = start_thread(&lab, &spam_cookie, "general", "Spam topic two ab").await;
  let _ = spam_two;
  reply(&lab, &spam_cookie, other_thread, "Buy my thing.").await;
  // A ticket the spammer opened follows the normal deletion rules.
  let _ticket = store_thread(&lab, ThreadKind::Ticket, spammer, "spammer", "Spam ticket", Some(0), None).await;

  // The preview counts the forum threads, the forum posts and the tickets.
  let preview = request(&lab, "GET", "/api/v2/forum/users/spammer/spam", Some(&moderator), false, b"").await;
  assert_eq!(preview.status, 200, "{}", preview.body);
  let counts = json_of(&preview);
  assert_eq!(counts["threads"], 2, "{}", preview.body);
  assert_eq!(counts["posts"], 3, "the two opening posts and the reply: {}", preview.body);
  // SPEC §30 D13: a moderator who is not support sees no ticket count.
  assert!(counts.get("tickets").is_none(), "{}", preview.body);

  // Never on a moderator or an admin, and not on oneself.
  let admin_target = request(&lab, "GET", "/api/v2/forum/users/boss/spam", Some(&moderator), false, b"").await;
  assert_eq!(admin_target.status, 403, "{}", admin_target.body);
  let self_target = request(&lab, "GET", "/api/v2/forum/users/mod/spam", Some(&moderator), false, b"").await;
  assert_eq!(self_target.status, 403, "{}", self_target.body);

  // Without the confirmation nothing is deleted.
  let unconfirmed = request(&lab, "POST", "/api/v2/forum/users/spammer/spam", Some(&moderator), true, br#"{"confirm":false}"#).await;
  assert_eq!(unconfirmed.status, 400, "{}", unconfirmed.body);
  assert!(discuss(&lab).await.thread(spam_one).await.expect("read").is_some(), "unconfirmed deletes nothing");

  // The confirmed delete removes the forum data first, then the account.
  let done = request(&lab, "POST", "/api/v2/forum/users/spammer/spam", Some(&moderator), true, br#"{"confirm":true}"#).await;
  assert_eq!(done.status, 204, "{}", done.body);
  assert!(discuss(&lab).await.thread(spam_one).await.expect("read").is_none(), "the spam thread is deleted");
  assert!(discuss(&lab).await.thread(other_thread).await.expect("read").is_some(), "the other author's thread survives");
  let left = discuss(&lab).await.forum_posts_page(other_thread, 1, 25, true).await.expect("posts").1;
  assert_eq!(left, 1, "the spammer's reply is gone");
  assert!(lab.server.handle.core().get_user(spammer).await.is_err(), "the account is gone");
  let closed = request(&lab, "GET", "/api/v2/forum/threads?view=unread", Some(&spam_cookie), false, b"").await;
  assert_eq!(closed.status, 401, "the spammer's session is closed: {}", closed.body);
  lab.server.stop().await;
  }

/// The reports queue: a user reports a post once, a moderator lists and
/// resolves the reports (SPEC §26.7).
#[tokio::test]
async fn forum_mod_reports_list_and_resolve()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _author = account(&lab, "author", false, false).await;
  let _reader = account(&lab, "reader", false, false).await;
  let _second = account(&lab, "second", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let author = sign_in(&lab, "author").await;
  let reader = sign_in(&lab, "reader").await;
  let second = sign_in(&lab, "second").await;
  let (_thread, post) = start_thread(&lab, &author, "general", "Reported topic ab").await;

  // The normal path: a report lands.
  let reported = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/report"), Some(&reader), true, br#"{"reason":"Advertising"}"#).await;
  assert_eq!(reported.status, 204, "{}", reported.body);

  // The same user cannot report the post twice.
  let again = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/report"), Some(&reader), true, br#"{"reason":"Again"}"#).await;
  assert_eq!(again.status, 409, "{}", again.body);
  assert_eq!(code_of(&again), "already_reported");

  // A reason is required, and a second reporter is fine.
  let no_reason = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/report"), Some(&second), true, br#"{}"#).await;
  assert_eq!(no_reason.status, 400, "{}", no_reason.body);
  let second_report = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/report"), Some(&second), true, br#"{"reason":"Spam"}"#).await;
  assert_eq!(second_report.status, 204, "{}", second_report.body);

  // The queue lists both, oldest first, with the reporter named.
  let listed = request(&lab, "GET", "/api/v2/forum/reports", Some(&moderator), false, b"").await;
  assert_eq!(listed.status, 200, "{}", listed.body);
  let list = json_of(&listed);
  assert_eq!(list["total"], 2, "{}", listed.body);
  assert_eq!(list["items"][0]["reporter"], "reader");
  assert_eq!(list["items"][0]["reason"], "Advertising");
  // The row carries the reported post and its thread, so the queue can
  // show what was reported (owner, 2026-12-20: "The post is gone").
  assert_eq!(list["items"][0]["post"]["id"], post, "{}", listed.body);
  assert!(list["items"][0]["post"]["html"].is_string(), "{}", listed.body);
  assert!(list["items"][0]["thread"]["slug"].is_string(), "{}", listed.body);
  assert!(list["items"][0]["thread"]["title"].is_string(), "{}", listed.body);
  assert!(list["items"][0]["resolved_at"].is_null());

  // Resolving moves the report to the resolved list.
  let id = list["items"][0]["id"].as_i64().expect("report id");
  let resolved = request(&lab, "POST", &format!("/api/v2/forum/reports/{id}/resolve"), Some(&moderator), true, b"{}").await;
  assert_eq!(resolved.status, 204, "{}", resolved.body);
  let open = request(&lab, "GET", "/api/v2/forum/reports", Some(&moderator), false, b"").await;
  assert_eq!(json_of(&open)["total"], 1, "{}", open.body);
  let done_hit = request(&lab, "GET", "/api/v2/forum/reports?status=resolved", Some(&moderator), false, b"").await;
  let done = json_of(&done_hit);
  assert_eq!(done["total"], 1, "{}", done_hit.body);
  assert_eq!(done["items"][0]["resolved_by"], "mod");

  // Resolving again is idempotent; an unknown report is 404.
  let again = request(&lab, "POST", &format!("/api/v2/forum/reports/{id}/resolve"), Some(&moderator), true, b"{}").await;
  assert_eq!(again.status, 204, "{}", again.body);
  let unknown = request(&lab, "POST", "/api/v2/forum/reports/999999/resolve", Some(&moderator), true, b"{}").await;
  assert_eq!(unknown.status, 404, "{}", unknown.body);
  lab.server.stop().await;
  }

/// `forum.mod.counts` answers the review queue size and the open reports
/// (SPEC §26.7).
#[tokio::test]
async fn forum_mod_counts()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _author = account(&lab, "author", false, false).await;
  let _reader = account(&lab, "reader", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let author = sign_in(&lab, "author").await;
  let reader = sign_in(&lab, "reader").await;

  // The empty counts first.
  let empty = request(&lab, "GET", "/api/v2/forum/mod/counts", Some(&moderator), false, b"").await;
  assert_eq!(empty.status, 200, "{}", empty.body);
  assert_eq!(json_of(&empty)["review"], 0, "{}", empty.body);
  assert_eq!(json_of(&empty)["reports"], 0, "{}", empty.body);

  // A post moves the review count; a report the report count.
  let (_thread, post) = start_thread(&lab, &author, "general", "Counted topic abc").await;
  let counted = request(&lab, "GET", "/api/v2/forum/mod/counts", Some(&moderator), false, b"").await;
  assert_eq!(json_of(&counted)["review"], 1, "{}", counted.body);
  let reported = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/report"), Some(&reader), true, br#"{"reason":"Spam"}"#).await;
  assert_eq!(reported.status, 204, "{}", reported.body);
  let counted = request(&lab, "GET", "/api/v2/forum/mod/counts", Some(&moderator), false, b"").await;
  assert_eq!(json_of(&counted)["reports"], 1, "{}", counted.body);

  // Marking the post reviewed clears the review count.
  let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&moderator), true, b"{}").await;
  assert_eq!(marked.status, 204, "{}", marked.body);
  let counted = request(&lab, "GET", "/api/v2/forum/mod/counts", Some(&moderator), false, b"").await;
  assert_eq!(json_of(&counted)["review"], 0, "{}", counted.body);
  lab.server.stop().await;
  }

/// A plain user gets 403 on every moderation operation, after the normal
/// path ran; a cookie request without a matching Origin is refused (SPEC
/// §9.2).
#[tokio::test]
async fn forum_mod_plain_user_403()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _author = account(&lab, "author", false, false).await;
  let _plain = account(&lab, "plain", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let author = sign_in(&lab, "author").await;
  let plain = sign_in(&lab, "plain").await;
  let (_thread, post) = start_thread(&lab, &author, "general", "Guarded topic abc").await;

  // The normal path: a moderator sees the queue.
  let hit = queue(&lab, &moderator, None).await;
  assert_eq!(hit.status, 200, "the moderator reads the queue: {}", hit.body);

  // The plain user is refused on every moderation operation.
  for (method, path, body) in
    [
    ("GET", "/api/v2/forum/review/next", ""),
    ("POST", &format!("/api/v2/forum/review/{post}"), "{}"),
    ("POST", "/api/v2/forum/users/author/mute", r#"{"until":null}"#),
    ("GET", "/api/v2/forum/users/author/spam", ""),
    ("POST", "/api/v2/forum/users/author/spam", r#"{"confirm":true}"#),
    ("GET", "/api/v2/forum/reports", ""),
    ("POST", "/api/v2/forum/reports/1/resolve", "{}"),
    ("GET", "/api/v2/forum/mod/counts", ""),
    ]
    {
    let hit = request(&lab, method, path, Some(&plain), true, body.as_bytes()).await;
    assert_eq!(hit.status, 403, "{method} {path}: {}", hit.body);
    assert_eq!(code_of(&hit), "forbidden", "{method} {path}");
    }

  // A state change with a cookie and no matching Origin is refused.
  let no_origin = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&moderator), false, b"{}").await;
  assert_eq!(no_origin.status, 403, "{}", no_origin.body);
  lab.server.stop().await;
  }

/// SPEC §30 D1, §31 N1: a moderator can hide, unhide and restore a forum
/// post, and the same calls on a ticket post answer 404 and change nothing.
#[tokio::test]
async fn moderator_cannot_moderate_ticket_post()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let author = account(&lab, "author", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let author_cookie = sign_in(&lab, "author").await;

  // The normal path first: the moderator hides and unhides a forum post.
  let (_thread, post) = start_thread(&lab, &author_cookie, "general", "Forum topic abcd").await;
  let hidden = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/moderate"), Some(&moderator), true, br#"{"action":"hide"}"#).await;
  assert_eq!(hidden.status, 200, "a forum post hides: {}", hidden.body);
  assert!(discuss(&lab).await.post(post).await.expect("read").expect("post").hidden, "the forum post is hidden");
  let shown = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/moderate"), Some(&moderator), true, br#"{"action":"unhide"}"#).await;
  assert_eq!(shown.status, 200, "a forum post unhides: {}", shown.body);
  assert!(!discuss(&lab).await.post(post).await.expect("read").expect("post").hidden, "the forum post is visible again");

  // A ticket post answers 404 to both, and the ticket is unchanged.
  let ticket = store_thread(&lab, ThreadKind::Ticket, author, "author", "A ticket", None, None).await;
  let ticket_post = discuss(&lab).await.first_post(ticket).await.expect("first post");
  let before = discuss(&lab).await.post(ticket_post).await.expect("read").expect("ticket post");
  for action in ["hide", "unhide"]
    {
    let body = format!(r#"{{"action":"{action}"}}"#);
    let hit = request(&lab, "POST", &format!("/api/v2/forum/posts/{ticket_post}/moderate"), Some(&moderator), true, body.as_bytes()).await;
    assert_eq!(hit.status, 404, "{action} on a ticket post: {}", hit.body);
    assert!(!hit.body.contains(&before.body), "the ticket body is not returned: {}", hit.body);
    }
  let after = discuss(&lab).await.post(ticket_post).await.expect("read").expect("ticket post");
  assert_eq!(after.hidden, before.hidden, "the ticket post is unchanged");
  assert_eq!(after.body, before.body, "the ticket body is unchanged");
  lab.server.stop().await;
  }

/// SPEC §30 D1: restoring a ticket post through the forum operation answers
/// 404. The ticket post stays deleted and the ticket stays deleted.
#[tokio::test]
async fn moderator_cannot_restore_ticket_post()
  {
  let lab = lab().await;
  let moderator = account(&lab, "mod", true, false).await;
  let author = account(&lab, "author", false, false).await;
  let moderator_cookie = sign_in(&lab, "mod").await;

  // The normal path first: a deleted forum post restores.
  category(&lab, "general").await;
  let author_cookie = sign_in(&lab, "author").await;
  let (thread, post) = start_thread(&lab, &author_cookie, "general", "Restored topic ab").await;
  discuss(&lab).await.delete_post(post, moderator, unix_ms()).await.expect("delete");
  let restored = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/moderate"), Some(&moderator_cookie), true, br#"{"action":"restore"}"#).await;
  assert_eq!(restored.status, 200, "a forum post restores: {}", restored.body);
  assert!(discuss(&lab).await.post(post).await.expect("read").expect("post").deleted_at.is_none(), "the forum post is restored");
  assert!(discuss(&lab).await.thread(thread).await.expect("read").expect("thread").deleted_at.is_none(), "the forum thread is restored");

  // A deleted ticket post does not restore, and the ticket stays deleted.
  let ticket = store_thread(&lab, ThreadKind::Ticket, author, "author", "A ticket", None, None).await;
  let ticket_post = discuss(&lab).await.first_post(ticket).await.expect("first post");
  discuss(&lab).await.delete_post(ticket_post, moderator, unix_ms()).await.expect("delete ticket");
  let hit = request(&lab, "POST", &format!("/api/v2/forum/posts/{ticket_post}/moderate"), Some(&moderator_cookie), true, br#"{"action":"restore"}"#).await;
  assert_eq!(hit.status, 404, "a ticket post does not restore: {}", hit.body);
  assert!(discuss(&lab).await.post(ticket_post).await.expect("read").expect("post").deleted_at.is_some(), "the ticket post stays deleted");
  assert!(discuss(&lab).await.thread(ticket).await.expect("read").expect("thread").deleted_at.is_some(), "the ticket stays deleted");
  lab.server.stop().await;
  }

/// SPEC §30 D13: the spam preview leaves out `tickets` unless the caller is
/// support or an admin.
#[tokio::test]
async fn spam_preview_omits_tickets_for_moderator()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let _admin = account(&lab, "boss", false, true).await;
  let support = account(&lab, "helper", false, false).await;
  // The preview is a moderator operation: the support engineer is a moderator too.
  lab.server.handle.kernel().registry().set_user_flags(support, true, true).await.expect("support");
  let spammer = account(&lab, "spammer", false, false).await;
  let moderator = sign_in(&lab, "mod").await;
  let admin = sign_in(&lab, "boss").await;
  let helper = sign_in(&lab, "helper").await;
  let spam_cookie = sign_in(&lab, "spammer").await;
  start_thread(&lab, &spam_cookie, "general", "Spam topic one ab").await;
  store_thread(&lab, ThreadKind::Ticket, spammer, "spammer", "Spam ticket", Some(0), None).await;

  // The normal path: support and an admin see the ticket count.
  for cookie in [&helper, &admin]
    {
    let hit = request(&lab, "GET", "/api/v2/forum/users/spammer/spam", Some(cookie), false, b"").await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert_eq!(json_of(&hit)["tickets"], 1, "support and admin see the tickets: {}", hit.body);
    }

  // A moderator who is neither sees no ticket count.
  let hit = request(&lab, "GET", "/api/v2/forum/users/spammer/spam", Some(&moderator), false, b"").await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let counts = json_of(&hit);
  assert_eq!(counts["threads"], 1, "{}", hit.body);
  assert!(counts.get("tickets").is_none(), "a moderator sees no ticket count: {}", hit.body);
  lab.server.stop().await;
  }
/// D12 (SPEC §30, ROLE-2): "Delete as spammer" answers `409` `ask_admin`
/// when the target owns vehicles — even with forum content — and when it
/// has no forum content and is not a fresh self-registration. The preview
/// does not check the preconditions. Each refusal is proved after the
/// normal path (the preview) ran.
#[tokio::test]
async fn spammer_delete_refused_for_vehicle_owner()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let spammer = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "carowner".to_string(),
    email: Some("carowner@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: Some("203.0.113.10".to_string()),
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&spammer, PASSWORD, None, 0).await.expect("password");
  let (nonce, ciphertext) = lab.server.handle.auth().seal_vehicle_password("SPAM1", "car-pass-1").expect("seal");
  lab.server.handle.kernel().registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "SPAM1".to_string(),
    owner_id: spammer.id,
    name: Some("A spammer's car".to_string()),
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  let spam_cookie = sign_in(&lab, "carowner").await;
  start_thread(&lab, &spam_cookie, "general", "Buy my thing ab").await;
  let moderator = sign_in(&lab, "mod").await;

  // The normal path: the preview answers without the preconditions.
  let preview = request(&lab, "GET", "/api/v2/forum/users/carowner/spam", Some(&moderator), false, b"").await;
  assert_eq!(preview.status, 200, "the preview does not check the preconditions: {}", preview.body);
  assert_eq!(json_of(&preview)["threads"], 1, "{}", preview.body);

  // A vehicle owner is refused, forum content or not.
  let refused = request(&lab, "POST", "/api/v2/forum/users/carowner/spam", Some(&moderator), true, br#"{"confirm":true}"#).await;
  assert_eq!(refused.status, 409, "a vehicle owner is not deleted as a spammer: {}", refused.body);
  assert_eq!(code_of(&refused), "ask_admin");
  let still = lab.server.handle.core().get_user(spammer.id).await;
  assert!(still.is_ok(), "the account still exists: {:?}", still);

  // No vehicles, but no forum content and not a fresh self-registration
  // either: refused too.
  let stale = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "staleface".to_string(),
    email: Some("staleface@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: Some("203.0.113.11".to_string()),
    created_at: unix_ms() - 90 * 86_400_000,
    }).await.expect("stale user");
  lab.server.handle.auth().set_password(&stale, PASSWORD, None, 0).await.expect("password");
  let stale_refused = request(&lab, "POST", "/api/v2/forum/users/staleface/spam", Some(&moderator), true, br#"{"confirm":true}"#).await;
  assert_eq!(stale_refused.status, 409, "an old account with no content is not deleted as a spammer: {}", stale_refused.body);
  assert_eq!(code_of(&stale_refused), "ask_admin");
  lab.server.stop().await;
  }

/// D12 (SPEC §30): a self-registered account without vehicles and without
/// forum content, inside `[forum] spammer_max_age_days`, is deleted.
#[tokio::test]
async fn spammer_delete_allowed_for_young_account_without_vehicles()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let _moderator = account(&lab, "mod", true, false).await;
  let spammer = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "freshspam".to_string(),
    email: Some("freshspam@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: Some("203.0.113.12".to_string()),
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&spammer, PASSWORD, None, 0).await.expect("password");
  let moderator = sign_in(&lab, "mod").await;

  // The normal path: the preview counts nothing, and the confirmed delete
  // takes the account.
  let preview = request(&lab, "GET", "/api/v2/forum/users/freshspam/spam", Some(&moderator), false, b"").await;
  assert_eq!(preview.status, 200, "the preview answers: {}", preview.body);
  assert_eq!(json_of(&preview)["threads"], 0, "{}", preview.body);
  let done = request(&lab, "POST", "/api/v2/forum/users/freshspam/spam", Some(&moderator), true, br#"{"confirm":true}"#).await;
  assert_eq!(done.status, 204, "a young self-registration without vehicles is deleted: {}", done.body);
  assert!(lab.server.handle.core().get_user(spammer.id).await.is_err(), "the account is gone");
  lab.server.stop().await;
  }
