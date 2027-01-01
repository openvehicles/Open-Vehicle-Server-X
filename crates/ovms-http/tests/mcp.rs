// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §32: the MCP endpoint. Both protocol eras, the credential and
//! Origin rules, the tool table's permission gating, the argument checks,
//! and the OAuth discovery probes. Real users, vehicles and API keys
//! through the auth service and the registry.

use std::net::
  {
  IpAddr,
  SocketAddr,
  };
use std::sync::
  {
  Arc,
  atomic::
    {
    AtomicBool,
    Ordering,
    },
  };
use std::time::Duration;

use http::header::
  {
  ALLOW,
  AUTHORIZATION,
  CONTENT_TYPE,
  WWW_AUTHENTICATE,
  };
use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  };
use ovms_core::Core;
use ovms_core::CoreLimits;
use ovms_http::
  {
  App,
  ClientSlot,
  ConnParts,
  HelloLimits,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  McpSettings,
  Rebind,
  ReloadHook,
  router,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  NewVehicle,
  unix_ms,
  };
use serde_json::
  {
  Value,
  json,
  };
use tower::ServiceExt;

const MP_BODY_CAP: u64 = 65_536;

/// The settings fixture: a fixed snapshot plus live `[mcp]` switches, so a
/// test can flip `raw_console` and `enabled` the way a reload does.
struct Fixed
  {
  snap: HttpSnapshot,
  enabled: AtomicBool,
  raw_console: AtomicBool,
  command_wait_seconds: u64,
  }

impl HttpSettings for Fixed
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.snap.clone()
    }

  /// The live `[mcp]` values.
  fn mcp(&self) -> McpSettings
    {
    McpSettings
      {
      enabled: self.enabled.load(Ordering::SeqCst),
      raw_console: self.raw_console.load(Ordering::SeqCst),
      command_wait_seconds: self.command_wait_seconds,
      }
    }
  }

struct Temp(std::path::PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

/// The no-op client slot: the tests do not exercise per-address rebinding.
struct NoSlot;

impl ClientSlot for NoSlot
  {
  fn rebind(&self, _to: IpAddr) -> Rebind
    {
    Rebind::Ok
    }
  }

/// The settings snapshot for the MCP suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: MP_BODY_CAP,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: String::new(),
    public_name: "ovms".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: vec!["127.0.0.1/32".parse().expect("cidr")],
    registration: true,
    password_reset: false,
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 5,
    password_reset_per_hour: 5,
    totp_per_minute: 5,
    ceremony_per_minute: 100,
    democar_public: false,
    demo_owner: "demo".to_string(),
    hello: HelloLimits
      {
      concurrent_calls: 4,
      subscriptions: 32,
      inbound_message_bytes: 1_048_576,
      outbound_message_bytes: 4_194_304,
      outbound_queue_bytes: 4_194_304,
      credit_default: 4,
      credit_max: 64,
      min_interval_ms_default: 250,
      min_interval_ms_min: 50,
      ping_interval_s: 20,
      idle_timeout_s: 60,
      hello_timeout_s: 10,
      },
    ws_connections: 1000,
    connections_per_account: 32,
    mqtt_connections: 6000,
    v1_session_seconds: 300,
    v1_rate_burst: 120,
    v1_rate_per_minute: 60,
    v1_rate_max: 240,
    push_targets_per_delivery: 20,
    push_deliveries_per_minute: 60,
    notification_sends_per_minute_per_vehicle: 20,
    push_hub_body_bytes: 1_048_576,
    grants_per_hour: 20,
    grants_per_vehicle: 10,
    grant_max_days: 30,
    grant_mails_per_grantee_day: 5,
    module_summaries_per_vehicle: 5,
    push_allowed_users: Vec::new(),
    connect: Default::default(),
    map_tile_url: String::new(),
    catalogue_url: String::new(),
    map_attribution: String::new(),
    ui_path: "/".to_string(),
    api_keys_per_user: 50,
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    push_registrations_per_minute_per_user: 60,
    appdata_bytes: 65_536,
    appdata_keys: 32,
    }
  }

/// One test server: two owners with one vehicle each and one admin, and
/// the app. Every test makes its own keys.
struct Lab
  {
  _temp: Temp,
  app: App,
  settings: Arc<Fixed>,
  auth: Auth,
  core: Core,
  store: CoreStore,
  driver_id: i64,
  other_id: i64,
  admin_id: i64,
  driver_user: ovms_store::User,
  }

/// Builds the app with the SPEC defaults (`[mcp] enabled = true`).
async fn app() -> Lab
  {
  app_with(true, false).await
  }

/// Builds the app with the `[mcp]` switches preset.
async fn app_with(enabled: bool, raw_console: bool) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-mcp-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = HistoryStore::none();
  let core = Core::open(store.clone(), history.clone(), CoreLimits::default()).await.expect("core");
  let limits = AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 8,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 1000,
      ..Default::default()
      },
    ..Default::default()
    };
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("admin.password"), limits).await.expect("auth");
  let mail = ovms_mail::Mailer::open(&ovms_mail::MailSettings
    {
    from: "OVMS <ovms@ovms.test>".to_string(),
    transport: ovms_mail::TransportKind::Sink,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: ovms_mail::TlsKind::None,
    username: String::new(),
    password_file: String::new(),
    sink_dir: dir.join("mail-sink"),
    max_per_minute: 60,
    }).expect("mail");
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store: store.clone(),
    history: history.clone(),
    mail,
    push: ovms_push::handle(),
    push_gate: ovms_http::MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: ovms_http::MinuteGate::new(),
    notify_gate: ovms_http::MinuteGate::new(),
    ceremony_gate: ovms_http::MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: ovms_http::MinuteGate::new(),
    reload: ReloadHook::new(),
    version: "5.0.20261224-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: ovms_http::MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let settings = Arc::new(Fixed
    {
    snap: snapshot(),
    enabled: AtomicBool::new(enabled),
    raw_console: AtomicBool::new(raw_console),
    command_wait_seconds: 5,
    });
  let app = router(settings.clone(), false, services);
  let driver = ovms_user(&core, "driver", false).await;
  let other_id = ovms_user(&core, "other", false).await.id;
  let admin_id = ovms_user(&core, "root", true).await.id;
  let driver_id = driver.id;
  vehicle(&auth, &core, "CAR", driver_id).await;
  vehicle(&auth, &core, "OTHR", other_id).await;
  vehicle(&auth, &core, "ADMINCAR", admin_id).await;
  Lab
    {
    _temp: Temp(dir),
    app,
    settings,
    auth,
    core,
    store: store.clone(),
    driver_id,
    other_id,
    admin_id,
    driver_user: driver,
    }
  }

/// One enabled user.
async fn ovms_user(core: &Core, username: &str, admin: bool) -> ovms_store::User
  {
  core.registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user")
  }

/// One vehicle owned by `owner`, with a sealed password.
async fn vehicle(auth: &Auth, core: &Core, vehicle_id: &str, owner: i64)
  {
  let (nonce, ciphertext) = auth.seal_vehicle_password(vehicle_id, "carpass12").expect("seal");
  core.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle_id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: 1_700_000_000_000,
    phone: String::new(),
    }).await.expect("vehicle");
  }

impl Lab
  {
  /// A modern API key of one user.
  async fn key(&self, user_id: i64, permissions: &[&str]) -> String
    {
    let owned: Vec<String> = permissions.iter().map(|item| item.to_string()).collect();
    let (_, secret) = self.auth.create_api_key(user_id, "mcp", &owned).await.expect("key");
    secret.expose().to_string()
    }

  /// Flips the raw-console switch, the way a reload would.
  fn set_raw_console(&self, on: bool)
    {
    self.settings.raw_console.store(on, Ordering::SeqCst);
    }

  /// Flips the endpoint switch, the way a reload would.
  fn set_enabled(&self, on: bool)
    {
    self.settings.enabled.store(on, Ordering::SeqCst);
    }

  /// Deletes one key by its token's id, the way `me.keys.delete` does.
  async fn revoke_key(&self, token: &str)
    {
    let id = token.trim_start_matches("ovk_").split('_').next().expect("id").to_string();
    self.core.registry().delete_api_key(&id).await.expect("revoke");
    }
  }

/// One POST to the endpoint. `token` is the Bearer key; `headers` rides
/// along (`Mcp-Method` and friends).
async fn post(lab: &Lab, token: Option<&str>, body: &str, headers: &[(&str, &str)]) -> Hit
  {
  post_raw(lab, token, body, Some("application/json"), Some("application/json, text/event-stream"), headers).await
  }

/// One POST with the `Content-Type` and `Accept` headers under the test's
/// control (the `406` and `415` answers).
async fn post_raw(lab: &Lab, token: Option<&str>, body: &str, content_type: Option<&str>, accept: Option<&str>, headers: &[(&str, &str)]) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "http",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let mut builder = http::Request::builder()
    .method("POST")
    .uri("/api/v2/mcp")
    .header("host", "localhost:6868")
    .extension(parts);
  if let Some(content_type) = content_type
    {
    builder = builder.header(CONTENT_TYPE, content_type);
    }
  if let Some(accept) = accept
    {
    builder = builder.header("accept", accept);
    }
  if let Some(token) = token
    {
    builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
  for (name, value) in headers
    {
    builder = builder.header(*name, *value);
    }
  let request = builder.body(axum::body::Body::from(body.to_string())).expect("request");
  run(lab, request).await
  }

/// One authenticated REST GET through the same router (the
/// command log behind a tool call).
async fn get_rest(lab: &Lab, token: &str, path: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 5,
    proto: "http",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("GET")
    .uri(path)
    .header("host", "localhost:6868")
    .header(AUTHORIZATION, format!("Bearer {token}"))
    .extension(parts)
    .body(axum::body::Body::empty())
    .expect("request");
  run(lab, request).await
  }

/// One GET (or other method) with no body.
async fn send(lab: &Lab, method: &str, path: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 2,
    proto: "http",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .header("host", "localhost:6868")
    .extension(parts)
    .body(axum::body::Body::empty())
    .expect("request");
  run(lab, request).await
  }

/// Runs one request through the router and reads the answer.
async fn run(lab: &Lab, request: http::Request<axum::body::Body>) -> Hit
  {
  let response = lab.app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let allow = response.headers().get(ALLOW).and_then(|value| value.to_str().ok().map(str::to_string));
  let authenticate = response.headers().get(WWW_AUTHENTICATE).and_then(|value| value.to_str().ok().map(str::to_string));
  let bytes = axum::body::to_bytes(response.into_body(), 2_097_152).await.expect("body");
  let text = String::from_utf8_lossy(&bytes).into_owned();
  let json = serde_json::from_str(&text).ok();
  Hit
    {
    status,
    allow,
    authenticate,
    text,
    json,
    }
  }

/// One answer from the endpoint.
#[derive(Debug)]
struct Hit
  {
  status: u16,
  allow: Option<String>,
  authenticate: Option<String>,
  text: String,
  json: Option<Value>,
  }

impl Hit
  {
  /// The JSON-RPC `result`, requiring a 200 first.
  fn result(&self) -> &Value
    {
    assert_eq!(self.status, 200, "{}", self.text);
    self.json.as_ref().expect("json")["result"].as_object().map(|_| ()).expect("no result");
    &self.json.as_ref().expect("json")["result"]
    }

  /// The JSON-RPC `error`, requiring a 200 first.
  fn error(&self) -> &Value
    {
    assert_eq!(self.status, 200, "{}", self.text);
    &self.json.as_ref().expect("json")["error"]
    }

  /// The names of a tools/list result.
  fn tool_names(&self) -> Vec<String>
    {
    self.result()["tools"].as_array().expect("tools").iter().map(|tool| tool["name"].as_str().expect("name").to_string()).collect()
    }
  }

/// A modern `2026-07-28` request's headers: the version header and the
/// SEP-2243 method header.
fn modern(method: &str) -> Vec<(&'static str, String)>
  {
  vec![
  ("mcp-protocol-version", "2026-07-28".to_string()),
  ("mcp-method", method.to_string()),
  ]
  }

/// A modern `tools/list` request, headers and `_meta` included.
async fn modern_list(lab: &Lab, token: &str) -> Hit
  {
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/list",
    "params":
      {
      "_meta":
        {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":
          {},
        },
      },
    });
  let headers: Vec<(&str, String)> = modern("tools/list");
  let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
  post(lab, Some(token), &body.to_string(), &headers).await
  }

/// A modern `tools/call` request with its SEP-2243 headers.
async fn modern_call(lab: &Lab, token: &str, name: &str, arguments: Value) -> Hit
  {
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 2,
    "method": "tools/call",
    "params":
      {
      "_meta":
        {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":
          {},
        },
      "name": name,
      "arguments": arguments,
      },
    });
  let mut headers = modern("tools/call");
  headers.push(("mcp-name", name.to_string()));
  let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
  post(lab, Some(token), &body.to_string(), &headers).await
  }

/// A legacy (no protocol-version header, no `_meta`) `tools/call`.
async fn legacy_call(lab: &Lab, token: &str, name: &str, arguments: Value) -> Hit
  {
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 3,
    "method": "tools/call",
    "params":
      {
      "name": name,
      "arguments": arguments,
      },
    });
  post(lab, Some(token), &body.to_string(), &[]).await
  }

/// A legacy `tools/list`.
async fn legacy_list(lab: &Lab, token: &str) -> Hit
  {
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 4,
    "method": "tools/list",
    });
  post(lab, Some(token), &body.to_string(), &[]).await
  }

/// A legacy `initialize`, as the older clients send it.
async fn initialize(lab: &Lab, token: &str) -> Hit
  {
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params":
      {
      "protocolVersion": "2025-06-18",
      "capabilities":
        {},
      "clientInfo":
        {
        "name": "legacy-client",
        "version": "1.0",
        },
      },
    });
  post(lab, Some(token), &body.to_string(), &[]).await
  }

/// The normal path first, then the refusal: a `read` key lists no action
/// tool and cannot call one by name.
#[tokio::test]
async fn mcp_read_key_sees_no_action_tool()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = modern_list(&lab, &key).await;
  let names = hit.tool_names();
  assert!(names.contains(&"list_vehicles".to_string()), "{names:?}");
  assert!(names.contains(&"get_metrics".to_string()), "{names:?}");
  assert!(!names.iter().any(|name| name == "start_charge" || name == "lock_vehicle" || name == "run_console_command"), "{names:?}");
  }

#[tokio::test]
async fn mcp_read_key_cannot_call_an_action_by_name()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path: a read tool works.
  let hit = modern_call(&lab, &key, "list_vehicles", json!({})).await;
  assert!(hit.result()["structuredContent"].is_object(), "{}", hit.text);
  // The refusal: an action tool called by name is invalid params, not a
  // tool error (SPEC §32 M8: not listed for this key).
  let hit = modern_call(&lab, &key, "start_charge", json!({"vehicle_id": "CAR"})).await;
  assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
  }

#[tokio::test]
async fn mcp_command_key_sees_actions_but_not_the_raw_console()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  let names = modern_list(&lab, &key).await.tool_names();
  for action in ["start_charge", "stop_charge", "set_charge_mode", "set_charge_current", "start_cooldown", "set_climate", "wake_vehicle", "lock_vehicle"]
    {
    assert!(names.contains(&action.to_string()), "{action} missing in {names:?}");
    }
  assert!(!names.contains(&"run_console_command".to_string()), "{names:?}");
  }

/// All four combinations of the raw-console switch and the `command`
/// permission (SPEC §32 M7).
#[tokio::test]
async fn mcp_raw_console_needs_the_switch_and_the_command_permission()
  {
  let lab = app().await;
  let reader = lab.key(lab.driver_id, &["read"]).await;
  let commander = lab.key(lab.other_id, &["read", "command"]).await;
  // Switch off: neither key sees the tool, both calls are invalid params.
  for token in [&reader, &commander]
    {
    let names = modern_list(&lab, token).await.tool_names();
    assert!(!names.contains(&"run_console_command".to_string()), "{names:?}");
    let hit = modern_call(&lab, token, "run_console_command", json!({"vehicle_id": "CAR", "command": "stat"})).await;
    assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
    }
  // Switch on: only the key with `command` sees and reaches the tool.
  lab.set_raw_console(true);
  let names = modern_list(&lab, &reader).await.tool_names();
  assert!(!names.contains(&"run_console_command".to_string()), "{names:?}");
  let hit = modern_call(&lab, &reader, "run_console_command", json!({"vehicle_id": "CAR", "command": "stat"})).await;
  assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
  let names = modern_list(&lab, &commander).await.tool_names();
  assert!(names.contains(&"run_console_command".to_string()), "{names:?}");
  // Reachable: the call runs the operation (`vehicle_offline` — `OTHR`
  // has no module — not a protocol error).
  let hit = modern_call(&lab, &commander, "run_console_command", json!({"vehicle_id": "OTHR", "command": "stat"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "vehicle_offline", "{}", hit.text);
  }

/// The switch hot-reloads: no restart, the next list answers differently.
#[tokio::test]
async fn mcp_raw_console_switch_applies_without_restart()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  assert!(!modern_list(&lab, &key).await.tool_names().contains(&"run_console_command".to_string()));
  lab.set_raw_console(true);
  assert!(modern_list(&lab, &key).await.tool_names().contains(&"run_console_command".to_string()));
  lab.set_raw_console(false);
  assert!(!modern_list(&lab, &key).await.tool_names().contains(&"run_console_command".to_string()));
  }

/// With `[mcp] enabled = false` the endpoint answers `404` (SPEC §32 M1);
/// the normal path proves the same app serves it when enabled.
#[tokio::test]
async fn mcp_disabled_answers_404()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  lab.set_enabled(false);
  let hit = post(&lab, Some(&key), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &[]).await;
  assert_eq!(hit.status, 404, "{}", hit.text);
  assert_eq!(hit.json.expect("problem")["code"], "not_found", "{}", hit.text);
  // Any method, too.
  let hit = send(&lab, "GET", "/api/v2/mcp").await;
  assert_eq!(hit.status, 404, "{}", hit.text);
  }

/// No credential, a session cookie, and a JWT are refused; a valid key
/// works in the same test (SPEC §32 M3).
#[tokio::test]
async fn mcp_refuses_no_credential_cookie_and_jwt()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // No credential: 401 with the Bearer challenge.
  let hit = post(&lab, None, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &[]).await;
  assert_eq!(hit.status, 401, "{}", hit.text);
  assert!(hit.authenticate.as_deref().is_some_and(|value| value.starts_with("Bearer")), "{:?}", hit.authenticate);
  // A session cookie is ignored: still 401.
  let (cookie, _) = lab.auth.open_session(&lab.driver_user, "203.0.113.7", "test").await.map(|secret| (secret.expose().to_string(), ())).expect("session");
  let hit = post_cookie(&lab, &cookie, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
  assert_eq!(hit.status, 401, "{}", hit.text);
  assert!(hit.authenticate.as_deref().is_some_and(|value| value.starts_with("Bearer")), "{:?}", hit.authenticate);
  // A JWT is 403 forbidden (SPEC §32 O2, M3).
  let jwt = lab.auth.issue_jwt("driver", "read").expect("jwt").expose().to_string();
  let hit = post(&lab, Some(&jwt), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &[]).await;
  assert_eq!(hit.status, 403, "{}", hit.text);
  assert_eq!(hit.json.expect("problem")["code"], "forbidden", "{}", hit.text);
  // The same request with a valid key works.
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  }

/// A POST with only the session cookie in its `Cookie` header.
async fn post_cookie(lab: &Lab, cookie: &str, body: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 3,
    proto: "http",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("POST")
    .uri("/api/v2/mcp")
    .header(CONTENT_TYPE, "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("host", "localhost:6868")
    .header("cookie", format!("ovms_session={cookie}"))
    .extension(parts)
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
  run(lab, request).await
  }

/// A key without `read` is `insufficient_scope` (SPEC §32 M3).
#[tokio::test]
async fn mcp_key_without_read_is_insufficient_scope()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["command"]).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 403, "{}", hit.text);
  assert_eq!(hit.json.expect("problem")["code"], "insufficient_scope", "{}", hit.text);
  assert!(hit.authenticate.as_deref().is_some_and(|value| value.contains("insufficient_scope")), "{:?}", hit.authenticate);
  }

/// Another user's vehicle is refused exactly as REST refuses it: `404`
/// for a read tool and for an action tool (SPEC §8.4, §32 M5).
#[tokio::test]
async fn mcp_other_users_vehicle_is_not_found()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path first: the key's own vehicle answers.
  let hit = modern_call(&lab, &key, "get_vehicle", json!({"vehicle_id": "CAR"})).await;
  assert_eq!(hit.result()["structuredContent"]["id"], "CAR", "{}", hit.text);
  // A read tool on another user's vehicle.
  let hit = modern_call(&lab, &key, "get_vehicle", json!({"vehicle_id": "OTHR"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "not_found", "{}", hit.text);
  // An action tool on another user's vehicle.
  let hit = modern_call(&lab, &key, "wake_vehicle", json!({"vehicle_id": "OTHR"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "not_found", "{}", hit.text);
  }

/// An admin's key without the `admin` permission reaches only the admin's
/// own vehicles (SPEC §8.4, §30 D5).
#[tokio::test]
async fn mcp_admin_owned_key_without_admin_cannot_reach_other_vehicles()
  {
  let lab = app().await;
  let key = lab.key(lab.admin_id, &["read", "command"]).await;
  let hit = modern_call(&lab, &key, "get_vehicle", json!({"vehicle_id": "ADMINCAR"})).await;
  assert_eq!(hit.result()["structuredContent"]["id"], "ADMINCAR", "{}", hit.text);
  let hit = modern_call(&lab, &key, "get_vehicle", json!({"vehicle_id": "CAR"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "not_found", "{}", hit.text);
  }

/// A revoked key stops at once (SPEC §32: revocation as before).
#[tokio::test]
async fn mcp_revoked_key_stops_at_once()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  lab.revoke_key(&key).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 401, "{}", hit.text);
  }

/// A present `Origin` must pass the same-origin rule; a missing one is
/// allowed (SPEC §32 M4).
#[tokio::test]
async fn mcp_foreign_origin_is_refused_and_own_origin_passes()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
  // No Origin: allowed.
  let hit = post(&lab, Some(&key), body, &[]).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  // Own origin (scheme + host): allowed.
  let hit = post(&lab, Some(&key), body, &[("origin", "http://localhost:6868")]).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  // A foreign origin: 403.
  let hit = post(&lab, Some(&key), body, &[("origin", "https://evil.example")]).await;
  assert_eq!(hit.status, 403, "{}", hit.text);
  assert_eq!(hit.json.expect("problem")["code"], "forbidden", "{}", hit.text);
  }

/// Any method but `POST` is `405` with `Allow: POST` (SPEC §32 M1).
#[tokio::test]
async fn mcp_get_and_delete_are_405()
  {
  let lab = app().await;
  let hit = send(&lab, "GET", "/api/v2/mcp").await;
  assert_eq!(hit.status, 405, "{}", hit.text);
  assert_eq!(hit.allow.as_deref(), Some("POST"), "{:?}", hit.allow);
  let hit = send(&lab, "DELETE", "/api/v2/mcp").await;
  assert_eq!(hit.status, 405, "{}", hit.text);
  assert_eq!(hit.allow.as_deref(), Some("POST"), "{:?}", hit.allow);
  }

/// A body over the cap is `413`; the normal path runs first.
#[tokio::test]
async fn mcp_oversized_body_is_413()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  // A JSON-RPC tools/list padded past the 64 KiB body cap.
  let pad = " ".repeat((MP_BODY_CAP + 4096) as usize);
  let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"{pad}}}"#);
  let parts = Arc::new(ConnParts
    {
    id: 4,
    proto: "http",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("POST")
    .uri("/api/v2/mcp")
    .header(CONTENT_TYPE, "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("host", "localhost:6868")
    .header(AUTHORIZATION, format!("Bearer {key}"))
    .header("content-length", body.len().to_string())
    .extension(parts)
    .body(axum::body::Body::from(body))
    .expect("request");
  let answer = run(&lab, request).await;
  assert_eq!(answer.status, 413, "{}", answer.text);
  assert_eq!(answer.json.expect("problem")["code"], "payload_too_large", "{}", answer.text);
  }

/// Bad arguments are the protocol's invalid-params error (SPEC §32 M8):
/// an unknown member, a wrong type, `amps` 0 and 256, a PIN holding a
/// comma or a newline.
#[tokio::test]
async fn mcp_bad_arguments_are_refused()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path: a well-formed call answers.
  let hit = modern_call(&lab, &key, "get_metrics", json!({"vehicle_id": "CAR", "limit": 5})).await;
  assert!(hit.result()["structuredContent"].is_object(), "{}", hit.text);
  let cases: &[(&str, Value)] = &[
    // Unknown member (additionalProperties: false).
    ("unknown member", json!({"vehicle_id": "CAR", "bogus": 1})),
    // Wrong type.
    ("wrong type", json!({"vehicle_id": "CAR", "amps": "12"})),
    // amps out of range both ways.
    ("amps zero", json!({"vehicle_id": "CAR", "amps": 0})),
    ("amps 256", json!({"vehicle_id": "CAR", "amps": 256})),
    // A PIN holding a comma or a newline.
    ("pin comma", json!({"vehicle_id": "CAR", "pin": "12,34"})),
    ("pin newline", json!({"vehicle_id": "CAR", "pin": "12\n34"})),
    // A missing required argument.
    ("missing vehicle", json!({})),
    ];
  for (name, arguments) in cases
    {
    let tool = if arguments.get("amps").is_some() || arguments.get("pin").is_some()
      {
      if arguments.get("amps").is_some()
        {
        "set_charge_current"
        }
      else
        {
        "lock_vehicle"
        }
      }
    else
      {
      "get_metrics"
      };
    let hit = modern_call(&lab, &key, tool, arguments.clone()).await;
    assert_eq!(hit.error()["code"], -32602, "{name}: {}", hit.text);
    }
  }

/// A vehicle with no module uplink answers a tool error with
/// `vehicle_offline`, not a protocol error (SPEC §7.4, §32 M8).
#[tokio::test]
async fn mcp_offline_vehicle_is_a_tool_error()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path first: a read tool answers even offline.
  let hit = modern_call(&lab, &key, "get_vehicle", json!({"vehicle_id": "CAR"})).await;
  assert!(hit.result()["structuredContent"].is_object(), "{}", hit.text);
  let hit = modern_call(&lab, &key, "start_charge", json!({"vehicle_id": "CAR"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "vehicle_offline", "{}", hit.text);
  assert_eq!(result["structuredContent"]["status"], 409, "{}", hit.text);
  }

/// Two keys of two users, many interleaved calls: no result crosses
/// (SPEC §32 M5 — the caller comes from the request only).
#[tokio::test]
async fn mcp_concurrent_callers_keep_their_own_identity()
  {
  let lab = Arc::new(app().await);
  let first = Arc::new(lab.key(lab.driver_id, &["read"]).await);
  let second = Arc::new(lab.key(lab.other_id, &["read"]).await);
  let mut tasks = Vec::new();
  for round in 0..6_u32
    {
    for (expected, token) in [("CAR", first.clone()), ("OTHR", second.clone())]
      {
      let lab = lab.clone();
      tasks.push(tokio::spawn(async move
        {
        let body = json!(
          {
          "jsonrpc": "2.0",
          "id": i64::from(round),
          "method": "tools/call",
          "params":
            {
            "name": "get_vehicle",
            "arguments":
              {
              "vehicle_id": expected,
              },
            "_meta":
              {
              "io.modelcontextprotocol/protocolVersion": "2026-07-28",
              "io.modelcontextprotocol/clientCapabilities":
                {},
              },
            },
          });
        let headers = [("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/call"), ("mcp-name", "get_vehicle")];
        let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, *value)).collect();
        let hit = post(&lab, Some(&token), &body.to_string(), &headers).await;
        assert_eq!(hit.status, 200, "{}", hit.text);
        let vehicle = hit.result()["structuredContent"]["id"].as_str().expect("vehicle").to_string();
        (expected.to_string(), vehicle)
        }));
      }
    }
  let mut first_rows = 0;
  let mut second_rows = 0;
  for task in tasks
    {
    let (expected, vehicle) = task.await.expect("task");
    if expected == "CAR"
      {
      first_rows += 1;
      assert_eq!(vehicle, "CAR", "a result crossed callers");
      }
    else
      {
      second_rows += 1;
      assert_eq!(vehicle, "OTHR", "a result crossed callers");
      }
    }
  assert_eq!(first_rows, 6);
  assert_eq!(second_rows, 6);
  }

/// A `2026-07-28` request with its headers and `_meta` lists the tools.
#[tokio::test]
async fn mcp_modern_request_lists_tools()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = modern_list(&lab, &key).await;
  let names = hit.tool_names();
  assert!(names.contains(&"list_vehicles".to_string()), "{names:?}");
  assert!(names.contains(&"get_command".to_string()), "{names:?}");
  // The read tools carry `readOnlyHint` (SPEC §32 M9).
  let tools = hit.result()["tools"].as_array().expect("tools");
  let list_vehicles = tools.iter().find(|tool| tool["name"] == "list_vehicles").expect("tool");
  assert_eq!(list_vehicles["annotations"]["readOnlyHint"], true, "{list_vehicles}");
  }

/// A `2025-06-18` client with no session id: initialize, then list, then
/// call (SPEC §32 M2 — no session is kept).
#[tokio::test]
async fn mcp_legacy_initialize_then_list_then_call()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = initialize(&lab, &key).await;
  let result = hit.result();
  assert_eq!(result["protocolVersion"], "2025-06-18", "{}", hit.text);
  assert_eq!(result["serverInfo"]["name"], "ovms-server-x", "{}", hit.text);
  assert!(result["capabilities"]["tools"].is_object(), "{}", hit.text);
  // No session id anywhere in the answer.
  assert!(!hit.text.contains("Mcp-Session-Id"), "{}", hit.text);
  let names = legacy_list(&lab, &key).await.tool_names();
  assert!(names.contains(&"list_vehicles".to_string()), "{names:?}");
  let hit = legacy_call(&lab, &key, "list_vehicles", json!({})).await;
  let structured = hit.result()["structuredContent"].as_object().expect("structured");
  assert!(structured.contains_key("items"), "{}", hit.text);
  }

/// The three OAuth and OpenID discovery paths answer `404`, with or
/// without a path suffix; every other `/.well-known/` path keeps the UI
/// fallback (SPEC §32 M10).
#[tokio::test]
async fn well_known_oauth_probes_are_404()
  {
  let lab = app().await;
  for path in
    [
    "/.well-known/oauth-protected-resource",
    "/.well-known/oauth-protected-resource/metadata",
    "/.well-known/oauth-authorization-server",
    "/.well-known/oauth-authorization-server/v1",
    "/.well-known/openid-configuration",
    "/.well-known/openid-configuration/",
    ]
    {
    let hit = send(&lab, "GET", path).await;
    assert_eq!(hit.status, 404, "{path}: {}", hit.text);
    }
  // The UI fallback keeps answering the other well-known paths.
  let hit = send(&lab, "GET", "/.well-known/change-password").await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  }

/// Every tool's schema is well formed: `required` has no
/// duplicates, every required name is a property, `additionalProperties`
/// is false, and range strings carry `minLength`/`maxLength`.
#[tokio::test]
async fn mcp_tool_schemas_are_well_formed()
  {
  let lab = app().await;
  lab.set_raw_console(true);
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path: the list answers, with every tool of the key.
  let tools = modern_list(&lab, &key).await.result()["tools"].as_array().expect("tools").clone();
  assert!(tools.len() >= 15, "{} tools", tools.len());
  for tool in &tools
    {
    let schema = &tool["inputSchema"];
    assert_eq!(schema["additionalProperties"], false, "{tool}");
    let required: Vec<&str> = schema["required"].as_array().expect("required").iter().map(|name| name.as_str().expect("name")).collect();
    let mut unique = required.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), required.len(), "duplicates in {required:?} of {}", tool["name"]);
    let properties = schema["properties"].as_object().expect("properties");
    for name in &required
      {
      assert!(properties.contains_key(*name), "{name} required but not a property of {}", tool["name"]);
      }
    }
  // `vehicle_id` once, then the tool's own
  // arguments.
  let required_of = |name: &str|
    {
    let tool = tools.iter().find(|tool| tool["name"] == name).expect("tool").clone();
    schema_required(&tool)
    };
  assert_eq!(required_of("set_charge_mode"), vec!["vehicle_id", "mode"], "set_charge_mode");
  assert_eq!(required_of("set_charge_current"), vec!["vehicle_id", "amps"], "set_charge_current");
  assert_eq!(required_of("set_climate"), vec!["vehicle_id", "on"], "set_climate");
  assert_eq!(required_of("lock_vehicle"), vec!["vehicle_id", "pin"], "lock_vehicle");
  // Strings with a range carry `minLength` and `maxLength`.
  let schema = |name: &str, property: &str|
    {
    tools.iter().find(|tool| tool["name"] == name).expect("tool")["inputSchema"]["properties"][property].clone()
    };
  assert_eq!(schema("lock_vehicle", "pin")["minLength"], 1, "{}", schema("lock_vehicle", "pin"));
  assert_eq!(schema("lock_vehicle", "pin")["maxLength"], 32, "{}", schema("lock_vehicle", "pin"));
  assert_eq!(schema("run_console_command", "command")["maxLength"], 512, "{}", schema("run_console_command", "command"));
  assert_eq!(schema("get_metrics", "vehicle_id")["maxLength"], 32, "{}", schema("get_metrics", "vehicle_id"));
  }

/// The `required` list of one tool's schema.
fn schema_required(tool: &Value) -> Vec<String>
  {
  tool["inputSchema"]["required"].as_array().expect("required").iter().map(|name| name.as_str().expect("name").to_string()).collect()
  }

/// The read tools' `limit` bounds match their operations: 1 to
/// 1000 for the paged lists, 1 to 200 with default 50 for
/// `list_notifications`.
#[tokio::test]
async fn mcp_read_tool_limits_match_rest()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path first: both tools answer with their maximum.
  let hit = modern_call(&lab, &key, "get_metrics", json!({"vehicle_id": "CAR", "limit": 1000})).await;
  assert!(hit.result()["structuredContent"].is_object(), "{}", hit.text);
  let hit = modern_call(&lab, &key, "list_notifications", json!({"vehicle_id": "CAR", "limit": 200})).await;
  assert!(hit.result()["structuredContent"].is_object(), "{}", hit.text);
  // The schemas say what the operations bound.
  let tools = modern_list(&lab, &key).await.result()["tools"].as_array().expect("tools").clone();
  let property = |tool: &str, property: &str|
    {
    tools.iter().find(|item| item["name"] == tool).expect("tool")["inputSchema"]["properties"][property].clone()
    };
  assert_eq!(property("get_metrics", "limit")["maximum"], 1000, "{}", property("get_metrics", "limit"));
  assert_eq!(property("get_history", "limit")["maximum"], 1000, "{}", property("get_history", "limit"));
  assert_eq!(property("list_notifications", "limit")["maximum"], 200, "{}", property("list_notifications", "limit"));
  assert_eq!(property("list_notifications", "limit")["minimum"], 1, "{}", property("list_notifications", "limit"));
  // And the operation refuses what its REST answers refuse.
  let hit = modern_call(&lab, &key, "get_metrics", json!({"vehicle_id": "CAR", "limit": 1001})).await;
  assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
  let hit = modern_call(&lab, &key, "list_notifications", json!({"vehicle_id": "CAR", "limit": 201})).await;
  assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
  }

/// `list_vehicles` pages like `vehicles.list`: `limit` cuts the
/// page, `cursor` walks it.
#[tokio::test]
async fn mcp_list_vehicles_pages()
  {
  let lab = app().await;
  vehicle(&lab.auth, &lab.core, "CAR2", lab.driver_id).await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path: both vehicles answer in one page.
  let hit = modern_call(&lab, &key, "list_vehicles", json!({})).await;
  let content = hit.result()["structuredContent"].as_object().expect("structured");
  assert_eq!(content["items"].as_array().expect("items").len(), 2, "{}", hit.text);
  // One per page, cursor to the next.
  let hit = modern_call(&lab, &key, "list_vehicles", json!({"limit": 1})).await;
  let content = hit.result()["structuredContent"].as_object().expect("structured");
  let items = content["items"].as_array().expect("items");
  assert_eq!(items.len(), 1, "{}", hit.text);
  let cursor = content["next_cursor"].as_str().expect("cursor").to_string();
  let first = items[0]["id"].as_str().expect("id").to_string();
  let hit = modern_call(&lab, &key, "list_vehicles", json!({"limit": 1, "cursor": cursor})).await;
  let content = hit.result()["structuredContent"].as_object().expect("structured");
  let items = content["items"].as_array().expect("items");
  assert_eq!(items.len(), 1, "{}", hit.text);
  let second = items[0]["id"].as_str().expect("id").to_string();
  assert_ne!(first, second, "{}", hit.text);
  assert!(content["next_cursor"].is_null(), "{}", hit.text);
  }

/// A `validation` problem from the operation is the protocol's
/// invalid-params error with the problem's field errors in `data`.
/// The errors name the argument; no argument value rides in them.
#[tokio::test]
async fn mcp_validation_error_names_the_argument()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path: a well-formed UUID the operation can look up (the
  // command does not exist — a tool error, not a protocol error).
  let hit = modern_call(&lab, &key, "get_command", json!({"vehicle_id": "CAR", "command_id": "00000000-0000-0000-0000-000000000000"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "not_found", "{}", hit.text);
  // A UUID that is not a UUID: invalid params, the field error in `data`.
  let hit = modern_call(&lab, &key, "get_command", json!({"vehicle_id": "CAR", "command_id": "not-a-uuid"})).await;
  let error = hit.error();
  assert_eq!(error["code"], -32602, "{}", hit.text);
  let data = error["data"].as_array().expect("data").clone();
  assert!(!data.is_empty(), "{}", hit.text);
  assert_eq!(data[0]["pointer"], "/params/command_id", "{}", hit.text);
  // No argument value appears in the data.
  let text = error["data"].to_string();
  assert!(!text.contains("not-a-uuid"), "{text}");
  assert!(!text.contains("CAR"), "{text}");
  // Schema-level refusals (checked before the operation) carry no data.
  let hit = modern_call(&lab, &key, "get_metrics", json!({"vehicle_id": "CAR", "bogus": 1})).await;
  assert_eq!(hit.error()["code"], -32602, "{}", hit.text);
  assert!(hit.error()["data"].is_null(), "{}", hit.text);
  }

/// The raw console command refuses control characters; a comma stays
/// allowed. REST keeps its own rule.
#[tokio::test]
async fn mcp_console_refuses_control_characters()
  {
  let lab = app_with(true, true).await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path: a plain command passes the schema and runs (the
  // vehicle has no module, so the answer is the offline tool error).
  let hit = modern_call(&lab, &key, "run_console_command", json!({"vehicle_id": "CAR", "command": "stat"})).await;
  let result = hit.result();
  assert_eq!(result["isError"], true, "{}", hit.text);
  assert_eq!(result["structuredContent"]["code"], "vehicle_offline", "{}", hit.text);
  // A comma is not a control character: it passes the schema too.
  let hit = modern_call(&lab, &key, "run_console_command", json!({"vehicle_id": "CAR", "command": "st,at"})).await;
  let result = hit.result();
  assert_eq!(result["structuredContent"]["code"], "vehicle_offline", "{}", hit.text);
  // Control characters are refused as invalid params.
  for command in ["stat\n", "st\u{1}at", "stat\t"]
    {
    let hit = modern_call(&lab, &key, "run_console_command", json!({"vehicle_id": "CAR", "command": command})).await;
    assert_eq!(hit.error()["code"], -32602, "{command:?}: {}", hit.text);
    }
  }

/// `initialize` reports the server's real version, not a placeholder
#[tokio::test]
async fn mcp_reports_the_server_version()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path: the tools answer.
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  let hit = initialize(&lab, &key).await;
  let info = hit.result()["serverInfo"].as_object().expect("serverInfo");
  assert_eq!(info["name"], "ovms-server-x", "{}", hit.text);
  assert_eq!(info["version"], "5.0.20261224-test", "{}", hit.text);
  }

/// The streamable-HTTP answers of rmcp, through the endpoint:
/// `406` for a bad `Accept`, `415` for a bad `Content-Type`, `202` for a
/// notification, `400` for a batch, and `-32601` for an unknown method —
/// `404` from a modern client, `200` from a legacy one.
#[tokio::test]
async fn mcp_http_answers()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read"]).await;
  // The normal path: a well-formed request answers 200.
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  // A request the client cannot accept: 406.
  let hit = post_raw(&lab, Some(&key), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, Some("application/json"), Some("text/plain"), &[]).await;
  assert_eq!(hit.status, 406, "{}", hit.text);
  // A body the server cannot accept: 415.
  let hit = post_raw(&lab, Some(&key), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, Some("text/plain"), Some("application/json, text/event-stream"), &[]).await;
  assert_eq!(hit.status, 415, "{}", hit.text);
  // A notification is accepted with 202 and no JSON-RPC body.
  let hit = post(&lab, Some(&key), r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &[]).await;
  assert_eq!(hit.status, 202, "{}", hit.text);
  // A batch is refused with 400.
  let hit = post(&lab, Some(&key), r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#, &[]).await;
  assert_eq!(hit.status, 400, "{}", hit.text);
  // An unknown method: a modern client gets 404, a legacy one 200 — both
  // with the `-32601` JSON-RPC error.
  let body = json!(
    {
    "jsonrpc": "2.0",
    "id": 9,
    "method": "no/such/method",
    "params":
      {
      "_meta":
        {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":
          {},
        },
      },
    });
  let headers = [("mcp-protocol-version", "2026-07-28"), ("mcp-method", "no/such/method")];
  let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, *value)).collect();
  let hit = post(&lab, Some(&key), &body.to_string(), &headers).await;
  assert_eq!(hit.status, 404, "{}", hit.text);
  assert_eq!(hit.json.as_ref().expect("json")["error"]["code"], -32601, "{}", hit.text);
  let legacy = json!(
    {
    "jsonrpc": "2.0",
    "id": 9,
    "method": "no/such/method",
    });
  let hit = post(&lab, Some(&key), &legacy.to_string(), &[]).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  assert_eq!(hit.json.as_ref().expect("json")["error"]["code"], -32601, "{}", hit.text);
  }

/// A `tools/call` sent as a notification is accepted with `202` and sends
/// nothing: no second command reaches the vehicle.
#[tokio::test]
async fn mcp_tools_call_as_a_notification_sends_nothing()
  {
  let lab = app().await;
  let key = lab.key(lab.driver_id, &["read", "command"]).await;
  // The normal path: the same call with an id runs — the vehicle is
  // offline, so the refusal is one logged command.
  let hit = modern_call(&lab, &key, "wake_vehicle", json!({"vehicle_id": "CAR"})).await;
  assert_eq!(hit.result()["structuredContent"]["code"], "vehicle_offline", "{}", hit.text);
  let hit = get_rest(&lab, &key, "/api/v2/vehicles/CAR/commands").await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  assert_eq!(hit.json.as_ref().expect("json")["items"].as_array().expect("items").len(), 1, "the call with an id logged one command: {}", hit.text);
  // As a notification: 202, and no JSON-RPC body.
  let body = r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"wake_vehicle","arguments":{"vehicle_id":"CAR"}}}"#;
  let hit = post(&lab, Some(&key), body, &[]).await;
  assert_eq!(hit.status, 202, "{}", hit.text);
  // The log is unchanged: the notification sent no command.
  let hit = get_rest(&lab, &key, "/api/v2/vehicles/CAR/commands").await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  assert_eq!(hit.json.as_ref().expect("json")["items"].as_array().expect("items").len(), 1, "the notification must not send a command: {}", hit.text);
  }

/// A disabled account's key and an expired key are refused.
#[tokio::test]
async fn mcp_disabled_user_and_expired_key_are_refused()
  {
  let lab = app().await;
  // The normal path: a live key of a live account answers.
  let key = lab.key(lab.driver_id, &["read"]).await;
  let hit = legacy_list(&lab, &key).await;
  assert_eq!(hit.status, 200, "{}", hit.text);
  // An expired key: the row stays, the expiry refuses it like a wrong
  // secret — `401` with the Bearer challenge (SPEC §32 M3).
  let (id, expired) = lab.auth.create_api_key(lab.driver_id, "expiring", &["read".to_string()]).await.expect("key");
  let update = ovms_store::ApiKeyUpdate
    {
    name: "expiring".to_string(),
    permissions: vec!["read".to_string()],
    expires_at: Some(unix_ms() - 1_000),
    };
  lab.store.update_api_key(&id, &update).await.expect("expiry");
  let hit = post(&lab, Some(expired.expose()), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &[]).await;
  assert_eq!(hit.status, 401, "{}", hit.text);
  assert!(hit.authenticate.as_deref().is_some_and(|value| value.starts_with("Bearer")), "{:?}", hit.authenticate);
  // A disabled account's live key: `403` `account_disabled`, exactly as
  // REST answers the same credential.
  let victim = ovms_user(&lab.core, "victim", false).await;
  let victim_key = lab.key(victim.id, &["read"]).await;
  let patch = ovms_store::UserUpdate
    {
    email: victim.email.clone(),
    email_verified: victim.email_verified,
    email_proven: None,
    password_hash: victim.password_hash.clone(),
    must_change_password: victim.must_change_password,
    disabled: true,
    is_admin: victim.is_admin,
    updated_at: unix_ms(),
    last_login_at: victim.last_login_at,
    };
  lab.core.registry().update_user(victim.id, &patch).await.expect("disable");
  let hit = post(&lab, Some(&victim_key), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &[]).await;
  assert_eq!(hit.status, 403, "{}", hit.text);
  assert_eq!(hit.json.expect("problem")["code"], "account_disabled", "{}", hit.text);
  }
