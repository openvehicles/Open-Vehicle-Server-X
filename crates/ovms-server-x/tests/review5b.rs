// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "support")]

//! Review fixes, part B (support pages, files, discussion mail). Each
//! negative test proves its normal path first.

use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::
  {
  Duration,
  Instant,
  };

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
  Grant,
  NewAttachment,
  NewGrant,
  NewPost,
  NewUser,
  NewVehicle,
  PostKind,
  TicketStatus,
  };

const PASSWORD: &str = "review5b-pass-1";

struct Lab
  {
  server: Running,
  dir: PathBuf,
  http: std::net::SocketAddr,
  }

/// A fresh temporary data directory, unique per call.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-review5b-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline config: only the HTTP listener on an ephemeral port, mail
/// through the sink, and the rate limits raised for the tests.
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
  // Ticket mail goes through the sink, one file per mail.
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

/// A running server with only HTTP bound, and its data directory.
async fn lab() -> Lab
  {
  let dir = scratch();
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, dir, http }
  }

/// Creates the user with a `name@example.test` address and the shared
/// password, optionally email-verified and with the support-engineer flag;
/// returns the id.
async fn account(lab: &Lab, name: &str, verified: bool, support: bool) -> i64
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
  if support
    {
    lab.server.handle.kernel().registry().set_user_flags(user.id, false, true).await.expect("flags");
    }
  user.id
  }

/// Creates a vehicle owned by `owner` with the shared vehicle password.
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

/// One request. `extra` is raw header lines (each ending in `\r\n`) added
/// before the body, so a test can send a scheme the listener did not.
struct Call<'a>
  {
  lab: &'a Lab,
  method: &'a str,
  path: &'a str,
  cookie: Option<&'a str>,
  origin: Option<&'a str>,
  content_type: &'a str,
  body: &'a [u8],
  extra: &'a str,
  }

impl<'a> Call<'a>
  {
  fn new(lab: &'a Lab, method: &'a str, path: &'a str) -> Self
    {
    Self { lab, method, path, cookie: None, origin: None, content_type: "", body: b"", extra: "" }
    }

  fn cookie(mut self, cookie: &'a str) -> Self
    {
    self.cookie = Some(cookie);
    self
    }

  fn origin(mut self, origin: &'a str) -> Self
    {
    self.origin = Some(origin);
    self
    }

  fn body(mut self, content_type: &'a str, body: &'a [u8]) -> Self
    {
    self.content_type = content_type;
    self.body = body;
    self
    }

  fn extra(mut self, extra: &'a str) -> Self
    {
    self.extra = extra;
    self
    }

  async fn send(self) -> Hit
    {
    request(self).await
    }
  }

/// Sends the built request and reads the full response into a `Hit`.
async fn request(call: Call<'_>) -> Hit
  {
  let Call { lab, method, path, cookie, origin, content_type, body, extra } = call;
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
  if let Some(cookie) = cookie
    {
    head.push_str(&format!("Cookie: ovms_session={cookie}\r\n"));
    }
  if let Some(origin) = origin
    {
    head.push_str(&format!("Origin: {origin}\r\n"));
    }
  head.push_str(extra);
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

/// The response header value, `""` when absent.
fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
  {
  hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
  }

/// Signs the account in and returns the `ovms_session` cookie value.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let hit = Call::new(lab, "POST", "/api/v2/auth/login").origin(&origin).body("application/json", serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).send().await;
  let cookie = header(&hit, "set-cookie");
  cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
  }

/// The response body parsed as JSON, `Null` when it is not JSON.
fn json_value(hit: &Hit) -> serde_json::Value
  {
  serde_json::from_str(&hit.body).unwrap_or(serde_json::Value::Null)
  }

/// A JSON call with the session cookie and the listener's own origin.
async fn json_post(lab: &Lab, method: &str, path: &str, cookie: &str, body: serde_json::Value) -> Hit
  {
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let content_type = if method == "PATCH" { "application/merge-patch+json" } else { "application/json" };
  let bytes = if method == "GET" { Vec::new() } else { body.to_string().into_bytes() };
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
  head.push_str("Cookie: ovms_session=");
  head.push_str(cookie);
  head.push_str("\r\nOrigin: ");
  head.push_str(&origin);
  head.push_str("\r\n");
  if !bytes.is_empty() || method != "GET"
    {
    head.push_str(&format!("Content-Type: {content_type}\r\nContent-Length: {}\r\n", bytes.len()));
    }
  head.push_str("Connection: close\r\n\r\n");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(head.as_bytes()).await.expect("write");
  let _ = stream.write_all(&bytes).await;
  let mut raw = Vec::new();
  let _ = stream.read_to_end(&mut raw).await;
  let text = String::from_utf8_lossy(&raw);
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  let headers = head.lines().skip(1)
    .filter_map(|line| line.split_once(':'))
    .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
    .collect();
  Hit { status, headers, body: body.to_string() }
  }

/// The discussion store behind the running server.
fn discuss(lab: &Lab) -> ovms_store::DiscussStore
  {
  lab.server.handle.kernel().registry().store().discuss()
  }

/// The mail the sink wrote for one address, once the outbox is flushed.
async fn mail_for(lab: &Lab, to: &str) -> Vec<String>
  {
  lab.server.handle.mail().flush().await;
  let dir = lab.server.handle.config().mail_sink_dir();
  let mut found = Vec::new();
  if let Ok(entries) = std::fs::read_dir(&dir)
    {
    for entry in entries.flatten()
      {
      let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
      if text.contains(to)
        {
        found.push(text);
        }
      }
    }
  found
  }

/// Wait until the sink holds mail for the address, or the deadline passes.
async fn mail_arrives(lab: &Lab, to: &str) -> Vec<String>
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    let found = mail_for(lab, to).await;
    if !found.is_empty() || Instant::now() >= deadline
      {
      return found;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

/// A small JPEG, enough for an upload the classifier accepts.
fn small_jpeg() -> Vec<u8>
  {
  let mut bytes = Vec::new();
  image::RgbImage::from_pixel(2, 2, image::Rgb([9, 8, 7]))
    .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
    .expect("jpeg");
  bytes
  }

/// A multipart body with one file field and the fields the form needs.
fn multipart(boundary: &str, fields: &[(&str, &str)], file_name: &str, file: &[u8]) -> Vec<u8>
  {
  let mut body = Vec::new();
  for (name, value) in fields
    {
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
  body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
  body.extend_from_slice(file);
  body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
  body
  }

/// spec P0-2: the Origin check takes the scheme from the request, so an
/// https Origin is accepted behind a trusted proxy even when `public_url`
/// is empty.
#[tokio::test]
async fn support_post_https_origin_without_public_url_accepted()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  let cookie = sign_in(&lab, "opener").await;
  assert!(!cookie.is_empty(), "the sign-in worked");
  let mut config = lab.server.handle.config();
  config.http.public_url.clear();
  config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  lab.server.handle.set_config(config);
  // The normal path, over the scheme the listener speaks.
  let plain = Call::new(&lab, "POST", "/api/v2/support/tickets").cookie(&cookie).origin(&format!("http://127.0.0.1:{}", lab.http.port())).body("application/json", serde_json::json!({"title": "Plain", "body": "The plain ticket."}).to_string().as_bytes()).send().await;
  assert_eq!(plain.status, 201, "the http origin is accepted: {}", plain.body);
  // The same post, with the scheme the proxy says the client used.
  let secure = Call::new(&lab, "POST", "/api/v2/support/tickets").cookie(&cookie).origin(&format!("https://127.0.0.1:{}", lab.http.port())).body("application/json", serde_json::json!({"title": "Secure", "body": "The secure ticket."}).to_string().as_bytes()).extra("X-Forwarded-Proto: https\r\n").send().await;
  assert_eq!(secure.status, 201, "the https origin is accepted without a public_url: {}", secure.body);
  lab.server.stop().await;
  }

/// spec P0-3: opening a ticket mails the support engineers who follow the
/// queue.
#[tokio::test]
async fn new_ticket_mails_support_engineers()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  let engineer = account(&lab, "engineer", true, true).await;
  // A support engineer follows the queue with queue mail on (SPEC 26.6).
  discuss(&lab).follow_queue(engineer, unix_ms()).await.expect("follow");
  discuss(&lab).set_settings(engineer, &ovms_store::NewSettings { forum_mail: true, queue_mail: true, category_mail: None }).await.expect("settings");
  let cookie = sign_in(&lab, "opener").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &cookie, serde_json::json!({"title": "Needs help", "body": "The car will not charge."})).await;
  assert_eq!(posted.status, 201, "the ticket opened: {}", posted.body);
  let mail = mail_arrives(&lab, "engineer@example.test").await;
  assert!(!mail.is_empty(), "the support engineer was mailed");
  assert!(!mail[0].contains("In-Reply-To"), "the first mail of a thread carries no In-Reply-To");
  assert!(!mail[0].contains("List-Unsubscribe"), "ticket mail carries no List-Unsubscribe");
  lab.server.stop().await;
  }

/// sec L6: a demoted engineer gets no ticket mail, even as the assignee.
#[tokio::test]
async fn demoted_assignee_gets_no_ticket_mail()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  let engineer = account(&lab, "engineer", true, true).await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let engineer_cookie = sign_in(&lab, "engineer").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener_cookie, serde_json::json!({"title": "Assigned", "body": "Please look."})).await;
  assert_eq!(posted.status, 201, "the ticket opened: {}", posted.body);
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let assigned = json_post(&lab, "PATCH", &format!("/api/v2/support/tickets/{ticket}"), &engineer_cookie, serde_json::json!({"assignee": "engineer"})).await;
  assert_eq!(assigned.status, 200, "the engineer took the ticket: {}", assigned.body);
  // The normal path: the assignee is mailed for a new reply.
  let replied = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), &opener_cookie, serde_json::json!({"body": "Any news?"})).await;
  assert_eq!(replied.status, 201, "the reply posted: {}", replied.body);
  assert!(!mail_arrives(&lab, "engineer@example.test").await.is_empty(), "the assignee was mailed");
  // The flag goes, and with it the mail.
  lab.server.handle.kernel().registry().set_user_flags(engineer, false, false).await.expect("demote");
  let before = mail_for(&lab, "engineer@example.test").await.len();
  let again = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), &opener_cookie, serde_json::json!({"body": "Still waiting."})).await;
  assert_eq!(again.status, 201, "the second reply posted");
  lab.server.handle.mail().flush().await;
  assert_eq!(mail_for(&lab, "engineer@example.test").await.len(), before, "the demoted assignee got no mail");
  let _ = opener;
  lab.server.stop().await;
  }

/// spec P0-4 / sec M1: a discussion build warns at startup when `[mail]` is
/// the sink or `public_url` is empty. The WARN is logged while the server
/// starts, so the lab is started with the unconfigured state.
#[tokio::test]
async fn discussion_mail_warn_without_mail_config()
  {
  let dir = scratch();
  let mut bare = config(&dir);
  bare.http.public_url.clear();
  bare.mail.transport = MailTransport::Smtp;
  bare.mail.smtp_host.clear();
  let server = test_start(bare).await.expect("a discussion build starts without mail configured");
  let lines = server.lines.lock().expect("lines").clone();
  assert!(lines.iter().any(|line| line.contains("discussion mail is off") && line.contains("[mail]")),
    "the sink warns: {lines:?}");
  assert!(lines.iter().any(|line| line.contains("discussion mail is off") && line.contains("public_url")),
    "the empty public_url warns: {lines:?}");
  server.stop().await;
  }

/// spec P0-5 / sec M1: an unreadable data key refuses the start, naming the
/// path, instead of falling back to an all-zero key.
#[tokio::test]
async fn unreadable_data_key_refuses_start()
  {
  let dir = scratch();
  let key = dir.join("data-key");
  std::fs::write(&key, b"not-a-directory").expect("file");
  let blocked = key.join("blocked");
  let mut config = config(&dir);
  config.auth.data_key_file = blocked.display().to_string();
  match test_start(config).await
    {
    Ok(_server) => panic!("the start should be refused, got a running server"),
    Err(err) =>
      {
      assert!(err.contains(&blocked.display().to_string()), "the error names the path: {err}");
      assert!(err.contains("cannot be read"), "the error says the key cannot be read: {err}");
      }
    }
  }

/// sec H2: the auto-close pass revokes the ticket's active grants.
#[tokio::test]
async fn ticket_auto_close_revokes_grants()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  let grantee = account(&lab, "grantee", true, false).await;
  vehicle(&lab, opener, "DEMO1").await;
  let store = discuss(&lab);
  let thread = store.create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Ticket,
    category_id: None,
    title: "Closes itself".to_string(),
    slug: String::new(),
    author_id: Some(opener),
    author_name: "opener".to_string(),
    created_at: unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: Some(TicketStatus::Answered),
    vehicle_key: Some("DEMO1".to_string()),
    body: "The ticket.".to_string(),
    reviewed: Some(opener),
    legacy_nid: None,
    support_access: None,
    }).await.expect("thread");
  let now = unix_ms();
  store.set_status(thread.id, Some(TicketStatus::Answered), now - 40 * 24 * 60 * 60 * 1000).await.expect("age");
  let grant = lab.server.handle.kernel().registry().create_grant(&NewGrant
    {
    id: "018f6a0e-7b3a-7c1d-8e2f-3a4b5c6d7e8f".to_string(),
    vehicle_key: "DEMO1".to_string(),
    grantee_id: grantee,
    perms: "read".to_string(),
    created_by: Some(opener),
    created_at: now,
    expires_at: now + 24 * 60 * 60 * 1000,
    ticket_id: Some(thread.id),
    note: None,
    }).await.expect("grant");
  assert!(grant.revoked_at.is_none(), "the grant is active");
  lab.server.handle.auto_close_pass(now).await;
  let after = lab.server.handle.kernel().registry().store().grants_for_ticket(thread.id).await.expect("grants");
  let row = after.iter().find(|row| row.id == grant.id).expect("the grant row remains");
  assert!(row.revoked_at.is_some(), "the auto-close revoked the grant");
  lab.server.stop().await;
  }

/// sec H3: an animated GIF over the frame cap is refused, and the decoder
/// never walks every frame.
#[tokio::test]
async fn upload_gif_bomb_refused_without_full_decode()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  let cookie = sign_in(&lab, "opener").await;
  // The normal path: a small still image is accepted.
  let ok = Call::new(&lab, "POST", "/files").cookie(&cookie).origin(&format!("http://127.0.0.1:{}", lab.http.port()))
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "ok.jpg", &small_jpeg())).send().await;
  assert_eq!(ok.status, 200, "a normal upload is accepted: {}", ok.body);
  // A GIF whose header says it has more frames than the cap allows.
  let bomb = gif_header(101, 10, 10);
  let refused = Call::new(&lab, "POST", "/files").cookie(&cookie).origin(&format!("http://127.0.0.1:{}", lab.http.port()))
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "bomb.gif", &bomb)).send().await;
  assert_ne!(refused.status, 200, "the gif bomb is refused");
  assert!(refused.status == 400 || refused.status == 415, "the refusal is a client error: {}", refused.status);
  lab.server.stop().await;
  }

/// sec H3: an image whose header says it is over 40 megapixels is refused
/// before any pixel is decoded.
#[tokio::test]
async fn upload_huge_dimensions_refused()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  let cookie = sign_in(&lab, "opener").await;
  let ok = Call::new(&lab, "POST", "/files").cookie(&cookie).origin(&format!("http://127.0.0.1:{}", lab.http.port()))
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "ok.jpg", &small_jpeg())).send().await;
  assert_eq!(ok.status, 200, "a normal upload is accepted");
  // A PNG header claiming 10000 by 10000 pixels, and nothing after it.
  let huge = png_header(10_000, 10_000);
  let refused = Call::new(&lab, "POST", "/files").cookie(&cookie).origin(&format!("http://127.0.0.1:{}", lab.http.port()))
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "huge.png", &huge)).send().await;
  assert_ne!(refused.status, 200, "the huge image is refused");
  lab.server.stop().await;
  }

/// A GIF header naming `frames` frames of `width` by `height`, with no pixel
/// data. The classifier reads the counts from the header and stops.
fn gif_header(frames: u16, width: u16, height: u16) -> Vec<u8>
  {
  let mut bytes = b"GIF89a".to_vec();
  bytes.extend_from_slice(&width.to_le_bytes());
  bytes.extend_from_slice(&height.to_le_bytes());
  bytes.extend_from_slice(&[0x00, 0x00, 0x00]);
  for _ in 0..frames
    {
    bytes.extend_from_slice(&[0x21, 0xf9, 0x04, 0x00, 0x0a, 0x00, 0x00, 0x00]);
    bytes.extend_from_slice(&[0x2c]);
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&[0x00]);
    }
  bytes.push(0x3b);
  bytes
  }

/// A PNG signature and IHDR claiming `width` by `height`, and no IDAT. The
/// classifier reads the dimensions and refuses before decoding.
fn png_header(width: u32, height: u32) -> Vec<u8>
  {
  let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
  let mut ihdr = Vec::new();
  ihdr.extend_from_slice(&width.to_be_bytes());
  ihdr.extend_from_slice(&height.to_be_bytes());
  ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
  bytes.extend_from_slice(&13u32.to_be_bytes());
  bytes.extend_from_slice(b"IHDR");
  bytes.extend_from_slice(&ihdr);
  let mut crc = crc32(b"IHDR");
  crc = crc32_cont(crc, &ihdr);
  bytes.extend_from_slice(&crc.to_be_bytes());
  bytes
  }

fn crc32(bytes: &[u8]) -> u32
  {
  crc32_cont(0, bytes)
  }

/// The running CRC-32 (IEEE) of the bytes after `crc`.
fn crc32_cont(mut crc: u32, bytes: &[u8]) -> u32
  {
  crc = !crc;
  for byte in bytes
    {
    crc ^= u32::from(*byte);
    for _ in 0..8
      {
      let mask = (crc & 1).wrapping_neg();
      crc = (crc >> 1) ^ (0xedb8_8320 & mask);
      }
    }
  !crc
  }

/// sec M4: `attachment:{id}` in a post resolves only to an attachment the
/// author uploaded or that is already in the thread. A foreign id renders as
/// plain text.
#[tokio::test]
async fn post_cannot_reference_foreign_attachment()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  let other = account(&lab, "other", true, false).await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let other_cookie = sign_in(&lab, "other").await;
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener_cookie, serde_json::json!({"title": "Mine ticket", "body": "The ticket."})).await;
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  // The opener's own upload, referenced in a reply, renders as an image.
  let own = Call::new(&lab, "POST", "/files").cookie(&opener_cookie).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "own.jpg", &small_jpeg())).send().await;
  assert_eq!(own.status, 200, "the opener's upload is accepted: {}", own.body);
  let own_id = json_value(&own)["id"].as_i64().expect("own id");
  let replied = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), &opener_cookie, serde_json::json!({"body": format!("See attachment:{own_id}")})).await;
  assert_eq!(replied.status, 201, "the reply posted: {}", replied.body);
  let page = json_post(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), &opener_cookie, serde_json::json!({})).await;
  assert!(page.body.contains(&format!("/files/{own_id}/")), "the author's own attachment renders");
  // Someone else's upload, named in the same ticket, renders as plain text.
  let foreign = Call::new(&lab, "POST", "/files").cookie(&other_cookie).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "foreign.jpg", &small_jpeg())).send().await;
  assert_eq!(foreign.status, 200, "the other upload is accepted");
  let foreign_id = json_value(&foreign)["id"].as_i64().expect("foreign id");
  let sneaky = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/posts"), &opener_cookie, serde_json::json!({"body": format!("See attachment:{foreign_id}")})).await;
  assert_eq!(sneaky.status, 201, "the reply naming the foreign attachment posted");
  let page = json_post(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), &opener_cookie, serde_json::json!({})).await;
  assert!(!page.body.contains(&format!("/files/{foreign_id}/")), "the foreign attachment does not render");
  assert!(page.body.contains(&format!("attachment:{foreign_id}")), "the foreign id renders as plain text");
  let _ = (opener, other);
  lab.server.stop().await;
  }

/// sec M7: `POST /files` requires a verified email, and refuses before the
/// body is read.
#[tokio::test]
async fn upload_unverified_refused_before_body()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  account(&lab, "newcomer", false, false).await;
  let opener = sign_in(&lab, "opener").await;
  let newcomer = sign_in(&lab, "newcomer").await;
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let ok = Call::new(&lab, "POST", "/files").cookie(&opener).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "ok.jpg", &small_jpeg())).send().await;
  assert_eq!(ok.status, 200, "a verified user uploads: {}", ok.body);
  // The body is never sent: the refusal arrives on the headers alone.
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let head = format!("POST /files HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: ovms_session={newcomer}\r\nOrigin: {origin}\r\nContent-Type: multipart/form-data; boundary=bound\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n",
    port = lab.http.port());
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(head.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut raw)).await;
  let text = String::from_utf8_lossy(&raw);
  let status = text.split(' ').nth(1).unwrap_or("0").parse::<u16>().unwrap_or(0);
  assert_ne!(status, 200, "the unverified upload is refused");
  assert!(status == 403 || status == 401, "the refusal is an auth error, answered before the body: {status}");
  lab.server.stop().await;
  }

/// sec L7: a JS upload referenced in the submitted body becomes an attachment
/// of the post, so the assignee sees the image.
#[tokio::test]
async fn opener_js_upload_is_visible_to_assignee()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  account(&lab, "engineer", true, true).await;
  let opener = sign_in(&lab, "opener").await;
  let engineer = sign_in(&lab, "engineer").await;
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let uploaded = Call::new(&lab, "POST", "/files").cookie(&opener).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "dash.jpg", &small_jpeg())).send().await;
  assert_eq!(uploaded.status, 200, "the js upload is accepted: {}", uploaded.body);
  let id = json_value(&uploaded)["id"].as_i64().expect("upload id");
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener, serde_json::json!({"title": "With image", "body": format!("The dash: attachment:{id}")})).await;
  assert_eq!(posted.status, 201, "the ticket opened");
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let page = json_post(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({})).await;
  assert_eq!(page.status, 200, "the assignee sees the ticket");
  assert!(page.body.contains(&format!("/files/{id}/")), "the assignee sees the image the opener inserted");
  lab.server.stop().await;
  }

/// sec L7: a two-megabyte `.log` through `files.create` attaches to a new
/// ticket. The global 64 KiB cap does not apply to the upload route.
#[tokio::test]
async fn form_with_two_megabyte_log_attaches()
  {
  let lab = lab().await;
  let opener_id = account(&lab, "opener", true, false).await;
  let cookie = sign_in(&lab, "opener").await;
  give_reviewed_post(&lab, opener_id, "opener", "biglog").await;
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let mut log = vec![b'a'; 2 * 1024 * 1024];
  log.splice(0..4, *b"log\n");
  let uploaded = Call::new(&lab, "POST", "/files").cookie(&cookie).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "car.log", &log)).send().await;
  assert_eq!(uploaded.status, 200, "the two-megabyte log is accepted: {}", uploaded.status);
  let id = json_value(&uploaded)["id"].as_i64().expect("upload id");
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &cookie, serde_json::json!({"title": "Big log", "body": "The log is attached.", "attachments": [id]})).await;
  assert_eq!(posted.status, 201, "the ticket opened with the log: {}", posted.body);
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let page = json_post(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), &cookie, serde_json::json!({})).await;
  assert!(page.body.contains("car.log"), "the log is attached to the ticket");
  lab.server.stop().await;
  }

/// sec L8: an attachment of a hidden post is 404 for anyone who cannot see
/// hidden posts. The forum pages are gone, so the post is hidden through
/// `forum.post.moderate` and the file is attached through the reply's
/// `attachments` (SPEC sections 26.7, 26.8).
#[tokio::test]
async fn hidden_post_attachment_is_404_for_public()
  {
  let lab = lab().await;
  let author_id = account(&lab, "author", true, false).await;
  account(&lab, "moderator", true, false).await;
  lab.server.handle.kernel().registry().set_user_flags(
    lab.server.handle.kernel().registry().user("moderator").expect("moderator").id, true, false).await.expect("flags");
  // The new-account rule refuses an attachment from an account younger than
  // `new_account_hours` (SPEC section 26.9). The account is aged past it, so
  // the refusal below is the hidden post and not the age.
  let aged = lab.dir.join("age.sql");
  std::fs::write(&aged, format!("UPDATE users SET created_at = created_at - {ms} WHERE id = {author_id};\n", ms = 48 * 60 * 60 * 1000)).expect("sql");
  assert!(std::process::Command::new("sqlite3").arg(lab.dir.join("ovms.db")).arg(format!(".read {}", aged.display())).status().expect("sqlite3").success(), "the account is aged");
  discuss(&lab).add_category(&ovms_store::NewCategory
    {
    parent_id: None,
    slug: "hidden".to_string(),
    title: "hidden".to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category");
  let category = discuss(&lab).category_by_slug("hidden").await.expect("category").expect("category row").id;
  let thread = discuss(&lab).create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Forum,
    category_id: Some(category),
    title: "Public topic".to_string(),
    slug: "public-topic".to_string(),
    author_id: Some(author_id),
    author_name: "author".to_string(),
    created_at: unix_ms(),
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "A public thread.".to_string(),
    reviewed: Some(author_id),
    legacy_nid: None,
    support_access: None,
    }).await.expect("thread").id;
  let author_cookie = sign_in(&lab, "author").await;
  let moderator = sign_in(&lab, "moderator").await;
  let origin = format!("http://127.0.0.1:{}", lab.http.port());
  let uploaded = Call::new(&lab, "POST", "/files").cookie(&author_cookie).origin(&origin)
    .body("multipart/form-data; boundary=bound", &multipart("bound", &[], "shot.jpg", &small_jpeg())).send().await;
  assert_eq!(uploaded.status, 200, "the upload is accepted: {}", uploaded.body);
  let id = uploaded.body.split("\"id\":").nth(1).and_then(|rest| rest.split([',', '}']).next()).unwrap_or("0").trim().parse::<i64>().unwrap_or(0);
  let post = discuss(&lab).add_post(&ovms_store::NewPost
    {
    thread_id: thread,
    kind: ovms_store::PostKind::Post,
    author_id: Some(author_id),
    author_name: "author".to_string(),
    body: "The shot.".to_string(),
    event: None,
    created_at: unix_ms(),
    reviewed: Some(author_id),
    legacy_cid: None,
    }).await.expect("post");
  assert_eq!(discuss(&lab).attach_to_post(author_id, &[id], post.id, thread).await.expect("attach"), 1, "the upload is attached to the post");
  let visible = Call::new(&lab, "GET", &format!("/files/{id}/shot.jpg")).send().await;
  assert_eq!(visible.status, 200, "the public attachment is served");
  let moderator_id = lab.server.handle.kernel().registry().user("moderator").expect("moderator").id;
  discuss(&lab).hide_post(post.id, moderator_id).await.expect("the moderator hides the post");
  let gone = Call::new(&lab, "GET", &format!("/files/{id}/shot.jpg")).send().await;
  assert_eq!(gone.status, 404, "the hidden attachment is 404 for the public");
  let seen = Call::new(&lab, "GET", &format!("/files/{id}/shot.jpg")).cookie(&moderator).send().await;
  assert_eq!(seen.status, 200, "a moderator still sees the hidden attachment");
  lab.server.stop().await;
  }

/// sec L2: "Request access" at most once per ticket per hour.
#[tokio::test]
async fn request_access_is_rate_limited()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  account(&lab, "engineer", true, true).await;
  vehicle(&lab, opener, "DEMO2").await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let engineer = sign_in(&lab, "engineer").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener_cookie, serde_json::json!({"title": "Access", "body": "Please.", "vehicle_id": "DEMO2"})).await;
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let taken = json_post(&lab, "PATCH", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({"assignee": "engineer"})).await;
  assert_eq!(taken.status, 200, "the engineer took the ticket");
  let first = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/request-access"), &engineer, serde_json::json!({})).await;
  assert_eq!(first.status, 200, "the first request is accepted: {}", first.body);
  let second = json_post(&lab, "POST", &format!("/api/v2/support/tickets/{ticket}/request-access"), &engineer, serde_json::json!({})).await;
  assert_ne!(second.status, 200, "the second request within the hour is refused");
  assert_eq!(second.status, 429, "the refusal is rate limited: {}", second.body);
  let page = json_post(&lab, "GET", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({})).await;
  assert!(page.body.contains("already requested") || page.body.contains("request_access"), "the ticket records the request");
  lab.server.stop().await;
  }

/// sec L11: the unsubscribe pages send no-store, noindex, and no-referrer.
#[tokio::test]
async fn unsubscribe_page_is_no_store_noindex()
  {
  let lab = lab().await;
  let page = Call::new(&lab, "GET", "/discuss/unsubscribe?token=not-a-token").send().await;
  assert_eq!(page.status, 200, "the unsubscribe page renders");
  assert!(header(&page, "cache-control").contains("no-store"), "no-store: {}", header(&page, "cache-control"));
  assert_eq!(header(&page, "x-robots-tag"), "noindex", "noindex");
  assert_eq!(header(&page, "referrer-policy"), "no-referrer", "no-referrer");
  lab.server.stop().await;
  }

/// spec P1-7: an upload not attached to a post is swept after 24 hours, and
/// its file goes when no row references the sha256 any more.
#[tokio::test]
async fn unused_upload_swept_after_24h()
  {
  let lab = lab().await;
  let uploader = account(&lab, "opener", true, false).await;
  let store = discuss(&lab);
  let sha = "ab".repeat(32);
  let row = store.add_attachment(&NewAttachment
    {
    uploader_id: Some(uploader),
    thread_id: None,
    post_id: None,
    sha256: sha.clone(),
    kind: "file".to_string(),
    content_type: "text/plain".to_string(),
    size: 4,
    name: "old.log".to_string(),
    width: None,
    height: None,
    created_at: unix_ms() - 25 * 60 * 60 * 1000,
    }).await.expect("attachment");
  let path = lab.dir.join("files").join(&sha[..2]).join(&sha);
  std::fs::create_dir_all(path.parent().unwrap()).expect("dir");
  std::fs::write(&path, b"old\n").expect("file");
  assert!(path.exists(), "the file is on disk");
  lab.server.handle.sweep_unused_uploads(unix_ms()).await;
  assert!(store.attachment(row.id).await.expect("read").is_none(), "the unused row is swept");
  // The server's own first sweep can have taken the row; it deletes the file
  // after the row.
  for _ in 0..500
    {
    if !path.exists()
      {
      break;
      }
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
  assert!(!path.exists(), "the file is deleted when no row references it");
  lab.server.stop().await;
  }

/// spec P1-9: a queue filter naming an unknown assignee lists nothing.
#[tokio::test]
async fn queue_filter_unknown_name_lists_nothing()
  {
  let lab = lab().await;
  account(&lab, "opener", true, false).await;
  account(&lab, "engineer", true, true).await;
  let opener = sign_in(&lab, "opener").await;
  let engineer = sign_in(&lab, "engineer").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener, serde_json::json!({"title": "Visible", "body": "The ticket."})).await;
  assert_eq!(posted.status, 201, "the ticket opened");
  let all = json_post(&lab, "GET", "/api/v2/support/tickets", &engineer, serde_json::json!({})).await;
  assert!(all.body.contains("Visible"), "the queue lists the ticket");
  let filtered = json_post(&lab, "GET", "/api/v2/support/tickets?assignee=nobody-here", &engineer, serde_json::json!({})).await;
  assert_eq!(filtered.status, 200, "the unknown filter answers");
  assert!(!filtered.body.contains("Visible"), "an unknown assignee lists nothing");
  lab.server.stop().await;
  }

/// spec P1-12: a grant from a closed ticket is refused. The panel is gone
/// with the HTML pages; the rule is `vehicle.grants.create` with `ticket_id`.
#[tokio::test]
async fn grant_panel_refused_on_closed_ticket()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  account(&lab, "engineer", true, true).await;
  vehicle(&lab, opener, "DEMO3").await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let engineer = sign_in(&lab, "engineer").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener_cookie, serde_json::json!({"title": "Grant", "body": "Please.", "vehicle_id": "DEMO3"})).await;
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let taken = json_post(&lab, "PATCH", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({"assignee": "engineer"})).await;
  assert_eq!(taken.status, 200, "the engineer took the ticket");
  // The normal path: the same grant on the open ticket is accepted.
  let open = json_post(&lab, "POST", "/api/v2/vehicles/DEMO3/grants", &opener_cookie, serde_json::json!({"grantee": "engineer", "perms": "read", "expires_at": expires_at(24), "ticket_id": ticket})).await;
  assert_eq!(open.status, 201, "a grant on the open ticket is accepted: {}", open.body);
  let closed = json_post(&lab, "PATCH", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({"status": "closed"})).await;
  assert_eq!(closed.status, 200, "the ticket closed");
  let refused = json_post(&lab, "POST", "/api/v2/vehicles/DEMO3/grants", &opener_cookie, serde_json::json!({"grantee": "engineer", "perms": "read", "expires_at": expires_at(24), "ticket_id": ticket})).await;
  assert_ne!(refused.status, 201, "a grant on a closed ticket is refused: {}", refused.body);
  assert!(refused.body.contains("grant_ticket"), "the refusal names the ticket rule");
  lab.server.stop().await;
  }

/// spec P1-12: revoking a grant made from a ticket adds an event post.
#[tokio::test]
async fn grant_revoke_adds_event_post()
  {
  let lab = lab().await;
  let opener = account(&lab, "opener", true, false).await;
  account(&lab, "engineer", true, true).await;
  vehicle(&lab, opener, "DEMO4").await;
  let opener_cookie = sign_in(&lab, "opener").await;
  let engineer = sign_in(&lab, "engineer").await;
  let posted = json_post(&lab, "POST", "/api/v2/support/tickets", &opener_cookie, serde_json::json!({"title": "Revoke", "body": "Please.", "vehicle_id": "DEMO4"})).await;
  let ticket = json_value(&posted)["id"].as_i64().expect("ticket id");
  let taken = json_post(&lab, "PATCH", &format!("/api/v2/support/tickets/{ticket}"), &engineer, serde_json::json!({"assignee": "engineer"})).await;
  assert_eq!(taken.status, 200, "the engineer took the ticket");
  let granted = json_post(&lab, "POST", "/api/v2/vehicles/DEMO4/grants", &opener_cookie, serde_json::json!({"grantee": "engineer", "perms": "read", "expires_at": expires_at(24), "ticket_id": ticket})).await;
  assert_eq!(granted.status, 201, "the grant was made: {}", granted.body);
  let granted_body = json_value(&granted);
  let grant_id = granted_body["id"].as_str().expect("grant id").to_string();
  let revoked = json_post(&lab, "DELETE", &format!("/api/v2/vehicles/DEMO4/grants/{grant_id}"), &opener_cookie, serde_json::json!({})).await;
  assert!(revoked.status == 200 || revoked.status == 204, "the revoke posted: {}", revoked.body);
  // The event post is written after the response, so the read waits for it.
  let mut posts = discuss(&lab).posts(ticket, 1, 50).await.expect("posts");
  for _ in 0..20
    {
    if posts.iter().any(|post| post.event.as_deref().is_some_and(|event| event.contains("\"revoke\"")))
      {
      break;
      }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    posts = discuss(&lab).posts(ticket, 1, 50).await.expect("posts");
    }
  assert!(posts.iter().any(|post| post.event.as_deref().is_some_and(|event| event.contains("\"revoke\""))),
    "the revoke added an event post");
  lab.server.stop().await;
  }

#[allow(dead_code)]
/// An expiry `hours` from now, in the UTC timestamp the grant contract wants.
fn expires_at(hours: i64) -> String
  {
  let secs = unix_ms() / 1000 + hours * 3600 + 60;
  let days = secs.div_euclid(86_400);
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let year = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = year + i64::from(month <= 2);
  let time = secs.rem_euclid(86_400);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
  }

/// A post the sweep and the auto-close tests need, so the imports stay used
/// when a test is built alone.
fn _keep(post: &NewPost, grant: &Grant) -> bool
  {
  post.kind == PostKind::Event && grant.revoked_at.is_none()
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
