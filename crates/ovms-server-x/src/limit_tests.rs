// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Each test trips one limit from SPEC §14. Timeouts are one second so the
//! suite stays short.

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
  Arc,
  Mutex,
  };
use std::time::Duration;

use tokio::io::
  {
  AsyncRead,
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpStream;

use crate::config::
  {
  Config,
  LogLevel,
  };
use crate::server::
  {
  test_start,
  test_start_file,
  Running,
  };

/// A fresh per-test data directory, unique per call within one test run.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A config with every listener cleared, the log at debug, and every limit
/// raised high enough that only the limit under test binds. The protocol
/// time-out limits are set to 30 s so a test's own ~1 s window can tell a
/// cap refusal from a timeout.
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
  config.log.level = LogLevel::Debug;
  config.limits.mp_connections = 100;
  config.limits.http_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.mp_first_line_seconds = 30;
  config.limits.http_header_seconds = 30;
  config.limits.http_body_seconds = 30;
  config.limits.tls_handshake_seconds = 30;
  config
  }

/// Stop the server cleanly and remove the scratch directory.
async fn finish(server: Running, dir: &Path)
  {
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Wait for the first captured log line matching `pred`.
async fn wait_log(lines: &Arc<Mutex<Vec<String>>>, pred: impl Fn(&str) -> bool) -> String
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let snapshot = lines.lock().expect("lines").clone();
    if let Some(line) = snapshot.iter().find(|line| pred(line))
      {
      return line.clone();
      }
    assert!(tokio::time::Instant::now() < deadline, "log {snapshot:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// Wait until at least `seen` ` accepted` lines are in the log.
async fn wait_accepted(lines: &Arc<Mutex<Vec<String>>>, seen: usize)
  {
  let _ = wait_log(lines, |line| line.contains(" accepted") && count_accepted(lines) >= seen).await;
  }

/// How many ` accepted` lines are in the log so far.
fn count_accepted(lines: &Arc<Mutex<Vec<String>>>) -> usize
  {
  lines.lock().expect("lines").iter().filter(|line| line.contains(" accepted")).count()
  }

/// Assert a connection is still open (a peek times out rather than EOFs).
async fn expect_open(stream: &TcpStream)
  {
  let mut buf = [0u8; 1];
  let result = tokio::time::timeout(Duration::from_millis(200), stream.peek(&mut buf)).await;
  assert!(result.is_err(), "connection did not stay open: {result:?}");
  }

/// Assert a fresh connection is closed (EOF or error) rather than held.
async fn expect_refused(addr: SocketAddr)
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let mut buf = [0u8; 32];
  let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
  match result
    {
    Ok(Ok(0)) | Ok(Err(_)) =>
      {
      }
    other => panic!("expected a refused connection, got {other:?}"),
    }
  }

/// Connect and wait until the connection is past the accept path.
async fn hold_until_accepted(addr: SocketAddr, lines: &Arc<Mutex<Vec<String>>>, seen: usize) -> TcpStream
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  wait_accepted(lines, seen).await;
  stream
  }

/// Connect to the MP listener and announce `source` with a PROXY header
/// (the peer is trusted in these tests), then wait until the connection is
/// past the accept path.
async fn hold_source_until_accepted(addr: SocketAddr, lines: &Arc<Mutex<Vec<String>>>, seen: usize, source: &str) -> TcpStream
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(proxy_line(source).as_bytes()).await.expect("proxy header");
  wait_accepted(lines, seen).await;
  stream
  }

/// A connection the per-source pre-auth cap refuses: the PROXY header is
/// read, the cap refuses, and the socket is closed at once.
async fn expect_source_refused(addr: SocketAddr, source: &str)
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(proxy_line(source).as_bytes()).await.expect("proxy header");
  let mut buf = [0u8; 32];
  let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
  match result
    {
    Ok(Ok(0)) | Ok(Err(_)) =>
      {
      }
    other => panic!("expected the over-cap source to be closed at once, got {other:?}"),
    }
  }

/// The PROXY header one trusted peer sends for `source`. A TCP6 header
/// carries IPv6 addresses on both ends, or the parser refuses it.
fn proxy_line(source: &str) -> String
  {
  if source.contains(':')
    {
    format!("PROXY TCP6 {source} 2001:db8::1 40000 6867\r\n")
    }
  else
    {
    format!("PROXY TCP4 {source} 127.0.0.1 40000 6867\r\n")
    }
  }

/// How long the server takes to close an idle connection, measured from the
/// connect.
async fn close_time(addr: SocketAddr) -> Duration
  {
  let started = std::time::Instant::now();
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  let mut buf = [0u8; 8];
  let _ = tokio::time::timeout(Duration::from_secs(4), stream.read(&mut buf)).await;
  started.elapsed()
  }

/// A 1 s timeout close, with slack for scheduler jitter both ways.
fn assert_timeout(elapsed: Duration)
  {
  assert!(elapsed >= Duration::from_millis(700) && elapsed < Duration::from_secs(4), "{elapsed:?}");
  }

/// Write `request` on a fresh connection, read the whole answer, and return
/// (elapsed, body text).
async fn exchange(addr: SocketAddr, request: &str) -> (Duration, String)
  {
  let started = std::time::Instant::now();
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut body = Vec::new();
  let _ = tokio::time::timeout(Duration::from_secs(4), async
    {
    let mut buf = [0u8; 1024];
    loop
      {
      match stream.read(&mut buf).await
        {
        Ok(0) | Err(_) => break,
        Ok(n) => body.extend_from_slice(&buf[..n]),
        }
      }
    })
    .await;
  (started.elapsed(), String::from_utf8_lossy(&body).into_owned())
  }

/// The connection field (`#<id>@<peer>/...`) out of a log line.
fn conn_field(line: &str) -> String
  {
  line.split_whitespace().nth(3).unwrap_or("").to_string()
  }

/// Write a self-signed localhost chain/key pair into `dir` (0600 on Unix);
/// returns their paths.
fn write_cert(dir: &Path) -> (String, String)
  {
  let signed = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("cert");
  let chain = dir.join("chain.pem");
  let key = dir.join("key.pem");
  std::fs::write(&chain, signed.cert.pem()).unwrap();
  std::fs::write(&key, signed.signing_key.serialize_pem()).unwrap();
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(&chain, mode.clone()).unwrap();
    std::fs::set_permissions(&key, mode).unwrap();
    }
  (chain.display().to_string(), key.display().to_string())
  }

#[tokio::test]
async fn limit_mp_connections()
  {
  let dir = scratch("mp-cap");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.mp_connections = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  drop(held);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_http_connections()
  {
  let dir = scratch("http-cap");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.http_connections = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  drop(held);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_per_address_connections()
  {
  let dir = scratch("addr-cap");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.per_address_connections = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  drop(held);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_per_address_per_second()
  {
  let dir = scratch("addr-rate");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.per_address_per_second = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  drop(held);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_exempt_cidrs()
  {
  let dir = scratch("exempt");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.per_address_per_second = 0;
  config.limits.exempt_cidrs = vec!["127.0.0.1/32".to_string()];
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let first = hold_until_accepted(addr, &server.lines, 1).await;
  let second = hold_until_accepted(addr, &server.lines, 2).await;
  expect_open(&first).await;
  expect_open(&second).await;
  drop(first);
  drop(second);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_pre_auth_per_listener()
  {
  let dir = scratch("pre-auth");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.pre_auth_per_listener = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  drop(held);
  finish(server, &dir).await;
  }

/// SPEC §14 (SA-3): `limits.pre_auth_per_source` (16; IPv4 /32, IPv6 /64)
/// caps the pre-authentication connections one source may hold, next to
/// the per-listener cap. The 16 pending from one source are fine, the 17th
/// is closed at once, another source is fine, and two IPv6 addresses in
/// one /64 share the budget while another /64 does not.
#[tokio::test]
async fn pre_auth_per_source_cap()
  {
  let dir = scratch("pre-auth-source");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  config.limits.pre_auth_per_listener = 100;
  config.limits.pre_auth_per_source = 16;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  // The normal path: 16 pending from one source are all admitted.
  let mut held = Vec::new();
  for seen in 1..=16
    {
    held.push(hold_source_until_accepted(addr, &server.lines, seen, "203.0.113.1").await);
    }
  for stream in &held
    {
    expect_open(stream).await;
    }
  // The 17th from the same source is closed at once, with the WARN.
  expect_source_refused(addr, "203.0.113.1").await;
  let line = wait_log(&server.lines, |line| line.contains("pre-authentication cap per source")).await;
  assert!(line.contains("203.0.113.1"), "the WARN names the source: {line}");
  // Another source is fine.
  let other = hold_source_until_accepted(addr, &server.lines, 17, "203.0.113.2").await;
  expect_open(&other).await;
  // Two IPv6 addresses in one /64 share one budget: 8 + 8 pending, the
  // 17th closed, a second /64 fine.
  let mut v6 = Vec::new();
  for seen in 18..=25
    {
    v6.push(hold_source_until_accepted(addr, &server.lines, seen, "2001:db8:0:1::1").await);
    }
  for seen in 26..=33
    {
    v6.push(hold_source_until_accepted(addr, &server.lines, seen, "2001:db8:0:1::2").await);
    }
  expect_source_refused(addr, "2001:db8:0:1::3").await;
  let elsewhere = hold_source_until_accepted(addr, &server.lines, 34, "2001:db8:0:2::1").await;
  expect_open(&elsewhere).await;
  for stream in v6
    {
    drop(stream);
    }
  drop(other);
  drop(elsewhere);
  for stream in held
    {
    drop(stream);
    }
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_tls_handshake_seconds()
  {
  let dir = scratch("tls");
  let mut config = base(&dir);
  let (chain, key) = write_cert(&dir);
  config.tls.chain_file = chain;
  config.tls.key_file = key;
  config.v2.tls_listen = "127.0.0.1:0".to_string();
  config.limits.tls_handshake_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp_tls.expect("tls");
  let elapsed = close_time(addr).await;
  assert_timeout(elapsed);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_mp_first_line_seconds()
  {
  let dir = scratch("mp-time");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.mp_first_line_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let elapsed = close_time(addr).await;
  assert_timeout(elapsed);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_mp_line_bytes()
  {
  let dir = scratch("mp-bytes");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.mp_line_bytes = 32;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let mut stream = TcpStream::connect(addr).await.unwrap();
  let started = std::time::Instant::now();
  stream.write_all(&[b'A'; 64]).await.unwrap();
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
  assert!(started.elapsed() < Duration::from_secs(2), "line cap waited for the read timeout");
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "{result:?}");
  drop(stream);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_http_header_seconds()
  {
  let dir = scratch("hdr-time");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.http_header_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let elapsed = close_time(addr).await;
  assert_timeout(elapsed);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_http_header_bytes()
  {
  let dir = scratch("hdr-bytes");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.http_header_bytes = 64;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let mut request = b"GET /api/v2 HTTP/1.1\r\nHost: localhost\r\nX-Fill: ".to_vec();
  request.extend(std::iter::repeat_n(b'A', 200));
  request.extend_from_slice(b"\r\n\r\n");
  let started = std::time::Instant::now();
  let mut stream = TcpStream::connect(addr).await.unwrap();
  stream.write_all(&request).await.unwrap();
  let mut buf = Vec::new();
  let _ = tokio::time::timeout(Duration::from_secs(2), async
    {
    let mut tmp = [0u8; 256];
    loop
      {
      match stream.read(&mut tmp).await
        {
        Ok(0) | Err(_) => break,
        Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
      }
    })
    .await;
  let text = String::from_utf8_lossy(&buf);
  assert!(started.elapsed() < Duration::from_secs(2), "header cap waited");
  assert!(!text.contains("ovms-server-x"), "{text}");
  drop(stream);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_http_body_bytes()
  {
  let dir = scratch("body-bytes");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.http_body_bytes = 8;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let (elapsed, text) = exchange(addr, "POST /api/v2 HTTP/1.1\r\nHost: localhost\r\nContent-Length: 80\r\nConnection: close\r\n\r\n").await;
  assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
  assert!(text.contains("413"), "{text}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_http_body_seconds()
  {
  let dir = scratch("body-time");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.http_body_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let (elapsed, text) = exchange(addr, "POST /api/v2 HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nConnection: close\r\n\r\n").await;
  assert_timeout(elapsed);
  assert!(text.contains("408"), "{text}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_proxy_untrusted_ignored()
  {
  let dir = scratch("proxy-no");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let mut stream = TcpStream::connect(addr).await.unwrap();
  stream.write_all(b"PROXY TCP4 203.0.113.9 127.0.0.1 40000 6867\r\n").await.unwrap();
  let line = wait_log(&server.lines, |line| line.contains("mp first line")).await;
  let conn = conn_field(&line);
  assert!(conn.contains("127.0.0.1"), "{line}");
  assert!(!conn.contains("203.0.113.9"), "{line}");
  assert!(line.contains("203.0.113.9"), "{line}");
  drop(stream);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_proxy_trusted_applied()
  {
  let dir = scratch("proxy-yes");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let mut stream = TcpStream::connect(addr).await.unwrap();
  stream.write_all(b"PROXY TCP4 203.0.113.9 127.0.0.1 40000 6867\r\nHELLO\n").await.unwrap();
  let line = wait_log(&server.lines, |line| line.contains("mp first line")).await;
  let conn = conn_field(&line);
  assert!(conn.contains("203.0.113.9:40000"), "{line}");
  assert!(line.contains("HELLO"), "{line}");
  assert!(!line.contains("PROXY TCP4"), "{line}");
  drop(stream);
  finish(server, &dir).await;
  }

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn reload_applies_and_refuses_listen_and_invalid()
  {
  let _guard = crate::config::ENV_LOCK.lock().unwrap();
  let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
  for (key, _) in &saved
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  let dir = scratch("reload");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.log.level = LogLevel::Info;
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(&config).expect("toml")).unwrap();
  let server = match test_start_file(path.clone()).await
    {
    Ok(server) => server,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("start failed: {err}");
      }
    };
  let original = server.handle.config().v2.listen.clone();
  let mut text = std::fs::read_to_string(&path).unwrap();
  text = text.replace("level = \"info\"", "level = \"debug\"");
  std::fs::write(&path, &text).unwrap();
  server.handle.reload().expect("level reload");
  assert_eq!(server.handle.config().log.level, LogLevel::Debug);
  let refused = text.replacen(&format!("listen = \"{original}\""), "listen = \"127.0.0.1:9\"", 1);
  std::fs::write(&path, refused).unwrap();
  let err = server.handle.reload().expect_err("listen change");
  assert!(err.contains("v2.listen"), "{err}");
  assert_eq!(server.handle.config().v2.listen, original);
  assert_eq!(server.handle.config().log.level, LogLevel::Debug);
  std::fs::write(&path, "this is not toml [[[").unwrap();
  let err = server.handle.reload().expect_err("invalid file");
  assert!(err.contains("reload refused"), "{err}");
  assert!(!err.contains('\n') && !err.contains("\\x0A"), "{err}");
  assert!(err.contains("line 1, column 6"), "{err}");
  assert!(err.contains("key with no value"), "{err}");
  assert_eq!(server.handle.config().log.level, LogLevel::Debug);
  assert_eq!(server.handle.config().v2.listen, original);
  assert_eq!(server.stop().await, 0);
  restore_env(&saved);
  let _ = std::fs::remove_dir_all(&dir);
  }

/// SPEC §12: a reload is all or none. The normal path first: a valid file
/// changes the live limit. Then a file the parser refuses leaves every
/// running limit exactly as it was.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn reload_is_all_or_none()
  {
  let _guard = crate::config::ENV_LOCK.lock().unwrap();
  let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
  for (key, _) in &saved
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  let dir = scratch("reload-all");
  let mut config = base(&dir);
  config.limits.messages_per_second = 50;
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(&config).expect("toml")).unwrap();
  let server = match test_start_file(path.clone()).await
    {
    Ok(server) => server,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("start failed: {err}");
      }
    };
  // The normal path: a valid file changes the live limit.
  let mut next = server.handle.config();
  next.limits.messages_per_second = 7;
  std::fs::write(&path, toml::to_string(&next).expect("toml")).unwrap();
  server.handle.reload().expect("a valid file reloads");
  assert_eq!(server.handle.config().limits.messages_per_second, 7, "the new limit is live");
  // A file the parser refuses changes nothing.
  std::fs::write(&path, "limits = \"not a table\"\n").unwrap();
  let err = server.handle.reload().expect_err("a broken file is refused");
  assert!(err.contains("reload refused"), "{err}");
  assert_eq!(server.handle.config().limits.messages_per_second, 7, "the running limit is untouched");
  assert_eq!(server.stop().await, 0);
  restore_env(&saved);
  let _ = std::fs::remove_dir_all(&dir);
  }

/// Review 4, F4: a refused reload changes nothing. The normal path first — a
/// clean reload applies the new login limit. Then a config that also points
/// `push_fcm.credentials_file` at a file holding `{}` is refused, and the old
/// limit still governs the next logins. A bad OIDC provider is the same.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn refused_reload_changes_nothing()
  {
  let _guard = crate::config::ENV_LOCK.lock().unwrap();
  let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
  for (key, _) in &saved
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  let dir = scratch("reload-refused");
  let mut config = base(&dir);
  config.limits.login_failures_per_minute = 10;
  config.auth.email_verification = crate::config::EmailVerification::Off;
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(&config).expect("toml")).unwrap();
  let server = match test_start_file(path.clone()).await
    {
    Ok(server) => server,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("start failed: {err}");
      }
    };
  let user = server.handle.kernel().registry().create_user(&ovms_store::NewUser
    {
    username: "pat".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("pat");
  server.handle.auth().set_password(&user, "pat-pass-01", None, 0).await.expect("password");
  // The normal path: a clean reload applies the new limit.
  let mut text = std::fs::read_to_string(&path).unwrap();
  text = text.replace("login_failures_per_minute = 10", "login_failures_per_minute = 2");
  std::fs::write(&path, &text).unwrap();
  server.handle.reload().expect("a clean reload applies");
  assert_eq!(server.handle.config().limits.login_failures_per_minute, 2);
  let wrong = "not-the-password";
  let first = server.handle.auth().authenticate_account("pat", wrong, "203.0.113.7", ovms_core::Interface::HttpV2).await;
  assert!(matches!(first, Err(ovms_auth::AuthError::InvalidCredentials)), "the first failure is counted, not refused: {first:?}");
  // The refusal: the same file now also names bad FCM credentials and a
  // different limit. The reload is refused and the limit stays at 2.
  let bad_fcm = dir.join("fcm.json");
  std::fs::write(&bad_fcm, "{}").unwrap();
  let refused = text.replacen("credentials_file = \"\"", &format!("credentials_file = \"{}\"", bad_fcm.display().to_string().replace('\\', "/")), 1).replace("login_failures_per_minute = 2", "login_failures_per_minute = 1");
  std::fs::write(&path, &refused).unwrap();
  let err = server.handle.reload().expect_err("bad fcm credentials");
  assert!(err.contains("push_fcm.credentials_file"), "{err}");
  assert_eq!(server.handle.config().limits.login_failures_per_minute, 2, "a refused reload keeps the running limit");
  let second = server.handle.auth().authenticate_account("pat", wrong, "203.0.113.7", ovms_core::Interface::HttpV2).await;
  assert!(matches!(second, Err(ovms_auth::AuthError::InvalidCredentials)), "the old limit still allows the second failure: {second:?}");
  let third = server.handle.auth().authenticate_account("pat", wrong, "203.0.113.7", ovms_core::Interface::HttpV2).await;
  assert!(matches!(third, Err(ovms_auth::AuthError::RateLimited { .. })), "the old limit of 2 governs the third failure: {third:?}");
  // The OIDC variant: a bad provider refuses the reload, and the limit that
  // the refused file tried to set never takes effect.
  let bad_oidc = text.replacen("oidc = []", "oidc = [{ name = \"bad\", issuer = \"not a url\", client_id = \"c\", client_secret_file = \"\" }]", 1).replace("login_failures_per_minute = 2", "login_failures_per_minute = 1");
  std::fs::write(&path, &bad_oidc).unwrap();
  let err = server.handle.reload().expect_err("bad oidc provider");
  assert!(err.contains("oidc"), "{err}");
  assert_eq!(server.handle.config().limits.login_failures_per_minute, 2, "the bad oidc provider changed nothing");
  assert!(server.handle.auth().oidc_provider_names().is_empty(), "no provider was installed");
  assert_eq!(server.stop().await, 0);
  restore_env(&saved);
  let _ = std::fs::remove_dir_all(&dir);
  }

const WS_UPGRADE: &str = "GET /apiv2 HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";

/// Upgrade a raw connection to `/apiv2` WebSocket (`MP-A 1`), waiting for
/// the 101 answer.
async fn apiv2_upgrade(addr: SocketAddr) -> TcpStream
  {
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(WS_UPGRADE.as_bytes()).await.expect("upgrade");
  let mut buf = Vec::new();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "upgrade {buf:?}");
    let mut tmp = [0u8; 512];
    let n = tokio::time::timeout_at(deadline, stream.read(&mut tmp)).await.expect("upgrade read").expect("upgrade io");
    assert!(n > 0, "upgrade closed");
    buf.extend_from_slice(&tmp[..n]);
    if buf.windows(4).any(|window| window == b"\r\n\r\n")
      {
      let header = String::from_utf8_lossy(&buf).to_ascii_lowercase();
      assert!(header.starts_with("http/1.1 101"), "{header}");
      break;
      }
    }
  stream
  }

/// A masked text frame of `payload` bytes, for the APIv2 line-cap test.
fn masked_text(payload: &str) -> Vec<u8>
  {
  let mask = [1u8, 2, 3, 4];
  let mut frame = vec![0x81];
  let len = payload.len();
  if len < 126
    {
    frame.push(0x80 | len as u8);
    }
  else
    {
    frame.push(0x80 | 126);
    frame.extend_from_slice(&(len as u16).to_be_bytes());
    }
  frame.extend_from_slice(&mask);
  for (index, byte) in payload.bytes().enumerate()
    {
    frame.push(byte ^ mask[index % 4]);
    }
  frame
  }

#[tokio::test]
async fn limit_apiv2_first_frame()
  {
  let dir = scratch("apiv2-time");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.mp_first_line_seconds = 1;
  config.limits.pre_auth_per_listener = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let mut held = apiv2_upgrade(addr).await;
  expect_refused(addr).await;
  let mut buf = [0u8; 8];
  let started = std::time::Instant::now();
  let result = tokio::time::timeout(Duration::from_secs(3), held.read(&mut buf)).await;
  assert!(started.elapsed() < Duration::from_secs(3), "first frame held the slot");
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "{result:?}");
  let mut again = apiv2_upgrade(addr).await;
  again.shutdown().await.ok();
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_apiv2_line_bytes()
  {
  let dir = scratch("apiv2-bytes");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.mp_line_bytes = 64;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  let mut stream = apiv2_upgrade(addr).await;
  let frame = masked_text(&"A".repeat(80));
  stream.write_all(&frame).await.unwrap();
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "{result:?}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_pre_auth_per_listener_http()
  {
  let dir = scratch("pre-auth-http");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.pre_auth_per_listener = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let mut held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  expect_refused(addr).await;
  held.write_all(b"GET /api/v2/server HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n").await.unwrap();
  let mut buf = [0u8; 1024];
  let n = tokio::time::timeout(Duration::from_secs(2), held.read(&mut buf)).await.expect("response").expect("read");
  assert!(n > 0);
  let third = hold_until_accepted(addr, &server.lines, 2).await;
  expect_open(&third).await;
  drop(held);
  drop(third);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn trusted_proxy_caps_follow_the_client()
  {
  let dir = scratch("proxy-http");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()];
  config.limits.per_address_connections = 1;
  config.limits.per_address_per_second = 0;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let first = hold_until_accepted(addr, &server.lines, 1).await;
  let second = hold_until_accepted(addr, &server.lines, 2).await;
  expect_open(&first).await;
  expect_open(&second).await;
  drop(first);
  drop(second);
  let plain = "GET /api/v2/server HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
  let (_elapsed, body) = exchange(addr, plain).await;
  assert!(body.starts_with("HTTP/1.1 "), "{body}");
  assert!(!body.starts_with("HTTP/1.1 429") && !body.starts_with("HTTP/1.1 503"), "{body}");
  let forwarded = "GET /api/v2/server HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-For: 203.0.113.9\r\nConnection: close\r\n\r\n";
  let (_elapsed, body) = exchange(addr, forwarded).await;
  assert!(body.starts_with("HTTP/1.1 429"), "{body}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn process_fd_limit_warns_when_caps_exceed_it()
  {
  let dir = scratch("fd-limit");
  let mut config = base(&dir);
  config.limits.mp_connections = u64::MAX / 4;
  config.limits.mqtt_connections = u64::MAX / 4;
  config.limits.http_connections = u64::MAX / 4;
  config.limits.ws_connections = u64::MAX / 4;
  let server = test_start(config).await.unwrap();
  let lines = server.lines.lock().expect("lines").clone();
  let warned = lines.iter().any(|line| line.contains("is below"));
  let infinity = lines.iter().any(|line| line.contains(&format!("process fd limit {}", u64::MAX)));
  let unavailable = lines.iter().any(|line| line.contains("process fd limit unavailable"));
  assert!(warned || infinity || unavailable, "{lines:?}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn connection_panic_is_not_fatal()
  {
  let dir = scratch("panic-conn");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  let server = test_start(config).await.unwrap();
  server.handle.poke_connection_panic();
  let line = wait_log(&server.lines, |line| line.contains("task panicked")).await;
  assert!(line.contains("127.0.0.1"), "{line}");
  assert!(!server.handle.fatal());
  let addr = server.bound.http.expect("http");
  let (_elapsed, body) = exchange(addr, "GET /api/v2/server HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await;
  assert!(body.starts_with("HTTP/1.1 "), "{body}");
  finish(server, &dir).await;
  }

/// Stage 4 fuzzing stand-in for the vendored rmqtt codec (`third_party/rmqtt`
/// carries no fuzz target): bounded, deterministic pseudo-random packets on
/// the accept path our code owns — `cap_header` reads the fixed header and
/// refuses an over-cap remaining length, then `Dispatcher::mqtt` hands the
/// stream to `rmqtt::v3::process` / `rmqtt::v5::process`
/// (`crates/ovms-mqtt/src/broker.rs:764-775`). The SPEC §14 sentence is the
/// `80 80 80 7F` bomb, refused cleanly by `limit_mqtt_remaining_length_80_80_80_7f`
/// in `crates/ovms-mqtt/tests/mqtt/limits.rs:319`; this test drives the same
/// refusal plus neighbours of it, seeded so every run is identical. The
/// broker must never panic and must keep accepting afterwards.
///
/// Review 1, R1-14: the connect timeout is 30 s here, so a closure cannot be
/// the timeout; an over-cap packet must close within 500 ms and leave the
/// recorded `remaining length refused` / `packet too large` line. The
/// post-CONNECT phase lives in `fuzz_rmqtt_codec_after_connect_stays_up`.
#[tokio::test]
async fn fuzz_rmqtt_codec_bounded()
  {
  let dir = scratch("mqtt-fuzz");
  let mut config = base(&dir);
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.limits.mqtt_packet_bytes = 256 * 1024;
  config.limits.mqtt_connect_seconds = 30;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mqtt.expect("mqtt");
  let seen = server.lines.lock().expect("lines").len();

  // A small LCG keeps the packet stream deterministic across runs.
  let mut state: u64 = 0x2545_F491_4F6C_DD1D;
  let mut next = ||
    {
    state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (state >> 33) as usize
    };

  // Fixed headers that reach the codec: CONNECT, PUBLISH, SUBSCRIBE, DISCONNECT.
  let headers = [0x10u8, 0x30, 0x82, 0xe0];
  for round in 0..48
    {
    let mut packet = vec![headers[next() % headers.len()]];
    let mut over_cap = false;
    match next() % 5
      {
      0 =>
        {
        // A short, honest remaining length with a complete body.
        let declared = next() % 128;
        packet.push(declared as u8);
        packet.extend((0..declared).map(|_| (next() % 256) as u8));
        }
      1 =>
        {
        // The SPEC §14 bomb: `80 80 80 7F` declares ~254 MiB.
        packet.extend_from_slice(&[0x80, 0x80, 0x80, 0x7f]);
        over_cap = true;
        }
      2 =>
        {
        // Five continuation bytes: not an MQTT varint at all.
        packet.extend_from_slice(&[0x80, 0x80, 0x80, 0x80, 0x80]);
        over_cap = true;
        }
      3 =>
        {
        // Just over the 256 KiB packet cap.
        push_varint(&mut packet, 256 * 1024 + 1 + next() % 1024);
        over_cap = true;
        }
      _ =>
        {
        // An arbitrary length up to 4095, body complete.
        let declared = next() % 4096;
        push_varint(&mut packet, declared);
        packet.extend((0..declared).map(|_| (next() % 256) as u8));
        }
      }
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(&packet).await.expect("write");
    // R1-14: the refusal is the size rule, not the 30 s connect timeout —
    // an over-cap packet closes within 500 ms of the write.
    let started = std::time::Instant::now();
    let mut buf = [0u8; 64];
    let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
    if over_cap
      {
      let elapsed = started.elapsed();
      assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "round {round} kept an over-cap packet open: {result:?}");
      assert!(elapsed < Duration::from_millis(500), "round {round} took {elapsed:?} to refuse an over-cap packet");
      }
    drop(stream);
    }

  // The over-cap refusals left the recorded line (review 1, R1-14).
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let lines = server.lines.lock().expect("lines").clone();
    if lines.iter().skip(seen).any(|line| line.contains("remaining length refused") || line.contains("packet too large"))
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "no size-refusal line in {lines:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }

  // No connection task panicked and the broker still accepts.
  let lines = server.lines.lock().expect("lines").clone();
  assert!(!lines.iter().skip(seen).any(|line| line.contains("task panicked")), "{lines:?}");
  assert!(!server.handle.fatal());
  let probe = TcpStream::connect(addr).await.expect("still accepts");
  drop(probe);
  finish(server, &dir).await;
  }

/// Review 1, R1-14: after a good CONNECT the codec still refuses an
/// over-cap PUBLISH, SUBSCRIBE or UNSUBSCRIBE body by the size rule — the
/// connection closes or answers, never hangs to the connect timeout, and
/// the broker keeps accepting and never panics.
#[tokio::test]
async fn fuzz_rmqtt_codec_after_connect_stays_up()
  {
  let dir = scratch("mqtt-fuzz-post");
  let mut config = base(&dir);
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.limits.mqtt_packet_bytes = 256 * 1024;
  config.limits.mqtt_connect_seconds = 30;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mqtt.expect("mqtt");
  let seen = server.lines.lock().expect("lines").len();
  let user = server.handle.kernel().registry().create_user(&ovms_store::NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, "driver-pass-1", None, 0).await.expect("password");

  // A small LCG keeps the packet stream deterministic across runs.
  let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
  let mut next = ||
    {
    state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (state >> 33) as usize
    };

  for round in 0..24
    {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(&connect_packet(&format!("post{round}"), "driver", "driver-pass-1")).await.expect("connect write");
    let connack = tokio::time::timeout(Duration::from_secs(2), read_mqtt_packet(&mut stream)).await;
    match connack
      {
      Ok(Ok((0x20, body))) => assert_eq!(body.get(1).copied(), Some(0), "connack {body:02x?}"),
      other => panic!("round {round} no connack: {other:?}"),
      }
    // Random PUBLISH, SUBSCRIBE and UNSUBSCRIBE bodies. Half declare a
    // remaining length over the 256 KiB cap; the rest are arbitrary bodies
    // under it, complete or truncated.
    let mut saw_over = false;
    for _ in 0..4
      {
      let kind = [0x30u8, 0x82, 0xe0][next() % 3];
      let over = next() % 2 == 0;
      let declared = if over
        {
        256 * 1024 + 1 + next() % 1024
        }
      else
        {
        next() % 4096
        };
      let body_len = if over
        {
        0
        }
      else
        {
        declared
        };
      let mut packet = vec![kind];
      push_varint(&mut packet, declared);
      packet.extend((0..body_len).map(|_| (next() % 256) as u8));
      if stream.write_all(&packet).await.is_err()
        {
        break;
        }
      saw_over = saw_over || over;
      }
    // An over-cap body closes the connection by the size rule (review 1,
    // R1-14); a run of small packets may simply keep the session open.
    let mut buf = [0u8; 64];
    let result = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf)).await;
    if saw_over
      {
      assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "round {round} kept an over-cap body open: {result:?}");
      }
    drop(stream);
    }

  // No connection task panicked and the broker still accepts.
  let lines = server.lines.lock().expect("lines").clone();
  assert!(!lines.iter().skip(seen).any(|line| line.contains("task panicked")), "{lines:?}");
  assert!(!server.handle.fatal());
  let probe = TcpStream::connect(addr).await.expect("still accepts");
  drop(probe);
  finish(server, &dir).await;
  }

/// An MQTT 3.1.1 CONNECT with username and password, for the post-CONNECT
/// fuzz rounds.
fn connect_packet(id: &str, user: &str, pass: &str) -> Vec<u8>
  {
  let mut payload = mqtt_str_bytes(id);
  payload.extend(mqtt_str_bytes(user));
  payload.extend(mqtt_str_bytes(pass));
  let mut body = mqtt_str_bytes("MQTT");
  body.push(4);
  body.push(0x02 | 0x80 | 0x40);
  body.extend_from_slice(&60u16.to_be_bytes());
  body.extend(payload);
  mqtt_wrap(0x10, &body)
  }

/// An MQTT length-prefixed UTF-8 string field.
fn mqtt_str_bytes(text: &str) -> Vec<u8>
  {
  let mut out = vec![(text.len() >> 8) as u8, text.len() as u8];
  out.extend(text.as_bytes());
  out
  }

/// A complete MQTT packet: fixed header, varint remaining length, body.
fn mqtt_wrap(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  push_varint(&mut out, body.len());
  out.extend_from_slice(body);
  out
  }

/// Read one MQTT packet off a raw TCP stream.
async fn read_mqtt_packet(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)>
  {
  use tokio::io::AsyncReadExt as _;
  let mut head = [0u8; 1];
  stream.read_exact(&mut head).await?;
  let mut value = 0usize;
  let mut shift = 0;
  loop
    {
    let mut byte = [0u8; 1];
    stream.read_exact(&mut byte).await?;
    value += ((byte[0] & 0x7f) as usize) << shift;
    if byte[0] & 0x80 == 0
      {
      break;
      }
    shift += 7;
    assert!(shift < 28, "remaining length varint too long");
    }
  let mut body = vec![0u8; value];
  if value > 0
    {
    stream.read_exact(&mut body).await?;
    }
  Ok((head[0], body))
  }

/// Append an MQTT remaining-length varint to `packet`.
fn push_varint(packet: &mut Vec<u8>, mut value: usize)
  {
  loop
    {
    let mut byte = (value % 128) as u8;
    value /= 128;
    if value > 0
      {
      byte |= 0x80;
      }
    packet.push(byte);
    if value == 0
      {
      return;
      }
    }
  }

/// A fresh self-signed localhost certificate and key, in memory.
fn mint_cert() -> (String, String)
  {
  let signed = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("cert");
  (signed.cert.pem(), signed.signing_key.serialize_pem())
  }

/// A TLS connector that trusts the server's own self-signed chain.
fn tls_connector(pem: &str) -> tokio_rustls::TlsConnector
  {
  let mut roots = rustls::RootCertStore::empty();
  for cert in rustls_pemfile::certs(&mut pem.as_bytes())
    {
    roots.add(cert.expect("pem")).expect("root");
    }
  let provider = std::sync::Arc::new(crate::tls::ring_provider());
  let config = rustls::ClientConfig::builder_with_provider(provider)
    .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
    .expect("tls versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
  tokio_rustls::TlsConnector::from(Arc::new(config))
  }

/// A TLS handshake against the MP TLS listener; the error text comes back
/// so the reload test can keep going after a refused handshake.
async fn tls_handshake(addr: SocketAddr, pem: &str) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String>
  {
  let tcp = TcpStream::connect(addr).await.map_err(|err| err.to_string())?;
  let name = rustls::pki_types::ServerName::try_from("localhost").map_err(|err| err.to_string())?;
  tls_connector(pem).connect(name, tcp).await.map_err(|err| err.to_string())
  }

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn tls_reload_serves_the_new_cert_and_keeps_the_old_connection()
  {
  let _guard = crate::config::ENV_LOCK.lock().unwrap();
  let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
  for (key, _) in &saved
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  let dir = scratch("tls-reload");
  let (cert_a, key_a) = mint_cert();
  let chain = dir.join("chain.pem");
  let key = dir.join("key.pem");
  std::fs::write(&chain, &cert_a).unwrap();
  std::fs::write(&key, &key_a).unwrap();
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(&chain, mode.clone()).unwrap();
    std::fs::set_permissions(&key, mode).unwrap();
    }
  let mut config = base(&dir);
  config.tls.chain_file = chain.display().to_string();
  config.tls.key_file = key.display().to_string();
  config.v2.tls_listen = "127.0.0.1:0".to_string();
  config.limits.mp_first_line_seconds = 30;
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(&config).expect("toml")).unwrap();
  let server = match test_start_file(path).await
    {
    Ok(server) => server,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("start failed: {err}");
      }
    };
  let addr = server.bound.mp_tls.expect("tls");
  let mut old = match tls_handshake(addr, &cert_a).await
    {
    Ok(stream) => stream,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("first handshake: {err}");
      }
    };
  let (cert_b, key_b) = mint_cert();
  std::fs::write(&chain, &cert_b).unwrap();
  std::fs::write(&key, &key_b).unwrap();
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(&chain, mode.clone()).unwrap();
    std::fs::set_permissions(&key, mode).unwrap();
    }
  if let Err(err) = server.handle.reload()
    {
    restore_env(&saved);
    panic!("reload: {err}");
    }
  if let Err(err) = tls_handshake(addr, &cert_b).await
    {
    restore_env(&saved);
    panic!("new cert was not served: {err}");
    }
  assert!(tls_handshake(addr, &cert_a).await.is_err(), "old cert still accepted");
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_millis(300), old.read(&mut buf)).await;
  assert!(result.is_err(), "existing connection closed: {result:?}");
  assert_eq!(server.stop().await, 0);
  restore_env(&saved);
  let _ = std::fs::remove_dir_all(&dir);
  }

/// Restore the `OVMS_*` environment to its pre-test state; call on every
/// exit path of the `test_start_file` tests so a panic cannot leak env vars
/// into other tests.
fn restore_env(saved: &[(String, String)])
  {
  for (key, _) in std::env::vars().filter(|(key, _)| key.starts_with("OVMS_"))
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  for (key, value) in saved
    {
    unsafe
      {
      std::env::set_var(key, value);
      }
    }
  }

/// A config with the HTTP listener open and the WS time-out limits relaxed
/// (30 s) so only the limit under test binds.
fn ws_config(dir: &Path) -> Config
  {
  let mut config = base(dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.limits.ws_ping_seconds = 30;
  config.limits.ws_idle_seconds = 30;
  config.limits.ws_hello_seconds = 10;
  config.limits.write_seconds = 120;
  config
  }

/// Open a masked client WebSocket on `/api/v2/ws` (JSON-RPC subprotocol),
/// with `extra` raw header lines; `Err` carries the whole refusal response.
async fn ws_open(addr: SocketAddr, extra: &str) -> Result<TcpStream, String>
  {
  let mut stream = TcpStream::connect(addr).await.map_err(|err| err.to_string())?;
  let host = addr.to_string();
  let request = format!("GET /api/v2/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: ovms.jsonrpc.v1\r\n{extra}\r\n");
  stream.write_all(request.as_bytes()).await.map_err(|err| err.to_string())?;
  let headers = read_http_headers(&mut stream).await;
  if headers.starts_with("HTTP/1.1 101")
    {
    Ok(stream)
    }
  else
    {
    let length = headers.lines().find_map(|line|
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
    let mut body = vec![0u8; length];
    if length > 0
      {
      tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut body)).await.expect("time").expect("body");
      }
    Err(format!("{headers}{}", String::from_utf8_lossy(&body)))
    }
  }

/// Read an HTTP response head byte by byte until the blank line.
async fn read_http_headers(stream: &mut TcpStream) -> String
  {
  let mut buf = Vec::new();
  let mut byte = [0u8; 1];
  loop
    {
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut byte)).await.expect("time").expect("read");
    buf.push(byte[0]);
    if buf.ends_with(b"\r\n\r\n")
      {
      break;
      }
    assert!(buf.len() < 8192);
    }
  String::from_utf8(buf).expect("headers")
  }

/// A masked client WebSocket frame of the given opcode.
fn masked(opcode: u8, payload: &[u8]) -> Vec<u8>
  {
  let mut out = vec![0x80 | opcode];
  let len = payload.len();
  if len < 126
    {
    out.push(0x80 | len as u8);
    }
  else if len <= 65535
    {
    out.push(0x80 | 126);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    }
  else
    {
    out.push(0x80 | 127);
    out.extend_from_slice(&(len as u64).to_be_bytes());
    }
  let mask = [9u8, 8, 7, 6];
  out.extend_from_slice(&mask);
  for (index, byte) in payload.iter().enumerate()
    {
    out.push(byte ^ mask[index % 4]);
    }
  out
  }

/// Read one server WebSocket frame; returns (opcode, payload).
async fn ws_frame(stream: &mut (impl AsyncRead + Unpin)) -> (u8, Vec<u8>)
  {
  let mut head = [0u8; 2];
  tokio::time::timeout(Duration::from_secs(4), stream.read_exact(&mut head)).await.expect("time").expect("head");
  let opcode = head[0] & 0x0f;
  let mut len = (head[1] & 0x7f) as usize;
  if len == 126
    {
    let mut ext = [0u8; 2];
    stream.read_exact(&mut ext).await.expect("len");
    len = u16::from_be_bytes(ext) as usize;
    }
  else if len == 127
    {
    let mut ext = [0u8; 8];
    stream.read_exact(&mut ext).await.expect("len");
    len = u64::from_be_bytes(ext) as usize;
    }
  let mut payload = vec![0u8; len];
  if len > 0
    {
    stream.read_exact(&mut payload).await.expect("payload");
    }
  (opcode, payload)
  }

/// The close code out of a CLOSE frame payload (0 when the code is absent).
fn frame_close(payload: &[u8]) -> u16
  {
  if payload.len() < 2
    {
    return 0;
    }
  u16::from_be_bytes([payload[0], payload[1]])
  }

/// Read frames until the server closes with `code`; anything else is skipped.
async fn until_close(stream: &mut TcpStream, code: u16)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "waiting for close {code}");
    let (opcode, payload) = ws_frame(stream).await;
    if opcode == 8
      {
      assert_eq!(frame_close(&payload), code, "{payload:?}");
      return;
      }
    }
  }

/// An anonymous `session.hello` frame.
fn hello_frame() -> Vec<u8>
  {
  masked(1, br#"{"jsonrpc":"2.0","id":1,"method":"session.hello","params":{"api_version":1}}"#)
  }

/// A `session.hello` frame carrying a bearer token.
fn hello_token(token: &str) -> Vec<u8>
  {
  let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"session.hello","params":{{"api_version":1,"token":"{token}"}}}}"#);
  masked(1, body.as_bytes())
  }

/// Create the user `driver` (password `driver-pass-1`) and mint a read JWT
/// for them.
async fn driver_token(server: &Running) -> String
  {
  let user = server.handle.kernel().registry().create_user(&ovms_store::NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, "driver-pass-1", None, 0).await.expect("password");
  server.handle.auth().issue_jwt("driver", "read").expect("jwt").expose().to_string()
  }

#[tokio::test]
async fn limit_ws_connections()
  {
  let dir = scratch("ws-conn");
  let mut config = ws_config(&dir);
  config.limits.ws_connections = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let held = ws_open(addr, "").await.expect("first");
  let refused = ws_open(addr, "").await.expect_err("second");
  assert!(refused.starts_with("HTTP/1.1 503"), "{refused}");
  assert!(refused.to_ascii_lowercase().contains("content-type: application/problem+json"), "{refused}");
  assert!(refused.contains("\"code\":\"unavailable\""), "{refused}");
  drop(held);
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_hello_seconds()
  {
  let dir = scratch("ws-hello");
  let mut config = ws_config(&dir);
  config.limits.ws_hello_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let mut stream = ws_open(addr, "").await.expect("open");
  until_close(&mut stream, 4408).await;
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_inbound_bytes()
  {
  let dir = scratch("ws-in");
  let mut config = ws_config(&dir);
  config.limits.ws_inbound_bytes = 64;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let mut stream = ws_open(addr, "").await.expect("open");
  stream.write_all(&masked(1, &[b'{'; 80])).await.expect("write");
  until_close(&mut stream, 1009).await;
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_outbound_bytes()
  {
  let dir = scratch("ws-out");
  let mut config = ws_config(&dir);
  config.limits.ws_outbound_bytes = 32;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, "").await.expect("open");
  stream.write_all(&hello_token(&token)).await.expect("hello");
  until_close(&mut stream, 1009).await;
  finish(server, &dir).await;
  }

// Filling the outbound queue needs a tiny SO_RCVBUF. Windows ignores that
// option, so the close-4429 assertion cannot be made to trip there.
#[cfg(unix)]
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn limit_ws_outbound_queue_bytes()
  {
  let _gate = ws_flood_gate().lock().await;
  let dir = scratch("ws-queue");
  let mut config = ws_config(&dir);
  config.limits.ws_outbound_queue_bytes = 2 * 1024 * 1024;
  config.limits.ws_outbound_bytes = 8192;
  // The flood below keeps the socket fed while this end never reads, so
  // the idle and ping clocks must not race the queue-over close on a
  // loaded machine.
  config.limits.ws_idle_seconds = 3600;
  config.limits.ws_ping_seconds = 3600;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, "").await.expect("open");
  #[cfg(unix)]
  shrink_recv(&stream);
  stream.write_all(&hello_token(&token)).await.expect("hello");
  let call = masked(1, br#"{"jsonrpc":"2.0","id":2,"method":"me.get","params":{}}"#);
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  // The queue only backs up while this end does not read, so the fill is
  // watched from the write side: once the queue passes its cap the server
  // stops reading, and the flood's writes then stall in the kernel
  // buffers. The stall moment therefore bounds the queue-over moment from
  // above; the close fires `QUEUE_OVER` (30 s) after the queue went over
  // and its frame has a 15 s send window, so reading 30 s after the writes
  // went quiet lands inside that window on a loaded machine too.
  let written = Arc::new(AtomicU64::new(0));
  let progress = Arc::clone(&written);
  let writer = tokio::spawn(async move
    {
    for _ in 0..1_000_000
      {
      if write.write_all(&call).await.is_err()
        {
        break;
        }
      progress.fetch_add(1, Ordering::Relaxed);
      }
    });
  let overall = tokio::time::Instant::now() + Duration::from_secs(420);
  let mut texts = 0u32;
  let closed = loop
    {
    // Wait until the writes have been quiet for 4 s with at least 1 000
    // calls gone out. The kernel buffers between here and the broker hold
    // well under that, so quiet means the broker has stopped reading —
    // which only happens once the queue is over its cap.
    let mut last = 0u64;
    let mut last_move = tokio::time::Instant::now();
    let stalled_at = loop
      {
      tokio::time::sleep(Duration::from_millis(50)).await;
      let now = written.load(Ordering::Relaxed);
      if now != last
        {
        last = now;
        last_move = tokio::time::Instant::now();
        }
      if last_move.elapsed() >= Duration::from_secs(4) && last >= 1_000
        {
        break last_move;
        }
      assert!(tokio::time::Instant::now() < overall, "the flood never stalled: {last} calls written, writer done {}", writer.is_finished());
      };
    // QUEUE_OVER runs from the moment the queue went over, which is at or
    // before the stall, so the close frame is due now.
    tokio::time::sleep_until(stalled_at + Duration::from_secs(30)).await;
    let window = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut saw_close = None;
    while tokio::time::Instant::now() < window
      {
      match ws_frame_by(&mut read, window).await
        {
        Ok((8, payload)) =>
          {
          saw_close = Some(frame_close(&payload));
          break;
          }
        Ok((1, _)) => texts += 1,
        Ok(_) =>
          {
          }
        // The close frame cannot pass the full kernel buffers of an end that
        // did not read, so on Linux the server drops the socket after the
        // frame's send window and this end sees `dropped`. The idle and ping
        // clocks are off: only the queue can end this socket.
        Err(err) if dropped(&err) =>
          {
          saw_close = Some(4429);
          break;
          }
        Err(_) => break,
        }
      }
    if let Some(code) = saw_close
      {
      break code;
      }
    // A quiet write can also mean the broker was merely slow to schedule;
    // the drain above freed the queue again, so watch for the next stall.
    assert!(tokio::time::Instant::now() < overall, "the queue-over close never came: texts {texts} written {}", written.load(Ordering::Relaxed));
    };
  assert_eq!(closed, 4429, "texts {texts} written {}", written.load(Ordering::Relaxed));
  finish(server, &dir).await;
  }

/// Shrink the socket's receive buffer, so the server's outbound queue backs
/// up in this process's kernel buffer and the over-queue close can trip.
#[cfg(unix)]
fn shrink_recv(stream: &TcpStream)
  {
  use std::os::fd::AsRawFd;
  let fd = stream.as_raw_fd();
  let size: libc::c_int = 1024;
  unsafe
    {
    libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, &size as *const libc::c_int as *const libc::c_void, std::mem::size_of_val(&size) as libc::socklen_t);
    }
  }

#[tokio::test]
async fn limit_ws_calls()
  {
  let dir = scratch("ws-calls");
  let mut config = ws_config(&dir);
  config.limits.ws_calls = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, &format!("Authorization: Bearer {token}\r\n")).await.expect("open");
  stream.write_all(&hello_frame()).await.expect("hello");
  let _ = ws_frame(&mut stream).await;
  // One write, so that the calls overlap: with two writes a fast machine
  // answers the first call before the second arrives.
  let calls: Vec<u8> = (2..22)
    .flat_map(|id| masked(1, format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"me.get","params":{{}}}}"#).as_bytes()))
    .collect();
  stream.write_all(&calls).await.expect("calls");
  let mut saw_limit = false;
  for _ in 0..20
    {
    let (opcode, payload) = ws_frame(&mut stream).await;
    if opcode == 1
      {
      let text = String::from_utf8_lossy(&payload);
      if text.contains("429")
        {
        saw_limit = true;
        }
      }
    }
  assert!(saw_limit, "every overlapping call was accepted");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_subscriptions()
  {
  let dir = scratch("ws-subs");
  let mut config = ws_config(&dir);
  config.limits.ws_subscriptions = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, &format!("Authorization: Bearer {token}\r\n")).await.expect("open");
  stream.write_all(&hello_frame()).await.expect("hello");
  let _ = ws_frame(&mut stream).await;
  let first = masked(1, br#"{"jsonrpc":"2.0","id":2,"method":"subscription.create","params":{"method":"me.get","params":{}}}"#);
  let second = masked(1, br#"{"jsonrpc":"2.0","id":3,"method":"subscription.create","params":{"method":"me.get","params":{}}}"#);
  stream.write_all(&first).await.expect("first");
  let (opcode, payload) = ws_frame(&mut stream).await;
  assert_eq!(opcode, 1);
  assert!(String::from_utf8_lossy(&payload).contains("\"subscription\""), "{}", String::from_utf8_lossy(&payload));
  stream.write_all(&second).await.expect("second");
  let (opcode, payload) = ws_frame(&mut stream).await;
  assert_eq!(opcode, 1);
  let text = String::from_utf8_lossy(&payload);
  assert!(text.contains("429"), "{text}");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_ping_seconds()
  {
  let dir = scratch("ws-ping");
  let mut config = ws_config(&dir);
  config.limits.ws_ping_seconds = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, "").await.expect("open");
  stream.write_all(&hello_token(&token)).await.expect("hello");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  let mut saw_ping = false;
  while tokio::time::Instant::now() < deadline
    {
    let (opcode, _) = ws_frame(&mut stream).await;
    if opcode == 9
      {
      saw_ping = true;
      break;
      }
    }
  assert!(saw_ping, "no ping");
  finish(server, &dir).await;
  }

#[tokio::test]
async fn limit_ws_idle_seconds()
  {
  let dir = scratch("ws-idle");
  let mut config = ws_config(&dir);
  config.limits.ws_idle_seconds = 1;
  config.limits.ws_ping_seconds = 30;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, "").await.expect("open");
  stream.write_all(&hello_token(&token)).await.expect("hello");
  until_close(&mut stream, 1001).await;
  finish(server, &dir).await;
  }

/// Review 4, F3: the 7-day purge follows the live verification mode. An
/// account registered under `optional`, signed in, and owning a vehicle
/// survives a flip to `required` and a back-dated sweep. A never-verified
/// self-registration from `required` mode, with no vehicle, is purged, and
/// the log names it.
#[tokio::test]
async fn purge_respects_live_mode_and_vehicles()
  {
  let dir = scratch("purge");
  let mut config = base(&dir);
  config.auth.email_verification = crate::config::EmailVerification::Optional;
  let server = test_start(config).await.expect("start");
  let kernel = server.handle.kernel();
  let day = 24 * 60 * 60 * 1000;
  let old = ovms_store::unix_ms() - 8 * day;
  let gina = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "gina".to_string(),
    email: Some("gina@example.test".to_string()),
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: old,
    }).await.expect("gina");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("GINACAR", "vehicle-pass").expect("seal");
  kernel.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "GINACAR".to_string(),
    owner_id: gina.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: old,
      phone: String::new(),
    }).await.expect("the vehicle");
  let stale = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "stale".to_string(),
    email: Some("stale@example.test".to_string()),
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: old,
    }).await.expect("stale");
  // The mode flips to required. The sweep still lists both accounts.
  let mut flipped = server.handle.config();
  flipped.auth.email_verification = crate::config::EmailVerification::Required;
  server.handle.set_config(flipped);
  let counts = server.handle.core().sweep(ovms_store::unix_ms()).await.expect("sweep");
  assert!(counts.unverified_user_ids.contains(&gina.id), "gina is due by age");
  assert!(counts.unverified_owns_vehicle[counts.unverified_user_ids.iter().position(|id| *id == gina.id).expect("gina")], "gina owns a vehicle");
  crate::stores::apply_unverified_purge(&kernel, server.handle.config().auth.email_verification, &counts).await;
  assert!(kernel.registry().user("gina").is_some(), "an account that owns a vehicle survives the flip");
  assert!(kernel.registry().vehicle("GINACAR").is_some(), "the vehicle survives with its owner");
  assert!(kernel.registry().user("stale").is_none(), "a never-verified required-mode account with no vehicle is purged");
  assert!(matches!(server.handle.core().get_user(stale.id).await, Err(ovms_store::StoreError::NotFound)), "the row is gone");
  finish(server, &dir).await;
  }

/// Round A5-3: the 7-day purge goes through the same account-removal
/// cascade as `user.delete` and `me.delete`, so the vehicle, its history
/// rows and its live keys die with the account. The sweep's counts are
/// taken before the vehicle exists (a vehicle owner is skipped), so the
/// purge still runs and the shared cascade does the work a raw store
/// delete would have left behind.
#[tokio::test]
async fn sweeper_uses_the_same_cascade()
  {
  let dir = scratch("purge-cascade");
  let mut config = base(&dir);
  config.history.backend = crate::config::HistoryBackend::Sqlite;
  // The server's own retention task sweeps at startup; with the default
  // `required` mode it could purge the fixture first. The test passes
  // `required` to `apply_unverified_purge` itself.
  config.auth.email_verification = crate::config::EmailVerification::Optional;
  let server = test_start(config).await.expect("start");
  let kernel = server.handle.kernel();
  let day = 24 * 60 * 60 * 1000;
  let old = ovms_store::unix_ms() - 8 * day;
  let ghost = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "ghost".to_string(),
    email: Some("ghost@example.test".to_string()),
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: old,
    }).await.expect("ghost");
  // The sweep lists the account with no vehicle. The live mode stays
  // `optional`, so the server's own daily purge never races this test; the
  // mode is an argument of `apply_unverified_purge`, and the test passes
  // `required` to it directly.
  let counts = server.handle.core().sweep(ovms_store::unix_ms()).await.expect("sweep");
  let index = counts.unverified_user_ids.iter().position(|id| *id == ghost.id).expect("ghost is due");
  assert!(!counts.unverified_owns_vehicle[index], "the account owns no vehicle yet");
  // Now the account gets a vehicle, live metrics and history rows.
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("GHOSTCAR", "vehicle-pass").expect("seal");
  kernel.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "GHOSTCAR".to_string(),
    owner_id: ghost.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: old,
      phone: String::new(),
    }).await.expect("the vehicle");
  let now = ovms_store::unix_ms();
  assert!(kernel.apply(ovms_core::Change::Metric
    {
    username: "ghost".to_string(),
    vehicle: "GHOSTCAR".to_string(),
    path: "v/b/soc".to_string(),
    value: "50".to_string(),
    source: ovms_core::Source::Server,
    updated: now,
    }).is_ok(), "the live metric is held");
  kernel.history().append(&ovms_store::NewHistory
    {
    vehicle_id: "GHOSTCAR".to_string(),
    record_type: "D".to_string(),
    record_number: 1,
    timestamp: now,
    lifetime: 86_400,
    expires_at: now + 86_400_000,
    data: "1,2,3".to_string(),
    subtype: None,
    }).await.expect("history row");
  // The purge with the stale counts removes everything through the cascade.
  crate::stores::apply_unverified_purge(&kernel, crate::config::EmailVerification::Required, &counts).await;
  assert!(kernel.registry().user("ghost").is_none(), "the account is purged");
  assert!(kernel.registry().vehicle("GHOSTCAR").is_none(), "the vehicle is purged");
  assert!(matches!(server.handle.core().get_user(ghost.id).await, Err(ovms_store::StoreError::NotFound)), "the row is gone");
  assert!(kernel.live().metrics("ghost", "GHOSTCAR").is_empty(), "the live keys are purged");
  assert!(!kernel.live().contains("ovms/ghost/GHOSTCAR/metric/v/b/soc"), "the topic is purged");
  let rows = kernel.history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "GHOSTCAR".to_string(),
    record_type: None,
    from: None,
    to: None,
    now,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert!(rows.is_empty(), "the history rows are gone");
  finish(server, &dir).await;
  }

/// SPEC §9.1: a failed HistoryStore delete is one ERROR line and the answer
/// stays `204`; the core rows are gone either way, and the history rows
/// expire at their lifetime. The `fail_history_deletes` test hook forces the
/// failure.
#[tokio::test]
async fn delete_history_failure_still_204_and_logs_error()
  {
  let dir = scratch("history-fail");
  let mut config = base(&dir);
  config.http.listen = "127.0.0.1:0".to_string();
  config.history.backend = crate::config::HistoryBackend::Sqlite;
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let kernel = server.handle.kernel();
  // A fresh admin calls the operation through HTTP.
  let boss = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "boss".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("boss");
  server.handle.auth().set_password(&boss, "boss-pass-01", None, 0).await.expect("boss password");
  let gone = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "gone".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("gone");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("GONECAR", "vehicle-pass").expect("seal");
  kernel.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "GONECAR".to_string(),
    owner_id: gone.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: ovms_store::unix_ms(),
      phone: String::new(),
    }).await.expect("the vehicle");
  let now = ovms_store::unix_ms();
  kernel.history().append(&ovms_store::NewHistory
    {
    vehicle_id: "GONECAR".to_string(),
    record_type: "D".to_string(),
    record_number: 1,
    timestamp: now,
    lifetime: 86_400,
    expires_at: now + 86_400_000,
    data: "1,2,3".to_string(),
    subtype: None,
    }).await.expect("history row");
  let body = r#"{"username":"boss","password":"boss-pass-01"}"#;
  let login = http_call(http, &format!("POST /api/v2/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await;
  let token = login.lines().rev().find_map(|line|
    {
    let trimmed = line.trim();
    trimmed.strip_prefix("{\"access_token\":\"").map(|rest| rest.split('"').next().unwrap_or("").to_string())
    })
    .filter(|token| !token.is_empty())
    .unwrap_or_else(|| panic!("admin login: {login}"));
  // The hook holds the history rows.
  kernel.fail_history_deletes(true);
  let answer = http_call(http, &format!("DELETE /api/v2/users/gone HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")).await;
  assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
  // The core rows are gone; the history rows stay until their lifetime.
  assert!(matches!(server.handle.core().get_user(gone.id).await, Err(ovms_store::StoreError::NotFound)), "the user row is gone");
  assert!(kernel.registry().vehicle("GONECAR").is_none(), "the vehicle is gone");
  let rows = kernel.history().query(&ovms_store::HistoryFilter
    {
    vehicle_id: "GONECAR".to_string(),
    record_type: None,
    from: None,
    to: None,
    now,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 1, "the failed delete leaves the history row");
  // Exactly one ERROR line names the failure.
  let errors = server.lines.lock().expect("lines").iter().filter(|line| line.contains(" ERROR core ") && line.contains("history delete failed")).count();
  assert_eq!(errors, 1, "one ERROR line, not {errors}");
  finish(server, &dir).await;
  }

/// One plain HTTP call over a fresh connection; the whole response comes back.
async fn http_call(addr: SocketAddr, head: &str) -> String
  {
  use tokio::io::AsyncReadExt;
  let mut stream = TcpStream::connect(addr).await.expect("connect");
  stream.write_all(format!("{head}\r\n").as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  let _ = tokio::time::timeout(std::time::Duration::from_secs(10), stream.read_to_end(&mut buf)).await.expect("read");
  String::from_utf8_lossy(&buf).into_owned()
  }

/// An MP module session over the plaintext-listener scheme `0` handshake,
/// for the history tests below.
struct MpLink
  {
  read: tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>,
  write: tokio::net::tcp::OwnedWriteHalf,
  channel: Option<ovms_v2::Channel>,
  }

/// MP-C 0 login as a module, complete the MP-S 0 scheme-`0` handshake, and
/// return the encrypted channel.
async fn module_login(addr: SocketAddr, vehicle: &str, password: &str) -> MpLink
  {
  use tokio::io::AsyncBufReadExt;
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  let mut link = MpLink
    {
    read: tokio::io::BufReader::new(read),
    write,
    channel: None,
    };
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = ovms_v2::digest_b64(password, &token).expect("digest");
  let line = format!("MP-C 0 {token} {digest} {vehicle}\r\n");
  link.write.write_all(line.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  tokio::time::timeout(Duration::from_secs(3), link.read.read_until(b'\n', &mut buf)).await.expect("time").expect("welcome");
  let text = String::from_utf8_lossy(&buf);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(ovms_v2::Channel::encrypted(password, &server_token, &token).expect("channel"));
  link
  }

impl MpLink
  {
  /// Send one encrypted record of the given type over the module channel.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.write.write_all(&bytes).await.expect("write");
    }
  }

/// Send one `H` record and wait for its stored row; the row's `lifetime`
/// comes back.
async fn stored_lifetime(server: &Running, module: &mut MpLink, record_type: &str, lifetime: i64) -> i64
  {
  module.say(b'H', format!("{record_type},1,{lifetime},payload").as_bytes()).await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = server.handle.kernel().history().query(&ovms_store::HistoryFilter
      {
      vehicle_id: "DEMO".to_string(),
      record_type: Some(record_type.to_string()),
      from: None,
      to: None,
      now: ovms_store::unix_ms(),
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("query");
    if let Some(row) = rows.into_iter().next()
      {
      return row.lifetime;
      }
    assert!(tokio::time::Instant::now() < deadline, "the {record_type} row never landed");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// SPEC §7.5, §14: the history lifetime clamp. A record with a 10-year
/// lifetime is stored with `history.max_lifetime_days`; `0` means no clamp
/// and keeps the lifetime; a reload changes the clamp without a restart.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn history_lifetime_is_clamped()
  {
  let _guard = crate::config::ENV_LOCK.lock().unwrap();
  let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
  for (key, _) in &saved
    {
    unsafe
      {
      std::env::remove_var(key);
      }
    }
  let dir = scratch("history-clamp");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.history.backend = crate::config::HistoryBackend::Sqlite;
  let path = dir.join("ovms-server-x.toml");
  std::fs::write(&path, toml::to_string(&config).expect("toml")).unwrap();
  let server = match test_start_file(path.clone()).await
    {
    Ok(server) => server,
    Err(err) =>
      {
      restore_env(&saved);
      panic!("start failed: {err}");
      }
    };
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&ovms_store::NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("user");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", "carpass12").expect("seal");
  kernel.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: ovms_store::unix_ms(),
      phone: String::new(),
    }).await.expect("vehicle");
  let mut module = module_login(server.bound.mp.expect("mp"), "DEMO", "carpass12").await;
  let decade = 10 * 365 * 86_400;
  // The default clamp of 365 days applies at use time.
  let stored = stored_lifetime(&server, &mut module, "clampdef", decade).await;
  assert_eq!(stored, 365 * 86_400, "the 10-year lifetime is clamped to the default");
  // `0` means no clamp. The reload applies without a restart.
  let text = std::fs::read_to_string(&path).unwrap();
  std::fs::write(&path, text.replace("max_lifetime_days = 365", "max_lifetime_days = 0")).unwrap();
  server.handle.reload().expect("the clamp 0 reload applies");
  let stored = stored_lifetime(&server, &mut module, "keep0", decade).await;
  assert_eq!(stored, decade, "0 keeps the 10-year lifetime");
  // A reload to 1 day clamps again.
  let text = std::fs::read_to_string(&path).unwrap();
  std::fs::write(&path, text.replace("max_lifetime_days = 0", "max_lifetime_days = 1")).unwrap();
  server.handle.reload().expect("the clamp 1 reload applies");
  let stored = stored_lifetime(&server, &mut module, "clamp1", decade).await;
  assert_eq!(stored, 86_400, "the reload clamps to 1 day without a restart");
  assert_eq!(server.stop().await, 0);
  restore_env(&saved);
  let _ = std::fs::remove_dir_all(&dir);
  }

/// D28 (SPEC §8.1, review SCL-07/CON-3): with the listener's pre-auth pool
/// over half full, the first-line deadline is
/// `mp_first_line_seconds_busy` (1 s here) instead of
/// `mp_first_line_seconds` (3 s here). The normal path runs first: under
/// half full a slow client outlasts the busy wait, so the full wait is what
/// governs.
#[tokio::test]
async fn limit_mp_first_line_seconds_busy()
  {
  let dir = scratch("mp-busy");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.pre_auth_per_listener = 4;
  config.limits.mp_first_line_seconds = 3;
  config.limits.mp_first_line_seconds_busy = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  // Normal path: one of four slots held — under half full. A slow client
  // outlasts the 1 s busy wait, so the full 3 s wait is what governs.
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  let started = std::time::Instant::now();
  let mut probe = TcpStream::connect(addr).await.expect("connect");
  tokio::time::sleep(Duration::from_millis(1500)).await;
  expect_open(&probe).await;
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_secs(4), probe.read(&mut buf)).await;
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "expected the full-wait close, got {result:?}");
  assert!(started.elapsed() >= Duration::from_millis(2500), "under half full the full wait applies: {:?}", started.elapsed());
  drop(probe);
  // Above half full: three of four slots held. A slow client is closed
  // after the 1 s busy wait.
  let second = hold_until_accepted(addr, &server.lines, 2).await;
  let third = hold_until_accepted(addr, &server.lines, 3).await;
  let started = std::time::Instant::now();
  let mut probe = TcpStream::connect(addr).await.expect("connect");
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_millis(2500), probe.read(&mut buf)).await;
  let elapsed = started.elapsed();
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "expected the busy close, got {result:?}");
  assert!(elapsed >= Duration::from_millis(700), "the close came too early for the busy wait: {elapsed:?}");
  assert!(elapsed < Duration::from_millis(2500), "above half full the busy wait applies: {elapsed:?}");
  drop(probe);
  drop(held);
  drop(second);
  drop(third);
  finish(server, &dir).await;
  }

/// D28 (SPEC §8.1): the same decision, both halves in one test — under a
/// half-full pool the slow client gets the full wait, above it the busy
/// wait closes it.
#[tokio::test]
async fn busy_pool_shortens_first_line_deadline()
  {
  let dir = scratch("mp-busy-both");
  let mut config = base(&dir);
  config.v2.listen = "127.0.0.1:0".to_string();
  config.limits.pre_auth_per_listener = 4;
  config.limits.mp_first_line_seconds = 3;
  config.limits.mp_first_line_seconds_busy = 1;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.mp.expect("mp");
  // Under half full: the probe outlasts the busy wait.
  let held = hold_until_accepted(addr, &server.lines, 1).await;
  expect_open(&held).await;
  let probe = TcpStream::connect(addr).await.expect("connect");
  tokio::time::sleep(Duration::from_millis(1500)).await;
  expect_open(&probe).await;
  drop(probe);
  // Above half full: the probe is closed after the busy wait.
  let second = hold_until_accepted(addr, &server.lines, 2).await;
  let third = hold_until_accepted(addr, &server.lines, 3).await;
  let started = std::time::Instant::now();
  let mut probe = TcpStream::connect(addr).await.expect("connect");
  let mut buf = [0u8; 8];
  let result = tokio::time::timeout(Duration::from_millis(2500), probe.read(&mut buf)).await;
  let elapsed = started.elapsed();
  assert!(matches!(result, Ok(Ok(0)) | Ok(Err(_))), "expected the busy close, got {result:?}");
  assert!(elapsed < Duration::from_millis(2500), "above half full the busy wait applies: {elapsed:?}");
  drop(probe);
  drop(held);
  drop(second);
  drop(third);
  finish(server, &dir).await;
  }

/// Read the flooded socket until the server closes it over the global cap.
/// The close is 4429. The server drops the socket with calls of the flood
/// still unread, and Linux then sends a reset that can discard the close
/// frame, so a reset counts too, and so does the end of the stream, which is
/// what this half reads when the writing half met the reset first. Nothing
/// else can end the socket within these 25 s: the idle and ping clocks are
/// off and the per-connection cap waits 30 s.
#[cfg(unix)]
async fn over_total_closed(read: &mut tokio::net::tcp::OwnedReadHalf)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
  loop
    {
    match ws_frame_by(read, deadline).await
      {
      Ok((8, payload)) =>
        {
        assert_eq!(frame_close(&payload), 4429, "the over-cap connection is closed with 4429");
        return;
        }
      Ok(_) =>
        {
        }
      Err(err) =>
        {
        assert!(dropped(&err), "the over-cap connection is closed: {err}");
        return;
        }
      }
    }
  }

/// Whether the server dropped the socket: a reset, or the end of the stream
/// when the writing half took the reset.
#[cfg(unix)]
fn dropped(err: &std::io::Error) -> bool
  {
  matches!(err.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::UnexpectedEof)
  }

/// One server WebSocket frame before `deadline`; `TimedOut` after it.
#[cfg(unix)]
async fn ws_frame_by(stream: &mut tokio::net::tcp::OwnedReadHalf, deadline: tokio::time::Instant) -> std::io::Result<(u8, Vec<u8>)>
  {
  let frame = async
    {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await?;
    let mut len = u64::from(head[1] & 0x7f);
    if len == 126
      {
      len = u64::from(stream.read_u16().await?);
      }
    else if len == 127
      {
      len = stream.read_u64().await?;
      }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).await?;
    Ok((head[0] & 0x0f, payload))
    };
  tokio::time::timeout_at(deadline, frame).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
  }

/// The WS flood tests hold one gate: they share the process-wide global
/// outbound counter (D32), so two floods running at once would count each
/// other's bytes.
#[cfg(unix)]
fn ws_flood_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

/// D32 (SPEC §14, review SCL-14): the global outbound cap. A reading client
/// keeps working while a non-reading client is closed with 4429 once the
/// total of all connections' queued outbound bytes goes over
/// `ws_outbound_total_bytes`. Windows ignores the socket options the flood
/// relies on, so the test runs where the close can be made to trip.
#[cfg(unix)]
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn ws_outbound_total_cap()
  {
  let _gate = ws_flood_gate().lock().await;
  let dir = scratch("ws-total-cap");
  let mut config = ws_config(&dir);
  config.limits.ws_outbound_total_bytes = 256 * 1024;
  // The per-connection cap sits above the total, so only the total binds.
  config.limits.ws_outbound_queue_bytes = 8 * 1024 * 1024;
  config.limits.ws_idle_seconds = 3600;
  config.limits.ws_ping_seconds = 3600;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  // Normal path first: a socket that reads gets its replies.
  let mut reader = ws_open(addr, "").await.expect("open reader");
  reader.write_all(&hello_token(&token)).await.expect("hello");
  let (opcode, _) = ws_frame(&mut reader).await;
  assert_eq!(opcode, 1, "the hello reply is a text frame");
  let ping = masked(1, br#"{"jsonrpc":"2.0","id":9,"method":"session.ping","params":{}}"#);
  reader.write_all(&ping).await.expect("ping");
  let (opcode, _) = ws_frame(&mut reader).await;
  assert_eq!(opcode, 1, "the reading socket keeps working before the flood");
  // The flooded socket never reads. Its replies pile up in the server
  // until the global total goes over the cap; the connection is closed
  // with 4429 at once.
  let mut flood = ws_open(addr, "").await.expect("open flood");
  flood.write_all(&hello_token(&token)).await.expect("hello");
  let (opcode, _) = ws_frame(&mut flood).await;
  assert_eq!(opcode, 1, "the flood socket said hello");
  flood.set_nodelay(true).expect("nodelay");
  let calls: Vec<Vec<u8>> = (2..20_002)
    .map(|id| masked(1, format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"me.get","params":{{}}}}"#).as_bytes()))
    .collect();
  #[cfg(unix)]
  shrink_recv(&flood);
  let (mut read, mut write) = flood.into_split();
  let writer = tokio::spawn(async move
    {
    for call in &calls
      {
      if write.write_all(call).await.is_err()
        {
        break;
        }
      }
    });
  // The reader keeps working while the flood is queued.
  reader.write_all(&ping).await.expect("ping");
  let (opcode, _) = ws_frame(&mut reader).await;
  assert_eq!(opcode, 1, "the reading socket keeps working during the flood");
  // The flood socket gets the 4429 close.
  over_total_closed(&mut read).await;
  writer.abort();
  let _ = writer.await;
  drop(reader);
  finish(server, &dir).await;
  }

/// D32 (SPEC §14): the `ws_outbound_total_bytes` key on its own — a small
/// total closes a socket whose queue would go over it, with 4429.
#[cfg(unix)]
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn limit_ws_outbound_total_bytes()
  {
  let _gate = ws_flood_gate().lock().await;
  let dir = scratch("ws-total-bytes");
  let mut config = ws_config(&dir);
  config.limits.ws_outbound_total_bytes = 64 * 1024;
  config.limits.ws_outbound_queue_bytes = 8 * 1024 * 1024;
  config.limits.ws_idle_seconds = 3600;
  config.limits.ws_ping_seconds = 3600;
  let server = test_start(config).await.unwrap();
  let addr = server.bound.http.expect("http");
  let token = driver_token(&server).await;
  let mut stream = ws_open(addr, "").await.expect("open");
  stream.write_all(&hello_token(&token)).await.expect("hello");
  let (opcode, _) = ws_frame(&mut stream).await;
  assert_eq!(opcode, 1, "the hello reply came before the flood");
  #[cfg(unix)]
  shrink_recv(&stream);
  stream.set_nodelay(true).expect("nodelay");
  let (mut read, mut write) = stream.into_split();
  let writer = tokio::spawn(async move
    {
    for id in 2..20_002
      {
      let call = masked(1, format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"me.get","params":{{}}}}"#).as_bytes());
      if write.write_all(&call).await.is_err()
        {
        break;
        }
      }
    });
  over_total_closed(&mut read).await;
  writer.abort();
  let _ = writer.await;
  finish(server, &dir).await;
  }

/// E10 (SPEC §7.6, review SCL-12): the persist writer batches about 100
/// vehicles per transaction. 250 dirty vehicles land in 3 transactions, not
/// 250, and every row is in the store. The normal path runs first: one
/// vehicle flushes in one transaction.
#[tokio::test]
async fn persist_batches_vehicles()
  {
  let dir = scratch("persist-batch");
  let config = base(&dir);
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (core, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &url, "").await.expect("core");
  // The user and the vehicles go into the store first: the registry loads
  // them when the core opens.
  let user = core.create_user(&ovms_store::NewUser
    {
    username: "batcher".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: ovms_store::unix_ms(),
    }).await.expect("user");
  let now = ovms_store::unix_ms();
  let vehicles = 251;
  for index in 0..vehicles
    {
    let vehicle_id = format!("car{index:04}");
    core.create_vehicle(&ovms_store::NewVehicle
      {
      vehicle_id: vehicle_id.clone(),
      owner_id: user.id,
      name: None,
      password_nonce: vec![7u8; 24],
      password_ciphertext: vec![9u8; 32],
      is_public: false,
      disabled: false,
      created_at: now,
      phone: String::new(),
      }).await.expect("vehicle");
    }
  let kernel = ovms_core::Core::open(core.clone(), ovms_store::HistoryStore::none(), crate::stores::core_limits(&config)).await.expect("kernel");
  let mut written = std::collections::HashMap::new();
  // The normal path: one dirty vehicle is one transaction.
  kernel.persist().put_paranoid("car0000", b'M', "M,payload-0", "", now);
  kernel.persist().mark_dirty("car0000", now);
  let single = crate::stores::persist_flush(&kernel, &core, &mut written).await;
  assert_eq!(single, 1, "one vehicle, one transaction");
  // The batch: 250 dirty vehicles, about 100 per transaction.
  for index in 1..vehicles
    {
    let vehicle_id = format!("car{index:04}");
    kernel.persist().put_paranoid(&vehicle_id, b'M', &format!("M,payload-{index}"), "", now);
    kernel.persist().mark_dirty(&vehicle_id, now);
    }
  let transactions = crate::stores::persist_flush(&kernel, &core, &mut written).await;
  assert_eq!(transactions, 3, "250 vehicles in transactions of 100, not 250 transactions");
  assert!(transactions < vehicles, "fewer transactions than vehicles");
  // Every row landed.
  let rows = core.load_vehicle_records().await.expect("load");
  assert_eq!(rows.len(), vehicles, "every vehicle's record row is in the store");
  for index in 0..vehicles
    {
    let vehicle_id = format!("car{index:04}");
    let row = rows.iter().find(|row| row.vehicle_id == vehicle_id).unwrap_or_else(|| panic!("{vehicle_id} missing"));
    assert_eq!(row.msg, format!("M,payload-{index}"));
    assert!(row.paranoid);
    }
  let _ = std::fs::remove_dir_all(&dir);
  }
