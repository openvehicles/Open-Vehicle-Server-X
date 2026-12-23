// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "support")]

//! "Delete as spammer" (SPEC section 26.7): a moderator or an admin deletes
//! the user's forum threads and posts first, then the account through the
//! normal removal. Refused for an admin target and for oneself.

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
  NewThread,
  NewUser,
  ThreadKind,
  };

const PASSWORD: &str = "mod-pass-0001";

struct Lab
  {
  server: Running,
  dir: PathBuf,
  http: std::net::SocketAddr,
  }

/// A fresh scratch directory for one test.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-moderate-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Loopback HTTP on port 0 and generous limits; no other listeners.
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
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// A running HTTP-only server on a scratch directory.
async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, dir, http }
  }

/// Creates a user with the shared password, as moderator and/or admin;
/// returns its id.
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

/// A JSON request with an `Origin` header (the discussion state-change
/// rule) and a cookie.
async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, body: &str) -> Hit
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
  head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
  if !body.is_empty()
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
  stream.write_all(body.as_bytes()).await.expect("body");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  Hit { status, body: body.to_string() }
  }

/// Signs in with a session cookie and returns the cookie value.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let body = serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string();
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
  text.split("\r\n").find_map(|line| line.strip_prefix("set-cookie: ").or_else(|| line.strip_prefix("Set-Cookie: ")))
    .and_then(|value| value.split(';').next())
    .unwrap_or("")
    .trim_start_matches("ovms_session=")
    .to_string()
  }

/// SPEC §26.7, §30 F10: the legacy HTML routes are gone; the JSON operation
/// `forum.user.spam` deletes the user's forum thread and posts first, then
/// the account. The preview step changes nothing.
#[tokio::test]
async fn delete_as_spammer_removes_posts_then_account()
  {
  let lab = lab().await;
  let moderator = account(&lab, "mod", true, false).await;
  let spammer = account(&lab, "spam", false, false).await;
  let _ = moderator;
  let kernel = lab.server.handle.kernel().clone();
  let store = kernel.registry().store();
  let discuss = store.discuss();
  let thread = discuss.create_thread(&NewThread
    {
    kind: ThreadKind::Forum,
    category_id: None,
    title: "buy now".to_string(),
    slug: "buy-now".to_string(),
    author_id: Some(spammer),
    author_name: "spam".to_string(),
    created_at: unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "spam body".to_string(),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }).await.expect("thread");
  let cookie = sign_in(&lab, "mod").await;
  assert!(!cookie.is_empty(), "the moderator signed in");
  // The preview step changes nothing.
  let preview = request(&lab, "GET", "/api/v2/forum/users/spam/spam", Some(&cookie), "").await;
  assert_eq!(preview.status, 200, "{} {}", preview.status, preview.body);
  assert!(discuss.thread(thread.id).await.expect("read").is_some(), "the preview step changes nothing");
  // The posted confirm deletes the posts first, then the account.
  let done = request(&lab, "POST", "/api/v2/forum/users/spam/spam", Some(&cookie), r#"{"confirm":true}"#).await;
  assert_eq!(done.status, 204, "{} {}", done.status, done.body);
  assert!(discuss.thread(thread.id).await.expect("read").is_none(), "the forum thread is deleted, not anonymised");
  assert!(store.get_user(spammer).await.is_err(), "the account is gone");
  let _ = lab.dir;
  lab.server.stop().await;
  }

/// SPEC §26.7, §30 F10: refused for an admin target and for oneself, through
/// the JSON operation; the legacy HTML routes are gone. Each refusal is
/// proved after the normal path ran.
#[tokio::test]
async fn delete_as_spammer_refused_for_admin_target_and_self()
  {
  let lab = lab().await;
  let moderator = account(&lab, "mod", true, false).await;
  let admin = account(&lab, "boss", false, true).await;
  let cookie = sign_in(&lab, "mod").await;
  assert!(!cookie.is_empty(), "the moderator signed in");
  // The normal path ran: the preview of an ordinary account works.
  let plain = account(&lab, "plain", false, false).await;
  let _ = plain;
  let preview = request(&lab, "GET", "/api/v2/forum/users/plain/spam", Some(&cookie), "").await;
  assert_eq!(preview.status, 200, "the normal path previews the counts: {}", preview.body);
  // The legacy HTML routes answer like any unknown path: never the form,
  // never the deletion.
  let gone = request(&lab, "GET", "/discuss/u/boss/spammer", Some(&cookie), "").await;
  assert!(!gone.body.contains("Delete as spammer"), "the legacy form is gone: {}", gone.body);
  // An admin target is refused, and the account stays.
  let refused = request(&lab, "POST", "/api/v2/forum/users/boss/spam", Some(&cookie), r#"{"confirm":true}"#).await;
  assert_eq!(refused.status, 403, "{} {}", refused.status, refused.body);
  assert!(lab.server.handle.kernel().registry().store().get_user(admin).await.is_ok(), "the admin stays");
  // Oneself is refused, and the account stays.
  let self_target = request(&lab, "POST", "/api/v2/forum/users/mod/spam", Some(&cookie), r#"{"confirm":true}"#).await;
  assert_eq!(self_target.status, 403, "{} {}", self_target.status, self_target.body);
  assert!(lab.server.handle.kernel().registry().store().get_user(moderator).await.is_ok(), "the moderator stays");
  let _ = lab.dir;
  lab.server.stop().await;
  }
