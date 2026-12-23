// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `api.get`'s `features` (SPEC §8.4, §26.1): the built feature names,
//! empty in a default build. `site` is reported only when the binary was
//! built with it (round x11).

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

/// A fresh scratch directory for one test.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-api-features-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// An HTTP-only server on a scratch directory, with mail sunk to disk;
/// returns the running server and its HTTP address.
async fn lab() -> (Running, std::net::SocketAddr)
  {
  let dir = scratch();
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
  config.mail.transport = ovms_server_x::MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
  config.auth.email_verification = ovms_server_x::EmailVerification::Off;
  config.mail.sink_dir = dir.join("mail").display().to_string();
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  (server, http)
  }

/// SPEC §8.4, §26.1: `api.get` returns `features`, an array of the built
/// feature names. Each name is reported exactly when it is built; the
/// `site` of round x11 behaves like `forum` and `support`.
#[tokio::test]
async fn api_get_reports_the_built_features()
  {
  let (server, http) = lab().await;
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  let mut stream = tokio::net::TcpStream::connect(http).await.expect("connect");
  stream.write_all(b"GET /api/v2 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.expect("write");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let (_, body) = text.split_once("\r\n\r\n").expect("the head ends");
  let json: serde_json::Value = serde_json::from_str(body.trim()).expect("api.get json");
  let reported = json["features"].as_array().expect("features array").iter().map(|value| value.as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
  assert_eq!(reported.contains(&"site".to_string()), cfg!(feature = "site"), "site reported only when built: {reported:?}");
  assert_eq!(reported.contains(&"forum".to_string()), cfg!(feature = "forum"), "{reported:?}");
  assert_eq!(reported.contains(&"support".to_string()), cfg!(feature = "support"), "{reported:?}");
  // No name is ever invented.
  for name in &reported
    {
    assert!(matches!(name.as_str(), "site" | "forum" | "support"), "{reported:?}");
    }
  server.stop().await;
  }
