// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The app settings store over HTTP v2 (SPEC §33.9): sign-in sessions
//! only, private to the caller, and the key pattern. The store-side
//! behaviour (versions, limits, both engines) is `ovms-store`'s suite.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  };
use ovms_core::{Core, CoreLimits};
use ovms_http::
  {
  App,
  HelloLimits,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MinuteGate,
  MqttHand,
  ReloadHook,
  router,
  };
use ovms_store::unix_ms;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixed(HttpSnapshot);

impl HttpSettings for Fixed
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.0.clone()
    }
  }

struct Temp(PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

/// The settings snapshot of the suite, with the app settings limits.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: "https://ovms.test".to_string(),
    public_name: "OVMS Test".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    registration: true,
    password_reset: false,
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 100,
    password_reset_per_hour: 100,
    totp_per_minute: 100,
    ceremony_per_minute: 100,
    democar_public: false,
    demo_owner: String::new(),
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

/// Starts the lab: seeded store, router and auth.
async fn lab() -> (Temp, App, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-appdata-http-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = ovms_store::HistoryStore::none();
  let core = Core::open(store.clone(), history.clone(), CoreLimits::default()).await.expect("core");
  let limits = AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 16,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..Default::default()
    };
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), limits).await.expect("auth");
  // Verification is off, so no mail flows; the sink keeps the service whole.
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
    })
    .expect("mail");
  let reload = ReloadHook::new();
  reload.install(|| Ok(()));
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store: store.clone(),
    history,
    mail,
    push: ovms_push::handle(),
    push_gate: MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: MinuteGate::new(),
    notify_gate: MinuteGate::new(),
    ceremony_gate: MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: MinuteGate::new(),
    reload,
    version: "5.0.20261231-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let app = router(Arc::new(Fixed(snapshot())), false, services);
  (Temp(dir), app, auth)
  }

/// One request through the router with a bearer token, or none.
async fn req(app: &App, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (u16, Value)
  {
  let mut builder = http::Request::builder().method(method).uri(path);
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  let request = match body
    {
    Some(body) => builder.header(http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).expect("request"),
    None => builder.body(axum::body::Body::empty()).expect("request"),
    };
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  let parsed = if bytes.is_empty()
    {
    Value::Null
    }
  else
    {
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  (status, parsed)
  }

/// Register an account and sign in; returns the access token.
async fn signup(app: &App, username: &str) -> String
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": format!("{username}-pass-01"), "email": format!("{username}@example.test")})), None).await;
  assert_eq!(registered.0, 201, "{}", registered.1);
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": format!("{username}-pass-01")})), None).await;
  assert_eq!(signed.0, 200, "{}", signed.1);
  signed.1["access_token"].as_str().expect("access_token").to_string()
  }

/// A ready admin: the initial password is replaced, so the account
/// operations answer normally; returns the fresh access token.
async fn admin_token(app: &App, temp: &Temp) -> String
  {
  let initial = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let initial = initial.trim().to_string();
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": initial})), None).await;
  assert_eq!(signed.0, 200, "{}", signed.1);
  let token = signed.1["access_token"].as_str().expect("access_token").to_string();
  let changed = req(app, "PUT", "/api/v2/me/password", Some(json!({"current_password": initial, "new_password": "admin-pass-02"})), Some(&token)).await;
  assert_eq!(changed.0, 200, "{}", changed.1);
  changed.1["access_token"].as_str().expect("the fresh access token").to_string()
  }

/// The first field error of a problem answer.
fn pointer_of(body: &Value) -> String
  {
  body["errors"][0]["pointer"].as_str().unwrap_or_default().to_string()
  }

/// SPEC §33.9: the three `me.appdata` operations are sign-in sessions
/// only. An API key gets `403` `forbidden` whatever its permissions are,
/// while the same calls with the JWT answer normally.
#[tokio::test]
async fn appdata_refuses_api_keys()
  {
  let (_temp, app, _auth) = lab().await;
  let token = signup(&app, "driver").await;
  // The normal path first: create, read, replace and delete with the JWT.
  let info = req(&app, "GET", "/api/v2", None, Some(&token)).await;
  assert_eq!(info.0, 200, "{}", info.1);
  assert_eq!(info.1["app"]["appdata"], json!(true), "{}", info.1);
  let created = req(&app, "PUT", "/api/v2/me/appdata/panels", Some(json!({"version": 0, "data": {"order": ["soc"]}})), Some(&token)).await;
  assert_eq!(created.0, 200, "{}", created.1);
  assert_eq!(created.1["version"], json!(1), "{}", created.1);
  assert!(created.1.get("data").is_none(), "the set answer has no data: {}", created.1);
  let read = req(&app, "GET", "/api/v2/me/appdata/panels", None, Some(&token)).await;
  assert_eq!(read.0, 200, "{}", read.1);
  assert_eq!(read.1["data"], json!({"order": ["soc"]}), "{}", read.1);
  // An API key. `admin` and `push` are out of a non-admin's reach, and
  // the interactive-only refusal does not care which scopes a key has.
  let minted = req(&app, "POST", "/api/v2/me/keys", Some(json!({"name": "key", "permissions": ["read", "command", "vehicle", "mqtt", "v2"]})), Some(&token)).await;
  assert_eq!(minted.0, 201, "{}", minted.1);
  let key = minted.1["key"].as_str().expect("key secret").to_string();
  for (method, path, body) in
    [
    ("GET", "/api/v2/me/appdata/panels", None),
    ("PUT", "/api/v2/me/appdata/panels", Some(json!({"version": 1, "data": {"order": []}}))),
    ("DELETE", "/api/v2/me/appdata/panels", None),
    ]
    {
    let (status, body) = req(&app, method, path, body, Some(&key)).await;
    assert_eq!(status, 403, "{method} {path}: {}", body);
    assert_eq!(body["code"], json!("forbidden"), "{}", body);
    }
  // The document survived the refused writes.
  let read = req(&app, "GET", "/api/v2/me/appdata/panels", None, Some(&token)).await;
  assert_eq!(read.0, 200, "{}", read.1);
  assert_eq!(read.1["data"], json!({"order": ["soc"]}), "{}", read.1);
  }

/// SPEC §33.9: all three operations act on the caller's own documents.
/// Another user's key and an admin's key are the same `404` as an unknown
/// one, and a create writes the caller's own row only.
#[tokio::test]
async fn appdata_is_private_to_the_user()
  {
  let (_temp, app, _auth) = lab().await;
  let left = signup(&app, "left").await;
  let right = signup(&app, "right").await;
  let admin = admin_token(&app, &_temp).await;
  // The normal path first: left owns a document.
  let created = req(&app, "PUT", "/api/v2/me/appdata/solo", Some(json!({"version": 0, "data": "left"})), Some(&left)).await;
  assert_eq!(created.0, 200, "{}", created.1);
  // The other user and the admin see `404 not_found`, on read and delete
  // alike. A `0` create of the same key makes the caller's own document —
  // the namespaces are private — and a version above `0` for the document
  // they do not have is the same `409` as the unknown key is.
  for token in [&right, &admin]
    {
    let (status, body) = req(&app, "GET", "/api/v2/me/appdata/solo", None, Some(token)).await;
    assert_eq!(status, 404, "{}", body);
    assert_eq!(body["code"], json!("not_found"), "{}", body);
    let (status, body) = req(&app, "DELETE", "/api/v2/me/appdata/solo", None, Some(token)).await;
    assert_eq!(status, 404, "{}", body);
    assert_eq!(body["code"], json!("not_found"), "{}", body);
    let (status, body) = req(&app, "PUT", "/api/v2/me/appdata/solo", Some(json!({"version": 1, "data": "intruder"})), Some(token)).await;
    assert_eq!(status, 409, "{}", body);
    assert_eq!(body["code"], json!("appdata_conflict"), "{}", body);
    // The create writes the caller's own row, never left's.
    let (status, body) = req(&app, "PUT", "/api/v2/me/appdata/solo", Some(json!({"version": 0, "data": "intruder"})), Some(token)).await;
    assert_eq!(status, 200, "{}", body);
    let (status, body) = req(&app, "GET", "/api/v2/me/appdata/solo", None, Some(token)).await;
    assert_eq!(status, 200, "{}", body);
    assert_eq!(body["data"], json!("intruder"), "{}", body);
    }
  // Left's document is untouched by all of it.
  let read = req(&app, "GET", "/api/v2/me/appdata/solo", None, Some(&left)).await;
  assert_eq!(read.0, 200, "{}", read.1);
  assert_eq!(read.1["data"], json!("left"), "{}", read.1);
  assert_eq!(read.1["version"], json!(1), "{}", read.1);
  }

/// SPEC §33.9: the key matches `^[a-z0-9][a-z0-9._-]{0,63}$`; any other
/// key is `400` `validation` with the pointer `/params/key`.
#[tokio::test]
async fn appdata_key_pattern()
  {
  let (_temp, app, _auth) = lab().await;
  let token = signup(&app, "driver").await;
  // The normal path first: a valid key, with the dotted and dashed forms
  // the pattern allows.
  for key in ["panels", "a", "0", "paint.colour-2_x", "x".repeat(64).as_str()]
    {
    let path = format!("/api/v2/me/appdata/{key}");
    let (status, body) = req(&app, "PUT", &path, Some(json!({"version": 0, "data": null})), Some(&token)).await;
    assert_eq!(status, 200, "{key}: {}", body);
    }
  // Every other shape is refused on all three operations. The keys travel
  // percent-encoded as path segments (SPEC §9.1).
  for (key, path) in
    [
    ("UPPER", "/api/v2/me/appdata/UPPER"),
    ("Lead", "/api/v2/me/appdata/Lead"),
    (".dot", "/api/v2/me/appdata/.dot"),
    ("-dash", "/api/v2/me/appdata/-dash"),
    ("_under", "/api/v2/me/appdata/_under"),
    ("with space", "/api/v2/me/appdata/with%20space"),
    ("a/b", "/api/v2/me/appdata/a%2Fb"),
    ("a%b", "/api/v2/me/appdata/a%25b"),
    ("65 letters", format!("/api/v2/me/appdata/{}", "x".repeat(65)).as_str()),
    ]
    {
    for (method, body) in
      [
      ("GET", None),
      ("PUT", Some(json!({"version": 0, "data": null}))),
      ("DELETE", None),
      ]
      {
      let (status, answer) = req(&app, method, path, body, Some(&token)).await;
      assert_eq!(status, 400, "{method} {key}: {}", answer);
      assert_eq!(answer["code"], json!("validation"), "{key}: {}", answer);
      assert_eq!(pointer_of(&answer), "/params/key", "{key}: {}", answer);
      }
    }
  }
