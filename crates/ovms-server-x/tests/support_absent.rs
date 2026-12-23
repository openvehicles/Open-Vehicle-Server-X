// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(not(feature = "support"))]

//! A default build has no support routes (SPEC section 26.1).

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

fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-nosupport-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

#[tokio::test]
async fn default_build_has_no_support_routes()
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
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let mut stream = tokio::net::TcpStream::connect(http).await.expect("connect");
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    };
  stream.write_all(format!("GET /support HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: application/json\r\nConnection: close\r\n\r\n", http.port()).as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let status = text.split(' ').nth(1).unwrap_or("0");
  assert!(status == "404" || !text.contains("New ticket"), "a default build has no support route: {text}");
  let mut stream = tokio::net::TcpStream::connect(http).await.expect("connect");
  stream.write_all(format!("GET /files/1/x HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: application/json\r\nConnection: close\r\n\r\n", http.port()).as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  stream.read_to_end(&mut raw).await.expect("read");
  let text = String::from_utf8_lossy(&raw);
  let status = text.split(' ').nth(1).unwrap_or("0");
  assert!(status == "404" || !text.contains("attachment"), "a default build has no files route: {text}");
  }
