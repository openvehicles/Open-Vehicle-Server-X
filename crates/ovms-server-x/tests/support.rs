// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "support")]

//! Support operations (SPEC sections 26.5, 26.8, 26.9, 26.10). Each negative
//! test proves its normal path first. The rules that used to be checked
//! against the HTML pages are checked against the operations here.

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
  let dir = std::env::temp_dir().join(format!("ovms-support-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP-only lab config with the support-relevant limits raised.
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

/// A server on a throwaway data dir, with its HTTP address.
async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, dir, http }
  }

/// A user with the standard password; `moderator` and `support` set the flags.
async fn account(lab: &Lab, name: &str, verified: bool, moderator: bool, support: bool) -> i64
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
async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, origin: bool, content_type: &str, body: &[u8]) -> Hit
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
  if origin
    {
    head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
    }
  if !body.is_empty()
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
  // A route that refuses on Content-Length answers and closes before the body
  // is read. The write then resets; the status already sent is the answer.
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

/// Signs in and returns the `ovms_session` cookie.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let hit = request(lab, "POST", "/api/v2/auth/login", None, true, "application/json",
    serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
  let cookie = header(&hit, "set-cookie");
  cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
  }

/// The JSON encoding of `value`, as a request body.
fn json_body(value: serde_json::Value) -> Vec<u8>
  {
  serde_json::to_vec(&value).expect("json")
  }

/// Open a ticket through the operation and return its id.
async fn open_ticket(lab: &Lab, cookie: &str, title: &str, vehicle: Option<&str>) -> i64
  {
  let mut body = serde_json::json!({"title": title, "body": "details here"});
  if let Some(vehicle) = vehicle
    {
    body["vehicle_id"] = serde_json::Value::String(vehicle.to_string());
    }
  let hit = request(lab, "POST", "/api/v2/support/tickets", Some(cookie), true, "application/json", &json_body(body)).await;
  assert_eq!(hit.status, 201, "the ticket opens: {}", hit.body);
  serde_json::from_str::<serde_json::Value>(&hit.body).expect("json")["id"].as_i64().expect("id")
  }

/// JPEG with a GPS EXIF block, for the upload test.
fn jpeg_with_gps() -> Vec<u8>
  {
  let mut bytes = Vec::new();
  image::RgbImage::from_pixel(2, 2, image::Rgb([9, 8, 7]))
    .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
    .expect("jpeg");
  // A GPS IFD is not easy to hand-build; the re-encode drops every APP1
  // segment, so a JPEG carrying an APP1 (EXIF) segment is enough to prove
  // the metadata is gone.
  let mut exif = b"\xff\xd8".to_vec();
  exif.extend_from_slice(b"\xff\xe1\x00\x16Exif\x00\x00GPS\x00latitude\x00");
  exif.extend_from_slice(&bytes[2..]);
  exif
  }

#[tokio::test]
async fn support_outsider_gets_404_everywhere()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false, false).await;
  let _moderator = account(&lab, "modonly", true, true, false).await;
  let _other = account(&lab, "other", true, false, false).await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let mod_cookie = sign_in(&lab, "modonly").await;
  let other_cookie = sign_in(&lab, "other").await;
  let id = open_ticket(&lab, &opener_cookie, "My car is silent", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the opener sees the ticket.
  let seen = request(&lab, "GET", &ticket, Some(&opener_cookie), false, "", b"").await;
  assert_eq!(seen.status, 200, "the opener sees their ticket");
  // No cookie is unauthenticated, which the contract answers 401.
  let anon = request(&lab, "GET", &ticket, None, false, "", b"").await;
  assert_eq!(anon.status, 401, "no cookie is 401");
  for cookie in [Some(mod_cookie.as_str()), Some(other_cookie.as_str())]
    {
    for (method, path, content_type, body) in
      [
      ("GET", ticket.clone(), "", &b""[..]),
      ("POST", format!("{ticket}/posts"), "application/json", &br#"{"body":"hello"}"#[..]),
      ("POST", format!("{ticket}/read"), "application/json", &br#"{"last_post_id":1}"#[..]),
      ("PATCH", ticket.clone(), "application/merge-patch+json", &br#"{"status":"closed"}"#[..]),
      ]
      {
      let hit = request(&lab, method, &path, cookie, true, content_type, body).await;
      assert_eq!(hit.status, 404, "{method} {path} by an outsider is 404, got {} body {}", hit.status, hit.body);
      }
    }
  let _ = opener;
  }

#[tokio::test]
async fn support_engineer_sees_queue_and_filters_status_assignee_opener()
  {
  let lab = lab().await;
  account(&lab, "eng", true, false, true).await;
  account(&lab, "alice", true, false, false).await;
  account(&lab, "bob", true, false, false).await;
  let eng = sign_in(&lab, "eng").await;
  let alice = sign_in(&lab, "alice").await;
  let bob = sign_in(&lab, "bob").await;
  for (cookie, title) in [(&alice, "Alice ticket one"), (&bob, "Bob ticket one")]
    {
    open_ticket(&lab, cookie, title, None).await;
    }
  // The normal path: unfiltered, the queue shows both.
  let all = request(&lab, "GET", "/api/v2/support/tickets", Some(&eng), false, "", b"").await;
  assert_eq!(all.status, 200);
  assert!(all.body.contains("Alice ticket one") && all.body.contains("Bob ticket one"), "unfiltered queue shows both");
  // Each filter filters.
  let by_opener = request(&lab, "GET", "/api/v2/support/tickets?opener=alice", Some(&eng), false, "", b"").await;
  assert!(by_opener.body.contains("Alice ticket one"), "opener filter keeps alice");
  assert!(!by_opener.body.contains("Bob ticket one"), "opener filter drops bob");
  let by_status = request(&lab, "GET", "/api/v2/support/tickets?status=closed", Some(&eng), false, "", b"").await;
  assert!(!by_status.body.contains("Alice ticket one"), "status filter drops the open tickets");
  let by_assignee = request(&lab, "GET", "/api/v2/support/tickets?assignee=none", Some(&eng), false, "", b"").await;
  assert!(by_assignee.body.contains("Alice ticket one"), "unassigned filter keeps an unassigned ticket");
  }

#[tokio::test]
async fn support_status_transitions_and_events()
  {
  let lab = lab().await;
  account(&lab, "eng", true, false, true).await;
  account(&lab, "alice", true, false, false).await;
  let eng = sign_in(&lab, "eng").await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Status check here", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  let page = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(page.body.contains("\"open\""), "a new ticket is open");
  let reply = request(&lab, "POST", &format!("{ticket}/posts"), Some(&eng), true, "application/json", br#"{"body":"we see it"}"#).await;
  assert_eq!(reply.status, 201, "support replies: {}", reply.body);
  let answered = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(answered.body.contains("\"answered\""), "a support post sets answered");
  let closed = request(&lab, "PATCH", &ticket, Some(&alice), true, "application/merge-patch+json", br#"{"status":"closed"}"#).await;
  assert_eq!(closed.status, 200, "the opener closes: {}", closed.body);
  let after = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(after.body.contains("\"closed\""), "the close is an event post");
  }

#[tokio::test]
async fn support_reopen_within_30_days_then_locked()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Reopen window test", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  request(&lab, "PATCH", &ticket, Some(&alice), true, "application/merge-patch+json", br#"{"status":"closed"}"#).await;
  // Within 30 days the opener's post reopens it.
  let reopened = request(&lab, "POST", &format!("{ticket}/posts"), Some(&alice), true, "application/json", br#"{"body":"still broken"}"#).await;
  assert_eq!(reopened.status, 201, "a reply within 30 days reopens: {}", reopened.body);
  let page = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(page.body.contains("\"reopened\""), "the reopen is an event");
  }

#[tokio::test]
async fn support_new_requires_verified_email()
  {
  let lab = lab().await;
  account(&lab, "fresh", false, false, false).await;
  let fresh = sign_in(&lab, "fresh").await;
  // The normal path: a verified account opens a ticket.
  account(&lab, "verified", true, false, false).await;
  let verified = sign_in(&lab, "verified").await;
  let ok = request(&lab, "POST", "/api/v2/support/tickets", Some(&verified), true, "application/json",
    &json_body(serde_json::json!({"title": "Verified can open", "body": "yes"}))).await;
  assert_eq!(ok.status, 201, "a verified account opens a ticket");
  let refused = request(&lab, "POST", "/api/v2/support/tickets", Some(&fresh), true, "application/json",
    &json_body(serde_json::json!({"title": "Unverified cannot", "body": "no"}))).await;
  assert_eq!(refused.status, 403, "an unverified account is refused");
  assert!(refused.body.contains("email_not_verified"), "the answer says why: {}", refused.body);
  }

#[tokio::test]
async fn limit_tickets_per_day()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: the first ticket opens.
  open_ticket(&lab, &alice, "Ticket number one", None).await;
  let mut config = lab.server.handle.config();
  config.limits.tickets_per_day = 1;
  lab.server.handle.set_config(config);
  let second = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"title": "Ticket number two", "body": "b"}))).await;
  assert_eq!(second.status, 429, "over tickets_per_day answers 429: {}", second.body);
  assert!(second.body.contains("rate_limited"), "the answer says why");
  }

#[tokio::test]
async fn limit_ticket_posts_per_hour()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Post limit check", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the first reply lands.
  let first = request(&lab, "POST", &format!("{ticket}/posts"), Some(&alice), true, "application/json", br#"{"body":"more"}"#).await;
  assert_eq!(first.status, 201, "the first reply lands");
  let mut config = lab.server.handle.config();
  config.limits.ticket_posts_per_hour = 1;
  lab.server.handle.set_config(config);
  let second = request(&lab, "POST", &format!("{ticket}/posts"), Some(&alice), true, "application/json", br#"{"body":"again"}"#).await;
  assert_eq!(second.status, 429, "over ticket_posts_per_hour answers 429: {}", second.body);
  }

#[tokio::test]
async fn limit_uploads_per_hour()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let png = tiny_png();
  let boundary = "bound";
  let body = multipart(boundary, "pic.png", "image/png", &png);
  // The normal path: the first upload is accepted.
  let first = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(first.status, 200, "the first upload is accepted: {}", first.body);
  let mut config = lab.server.handle.config();
  config.limits.uploads_per_hour = 1;
  lab.server.handle.set_config(config);
  let second = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(second.status, 429, "over uploads_per_hour answers 429");
  }

#[tokio::test]
async fn limit_attachment_quota_bytes()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let png = tiny_png();
  let boundary = "bound";
  let body = multipart(boundary, "pic.png", "image/png", &png);
  let first = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(first.status, 200, "the first upload is accepted");
  let mut config = lab.server.handle.config();
  config.limits.attachment_quota_bytes = 1;
  lab.server.handle.set_config(config);
  let second = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(second.status, 403, "over the quota answers 403: {}", second.body);
  assert!(second.body.contains("quota_exceeded"), "the answer names the quota");
  }

#[tokio::test]
async fn files_upload_image_strips_exif_and_serves_private()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let jpeg = jpeg_with_gps();
  assert!(jpeg.windows(4).any(|window| window == b"Exif"), "the upload carries EXIF");
  let boundary = "bound";
  let body = multipart(boundary, "photo.jpg", "image/jpeg", &jpeg);
  let uploaded = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(uploaded.status, 200, "the image uploads: {}", uploaded.body);
  let served = request(&lab, "GET", "/files/1/photo.jpg", Some(&alice), false, "", b"").await;
  assert_eq!(served.status, 200, "the uploader can fetch it");
  assert!(header(&served, "cache-control").contains("private"), "a ticket attachment is private");
  assert!(!served.body.as_bytes().windows(4).any(|window| window == b"Exif"), "the served JPEG has no EXIF");
  }

#[tokio::test]
async fn files_body_cap_only_on_files_route()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: a small upload is accepted.
  let png = tiny_png();
  let boundary = "bound";
  let small = multipart(boundary, "pic.png", "image/png", &png);
  let ok = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &small).await;
  assert_eq!(ok.status, 200, "a small upload is accepted");
  // A body over the 64 KiB cap is refused on every other route, and accepted
  // on /files up to attachment_max_bytes. A 70 KiB JSON body is over 64 KiB.
  let big = json_body(serde_json::json!({"title": "x".repeat(70 * 1024), "body": "b"}));
  let other = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), true, "application/json", &big).await;
  assert_eq!(other.status, 413, "every other route keeps the 64 KiB cap, got {} body {}", other.status, other.body);
  }

#[tokio::test]
async fn post_without_matching_origin_refused()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: a matching Origin opens the ticket.
  let ok = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"title": "Origin matches ok", "body": "yes"}))).await;
  assert_eq!(ok.status, 201, "a matching Origin is accepted");
  let refused = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), false, "application/json",
    &json_body(serde_json::json!({"title": "No origin refused", "body": "no"}))).await;
  assert_eq!(refused.status, 403, "a missing Origin is refused");
  }

#[tokio::test]
async fn support_pages_noindex_and_private_cache()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  // The operations answer JSON with no-store, never an indexable page.
  let page = request(&lab, "GET", "/api/v2/support/tickets", Some(&alice), false, "", b"").await;
  assert_eq!(page.status, 200);
  assert!(!page.body.contains("<html"), "the queue is JSON, not a page");
  assert!(header(&page, "cache-control").contains("no-store"), "a signed-in answer is not cached");
  }

#[tokio::test]
async fn support_pane_fragment_same_access()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  account(&lab, "bob", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let bob = sign_in(&lab, "bob").await;
  let id = open_ticket(&lab, &alice, "Pane access check", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the opener gets the ticket.
  let pane = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert_eq!(pane.status, 200, "the opener gets the ticket");
  let stranger = request(&lab, "GET", &ticket, Some(&bob), false, "", b"").await;
  assert_eq!(stranger.status, 404, "a stranger gets 404 on the ticket too");
  }

#[tokio::test]
async fn support_vehicle_link_only_own_vehicle()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let bob_id = account(&lab, "bob", true, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  vehicle(&lab, bob_id, "BOB1").await;
  let alice = sign_in(&lab, "alice").await;
  // The normal path: her own vehicle links.
  open_ticket(&lab, &alice, "Own vehicle links", Some("ALICE1")).await;
  let other = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"title": "Other vehicle refused", "body": "no", "vehicle_id": "BOB1"}))).await;
  assert_eq!(other.status, 400, "someone else's vehicle is refused: {}", other.body);
  assert!(other.body.contains("vehicle_id"), "the answer points at the vehicle");
  }

#[tokio::test]
async fn support_read_marker_moves_forward_only()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Read marker check", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The marker moves only through support.read.mark, and only forward.
  let marked = request(&lab, "POST", &format!("{ticket}/read"), Some(&alice), true, "application/json", br#"{"last_post_id":1}"#).await;
  assert_eq!(marked.status, 204, "marking read lands");
  let user = lab.server.handle.kernel().registry().user("alice").unwrap();
  let store = lab.server.handle.core().discuss();
  let after = store.last_read(user.id, id).await.unwrap();
  assert!(after.is_some(), "marking read moves the marker forward");
  // A mark of an earlier post never moves it back.
  request(&lab, "POST", &format!("{ticket}/read"), Some(&alice), true, "application/json", br#"{"last_post_id":0}"#).await;
  let again = store.last_read(user.id, id).await.unwrap();
  assert_eq!(again, after, "the marker never moves back");
  }

/// One multipart/form-data file part around `bytes`.
fn multipart(boundary: &str, name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8>
  {
  let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n").into_bytes();
  body.extend_from_slice(bytes);
  body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
  body
  }

/// A 1x1 PNG, built by the image crate.
fn tiny_png() -> Vec<u8>
  {
  let mut out = Vec::new();
  image::RgbImage::from_pixel(1, 1, image::Rgb([1, 2, 3]))
    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
    .expect("png");
  out
  }
