// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(any(feature = "forum", feature = "support"))]

//! D31 (SPEC §26.8, review SCL-06): `files.get` streams the attachment. A
//! file far larger than one read chunk downloads byte-exact with the right
//! `Content-Length`. The streaming itself is the code path's type: the
//! handler builds the body with `axum::body::Body::from_stream` over a
//! `tokio_util::io::ReaderStream` of a `tokio::fs::File` — a body that
//! cannot hold the file in one buffer — and `std::fs::read` is gone from
//! the route.

use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use ovms_server_x::
  {
  Config,
  Running,
  test_start,
  };
use ovms_store::
  {
  NewUser,
  NewVehicle,
  unix_ms,
  };

const PASSWORD: &str = "download-pass-1";

struct Lab
  {
  server: Running,
  #[allow(dead_code)]
  dir: PathBuf,
  http: std::net::SocketAddr,
  }

/// A fresh scratch directory for one test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Loopback HTTP on port 0 and generous limits; no other listeners.
fn config(dir: &Path) -> Config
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
  let dir = scratch("download");
  let server = test_start(config(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab
    {
    server,
    dir,
    http,
    }
  }

/// Creates a verified user with an email and returns its id.
async fn account(lab: &Lab, name: &str) -> i64
  {
  let user = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
    email: Some(format!("{name}@example.test")),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
  user.id
  }

/// Creates a vehicle owned by `owner`, sealed with the shared vehicle password.
async fn vehicle(lab: &Lab, owner: i64, vehicle_id: &str)
  {
  let (nonce, ciphertext) = lab.server.handle.auth().seal_vehicle_password(vehicle_id, "car-pass-12").expect("seal");
  lab.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle_id.to_string(),
    owner_id: owner,
    name: None,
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

/// One raw HTTP/1.1 call over a fresh connection, with the given session
/// cookie, `Origin` and body headers; tolerates a reset connection once the
/// head is read.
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
  if let Err(err) = stream.write_all(body).await
    && err.kind() != std::io::ErrorKind::ConnectionReset && err.kind() != std::io::ErrorKind::BrokenPipe
    {
    panic!("body: {err}");
    }
  let mut raw = Vec::new();
  match stream.read_to_end(&mut raw).await
    {
    Ok(_) =>
      {}
    Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty() =>
      {}
    Err(err) => panic!("read: {err}"),
    }
  let text = String::from_utf8_lossy(&raw);
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
  let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
  let headers = head.lines().skip(1)
    .filter_map(|line| line.split_once(':'))
    .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
    .collect();
  Hit
    {
    status,
    headers,
    body: body.to_string(),
    }
  }

/// The value of the header, `""` when it is absent.
fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
  {
  hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
  }

/// A one-part `multipart/form-data` body carrying `bytes` as file field `name`.
fn multipart(boundary: &str, name: &str, content_type: &str, bytes: &[u8]) -> Vec<u8>
  {
  let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n").into_bytes();
  body.extend_from_slice(bytes);
  body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
  body
  }

/// The download fixture: a `.log` well over one read chunk (64 KiB), of
/// multi-line CRLF text with non-ASCII characters.
fn log_payload() -> String
  {
  let line = "2026-12-20T12:00:00Z INFO charger phase L1 → 230 V ✓\r\n";
  let mut out = String::new();
  while out.len() < 300 * 1024
    {
    out.push_str(line);
    }
  out
  }

/// D31: the normal path first — a small `.log` uploads and downloads
/// byte-exact — then a 300 KiB log downloads byte-exact with the file's
/// length as `Content-Length`, streamed.
#[tokio::test]
async fn download_streams()
  {
  let lab = lab().await;
  let alice_id = account(&lab, "alice").await;
  vehicle(&lab, alice_id, "ALICE1").await;
  let alice = sign_in(&lab, "alice").await;
  give_reviewed_post(&lab, alice_id, "alice", "dl").await;
  // The normal path: a small log uploads and comes back byte-exact.
  let small = "OVMS log line one\nline two → ✓\r\n".as_bytes();
  let boundary = "bound";
  let uploaded = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "small.log", "text/plain", small)).await;
  assert_eq!(uploaded.status, 200, "the small log uploads: {}", uploaded.body);
  let id = serde_json::from_str::<serde_json::Value>(&uploaded.body).expect("json")["id"].as_i64().expect("attachment id");
  let served = request(&lab, "GET", &format!("/files/{id}/small.log"), Some(&alice), false, "", b"").await;
  assert_eq!(served.status, 200, "{}", served.body);
  assert_eq!(served.body.as_bytes(), small, "the small log is byte-exact");
  // The streamed download: 300 KiB, over one read chunk.
  let payload = log_payload();
  let uploaded = request(&lab, "POST", "/files", Some(&alice), true, &format!("multipart/form-data; boundary={boundary}"), &multipart(boundary, "charger.log", "text/plain", payload.as_bytes())).await;
  assert_eq!(uploaded.status, 200, "the log uploads: {}", uploaded.body);
  let id = serde_json::from_str::<serde_json::Value>(&uploaded.body).expect("json")["id"].as_i64().expect("attachment id");
  let served = request(&lab, "GET", &format!("/files/{id}/charger.log"), Some(&alice), false, "", b"").await;
  assert_eq!(served.status, 200, "{}", served.body);
  assert_eq!(header(&served, "content-length").parse::<usize>().expect("content length"), payload.len(), "Content-Length is the file's length");
  assert_eq!(served.body.as_bytes(), payload.as_bytes(), "the streamed download is byte-exact");
  assert!(header(&served, "content-type").starts_with("text/plain"), "the stored content type is served");
  assert_eq!(lab.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(&lab.dir);
  }

/// Signs in with a session cookie and returns the cookie value.
async fn sign_in(lab: &Lab, name: &str) -> String
  {
  let hit = request(lab, "POST", "/api/v2/auth/login", None, true, "application/json",
    serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
  let cookie = header(&hit, "set-cookie");
  cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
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
