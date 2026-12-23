// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §6 as amended (round A3f-1): logins look users and vehicles up in
//! the registry; the store is read only for the Argon2 hash on a
//! credential-cache miss, and a v1 cookie resume reads the registry only.

use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  };
use std::time::Duration;

use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;
use tokio::time::Instant;

use ovms_store::
  {
  unix_ms,
  NewUser,
  NewVehicle,
  };

use crate::
  {
  test_start,
  Config,
  Running,
  };

const PASS: &str = "correct-horse";

struct Lab
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mqtt: SocketAddr,
  }

/// A fresh per-test data directory, unique per call within one test run.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-login-store-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A config that opens MQTT and HTTP on ephemeral ports and raises every
/// limit high enough that only the behaviour under test binds.
fn base(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen.clear();
  config.v2.tls_listen.clear();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.history.backend = crate::config::HistoryBackend::Sqlite;
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.mp_connections = 100;
  config.limits.mqtt_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.totp_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// Start a server, create the account `alice` (password `PASS`) and the
/// vehicle `DEMO` (module password `carpass12`, owned by alice).
async fn boot(label: &str) -> Lab
  {
  let dir = scratch(label);
  let server = test_start(base(&dir)).await.expect("start");
  let http = server.bound.http.expect("http");
  let mqtt = server.bound.mqtt.expect("mqtt");
  let alice = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "alice".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("alice");
  server.handle.auth().set_password(&alice, PASS, None, 0).await.expect("alice password");
  // A vehicle for the v1 status route and the module logins.
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", "carpass12").expect("seal");
  server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: alice.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  Lab
    {
    server,
    dir,
    http,
    mqtt,
    }
  }

/// Stop the server cleanly and remove the scratch directory.
async fn finish(lab: Lab)
  {
  assert_eq!(lab.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(lab.dir);
  }

/// One raw HTTP/1.1 request; the whole response comes back as text, so the
/// test can read `Set-Cookie`.
async fn http_full(addr: SocketAddr, request: &str) -> String
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(4);
  loop
    {
    let mut byte = [0u8; 1];
    let got = tokio::time::timeout_at(deadline, stream.read(&mut byte)).await.expect("read").expect("io");
    assert!(got > 0, "connection closed before an answer");
    buf.extend_from_slice(&byte);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      let head = String::from_utf8_lossy(&buf).into_owned();
      let length = head.lines().find_map(|line|
        {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length")
          {
          value.trim().parse::<usize>().ok()
          }
        else
          {
          None
          }
        }).unwrap_or(0);
      let head_len = buf.windows(4).position(|window| window == b"\r\n\r\n").expect("head") + 4;
      if buf.len() >= head_len + length
        {
        break;
        }
      }
    }
  String::from_utf8_lossy(&buf).into_owned()
  }

/// The status line of a raw HTTP response.
fn status_of(response: &str) -> u16
  {
  response.split_whitespace().nth(1).unwrap_or("0").parse::<u16>().unwrap_or(0)
  }

/// The bare session value out of the v1 `Set-Cookie` header (`ovmsapisession=...`).
fn cookie_of(response: &str) -> String
  {
  let line = response.lines().find(|line| line.to_ascii_lowercase().starts_with("set-cookie:")).expect("set-cookie");
  let value = line.split_once(':').expect("header").1.trim();
  let pair = value.split(';').next().expect("pair");
  pair.trim().trim_start_matches("ovmsapisession=").to_string()
  }

/// A GET request with the optional v1 session cookie, as raw text for `http_full`.
fn get(addr: SocketAddr, path: &str, cookie: Option<&str>) -> String
  {
  let cookie_header = cookie.map(|value| format!("Cookie: ovmsapisession={value}\r\n")).unwrap_or_default();
  format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{cookie_header}Connection: close\r\n\r\n")
  }

/// The MQTT CONNACK return code for one CONNECT.
async fn mqtt_connack(addr: SocketAddr, username: &str, password: &str) -> u8
  {
  let client_id = "login-store-1";
  let mut payload = Vec::new();
  payload.extend_from_slice(&(client_id.len() as u16).to_be_bytes());
  payload.extend_from_slice(client_id.as_bytes());
  payload.extend_from_slice(&(username.len() as u16).to_be_bytes());
  payload.extend_from_slice(username.as_bytes());
  payload.extend_from_slice(&(password.len() as u16).to_be_bytes());
  payload.extend_from_slice(password.as_bytes());
  let mut body = Vec::new();
  body.extend_from_slice(&4u16.to_be_bytes());
  body.extend_from_slice(b"MQTT");
  body.push(4); // protocol level 4 = MQTT 3.1.1
  body.push(0xC2); // clean session, username and password present
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend_from_slice(&payload);
  let mut packet = vec![0x10, body.len() as u8];
  packet.extend_from_slice(&body);
  let mut stream = TcpStream::connect(addr).await.expect("mqtt connect");
  stream.write_all(&packet).await.expect("mqtt write");
  let mut ack = [0u8; 4];
  tokio::time::timeout(Duration::from_secs(4), stream.read_exact(&mut ack)).await.expect("connack timeout").expect("connack io");
  assert_eq!(ack[0], 0x20, "expected a CONNACK");
  ack[3]
  }

/// A v1 cookie resume and a guarded route answer without touching the
/// store, once the session exists (SPEC §6). The normal path first: the
/// login and `GET /api/vehicles` work with the store open.
#[tokio::test]
async fn v1_resume_reads_no_store()
  {
  let lab = boot("v1-resume").await;
  let login = http_full(lab.http, &get(lab.http, &format!("/api/cookie?username=alice&password={PASS}"), None)).await;
  assert_eq!(status_of(&login), 200, "{login}");
  let cookie = cookie_of(&login);
  let vehicles = http_full(lab.http, &get(lab.http, "/api/vehicles", Some(&cookie))).await;
  assert_eq!(status_of(&vehicles), 200, "{vehicles}");
  // Now the store fails: the pool is closed, so any store read errors.
  lab.server.handle.core().close().await;
  // The resume and the status route answer from the registry and the live
  // store alone.
  let status = http_full(lab.http, &get(lab.http, "/api/status/DEMO", Some(&cookie))).await;
  assert_eq!(status_of(&status), 200, "the resume must not read the store: {status}");
  assert!(status.contains("200 OK"), "{status}");
  finish(lab).await;
  }

/// A device login reads the store once, for the Argon2 hash on a
/// credential-cache miss; the second login reads nothing (SPEC §6, §9.2).
#[tokio::test]
async fn device_login_cache_miss_reads_hash_only()
  {
  let lab = boot("device-cache").await;
  // The normal path first: the right password is CONNACK 0.
  let before = lab.server.handle.auth().store_reads();
  assert_eq!(mqtt_connack(lab.mqtt, "alice", PASS).await, 0);
  let first = lab.server.handle.auth().store_reads() - before;
  assert_eq!(first, 1, "the cache miss reads the hash once, not {first} times");
  // The credential cache answers the second login.
  let middle = lab.server.handle.auth().store_reads();
  assert_eq!(mqtt_connack(lab.mqtt, "alice", PASS).await, 0);
  let second = lab.server.handle.auth().store_reads() - middle;
  assert_eq!(second, 0, "the credential cache must skip the store, not read {second} times");
  finish(lab).await;
  }
