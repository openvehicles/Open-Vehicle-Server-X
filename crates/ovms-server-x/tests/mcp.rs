// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §32: the MCP endpoint against a connected module. The action tools
//! reach the module through the ordinary command path, the wait answers
//! pending exactly once, and the PIN is redacted in the command log.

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
use std::time::Duration;

use ovms_store::
  {
  NewUser,
  unix_ms,
  };
use ovms_v2::
  {
  Channel,
  digest_b64,
  };
use tokio::io::
  {
  AsyncBufReadExt,
  AsyncReadExt,
  AsyncWriteExt,
  BufReader,
  };
use tokio::net::
  {
  TcpStream,
  tcp::
    {
    OwnedReadHalf,
    OwnedWriteHalf,
    },
  };
use tokio::time::
  {
  Instant,
  timeout,
  };

use ovms_server_x::
  {
  Config,
  Running,
  test_start,
  test_start_reloadable,
  };

const VEHICLE_PW: &str = "carpass12";
const ACCOUNT_PW: &str = "driver-pass-1";

/// A fresh temporary data directory for one server instance.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-mcp-server-{label}-{}-{}", std::process::id(), n));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A baseline test config: MP and HTTP on ephemeral ports, everything
/// else off, and the limits raised.
fn config(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.mp_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.hash_wait_seconds = 30;
  config
  }

/// A server with the `driver` account and the `DEMO` vehicle provisioned,
/// and its MP and HTTP addresses. `wait` is `[mcp] command_wait_seconds`;
/// `tune` adjusts the config before the start (the handler
/// timeout, the raw console, the log level).
async fn server_tuned(label: &str, wait: u64, tune: impl FnOnce(&mut Config)) -> (Running, PathBuf)
  {
  let dir = scratch(label);
  let mut cfg = config(&dir);
  tune(&mut cfg);
  cfg.mcp.command_wait_seconds = wait;
  let server = test_start(cfg).await.expect("start");
  let server = provision(server).await;
  (server, dir)
  }

/// A server with the default `[mcp]` settings.
async fn server(label: &str) -> (Running, PathBuf)
  {
  server_tuned(label, 5, |_| {}).await
  }

/// Provisions the `driver` account and the `DEMO` vehicle on a started
/// server.
async fn provision(server: Running) -> Running
  {
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&NewUser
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
    created_at: unix_ms(),
    }).await.expect("user");
  server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password("DEMO", VEHICLE_PW).expect("seal");
  kernel.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: 0,
    phone: String::new(),
    }).await.expect("vehicle");
  server
  }

/// An API key of the driver with `read` and `command`.
async fn key(server: &Running, permissions: &[&str]) -> String
  {
  let user = server.handle.kernel().registry().user("driver").expect("driver");
  let owned: Vec<String> = permissions.iter().map(|item| item.to_string()).collect();
  let (_, secret) = server.handle.auth().create_api_key(user.id, "mcp", &owned).await.expect("key");
  secret.expose().to_string()
  }

/// An encrypted MP module login for `DEMO`, channel installed.
async fn module(addr: std::net::SocketAddr) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  let mut link = Link
    {
    read: BufReader::new(read),
    write,
    channel: None,
    };
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(VEHICLE_PW, &token).expect("digest");
  let line = format!("MP-C 0 {token} {digest} DEMO\r\n");
  link.send(line.as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(VEHICLE_PW, &server_token, &token).expect("channel"));
  link
  }

/// A raw MP connection split into halves.
struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

impl Link
  {
  /// Writes raw bytes to the socket.
  async fn send(&mut self, bytes: &[u8])
    {
    self.write.write_all(bytes).await.expect("write");
    }

  /// One line from the peer, `None` at EOF; fails after 3 s.
  async fn line(&mut self) -> Option<Vec<u8>>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) => None,
      Ok(Ok(_)) => Some(buf),
      Ok(Err(err)) => panic!("read: {err}"),
      Err(_) => panic!("read timeout"),
      }
    }

  /// Decodes the next line into a (code, payload) frame.
  async fn frame(&mut self) -> (u8, String)
    {
    let raw = self.line().await.expect("frame");
    let channel = self.channel.as_mut().expect("channel");
    let frame = channel.decode(&raw).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }

  /// Keeps reading frames until one with `code` arrives, and returns its payload.
  async fn until(&mut self, code: u8) -> String
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      assert!(Instant::now() < deadline, "waiting for {}", code as char);
      let (got, payload) = self.frame().await;
      if got == code
        {
        return payload;
        }
      }
    }

  /// Sends one record through the session channel.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.send(&bytes).await;
    }

  /// Asserts the peer stays silent for 400 ms.
  async fn quiet(&mut self)
    {
    assert!(self.read.buffer().is_empty(), "buffered {}", String::from_utf8_lossy(self.read.buffer()));
    let mut buf = [0u8; 8];
    let result = timeout(Duration::from_millis(400), self.read.get_mut().peek(&mut buf)).await;
    assert!(result.is_err(), "unexpected bytes {result:?}");
    }
  }

/// One raw HTTP request to the server, returning (status, body text).
async fn http(addr: std::net::SocketAddr, method: &str, path: &str, key: &str, body: &str) -> (u16, String)
  {
  let request = format!(
    "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
    body.len());
  let mut stream = TcpStream::connect(addr).await.expect("http");
  stream.write_all(request.as_bytes()).await.expect("post");
  let mut buf = Vec::new();
  let _ = timeout(Duration::from_secs(15), stream.read_to_end(&mut buf)).await.expect("response");
  let text = String::from_utf8_lossy(&buf).into_owned();
  let status = text.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
  let body = text.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).unwrap_or_default();
  (status, body)
  }

/// One `tools/call` of a legacy client, as (status, JSON-RPC body text).
async fn call_tool(http_addr: std::net::SocketAddr, key: String, name: &'static str, arguments: String) -> (u16, String)
  {
  let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#);
  http(http_addr, "POST", "/api/v2/mcp", &key, &body).await
  }

/// The `structuredContent` of a tool-call answer.
fn structured(body: &str) -> serde_json::Value
  {
  let json: serde_json::Value = serde_json::from_str(body).expect("json");
  json["result"]["structuredContent"].clone()
  }

/// One action reaches the connected module and its reply comes back
/// (stage 9 acceptance 3).
#[tokio::test]
async fn mcp_action_reaches_the_module_and_returns_its_reply()
  {
  let (server, dir) = server("action").await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  // A module login answers Z<app count> and nothing else (SPEC §8.1).
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  // The handler waits for the module, so the call runs beside it.
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()));
  // The module receives the command.
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  // Its reply completes the tool with the module's output.
  module.say(b'c', b"11,0,Charging started").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["output"], "Charging started", "{body}");
  assert_eq!(content["code"], 11, "{body}");
  assert_eq!(content["result"], 0, "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// A slow command returns pending with its id, the module receives the
/// command exactly once, and `get_command` completes it later.
#[tokio::test]
async fn mcp_slow_command_returns_pending_then_get_command_completes()
  {
  let (server, dir) = server_tuned("slow", 0, |_| {}).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  // A module login answers Z<app count> and nothing else (SPEC §8.1).
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let (status, body) = call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()).await;
  assert_eq!(status, 200, "{body}");
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  // The wait is 0, so the answer is the still-open command with its id,
  // and the text points at get_command.
  let content = structured(&body);
  assert_eq!(content["state"], "pending", "{body}");
  let id = content["id"].as_str().expect("id").to_string();
  assert!(body.contains("get_command"), "{body}");
  // No second submission while the command is open.
  module.quiet().await;
  // The module answers late; `get_command` reports the same command done.
  module.say(b'c', b"11,0,late reply").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let (status, body) = call_tool(http_addr, key.clone(), "get_command", format!(r#"{{"vehicle_id":"DEMO","command_id":"{id}"}}"#)).await;
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["id"], id.as_str(), "{body}");
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["output"], "late reply", "{body}");
  module.quiet().await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// Every action tool sends its designed code and parameters, as the
/// module receives them (SPEC §32 M6).
#[tokio::test]
async fn mcp_every_action_sends_the_designed_code()
  {
  let (server, dir) = server("codes").await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  // A module login answers Z<app count> and nothing else (SPEC §8.1).
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let cases: &[(&str, &str, &str)] = &[
    // (tool, arguments, the MP payload the module receives)
    ("start_charge", r#"{"vehicle_id":"DEMO"}"#, "11"),
    ("stop_charge", r#"{"vehicle_id":"DEMO"}"#, "12"),
    ("set_charge_mode", r#"{"vehicle_id":"DEMO","mode":"standard"}"#, "10,0"),
    ("set_charge_mode", r#"{"vehicle_id":"DEMO","mode":"storage"}"#, "10,1"),
    ("set_charge_mode", r#"{"vehicle_id":"DEMO","mode":"range"}"#, "10,3"),
    ("set_charge_mode", r#"{"vehicle_id":"DEMO","mode":"performance"}"#, "10,4"),
    ("set_charge_current", r#"{"vehicle_id":"DEMO","amps":12}"#, "15,12"),
    ("start_cooldown", r#"{"vehicle_id":"DEMO"}"#, "25"),
    ("set_climate", r#"{"vehicle_id":"DEMO","on":true}"#, "26,1"),
    ("set_climate", r#"{"vehicle_id":"DEMO","on":false}"#, "26,0"),
    ("wake_vehicle", r#"{"vehicle_id":"DEMO"}"#, "18"),
    ("lock_vehicle", r#"{"vehicle_id":"DEMO","pin":"1234"}"#, "20,1234"),
    ];
  for (tool, arguments, expected) in cases
    {
    let call = tokio::spawn(call_tool(http_addr, key.clone(), tool, arguments.to_string()));
    let payload = module.until(b'C').await;
    assert_eq!(&payload, expected, "{tool}");
    let reply = format!("{},0,ok", payload.split(',').next().expect("code"));
    module.say(b'c', reply.as_bytes()).await;
    let (status, body) = call.await.expect("call");
    assert_eq!(status, 200, "{tool}: {body}");
    let content = structured(&body);
    assert_eq!(content["state"], "completed", "{tool}: {body}");
    }
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The PIN of `lock_vehicle` is redacted in the command log, the audit and
/// the server log — at TRACE level too, so the DEBUG and TRACE lines the
/// command path emits are captured with it.
#[tokio::test]
async fn mcp_lock_pin_is_redacted_in_the_command_log()
  {
  // The log level goes through the config file: `LogLevel` is not
  // re-exported, and `Config` round-trips through TOML.
  let dir = scratch("redact");
  let mut cfg = config(&dir);
  cfg.mcp.command_wait_seconds = 5;
  let text = toml::to_string(&cfg).expect("toml").replace("level = \"info\"", "level = \"trace\"");
  assert!(text.contains("level = \"trace\""), "{text}");
  std::fs::write(dir.join("server.toml"), &text).expect("write");
  let cfg = Config::load(&dir.join("server.toml")).expect("load");
  let server = provision(test_start(cfg).await.expect("start")).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  // A module login answers Z<app count> and nothing else (SPEC §8.1).
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let pin = "codepin9999";
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "lock_vehicle", format!(r#"{{"vehicle_id":"DEMO","pin":"{pin}"}}"#)));
  module.until(b'C').await;
  module.say(b'c', b"20,0,locked").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["params"], "***", "{body}");
  // The command log (read with the same key) redacts the parameter.
  let (status, listed) = http(http_addr, "GET", "/api/v2/vehicles/DEMO/commands", &key, "").await;
  assert_eq!(status, 200, "{listed}");
  assert!(listed.contains("***"), "{listed}");
  // The captured server log lines never carry the PIN.
  tokio::time::sleep(Duration::from_millis(300)).await;
  let lines = server.lines.lock().expect("lines").join("\n");
  assert!(!lines.contains(pin), "{lines}");
  // And neither the tool answer nor the command list does.
  assert!(!body.contains(pin), "{body}");
  assert!(!listed.contains(pin), "{listed}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// A silent module with `command_wait_seconds = 30` and a handler timeout
/// of 5 s: the answer is the pending command with its
/// id, before the router's 503, and the module received the command once.
#[tokio::test]
async fn mcp_wait_never_passes_the_handler_timeout()
  {
  let (server, dir) = server_tuned("waitcap", 30, |cfg|
    {
    cfg.limits.handler_timeout_seconds = 5;
    }).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  // A module login answers Z<app count> and nothing else (SPEC §8.1).
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  // The wait ends at the earlier of submission plus 30 s and request
  // start plus 5 s minus 2 s.
  let began = Instant::now();
  let (status, body) = call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()).await;
  let waited = began.elapsed();
  assert_eq!(status, 200, "{body}");
  // The module received the command exactly once.
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  let content = structured(&body);
  assert_eq!(content["state"], "pending", "{body}");
  assert!(content["id"].is_string(), "{body}");
  assert!(body.contains("get_command"), "{body}");
  assert!(waited >= Duration::from_millis(2000), "{waited:?}: the answer came before the wait");
  assert!(waited < Duration::from_millis(4600), "{waited:?}: the answer came at or after the 5 s handler timeout");
  module.quiet().await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// A module reply that arrives during the wait completes the tool with it
/// (the existing tests answer immediately or never).
#[tokio::test]
async fn mcp_wait_returns_the_reply_that_arrives_during_the_wait()
  {
  let (server, dir) = server("waitreply").await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()));
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  // The reply comes long after the submit, well inside the 5 s wait.
  tokio::time::sleep(Duration::from_millis(300)).await;
  module.say(b'c', b"11,0,in time").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["output"], "in time", "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// With the handler timeout off, the configured wait alone bounds it
///: a silent module is answered pending at `command_wait_seconds`.
#[tokio::test]
async fn mcp_handler_timeout_zero_uses_the_configured_wait()
  {
  let (server, dir) = server_tuned("waitzero", 2, |cfg|
    {
    cfg.limits.handler_timeout_seconds = 0;
    }).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let began = Instant::now();
  let (status, body) = call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()).await;
  let waited = began.elapsed();
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "pending", "{body}");
  assert!(content["id"].is_string(), "{body}");
  // The wait ran its full 2 s — not shorter, and never a 503.
  assert!(waited >= Duration::from_millis(1900), "{waited:?}");
  assert!(waited < Duration::from_millis(4000), "{waited:?}");
  // The module received the command exactly once.
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  module.quiet().await;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// `[mcp] command_wait_seconds` applies without a restart: a
/// wait of `0` answers pending at once; after a reload to `5`, the module's
/// late reply still completes the tool.
#[tokio::test]
async fn mcp_command_wait_applies_without_restart()
  {
  let dir = scratch("waitlive");
  let mut cfg = config(&dir);
  cfg.mcp.command_wait_seconds = 0;
  let path = dir.join("server.toml");
  std::fs::write(&path, toml::to_string(&cfg).expect("toml")).expect("write");
  let loaded = Config::load(&path).expect("load");
  let server = test_start_reloadable(loaded, path.clone()).await.expect("start");
  let server = provision(server).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  // Wait 0: the answer is the pending command at once.
  let (status, body) = call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(structured(&body)["state"], "pending", "{body}");
  // The module completes it, so the lane frees for the next command.
  module.until(b'C').await;
  module.say(b'c', b"11,0,first").await;
  // The reload: wait 5, no restart.
  let mut next = server.handle.config();
  next.mcp.command_wait_seconds = 5;
  std::fs::write(&path, toml::to_string(&next).expect("toml")).expect("write");
  server.handle.reload().expect("reload");
  let deadline = Instant::now() + Duration::from_secs(2);
  while server.handle.config().mcp.command_wait_seconds != 5
    {
    assert!(Instant::now() < deadline, "the reload did not apply");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // The new wait applies: the module's reply after 400 ms completes the
  // tool, which a wait of `0` would have answered pending.
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()));
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  tokio::time::sleep(Duration::from_millis(400)).await;
  module.say(b'c', b"11,0,late but in time").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["output"], "late but in time", "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// The raw console waits for its reply exactly as the named actions do,
/// with the same pending result.
#[tokio::test]
async fn mcp_raw_console_waits_for_its_reply()
  {
  let (server, dir) = server_tuned("consolewait", 5, |cfg|
    {
    cfg.mcp.raw_console = true;
    }).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "run_console_command", r#"{"vehicle_id":"DEMO","command":"stat"}"#.to_string()));
  // The text command travels as `7,<text>`; the reply names code 7.
  let payload = module.until(b'C').await;
  assert_eq!(payload, "7,stat");
  tokio::time::sleep(Duration::from_millis(300)).await;
  module.say(b'c', b"7,0,pong").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "completed", "{body}");
  assert_eq!(content["output"], "pong", "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }

/// An action or a console command that ends in `failed` is a tool result
/// with `isError: true` and the same body; `get_command` of the
/// same command stays a normal result.
#[tokio::test]
async fn mcp_failed_command_is_a_tool_error()
  {
  let (server, dir) = server_tuned("failed", 5, |cfg|
    {
    cfg.mcp.raw_console = true;
    }).await;
  let mp = server.bound.mp.expect("mp");
  let http_addr = server.bound.http.expect("http");
  let key = key(&server, &["read", "command"]).await;
  let mut module = module(mp).await;
  let (code, _) = module.frame().await;
  assert_eq!(code, b'Z');
  // The action: the module answers with a non-zero result.
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "start_charge", r#"{"vehicle_id":"DEMO"}"#.to_string()));
  let payload = module.until(b'C').await;
  assert_eq!(payload, "11");
  module.say(b'c', b"11,1,Error: busy").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let json: serde_json::Value = serde_json::from_str(&body).expect("json");
  let result = &json["result"];
  assert_eq!(result["isError"], true, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "failed", "{body}");
  assert_eq!(content["result"], 1, "{body}");
  assert_eq!(content["output"], "Error: busy", "{body}");
  // The same answer through `get_command` stays a normal result.
  let id = content["id"].as_str().expect("id").to_string();
  let (status, body) = call_tool(http_addr, key.clone(), "get_command", format!(r#"{{"vehicle_id":"DEMO","command_id":"{id}"}}"#)).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(structured(&body)["state"], "failed", "{body}");
  let json: serde_json::Value = serde_json::from_str(&body).expect("json");
  // A normal result: `isError` false, not true.
  assert_eq!(json["result"]["isError"], false, "{body}");
  // The console command: the module answers with a non-zero result too.
  let call = tokio::spawn(call_tool(http_addr, key.clone(), "run_console_command", r#"{"vehicle_id":"DEMO","command":"stat"}"#.to_string()));
  let payload = module.until(b'C').await;
  assert_eq!(payload, "7,stat");
  module.say(b'c', b"7,1,Error: nope").await;
  let (status, body) = call.await.expect("call");
  assert_eq!(status, 200, "{body}");
  let json: serde_json::Value = serde_json::from_str(&body).expect("json");
  assert_eq!(json["result"]["isError"], true, "{body}");
  let content = structured(&body);
  assert_eq!(content["state"], "failed", "{body}");
  assert_eq!(content["output"], "Error: nope", "{body}");
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }
