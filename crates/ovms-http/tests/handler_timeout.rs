// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! D32 (SPEC §14, review SCL-13): the whole-handler timeout. A handler over
//! `[limits] handler_timeout_seconds` answers 503 problem+json; a normal
//! request is unaffected, and `0` turns the timeout off.

use std::sync::Arc;
use std::time::Duration;

use axum::
  {
  Router,
  routing::get,
  };
use http::header::CONTENT_TYPE;
use ovms_auth::Auth;
use ovms_auth::
  {
  AuthLimits,
  HashLimits,
  LoginLimits,
  };
use ovms_core::Core;
use ovms_core::CoreLimits;
use ovms_http::
  {
  App,
  HelloLimits,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  ReloadHook,
  router,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryStore,
  unix_ms,
  };
use tower::ServiceExt;

struct Fixed(HttpSnapshot, u64);

impl HttpSettings for Fixed
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.0.clone()
    }

  /// The handler timeout the fixture was built with.
  fn handler_timeout_seconds(&self) -> u64
    {
    self.1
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

/// The settings snapshot for the timeout suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 1_048_576,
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

/// Starts the app with the handler timeout set in seconds.
async fn app(seconds: u64) -> (Temp, App)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-handler-timeout-{}-{n}", std::process::id()));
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
    auth,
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
    version: "5.0.20261220-test".to_string(),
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
  // The timeout layer covers every route, the extras included. A slow
  // handler and a fast one sit next to each other.
  let extra = Router::new()
    .route("/slow", get(||
      async
        {
        tokio::time::sleep(Duration::from_secs(3)).await;
        "slow"
        }))
    .route("/fast", get(|| async
      {
      "fast"
      }));
  let app = router(Arc::new(Fixed(snapshot(), seconds)), false, services).with_extra(extra);
  (Temp(dir), app)
  }

/// One GET, as (status, body text, content type).
async fn send_get(app: &App, path: &str) -> (u16, String, Option<String>)
  {
  let response = app
    .axum()
    .oneshot(axum::http::Request::builder().uri(path).body(axum::body::Body::empty()).expect("request"))
    .await
    .expect("response");
  let status = response.status().as_u16();
  let content_type = response.headers().get(CONTENT_TYPE).and_then(|value| value.to_str().ok().map(str::to_string));
  let bytes = axum::body::to_bytes(response.into_body(), 4096).await.expect("body");
  (status, String::from_utf8_lossy(&bytes).into_owned(), content_type)
  }

/// The normal path first: a fast handler answers 200, then a handler over
/// the 1 s timeout answers 503 problem+json.
#[tokio::test]
async fn handler_timeout()
  {
  let (_temp, app) = app(1).await;
  let (status, body, _content_type) = send_get(&app, "/fast").await;
  assert_eq!(status, 200, "{body}");
  let (status, body, content_type) = send_get(&app, "/slow").await;
  assert_eq!(status, 503, "{body}");
  assert_eq!(content_type.as_deref(), Some("application/problem+json"), "{content_type:?}");
  assert!(body.contains("\"code\":\"unavailable\""), "{body}");
  }

/// `0` turns the timeout off: the slow handler finishes.
#[tokio::test]
async fn handler_timeout_zero_is_off()
  {
  let (_temp, app) = app(0).await;
  let (status, body, _) = send_get(&app, "/slow").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body, "slow");
  }
