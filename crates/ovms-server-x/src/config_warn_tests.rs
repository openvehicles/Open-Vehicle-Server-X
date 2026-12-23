// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §12 (SC-7): one WARN per key, at startup and on reload, for a
//! value that is dangerous on its own — a catch-all CIDR in
//! `trusted_proxies` or `exempt_cidrs`, SMTP security `none` with a
//! username, and a plain HTTP listener on a non-loopback address.

use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  Arc,
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  };

use arc_swap::ArcSwap;

use crate::
  {
  Config,
  SmtpTls,
  };
use crate::server::test_start_file;

/// A fresh numbered temp dir per call, so parallel tests never share one.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-unsafe-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A default config pointed at `dir`, with every listener and TLS file
/// cleared, so only the value a test sets can raise a WARN.
fn base(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen.clear();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config
  }

/// One round trip through a file, so the reload reads the same values.
fn write_config(dir: &Path, config: &Config) -> PathBuf
  {
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(config).expect("serialize")).expect("write");
  path
  }

/// How many captured log lines contain `needle`.
fn count(lines: &[String], needle: &str) -> usize
  {
  lines.iter().filter(|line| line.contains(needle)).count()
  }

/// The three WARNs are logged at startup and again at reload; the safe
/// config logs none of them.
#[tokio::test]
async fn unsafe_config_values_warn()
  {
  let dir = scratch("unsafe");
  let mut config = base(&dir);
  config.server.trusted_proxies = vec!["0.0.0.0/0".to_string(), "::/0".to_string()];
  config.limits.exempt_cidrs = vec!["0.0.0.0/0".to_string()];
  config.mail.smtp_tls = SmtpTls::None;
  config.mail.username = "relay-user".to_string();
  config.http.listen = "0.0.0.0:0".to_string();
  let path = write_config(&dir, &config);
  let server = test_start_file(path).await.expect("start");
  let at_start = count(&server.lines.lock().expect("lines"), "WARN");
  let lines = server.lines.lock().expect("lines").clone();
  let trusted_line = lines.iter().find(|line| line.contains("server.trusted_proxies contains")).expect("trusted_proxies WARN at startup");
  assert!(trusted_line.contains("0.0.0.0/0"), "{trusted_line}");
  assert!(trusted_line.contains("::/0"), "the v6 catch-all is named in the same WARN: {trusted_line}");
  assert!(count(&lines, "limits.exempt_cidrs contains 0.0.0.0/0") >= 1, "exempt_cidrs WARN at startup: {lines:?}");
  assert!(count(&lines, "mail.smtp_tls = \"none\" with mail.username set") >= 1, "SMTP WARN at startup");
  assert!(count(&lines, "http.listen 0.0.0.0:0") >= 1, "plain HTTP listener WARN at startup: {lines:?}");
  // The reload re-logs the WARNs. The test's capture rides the server
  // task's task-local, so the reload runs inside one of its own.
  let settings = Arc::new(ArcSwap::from_pointee(crate::log::LogSettings::from_config(&server.handle.config())));
  let local = crate::log::LogLocal
    {
    settings,
    capture: Some(server.lines.clone()),
    };
  crate::log::scope(local, async
    {
    server.handle.reload().expect("reload");
    }).await;
  let lines = server.lines.lock().expect("lines").clone();
  assert!(count(&lines, "server.trusted_proxies contains") >= 2, "trusted_proxies WARN again at reload: {lines:?}");
  assert!(count(&lines, "limits.exempt_cidrs contains 0.0.0.0/0") >= 2, "exempt_cidrs WARN again at reload");
  assert!(count(&lines, "mail.smtp_tls = \"none\" with mail.username set") >= 2, "SMTP WARN again at reload");
  assert!(count(&lines, "http.listen 0.0.0.0:0") >= 2, "plain HTTP listener WARN again at reload");
  assert_eq!(server.stop().await, 0);
  let _ = at_start;
  // The normal path: a safe config logs none of the four.
  let dir = scratch("safe");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  let path = write_config(&dir, &config);
  let server = test_start_file(path).await.expect("start");
  let lines = server.lines.lock().expect("lines").clone();
  assert_eq!(count(&lines, "trusted_proxies contains"), 0, "{lines:?}");
  assert_eq!(count(&lines, "exempt_cidrs contains"), 0, "{lines:?}");
  assert_eq!(count(&lines, "mail.smtp_tls = \"none\""), 0, "{lines:?}");
  assert_eq!(count(&lines, "is a plain HTTP listener"), 0, "{lines:?}");
  let settings = Arc::new(ArcSwap::from_pointee(crate::log::LogSettings::from_config(&server.handle.config())));
  let local = crate::log::LogLocal
    {
    settings,
    capture: Some(server.lines.clone()),
    };
  crate::log::scope(local, async
    {
    server.handle.reload().expect("reload");
    }).await;
  let lines = server.lines.lock().expect("lines").clone();
  assert_eq!(count(&lines, "is a plain HTTP listener"), 0, "{lines:?}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(&dir);
  }
