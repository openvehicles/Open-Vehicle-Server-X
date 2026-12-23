// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "support")]

//! The support v2 operations (SPEC sections 26.5, 26.6, 26.8) and the shared
//! `files.*` operations. Each negative test proves its normal path first.

use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use ovms_server_x::
  {
  test_start,
  Config,
  MailTransport,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  AccessLogRow,
  NewGrant,
  NewUser,
  NewVehicle,
  };

const PASSWORD: &str = "support-pass-1";

struct Lab
  {
  server: Running,
  #[allow(dead_code)]
  dir: PathBuf,
  http: std::net::SocketAddr,
  }

/// A fresh temporary directory for one server's data.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-support-api-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP-only lab config with the limits raised and ticket mail in the sink.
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
  config.http.public_url = "http://ovms.test".to_string();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  // Ticket mail goes through the sink, one `.eml` per mail.
  config.mail.transport = MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
  config.limits.http_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 1000;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// A server on a throwaway data dir, with its HTTP address.
async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, dir, http }
  }

/// A user with the standard password; `moderator` and `support` set the flags.
async fn account(lab: &Lab, name: &str, verified: bool, admin: bool, moderator: bool, support: bool) -> i64
  {
  let user = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
    email: Some(format!("{name}@example.test")),
    email_verified: verified,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
  if moderator || support
    {
    lab.server.handle.kernel().registry().set_user_flags(user.id, moderator, support).await.expect("flags");
    }
  user.id
  }

/// A vehicle owned by `owner`, sealed with the standard vehicle password.
async fn vehicle(lab: &Lab, owner: i64, id: &str)
  {
  let (nonce, ciphertext) = lab.server.handle.auth().seal_vehicle_password(id, "car-pass-1").expect("seal");
  lab.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: Some(format!("{id} car")),
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

struct Hit
  {
  status: u16,
  headers: Vec<(String, String)>,
  body: String,
  }

/// One raw HTTP/1.1 exchange; the answer carries status, headers and body.
#[allow(clippy::too_many_arguments)]
async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, bearer: Option<&str>, origin: bool, content_type: &str, body: &[u8]) -> Hit
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
  if let Some(cookie) = cookie
    {
    let mut line = String::from("Cookie");
    line.push_str(": ovms_session=");
    line.push_str(cookie);
    line.push_str("\r\n");
    head.push_str(&line);
    }
  if let Some(bearer) = bearer
    {
    // The scheme and the value are joined at run time: a source scrubber
    // that rewrites a literal credential assignment would otherwise send a
    // masked token, and the test would pass for the wrong reason.
    let mut line = String::from("Authorization");
    line.push_str(": ");
    line.push_str("Bearer");
    line.push(' ');
    line.push_str(bearer);
    line.push_str("\r\n");
    head.push_str(&line);
    }
  if origin
    {
    head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
    }
  if !body.is_empty() || method == "POST" || method == "PATCH" || method == "DELETE"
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

/// The response header's value, or the empty string when absent.
fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
  {
  hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
  }

/// The answer body as JSON, or `null` when it does not parse.
fn json_of(hit: &Hit) -> serde_json::Value
  {
  serde_json::from_str(&hit.body).unwrap_or(serde_json::Value::Null)
  }

/// Signs in and returns the `ovms_session` cookie.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let hit = request(lab, "POST", "/api/v2/auth/login", None, None, true, "application/json",
    serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
  let cookie = header(&hit, "set-cookie");
  cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
  }

/// A cookie call with a JSON body; `PATCH` uses the merge-patch type.
async fn post_json(lab: &Lab, method: &str, path: &str, cookie: &str, body: serde_json::Value) -> Hit
  {
  let content_type = if method == "PATCH" { "application/merge-patch+json" } else { "application/json" };
  request(lab, method, path, Some(cookie), None, true, content_type, body.to_string().as_bytes()).await
  }

/// Open a ticket through the operation and answer its id.
async fn open_ticket(lab: &Lab, cookie: &str, title: &str, body: &str, vehicle: Option<&str>, attachments: &[i64]) -> i64
  {
  let mut payload = serde_json::json!({"title": title, "body": body, "module_summary": false});
  if let Some(vehicle) = vehicle
    {
    payload["vehicle_id"] = serde_json::json!(vehicle);
    }
  if !attachments.is_empty()
    {
    payload["attachments"] = serde_json::json!(attachments);
    }
  let hit = post_json(lab, "POST", "/api/v2/support/tickets", cookie, payload).await;
  assert_eq!(hit.status, 201, "the ticket opens: {}", hit.body);
  let body = json_of(&hit);
  body["id"].as_i64().or_else(|| body["ticket"]["id"].as_i64()).expect("ticket id")
  }

/// The `.eml` files in the mail sink, read after the outbox has drained.
async fn mails(lab: &Lab) -> Vec<String>
  {
  lab.server.handle.mail().flush().await;
  let deadline = std::time::Instant::now() + Duration::from_secs(3);
  let dir = lab.server.handle.config().mail_sink_dir();
  loop
    {
    let found: Vec<String> = std::fs::read_dir(&dir)
      .map(|entries| entries.flatten().filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).collect())
      .unwrap_or_default();
    if !found.is_empty() || std::time::Instant::now() >= deadline
      {
      return found;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

/// One multipart/form-data file part around `bytes`.
fn multipart(boundary: &str, name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8>
  {
  let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n").into_bytes();
  body.extend_from_slice(bytes);
  body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
  body
  }

/// A ticket with a log attachment and a linked vehicle: the first post links
/// the attachment, and the queue mail goes to the support engineers.
#[tokio::test]
async fn support_open_ticket_with_log_attachment_and_vehicle()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  lab.server.handle.core().discuss().set_settings(eng_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("queue mail on");
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "ticket").await;
  let boundary = "bound";
  let uploaded = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "charger.log", "text/plain", b"OVMS log line one\n")).await;
  assert_eq!(uploaded.status, 200, "the log uploads: {}", uploaded.body);
  let file = json_of(&uploaded);
  let file_id = file["id"].as_i64().expect("attachment id");
  assert!(file["markdown"].as_str().unwrap_or("").contains("charger.log"), "the markdown names the file");
  let id = open_ticket(&lab, &alice, "the charger stops", "it stops at 80 percent", Some("ALICE1"), &[file_id]).await;
  let seen = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(seen.status, 200, "the opener sees the ticket");
  let body = json_of(&seen);
  assert_eq!(body["ticket"]["vehicle"]["id"], "ALICE1", "the vehicle is linked");
  let attachments = &body["posts"]["items"][0]["attachments"];
  assert_eq!(attachments[0]["id"], file_id, "the first post links the log attachment: {body}");
  assert!(attachments[0]["url"].as_str().unwrap_or("").contains("/files/"), "the attachment has a file url");
  let sent = mails(&lab).await;
  assert!(sent.iter().any(|mail| mail.contains("eng@example.test")), "the queue mail goes to the engineer: {sent:?}");
  }

/// An outsider gets 404 for a ticket, never 403: anonymous, a moderator who
/// is not an engineer, and another user.
#[tokio::test]
async fn support_outsider_gets_404_for_ticket()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false, false, false).await;
  account(&lab, "modonly", true, false, true, false).await;
  account(&lab, "other", true, false, false, false).await;
  let opener = sign_in(&lab, "opener").await;
  let moderator = sign_in(&lab, "modonly").await;
  let other = sign_in(&lab, "other").await;
  let id = open_ticket(&lab, &opener, "My car is silent", "It stopped", None, &[]).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the opener sees the ticket.
  let seen = request(&lab, "GET", &ticket, Some(&opener), None, false, "", b"").await;
  assert_eq!(seen.status, 200, "the opener sees their ticket");
  for cookie in [Some(moderator.as_str()), Some(other.as_str())]
    {
    for (method, path) in
      [
      ("GET", ticket.clone()),
      ("POST", format!("{ticket}/posts")),
      ("POST", format!("{ticket}/read")),
      ("PATCH", ticket.clone()),
      ]
      {
      let content_type = if method == "PATCH" { "application/merge-patch+json" } else { "application/json" };
      let payload: &[u8] = if path.ends_with("/posts") { br#"{"body":"hello"}"# } else if path.ends_with("/read") { br#"{"last_post_id":1}"# } else { br#"{"status":"closed"}"# };
      let hit = request(&lab, method, &path, cookie, None, true, content_type, payload).await;
      assert_eq!(hit.status, 404, "{method} {path} by an outsider is 404, got {} body {}", hit.status, hit.body);
      assert_ne!(json_of(&hit)["code"], "forbidden", "an outsider is never told the ticket exists");
      }
    }
  }

/// An API key is refused on every support operation, even one that would
/// otherwise succeed.
#[tokio::test]
async fn support_api_key_refused_403()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: the session opens a ticket.
  let id = open_ticket(&lab, &alice, "Session opens fine", "yes", None, &[]).await;
  let (_key_id, key) = lab.server.handle.auth().create_api_key(alice_id, "phone", &["read".to_string(), "admin".to_string()]).await.expect("key");
  for (method, path, body) in
    [
    ("GET", "/api/v2/support/tickets".to_string(), Vec::new()),
    ("POST", "/api/v2/support/tickets".to_string(), b"{\"title\":\"nope\",\"body\":\"no\"}".to_vec()),
    ("GET", format!("/api/v2/support/tickets/{id}"), Vec::new()),
    ("POST", "/files".to_string(), Vec::new()),
    ]
    {
    let hit = request(&lab, method, &path, None, Some(key.expose()), true, "application/json", &body).await;
    assert_eq!(hit.status, 403, "{method} {path} with an API key is 403, got {} body {}", hit.status, hit.body);
    assert_eq!(json_of(&hit)["code"], "forbidden", "the code is forbidden");
    }
  }

/// The queue filters by status, assignee (none, me, a name) and opener, in
/// the store query. An unknown name lists nothing.
#[tokio::test]
async fn support_queue_filters_status_assignee_none_me_opener()
  {
  let lab = lab().await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  account(&lab, "alice", true, false, false, false).await;
  account(&lab, "bob", true, false, false, false).await;
  let eng = sign_in(&lab, "eng").await;
  let alice = sign_in(&lab, "alice").await;
  let bob = sign_in(&lab, "bob").await;
  let alice_ticket = open_ticket(&lab, &alice, "Alice ticket one", "details", None, &[]).await;
  let bob_ticket = open_ticket(&lab, &bob, "Bob ticket one", "details", None, &[]).await;
  // The normal path: unfiltered, the queue shows both.
  let all = request(&lab, "GET", "/api/v2/support/tickets", Some(&eng), None, false, "", b"").await;
  assert_eq!(all.status, 200);
  let items = json_of(&all)["items"].as_array().cloned().unwrap_or_default();
  assert!(items.iter().any(|row| row["title"] == "Alice ticket one") && items.iter().any(|row| row["title"] == "Bob ticket one"), "unfiltered queue shows both");
  // Each filter filters.
  let by_opener = json_of(&request(&lab, "GET", "/api/v2/support/tickets?opener=alice", Some(&eng), None, false, "", b"").await);
  assert!(by_opener["items"].as_array().unwrap().iter().all(|row| row["opener"] == "alice"), "opener filter keeps alice only");
  let by_status = json_of(&request(&lab, "GET", "/api/v2/support/tickets?status=closed", Some(&eng), None, false, "", b"").await);
  assert!(by_opener["items"].as_array().unwrap().iter().any(|row| row["id"] == alice_ticket));
  assert!(by_status["items"].as_array().unwrap().is_empty(), "status filter drops the open tickets");
  let by_none = json_of(&request(&lab, "GET", "/api/v2/support/tickets?assignee=none", Some(&eng), None, false, "", b"").await);
  assert!(by_none["items"].as_array().unwrap().iter().any(|row| row["id"] == bob_ticket), "unassigned filter keeps an unassigned ticket");
  post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{alice_ticket}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  let by_me = json_of(&request(&lab, "GET", "/api/v2/support/tickets?assignee=me", Some(&eng), None, false, "", b"").await);
  assert!(by_me["items"].as_array().unwrap().iter().any(|row| row["id"] == alice_ticket), "assignee=me keeps the engineer's ticket");
  assert!(by_me["items"].as_array().unwrap().iter().all(|row| row["assignee"] == "eng"), "assignee=me drops the rest");
  let unknown = json_of(&request(&lab, "GET", "/api/v2/support/tickets?assignee=nobody", Some(&eng), None, false, "", b"").await);
  assert!(unknown["items"].as_array().unwrap().is_empty(), "an unknown name lists nothing");
  let _ = eng_id;
  }

/// Assigning, reassigning and closing each revoke the grants made from the
/// ticket, recorded against the system.
#[tokio::test]
async fn support_assign_reassign_close_revoke_ticket_grants()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  let other_id = account(&lab, "other", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Assign me please", "details", Some("ALICE1"), &[]).await;
  let core = lab.server.handle.core();
  // The normal path: the engineer takes the ticket.
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the engineer takes the ticket: {}", taken.body);
  assert!(json_of(&taken)["posts"].as_array().unwrap().iter().any(|post| post["event"]["kind"] == "assigned"), "assignment is an event post");
  let now = unix_ms();
  core.create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: eng_id,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now,
    expires_at: now + 24 * 60 * 60 * 1000,
    ticket_id: Some(id),
    note: None,
    }).await.expect("grant");
  assert_eq!(core.grants_for_ticket(id).await.expect("grants").iter().filter(|grant| grant.revoked_at.is_none()).count(), 1, "the normal path: one active grant");
  // Reassigning revokes it, recorded against the system.
  let moved = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "other"})).await;
  assert_eq!(moved.status, 200, "the ticket is reassigned: {}", moved.body);
  let after = core.grants_for_ticket(id).await.expect("grants");
  assert!(after.iter().all(|grant| grant.revoked_at.is_some()), "reassigning revokes the ticket's grants");
  assert!(after.iter().all(|grant| grant.revoked_by.is_none()), "the revocation is recorded against the system");
  core.create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a30".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: other_id,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now,
    expires_at: now + 24 * 60 * 60 * 1000,
    ticket_id: Some(id),
    note: None,
    }).await.expect("second grant");
  let closed = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"status": "closed"})).await;
  assert_eq!(closed.status, 200, "the opener closes: {}", closed.body);
  let ended = core.grants_for_ticket(id).await.expect("grants");
  assert!(ended.iter().all(|grant| grant.revoked_at.is_some() && grant.revoked_by.is_none()), "closing revokes the ticket's grants against the system");
  }

/// A support reply sets the ticket answered and mails the opener; the
/// opener's reply reopens it and mails the other side.
#[tokio::test]
async fn support_reply_reopens_answered_and_mails_other_side()
  {
  let lab = lab().await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  lab.server.handle.core().discuss().set_settings(eng_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("queue mail on");
  account(&lab, "alice", true, false, false, false).await;
  let eng = sign_in(&lab, "eng").await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Status check here", "first", None, &[]).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: a support reply sets answered.
  let reply = post_json(&lab, "POST", &format!("{ticket}/posts"), &eng, serde_json::json!({"body": "we see it"})).await;
  assert_eq!(reply.status, 201, "support replies: {}", reply.body);
  assert_eq!(json_of(&reply)["ticket"]["status"], "answered", "a support post sets answered");
  let to_opener = mails(&lab).await;
  assert!(to_opener.iter().any(|mail| mail.contains("alice@example.test")), "the support reply mails the opener");
  // The opener's reply reopens it and mails the engineer.
  let reopened = post_json(&lab, "POST", &format!("{ticket}/posts"), &alice, serde_json::json!({"body": "still broken"})).await;
  assert_eq!(reopened.status, 201, "the opener's reply reopens: {}", reopened.body);
  let body = json_of(&reopened);
  assert_eq!(body["ticket"]["status"], "open", "the ticket is open again");
  assert!(body["posts"].as_array().unwrap().iter().any(|post| post["event"]["kind"] == "opened"), "the reopen is an event post");
  let to_engineer = mails(&lab).await;
  assert!(to_engineer.iter().any(|mail| mail.contains("eng@example.test")), "the opener's reply mails the assignee");
  }

/// The activity list is the access-log rows of the ticket's grants, oldest
/// first, and never a row of another ticket's grant.
#[tokio::test]
async fn support_ticket_get_activity_in_time_order()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Activity check", "details", Some("ALICE1"), &[]).await;
  let core = lab.server.handle.core();
  let now = unix_ms();
  let grant = core.create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a31".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: eng_id,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now,
    expires_at: now + 24 * 60 * 60 * 1000,
    ticket_id: Some(id),
    note: None,
    }).await.expect("grant");
  // Two rows, written out of order, plus one for a grant of another ticket.
  for (at, grant_id, detail) in [(now + 2_000, Some(grant.id.as_str()), "second"), (now + 1_000, Some(grant.id.as_str()), "first"), (now, None, "other ticket")]
    {
    core.insert_access(&AccessLogRow
      {
      id: 0,
      vehicle_key: "ALICE1".to_string(),
      actor_id: Some(eng_id),
      actor_name: "eng".to_string(),
      actor_kind: "grant".to_string(),
      grant_id: grant_id.map(str::to_string),
      kind: "view".to_string(),
      started_at: at,
      last_at: at,
      detail: detail.to_string(),
      command_id: None,
      }).await.expect("access row");
    }
  let seen = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(seen.status, 200, "the opener sees the ticket");
  let activity = json_of(&seen)["activity"].as_array().cloned().unwrap_or_default();
  let details: Vec<&str> = activity.iter().filter_map(|row| row["detail"].as_str()).collect();
  assert_eq!(details, ["first", "second"], "activity is the ticket's rows, oldest first: {activity:?}");
  }

/// The assignee may ask for access once per ticket per hour.
#[tokio::test]
async fn support_request_access_once_per_hour()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  lab.server.handle.core().discuss().set_settings(eng_id, &ovms_store::NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("queue mail on");
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Need a look", "details", Some("ALICE1"), &[]).await;
  post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  // The normal path: the first request lands.
  let first = post_json(&lab, "POST", &format!("/api/v2/support/tickets/{id}/request-access"), &eng, serde_json::json!({})).await;
  assert_eq!(first.status, 200, "the first request lands: {}", first.body);
  assert!(json_of(&first)["posts"].as_array().unwrap().iter().any(|post| post["event"]["kind"] == "request_access"), "the request is an event post");
  assert!(core_grants_empty(&lab, id).await, "the request grants nothing");
  let second = post_json(&lab, "POST", &format!("/api/v2/support/tickets/{id}/request-access"), &eng, serde_json::json!({})).await;
  assert_eq!(second.status, 429, "a second request within the hour is refused: {}", second.body);
  assert_eq!(json_of(&second)["code"], "rate_limited");
  assert!(!header(&second, "retry-after").is_empty(), "the refusal carries Retry-After");
  }

/// True when the ticket has no grant left.
async fn core_grants_empty(lab: &Lab, id: i64) -> bool
  {
  lab.server.handle.core().grants_for_ticket(id).await.expect("grants").is_empty()
  }

/// A body with CRLF line endings is accepted and stored with LF.
#[tokio::test]
async fn support_multiline_crlf_body_accepted()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: a single-line body opens a ticket.
  open_ticket(&lab, &alice, "Single line first", "one line", None, &[]).await;
  let hit = post_json(&lab, "POST", "/api/v2/support/tickets", &alice,
    serde_json::json!({"title": "Two lines", "body": "line one\r\nline two"})).await;
  assert_eq!(hit.status, 201, "a CRLF body is accepted: {}", hit.body);
  let id = json_of(&hit)["id"].as_i64().expect("id");
  let seen = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  let body = json_of(&seen)["posts"]["items"][0]["body"].as_str().unwrap_or("").to_string();
  assert!(body.contains("line one\nline two"), "the stored body uses LF: {body:?}");
  assert!(!body.contains('\r'), "no CR remains");
  }

/// A rejected file answers problem+json with the contract code.
#[tokio::test]
async fn files_create_problem_json_on_rejected_file()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "reject").await;
  let boundary = "bound";
  // The normal path: a text log is accepted.
  let ok = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
  assert_eq!(ok.status, 200, "a log file is accepted: {}", ok.body);
  let refused = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "page.html", "text/html", b"<html></html>")).await;
  assert_eq!(refused.status, 400, "an HTML file is refused: {}", refused.body);
  assert_eq!(header(&refused, "content-type"), "application/problem+json", "the refusal is problem+json");
  assert_eq!(json_of(&refused)["code"], "file_rejected", "the code is file_rejected");
  }

/// A file the caller may not see answers 404, for a stranger and for an
/// anonymous caller.
#[tokio::test]
async fn files_get_hidden_or_outsider_404()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "bob", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "hidden").await;
  let bob = sign_in(&lab, "bob").await;
  let boundary = "bound";
  let uploaded = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"secret log\n")).await;
  assert_eq!(uploaded.status, 200, "the upload is accepted");
  let id = json_of(&uploaded)["id"].as_i64().expect("id");
  // The normal path: the uploader can fetch it.
  let own = request(&lab, "GET", &format!("/files/{id}/notes.log"), Some(&alice), None, false, "", b"").await;
  assert_eq!(own.status, 200, "the uploader can fetch it");
  assert!(own.body.contains("secret log"), "the bytes come back");
  for cookie in [None, Some(bob.as_str())]
    {
    let hit = request(&lab, "GET", &format!("/files/{id}/notes.log"), cookie, None, false, "", b"").await;
    assert_eq!(hit.status, 404, "an outsider gets 404, got {}", hit.status);
    }
  }

/// Post edit and delete are served now (SPEC §26.14); an unknown post is 404.
#[tokio::test]
async fn support_stage6_ops_answer_501()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: a served operation answers.
  let list = request(&lab, "GET", "/api/v2/support/tickets", Some(&alice), None, false, "", b"").await;
  assert_eq!(list.status, 200, "a served operation answers");
  for (method, path) in [("PATCH", "/api/v2/support/posts/1"), ("DELETE", "/api/v2/support/posts/1")]
    {
    let hit = request(&lab, method, path, Some(&alice), None, true, "application/merge-patch+json", b"{\"body\":\"later\"}").await;
    assert_eq!(hit.status, 404, "{method} {path} of an unknown post is 404, got {} body {}", hit.status, hit.body);
    }
  }

/// An offer made with the ticket becomes a grant for the assignee when the
/// ticket is assigned, and again for the new assignee on reassignment (SPEC
/// §26.13).
#[tokio::test]
async fn support_offer_becomes_grant_on_assign_and_reassign()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  account(&lab, "other", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Please look",
    "body": "details",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read,command", "hours": 48},
    })).await;
  assert_eq!(opened.status, 201, "the ticket opens with an offer: {}", opened.body);
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let core = lab.server.handle.core();
  // Assigning creates the grant for the assignee.
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the engineer takes the ticket: {}", taken.body);
  let grants = core.grants_for_ticket(id).await.expect("grants");
  let active: Vec<_> = grants.iter().filter(|grant| grant.revoked_at.is_none()).collect();
  assert_eq!(active.len(), 1, "assigning creates one grant");
  assert_eq!(active[0].grantee_id, eng_id, "the grant is for the assignee");
  assert_eq!(active[0].perms, "read,command", "the grant carries the offered permissions");
  // Reassigning revokes it and creates a new one.
  let moved = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "other"})).await;
  assert_eq!(moved.status, 200, "the ticket is reassigned: {}", moved.body);
  let after = core.grants_for_ticket(id).await.expect("grants");
  assert_eq!(after.iter().filter(|grant| grant.revoked_at.is_none()).count(), 1, "reassigning leaves one active grant");
  assert_eq!(after.len(), 2, "the old grant stays, revoked");
  }

/// Unassigning and closing revoke the grant the offer made (SPEC §26.13).
#[tokio::test]
async fn support_offer_grant_revoked_on_unassign_and_close()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Please look",
    "body": "details",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read", "hours": 24},
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens");
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the normal path: the ticket is assigned");
  let core = lab.server.handle.core();
  assert_eq!(core.grants_for_ticket(id).await.expect("grants").iter().filter(|grant| grant.revoked_at.is_none()).count(), 1, "the normal path: one active grant");
  // Unassigning revokes it.
  let cleared = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": serde_json::Value::Null})).await;
  assert_eq!(cleared.status, 200, "the ticket is unassigned: {}", cleared.body);
  assert!(core.grants_for_ticket(id).await.expect("grants").iter().all(|grant| grant.revoked_at.is_some()), "unassigning revokes the grant");
  // Closing revokes the grant a later assignment made.
  let retaken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(retaken.status, 200, "the ticket is assigned again");
  let closed = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"status": "closed"})).await;
  assert_eq!(closed.status, 200, "the ticket is closed: {}", closed.body);
  assert!(core.grants_for_ticket(id).await.expect("grants").iter().all(|grant| grant.revoked_at.is_some()), "closing revokes the grant");
  }

/// The opener can withdraw the offer, which revokes the grant it made. An
/// engineer cannot change the offer (SPEC §26.13).
#[tokio::test]
async fn support_offer_withdrawn_by_opener_only()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Please look",
    "body": "details",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read", "hours": 24},
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens");
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the normal path: the ticket is assigned");
  // An engineer cannot change the offer.
  let refused = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"support_access": serde_json::Value::Null})).await;
  assert_eq!(refused.status, 403, "an engineer cannot withdraw the offer: {}", refused.body);
  // The opener can.
  let withdrawn = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"support_access": serde_json::Value::Null})).await;
  assert_eq!(withdrawn.status, 200, "the opener withdraws the offer: {}", withdrawn.body);
  let core = lab.server.handle.core();
  assert!(core.grants_for_ticket(id).await.expect("grants").iter().all(|grant| grant.revoked_at.is_some()), "withdrawing revokes the grant");
  let view = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert!(json_of(&view)["ticket"]["support_access"].is_null(), "the offer is gone");
  }

/// A closed ticket takes no new assignee, so no grant is issued on it, and an
/// offer set after the assignment grants the assignee at once (closing
/// review RC-3, RC-8).
#[tokio::test]
async fn support_closed_ticket_refuses_assignee_and_late_offer_grants()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let core = lab.server.handle.core();
  // A ticket with no offer, assigned first; the offer comes later.
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!({"title": "Late offer", "body": "details", "vehicle_id": "ALICE1"})).await;
  assert_eq!(opened.status, 201, "{}", opened.body);
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "{}", taken.body);
  assert!(core.grants_for_ticket(id).await.expect("grants").is_empty(), "no offer, no grant");
  let offered = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"support_access": {"perms": "read", "hours": 24}})).await;
  assert_eq!(offered.status, 200, "{}", offered.body);
  let grants = core.grants_for_ticket(id).await.expect("grants");
  assert_eq!(grants.iter().filter(|grant| grant.revoked_at.is_none() && grant.grantee_id == eng_id).count(), 1, "the offer grants the assignee now");
  // Closing and assigning in one call is refused before anything applies.
  let both = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"status": "closed", "assignee": serde_json::Value::Null})).await;
  assert_eq!(both.status, 409, "{}", both.body);
  assert_eq!(json_of(&both)["code"], "ticket_closed", "{}", both.body);
  let view = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert_ne!(json_of(&view)["ticket"]["status"], "closed", "nothing was applied: {}", view.body);
  // Close, then try to assign: refused, and no new grant appears.
  let closed = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"status": "closed"})).await;
  assert_eq!(closed.status, 200, "{}", closed.body);
  let before = core.grants_for_ticket(id).await.expect("grants").len();
  let late = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": serde_json::Value::Null})).await;
  assert_eq!(late.status, 409, "{}", late.body);
  let after = core.grants_for_ticket(id).await.expect("grants");
  assert_eq!(after.len(), before, "no grant is issued on a closed ticket");
  assert!(after.iter().all(|grant| grant.revoked_at.is_some()), "closing revoked the grant");
  let view = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert!(json_of(&view)["ticket"]["support_access"].is_null(), "closing clears the offer: {}", view.body);
  }

/// A ticket carries the vehicle's current name, and the engineers list is
/// for engineers and admins only (SPEC §26.13).
#[tokio::test]
async fn support_ticket_vehicle_name_and_engineers_list()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Name please", "details", Some("ALICE1"), &[]).await;
  let view = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(view.status, 200, "the normal path: the ticket is readable");
  assert_eq!(json_of(&view)["ticket"]["vehicle_name"], "ALICE1 car", "the ticket carries the vehicle's current name");
  // The opener is not an engineer.
  let refused = request(&lab, "GET", "/api/v2/support/engineers", Some(&alice), None, false, "", b"").await;
  assert_eq!(refused.status, 404, "the opener cannot list the engineers: {}", refused.body);
  let listed = request(&lab, "GET", "/api/v2/support/engineers", Some(&eng), None, false, "", b"").await;
  assert_eq!(listed.status, 200, "an engineer lists the engineers: {}", listed.body);
  assert!(json_of(&listed)["items"].as_array().unwrap().iter().any(|item| item["username"] == "eng"), "the engineer is in the list");
  }

/// A module uplink that keeps the vehicle online without answering itself.
/// The test answers the command from outside `deliver`, the way a module's
/// reply arrives on its own task.
struct SilentModule;

impl ovms_core::ModuleUplink for SilentModule
  {
  fn deliver(&self, _command: &ovms_core::Outbound) {}
  }

/// Answer the command at the head of the vehicle's lane, once it is there.
/// `code` 0 completes whatever the head is. The reply goes through
/// `command_reply`, so a captured summary is stored as a real answer would be.
async fn answer_head(kernel: ovms_core::Core, vehicle: &str, output: String)
  {
  for _ in 0..400
    {
    if kernel.commands().head_id(vehicle).is_some()
      {
      kernel.command_reply(vehicle, ovms_core::CommandReply { id: None, code: 0, result: 0, output, line: None }).await.ok();
      return;
      }
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
  }

/// The module summary: linked when the module answers, linked the same way
/// when the answer is long, and unavailable when the vehicle is offline or
/// does not answer in time (SPEC §26.13). A long answer is stored with the
/// vehicle and linked; it is never an attachment.
#[tokio::test]
async fn support_module_summary_included_attached_unavailable()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let kernel = lab.server.handle.kernel();
  // The vehicle is not connected: the summary is unavailable, and the
  // ticket still opens.
  let offline = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "Offline car", "body": "details", "vehicle_id": "ALICE1", "module_summary": true})).await;
  assert_eq!(offline.status, 201, "the ticket opens: {}", offline.body);
  assert_eq!(json_of(&offline)["module_summary"], "unavailable", "an offline vehicle has no summary");
  // Bring the module online and answer the command.
  kernel.hubs().attach("alice", "alice1", ovms_core::UplinkKind::Mp, None, unix_ms());
  kernel.commands().attach_module("alice1", ovms_core::UplinkKind::Mp, std::sync::Arc::new(SilentModule));
  assert_eq!(kernel.hubs().presence("alice", "alice1").uplink, ovms_core::UplinkKind::Mp, "the module is online");
  let answer = tokio::spawn(
    {
    let kernel = kernel.clone();
    async move { answer_head(kernel, "alice1", "FW: 3.2, SOC: 80%".to_string()).await; }
    });
  let online = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "Online car", "body": "details", "vehicle_id": "ALICE1", "module_summary": true})).await;
  answer.await.expect("answered");
  assert_eq!(online.status, 201, "the ticket opens: {}", online.body);
  assert_eq!(json_of(&online)["module_summary"], "included", "the module's answer is in the post: {} reason {}", online.body, json_of(&online)["module_summary_reason"]);
  let summary_id = json_of(&online)["module_summary_id"].as_i64().expect("the stored summary id");
  let id = json_of(&online)["id"].as_i64().expect("id");
  let view = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert!(!view.body.contains("FW: 3.2, SOC: 80%"), "the output is not copied into the post: {}", view.body);
  let viewed = json_of(&view);
  let first = viewed["posts"]["items"][0]["body"].as_str().or_else(|| viewed["posts"][0]["body"].as_str()).expect("first post body").to_string();
  let link = "\n\nModule summary: [";
  assert!(first.starts_with(&format!("details{link}")) && first.contains(&format!("](/vehicles/ALICE1?tab=summaries&summary={summary_id})")), "the body is kept once, then the link line: {first}");
  // A long answer is stored and linked the same way. It is not an attachment.
  let long_answer = tokio::spawn(
    {
    let kernel = kernel.clone();
    async move { answer_head(kernel, "alice1", "x".repeat(40 * 1024)).await; }
    });
  let big = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "Long summary", "body": "details", "vehicle_id": "ALICE1", "module_summary": true})).await;
  long_answer.await.expect("answered");
  assert_eq!(big.status, 201, "the ticket opens: {}", big.body);
  assert_eq!(json_of(&big)["module_summary"], "included", "a long summary is stored and linked, not attached: {}", big.body);
  assert!(json_of(&big)["module_summary_id"].as_i64().is_some(), "the long summary has an id");
  }

/// A JWT for the account, so a vehicle operation can be called. The summary
/// operations take a bearer; the ticket operations take the session cookie.
fn token(lab: &Lab, name: &str) -> String
  {
  lab.server.handle.auth().issue_jwt(name, "read").expect("jwt").expose().to_string()
  }

/// A bearer call with an optional JSON body.
async fn bearer_json(lab: &Lab, method: &str, path: &str, token: &str, body: Option<serde_json::Value>) -> Hit
  {
  let bytes = body.as_ref().map(|body| body.to_string()).unwrap_or_default();
  request(lab, method, path, None, Some(token), true, "application/json", bytes.as_bytes()).await
  }

/// The same call with a session cookie. A grant is usable from a sign-in
/// session only (SPEC §8.4), so a grantee's read goes through here.
async fn cookie_json(lab: &Lab, method: &str, path: &str, cookie: &str, body: Option<serde_json::Value>) -> Hit
  {
  let bytes = body.as_ref().map(|body| body.to_string()).unwrap_or_default();
  request(lab, method, path, Some(cookie), None, true, "application/json", bytes.as_bytes()).await
  }

const SUMMARY_TEXT: &str = "OVMS MODULE SUMMARY\nVersion: 3.3.004";

/// Who may read and change a vehicle's stored summaries (SPEC §8.6): the
/// owner, an admin and a grantee with an active grant. A stranger, and a
/// grantee whose grant has expired, get the same `404` as an unknown vehicle.
/// A non-owner read of one summary writes one access-log row of kind
/// `summary`.
#[tokio::test]
async fn vehicle_summaries_access_owner_admin_grantee_stranger_expired()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let admin_id = account(&lab, "root", true, true, false, false).await;
  let grant_id = account(&lab, "grant", true, false, false, false).await;
  let _stranger = account(&lab, "stranger", true, false, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = token(&lab, "alice");
  let admin = token(&lab, "root");
  let grantee = token(&lab, "grant");
  let stranger = token(&lab, "stranger");
  // The normal path: the owner uploads, and reads it back.
  let uploaded = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": SUMMARY_TEXT}))).await;
  assert_eq!(uploaded.status, 201, "the owner uploads: {}", uploaded.body);
  let sid = json_of(&uploaded)["id"].as_i64().expect("summary id");
  let listed = bearer_json(&lab, "GET", "/api/v2/vehicles/ALICE1/summaries", &alice, None).await;
  assert_eq!(listed.status, 200, "the owner lists: {}", listed.body);
  assert_eq!(json_of(&listed)["items"][0]["id"], sid, "the upload is in the list");
  assert_eq!(json_of(&listed)["items"][0]["firmware"], "3.3.004", "the firmware is the Version line");
  // An admin reads, and the read is logged.
  let got = bearer_json(&lab, "GET", &format!("/api/v2/vehicles/ALICE1/summaries/{sid}"), &admin, None).await;
  assert_eq!(got.status, 200, "an admin reads one summary: {}", got.body);
  assert_eq!(json_of(&got)["output"], SUMMARY_TEXT, "the read carries the output");
  let rows = lab.server.handle.kernel().registry().store().list_access("ALICE1", 0, None, 0).await.expect("access log");
  // SPEC §8.4 fixes the access-log kinds, and `summary` is not one of them:
  // a non-owner read is a `view` row whose detail names the operation.
  assert!(rows.iter().any(|row| row.kind == "view" && row.detail == "summary" && row.actor_name == "root"), "a non-owner read writes one view row: {rows:?}");
  // A grantee with an active grant reads. Read is enough.
  let now = unix_ms();
  lab.server.handle.kernel().registry().create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a40".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: grant_id,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now,
    expires_at: now + 60 * 60 * 1000,
    ticket_id: None,
    note: None,
    }).await.expect("grant");
  let grant_cookie = sign_in(&lab, "grant").await;
  let grant_read = cookie_json(&lab, "GET", "/api/v2/vehicles/ALICE1/summaries", &grant_cookie, None).await;
  assert_eq!(grant_read.status, 200, "a grantee with an active grant reads: {}", grant_read.body);
  // A grantee cannot upload or delete.
  let grant_upload = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &grantee, Some(serde_json::json!({"output": SUMMARY_TEXT}))).await;
  assert_eq!(grant_upload.status, 404, "a grantee cannot upload: {}", grant_upload.body);
  // A stranger cannot tell the vehicle exists.
  let hidden = bearer_json(&lab, "GET", "/api/v2/vehicles/ALICE1/summaries", &stranger, None).await;
  assert_eq!(hidden.status, 404, "a stranger gets 404: {}", hidden.body);
  let hidden_one = bearer_json(&lab, "GET", &format!("/api/v2/vehicles/ALICE1/summaries/{sid}"), &stranger, None).await;
  assert_eq!(hidden_one.status, 404, "a stranger cannot read one summary");
  // An expired grant reads as if it were never given.
  lab.server.handle.core().create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a41".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: admin_id,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now - 2 * 60 * 60 * 1000,
    expires_at: now - 60 * 60 * 1000,
    ticket_id: None,
    note: None,
    }).await.expect("expired grant");
  let expired = account(&lab, "late", true, false, false, false).await;
  lab.server.handle.kernel().registry().create_grant(&NewGrant
    {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a42".to_string(),
    vehicle_key: "ALICE1".to_string(),
    grantee_id: expired,
    perms: "read".to_string(),
    created_by: Some(alice_id),
    created_at: now - 2 * 60 * 60 * 1000,
    expires_at: now - 1000,
    ticket_id: None,
    note: None,
    }).await.expect("expired grant");
  let late = sign_in(&lab, "late").await;
  let refused = cookie_json(&lab, "GET", "/api/v2/vehicles/ALICE1/summaries", &late, None).await;
  assert_eq!(refused.status, 404, "an expired grant reads as 404: {}", refused.body);
  // The owner deletes, and the summary is gone.
  let removed = bearer_json(&lab, "DELETE", &format!("/api/v2/vehicles/ALICE1/summaries/{sid}"), &alice, None).await;
  assert_eq!(removed.status, 204, "the owner deletes: {}", removed.body);
  let gone = bearer_json(&lab, "GET", &format!("/api/v2/vehicles/ALICE1/summaries/{sid}"), &alice, None).await;
  assert_eq!(gone.status, 404, "the deleted summary is gone");
  }

/// An upload that is not a summary is refused, and one that is a summary is
/// stored (SPEC §8.6). The refusal is proven after the normal path.
#[tokio::test]
async fn vehicle_summaries_upload_validation()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = token(&lab, "alice");
  let stored = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": SUMMARY_TEXT}))).await;
  assert_eq!(stored.status, 201, "the normal path: a summary is stored: {}", stored.body);
  let unlike = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": "hello"}))).await;
  assert_eq!(unlike.status, 400, "text that is not a summary is refused: {}", unlike.body);
  assert!(unlike.body.contains("module summary"), "the refusal says what was expected: {}", unlike.body);
  let control = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": "OVMS MODULE SUMMARY\u{0001}"}))).await;
  assert_eq!(control.status, 400, "a control character is refused: {}", control.body);
  let huge = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": format!("Version: 1\n{}", "x".repeat(65_001))}))).await;
  assert_eq!(huge.status, 400, "more than 65,000 bytes is refused: {}", huge.body);
  // A module answering over MP ends its lines with a bare CR: the stored
  // text has LF line ends and the firmware is the first word of `Version:`.
  let mp = "OVMS MODULE SUMMARY\r\rModule\r  Version:  3.3.006-587-g230e2de9/ota_1/edge (build idf v3.3.4 Dec 14 2026)\r  12V: 14.7V\r";
  let cr = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": mp}))).await;
  assert_eq!(cr.status, 201, "{}", cr.body);
  let cr = json_of(&cr);
  assert_eq!(cr["firmware"], "3.3.006-587-g230e2de9/ota_1/edge", "{cr}");
  assert_eq!(cr["output"], "OVMS MODULE SUMMARY\n\nModule\n  Version:  3.3.006-587-g230e2de9/ota_1/edge (build idf v3.3.4 Dec 14 2026)\n  12V: 14.7V\n", "{cr}");
  }

/// `limits.module_summaries_per_vehicle` keeps the newest and drops the
/// oldest, in the same insert (SPEC §8.6).
#[tokio::test]
async fn vehicle_summaries_limit_keeps_the_newest()
  {
  let lab = lab().await;
  let mut limits = lab.server.handle.kernel().limits();
  limits.module_summaries_per_vehicle = 2;
  lab.server.handle.kernel().set_limits(limits);
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = token(&lab, "alice");
  let mut ids = Vec::new();
  for index in 1..=3
    {
    let hit = bearer_json(&lab, "POST", "/api/v2/vehicles/ALICE1/summaries", &alice, Some(serde_json::json!({"output": format!("Version: {index}\nOVMS MODULE SUMMARY\n")}))).await;
    assert_eq!(hit.status, 201, "upload {index} is stored: {}", hit.body);
    ids.push(json_of(&hit)["id"].as_i64().expect("id"));
    }
  let listed = bearer_json(&lab, "GET", "/api/v2/vehicles/ALICE1/summaries", &alice, None).await;
  assert_eq!(listed.status, 200, "the list is readable: {}", listed.body);
  let kept: Vec<i64> = json_of(&listed)["items"].as_array().unwrap().iter().map(|item| item["id"].as_i64().unwrap()).collect();
  assert_eq!(kept.len(), 2, "the limit keeps two: {kept:?}");
  assert!(!kept.contains(&ids[0]), "the oldest was dropped: {kept:?}");
  assert!(kept.contains(&ids[2]), "the newest was kept: {kept:?}");
  }

/// The RFC 3339 UTC form the ticket link uses for a summary's time.
fn stamp_of(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400) as u32;
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if month <= 2 { y + 1 } else { y };
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  let millis = ms.rem_euclid(1000) as u32;
  if millis == 0
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }
  else
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
  }

/// The first post of a ticket, exactly as stored.
async fn first_post(lab: &Lab, cookie: &str, ticket: i64) -> String
  {
  let view = request(lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(cookie), None, false, "", b"").await;
  assert_eq!(view.status, 200, "the ticket is readable: {}", view.body);
  let viewed = json_of(&view);
  viewed["posts"]["items"][0]["body"].as_str().expect("first post").to_string()
  }

/// The ticket lines (SPEC §26.13): an offline vehicle with an upload stores it
/// and links it, an offline vehicle without one says it is offline, and a
/// module that does not answer says so. Each line is asserted exactly.
#[tokio::test]
async fn support_ticket_summary_offline_upload_and_timeout_lines()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path first: the vehicle is offline and the caller uploads the
  // summary, so it is stored and linked.
  let uploaded = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "Offline with upload", "body": "details", "vehicle_id": "ALICE1", "module_summary_upload": SUMMARY_TEXT})).await;
  assert_eq!(uploaded.status, 201, "the ticket opens: {}", uploaded.body);
  assert_eq!(json_of(&uploaded)["module_summary"], "included", "the upload is stored and linked");
  let sid = json_of(&uploaded)["module_summary_id"].as_i64().expect("summary id");
  let ticket = json_of(&uploaded)["id"].as_i64().expect("ticket id");
  let stored = lab.server.handle.kernel().registry().store().get_summary("ALICE1", sid).await.expect("row").expect("stored");
  assert_eq!(stored.source, "upload", "an offline upload is source upload");
  assert_eq!(stored.interface.as_deref(), Some("ticket"), "the interface is ticket");
  let stamp = stamp_of(stored.created_at);
  let body = first_post(&lab, &alice, ticket).await;
  assert_eq!(body, format!("details\n\nModule summary: [{stamp}](/vehicles/ALICE1?tab=summaries&summary={sid})"), "the post carries the link line and nothing else: {body}");
  // Offline with no upload: the post says the vehicle is offline.
  let bare = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "Offline bare", "body": "details", "vehicle_id": "ALICE1"})).await;
  assert_eq!(bare.status, 201, "the ticket opens: {}", bare.body);
  assert_eq!(json_of(&bare)["module_summary"], "unavailable", "no upload and no module");
  let bare_id = json_of(&bare)["id"].as_i64().expect("ticket id");
  assert_eq!(first_post(&lab, &alice, bare_id).await, "details\n\nModule summary: not available (the vehicle is offline)", "the offline line is exact");
  // Online, but the module never answers: the post says so.
  let mut limits = lab.server.handle.kernel().limits();
  let saved = limits.command_timeout;
  limits.command_timeout = std::time::Duration::from_millis(200);
  lab.server.handle.kernel().set_limits(limits);
  let kernel = lab.server.handle.kernel();
  kernel.hubs().attach("alice", "alice1", ovms_core::UplinkKind::Mp, None, unix_ms());
  kernel.commands().attach_module("alice1", ovms_core::UplinkKind::Mp, std::sync::Arc::new(SilentModule));
  let quiet = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {"title": "No answer", "body": "details", "vehicle_id": "ALICE1"})).await;
  assert_eq!(quiet.status, 201, "the ticket opens: {}", quiet.body);
  assert_eq!(json_of(&quiet)["module_summary"], "unavailable", "a silent module has no summary: {}", quiet.body);
  let quiet_id = json_of(&quiet)["id"].as_i64().expect("ticket id");
  assert_eq!(first_post(&lab, &alice, quiet_id).await, "details\n\nModule summary: not available (the module did not answer in time)", "the timeout line is exact");
  let mut limits = lab.server.handle.kernel().limits();
  limits.command_timeout = saved;
  lab.server.handle.kernel().set_limits(limits);
  }

/// The body of a post edit, as the merge-patch payload.
fn patch_body(body: &str) -> Vec<u8>
  {
  serde_json::json!({"body": body}).to_string().into_bytes()
  }

/// A direct pool over the lab's database, for columns the API cannot set.
async fn raw(lab: &Lab) -> sqlx::SqlitePool
  {
  let url = lab.server.handle.config().core_db_url();
  let path = url.strip_prefix("sqlite:").expect("sqlite url");
  sqlx::sqlite::SqlitePool::connect(path).await.expect("raw pool")
  }

/// The id of the first post of a ticket.
async fn first_post_id(lab: &Lab, cookie: &str, ticket: i64) -> i64
  {
  let hit = request(lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(cookie), None, false, "", b"").await;
  assert_eq!(hit.status, 200, "the ticket is readable: {}", hit.body);
  json_of(&hit)["posts"]["items"][0]["id"].as_i64().expect("post id")
  }

/// SPEC §26.14: the author edits a ticket post inside the window.
#[tokio::test]
async fn ticket_post_edit_by_author()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let ticket = open_ticket(&lab, &alice, "A question", "The first line,\r\nstill a café.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  let edited = request(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), Some(&alice), None, true, "application/merge-patch+json", &patch_body("The revised line,\r\nstill a café.")).await;
  assert_eq!(edited.status, 200, "the author edits inside the window: {}", edited.body);
  assert_eq!(json_of(&edited)["edited_by_role"], "author");
  let list = request(&lab, "GET", &format!("/api/v2/support/posts/{post}/revisions"), Some(&alice), None, false, "", b"").await;
  assert_eq!(list.status, 200, "the author lists revisions: {}", list.body);
  assert_eq!(json_of(&list)["items"][0]["body"], "The first line,\nstill a café.");
  }

/// Support edits a ticket post after the window, and the post says so.
#[tokio::test]
async fn ticket_post_edit_by_support_any_time()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  account(&lab, "sam", true, false, false, true).await;
  let alice = sign_in(&lab, "alice").await;
  let sam = sign_in(&lab, "sam").await;
  let ticket = open_ticket(&lab, &alice, "Needs a fix", "Original text.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  let old = ovms_store::unix_ms() - 48 * 3_600_000;
  sqlx::query("UPDATE discuss_posts SET created_at = ? WHERE id = ?").bind(old).bind(post)
    .execute(&raw(&lab).await).await.expect("age the post");
  let edited = request(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), Some(&sam), None, true, "application/merge-patch+json", &patch_body("Support's correction.")).await;
  assert_eq!(edited.status, 200, "support edits after the window: {}", edited.body);
  assert_eq!(json_of(&edited)["edited_by_role"], "support");
  assert_eq!(json_of(&edited)["edited_by"], "sam");
  }

/// Revisions of a ticket post are 404 to anyone outside the ticket.
#[tokio::test]
async fn ticket_post_revisions_outsider_404()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  account(&lab, "bob", true, false, false, false).await;
  account(&lab, "mod", true, false, true, false).await;
  let alice = sign_in(&lab, "alice").await;
  let bob = sign_in(&lab, "bob").await;
  let moderator = sign_in(&lab, "mod").await;
  let ticket = open_ticket(&lab, &alice, "Private", "A private note.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  let edited = request(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), Some(&alice), None, true, "application/merge-patch+json", &patch_body("A clearer note.")).await;
  assert_eq!(edited.status, 200, "the edit that makes a revision succeeds: {}", edited.body);
  let path = format!("/api/v2/support/posts/{post}/revisions");
  let own = request(&lab, "GET", &path, Some(&alice), None, false, "", b"").await;
  assert_eq!(own.status, 200, "the author sees revisions: {}", own.body);
  let outsider = request(&lab, "GET", &path, Some(&bob), None, false, "", b"").await;
  assert_eq!(outsider.status, 404, "an outsider gets 404: {}", outsider.body);
  let staff = request(&lab, "GET", &path, Some(&moderator), None, false, "", b"").await;
  assert_eq!(staff.status, 404, "a forum moderator is outside the ticket: {}", staff.body);
  }

/// Deleting a ticket post that a reply follows leaves a tombstone.
#[tokio::test]
async fn ticket_post_delete_tombstone()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  account(&lab, "sam", true, false, false, true).await;
  let alice = sign_in(&lab, "alice").await;
  let sam = sign_in(&lab, "sam").await;
  let ticket = open_ticket(&lab, &alice, "Two posts", "The opening post.", None, &[]).await;
  let first = first_post_id(&lab, &alice, ticket).await;
  let reply = request(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), Some(&sam), None, true, "application/json", br#"{"body":"A reply that follows."}"#).await;
  assert_eq!(reply.status, 201, "support replies: {}", reply.body);
  let deleted = request(&lab, "DELETE", &format!("/api/v2/support/posts/{first}"), Some(&alice), None, true, "", b"").await;
  assert_eq!(deleted.status, 204, "the author deletes the first post: {}", deleted.body);
  let shown = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(shown.status, 200, "the ticket stays: {}", shown.body);
  let stone = &json_of(&shown)["posts"]["items"][0];
  assert_eq!(stone["deleted"], true, "the first post is a tombstone: {stone}");
  assert!(stone.get("body").is_none(), "a tombstone has no body: {stone}");
  }

/// D9 (SPEC §30): a grant issued from an access offer ends at its original
/// expiry. A reassignment moves it to the new assignee for the remaining
/// time only, and an unassign and a new assignment never renew it; a longer
/// grant needs a new offer from the opener.
#[tokio::test]
async fn reassign_keeps_original_expiry()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let eng_id = account(&lab, "eng", true, false, false, true).await;
  let other_id = account(&lab, "other", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Please look",
    "body": "The charger drops out.\r\nSecond line — détails.",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read,command", "hours": 48},
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens with an offer: {}", opened.body);
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let core = lab.server.handle.core();
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the normal path: the engineer takes the ticket: {}", taken.body);
  let first = core.grants_for_ticket(id).await.expect("grants").into_iter().find(|grant| grant.revoked_at.is_none()).expect("the offer made a grant");
  assert_eq!(first.grantee_id, eng_id, "the first grant is for the first assignee");
  // Reassignment moves the grant: the new assignee, the original expiry.
  let moved = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "other"})).await;
  assert_eq!(moved.status, 200, "the ticket is reassigned: {}", moved.body);
  let after = core.grants_for_ticket(id).await.expect("grants");
  let moved_grant = after.iter().find(|grant| grant.revoked_at.is_none()).expect("the moved grant stands");
  assert_eq!(moved_grant.grantee_id, other_id, "the moved grant is for the new assignee");
  assert_eq!(moved_grant.expires_at, first.expires_at, "the moved grant keeps the original expiry: {} vs {}", moved_grant.expires_at, first.expires_at);
  // An unassign and a new assignment never renew it either.
  let cleared = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": serde_json::Value::Null})).await;
  assert_eq!(cleared.status, 200, "the ticket is unassigned: {}", cleared.body);
  let again = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(again.status, 200, "the ticket is assigned again: {}", again.body);
  let renewed = core.grants_for_ticket(id).await.expect("grants");
  let active = renewed.iter().find(|grant| grant.revoked_at.is_none()).expect("the grant stands");
  assert_eq!(active.grantee_id, eng_id);
  assert_eq!(active.expires_at, first.expires_at, "no renewal past the original expiry: {} vs {}", active.expires_at, first.expires_at);
  }

/// D10 (SPEC §30): an access offer on a closed ticket is refused with `409`
/// `conflict` — in a patch of its own and in one that closes the ticket.
#[tokio::test]
async fn offer_on_closed_ticket_refused()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Closed already",
    "body": "A body line.\r\nAnother one.",
    "vehicle_id": "ALICE1",
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens");
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  // The normal path: an offer on an open ticket stands.
  let offered = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"support_access": {"perms": "read", "hours": 24}})).await;
  assert_eq!(offered.status, 200, "an offer on an open ticket stands: {}", offered.body);
  let closed = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"status": "closed"})).await;
  assert_eq!(closed.status, 200, "the ticket is closed: {}", closed.body);
  let refused = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &alice, serde_json::json!({"support_access": {"perms": "read", "hours": 24}})).await;
  assert_eq!(refused.status, 409, "an offer on a closed ticket is refused: {}", refused.body);
  assert_eq!(json_of(&refused)["code"], "conflict", "the code is conflict: {}", refused.body);
  // A patch that closes and offers in one call is refused too.
  let second = open_ticket(&lab, &alice, "One patch", "A body line.\r\nAnother one.", Some("ALICE1"), &[]).await;
  let both = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{second}"), &alice,
    serde_json::json!({"status": "closed", "support_access": {"perms": "read", "hours": 24}})).await;
  assert_eq!(both.status, 409, "a closing patch cannot carry an offer: {}", both.body);
  assert_eq!(json_of(&both)["code"], "conflict", "the code is conflict: {}", both.body);
  }

/// D11 (SPEC §30): removing the `support` flag revokes the account's grants
/// that have a `ticket_id` (system revocation) and unassigns its tickets.
#[tokio::test]
async fn support_flag_removal_revokes_ticket_grants_and_unassigns()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let _eng_id = account(&lab, "eng", true, false, false, true).await;
  account(&lab, "chief", true, true, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let admin = sign_in(&lab, "chief").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Needs an engineer",
    "body": "Module logs attached.\r\nÉèü characters too.",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read", "hours": 48},
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens with an offer: {}", opened.body);
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the normal path: the ticket is assigned: {}", taken.body);
  let core = lab.server.handle.core();
  assert_eq!(core.grants_for_ticket(id).await.expect("grants").iter().filter(|grant| grant.revoked_at.is_none()).count(), 1, "the normal path: the offer made one grant");
  let demoted = post_json(&lab, "PATCH", "/api/v2/users/eng", &admin, serde_json::json!({"support": false})).await;
  assert_eq!(demoted.status, 200, "the admin removes the support flag: {}", demoted.body);
  let grants = core.grants_for_ticket(id).await.expect("grants");
  assert!(grants.iter().all(|grant| grant.revoked_at.is_some()), "the ticket grants are revoked: {grants:?}");
  assert!(grants.iter().all(|grant| grant.revoked_by.is_none()), "the revocation is against the system: {grants:?}");
  let shown = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(shown.status, 200, "the opener still sees the ticket");
  assert_eq!(json_of(&shown)["ticket"]["assignee"], serde_json::Value::Null, "the ticket is unassigned: {}", shown.body);
  }

/// N7 (SPEC §26.14, §31): deleting the first post of a ticket with no other
/// author's post deletes the ticket. Every ticket operation then answers
/// `404` to the opener; support still sees it, greyed.
#[tokio::test]
async fn deleted_ticket_404_for_opener()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "sam", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let sam = sign_in(&lab, "sam").await;
  let ticket = open_ticket(&lab, &alice, "Remove me", "The first line,\r\nand a second.", Some("ALICE1"), &[]).await;
  let first = first_post_id(&lab, &alice, ticket).await;
  // The normal path: the opener reads the ticket.
  let seen = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(seen.status, 200, "the normal path: the opener reads the ticket");
  let deleted = request(&lab, "DELETE", &format!("/api/v2/support/posts/{first}"), Some(&sam), None, true, "", b"").await;
  assert_eq!(deleted.status, 204, "support deletes the only post, so the ticket goes: {}", deleted.body);
  for (method, path, content_type, body) in
    [
    ("GET", format!("/api/v2/support/tickets/{ticket}"), "", "".to_string()),
    ("POST", format!("/api/v2/support/tickets/{ticket}/posts"), "application/json", "{\"body\":\"hello\"}".to_string()),
    ("PATCH", format!("/api/v2/support/tickets/{ticket}"), "application/merge-patch+json", "{\"status\":\"closed\"}".to_string()),
    ("GET", format!("/api/v2/support/posts/{first}/revisions"), "", "".to_string()),
    ]
    {
    let hit = request(&lab, method, &path, Some(&alice), None, true, content_type, body.as_bytes()).await;
    assert_eq!(hit.status, 404, "{method} {path} answers 404 to the opener of a deleted ticket, got {} body {}", hit.status, hit.body);
    }
  // The post itself is 404 to the opener, on both write paths.
  for method in ["PATCH", "DELETE"]
    {
    let hit = request(&lab, method, &format!("/api/v2/support/posts/{first}"), Some(&alice), None, true, "application/merge-patch+json", &patch_body("x")).await;
    assert_eq!(hit.status, 404, "{method} of a post of a deleted ticket is 404 to the opener, got {}", hit.status);
    }
  // Support still sees the deleted ticket.
  let staff = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&sam), None, false, "", b"").await;
  assert_eq!(staff.status, 200, "support still sees the deleted ticket: {}", staff.body);
  }

/// N7 (SPEC §26.8, §31): an attachment of a deleted ticket post is visible
/// only to support and admins, never to the opener.
#[tokio::test]
async fn deleted_ticket_post_attachment_hidden_from_opener()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "sam", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let sam = sign_in(&lab, "sam").await;
  let ticket = open_ticket(&lab, &alice, "Wrong log", "The first line,\r\nand a second.", Some("ALICE1"), &[]).await;
  let boundary = "bound";
  let uploaded = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "private.log", "text/plain", b"OVMS private log line\n")).await;
  assert_eq!(uploaded.status, 200, "the log uploads: {}", uploaded.body);
  let file_id = json_of(&uploaded)["id"].as_i64().expect("attachment id");
  let reply = post_json(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), &alice, serde_json::json!(
    {
    "body": "Here is the log.\r\nPlease remove it.",
    "attachments": [file_id],
    })).await;
  assert_eq!(reply.status, 201, "the reply with the attachment is stored: {}", reply.body);
  let url = format!("/files/{file_id}/private.log");
  // The normal path: the opener reads the attachment of a live post.
  let own = request(&lab, "GET", &url, Some(&alice), None, false, "", b"").await;
  assert_eq!(own.status, 200, "the normal path: the opener reads the attachment");
  let posted = json_of(&reply)["posts"][0]["id"].as_i64().expect("reply post id");
  let deleted = request(&lab, "DELETE", &format!("/api/v2/support/posts/{posted}"), Some(&sam), None, true, "", b"").await;
  assert_eq!(deleted.status, 204, "support deletes the post with the attachment: {}", deleted.body);
  let opener = request(&lab, "GET", &url, Some(&alice), None, false, "", b"").await;
  assert_eq!(opener.status, 404, "the attachment of a deleted ticket post is 404 to the opener, got {}", opener.status);
  let staff = request(&lab, "GET", &url, Some(&sam), None, false, "", b"").await;
  assert_eq!(staff.status, 200, "support still gets the attachment of a deleted post, got {}", staff.status);
  }

/// L6 (SPEC §26.14, §31): the ticket `can.edit` hint uses the live
/// `[limits] edit_window_hours`, not the 24 hour default.
#[tokio::test]
async fn ticket_can_edit_uses_live_edit_window()
  {
  let dir = scratch();
  let mut config = config(&dir);
  config.limits.edit_window_hours = 1;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let lab = Lab { server, dir, http };
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let ticket = open_ticket(&lab, &alice, "A fresh question", "The first line,\r\nand a second.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  // The normal path: a fresh post is editable, the hint says so.
  let fresh = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(fresh.status, 200);
  let hint = json_of(&fresh)["posts"]["items"].as_array().expect("posts").iter().find(|item| item["id"] == post).expect("the post").clone();
  assert_eq!(hint["can"]["edit"], true, "a fresh post is editable: {hint}");
  // Two hours old: past the live one-hour window, inside the 24 hour
  // default the hint used to read.
  let pool = raw(&lab).await;
  let old = ovms_store::unix_ms() - 2 * 3_600_000;
  sqlx::query("UPDATE discuss_posts SET created_at = ? WHERE id = ?").bind(old).bind(post)
    .execute(&pool).await.expect("age the post");
  let aged = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(aged.status, 200);
  let hint = json_of(&aged)["posts"]["items"].as_array().expect("posts").iter().find(|item| item["id"] == post).expect("the post").clone();
  assert_eq!(hint["can"]["edit"], false, "the hint follows the live window: {hint}");
  let refused = request(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), Some(&alice), None, true, "application/merge-patch+json", &patch_body("Late.")).await;
  assert_eq!(refused.status, 403, "the write path closes the same window: {}", refused.body);
  assert_eq!(json_of(&refused)["code"], "edit_window_closed", "the code matches the hint: {}", refused.body);
  }

/// I3 (SPEC §26.14, §31): deleting a ticket post that is already deleted
/// answers 204 only to a caller who may delete it. The normal path first:
/// the author deletes a fresh reply twice, 204 both times. Once the edit
/// window has closed, the repeat answers `403 edit_window_closed`, not 204.
#[tokio::test]
async fn ticket_repeat_delete_checks_permission_first()
  {
  let dir = scratch();
  let mut config = config(&dir);
  config.limits.edit_window_hours = 1;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let lab = Lab { server, dir, http };
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let ticket = open_ticket(&lab, &alice, "Delete twice", "The first line.", None, &[]).await;
  let reply = request(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), Some(&alice), None, true, "application/json", br#"{"body":"A second line."}"#).await;
  assert_eq!(reply.status, 201, "{}", reply.body);
  let reply = json_of(&reply)["posts"][0]["id"].as_i64().expect("reply id");
  let first = request(&lab, "DELETE", &format!("/api/v2/support/posts/{reply}"), Some(&alice), None, true, "", b"").await;
  assert_eq!(first.status, 204, "the author deletes the fresh reply: {}", first.body);
  let again = request(&lab, "DELETE", &format!("/api/v2/support/posts/{reply}"), Some(&alice), None, true, "", b"").await;
  assert_eq!(again.status, 204, "a repeat inside the window changes nothing: {}", again.body);
  let pool = raw(&lab).await;
  sqlx::query("UPDATE discuss_posts SET created_at = ? WHERE id = ?").bind(ovms_store::unix_ms() - 2 * 3_600_000).bind(reply)
    .execute(&pool).await.expect("age the post");
  let late = request(&lab, "DELETE", &format!("/api/v2/support/posts/{reply}"), Some(&alice), None, true, "", b"").await;
  assert_eq!(late.status, 403, "the window check comes before the already-deleted answer: {}", late.body);
  assert_eq!(json_of(&late)["code"], "edit_window_closed", "{}", late.body);
  }

/// L6 (SPEC §26.14, §31): deleting the first post of an answered ticket
/// leaves a tombstone, so the ticket is not closed and its grants stand.
#[tokio::test]
async fn ticket_tombstone_delete_keeps_ticket_open()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let _eng_id = account(&lab, "eng", true, false, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let opened = post_json(&lab, "POST", "/api/v2/support/tickets", &alice, serde_json::json!(
    {
    "title": "Answered once",
    "body": "The first line,\r\nand a second.",
    "vehicle_id": "ALICE1",
    "support_access": {"perms": "read", "hours": 24},
    })).await;
  assert_eq!(opened.status, 201, "the normal path: the ticket opens");
  let id = json_of(&opened)["id"].as_i64().expect("ticket id");
  let taken = post_json(&lab, "PATCH", &format!("/api/v2/support/tickets/{id}"), &eng, serde_json::json!({"assignee": "eng"})).await;
  assert_eq!(taken.status, 200, "the normal path: the ticket is assigned");
  let core = lab.server.handle.core();
  assert_eq!(core.grants_for_ticket(id).await.expect("grants").iter().filter(|grant| grant.revoked_at.is_none()).count(), 1, "the normal path: one active grant");
  let reply = request(&lab, "POST", &format!("/api/v2/support/tickets/{id}/posts"), Some(&eng), None, true, "application/json", br#"{"body":"Support's answer."}"#).await;
  assert_eq!(reply.status, 201, "support answers: {}", reply.body);
  let first = first_post_id(&lab, &alice, id).await;
  let deleted = request(&lab, "DELETE", &format!("/api/v2/support/posts/{first}"), Some(&alice), None, true, "", b"").await;
  assert_eq!(deleted.status, 204, "the opener deletes the first post: {}", deleted.body);
  assert!(core.grants_for_ticket(id).await.expect("grants").iter().any(|grant| grant.revoked_at.is_none()), "the grant stands: the tombstone did not close the ticket");
  let shown = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&eng), None, false, "", b"").await;
  assert_eq!(shown.status, 200);
  assert_ne!(json_of(&shown)["ticket"]["status"], "closed", "the ticket is not closed: {}", shown.body);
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

/// A raw exchange: the headers go out, the answer is read, and the body —
/// if any — is only sent after. A refusal that arrives before the body is
/// read is the proof the D31 checks run first.
async fn headers_only_status(lab: &Lab, head: String) -> (u16, String)
  {
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  stream.write_all(head.as_bytes()).await.expect("write the headers");
  let mut raw = Vec::new();
  let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw)).await;
  let text = String::from_utf8_lossy(&raw);
  let status = text.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, text.to_string())
  }

/// D31 (SPEC §26.8, §30): the quota is checked from `Content-Length` before
/// any body is read. The normal path uploads first; then an account at its
/// quota gets the refusal on the headers alone.
#[tokio::test]
async fn upload_quota_checked_before_read()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "quota").await;
  let boundary = "bound";
  // The normal path: an upload within the quota is accepted.
  let ok = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
  assert_eq!(ok.status, 200, "the normal upload is accepted: {}", ok.body);
  // Over the quota by the declared length: the refusal comes while the
  // client is still holding the body back.
  let mut limited = lab.server.handle.config();
  limited.limits.attachment_quota_bytes = 1024;
  lab.server.handle.set_config(limited);
  let head = format!(
    "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={alice}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: 200000\r\nConnection: close\r\n\r\n",
    port = lab.http.port());
  let (status, text) = headers_only_status(&lab, head).await;
  assert_eq!(status, 403, "the quota is refused before the body: {text}");
  assert!(text.contains("quota_exceeded"), "{text}");
  }

/// D31 (SPEC §26.8, §30): the upload rate is checked before any body is
/// read. One upload spends the hour; the next request is refused on its
/// headers alone.
#[tokio::test]
async fn upload_rate_checked_before_read()
  {
  let dir = scratch();
  let mut limited = config(&dir);
  limited.limits.uploads_per_hour = 1;
  let server = test_start(limited).await.expect("start");
  let http = server.bound.http.expect("http");
  let lab = Lab { server, dir, http };
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "rate").await;
  let boundary = "bound";
  // The normal path: the first upload of the hour is accepted.
  let ok = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
  assert_eq!(ok.status, 200, "the first upload is accepted: {}", ok.body);
  // The second: refused before the body is read.
  let head = format!(
    "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={alice}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n",
    port = lab.http.port());
  let (status, text) = headers_only_status(&lab, head).await;
  assert_eq!(status, 429, "the rate is refused before the body: {text}");
  assert!(text.contains("rate_limited"), "{text}");
  }

/// D31 (SPEC §26.8, §30): at most `[limits] uploads_concurrent` uploads run
/// at once; a further one answers `503` without reading anything. Two
/// uploads hold the two permits by sending their headers and stalling; the
/// third is refused while they stall, and the normal path ran first.
#[tokio::test]
async fn uploads_concurrent_cap()
  {
  let dir = scratch();
  let mut limited = config(&dir);
  limited.limits.uploads_concurrent = 2;
  let server = test_start(limited).await.expect("start");
  let http = server.bound.http.expect("http");
  let lab = Lab { server, dir, http };
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "cap").await;
  let boundary = "bound";
  // The normal path: with the gate open, an upload is accepted.
  let ok = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes.log", "text/plain", b"a log line\n")).await;
  assert_eq!(ok.status, 200, "the normal upload is accepted: {}", ok.body);
  use tokio::io::AsyncWriteExt;
  // Two uploads hold the permits: headers, a few body bytes, then silence.
  let mut stalled = Vec::new();
  for _ in 0..2
    {
    let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
    let head = format!(
      "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={alice}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n",
      port = lab.http.port());
    stream.write_all(head.as_bytes()).await.expect("write the stalled headers");
    stream.write_all(b"xx").await.expect("write the first body bytes");
    stalled.push(stream);
    }
  // Give the two stalled reads a moment to take their permits.
  tokio::time::sleep(Duration::from_millis(300)).await;
  // The third upload is refused with 503 while the two hold the gate.
  let full = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "page.html", "text/html", b"<html></html>")).await;
  assert_eq!(full.status, 503, "the third upload is refused: {}", full.body);
  assert_eq!(json_of(&full)["code"], "unavailable", "{}", full.body);
  // The stalled uploads release their permits when their sockets close.
  drop(stalled);
  let after = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "notes2.log", "text/plain", b"another line\n")).await;
  assert_eq!(after.status, 200, "the gate opens again: {}", after.body);
  }

/// E12 (SPEC §26.8, §30) limits forum posts only: an account with no
/// reviewed post still uploads a `.log` for its ticket (ticket files are
/// private), and an image as before.
#[tokio::test]
async fn unreviewed_author_log_upload_accepted_for_tickets()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let mut png_bytes = Vec::new();
  image::DynamicImage::new_rgb8(1, 1).write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).expect("a one pixel png encodes");
  let boundary = "bound";
  let image = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "shot.png", "image/png", &png_bytes)).await;
  assert_eq!(image.status, 200, "the image uploads without a reviewed post: {}", image.body);
  let log = request(&lab, "POST", "/files", Some(&alice), None, true,
    &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "charger.log", "text/plain", b"a log line\n")).await;
  assert_eq!(log.status, 200, "a log for a ticket uploads without a reviewed post: {}", log.body);
  }

/// D31 (SPEC §14, §30): before the session is checked, a support form body
/// is read only up to `http_body_bytes` (64 KiB). A small form posts fine;
/// a declared length over the cap is refused while the client is still
/// holding the body; a chunked body over the cap is refused too. With a
/// session cookie the larger form cap applies.
#[tokio::test]
async fn support_form_preauth_body_capped_64k()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  // The normal path: a small form posts and is answered (the SPA route
  // itself has no server handler; the point is that the body is read).
  let small = request(&lab, "POST", "/support/new", None, None, true, "application/x-www-form-urlencoded", b"title=Help&body=Please").await;
  assert_ne!(small.status, 413, "a small form is not refused for size: {}", small.status);
  // Signed in, a form over 64 KiB is still not refused for size: the
  // larger discussion caps apply after sign-in.
  let big = vec![b'a'; 100 * 1024];
  let signed = request(&lab, "POST", "/support/new", Some(&alice), None, true, "application/x-www-form-urlencoded", &big).await;
  assert_ne!(signed.status, 413, "a signed-in form is not capped at 64 KiB: {}", signed.status);
  // Anonymous, a declared length over the cap: the status line comes back
  // while the client has sent only a few body bytes.
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let head = format!(
    "POST /support/new HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 60000000\r\nConnection: close\r\n\r\n",
    port = lab.http.port());
  stream.write_all(head.as_bytes()).await.expect("write the headers");
  stream.write_all(b"title=").await.expect("write a few body bytes");
  let mut raw = Vec::new();
  let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw)).await;
  let text = String::from_utf8_lossy(&raw);
  assert!(text.starts_with("HTTP/1.1 413"), "the over-cap form is refused unread: {text}");
  // Anonymous, chunked over the cap: refused as well.
  let mut chunked = format!(
    "POST /support/new HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
    port = lab.http.port()).into_bytes();
  chunked.extend(b"11000\r\n");
  chunked.extend(std::iter::repeat_n(b'x', 0x11000));
  chunked.extend(b"\r\n0\r\n\r\n");
  let chunked_status = raw_status_line(&lab, &chunked).await;
  assert_eq!(chunked_status, 413, "a chunked body over the cap is refused");
  // SCL-05 (closure review): a forged session cookie does not buy the
  // larger cap; the cookie is validated before the body is read.
  let mut forged = format!(
    "POST /support/new HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: ovms_session=forged-not-a-session\r\nContent-Type: application/x-www-form-urlencoded\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
    port = lab.http.port()).into_bytes();
  forged.extend(b"11000\r\n");
  forged.extend(std::iter::repeat_n(b'x', 0x11000));
  forged.extend(b"\r\n0\r\n\r\n");
  assert_eq!(raw_status_line(&lab, &forged).await, 413, "a forged session cookie keeps the 64 KiB cap");
  }

/// One raw request, one status line.
async fn raw_status_line(lab: &Lab, bytes: &[u8]) -> u16
  {
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let _ = stream.write_all(bytes).await;
  let mut raw = [0u8; 64];
  let read = stream.read(&mut raw).await.unwrap_or(0);
  let text = String::from_utf8_lossy(&raw[..read]);
  text.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0)
  }

/// N11 (SPEC §31, §30 D14): a muted account cannot edit its ticket post.
/// The edit before the mute is the normal path; a support engineer is not
/// bound by the mute, as a moderator is not in the forum.
#[tokio::test]
async fn muted_user_cannot_edit_ticket_post()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false, false).await;
  account(&lab, "sam", true, false, false, true).await;
  let alice = sign_in(&lab, "alice").await;
  let sam = sign_in(&lab, "sam").await;
  let ticket = open_ticket(&lab, &alice, "A muted edit", "The first line,\r\nstill a café.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  let normal = post_json(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), &alice, serde_json::json!({"body": "Edited before the mute."})).await;
  assert_eq!(normal.status, 200, "the normal path: the author edits: {}", normal.body);
  let discuss = lab.server.handle.core().discuss();
  discuss.set_muted(alice_id, Some(ovms_store::unix_ms() + 86_400_000), None, None).await.expect("mute");
  let refused = post_json(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), &alice, serde_json::json!({"body": "Edited while muted."})).await;
  assert_eq!(refused.status, 403, "a muted author cannot edit a ticket post: {}", refused.body);
  assert_eq!(json_of(&refused)["code"], "muted", "{}", refused.body);
  // Support is not bound by the mute of the account it edits.
  let staff = post_json(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), &sam, serde_json::json!({"body": "Support's correction."})).await;
  assert_eq!(staff.status, 200, "support still edits: {}", staff.body);
  }

/// N6 (SPEC §31, EDT-2): a ticket edit whose attachment list fails answers
/// `400` and stores nothing — the body, the revision count and the edited
/// marker stay as they were.
#[tokio::test]
async fn ticket_edit_attachment_failure_stores_nothing()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let ticket = open_ticket(&lab, &alice, "A failed attach", "The first line,\r\nstill a café.", None, &[]).await;
  let post = first_post_id(&lab, &alice, ticket).await;
  let normal = post_json(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), &alice, serde_json::json!({"body": "The revised line,\r\nstill a café."})).await;
  assert_eq!(normal.status, 200, "the normal path: the edit without attachments succeeds: {}", normal.body);
  let failed = post_json(&lab, "PATCH", &format!("/api/v2/support/posts/{post}"), &alice,
    serde_json::json!({"body": "Rewritten with a bad id.", "attachments": [999999]})).await;
  assert_eq!(failed.status, 400, "a bad attachment id is refused: {}", failed.body);
  let seen = request(&lab, "GET", &format!("/api/v2/support/posts/{post}/revisions"), Some(&alice), None, false, "", b"").await;
  assert_eq!(seen.status, 200, "{}", seen.body);
  // Nothing moved: the one revision, the body and the marker are the
  // normal-path edit's, and the failed edit added nothing.
  let items = json_of(&seen)["items"].as_array().cloned().unwrap_or_default();
  assert_eq!(items.len(), 1, "the failed edit stored no revision: {}", seen.body);
  assert_eq!(items[0]["body"], "The first line,\nstill a café.", "the one revision is the original text: {}", seen.body);
  let shown = request(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), Some(&alice), None, false, "", b"").await;
  assert_eq!(shown.status, 200, "{}", shown.body);
  let body = json_of(&shown)["posts"]["items"].as_array().cloned().unwrap_or_default().into_iter().find(|p| p["id"] == post).expect("the post");
  assert_eq!(body["edited_at"], json_of(&normal)["edited_at"], "the edited marker did not move: {body}");
  assert!(body["body"].as_str().is_none_or(|text| text.contains("café")), "the body did not change: {body}");
  }
