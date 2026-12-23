// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "support")]

//! Stage 5 round a10 (SPEC sections 26.5, 26.6, 8.4): assignment, the
//! auto-close sweep, grants made from a ticket, request access, ticket
//! activity, and ticket mail through the running server. Each negative
//! assertion proves its normal path first. The rules that used to be checked
//! against the HTML pages are checked against the operations here.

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
  NewSettings,
  NewUser,
  NewVehicle,
  };

const PASSWORD: &str = "support-pass-1";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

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
  let dir = std::env::temp_dir().join(format!("ovms-support-a10-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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

/// A user with the standard password; `admin` and `support` set the flags.
async fn account(lab: &Lab, name: &str, verified: bool, admin: bool, support: bool) -> i64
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
  if support
    {
    lab.server.handle.kernel().registry().set_user_flags(user.id, false, true).await.expect("flags");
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
    head.push_str(&format!("Cookie: ovms_session={cookie}\r\n"));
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
  stream.write_all(body).await.expect("body");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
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

/// Open a ticket through the operation and answer its id. `vehicle` links
/// one of the caller's own vehicles.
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

/// A grant expires 24 hours from now, inside the allowed window.
fn grant_expires() -> String
  {
  stamp(unix_ms() + 24 * 60 * 60 * 1000)
  }

/// Milliseconds since the epoch as the RFC 3339 stamp the grant operation
/// takes, without pulling in a time crate.
fn stamp(ms: i64) -> String
  {
  let seconds = ms / 1000;
  let days = seconds.div_euclid(86_400);
  let time = seconds.rem_euclid(86_400);
  let (year, month, day) = civil(days);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
  }

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64)
  {
  let shifted = days + 719_468;
  let era = shifted.div_euclid(146_097);
  let day_of_era = shifted.rem_euclid(146_097);
  let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
  let year = year_of_era + era * 400;
  let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
  let month_part = (5 * day_of_year + 2) / 153;
  let day = day_of_year - (153 * month_part + 2) / 5 + 1;
  let month = month_part + if month_part < 10 { 3 } else { -9 };
  (year + i64::from(month <= 2), month, day)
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

/// SPEC section 26.5: a support engineer takes a ticket and assigns it to
/// another support engineer. Reassigning revokes the grants made from the
/// ticket.
#[tokio::test]
async fn ticket_assign_and_reassign_revokes_ticket_grants()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let _eng_id = account(&lab, "eng", true, false, true).await;
  let _other_id = account(&lab, "other", true, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let other = sign_in(&lab, "other").await;
  let id = open_ticket(&lab, &alice, "Assign me please", Some("ALICE1")).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the engineer takes the ticket.
  let page = request(&lab, "GET", &ticket, Some(&eng), false, "", b"").await;
  assert_eq!(page.status, 200, "an unassigned ticket is visible to every support engineer");
  let taken = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"eng"}"#).await;
  assert_eq!(taken.status, 200, "the engineer takes the ticket: {}", taken.body);
  let assigned = request(&lab, "GET", &ticket, Some(&eng), false, "", b"").await;
  assert!(assigned.body.contains("\"assigned\""), "assignment is an event post");
  // The opener grants the assignee access, so there is a grant to revoke.
  let granted = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": id}))).await;
  assert_eq!(granted.status, 201, "the opener grants the assignee access: {}", granted.body);
  let core = lab.server.handle.core();
  let before = core.grants_for_ticket(id).await.expect("grants");
  assert_eq!(before.len(), 1, "the ticket has one grant");
  assert!(before[0].revoked_at.is_none(), "the grant is active");
  // Reassigning revokes it.
  let reassigned = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"other"}"#).await;
  assert_eq!(reassigned.status, 200, "the ticket is reassigned: {}", reassigned.body);
  let after = core.grants_for_ticket(id).await.expect("grants");
  assert!(after.iter().all(|grant| grant.revoked_at.is_some()), "reassigning revokes the ticket's grants");
  let _ = other;
  }

/// SPEC section 26.5: closing a ticket revokes the grants made from it.
#[tokio::test]
async fn ticket_close_revokes_ticket_grants()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let _eng_id = account(&lab, "eng", true, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Close revokes grants", Some("ALICE1")).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  let assigned = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"eng"}"#).await;
  assert_eq!(assigned.status, 200, "the ticket is assigned");
  let granted = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": id}))).await;
  assert_eq!(granted.status, 201, "the grant is made: {}", granted.body);
  let core = lab.server.handle.core();
  assert_eq!(core.grants_for_ticket(id).await.expect("grants").len(), 1, "the normal path: one grant");
  let closed = request(&lab, "PATCH", &ticket, Some(&alice), true, "application/merge-patch+json", br#"{"status":"closed"}"#).await;
  assert_eq!(closed.status, 200, "the opener closes the ticket");
  let grants = core.grants_for_ticket(id).await.expect("grants");
  assert!(grants.iter().all(|grant| grant.revoked_at.is_some()), "closing revokes the ticket's grants");
  }

/// SPEC section 26.5: the sweep closes an `answered` ticket whose
/// `status_at` is older than `auto_close_days`, with one mail to the opener.
#[tokio::test]
async fn ticket_auto_close_after_days_one_mail()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  account(&lab, "eng", true, false, true).await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Auto close check", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: support answers, so the ticket is `answered`.
  let reply = request(&lab, "POST", &format!("{ticket}/posts"), Some(&eng), true, "application/json", br#"{"body":"we see it"}"#).await;
  assert_eq!(reply.status, 201, "support answers");
  let page = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(page.body.contains("\"answered\""), "the ticket is answered");
  // Age the answer past the default 14 days, and pin the sweep's clock.
  let discuss = lab.server.handle.core().discuss();
  let aged = unix_ms() - 20 * DAY_MS;
  discuss.set_status(id, Some(ovms_store::TicketStatus::Answered), aged).await.expect("age");
  ovms_server_x::pin_clock(unix_ms() + DAY_MS);
  // The sweep's pass, the same function the hourly task calls at startup.
  lab.server.handle.auto_close_pass(unix_ms() + DAY_MS).await;
  let thread = discuss.thread(id).await.expect("thread").expect("row");
  assert_eq!(thread.status, Some(ovms_store::TicketStatus::Closed), "the sweep closes the aged ticket");
  let sent = mails(&lab).await;
  let to_opener = sent.iter().filter(|mail| mail.contains("alice@example.test")).count();
  assert_eq!(to_opener, 1, "one mail to the opener, got {to_opener} of {}", sent.len());
  ovms_server_x::pin_clock(0);
  }

/// SPEC section 26.5: a grant made from a ticket carries `ticket_id`. A
/// stranger's grant is 404; a duration outside the window is refused.
#[tokio::test]
async fn ticket_grant_panel_creates_grant_with_ticket_id()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  account(&lab, "eng", true, false, true).await;
  account(&lab, "stranger", true, false, false).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let stranger = sign_in(&lab, "stranger").await;
  let id = open_ticket(&lab, &alice, "Grant panel check", Some("ALICE1")).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  let assigned = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"eng"}"#).await;
  assert_eq!(assigned.status, 200, "the ticket is assigned");
  // The normal path: the opener grants the assignee access from the ticket.
  let week = stamp(unix_ms() + 7 * 24 * 60 * 60 * 1000);
  let granted = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read,command", "expires_at": week, "ticket_id": id}))).await;
  assert_eq!(granted.status, 201, "the grant is created: {}", granted.body);
  let grants = lab.server.handle.core().grants_for_ticket(id).await.expect("grants");
  assert_eq!(grants.len(), 1, "one grant");
  assert_eq!(grants[0].ticket_id, Some(id), "the grant carries the ticket id");
  assert_eq!(grants[0].perms, "read,command");
  // A stranger cannot tell the ticket exists: the grant names it.
  let hidden = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&stranger), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": id}))).await;
  assert_eq!(hidden.status, 404, "a stranger's grant is 404");
  // A duration outside the window is refused, and no grant is made.
  let far = stamp(unix_ms() + 400_i64 * 24 * 60 * 60 * 1000);
  let refused = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": far, "ticket_id": id}))).await;
  assert_eq!(refused.status, 400, "a duration outside the window is refused: {}", refused.body);
  assert_eq!(lab.server.handle.core().grants_for_ticket(id).await.expect("grants").len(), 1, "the refused duration made no grant");
  }

/// SPEC section 26.5: a grant needs a linked vehicle and an assignee. Without
/// either, the grant operation refuses and nothing is granted.
#[tokio::test]
async fn ticket_grant_panel_hidden_without_vehicle_or_assignee()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  account(&lab, "eng", true, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  // No vehicle: the grant names a ticket that is not linked to one.
  let bare = open_ticket(&lab, &alice, "No vehicle no panel", None).await;
  let refused = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": bare}))).await;
  assert_eq!(refused.status, 400, "a ticket with no linked vehicle cannot back a grant: {}", refused.body);
  assert!(lab.server.handle.core().grants_for_ticket(bare).await.expect("grants").is_empty(), "nothing was granted");
  // A vehicle but no assignee: the grantee is not the assignee.
  let linked = open_ticket(&lab, &alice, "Vehicle but unassigned", Some("ALICE1")).await;
  let refused = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": linked}))).await;
  assert_eq!(refused.status, 400, "a ticket with no assignee cannot back a grant: {}", refused.body);
  assert!(lab.server.handle.core().grants_for_ticket(linked).await.expect("grants").is_empty(), "nothing was granted");
  }

/// SPEC section 26.5: "Request access" adds an event post and mails the
/// opener. It grants nothing.
#[tokio::test]
async fn ticket_request_access_event_and_mail()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let _eng_id = account(&lab, "eng", true, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Request access check", Some("ALICE1")).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  let assigned = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"eng"}"#).await;
  assert_eq!(assigned.status, 200, "the ticket is assigned");
  // The normal path: the assignee may request access, and the request lands.
  let page = request(&lab, "GET", &ticket, Some(&eng), false, "", b"").await;
  assert_eq!(page.status, 200);
  assert!(serde_json::from_str::<serde_json::Value>(&page.body).expect("json")["can"]["request_access"].as_bool().unwrap_or(false), "the assignee may request access");
  let before = mails(&lab).await.len();
  let asked = request(&lab, "POST", &format!("{ticket}/request-access"), Some(&eng), true, "application/json", b"").await;
  assert_eq!(asked.status, 200, "the request lands: {}", asked.body);
  let after = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert!(after.body.contains("request_access"), "the request is an event post");
  let sent = mails(&lab).await;
  assert!(sent.len() > before, "the opener is mailed");
  assert!(sent.iter().any(|mail| mail.contains("alice@example.test")), "the mail goes to the opener");
  assert!(lab.server.handle.core().grants_for_ticket(id).await.expect("grants").is_empty(), "the request grants nothing");
  }

/// SPEC section 26.5: the ticket page shows the grantee's access-log rows
/// in time order with the posts.
#[tokio::test]
async fn ticket_activity_shows_grantee_views_in_order()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let eng_id = account(&lab, "eng", true, false, true).await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  let eng = sign_in(&lab, "eng").await;
  let id = open_ticket(&lab, &alice, "Activity order check", Some("ALICE1")).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  let assigned = request(&lab, "PATCH", &ticket, Some(&eng), true, "application/merge-patch+json", br#"{"assignee":"eng"}"#).await;
  assert_eq!(assigned.status, 200, "the ticket is assigned");
  let granted = request(&lab, "POST", "/api/v2/vehicles/ALICE1/grants", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"grantee": "eng", "perms": "read", "expires_at": grant_expires(), "ticket_id": id}))).await;
  assert_eq!(granted.status, 201, "the grant is made: {}", granted.body);
  let grants = lab.server.handle.core().grants_for_ticket(id).await.expect("grants");
  let grant_id = grants[0].id.clone();
  // Two views by the grantee, in time order, plus one row of another grant
  // that must not appear.
  let core = lab.server.handle.core();
  let now = unix_ms();
  for (offset, detail) in [(1_000, "first view"), (2_000, "second view")]
    {
    core.insert_access(&AccessLogRow
      {
      id: 0,
      vehicle_key: "ALICE1".to_string(),
      actor_id: Some(eng_id),
      actor_name: "eng".to_string(),
      actor_kind: "grant".to_string(),
      grant_id: Some(grant_id.clone()),
      kind: "view".to_string(),
      started_at: now + offset,
      last_at: now + offset,
      detail: detail.to_string(),
      command_id: None,
      }).await.expect("access");
    }
  core.insert_access(&AccessLogRow
    {
    id: 0,
    vehicle_key: "ALICE1".to_string(),
    actor_id: Some(alice_id),
    actor_name: "alice".to_string(),
    actor_kind: "admin".to_string(),
    grant_id: Some("not-this-ticket".to_string()),
    kind: "view".to_string(),
    started_at: now,
    last_at: now,
    detail: "someone else".to_string(),
    command_id: None,
    }).await.expect("other");
  let page = request(&lab, "GET", &ticket, Some(&alice), false, "", b"").await;
  assert_eq!(page.status, 200);
  let activity = serde_json::from_str::<serde_json::Value>(&page.body).expect("json");
  let details: Vec<&str> = activity["activity"].as_array().expect("activity").iter().filter_map(|row| row["detail"].as_str()).collect();
  assert!(details.contains(&"first view") && details.contains(&"second view"), "the grantee's views are shown: {details:?}");
  assert!(!details.contains(&"someone else"), "another grant's rows are not shown");
  let earlier = details.iter().position(|detail| *detail == "first view").expect("first");
  let later = details.iter().position(|detail| *detail == "second view").expect("second");
  assert!(earlier < later, "the views are in time order");
  }

/// SPEC section 26.6: ticket mail is wired through the server. The opener's
/// post on an unassigned ticket mails the queue followers.
#[tokio::test]
async fn ticket_mail_wired_opener_and_queue()
  {
  let lab = lab().await;
  account(&lab, "alice", true, false, false).await;
  let eng_id = account(&lab, "eng", true, false, true).await;
  let alice = sign_in(&lab, "alice").await;
  // The engineer follows the queue and wants its mail.
  let discuss = lab.server.handle.core().discuss();
  discuss.follow_queue(eng_id, unix_ms()).await.expect("follow");
  discuss.set_settings(eng_id, &NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("settings");
  let id = open_ticket(&lab, &alice, "Mail the queue", None).await;
  let ticket = format!("/api/v2/support/tickets/{id}");
  // The normal path: the opener's reply on an unassigned ticket mails the
  // queue.
  let reply = request(&lab, "POST", &format!("{ticket}/posts"), Some(&alice), true, "application/json", br#"{"body":"any news"}"#).await;
  assert_eq!(reply.status, 201, "the reply lands");
  let sent = mails(&lab).await;
  assert!(sent.iter().any(|mail| mail.contains("eng@example.test")), "the queue follower is mailed: {sent:?}");
  // Ticket mail is not followable, so it carries no unsubscribe headers
  // (review spec5 P2-17). The forum path is the one that does.
  assert!(sent.iter().all(|mail| !mail.contains("List-Unsubscribe")), "ticket mail carries no List-Unsubscribe");
  }

/// SPEC section 26.6: one-click unsubscribe. The POST (RFC 8058) unfollows
/// without a sign-in; the GET answers a confirm page.
#[tokio::test]
async fn unsubscribe_one_click_post_and_get_confirm()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Unsubscribe check", None).await;
  let discuss = lab.server.handle.core().discuss();
  discuss.follow_thread(alice_id, id, unix_ms()).await.expect("follow");
  assert_eq!(discuss.thread_followers(id).await.expect("followers"), vec![alice_id], "the normal path: she follows");
  let key = ovms_discuss::unsubscribe::derive_key(&ovms_auth::ensure_key(&lab.server.handle.config().data_key_path()).expect("key"));
  let token = ovms_discuss::unsubscribe::sign(&key, alice_id, id, unix_ms() + 7 * DAY_MS);
  // The GET is the confirm page, and does not unfollow.
  let page = request(&lab, "GET", &format!("/discuss/unsubscribe?t={token}"), None, false, "", b"").await;
  assert_eq!(page.status, 200, "the confirm page answers");
  assert!(page.body.contains("Unsubscribe"), "the page offers the confirm button");
  assert_eq!(discuss.thread_followers(id).await.expect("followers").len(), 1, "the GET unfollows nothing");
  // The POST unfollows, with no sign-in.
  let posted = request(&lab, "POST", "/discuss/unsubscribe", None, true, "application/x-www-form-urlencoded", format!("t={token}").as_bytes()).await;
  assert_eq!(posted.status, 200, "the one-click POST answers: {}", posted.body);
  assert!(discuss.thread_followers(id).await.expect("followers").is_empty(), "the POST unfollows");
  }

/// SPEC section 26.6, §31 N5 (FOL-2): a mail client's RFC 8058 one-click
/// POST carries the token in the query string and only
/// `List-Unsubscribe=One-Click` in the body. The server reads the token
/// from the query when the body has none.
#[tokio::test]
async fn one_click_unsubscribe_token_in_query()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  let id = open_ticket(&lab, &alice, "Unsubscribe from the query", None).await;
  let discuss = lab.server.handle.core().discuss();
  let key = ovms_discuss::unsubscribe::derive_key(&ovms_auth::ensure_key(&lab.server.handle.config().data_key_path()).expect("key"));
  let token = ovms_discuss::unsubscribe::sign(&key, alice_id, id, unix_ms() + 7 * DAY_MS);
  // The normal path first: the button's POST carries the token in the
  // body and unfollows.
  discuss.follow_thread(alice_id, id, unix_ms()).await.expect("follow");
  let by_body = request(&lab, "POST", "/discuss/unsubscribe", None, true, "application/x-www-form-urlencoded", format!("t={token}").as_bytes()).await;
  assert_eq!(by_body.status, 200, "the body-token POST answers: {}", by_body.body);
  assert!(discuss.thread_followers(id).await.expect("followers").is_empty(), "the body-token POST unfollows");
  // The mail client's POST: the token in the query, the RFC body, no
  // sign-in — and the unfollow happens.
  discuss.follow_thread(alice_id, id, unix_ms()).await.expect("follow again");
  let by_query = request(&lab, "POST", &format!("/discuss/unsubscribe?t={token}"), None, false, "application/x-www-form-urlencoded", b"List-Unsubscribe=One-Click").await;
  assert_eq!(by_query.status, 200, "the query-token POST answers: {}", by_query.body);
  assert!(discuss.thread_followers(id).await.expect("followers").is_empty(), "the query-token POST unfollows");
  // A POST with neither token in the body nor in the query stays 404.
  let no_token = request(&lab, "POST", "/discuss/unsubscribe", None, false, "application/x-www-form-urlencoded", b"List-Unsubscribe=One-Click").await;
  assert_eq!(no_token.status, 404, "no token anywhere is refused: {}", no_token.body);
  }

/// SPEC section 26.8: `/files` reads its body only after Origin and sign-in,
/// and then at most `attachment_max_bytes` plus the multipart framing. A
/// file over the generic 64 KiB cap is accepted there; an anonymous upload
/// is refused unread; an oversized one is refused.
#[tokio::test]
async fn files_upload_cap_and_anonymous_refused()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "cap").await;
  let boundary = "bound";
  // The normal path: a 100 KiB log file (over the generic cap) is accepted.
  let log = vec![b'x'; 100 * 1024];
  let body = multipart(boundary, "big.log", "text/plain", &log);
  let ok = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &body).await;
  assert_eq!(ok.status, 200, "a 100 KiB upload is accepted on /files: {}", ok.body);
  // Anonymous: refused before the body is read. The client is still writing,
  // so the close comes back as a reset; the status line is what matters.
  let anonymous = raw_status(&lab, format!(
    "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\nxxxx",
    body.len(), port = lab.http.port()).as_bytes()).await;
  assert_eq!(anonymous, 401, "an anonymous upload is refused");
  // Over the cap with a declared length: refused before the body is read.
  let declared = raw_status(&lab, format!(
    "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={alice}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\nxxxx",
    11 * 1024 * 1024, port = lab.http.port()).as_bytes()).await;
  assert_eq!(declared, 413, "a declared length over the cap is refused before the body is read");
  // Over the cap with no declared length: chunked, more than the cap.
  let mut chunked_head = format!(
    "POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={alice}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nB00000\r\n",
    port = lab.http.port()).into_bytes();
  chunked_head.extend(std::iter::repeat_n(b'x', 0xB0_0000));
  let chunked = raw_status(&lab, &chunked_head).await;
  assert_eq!(chunked, 413, "a chunked body over the cap is refused");
  }

/// SPEC section 26.8: an attachment uploaded through `files.create` and named
/// in `support.tickets.create` becomes an attachment of the first post.
#[tokio::test]
async fn support_new_without_js_attaches_files()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice", true, false, false).await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "nojs").await;
  let boundary = "bound";
  let uploaded = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "module.log", "text/plain", b"line one\nline two\n")).await;
  assert_eq!(uploaded.status, 200, "the upload lands: {}", uploaded.body);
  let attachment = serde_json::from_str::<serde_json::Value>(&uploaded.body).expect("json")["id"].as_i64().expect("id");
  let opened = request(&lab, "POST", "/api/v2/support/tickets", Some(&alice), true, "application/json",
    &json_body(serde_json::json!({"title": "No JS ticket", "body": "The log is attached.", "attachments": [attachment]}))).await;
  assert_eq!(opened.status, 201, "the ticket opens: {}", opened.body);
  let id = serde_json::from_str::<serde_json::Value>(&opened.body).expect("json")["id"].as_i64().expect("id");
  let page = request(&lab, "GET", &format!("/api/v2/support/tickets/{id}"), Some(&alice), false, "", b"").await;
  assert_eq!(page.status, 200);
  assert!(page.body.contains("module.log"), "the first post names the attachment: {}", page.body);
  }

/// One multipart/form-data file part around `bytes`.
fn multipart(boundary: &str, name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8>
  {
  let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n").into_bytes();
  body.extend_from_slice(bytes);
  body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
  body
  }

/// One raw request, read only until the status line. The oversized steps use
/// this: the server answers 413 and closes while the client is still writing.
async fn raw_status(lab: &Lab, bytes: &[u8]) -> u16
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  let _ = stream.write_all(bytes).await;
  let mut raw = [0u8; 64];
  let read = stream.read(&mut raw).await.unwrap_or(0);
  let text = String::from_utf8_lossy(&raw[..read]);
  text.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0)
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
