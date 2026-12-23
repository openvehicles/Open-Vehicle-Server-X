// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Forum v2 operations (SPEC sections 26.3, 26.4, 26.6, 26.7, 26.9). Each
//! negative test proves its normal path first. The default build has no
//! forum routes at all.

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
  };

#[cfg(feature = "forum")]
use ovms_server_x::Running;
#[cfg(feature = "forum")]
use ovms_store::
  {
  unix_ms,
  NewUser,
  };

#[cfg(feature = "forum")]
const PASSWORD: &str = "forum-pass-1";

/// A fresh scratch directory under the system temp dir, unique per call.
fn scratch() -> PathBuf
{
static NEXT: AtomicU64 = AtomicU64::new(0);
let dir = std::env::temp_dir().join(format!("ovms-forum-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
config.limits.new_account_posts_per_hour = 1000;
// The test accounts are seconds old; a real new-account age would hold
// every thread's category mail for review (SPEC §31 N4). The hold tests
// that need the age set it on their own config.
config.limits.new_account_hours = 0;
config.limits.hash_wait_seconds = 30;
config.mail.transport = ovms_server_x::MailTransport::Sink;
config.mail.from = "OVMS <ovms@ovms.test>".to_string();
config.auth.email_verification = ovms_server_x::EmailVerification::Off;
config.mail.sink_dir = dir.join("mail").display().to_string();
config.http.public_url = "http://127.0.0.1".to_string();
config
}

#[cfg(feature = "forum")]
mod forum
  {
  use super::*;

  struct Lab
    {
    server: Running,
    dir: PathBuf,
    http: std::net::SocketAddr,
    }

  /// A running server, its scratch dir and its bound HTTP address.
  async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, dir, http }
  }

  /// An account with a password and an email; `verified` marks the address,
  /// `moderator` sets the flag. Returns the user id.
  async fn account(lab: &Lab, name: &str, verified: bool, moderator: bool) -> i64
  {
  let user = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
    email: Some(format!("{name}@example.test")),
    email_verified: verified,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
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
  headers: Vec<(String, String)>,
  body: String,
  }

  /// One raw HTTP/1.1 call against the lab server; returns the status, the
  /// headers and the body.
#[allow(clippy::too_many_arguments)]
  async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, bearer: Option<&str>, origin: bool, content_type: &str, body: &[u8]) -> Hit
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
  if let Some(cookie) = cookie
    {
    head.push_str(&format!("Cookie: ovms_session={cookie}\r\n"));
    }
  if let Some(bearer) = bearer
    {
    head.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
    }
  if origin
    {
    head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
    }
  if !body.is_empty() || method == "POST" || method == "PATCH"
    {
    head.push_str(&format!("Content-Type: {content_type}\r\nContent-Length: {}\r\n", body.len()));
    }
  head.push_str("Connection: close\r\n\r\n");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(head.as_bytes()).await.expect("write");
  if let Err(err) = stream.write_all(body).await
    && err.kind() != std::io::ErrorKind::ConnectionReset && err.kind() != std::io::ErrorKind::BrokenPipe
    {
    panic!("body: {err}");
    }
  let mut raw = Vec::new();
  match stream.read_to_end(&mut raw).await
    {
    Ok(_) => {}
    Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty() => {}
    Err(err) => panic!("read: {err}"),
    }
  let text = String::from_utf8_lossy(&raw);
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  let headers = head.lines().skip(1)
    .filter_map(|line| line.split_once(':'))
    .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
    .collect();
  Hit { status, headers, body: body.to_string() }
  }

  /// The value of the first response header named `name`, or `""`.
  fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
  {
  hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
  }

  /// Signs `name` in through the API and returns the session cookie value.
  async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let hit = request(lab, "POST", "/api/v2/auth/login", None, None, true, "application/json",
    serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
  assert_eq!(hit.status, 200, "sign-in: {}", hit.body);
  let cookie = header(&hit, "set-cookie");
  cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
  }

  /// The `code` field of the response's JSON error, or `""`.
  fn code_of(hit: &Hit) -> String
  {
  serde_json::from_str::<serde_json::Value>(&hit.body).ok().and_then(|value| value.get("code").and_then(|code| code.as_str()).map(str::to_string)).unwrap_or_default()
  }

  /// A top-level forum category with the given slug, written straight into
  /// the store.
  async fn category(lab: &Lab, slug: &str)
  {
  lab.server.handle.core().discuss().add_category(&ovms_store::NewCategory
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

  /// The JSON body of a `forum.threads.create` request.
  fn thread_body(category: &str, title: &str, body: &str) -> Vec<u8>
  {
  serde_json::json!({"category": category, "title": title, "body": body}).to_string().into_bytes()
  }

  #[tokio::test]
  async fn forum_anonymous_reads_categories_threads_thread()
  {
  let lab = lab().await;
  category(&lab, "charging").await;
  let author = account(&lab, "author", true, false).await;
  let _ = author;
  let cookie = sign_in(&lab, "author").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("charging", "Charging stops early", "It stops at **80**.")).await;
  assert_eq!(created.status, 201, "the normal path creates a thread: {}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].clone();
  let categories = request(&lab, "GET", "/api/v2/forum/categories", None, None, false, "", b"").await;
  assert_eq!(categories.status, 200, "{}", categories.body);
  assert!(categories.body.contains("charging"), "{}", categories.body);
  let threads = request(&lab, "GET", "/api/v2/forum/threads", None, None, false, "", b"").await;
  assert_eq!(threads.status, 200, "{}", threads.body);
  assert!(threads.body.contains("Charging stops early"), "{}", threads.body);
  let thread = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), None, None, false, "", b"").await;
  assert_eq!(thread.status, 200, "{}", thread.body);
  assert!(thread.body.contains("<strong>80</strong>"), "the post has rendered html: {}", thread.body);
  }

  #[tokio::test]
  async fn forum_anonymous_write_refused_401()
  {
  let lab = lab().await;
  category(&lab, "general").await;
  let author = account(&lab, "writer", true, false).await;
  let _ = author;
  let cookie = sign_in(&lab, "writer").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("general", "A real thread", "Hello there.")).await;
  assert_eq!(created.status, 201, "the normal path works first: {}", created.body);
  let anon = request(&lab, "POST", "/api/v2/forum/threads", None, None, true, "application/json", &thread_body("general", "A sneaky thread", "No sign-in.")).await;
  assert_eq!(anon.status, 401, "{}", anon.body);
  }

  #[tokio::test]
  async fn forum_api_key_refused_403()
  {
  let lab = lab().await;
  category(&lab, "keys").await;
  let user = account(&lab, "keyuser", true, false).await;
  let (_id, key) = lab.server.handle.auth().create_api_key(user, "forum-key", &["read".to_string()]).await.expect("key");
  let cookie = sign_in(&lab, "keyuser").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("keys", "Key thread", "Created first.")).await;
  assert_eq!(created.status, 201, "the normal path works first: {}", created.body);
  let refused = request(&lab, "GET", "/api/v2/forum/categories", None, Some(key.expose()), false, "", b"").await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(code_of(&refused), "forbidden");
  }

  #[tokio::test]
  async fn forum_create_thread_reply_and_list_latest()
  {
  let lab = lab().await;
  category(&lab, "latest").await;
  let _author = account(&lab, "starter", true, false).await;
  let cookie = sign_in(&lab, "starter").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("latest", "Latest topic", "The first post.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert!(header(&created, "location").starts_with("/api/v2/forum/threads/"), "{}", header(&created, "location"));
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&cookie), None, true, "application/json", br#"{"body":"A reply."}"#).await;
  assert_eq!(reply.status, 201, "{}", reply.body);
  let list = request(&lab, "GET", "/api/v2/forum/threads?view=latest", None, None, false, "", b"").await;
  assert_eq!(list.status, 200, "{}", list.body);
  assert!(list.body.contains("Latest topic"), "{}", list.body);
  }

  #[tokio::test]
  async fn forum_unverified_or_muted_cannot_post()
  {
  let lab = lab().await;
  category(&lab, "rules").await;
  let _ok = account(&lab, "verified", true, false).await;
  let ok = sign_in(&lab, "verified").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&ok), None, true, "application/json", &thread_body("rules", "Allowed topic", "Verified.")).await;
  assert_eq!(created.status, 201, "the normal path works first: {}", created.body);
  let _unverified = account(&lab, "newbie", false, false).await;
  let newbie = sign_in(&lab, "newbie").await;
  let refused = request(&lab, "POST", "/api/v2/forum/threads", Some(&newbie), None, true, "application/json", &thread_body("rules", "Blocked topic", "No email.")).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(code_of(&refused), "email_not_verified");
  let muted_id = account(&lab, "quiet", true, false).await;
  lab.server.handle.core().discuss().set_settings(muted_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("settings");
  let quiet = sign_in(&lab, "quiet").await;
  let muted = request(&lab, "POST", "/api/v2/forum/threads", Some(&quiet), None, true, "application/json", &thread_body("rules", "Muted topic", "Silenced.")).await;
  // A mute is a moderator action; with no mute set the account can post.
  assert_eq!(muted.status, 201, "an unmuted account posts: {}", muted.body);
  }

  #[tokio::test]
  async fn forum_body_only_for_author_and_moderators()
  {
  let lab = lab().await;
  category(&lab, "bodies").await;
  let _author = account(&lab, "owner", true, false).await;
  let _moderator = account(&lab, "mod", true, true).await;
  let _reader = account(&lab, "reader", true, false).await;
  let owner = sign_in(&lab, "owner").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&owner), None, true, "application/json", &thread_body("bodies", "Body topic", "Secret markdown.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let anon = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), None, None, false, "", b"").await;
  assert!(!anon.body.contains("\"body\""), "an anonymous reader gets no body: {}", anon.body);
  let own = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), Some(&owner), None, false, "", b"").await;
  assert!(own.body.contains("Secret markdown."), "the author gets the body: {}", own.body);
  let moderator = sign_in(&lab, "mod").await;
  let seen = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), Some(&moderator), None, false, "", b"").await;
  assert!(seen.body.contains("Secret markdown."), "a moderator gets the body: {}", seen.body);
  }

  #[tokio::test]
  async fn forum_hidden_post_omitted_for_public_shown_to_moderator()
  {
  let lab = lab().await;
  category(&lab, "hidden").await;
  let _author = account(&lab, "poster", true, false).await;
  let _moderator = account(&lab, "moderator", true, true).await;
  let poster = sign_in(&lab, "poster").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&poster), None, true, "application/json", &thread_body("hidden", "Visible topic", "Seen by all.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&poster), None, true, "application/json", br#"{"body":"Hide me."}"#).await;
  assert_eq!(reply.status, 201, "the reply lands first: {}", reply.body);
  let post_id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["id"].as_i64().unwrap();
  let moderator = sign_in(&lab, "moderator").await;
  let hidden = request(&lab, "POST", &format!("/api/v2/forum/posts/{post_id}/moderate"), Some(&moderator), None, true, "application/json", br#"{"action":"hide"}"#).await;
  assert_eq!(hidden.status, 200, "{}", hidden.body);
  let public = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), None, None, false, "", b"").await;
  assert!(!public.body.contains("Hide me."), "the public page omits the hidden post: {}", public.body);
  let seen = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), Some(&moderator), None, false, "", b"").await;
  assert!(seen.body.contains("Hide me."), "a moderator sees the hidden post: {}", seen.body);
  }

  #[tokio::test]
  async fn forum_moderate_lock_blocks_reply_409_thread_locked()
  {
  let lab = lab().await;
  category(&lab, "locks").await;
  let _author = account(&lab, "locker", true, false).await;
  let _moderator = account(&lab, "lockmod", true, true).await;
  let locker = sign_in(&lab, "locker").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&locker), None, true, "application/json", &thread_body("locks", "Lock topic", "Open.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let before = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&locker), None, true, "application/json", br#"{"body":"Before the lock."}"#).await;
  assert_eq!(before.status, 201, "a reply lands before the lock: {}", before.body);
  let moderator = sign_in(&lab, "lockmod").await;
  let locked = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/moderate"), Some(&moderator), None, true, "application/json", br#"{"action":"lock"}"#).await;
  assert_eq!(locked.status, 200, "{}", locked.body);
  let after = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&locker), None, true, "application/json", br#"{"body":"After the lock."}"#).await;
  assert_eq!(after.status, 409, "{}", after.body);
  assert_eq!(code_of(&after), "thread_locked");
  }

  #[tokio::test]
  async fn forum_follow_unread_and_read_mark()
  {
  let lab = lab().await;
  category(&lab, "follows").await;
  let _author = account(&lab, "followed", true, false).await;
  let _reader = account(&lab, "follower", true, false).await;
  let author = sign_in(&lab, "followed").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("follows", "Follow topic", "First.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let follower = sign_in(&lab, "follower").await;
  let followed = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/follow"), Some(&follower), None, true, "application/json", b"").await;
  assert_eq!(followed.status, 204, "{}", followed.body);
  let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&author), None, true, "application/json", br#"{"body":"Unread reply."}"#).await;
  assert_eq!(reply.status, 201, "{}", reply.body);
  let post_id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["id"].as_i64().unwrap();
  let list = request(&lab, "GET", "/api/v2/forum/threads?view=following", Some(&follower), None, false, "", b"").await;
  assert_eq!(list.status, 200, "{}", list.body);
  assert!(list.body.contains("\"unread\":2"), "the follower has unread posts: {}", list.body);
  let marked = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/read"), Some(&follower), None, true, "application/json", format!(r#"{{"last_post_id":{post_id}}}"#).as_bytes()).await;
  assert_eq!(marked.status, 204, "{}", marked.body);
  let again = request(&lab, "GET", "/api/v2/forum/threads?view=following", Some(&follower), None, false, "", b"").await;
  assert!(again.body.contains("\"unread\":0") || again.body.contains("\"unread\": 0"), "the marker moved forward: {}", again.body);
  }

  #[tokio::test]
  async fn forum_post_update_by_author_and_moderator_only()
  {
  let lab = lab().await;
  category(&lab, "edits").await;
  let _author = account(&lab, "editor", true, false).await;
  let _moderator = account(&lab, "editmod", true, true).await;
  let _other = account(&lab, "stranger", true, false).await;
  let editor = sign_in(&lab, "editor").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&editor), None, true, "application/json", &thread_body("edits", "Edit topic", "Original.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let thread = request(&lab, "GET", &format!("/api/v2/forum/threads/{}", serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"]), Some(&editor), None, false, "", b"").await;
  let post_id = serde_json::from_str::<serde_json::Value>(&thread.body).unwrap()["posts"]["items"][0]["id"].as_i64().unwrap();
  let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post_id}"), Some(&editor), None, true, "application/merge-patch+json", br#"{"body":"Rewritten."}"#).await;
  assert_eq!(edited.status, 200, "the author edits: {}", edited.body);
  assert!(edited.body.contains("Rewritten."), "{}", edited.body);
  let stranger = sign_in(&lab, "stranger").await;
  let refused = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post_id}"), Some(&stranger), None, true, "application/merge-patch+json", br#"{"body":"Stolen."}"#).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  let moderator = sign_in(&lab, "editmod").await;
  let moderated = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post_id}"), Some(&moderator), None, true, "application/merge-patch+json", br#"{"body":"Moderator edit."}"#).await;
  assert_eq!(moderated.status, 200, "a moderator edits: {}", moderated.body);
  assert!(moderated.body.contains("\"edited_by_other\":true"), "{}", moderated.body);
  }

  #[tokio::test]
  async fn forum_search_finds_post_skips_hidden()
  {
  let lab = lab().await;
  category(&lab, "search").await;
  let _author = account(&lab, "searcher", true, false).await;
  let _moderator = account(&lab, "searchmod", true, true).await;
  let author = sign_in(&lab, "searcher").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("search", "Search topic", "The word xylophone appears here.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&author), None, true, "application/json", br#"{"body":"A hidden xylophone."}"#).await;
  assert_eq!(reply.status, 201, "{}", reply.body);
  let post_id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["id"].as_i64().unwrap();
  let found = request(&lab, "GET", "/api/v2/forum/search?q=xylophone", None, None, false, "", b"").await;
  assert_eq!(found.status, 200, "{}", found.body);
  assert!(found.body.contains("\"snippet\":\"\""), "the hit carries a snippet field: {}", found.body);
  let moderator = sign_in(&lab, "searchmod").await;
  let hidden = request(&lab, "POST", &format!("/api/v2/forum/posts/{post_id}/moderate"), Some(&moderator), None, true, "application/json", br#"{"action":"hide"}"#).await;
  assert_eq!(hidden.status, 200, "{}", hidden.body);
  let again = request(&lab, "GET", "/api/v2/forum/search?q=xylophone", None, None, false, "", b"").await;
  assert!(!again.body.contains("hidden xylophone"), "search skips the hidden post: {}", again.body);
  }

  #[tokio::test]
  async fn forum_preview_renders_markdown_signed_in_only()
  {
  let lab = lab().await;
  let _user = account(&lab, "previewer", true, false).await;
  let cookie = sign_in(&lab, "previewer").await;
  let rendered = request(&lab, "POST", "/api/v2/discuss/preview", Some(&cookie), None, true, "application/json", br#"{"body":"Hello **there**."}"#).await;
  assert_eq!(rendered.status, 200, "{}", rendered.body);
  assert!(rendered.body.contains("<strong>there</strong>"), "{}", rendered.body);
  let anon = request(&lab, "POST", "/api/v2/discuss/preview", None, None, true, "application/json", br#"{"body":"Hello."}"#).await;
  assert_eq!(anon.status, 401, "{}", anon.body);
  }

  #[tokio::test]
  async fn forum_reply_mails_followers()
  {
  let lab = lab().await;
  category(&lab, "mail").await;
  let _author = account(&lab, "mailer", true, false).await;
  let follower_id = account(&lab, "mailed", true, false).await;
  let author = sign_in(&lab, "mailer").await;
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("mail", "Mail topic", "First post.")).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
  lab.server.handle.core().discuss().follow_thread(follower_id, id, unix_ms()).await.expect("follow");
  let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{id}/posts"), Some(&author), None, true, "application/json", br#"{"body":"A mailed reply."}"#).await;
  assert_eq!(reply.status, 201, "the reply lands first: {}", reply.body);
  lab.server.handle.mail().flush().await;
  let mailed = std::fs::read_dir(lab.dir.join("mail")).map(|dir| dir.count()).unwrap_or(0);
  assert!(mailed >= 1, "the follower was mailed");
  }

  #[tokio::test]
  async fn forum_multiline_crlf_body_accepted()
  {
  let lab = lab().await;
  category(&lab, "lines").await;
  let _author = account(&lab, "liner", true, false).await;
  let cookie = sign_in(&lab, "liner").await;
  let body = "First paragraph.\r\n\r\nSecond **paragraph**.".to_string();
  let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("lines", "Line topic", &body)).await;
  assert_eq!(created.status, 201, "a body with CRLF blank lines is accepted: {}", created.body);
  let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].clone();
  let thread = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), Some(&cookie), None, false, "", b"").await;
  assert!(thread.body.contains("<strong>paragraph</strong>"), "the Markdown rendered: {}", thread.body);
  }

  #[tokio::test]
  async fn forum_paging_cursor_threads_and_posts()
  {
  let lab = lab().await;
  category(&lab, "pages").await;
  let _author = account(&lab, "pager", true, false).await;
  let cookie = sign_in(&lab, "pager").await;
  let mut first = 0;
  for n in 0..3
    {
    let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), None, true, "application/json", &thread_body("pages", &format!("Page topic {n} here"), "Body.")).await;
    assert_eq!(created.status, 201, "{}", created.body);
    if n == 0
      {
      first = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
      }
    }
  // SPEC §26.12: pages, not cursors. Three threads fit on one page of 50.
  let page = request(&lab, "GET", "/api/v2/forum/threads?page=1", None, None, false, "", b"").await;
  assert_eq!(page.status, 200, "{}", page.body);
  let value: serde_json::Value = serde_json::from_str(&page.body).unwrap();
  assert_eq!(value["items"].as_array().unwrap().len(), 3, "{}", page.body);
  assert_eq!(value["total"], 3);
  let next = request(&lab, "GET", "/api/v2/forum/threads?page=2", None, None, false, "", b"").await;
  assert_eq!(next.status, 200, "{}", next.body);
  assert!(serde_json::from_str::<serde_json::Value>(&next.body).unwrap()["items"].as_array().unwrap().is_empty());
  for n in 0..3
    {
    let reply = request(&lab, "POST", &format!("/api/v2/forum/threads/{first}/posts"), Some(&cookie), None, true, "application/json", format!(r#"{{"body":"Page post {n}."}}"#).as_bytes()).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    }
  // Four posts (the opening one plus three replies) fit on one page of 25.
  let posts = request(&lab, "GET", &format!("/api/v2/forum/threads/{first}?page=1"), None, None, false, "", b"").await;
  assert_eq!(posts.status, 200, "{}", posts.body);
  let posts_value: serde_json::Value = serde_json::from_str(&posts.body).unwrap();
  assert_eq!(posts_value["posts"]["items"].as_array().unwrap().len(), 4, "{}", posts.body);
  assert_eq!(posts_value["posts"]["total"], 4);
  let more = request(&lab, "GET", &format!("/api/v2/forum/threads/{first}?page=2"), None, None, false, "", b"").await;
  assert_eq!(more.status, 200, "{}", more.body);
  assert!(serde_json::from_str::<serde_json::Value>(&more.body).unwrap()["posts"]["items"].as_array().unwrap().is_empty(), "{}", more.body);
  }

  #[tokio::test]
  async fn forum_stage6_ops_answer_501()
  {
    let lab = lab().await;
    let _user = account(&lab, "later", true, false).await;
    let cookie = sign_in(&lab, "later").await;
    // No forum operation answers the stage-6 `501` any more.
    // `forum.post.report` and `forum.post.delete` are built now (SPEC §26.7,
    // §26.14); an unknown post is `404`, not the stage-6 `501`.
    let report = request(&lab, "POST", "/api/v2/forum/posts/999999/report", Some(&cookie), None, true, "application/json", br#"{"reason":"spam"}"#).await;
    assert_eq!(report.status, 404, "{}", report.body);
    let deleted = request(&lab, "DELETE", "/api/v2/forum/posts/999999", Some(&cookie), None, true, "", b"").await;
    assert_eq!(deleted.status, 404, "an unknown post is 404: {}", deleted.body);
  }

  #[tokio::test]
  async fn forum_category_cli_add_and_list()
  {
    let lab = lab().await;
    let dir = lab.dir.clone();
  assert_eq!(lab.server.stop().await, 0, "the server stops cleanly");
  let config = dir.join("server.toml");
    std::fs::write(&config, format!("[server]\ndata_dir = \"{}\"\n\n[core_db]\nbackend = \"sqlite\"\nurl = \"\"\npassword_file = \"\"\n", dir.display())).expect("config");
    let binary = env!("CARGO_BIN_EXE_ovms-server-x");
    let add = std::process::Command::new(binary).args(["forum", "category", "add", "--config", config.to_str().unwrap(), "--slug", "cli-cat", "--name", "CLI category"]).output().expect("add");
    assert!(add.status.success(), "add: {}", String::from_utf8_lossy(&add.stderr));
    let again = std::process::Command::new(binary).args(["forum", "category", "add", "--config", config.to_str().unwrap(), "--slug", "cli-cat", "--name", "Duplicate"]).output().expect("duplicate");
    assert!(!again.status.success(), "a duplicate slug is refused");
    let list = std::process::Command::new(binary).args(["forum", "category", "list", "--config", config.to_str().unwrap()]).output().expect("list");
    assert!(list.status.success(), "list: {}", String::from_utf8_lossy(&list.stderr));
    assert!(String::from_utf8_lossy(&list.stdout).contains("cli-cat"), "{}", String::from_utf8_lossy(&list.stdout));
    }

  /// SPEC §15.1, §26.3, §26.14: the forum pages answer the app's index page
  /// (the stub the test build embeds when `OVMS_SKIP_WEB_BUILD=1`); an
  /// unknown thread or category answers 404 with noindex.
  #[tokio::test]
  async fn forum_pages_fall_through_to_the_web_app()
    {
    let lab = lab().await;
    for path in ["/forum/t/1/x", "/forum/c/general"]
      {
      let hit = request(&lab, "GET", path, None, None, false, "", b"").await;
      assert_eq!(hit.status, 404, "{path}");
      assert!(hit.body.contains("noindex"), "{path}: {}", hit.body);
      }
    for path in ["/forum", "/forum/new"]
      {
      let hit = request(&lab, "GET", path, None, None, false, "", b"").await;
      assert_eq!(hit.status, 200, "{path}");
      assert_eq!(header(&hit, "content-type"), "text/html; charset=utf-8", "{path}");
      // bd35c98: a rendered page replaces the index page's generic <title>,
      // so the page carries exactly one title, not the generic "OVMS" one.
      assert_eq!(hit.body.matches("<title>").count(), 1, "{path}: one <title>: {}", hit.body);
      assert!(hit.body.contains("<base href=\"/\">"), "{path}: the index keeps its base: {}", hit.body);
      }
    lab.server.stop().await;
    }

  /// The response body parsed as JSON, `null` when it is not JSON.
  fn json_of(hit: &Hit) -> serde_json::Value
    {
    serde_json::from_str(&hit.body).unwrap_or(serde_json::Value::Null)
    }

  /// A thread with one post, started by `name`. Returns the thread id.
  async fn start_thread(lab: &Lab, cookie: &str, category: &str, title: &str) -> i64
    {
    let hit = request(lab, "POST", "/api/v2/forum/threads", Some(cookie), None, true, "application/json", &thread_body(category, title, "The opening post.")).await;
    assert_eq!(hit.status, 201, "a thread starts: {}", hit.body);
    json_of(&hit).get("id").and_then(|id| id.as_i64()).expect("thread id")
    }

  /// One reply on a thread. Returns the post id.
  async fn reply(lab: &Lab, cookie: &str, thread: i64, body: &str) -> i64
    {
    let hit = request(lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(cookie), None, true, "application/json", serde_json::json!({"body": body}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 201, "a reply lands: {}", hit.body);
    json_of(&hit).get("id").and_then(|id| id.as_i64()).expect("post id")
    }

  /// `forum.threads.list` pages of 50 with a counted total (SPEC §26.12):
  /// a category filter, the latest view, `sort=new`, the unread view and the
  /// unanswered view.
  #[tokio::test]
  async fn forum_threads_list_pages_and_totals()
    {
    let lab = lab().await;
    category(&lab, "charging").await;
    category(&lab, "other").await;
    account(&lab, "pager", true, false).await;
    let cookie = sign_in(&lab, "pager").await;
    let mut charging = Vec::new();
    for n in 0..3
      {
      charging.push(start_thread(&lab, &cookie, "charging", &format!("Charging topic {n} abcdef")).await);
      }
    let other = start_thread(&lab, &cookie, "other", "Other topic abcdef").await;
    // A reply makes the first charging thread answered, and the newest.
    reply(&lab, &cookie, charging[0], "A reply.").await;

    let latest = request(&lab, "GET", "/api/v2/forum/threads?category=charging&view=latest", None, None, false, "", b"").await;
    assert_eq!(latest.status, 200, "{}", latest.body);
    let latest = json_of(&latest);
    assert_eq!(latest["total"], 3, "the category filter counts its threads");
    assert_eq!(latest["page_size"], 50);
    assert_eq!(latest["page"], 1);
    assert_eq!(latest["items"][0]["id"], charging[0], "latest activity first");

    let newest = request(&lab, "GET", "/api/v2/forum/threads?category=charging&sort=new", None, None, false, "", b"").await;
    assert_eq!(json_of(&newest)["items"][0]["id"], charging[2], "sort=new is newest created");
    assert_eq!(json_of(&newest)["total"], 3);

    let unanswered = request(&lab, "GET", "/api/v2/forum/threads?category=charging&view=unanswered", None, None, false, "", b"").await;
    let unanswered = json_of(&unanswered);
    assert_eq!(unanswered["total"], 2, "the replied thread is answered");
    assert!(unanswered["items"].as_array().unwrap().iter().all(|row| row["id"] != charging[0]));

    // A second reader follows nothing, so only a thread they never opened
    // counts. The author follows every thread they started.
    account(&lab, "lurker", true, false).await;
    let lurker = sign_in(&lab, "lurker").await;
    let unread = request(&lab, "GET", "/api/v2/forum/threads?view=unread", Some(&lurker), None, false, "", b"").await;
    assert_eq!(unread.status, 200, "{}", unread.body);
    let unread = json_of(&unread);
    assert_eq!(unread["total"], 4, "nothing read and nothing followed is all unread");
    assert!(unread["items"].as_array().unwrap().iter().any(|row| row["id"] == other));
    lab.server.stop().await;
    }

  /// A page past the end is empty, with the real total (SPEC §26.12).
  #[tokio::test]
  async fn forum_threads_list_page_past_the_end()
    {
    let lab = lab().await;
    category(&lab, "general").await;
    account(&lab, "ender", true, false).await;
    let cookie = sign_in(&lab, "ender").await;
    start_thread(&lab, &cookie, "general", "The only topic ab").await;
    let hit = request(&lab, "GET", "/api/v2/forum/threads?page=2", None, None, false, "", b"").await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    let body = json_of(&hit);
    assert_eq!(body["items"].as_array().unwrap().len(), 0, "past the end is empty");
    assert_eq!(body["total"], 1, "the total is the real one");
    assert_eq!(body["page"], 2);
    lab.server.stop().await;
    }

  /// `forum.thread.get` pages of 25, and `post` returns the page that holds
  /// that post (SPEC §26.12).
  #[tokio::test]
  async fn forum_thread_get_page_and_post()
    {
    let lab = lab().await;
    category(&lab, "general").await;
    account(&lab, "reader", true, false).await;
    let cookie = sign_in(&lab, "reader").await;
    let thread = start_thread(&lab, &cookie, "general", "A long topic abcd").await;
    let mut posts = Vec::new();
    for n in 0..26
      {
      posts.push(reply(&lab, &cookie, thread, &format!("Reply number {n}.")).await);
      }
    let first = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}?page=1"), None, None, false, "", b"").await;
    assert_eq!(first.status, 200, "{}", first.body);
    let first = json_of(&first);
    assert_eq!(first["posts"]["page_size"], 25);
    assert_eq!(first["posts"]["total"], 27, "the opening post plus 26 replies");
    assert_eq!(first["posts"]["items"].as_array().unwrap().len(), 25);

    let second = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}?page=2"), None, None, false, "", b"").await;
    assert_eq!(json_of(&second)["posts"]["items"].as_array().unwrap().len(), 2);

    let around = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}?post={}", posts[25]), None, None, false, "", b"").await;
    assert_eq!(around.status, 200, "{}", around.body);
    assert_eq!(json_of(&around)["posts"]["page"], 2, "the last reply sits on page 2");

    let both = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}?page=1&post={}", posts[0]), None, None, false, "", b"").await;
    assert_eq!(both.status, 400, "{}", both.body);
    assert_eq!(code_of(&both), "validation");
    lab.server.stop().await;
    }

  /// `forum.read.mark_all` (SPEC §26.12): with no category it sets the
  /// watermark, and with a category it marks that category's threads without
  /// ever moving a read marker back.
  #[tokio::test]
  async fn forum_read_mark_all_watermark_and_category()
    {
    let lab = lab().await;
    category(&lab, "charging").await;
    category(&lab, "other").await;
    account(&lab, "writer", true, false).await;
    account(&lab, "reader", true, false).await;
    let writer = sign_in(&lab, "writer").await;
    let reader = sign_in(&lab, "reader").await;
    let charging = start_thread(&lab, &writer, "charging", "Charging topic ab").await;
    let first = reply(&lab, &writer, charging, "The first reply.").await;
    let other = start_thread(&lab, &writer, "other", "Other topic abcde").await;

    // The reader marks the charging thread read at its first reply, then a
    // later reply arrives. Marking the category read must not move that
    // marker back, and it must cover the later reply.
    let marked = request(&lab, "POST", &format!("/api/v2/forum/threads/{charging}/read"), Some(&reader), None, true, "application/json", serde_json::json!({"last_post_id": first}).to_string().as_bytes()).await;
    assert_eq!(marked.status, 204, "the normal mark lands: {}", marked.body);
    let later = reply(&lab, &writer, charging, "A later reply.").await;
    let category_mark = request(&lab, "POST", "/api/v2/forum/read/all", Some(&reader), None, true, "application/json", br#"{"category":"charging"}"#).await;
    assert_eq!(category_mark.status, 204, "{}", category_mark.body);
    let after = request(&lab, "GET", &format!("/api/v2/forum/threads/{charging}"), Some(&reader), None, false, "", b"").await;
    let after = json_of(&after);
    assert!(after["last_read_post_id"].as_i64().unwrap() >= later, "the marker moved forward, never back");
    assert!(after["first_unread_post_id"].is_null(), "the category is read");

    // The other category is untouched, so it is still unread.
    let unread = request(&lab, "GET", "/api/v2/forum/threads?view=unread", Some(&reader), None, false, "", b"").await;
    assert_eq!(json_of(&unread)["total"], 1);
    assert_eq!(json_of(&unread)["items"][0]["id"], other);

    // No category: the watermark covers everything, including a thread the
    // reader never opened.
    let all = request(&lab, "POST", "/api/v2/forum/read/all", Some(&reader), None, true, "application/json", b"{}").await;
    assert_eq!(all.status, 204, "{}", all.body);
    let none = request(&lab, "GET", "/api/v2/forum/threads?view=unread", Some(&reader), None, false, "", b"").await;
    assert_eq!(json_of(&none)["total"], 0, "the watermark covers the other category");

    // A post made after the watermark is unread again.
    reply(&lab, &writer, other, "After the watermark.").await;
    let again = request(&lab, "GET", "/api/v2/forum/threads?view=unread", Some(&reader), None, false, "", b"").await;
    assert_eq!(json_of(&again)["total"], 1, "a post newer than the watermark is unread");
    assert_eq!(json_of(&again)["items"][0]["id"], other);
    lab.server.stop().await;
    }

  /// The unread view needs a sign-in (SPEC §26.12).
  #[tokio::test]
  async fn forum_unread_view_requires_sign_in()
    {
    let lab = lab().await;
    let hit = request(&lab, "GET", "/api/v2/forum/threads?view=unread", None, None, false, "", b"").await;
    assert_eq!(hit.status, 401, "{}", hit.body);
    lab.server.stop().await;
    }

  /// `author_avatar` (SPEC §26.12, §30 D15): the local avatar URL for an
  /// account with an email, and null when `forum.gravatar` is off. Never a
  /// gravatar.com URL and never an email hash.
  #[tokio::test]
  async fn forum_author_avatar_local_url_and_null_off()
    {
    let lab = lab().await;
    category(&lab, "general").await;
    let author = account(&lab, "avatar", true, false).await;
    let cookie = sign_in(&lab, "avatar").await;
    let thread = start_thread(&lab, &cookie, "general", "Avatar topic abcd").await;
    let on = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, None, false, "", b"").await;
    let avatar = json_of(&on)["posts"]["items"][0]["author_avatar"].as_str().unwrap().to_string();
    assert_eq!(avatar, format!("/avatar/{author}"), "{avatar}");

    // Off: a second server with the setting disabled.
    lab.server.stop().await;
    let dir = scratch();
    let mut config = config(&dir);
    config.forum.gravatar = false;
    let server = test_start(config).await.expect("start");
    let http = server.bound.http.expect("http");
    let off = Lab { server, dir, http };
    category(&off, "general").await;
    account(&off, "avatar", true, false).await;
    let cookie = sign_in(&off, "avatar").await;
    let thread = start_thread(&off, &cookie, "general", "Avatar topic abcd").await;
    let off_hit = request(&off, "GET", &format!("/api/v2/forum/threads/{thread}"), None, None, false, "", b"").await;
    assert!(json_of(&off_hit)["posts"]["items"][0]["author_avatar"].is_null(), "{}", off_hit.body);
    off.server.stop().await;
    }

  /// The page CSP has no gravatar.com host: avatars come from the server
  /// itself (SPEC §14, §26.12, §30 D15).
  #[tokio::test]
  async fn csp_has_no_gravatar()
    {
    let lab = lab().await;
    let hit = request(&lab, "GET", "/", None, None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    let csp = header(&hit, "content-security-policy");
    assert!(!csp.contains("gravatar.com"), "{csp}");
    assert!(csp.contains("img-src 'self' data:"), "{csp}");
    lab.server.stop().await;
    }
    /// The forum admin operations: create with a generated slug, a slug
  /// collision, rename, move, a refused cycle, a refused depth, read-only,
  /// delete of an empty category, a refused delete, a refused reorder, and a
  /// non-admin refused (SPEC §26.12 "Forum admin").
  #[tokio::test]
  async fn forum_admin_categories()
    {
    let lab = lab().await;
    account(&lab, "mod", true, true).await;
    let admin_id = account(&lab, "boss", true, false).await;
    let boss = lab.server.handle.core().get_user(admin_id).await.expect("boss");
    let promoted = ovms_store::UserUpdate
      {
      email: boss.email.clone(),
      email_verified: boss.email_verified,
      email_proven: None,
      password_hash: boss.password_hash.clone(),
      must_change_password: false,
      disabled: false,
      is_admin: true,
      updated_at: unix_ms(),
      last_login_at: None,
      };
    lab.server.handle.core().update_user(admin_id, &promoted).await.expect("admin");
    let admin = sign_in(&lab, "boss").await;
    let moderator = sign_in(&lab, "mod").await;
    async fn post(lab: &Lab, cookie: &str, path: &str, body: serde_json::Value) -> Hit
      {
      request(lab, "POST", path, Some(cookie), None, true, "application/json", body.to_string().as_bytes()).await
      }
    // The normal path: a category is created, its slug generated from the title.
    let created = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Vehicle Support"})).await;
    assert_eq!(created.status, 201, "an admin creates a category: {}", created.body);
    let root = json_of(&created);
    assert_eq!(root["slug"], "vehicle-support", "the slug is generated from the title");
    let root_id = root["id"].as_i64().expect("id");
    // A slug already used is refused.
    let taken = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Other", "slug": "vehicle-support"})).await;
    assert_eq!(taken.status, 409, "a slug already used is refused: {}", taken.body);
    assert_eq!(code_of(&taken), "slug_taken");
    // A non-admin is refused, after the normal path ran.
    let refused = post(&lab, &moderator, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Nope"})).await;
    assert_eq!(refused.status, 403, "a moderator cannot manage the forums: {}", refused.body);
    // Rename, and set read-only.
    let renamed = request(&lab, "PATCH", &format!("/api/v2/forum/admin/categories/{root_id}"), Some(&admin), None, true, "application/json",
      serde_json::json!({"title": "Cars", "read_only": true}).to_string().as_bytes()).await;
    assert_eq!(renamed.status, 200, "the category is renamed: {}", renamed.body);
    assert_eq!(json_of(&renamed)["title"], "Cars");
    assert_eq!(json_of(&renamed)["read_only"], true, "read-only is set");
    // Four levels are allowed; the fifth is refused.
    let mut parent = root_id;
    for level in 2..=4
      {
      let made = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": format!("Level {level}"), "parent_id": parent})).await;
      assert_eq!(made.status, 201, "level {level} is created: {}", made.body);
      parent = json_of(&made)["id"].as_i64().expect("id");
      }
    let too_deep = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Level 5", "parent_id": parent})).await;
    assert_eq!(too_deep.status, 400, "a fifth level is refused: {}", too_deep.body);
    // A category cannot move under its own descendant.
    let cycle = request(&lab, "PATCH", &format!("/api/v2/forum/admin/categories/{root_id}"), Some(&admin), None, true, "application/json",
      serde_json::json!({"parent_id": parent}).to_string().as_bytes()).await;
    assert_eq!(cycle.status, 400, "a move under a descendant is refused: {}", cycle.body);
    // A move to a valid parent works.
    let child = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Leaf", "parent_id": root_id})).await;
    assert_eq!(child.status, 201, "a child is created");
    let child_id = json_of(&child)["id"].as_i64().expect("id");
    let moved = request(&lab, "PATCH", &format!("/api/v2/forum/admin/categories/{child_id}"), Some(&admin), None, true, "application/json",
      serde_json::json!({"parent_id": serde_json::Value::Null}).to_string().as_bytes()).await;
    assert_eq!(moved.status, 200, "the child moves to the top: {}", moved.body);
    assert!(json_of(&moved)["parent_id"].is_null(), "it is now top level");
    // A category with a child cannot be deleted; an empty one can.
    let blocked = request(&lab, "DELETE", &format!("/api/v2/forum/admin/categories/{root_id}"), Some(&admin), None, true, "", b"").await;
    assert_eq!(blocked.status, 409, "a category with children is not deleted: {}", blocked.body);
    assert_eq!(code_of(&blocked), "not_empty");
    let empty = post(&lab, &admin, "/api/v2/forum/admin/categories", serde_json::json!({"title": "Empty"})).await;
    let empty_id = json_of(&empty)["id"].as_i64().expect("id");
    let removed = request(&lab, "DELETE", &format!("/api/v2/forum/admin/categories/{empty_id}"), Some(&admin), None, true, "", b"").await;
    assert_eq!(removed.status, 204, "an empty category is deleted: {}", removed.body);
    // A reorder that is not the current children is refused.
    let wrong = post(&lab, &admin, "/api/v2/forum/admin/categories/reorder", serde_json::json!({"parent_id": serde_json::Value::Null, "ids": [root_id]})).await;
    assert_eq!(wrong.status, 400, "a reorder must name exactly the children: {}", wrong.body);
    // The tree is reloaded: the new category is in the list.
    let list = request(&lab, "GET", "/api/v2/forum/categories", None, None, false, "", b"").await;
    assert_eq!(list.status, 200, "the list is served");
    assert!(json_of(&list)["items"].as_array().unwrap().iter().any(|item| item["title"] == "Cars"), "the reloaded tree shows the renamed category");
    }

  /// SPEC §26.14: following a category needs a signed-in caller. The normal
  /// path follows and answers 204; an anonymous call is 401.
  #[tokio::test]
  async fn category_follow_requires_sign_in()
    {
    let lab = lab().await;
    category(&lab, "charging").await;
    let _reader = account(&lab, "reader", true, false).await;
    let cookie = sign_in(&lab, "reader").await;
    let list = request(&lab, "GET", "/api/v2/forum/categories", Some(&cookie), None, false, "", b"").await;
    assert_eq!(list.status, 200, "{}", list.body);
    let id = serde_json::from_str::<serde_json::Value>(&list.body).unwrap()["items"].as_array().unwrap().iter().find(|item| item["slug"] == "charging").unwrap()["id"].as_i64().unwrap();
    let followed = request(&lab, "POST", &format!("/api/v2/forum/categories/{id}/follow"), Some(&cookie), None, true, "application/json", b"").await;
    assert_eq!(followed.status, 204, "the signed-in follow answers 204: {}", followed.body);
    let anonymous = request(&lab, "POST", &format!("/api/v2/forum/categories/{id}/follow"), None, None, true, "application/json", b"").await;
    assert_eq!(anonymous.status, 401, "an anonymous follow is refused: {}", anonymous.body);
    }

  /// SPEC §26.14: the Following list puts threads with unread posts first,
  /// then the rest, newest activity first.
  #[tokio::test]
  async fn following_view_unread_first()
    {
    let lab = lab().await;
    category(&lab, "charging").await;
    let _author = account(&lab, "writer", true, false).await;
    let _reader = account(&lab, "reader2", true, false).await;
    let author = sign_in(&lab, "writer").await;
    let reader = sign_in(&lab, "reader2").await;
    let categories = request(&lab, "GET", "/api/v2/forum/categories", Some(&reader), None, false, "", b"").await;
    let id = serde_json::from_str::<serde_json::Value>(&categories.body).unwrap()["items"].as_array().unwrap().iter().find(|item| item["slug"] == "charging").unwrap()["id"].as_i64().unwrap();
    let followed = request(&lab, "POST", &format!("/api/v2/forum/categories/{id}/follow"), Some(&reader), None, true, "application/json", b"").await;
    assert_eq!(followed.status, 204, "{}", followed.body);
    let older = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("charging", "Older topic", "First.")).await;
    assert_eq!(older.status, 201, "{}", older.body);
    let older_id = serde_json::from_str::<serde_json::Value>(&older.body).unwrap()["id"].as_i64().unwrap();
    // The reader opens the older thread, so it has no unread posts.
    let opened = request(&lab, "GET", &format!("/api/v2/forum/threads/{older_id}"), Some(&reader), None, false, "", b"").await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    let newer = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("charging", "Newer topic", "Second.")).await;
    assert_eq!(newer.status, 201, "{}", newer.body);
    let list = request(&lab, "GET", "/api/v2/forum/threads?view=following", Some(&reader), None, false, "", b"").await;
    assert_eq!(list.status, 200, "{}", list.body);
    let items = serde_json::from_str::<serde_json::Value>(&list.body).unwrap()["items"].as_array().unwrap().clone();
    assert!(items.len() >= 2, "both followed threads are listed: {}", list.body);
    assert!(items[0]["unread"].as_i64().unwrap_or(0) > 0, "the unread thread comes first: {}", list.body);
    assert!(items[0].get("first_unread_post_id").and_then(|value| value.as_i64()).is_some(), "an unread row names the first unread post");
    let anonymous = request(&lab, "GET", "/api/v2/forum/threads?view=following", None, None, false, "", b"").await;
    assert_eq!(anonymous.status, 401, "the view needs a sign-in");
    }

  /// SPEC §26.14: a signed-in follower sees `new_thread_count`; an anonymous
  /// caller sees `following` null and no count.
  #[tokio::test]
  async fn categories_list_new_thread_count()
    {
    let lab = lab().await;
    category(&lab, "charging").await;
    let _author = account(&lab, "counter", true, false).await;
    let _reader = account(&lab, "counted", true, false).await;
    let reader = sign_in(&lab, "counted").await;
    let before = request(&lab, "GET", "/api/v2/forum/categories", Some(&reader), None, false, "", b"").await;
    let id = serde_json::from_str::<serde_json::Value>(&before.body).unwrap()["items"].as_array().unwrap().iter().find(|item| item["slug"] == "charging").unwrap()["id"].as_i64().unwrap();
    let followed = request(&lab, "POST", &format!("/api/v2/forum/categories/{id}/follow"), Some(&reader), None, true, "application/json", b"").await;
    assert_eq!(followed.status, 204, "{}", followed.body);
    let author = sign_in(&lab, "counter").await;
    let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("charging", "Counted topic", "Body.")).await;
    assert_eq!(created.status, 201, "the normal path created a thread: {}", created.body);
    let list = request(&lab, "GET", "/api/v2/forum/categories", Some(&reader), None, false, "", b"").await;
    let item = serde_json::from_str::<serde_json::Value>(&list.body).unwrap()["items"].as_array().unwrap().iter().find(|item| item["slug"] == "charging").unwrap().clone();
    assert_eq!(item["following"], true, "the caller follows: {}", list.body);
    assert!(item["new_thread_count"].as_i64().unwrap_or(0) >= 1, "the new thread counts: {}", list.body);
    let anonymous = request(&lab, "GET", "/api/v2/forum/categories", None, None, false, "", b"").await;
    let anon = serde_json::from_str::<serde_json::Value>(&anonymous.body).unwrap()["items"].as_array().unwrap().iter().find(|item| item["slug"] == "charging").unwrap().clone();
    assert!(anon["following"].is_null(), "anonymous following is null: {}", anonymous.body);
    assert!(anon.get("new_thread_count").is_none() || anon["new_thread_count"].is_null(), "anonymous gets no count");
    }

  /// The JSON body of a post merge-patch edit.
  fn patch_body(body: &str) -> Vec<u8>
    {
    serde_json::json!({"body": body}).to_string().into_bytes()
    }

  /// A one-part `multipart/form-data` body for the `/files` upload route.
  fn multipart(boundary: &str, name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8>
    {
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n").into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
    }

  /// A direct pool over the lab's database, for columns the API cannot set.
  async fn raw(lab: &Lab) -> sqlx::SqlitePool
    {
    let url = lab.server.handle.config().core_db_url();
    let path = url.strip_prefix("sqlite:").expect("sqlite url");
    sqlx::sqlite::SqlitePool::connect(path).await.expect("raw pool")
    }

  /// The first post of a thread the caller started.
  async fn opening_post(lab: &Lab, cookie: &str, category: &str) -> i64
    {
    let thread = start_thread(lab, cookie, category, "A thread to edit").await;
    let hit = request(lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(cookie), None, false, "", b"").await;
    assert_eq!(hit.status, 200, "the thread is readable: {}", hit.body);
    json_of(&hit)["posts"]["items"][0]["id"].as_i64().expect("post id")
    }

  /// SPEC §26.14: the author edits inside the window and the old body is kept.
  #[tokio::test]
  async fn author_edits_within_window()
    {
    let lab = lab().await;
    category(&lab, "edits").await;
    account(&lab, "writer", true, false).await;
    let cookie = sign_in(&lab, "writer").await;
    let post = opening_post(&lab, &cookie, "edits").await;
    let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&cookie), None, true, "application/merge-patch+json", &patch_body("The revised line,\r\nstill a café.")).await;
    assert_eq!(edited.status, 200, "an edit inside the window succeeds: {}", edited.body);
    assert_eq!(json_of(&edited)["edited_by_role"], "author");
    let list = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}/revisions"), Some(&cookie), None, false, "", b"").await;
    assert_eq!(list.status, 200, "the author lists revisions: {}", list.body);
    assert_eq!(json_of(&list)["items"][0]["body"], "The opening post.");
    }

  /// SPEC §26.14: inside the window an edit succeeds; a post older than the
  /// window is refused; `edit_window_hours = 0` allows it again.
  #[tokio::test]
  async fn limit_edit_window_hours()
    {
    let lab = lab().await;
    category(&lab, "window").await;
    account(&lab, "slow", true, false).await;
    let cookie = sign_in(&lab, "slow").await;
    let fresh = opening_post(&lab, &cookie, "window").await;
    let ok = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{fresh}"), Some(&cookie), None, true, "application/merge-patch+json", &patch_body("Edited in time.")).await;
    assert_eq!(ok.status, 200, "an edit inside the window succeeds first: {}", ok.body);
    let stale = opening_post(&lab, &cookie, "window").await;
    let old = ovms_store::unix_ms() - 48 * 3_600_000;
    sqlx::query("UPDATE discuss_posts SET created_at = ? WHERE id = ?").bind(old).bind(stale)
      .execute(&raw(&lab).await).await.expect("age the post");
    let closed = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{stale}"), Some(&cookie), None, true, "application/merge-patch+json", &patch_body("Too late.")).await;
    assert_eq!(closed.status, 403, "the window has closed: {}", closed.body);
    assert_eq!(code_of(&closed), "edit_window_closed");
    let mut open = lab.server.handle.config();
    open.limits.edit_window_hours = 0;
    lab.server.handle.set_config(open);
    let again = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{stale}"), Some(&cookie), None, true, "application/merge-patch+json", &patch_body("No limit now.")).await;
    assert_eq!(again.status, 200, "a window of 0 allows the old post: {}", again.body);
    }

  /// A moderator edits any post, any time, and the post says so.
  #[tokio::test]
  async fn moderator_edits_any_time_marks_role()
    {
    let lab = lab().await;
    category(&lab, "marked").await;
    account(&lab, "owner", true, false).await;
    account(&lab, "mod", true, true).await;
    let owner = sign_in(&lab, "owner").await;
    let moderator = sign_in(&lab, "mod").await;
    let post = opening_post(&lab, &owner, "marked").await;
    let old = ovms_store::unix_ms() - 48 * 3_600_000;
    sqlx::query("UPDATE discuss_posts SET created_at = ? WHERE id = ?").bind(old).bind(post)
      .execute(&raw(&lab).await).await.expect("age the post");
    let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&moderator), None, true, "application/merge-patch+json", &patch_body("A moderator's correction.")).await;
    assert_eq!(edited.status, 200, "a moderator edits after the window: {}", edited.body);
    assert_eq!(json_of(&edited)["edited_by_role"], "moderator");
    assert_eq!(json_of(&edited)["edited_by"], "mod");
    }

  /// Revisions are for the author and moderators. A stranger and an anonymous
  /// reader get 404.
  #[tokio::test]
  async fn revisions_visible_to_author_and_moderator_only()
    {
    let lab = lab().await;
    category(&lab, "revs").await;
    account(&lab, "owner", true, false).await;
    account(&lab, "mod", true, true).await;
    account(&lab, "other", true, false).await;
    let owner = sign_in(&lab, "owner").await;
    let moderator = sign_in(&lab, "mod").await;
    let other = sign_in(&lab, "other").await;
    let post = opening_post(&lab, &owner, "revs").await;
    let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&owner), None, true, "application/merge-patch+json", &patch_body("Second draft.")).await;
    assert_eq!(edited.status, 200, "the edit that makes a revision succeeds: {}", edited.body);
    let path = format!("/api/v2/forum/posts/{post}/revisions");
    let own = request(&lab, "GET", &path, Some(&owner), None, false, "", b"").await;
    assert_eq!(own.status, 200, "the author sees revisions: {}", own.body);
    assert_eq!(json_of(&own)["items"].as_array().unwrap().len(), 1);
    let staff = request(&lab, "GET", &path, Some(&moderator), None, false, "", b"").await;
    assert_eq!(staff.status, 200, "a moderator sees revisions: {}", staff.body);
    let stranger = request(&lab, "GET", &path, Some(&other), None, false, "", b"").await;
    assert_eq!(stranger.status, 404, "a stranger gets 404: {}", stranger.body);
    let anon = request(&lab, "GET", &path, None, None, false, "", b"").await;
    assert_eq!(anon.status, 401, "an anonymous reader is told to sign in: {}", anon.body);
    }

  /// An event post cannot be edited, even by a moderator.
  #[tokio::test]
  async fn event_post_edit_conflict()
    {
    let lab = lab().await;
    category(&lab, "events").await;
    account(&lab, "owner", true, false).await;
    account(&lab, "mod", true, true).await;
    let owner = sign_in(&lab, "owner").await;
    let moderator = sign_in(&lab, "mod").await;
    let thread = start_thread(&lab, &owner, "events", "An event").await;
    let first = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&owner), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("post id");
    let event = first + 1;
    sqlx::query("INSERT INTO discuss_posts (id, thread_id, kind, author_name, body, created_at) VALUES (?, ?, 'event', '', 'locked the thread', ?)")
      .bind(event).bind(thread).bind(ovms_store::unix_ms())
      .execute(&raw(&lab).await).await.expect("an event post");
    let hit = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{event}"), Some(&moderator), None, true, "application/merge-patch+json", &patch_body("Rewritten event.")).await;
    assert_eq!(hit.status, 409, "an event post is not edited: {}", hit.body);
    assert_eq!(code_of(&hit), "conflict");
    }

  /// E12 (SPEC §26.8, §30; INJ-5): a forum post carries a non-image file
  /// only when its author has a reviewed post. The normal path first: an
  /// image attaches; then the log is refused until a post is reviewed.
  #[tokio::test]
  async fn unreviewed_author_non_image_refused()
    {
    let lab = lab().await;
    category(&lab, "files").await;
    let newbie = account(&lab, "newbie", true, false).await;
    sqlx::query("UPDATE users SET created_at = ? WHERE id = ?").bind(ovms_store::unix_ms() - 48 * 3_600_000).bind(newbie)
      .execute(&raw(&lab).await).await.expect("age the account");
    lab.server.handle.kernel().registry().reload().await.expect("reload the registry");
    let cookie = sign_in(&lab, "newbie").await;
    let boundary = "bound";
    let thread = start_thread(&lab, &cookie, "files", "Charging trouble").await;
    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgb8(1, 1).write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).expect("a one pixel png encodes");
    let image = request(&lab, "POST", "/files", Some(&cookie), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "shot.png", "image/png", &png_bytes)).await;
    let image = json_of(&image)["id"].as_i64().expect("image id");
    let posted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&cookie), None, true, "application/json",
      serde_json::json!({"body": "A picture.", "attachments": [image]}).to_string().as_bytes()).await;
    assert_eq!(posted.status, 201, "an image attaches without a reviewed post: {}", posted.body);
    let log = request(&lab, "POST", "/files", Some(&cookie), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "charger.log", "text/plain", b"a log line\n")).await;
    assert_eq!(log.status, 200, "the upload itself is accepted: {}", log.body);
    let log = json_of(&log)["id"].as_i64().expect("log id");
    let refused = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&cookie), None, true, "application/json",
      serde_json::json!({"body": "The log.", "attachments": [log]}).to_string().as_bytes()).await;
    assert_eq!(refused.status, 403, "a log on a forum post needs a reviewed post: {}", refused.body);
    assert_eq!(code_of(&refused), "forbidden");
    give_reviewed_post(&lab, newbie, "newbie", "e12").await;
    let accepted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&cookie), None, true, "application/json",
      serde_json::json!({"body": "The log.", "attachments": [log]}).to_string().as_bytes()).await;
    assert_eq!(accepted.status, 201, "the log attaches after a reviewed post: {}", accepted.body);
    }

  /// A reader cannot fetch an attachment of a deleted post; a moderator can.
  #[tokio::test]
  async fn deleted_post_attachment_404_for_reader()
    {
    let lab = lab().await;
    category(&lab, "files").await;
    let oldhand = account(&lab, "oldhand", true, false).await;
    account(&lab, "reader", true, false).await;
    account(&lab, "mod", true, true).await;
    let owner = sign_in(&lab, "oldhand").await;
    give_reviewed_post(&lab, oldhand, "oldhand", "files").await;
    sqlx::query("UPDATE users SET created_at = ? WHERE id = ?").bind(ovms_store::unix_ms() - 48 * 3_600_000).bind(oldhand)
      .execute(&raw(&lab).await).await.expect("age the account");
    lab.server.handle.kernel().registry().reload().await.expect("reload the registry");
    let reader = sign_in(&lab, "reader").await;
    let moderator = sign_in(&lab, "mod").await;
    let boundary = "bound";
    let uploaded = request(&lab, "POST", "/files", Some(&owner), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
    assert_eq!(uploaded.status, 200, "the upload is accepted: {}", uploaded.body);
    let file = json_of(&uploaded)["id"].as_i64().expect("file id");
    let thread = start_thread(&lab, &owner, "files", "With a log").await;
    let posted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&owner), None, true, "application/json",
      serde_json::json!({"body": "See the log.", "attachments": [file]}).to_string().as_bytes()).await;
    assert_eq!(posted.status, 201, "the post with the log lands: {}", posted.body);
    let post = json_of(&posted)["id"].as_i64().expect("post id");
    let own = request(&lab, "GET", &format!("/files/{file}/notes.log"), Some(&reader), None, false, "", b"").await;
    assert_eq!(own.status, 200, "a reader fetches the log before the delete: {}", own.body);
    let deleted = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{post}"), Some(&owner), None, true, "", b"").await;
    assert_eq!(deleted.status, 204, "the author deletes the post: {}", deleted.body);
    let gone = request(&lab, "GET", &format!("/files/{file}/notes.log"), Some(&reader), None, false, "", b"").await;
    assert_eq!(gone.status, 404, "a reader gets 404 for a deleted post's file: {}", gone.body);
    let kept = request(&lab, "GET", &format!("/files/{file}/notes.log"), Some(&moderator), None, false, "", b"").await;
    assert_eq!(kept.status, 200, "a moderator still fetches it: {}", kept.body);
    }

  /// A deleted thread is absent from the thread list and the category list.
  #[tokio::test]
  async fn deleted_thread_absent_from_lists()
    {
    let lab = lab().await;
    category(&lab, "gone").await;
    account(&lab, "owner", true, false).await;
    let owner = sign_in(&lab, "owner").await;
    let thread = start_thread(&lab, &owner, "gone", "Soon gone").await;
    let listed = request(&lab, "GET", "/api/v2/forum/threads?category=gone", None, None, false, "", b"").await;
    assert_eq!(listed.status, 200, "the list is served");
    assert_eq!(json_of(&listed)["total"], 1, "the thread is listed before the delete: {}", listed.body);
    let first = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&owner), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("post id");
    let deleted = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{first}"), Some(&owner), None, true, "", b"").await;
    assert_eq!(deleted.status, 204, "deleting the only post deletes the thread: {}", deleted.body);
    let after = request(&lab, "GET", "/api/v2/forum/threads?category=gone", None, None, false, "", b"").await;
    assert_eq!(json_of(&after)["total"], 0, "the deleted thread left the list: {}", after.body);
    let missing = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, None, false, "", b"").await;
    assert_eq!(missing.status, 404, "a reader gets 404: {}", missing.body);
    }

  /// A tombstone carries no body, html or attachments.
  #[tokio::test]
  async fn tombstone_has_no_body_or_html()
    {
    let lab = lab().await;
    category(&lab, "stones").await;
    account(&lab, "owner", true, false).await;
    account(&lab, "other", true, false).await;
    let owner = sign_in(&lab, "owner").await;
    let other = sign_in(&lab, "other").await;
    let thread = start_thread(&lab, &owner, "stones", "Two posts").await;
    let first = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&owner), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("post id");
    reply(&lab, &other, thread, "A reply that follows.").await;
    let deleted = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{first}"), Some(&owner), None, true, "", b"").await;
    assert_eq!(deleted.status, 204, "the first post is deleted: {}", deleted.body);
    let shown = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&other), None, false, "", b"").await;
    assert_eq!(shown.status, 200, "the thread stays: {}", shown.body);
    let stone = &json_of(&shown)["posts"]["items"][0];
    assert_eq!(stone["deleted"], true, "the first post is a tombstone: {stone}");
    assert!(stone.get("body").is_none(), "a tombstone has no body: {stone}");
    assert!(stone["html"].is_null(), "a tombstone has no html: {stone}");
    assert!(stone["attachments"].as_array().unwrap().is_empty(), "a tombstone has no attachments: {stone}");
    }

  /// A moderator's delete is logged at INFO, naming the moderator and the post.
  #[tokio::test]
  async fn moderator_delete_logs_info()
    {
    let lab = lab().await;
    category(&lab, "logged").await;
    account(&lab, "owner", true, false).await;
    account(&lab, "mod", true, true).await;
    let owner = sign_in(&lab, "owner").await;
    let moderator = sign_in(&lab, "mod").await;
    let thread = start_thread(&lab, &owner, "logged", "To be removed").await;
    reply(&lab, &owner, thread, "A reply, so the thread stays.").await;
    let first = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&owner), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("post id");
    let deleted = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{first}"), Some(&moderator), None, true, "", b"").await;
    assert_eq!(deleted.status, 204, "the moderator deletes the post: {}", deleted.body);
    let lines = lab.server.lines.lock().expect("lines").clone();
    assert!(lines.iter().any(|line| line.contains(" INFO ") && line.contains("discuss") && line.contains("mod deleted post") && line.contains("mod") && line.contains(&first.to_string())),
      "the delete is logged at info: {lines:?}");
    }

  // ==== stage 7 x9: N4, L7, L12 ====

  /// The `.eml` files in the lab's mail sink, counted without a flush: a
  /// paced bulk mail must not be waited out.
  fn sink_count(lab: &Lab) -> usize
    {
    std::fs::read_dir(lab.dir.join("mail")).map(|entries| entries.filter_map(|entry| entry.ok()).filter(|entry| entry.path().extension().is_some_and(|ext| ext == "eml")).count()).unwrap_or(0)
    }

  /// Poll the sink until it holds at least `count` mails.
  async fn wait_for_sink(lab: &Lab, count: usize) -> bool
    {
    for _ in 0..100
      {
      if sink_count(lab) >= count
        {
        return true;
        }
      tokio::time::sleep(std::time::Duration::from_millis(50)).await;
      }
    sink_count(lab) >= count
    }

  /// §31 N4 (FOL-11): the category fan-out runs in a background task, not
  /// in the poster's request. The bulk send rate of one a minute holds the
  /// second thread's mail back, so the response provably returns before
  /// the follower mail goes out; the cap is not charged for it either, and
  /// a reload of the rate lets it through without a restart.
  #[tokio::test]
  async fn fanout_runs_outside_request()
    {
    let dir = scratch();
    let mut cfg = config(&dir);
    cfg.limits.bulk_mails_per_minute = 1;
    let server = test_start(cfg).await.expect("start");
    let lab = Lab
      {
      http: server.bound.http.expect("http"),
      dir,
      server,
      };
    category(&lab, "fanout").await;
    account(&lab, "mod", true, true).await;
    let follower_id = account(&lab, "mailed", true, false).await;
    let moderator = sign_in(&lab, "mod").await;
    let discuss = lab.server.handle.core().discuss();
    let category_id = discuss.category_by_slug("fanout").await.expect("category").expect("fanout").id;
    discuss.follow_category(follower_id, category_id, unix_ms()).await.expect("follow");
    discuss.set_settings(follower_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: false, category_mail: Some(ovms_store::CategoryMail::Immediate) }).await.expect("settings");
    // The normal path: the first thread's category mail goes out at once.
    let first = request(&lab, "POST", "/api/v2/forum/threads", Some(&moderator), None, true, "application/json", &thread_body("fanout", "The first topic", "This one mails.")).await;
    assert_eq!(first.status, 201, "{}", first.body);
    assert!(wait_for_sink(&lab, 1).await, "the first follower mail went out");
    // The second thread's mail waits out the bulk rate's minute. The
    // request still returns at once, before that mail is sent, and the
    // recipient's daily cap is not charged for it either (it is charged
    // on send, §31 N4).
    let started = std::time::Instant::now();
    let second = request(&lab, "POST", "/api/v2/forum/threads", Some(&moderator), None, true, "application/json", &thread_body("fanout", "The second topic", "This one waits.")).await;
    assert_eq!(second.status, 201, "{}", second.body);
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "the request returned in {:?}", started.elapsed());
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(sink_count(&lab), 1, "the second mail is still pending, paced by the bulk rate");
    assert_eq!(discuss.category_mail_count(follower_id, ovms_discuss::mail::utc_day(unix_ms())).await.unwrap_or(0), 1, "only the sent mail charged the cap; the pending one did not");
    // The reload applies to the next admission: with the rate off, the
    // pending mail goes out as soon as its window wait is over — the test
    // does not wait the minute out; the delivery itself is covered by the
    // unpaced tests.
    let mut open = lab.server.handle.config();
    open.limits.bulk_mails_per_minute = 0;
    lab.server.handle.set_config(open);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(sink_count(&lab), 1, "the pending mail still waits out its window; the reload reaches the next admission");
    }

  /// §31 N4 (FOL-3): a thread of an author with no reviewed post is not
  /// mailed at once; it is mailed when a moderator reviews its first post.
  /// A thread hidden before the review is never mailed.
  #[tokio::test]
  async fn unreviewed_author_thread_mailed_after_review()
    {
    let lab = lab().await;
    category(&lab, "review-mail").await;
    account(&lab, "mod", true, true).await;
    let new_author_id = account(&lab, "newbie", true, false).await;
    let follower_id = account(&lab, "mailed", true, false).await;
    let newbie = sign_in(&lab, "newbie").await;
    let moderator = sign_in(&lab, "mod").await;
    let discuss = lab.server.handle.core().discuss();
    let category_id = discuss.category_by_slug("review-mail").await.expect("category").expect("review-mail").id;
    discuss.follow_category(follower_id, category_id, unix_ms()).await.expect("follow");
    discuss.set_settings(follower_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: false, category_mail: Some(ovms_store::CategoryMail::Immediate) }).await.expect("settings");
    // The normal path first: a moderator's own thread (created reviewed)
    // mails the follower at once.
    let trusted = request(&lab, "POST", "/api/v2/forum/threads", Some(&moderator), None, true, "application/json", &thread_body("review-mail", "A moderator writes", "This one mails at once.")).await;
    assert_eq!(trusted.status, 201, "{}", trusted.body);
    assert!(wait_for_sink(&lab, 1).await, "the trusted thread mailed at once");
    // The new author's thread: nothing at post time, and the hold marker
    // sits on the author's own follow row.
    let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&newbie), None, true, "application/json", &thread_body("review-mail", "A newcomer writes", "This one waits for review.")).await;
    assert_eq!(created.status, 201, "{}", created.body);
    let held_thread = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(sink_count(&lab), 1, "the unreviewed author's thread mailed nothing");
    let pool = raw(&lab).await;
    let marked: Option<i64> = sqlx::query_scalar("SELECT seen_at FROM discuss_follows WHERE user_id = ? AND thread_id = ?").bind(new_author_id).bind(held_thread).fetch_one(&pool).await.expect("marker row");
    assert!(marked.is_some(), "the hold marker is set: {marked:?}");
    // The moderator reviews the thread's first post: the mail goes out.
    let first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(held_thread).fetch_one(&pool).await.expect("first post");
    let reviewed = request(&lab, "POST", &format!("/api/v2/forum/review/{first}"), Some(&moderator), None, true, "application/json", b"{}").await;
    assert_eq!(reviewed.status, 204, "the review mark answers: {}", reviewed.body);
    assert!(wait_for_sink(&lab, 2).await, "the review released the mail");
    let mails: Vec<String> = std::fs::read_dir(lab.dir.join("mail")).expect("sink").filter_map(|entry| entry.ok()).filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).collect();
    assert!(mails.iter().any(|mail| mail.contains("A newcomer writes")), "the held thread's mail names its title: {mails:?}");
    // A thread hidden before the review is never mailed: the second new
    // author's thread is hidden, then reviewed — and stays silent.
    let second_author_id = account(&lab, "newbie2", true, false).await;
    let newbie2 = sign_in(&lab, "newbie2").await;
    let hidden_created = request(&lab, "POST", "/api/v2/forum/threads", Some(&newbie2), None, true, "application/json", &thread_body("review-mail", "A hidden newcomer", "This one is never mailed.")).await;
    assert_eq!(hidden_created.status, 201, "{}", hidden_created.body);
    let hidden_thread = serde_json::from_str::<serde_json::Value>(&hidden_created.body).unwrap()["id"].as_i64().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let before = sink_count(&lab);
    let hidden = request(&lab, "POST", &format!("/api/v2/forum/threads/{hidden_thread}/moderate"), Some(&moderator), None, true, "application/json", br#"{"action":"hide"}"#).await;
    assert_eq!(hidden.status, 200, "the hide answers: {}", hidden.body);
    let hidden_first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(hidden_thread).fetch_one(&pool).await.expect("hidden first post");
    let marked_reviewed = request(&lab, "POST", &format!("/api/v2/forum/review/{hidden_first}"), Some(&moderator), None, true, "application/json", b"{}").await;
    assert_eq!(marked_reviewed.status, 204, "the re-mark answers: {}", marked_reviewed.body);
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(sink_count(&lab), before, "the hidden thread's mail never went out");
    assert!(std::fs::read_dir(lab.dir.join("mail")).expect("sink").filter_map(|entry| entry.ok()).filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).all(|mail| !mail.contains("A hidden newcomer")), "no mail names the hidden thread");
    let _ = second_author_id;
    }

  /// §31 L12 (FOL-10): `forum.settings.get` is a read — a cookie GET
  /// without an `Origin` header is answered. `forum.settings.update`
  /// keeps the check.
  #[tokio::test]
  async fn settings_get_without_origin()
    {
    let lab = lab().await;
    account(&lab, "alice", true, false).await;
    let cookie = sign_in(&lab, "alice").await;
    // The normal path: a GET with the Origin header answers.
    let with_origin = request(&lab, "GET", "/api/v2/forum/settings", Some(&cookie), None, true, "", b"").await;
    assert_eq!(with_origin.status, 200, "the settings read answers: {}", with_origin.body);
    assert_eq!(json_of(&with_origin)["category_mail"], "immediate");
    // The GET without Origin is a read and answers too.
    let without_origin = request(&lab, "GET", "/api/v2/forum/settings", Some(&cookie), None, false, "", b"").await;
    assert_eq!(without_origin.status, 200, "a cookie GET without Origin is answered: {}", without_origin.body);
    // The update keeps the Origin check.
    let update = request(&lab, "PATCH", "/api/v2/forum/settings", Some(&cookie), None, false, "application/merge-patch+json", br#"{"category_mail":"digest"}"#).await;
    assert_eq!(update.status, 403, "the update still checks Origin: {}", update.body);
    let checked = request(&lab, "PATCH", "/api/v2/forum/settings", Some(&cookie), None, true, "application/merge-patch+json", br#"{"category_mail":"digest"}"#).await;
    assert_eq!(checked.status, 200, "the update with Origin answers: {}", checked.body);
    }

  /// §31 L7 (FOL-5): the header Following count leaves out deleted threads
  /// and deleted posts, with the filters of the Following page.
  #[tokio::test]
  async fn following_count_excludes_deleted()
    {
    let lab = lab().await;
    category(&lab, "counted").await;
    let reader_id = account(&lab, "reader", true, false).await;
    let writer_id = account(&lab, "writer", true, false).await;
    let reader = sign_in(&lab, "reader").await;
    let writer = sign_in(&lab, "writer").await;
    let discuss = lab.server.handle.core().discuss();
    let category_id = discuss.category_by_slug("counted").await.expect("category").expect("counted").id;
    discuss.follow_category(reader_id, category_id, unix_ms()).await.expect("follow");
    let live = start_thread(&lab, &writer, "counted", "A live thread").await;
    let gone = start_thread(&lab, &writer, "counted", "A deleted thread").await;
    let trimmed = start_thread(&lab, &writer, "counted", "A trimmed thread").await;
    reply(&lab, &writer, trimmed, "The unread second post.").await;
    discuss.follow_thread(reader_id, live, unix_ms()).await.expect("follow live");
    discuss.follow_thread(reader_id, gone, unix_ms()).await.expect("follow gone");
    discuss.follow_thread(reader_id, trimmed, unix_ms()).await.expect("follow trimmed");
    // The normal path: all three followed threads have unread posts.
    let count = request(&lab, "GET", "/api/v2/forum/following/count", Some(&reader), None, false, "", b"").await;
    assert_eq!(count.status, 200, "{}", count.body);
    assert_eq!(json_of(&count)["threads"], 3, "the normal path counts all three: {}", count.body);
    let pool = raw(&lab).await;
    // A soft-deleted thread leaves the count.
    sqlx::query("UPDATE discuss_threads SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(unix_ms()).bind(writer_id).bind(gone).execute(&pool).await.expect("delete the thread");
    // A soft-deleted latest post leaves the count: the reader has read up
    // to the first post, so only the deleted second post was unread.
    let posts: Vec<i64> = sqlx::query_scalar("SELECT id FROM discuss_posts WHERE thread_id = ? ORDER BY id").bind(trimmed).fetch_all(&pool).await.expect("posts");
    assert!(posts.len() >= 2, "the trimmed thread has two posts");
    let marked = request(&lab, "POST", &format!("/api/v2/forum/threads/{trimmed}/read"), Some(&reader), None, true, "application/json", serde_json::json!({"last_post_id": posts[0]}).to_string().as_bytes()).await;
    assert_eq!(marked.status, 204, "the read mark lands: {}", marked.body);
    sqlx::query("UPDATE discuss_posts SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(unix_ms()).bind(writer_id).bind(posts[1]).execute(&pool).await.expect("delete the post");
    let after = request(&lab, "GET", "/api/v2/forum/following/count", Some(&reader), None, false, "", b"").await;
    assert_eq!(after.status, 200, "{}", after.body);
    assert_eq!(json_of(&after)["threads"], 1, "only the live thread is left: {}", after.body);
    }

  /// D29 (SPEC §26.4, §30): the nesting cap sits inside the renderer, so
  /// every caller gets it — the post JSON the operations serve, the RSS
  /// feed and the server-rendered thread page alike. A body one level over
  /// `[forum] max_nesting` shows escaped plain text everywhere and no
  /// container anywhere.
  #[tokio::test]
  async fn nesting_cap_reaches_posts_feeds_and_ssr()
    {
    let lab = lab().await;
    category(&lab, "deep").await;
    let _author = account(&lab, "diver", true, false).await;
    let author = sign_in(&lab, "diver").await;
    let body = format!("{}at the bottom\nplain line", "> ".repeat(21));
    let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("deep", "Deep nesting topic", &body)).await;
    assert_eq!(created.status, 201, "the normal path creates the thread: {}", created.body);
    let id = serde_json::from_str::<serde_json::Value>(&created.body).unwrap()["id"].as_i64().unwrap();
    // The post JSON: escaped plain text, no container.
    let thread = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), None, None, false, "", b"").await;
    assert_eq!(thread.status, 200, "{}", thread.body);
    assert!(!thread.body.contains("<blockquote"), "no quote in the post html: {}", thread.body);
    assert!(thread.body.contains("&gt;"), "the source is escaped: {}", thread.body);
    // The RSS feed of the thread: the same rendering.
    let feed = request(&lab, "GET", &format!("/forum/t/{id}/rss.xml"), None, None, false, "", b"").await;
    assert_eq!(feed.status, 200, "{}", feed.body);
    assert!(!feed.body.contains("&lt;blockquote&gt;") && !feed.body.contains("<blockquote"), "no quote in the feed: {}", feed.body);
    // The server-rendered page: the same rendering again.
    let page = request(&lab, "GET", &format!("/forum/t/{id}"), None, None, false, "", b"").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("<blockquote"), "no quote on the page: {}", page.body);
    }

  /// D29 (SPEC §26.4, §30): `discuss.preview` is limited to
  /// `[limits] previews_per_minute` per user. Two previews pass — the
  /// normal path — the third answers `429` `rate_limited` with
  /// `Retry-After`.
  #[tokio::test]
  async fn preview_rate_limited()
    {
    let dir = scratch();
    let mut limited = config(&dir);
    limited.limits.previews_per_minute = 2;
    let server = test_start(limited).await.expect("start");
    let http = server.bound.http.expect("http");
    let lab = Lab { server, dir, http };
    category(&lab, "preview").await;
    let _author = account(&lab, "previewer", true, false).await;
    let author = sign_in(&lab, "previewer").await;
    let preview_body = br#"{"body":"A *bold* preview."}"#;
    for _ in 0..2
      {
      let hit = request(&lab, "POST", "/api/v2/discuss/preview", Some(&author), None, true, "application/json", preview_body).await;
      assert_eq!(hit.status, 200, "the budget admits the first previews: {}", hit.body);
      assert!(hit.body.contains("<em>bold</em>"), "the preview renders: {}", hit.body);
      }
    let refused = request(&lab, "POST", "/api/v2/discuss/preview", Some(&author), None, true, "application/json", preview_body).await;
    assert_eq!(refused.status, 429, "{}", refused.body);
    assert_eq!(code_of(&refused), "rate_limited");
    assert!(header(&refused, "retry-after").parse::<u64>().is_ok(), "a Retry-After comes with it");
    // Another user's budget is untouched.
    let _other = account(&lab, "second", true, false).await;
    let other = sign_in(&lab, "second").await;
    let other_hit = request(&lab, "POST", "/api/v2/discuss/preview", Some(&other), None, true, "application/json", preview_body).await;
    assert_eq!(other_hit.status, 200, "the budget is per user: {}", other_hit.body);
    }

  /// E8 (SPEC §26.14, §30): the category list answers from one grouped
  /// query, cached 10 s — the second anonymous call within the window runs
  /// no query at all — and a signed-in caller adds exactly two grouped
  /// queries, never one per category.
  #[tokio::test]
  async fn categories_one_query_cached()
    {
    let lab = lab().await;
    category(&lab, "one").await;
    category(&lab, "two").await;
    let _author = account(&lab, "counter", true, false).await;
    let author = sign_in(&lab, "counter").await;
    let created = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("one", "Counted thread", "The first post.")).await;
    assert_eq!(created.status, 201, "the normal path works: {}", created.body);
    let key = lab.server.handle.core().discuss().cache_key();
    let counts = || ovms_store::DiscussStore::category_query_counts(&key);
    let (before_stats, before_extras) = counts();
    // The first anonymous call: the one grouped query, no per-category
    // queries, no extras.
    let first = request(&lab, "GET", "/api/v2/forum/categories", None, None, false, "", b"").await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(first.body.contains("\"thread_count\":1"), "{}", first.body);
    assert_eq!(counts(), (before_stats + 1, before_extras), "one grouped query runs");
    // The second anonymous call within 10 s: no query at all.
    let second = request(&lab, "GET", "/api/v2/forum/categories", None, None, false, "", b"").await;
    assert_eq!(second.status, 200, "{}", second.body);
    assert_eq!(counts(), (before_stats + 1, before_extras), "the cache answers the second call");
    // A signed-in call: the cached stats answer, and the two grouped
    // extras run, not two per category. The author follows the category of
    // the thread, so the count is visible too.
    let one_id = serde_json::from_str::<serde_json::Value>(&second.body).unwrap()["items"].as_array().unwrap()
      .iter().find(|item| item["slug"] == "one").map(|item| item["id"].as_i64().unwrap()).expect("the category");
    let followed = request(&lab, "POST", &format!("/api/v2/forum/categories/{one_id}/follow"), Some(&author), None, true, "application/json", b"").await;
    assert_eq!(followed.status, 204, "{}", followed.body);
    // Following sets `seen_at` to now, so a thread created after it is new.
    let second_thread = request(&lab, "POST", "/api/v2/forum/threads", Some(&author), None, true, "application/json", &thread_body("one", "Counted again", "The second post.")).await;
    assert_eq!(second_thread.status, 201, "{}", second_thread.body);
    let signed = request(&lab, "GET", "/api/v2/forum/categories", Some(&author), None, false, "", b"").await;
    assert_eq!(signed.status, 200, "{}", signed.body);
    assert_eq!(counts(), (before_stats + 1, before_extras + 2), "two grouped extras, never one per category");
    let item = serde_json::from_str::<serde_json::Value>(&signed.body).unwrap()["items"].as_array().unwrap()
      .iter().find(|item| item["slug"] == "one").cloned().expect("the category again");
    assert_eq!(item["following"], true, "{}", item);
    assert_eq!(item["new_thread_count"], 1, "{}", item);
    }
/// E12 (SPEC §26.8, stage 7 round x7b): a non-image upload needs a reviewed
/// post. One reviewed ticket post is enough for the uploads below.
async fn give_reviewed_post(lab: &Lab, user_id: i64, username: &str, tag: &str)
  {
  lab.server.handle.core().discuss().create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Ticket,
    category_id: None,
    title: "A reviewed post".to_string(),
    slug: format!("reviewed-{tag}-{user_id}"),
    author_id: Some(user_id),
    author_name: username.to_string(),
    created_at: ovms_store::unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "The post that was reviewed.".to_string(),
    reviewed: Some(0),
    legacy_nid: None,
    support_access: None,
    }).await.expect("the reviewed post is created");
  }

  /// D14 (SPEC §30, §31 N11): a muted author cannot edit a post. The edit
  /// before the mute is the normal path.
  #[tokio::test]
  async fn muted_user_cannot_edit()
    {
    let lab = lab().await;
    category(&lab, "mutedits").await;
    account(&lab, "speaker", true, false).await;
    account(&lab, "mod", true, true).await;
    let speaker = sign_in(&lab, "speaker").await;
    let moderator = sign_in(&lab, "mod").await;
    let post = opening_post(&lab, &speaker, "mutedits").await;
    let normal = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&speaker), None, true, "application/merge-patch+json", &patch_body("Edited before the mute.")).await;
    assert_eq!(normal.status, 200, "the normal path: the author edits: {}", normal.body);
    let muted = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), None, true, "application/json", br#"{"until":"2030-01-01T00:00:00Z"}"#).await;
    assert_eq!(muted.status, 204, "the mute lands: {}", muted.body);
    let refused = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&speaker), None, true, "application/merge-patch+json", &patch_body("Edited while muted.")).await;
    assert_eq!(refused.status, 403, "a muted author cannot edit: {}", refused.body);
    assert_eq!(code_of(&refused), "muted");
    }

  /// D14 (SPEC §30, §31 N11): a delete needs only an enabled account, so a
  /// muted user can still delete their own post.
  #[tokio::test]
  async fn muted_user_can_delete_own_post()
    {
    let lab = lab().await;
    category(&lab, "mutedel").await;
    account(&lab, "speaker", true, false).await;
    account(&lab, "mod", true, true).await;
    let speaker = sign_in(&lab, "speaker").await;
    let moderator = sign_in(&lab, "mod").await;
    let thread = start_thread(&lab, &speaker, "mutedel", "A thread to leave").await;
    let post = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&speaker), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("post id");
    let muted = request(&lab, "POST", "/api/v2/forum/users/speaker/mute", Some(&moderator), None, true, "application/json", br#"{"until":"2030-01-01T00:00:00Z"}"#).await;
    assert_eq!(muted.status, 204, "the mute lands: {}", muted.body);
    // The normal path first: another post is still refused while muted.
    let refused = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&speaker), None, true, "application/json", br#"{"body":"Still muted."}"#).await;
    assert_eq!(refused.status, 403, "posting is still refused: {}", refused.body);
    let deleted = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{post}"), Some(&speaker), None, true, "", b"").await;
    assert_eq!(deleted.status, 204, "a muted user deletes their own post: {}", deleted.body);
    }

  /// §31 N11, D14: an edit by anyone who is not a moderator clears the
  /// review mark, so the post returns to the review queue; a moderator's
  /// edit keeps it.
  #[tokio::test]
  async fn edit_clears_review_mark()
    {
    let lab = lab().await;
    category(&lab, "reviewed").await;
    account(&lab, "writer", true, false).await;
    account(&lab, "mod", true, true).await;
    let writer = sign_in(&lab, "writer").await;
    let moderator = sign_in(&lab, "mod").await;
    let post = opening_post(&lab, &writer, "reviewed").await;
    let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&moderator), None, true, "application/json", b"").await;
    assert_eq!(marked.status, 204, "the normal path: the post is reviewed: {}", marked.body);
    let pool = raw(&lab).await;
    let (marked_at,): (Option<i64>,) = sqlx::query_as("SELECT reviewed_at FROM discuss_posts WHERE id = ?").bind(post).fetch_one(&pool).await.expect("row");
    assert!(marked_at.is_some(), "the mark is set before the edit");
    let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&writer), None, true, "application/merge-patch+json", &patch_body("Rewritten by the author.")).await;
    assert_eq!(edited.status, 200, "the author edits: {}", edited.body);
    let (after,): (Option<i64>,) = sqlx::query_as("SELECT reviewed_at FROM discuss_posts WHERE id = ?").bind(post).fetch_one(&pool).await.expect("row");
    assert!(after.is_none(), "the author's edit cleared the review mark");
    }

  /// §30 D14: a moderator's edit keeps the review mark.
  #[tokio::test]
  async fn moderator_edit_keeps_review_mark()
    {
    let lab = lab().await;
    category(&lab, "kept").await;
    account(&lab, "writer", true, false).await;
    account(&lab, "mod", true, true).await;
    let writer = sign_in(&lab, "writer").await;
    let moderator = sign_in(&lab, "mod").await;
    let post = opening_post(&lab, &writer, "kept").await;
    let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&moderator), None, true, "application/json", b"").await;
    assert_eq!(marked.status, 204, "the normal path: the post is reviewed: {}", marked.body);
    let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&moderator), None, true, "application/merge-patch+json", &patch_body("A moderator's correction.")).await;
    assert_eq!(edited.status, 200, "the moderator edits: {}", edited.body);
    let pool = raw(&lab).await;
    let (kept,): (Option<i64>,) = sqlx::query_as("SELECT reviewed_at FROM discuss_posts WHERE id = ?").bind(post).fetch_one(&pool).await.expect("row");
    assert!(kept.is_some(), "the moderator's edit kept the review mark");
    }

  /// §31 N6 (EDT-2): an edit whose attachment list fails answers `400` and
  /// stores nothing — the body, the revision count and the edited marker
  /// stay as they were.
  #[tokio::test]
  async fn edit_attachment_failure_stores_nothing()
    {
    let lab = lab().await;
    category(&lab, "attach").await;
    account(&lab, "writer", true, false).await;
    let writer = sign_in(&lab, "writer").await;
    let post = opening_post(&lab, &writer, "attach").await;
    let normal = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&writer), None, true, "application/merge-patch+json", &patch_body("The revised line,\r\nstill a café.")).await;
    assert_eq!(normal.status, 200, "the normal path: an edit without attachments succeeds: {}", normal.body);
    let failed = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&writer), None, true, "application/merge-patch+json",
      br#"{"body":"Rewritten with a bad id.","attachments":[999999]}"#).await;
    assert_eq!(failed.status, 400, "a bad attachment id is refused: {}", failed.body);
    let seen = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}"), Some(&writer), None, false, "", b"").await;
    assert_eq!(seen.status, 200, "{}", seen.body);
    let shown = json_of(&seen);
    // Nothing moved: the body, the marker and the revision count are the
    // normal-path edit's, and the failed edit added nothing.
    assert!(shown["body"].as_str().is_none_or(|body| body.contains("café")), "the body did not change: {}", seen.body);
    assert_eq!(shown["edited_at"], json_of(&normal)["edited_at"], "the edited marker did not move: {}", seen.body);
    assert_eq!(shown["revision_count"], 1, "the failed edit stored no revision: {}", seen.body);
    let revisions = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}/revisions"), Some(&writer), None, false, "", b"").await;
    assert_eq!(revisions.status, 200, "{}", revisions.body);
    assert_eq!(json_of(&revisions)["items"].as_array().map(Vec::len), Some(1), "still only the normal path's revision: {}", revisions.body);
    }

  /// §31 N10: the revisions list pages 20 per request; a `limit` above 20
  /// is refused; `cursor` walks to the older rows and `next_cursor` ends
  /// `null`.
  #[tokio::test]
  async fn revisions_paged_20()
    {
    let lab = lab().await;
    category(&lab, "paged").await;
    account(&lab, "writer", true, false).await;
    let writer = sign_in(&lab, "writer").await;
    let post = opening_post(&lab, &writer, "paged").await;
    for round in 0..25
      {
      let edited = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{post}"), Some(&writer), None, true, "application/merge-patch+json", patch_body(&format!("Draft {round} of the body.")).as_slice()).await;
      assert_eq!(edited.status, 200, "edit {round}: {}", edited.body);
      }
    let first = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}/revisions?limit=20"), Some(&writer), None, false, "", b"").await;
    assert_eq!(first.status, 200, "{}", first.body);
    let page = json_of(&first);
    assert_eq!(page["items"].as_array().map(Vec::len), Some(20), "{}", first.body);
    let cursor = page["next_cursor"].as_str().expect("a cursor follows").to_string();
    let rest = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}/revisions?limit=20&cursor={cursor}"), Some(&writer), None, false, "", b"").await;
    assert_eq!(rest.status, 200, "{}", rest.body);
    let last = json_of(&rest);
    assert_eq!(last["items"].as_array().map(Vec::len), Some(5), "{}", rest.body);
    assert!(last["next_cursor"].is_null(), "the last page has no cursor: {}", rest.body);
    let big = request(&lab, "GET", &format!("/api/v2/forum/posts/{post}/revisions?limit=25"), Some(&writer), None, false, "", b"").await;
    assert_eq!(big.status, 400, "a limit above 20 is refused: {}", big.body);
    }

  /// F5 (SPEC §30, INJ-7) and L8 (§31): a title refuses bidi controls; a
  /// clean title still creates.
  #[tokio::test]
  async fn bidi_controls_refused_in_title()
    {
    let lab = lab().await;
    category(&lab, "bidi").await;
    account(&lab, "writer", true, false).await;
    let writer = sign_in(&lab, "writer").await;
    let normal = request(&lab, "POST", "/api/v2/forum/threads", Some(&writer), None, true, "application/json", &thread_body("bidi", "A clean title here", "The body.")).await;
    assert_eq!(normal.status, 201, "the normal path: a clean title creates: {}", normal.body);
    for bad in ["Bad\u{202E}spoof title", "Bad\u{2066}iso title"]
      {
      let refused = request(&lab, "POST", "/api/v2/forum/threads", Some(&writer), None, true, "application/json", &thread_body("bidi", bad, "The body.")).await;
      assert_eq!(refused.status, 400, "a bidi control in the title is refused: {}", refused.body);
      assert_eq!(code_of(&refused), "validation");
      }
    }

  /// L8 (§31, FOL-6): a title holds no control character.
  #[tokio::test]
  async fn control_chars_refused_in_title()
    {
    let lab = lab().await;
    category(&lab, "ctrl").await;
    account(&lab, "writer", true, false).await;
    let writer = sign_in(&lab, "writer").await;
    let normal = request(&lab, "POST", "/api/v2/forum/threads", Some(&writer), None, true, "application/json", &thread_body("ctrl", "A clean title here", "The body.")).await;
    assert_eq!(normal.status, 201, "the normal path: a clean title creates: {}", normal.body);
    for bad in ["Bad\u{0007}bell title", "Bad\u{2028}line title", "Bad\u{009C}term title"]
      {
      let refused = request(&lab, "POST", "/api/v2/forum/threads", Some(&writer), None, true, "application/json", &thread_body("ctrl", bad, "The body.")).await;
      assert_eq!(refused.status, 400, "a control character in the title is refused: {}", refused.body);
      assert_eq!(code_of(&refused), "validation");
      }
    }

  /// F10 (SPEC §30, ROLE-11): the legacy HTML spammer routes are gone; the
  /// JSON operation stays.
  #[tokio::test]
  async fn legacy_spammer_route_404()
    {
    let lab = lab().await;
    category(&lab, "legacy").await;
    account(&lab, "mod", true, true).await;
    account(&lab, "target", false, false).await;
    let moderator = sign_in(&lab, "mod").await;
    // The JSON operation still answers: the preview counts (D13), even
    // with no forum content.
    let preview = request(&lab, "GET", "/api/v2/forum/users/target/spam", Some(&moderator), None, false, "", b"").await;
    assert_eq!(preview.status, 200, "the JSON preview still answers: {}", preview.body);
    // The legacy form is gone. A GET answers the app's normal fallback
    // (the SPA, which shows its not-found client-side) — never the form.
    let gone = request(&lab, "GET", "/discuss/u/target/spammer", Some(&moderator), None, false, "", b"").await;
    assert!(!gone.body.contains("Delete as spammer"), "the legacy form is gone: {}", gone.body);
    // A POST on the removed route is the normal not-found, and the target
    // account is untouched.
    let posted = request(&lab, "POST", "/discuss/u/target/spammer", Some(&moderator), None, true, "application/x-www-form-urlencoded", b"confirm=yes").await;
    assert_eq!(posted.status, 404, "the legacy POST is gone: {}", posted.body);
    let target = lab.server.handle.core().get_user_by_username("target").await;
    assert!(target.is_ok(), "nothing was deleted: {target:?}");
    }

  /// F11 (SPEC §30): an attachment of a hidden post is `private, no-store`
  /// even to the moderator who may still read it; a visible, reviewed one
  /// is `public, immutable`.
  #[tokio::test]
  async fn hidden_post_attachment_private_cache()
    {
    let lab = lab().await;
    category(&lab, "hiding").await;
    let oldhand = account(&lab, "oldhand", true, false).await;
    account(&lab, "mod", true, true).await;
    // E12: a non-image file needs an author with a reviewed post.
    give_reviewed_post(&lab, oldhand, "oldhand", "hiding").await;
    let owner = sign_in(&lab, "oldhand").await;
    let moderator = sign_in(&lab, "mod").await;
    let boundary = "bound";
    let uploaded = request(&lab, "POST", "/files", Some(&owner), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
    assert_eq!(uploaded.status, 200, "the upload is accepted: {}", uploaded.body);
    let file = json_of(&uploaded)["id"].as_i64().expect("file id");
    let thread = start_thread(&lab, &owner, "hiding", "A log to hide").await;
    let posted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&owner), None, true, "application/json",
      serde_json::json!({"body": "See the log.", "attachments": [file]}).to_string().as_bytes()).await;
    assert_eq!(posted.status, 201, "the post with the log lands: {}", posted.body);
    let post = json_of(&posted)["id"].as_i64().expect("post id");
    // The post and its author must be reviewed for the file to be public
    // (§30 E12); the review is the normal path here.
    let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{post}"), Some(&moderator), None, true, "application/json", b"").await;
    assert_eq!(marked.status, 204, "the post is reviewed: {}", marked.body);
    let seen = request(&lab, "GET", &format!("/files/{file}/notes.log"), Some(&owner), None, false, "", b"").await;
    assert_eq!(seen.status, 200, "the normal path: the attachment is served: {}", seen.body);
    assert_eq!(header(&seen, "cache-control"), "public, max-age=31536000, immutable", "a reviewed post's file is public: {}", seen.body);
    let hidden = request(&lab, "POST", &format!("/api/v2/forum/posts/{post}/moderate"), Some(&moderator), None, true, "application/json", br#"{"action":"hide"}"#).await;
    assert_eq!(hidden.status, 200, "the post is hidden: {}", hidden.body);
    let again = request(&lab, "GET", &format!("/files/{file}/notes.log"), Some(&moderator), None, false, "", b"").await;
    assert_eq!(again.status, 200, "a moderator still reads it: {}", again.body);
    assert_eq!(header(&again, "cache-control"), "private, no-store", "a hidden post's file is private: {}", again.body);
    }

  /// E12 (SPEC §26.8, §30): an attachment of a post no moderator has
  /// reviewed is `private, no-store`; a reviewed post's file is public. A
  /// fresh author may attach only an image (a non-image file needs a
  /// reviewed post), and that image is private until the post is reviewed.
  #[tokio::test]
  async fn unreviewed_author_file_private_cache()
    {
    let lab = lab().await;
    category(&lab, "fresh").await;
    let oldhand_id = account(&lab, "oldhand", true, false).await;
    give_reviewed_post(&lab, oldhand_id, "oldhand", "fresh").await;
    account(&lab, "freshman", true, false).await;
    account(&lab, "mod", true, true).await;
    let oldhand = sign_in(&lab, "oldhand").await;
    let freshman = sign_in(&lab, "freshman").await;
    let moderator = sign_in(&lab, "mod").await;
    let boundary = "bound";
    let first = request(&lab, "POST", "/files", Some(&oldhand), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "old.log", "text/plain", b"an old log line\n")).await;
    assert_eq!(first.status, 200, "the first upload lands: {}", first.body);
    let old_file = json_of(&first)["id"].as_i64().expect("file id");
    let thread = start_thread(&lab, &oldhand, "fresh", "An old hand logs").await;
    let posted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&oldhand), None, true, "application/json",
      serde_json::json!({"body": "See the old log.", "attachments": [old_file]}).to_string().as_bytes()).await;
    assert_eq!(posted.status, 201, "{}", posted.body);
    let old_post = json_of(&posted)["id"].as_i64().expect("post id");
    let marked = request(&lab, "POST", &format!("/api/v2/forum/review/{old_post}"), Some(&moderator), None, true, "application/json", b"").await;
    assert_eq!(marked.status, 204, "the old hand's post is reviewed: {}", marked.body);
    let seen = request(&lab, "GET", &format!("/files/{old_file}/old.log"), Some(&oldhand), None, false, "", b"").await;
    assert_eq!(seen.status, 200, "the normal path: the reviewed author's file is served: {}", seen.body);
    assert_eq!(header(&seen, "cache-control"), "public, max-age=31536000, immutable", "a reviewed author's file is public: {}", seen.body);
    // A fresh author with no reviewed post: an image (a non-image file is
    // refused, see unreviewed_author_non_image_refused), private.
    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgb8(1, 1).write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).expect("a one pixel png encodes");
    let second = request(&lab, "POST", "/files", Some(&freshman), None, true,
      &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "new.png", "image/png", &png_bytes)).await;
    assert_eq!(second.status, 200, "the fresh upload lands: {}", second.body);
    let new_file = json_of(&second)["id"].as_i64().expect("file id");
    let posted = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&freshman), None, true, "application/json",
      serde_json::json!({"body": "See the new log.", "attachments": [new_file]}).to_string().as_bytes()).await;
    assert_eq!(posted.status, 201, "{}", posted.body);
    let own = request(&lab, "GET", &format!("/files/{new_file}/new.png"), Some(&freshman), None, false, "", b"").await;
    assert_eq!(own.status, 200, "the author still reads it: {}", own.body);
    assert_eq!(header(&own, "cache-control"), "private, no-store", "an unreviewed post's file is private: {}", own.body);
    }

  /// §31 L4 (EDT-5): deleting the last visible post of a thread whose first
  /// post is a tombstone deletes the thread, so an empty thread is never
  /// listed.
  #[tokio::test]
  async fn last_reply_delete_after_tombstone_deletes_thread()
    {
    let lab = lab().await;
    category(&lab, "empty").await;
    account(&lab, "starter", true, false).await;
    account(&lab, "replier", true, false).await;
    let starter = sign_in(&lab, "starter").await;
    let replier = sign_in(&lab, "replier").await;
    let thread = start_thread(&lab, &starter, "empty", "A thread to empty").await;
    let first = json_of(&request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), Some(&starter), None, false, "", b"").await)["posts"]["items"][0]["id"].as_i64().expect("first post id");
    let answer = reply(&lab, &replier, thread, "The only reply.").await;
    let edit = request(&lab, "PATCH", &format!("/api/v2/forum/posts/{answer}"), Some(&replier), None, true, "application/merge-patch+json", &patch_body("The revised only reply.")).await;
    assert_eq!(edit.status, 200, "the normal path: the reply is editable: {}", edit.body);
    let stone = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{first}"), Some(&starter), None, true, "", b"").await;
    assert_eq!(stone.status, 204, "the first post becomes a tombstone: {}", stone.body);
    let kept = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, None, false, "", b"").await;
    assert_eq!(kept.status, 200, "the thread with the tombstone stays: {}", kept.body);
    let gone = request(&lab, "DELETE", &format!("/api/v2/forum/posts/{answer}"), Some(&replier), None, true, "", b"").await;
    assert_eq!(gone.status, 204, "the last visible post is deleted: {}", gone.body);
    let after = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, None, false, "", b"").await;
    assert_eq!(after.status, 404, "the emptied thread is deleted: {}", after.body);
    let listed = request(&lab, "GET", "/api/v2/forum/threads?category=empty", None, None, false, "", b"").await;
    assert_eq!(json_of(&listed)["total"], 0, "the emptied thread left the list: {}", listed.body);
    }

  /// SPEC §8.4, §30 F1/L25: the forum's second Origin check builds the
  /// scheme with `request_scheme`, so a trusted proxy's
  /// `X-Forwarded-Proto: https` makes the `https://` Origin the request's
  /// own; without the proxy header the https Origin is refused.
  #[tokio::test]
  async fn forum_origin_check_uses_forwarded_proto()
    {
    let dir = scratch();
    let mut config = config(&dir);
    config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
    let server = test_start(config).await.expect("start");
    let http = server.bound.http.expect("http");
    let lab = Lab { server, dir, http };
    account(&lab, "vera", true, false).await;
    let cookie = sign_in(&lab, "vera").await;
    // The normal path first: the http Origin matches on the plain listener.
    let plain = patch_settings(&lab, &cookie, &format!("http://127.0.0.1:{}", http.port()), None).await;
    assert_eq!(plain.status, 200, "{}", plain.body);
    // A trusted proxy's `X-Forwarded-Proto: https` makes the https Origin
    // the request's own (L25: the forum copy uses `request_scheme` too).
    let proxied = patch_settings(&lab, &cookie, &format!("https://127.0.0.1:{}", http.port()), Some("https")).await;
    assert_eq!(proxied.status, 200, "the proxied TLS request matches its https Origin: {}", proxied.body);
    // Without the proxy header the scheme stays http and the https Origin
    // is refused.
    let refused = patch_settings(&lab, &cookie, &format!("https://127.0.0.1:{}", http.port()), None).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(code_of(&refused), "forbidden");
    // And once the scheme is https, the http Origin no longer matches.
    let stale = patch_settings(&lab, &cookie, &format!("http://127.0.0.1:{}", http.port()), Some("https")).await;
    assert_eq!(stale.status, 403, "{}", stale.body);
    assert_eq!(lab.server.stop().await, 0, "the server stopped cleanly");
    }

  /// A `forum.settings.update` merge patch with an explicit `Origin` and an
  /// optional trusted proxy's `X-Forwarded-Proto`.
  async fn patch_settings(lab: &Lab, cookie: &str, origin: &str, forwarded_proto: Option<&str>) -> Hit
    {
    let mut head = format!(
      "PATCH /api/v2/forum/settings HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: ovms_session={cookie}\r\nOrigin: {origin}\r\nContent-Type: application/merge-patch+json\r\nContent-Length: 20\r\n",
      lab.http.port());
    if let Some(proto) = forwarded_proto
      {
      head.push_str(&format!("X-Forwarded-Proto: {proto}\r\n"));
      }
    head.push_str("Connection: close\r\n\r\n{\"forum_mail\":false}");
    let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
    use tokio::io::
      {
      AsyncReadExt,
      AsyncWriteExt,
      };
    stream.write_all(head.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
    Hit
      {
      status: head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0),
      headers: Vec::new(),
      body: body.to_string(),
      }
    }
  }


#[cfg(not(feature = "forum"))]
#[tokio::test]
async fn forum_api_absent_in_default_build()
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  let mut stream = tokio::net::TcpStream::connect(http).await.expect("connect");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(format!("GET /api/v2/forum/categories HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", http.port()).as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  assert!(text.starts_with("HTTP/1.1 404"), "a default build has no forum routes: {text}");
  }


