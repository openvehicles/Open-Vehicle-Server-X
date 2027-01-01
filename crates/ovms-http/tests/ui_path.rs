// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 round a6u: `[http] ui_path` (SPEC §12, §15). The UI, its assets
//! and its client routes are served under `ui_path` only, the index page
//! carries a matching `<base href>`, the server's mail links include the
//! path, and the value hot-reloads. Each named test asserts the normal path
//! before the refusal.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::
  {
  Arc,
  RwLock,
  };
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
  router,
  App,
  ClientSlot,
  ConnParts,
  HelloLimits,
  HourGate,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MinuteGate,
  MqttHand,
  Rebind,
  ReloadHook,
  };
use ovms_mail::{Mailer, MailSettings, TlsKind, TransportKind};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  };
use serde_json::
  {
  json,
  Value,
  };
use tower::ServiceExt;

/// The snapshot behind a lock, so a test can reload `ui_path` between
/// requests the way a `server.reload` does.
struct Switch(RwLock<HttpSnapshot>);

impl HttpSettings for Switch
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.0.read().expect("lock").clone()
    }
  }

impl Switch
  {
  /// Replaces the UI path in the live settings.
  fn set(&self, ui_path: &str)
    {
    self.0.write().expect("lock").ui_path = ui_path.to_string();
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

/// The settings snapshot with the UI path given.
fn snapshot(ui_path: &str) -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: String::new(),
    public_name: "OVMS Server".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    registration: true,
    password_reset: true,
    email_verification: true,
    email_verification_required: false,
    // SPEC §25 decision 22: `[mail]` is set up, so the server can send mail.
    mail: true,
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
    ui_path: ui_path.to_string(),
    api_keys_per_user: 50,
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    push_registrations_per_minute_per_user: 60,
    appdata_bytes: 65_536,
    appdata_keys: 32,
    }
  }

struct Lab
  {
  temp: Temp,
  app: App,
  switch: Arc<Switch>,
  mail: Mailer,
  }

/// Starts the lab with the UI path given.
async fn lab(ui_path: &str) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-ui-path-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = HistoryStore::none();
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
  let mail = Mailer::open(&MailSettings
    {
    from: "OVMS <ovms@ovms.test>".to_string(),
    transport: TransportKind::Sink,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: TlsKind::None,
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
    auth,
    store: store.clone(),
    history,
    mail: mail.clone(),
    push: ovms_push::handle(),
    push_gate: MinuteGate::new(),
    registration_gate: HourGate::new(),
    reset_gate: HourGate::new(),
    totp_gate: MinuteGate::new(),
    notify_gate: MinuteGate::new(),
    ceremony_gate: MinuteGate::new(),
    push_resend_gate: HourGate::new(),
    push_register_gate: MinuteGate::new(),
    reload,
    version: "5.0.20261218-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let switch = Arc::new(Switch(RwLock::new(snapshot(ui_path))));
  let app = router(switch.clone(), false, services);
  Lab
    {
    temp: Temp(dir),
    app,
    switch,
    mail,
    }
  }

/// A GET through the full middleware stack: status, content type, CSP, and
/// the body as text.
async fn get(app: &App, path: &str) -> (u16, String, Option<String>, String)
  {
  let request = http::Request::builder().method("GET").uri(path).body(axum::body::Body::empty()).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let content_type = response.headers().get(http::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_string);
  let csp = response.headers().get(http::header::CONTENT_SECURITY_POLICY).and_then(|value| value.to_str().ok()).map(str::to_string);
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  (status, content_type.unwrap_or_default(), csp, String::from_utf8_lossy(&bytes).into_owned())
  }

/// The `.eml` bodies in the mail sink, oldest first.
async fn eml_texts(lab: &Lab) -> Vec<String>
  {
  lab.mail.flush().await;
  let mut files: Vec<PathBuf> = std::fs::read_dir(sink_dir(lab))
    .expect("sink")
    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("eml"))
    .collect();
  files.sort_by_key(|path|
    {
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let mut parts = stem.split('-');
    let stamp = parts.next().and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
    let seq = parts.next().and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
    (stamp, seq)
    });
  files.iter().map(|path| std::fs::read_to_string(path).expect("read eml")).collect()
  }

/// The mail sink directory the lab's mailer writes to.
fn sink_dir(lab: &Lab) -> PathBuf
  {
  lab.temp.0.join("mail-sink")
  }

/// A registration from a chosen peer address: the router's client-address
/// layer turns the connection parts into the address the gate keys on.
async fn register(lab: &Lab, username: &str, password: &str, email: &str) -> (u16, Value)
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "tcp",
    peer: std::net::SocketAddr::new("203.0.113.10".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("POST")
    .uri("/api/v2/auth/register")
    .header(http::header::CONTENT_TYPE, "application/json")
    .extension(parts)
    .body(axum::body::Body::from(json!({"username": username, "password": password, "email": email}).to_string()))
    .expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  let body = if bytes.is_empty()
    {
    Value::Null
    }
  else
    {
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
  (status, body)
  }

struct NoSlot;

impl ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: IpAddr) -> Rebind
    {
    Rebind::Ok
    }
  }

/// SPEC §15: with `ui_path = "/app/"` the UI index and every client route
/// below it answer `index.html` under `/app/`, while the paths above it do
/// not serve the UI. (The `OVMS_SKIP_WEB_BUILD=1` dist holds only the
/// placeholder `index.html`, so an asset path is proven by its 404: a
/// missing file never falls back to the index page.)
#[tokio::test]
async fn ui_path_app_serves_index_and_client_routes()
  {
  let lab = lab("/app/").await;
  // The UI root and a deep client route: both the index page.
  for path in ["/app/", "/app/vehicles/DEMO", "/app/sign-in", "/app/index.html"]
    {
    let (status, content_type, csp, body) = get(&lab.app, path).await;
    assert_eq!(status, 200, "{path}");
    assert_eq!(content_type, "text/html; charset=utf-8", "{path}");
    // A `site` build gives the UI root the landing home's head, whose
    // title replaces the index page's own (round x8, SPEC §15.1); the
    // other routes keep the index page's title.
    let marker = if path == "/app/" && cfg!(feature = "site")
      {
      "Open Source Electric Vehicle Telemetry"
      }
    else
      {
      "OVMS"
      };
    assert!(body.contains(marker), "{path}: {body}");
    // The `Content-Security-Policy` rides the UI as before (SPEC §14).
    assert_eq!(csp.as_deref(), Some(ovms_http::content_security_policy("", "").as_str()), "{path}");
    }
  // A missing hashed asset under the base is 404, not the index page.
  let (status, content_type, _, body) = get(&lab.app, "/app/assets/index-Ab12cd34.js").await;
  assert_eq!(status, 404);
  assert_ne!(content_type, "text/html; charset=utf-8", "a missing asset is never the UI: {body}");
  assert!(body.is_empty(), "{body}");
  }

/// SPEC §15: with `ui_path = "/app/"` the origin root is not the UI. The
/// normal path (the UI answers under `/app/`) runs first.
#[tokio::test]
async fn ui_path_app_root_is_not_the_ui()
  {
  let lab = lab("/app/").await;
  let (status, content_type, _, _) = get(&lab.app, "/app/").await;
  assert_eq!(status, 200);
  assert_eq!(content_type, "text/html; charset=utf-8", "the normal path still serves the UI");
  // The root and a client-route-looking path above the base never serve
  // the UI; they fall through to the server's own routing (404 problem).
  for path in ["/", "/vehicles", "/sign-in"]
    {
    let (status, content_type, _, body) = get(&lab.app, path).await;
    assert_eq!(status, 404, "{path}: {body}");
    assert_eq!(content_type, "application/problem+json", "{path}");
    assert!(!body.contains("<base"), "{path}: the UI never leaks to the root");
    }
  }

/// SPEC §15: the served index page carries `<base href="{ui_path}">` in its
/// head — replaced when a base is already there, inserted otherwise.
#[tokio::test]
async fn ui_path_index_has_base_href()
  {
  // The default first: the base is the root.
  let root = lab("/").await;
  let (status, _, _, body) = get(&root.app, "/").await;
  assert_eq!(status, 200);
  assert!(body.contains("<base href=\"/\">"), "the root UI gets its base: {body}");
  // A sub-path UI gets the matching base.
  let app = lab("/app/").await;
  let (status, _, _, body) = get(&app.app, "/app/").await;
  assert_eq!(status, 200);
  assert!(body.contains("<base href=\"/app/\">"), "the sub-path UI gets its base: {body}");
  // The deep client route serves the same page with the same base.
  let (status, _, _, body) = get(&app.app, "/app/vehicles/DEMO").await;
  assert_eq!(status, 200);
  assert!(body.contains("<base href=\"/app/\">"), "the fallback index keeps the base: {body}");
  }

/// SPEC §9.1, §15: the verification link in the mail is `public_url` +
/// `ui_path` + the route, with no doubled slash.
#[tokio::test]
async fn ui_path_mail_links_include_ui_path()
  {
  let lab = lab("/app/").await;
  lab.switch.0.write().expect("lock").public_url = "https://ovms.test".to_string();
  // The normal path first: the registration goes through and the mail is
  // delivered.
  let (status, body) = register(&lab, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(status, 201, "{body}");
  let mails = eml_texts(&lab).await;
  assert_eq!(mails.len(), 1, "the verification mail is delivered: {mails:?}");
  assert!(mails[0].contains("https://ovms.test/app/verify-email?token="), "the link sits under ui_path: {}", mails[0]);
  // The default path stays a single slash, at the origin.
  lab.switch.set("/");
  let (status, body) = register(&lab, "vera2", "vera-pass-01", "vera2@example.test").await;
  assert_eq!(status, 201, "{body}");
  let mails = eml_texts(&lab).await;
  assert!(mails[1].contains("https://ovms.test/verify-email?token="), "the root link is unchanged: {}", mails[1]);
  }

/// SPEC §12: `ui_path` hot-reloads. The next request after the reload uses
/// the new value, on both sides of it.
#[tokio::test]
async fn ui_path_hot_reload()
  {
  let lab = lab("/").await;
  // The normal path first: at the root, `/` is the UI.
  let (status, content_type, _, _) = get(&lab.app, "/").await;
  assert_eq!(status, 200);
  assert_eq!(content_type, "text/html; charset=utf-8");
  // The reload moves the UI to `/app/`: the root stops being the UI and
  // the base answers at once.
  lab.switch.set("/app/");
  let (status, _, _, body) = get(&lab.app, "/").await;
  assert_eq!(status, 404, "the root is not the UI after the reload: {body}");
  let (status, _, _, body) = get(&lab.app, "/app/").await;
  assert_eq!(status, 200, "the moved UI answers after the reload: {body}");
  assert!(body.contains("<base href=\"/app/\">"), "{body}");
  // And back again.
  lab.switch.set("/");
  let (status, content_type, _, _) = get(&lab.app, "/").await;
  assert_eq!(status, 200);
  assert_eq!(content_type, "text/html; charset=utf-8", "the reload back serves the UI at the root");
  }
