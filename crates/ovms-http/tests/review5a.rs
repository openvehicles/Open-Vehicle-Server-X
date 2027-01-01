// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 round fx5a: the global middleware covers routes merged in after
//! the router is built (review sec H1 / spec P0-1).
//!
//! `App::with_extra` merges before the layers, so a route the discussion
//! feature adds gets the same security headers, client address and body
//! timeout as a built-in route. A handler that set its own CSP keeps it.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::
  {
  atomic::
    {
    AtomicUsize,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use axum::extract::Extension;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use http::header;
use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  };
use ovms_core::
  {
  Core,
  CoreLimits,
  };
use ovms_http::
  {
  router,
  App,
  ClientIp,
  ConnParts,
  HelloLimits,
  HourGate,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MinuteGate,
  MqttHand,
  ReloadHook,
  };
use ovms_mail::
  {
  Mailer,
  MailSettings,
  TlsKind,
  TransportKind,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  };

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

/// The settings snapshot with the body read window given.
fn snapshot(body_seconds: u64) -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds,
    redirect_to_https: false,
    public_url: String::new(),
    public_name: "OVMS Server".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    registration: true,
    password_reset: true,
    email_verification: true,
    email_verification_required: true,
    mail: false,
    captcha: false,
    features: Vec::new(),
    ui_path: "/".to_string(),
    api_keys_per_user: 50,
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    push_registrations_per_minute_per_user: 60,
    appdata_bytes: 65_536,
    appdata_keys: 32,
    registration_per_hour: 100,
    password_reset_per_hour: 5,
    totp_per_minute: 5,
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
    }
  }

/// The app the discussion feature gets: the built routes, then an extra
/// router merged in, then the layers.
async fn layered(body_seconds: u64, extra: Router) -> App
  {
  static NEXT: AtomicUsize = AtomicUsize::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-review5a-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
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
    kernel: core,
    auth,
    store,
    history: HistoryStore::none(),
    mail,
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
    version: "5.0.20261219-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(AtomicUsize::new(0)),
    mqtt: Arc::new(AtomicUsize::new(0)),
    http: Arc::new(AtomicUsize::new(0)),
    ws: Arc::new(AtomicUsize::new(0)),
    mqtt_hand: MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  // The temp dir lives as long as the test: the process ends with it.
  std::mem::forget(Temp(dir));
  router(Arc::new(Fixed(snapshot(body_seconds))), false, services).with_extra(extra)
  }

/// The address the `client_address` layer stored, echoed back so the test can
/// see the layer ran.
async fn who(Extension(ip): Extension<ClientIp>) -> String
  {
  ip.0.to_string()
  }

/// A handler that sets its own stricter CSP, the way `/files/{id}/{name}`
/// sends `Content-Security-Policy: sandbox` (SPEC §14, §26.8).
async fn sandboxed() -> impl IntoResponse
  {
  ([(header::CONTENT_SECURITY_POLICY, "sandbox")], "file")
  }

/// Review sec H1: a route merged by `with_extra` carries the global security
/// headers, and a CSP the handler set is not replaced.
#[tokio::test]
async fn extra_routes_get_security_headers()
  {
  let extra = Router::new().route("/discuss/plain", get(|| async { "topic" })).route("/discuss/file", get(sandboxed));
  let app = layered(30, extra).await;
  // The normal path: a built-in route already carries the headers.
  let built = http::Request::builder().method("GET").uri("/api/v2").body(axum::body::Body::empty()).expect("request");
  let built = app.axum().clone().oneshot(built).await.expect("response");
  let csp = built.headers().get(header::CONTENT_SECURITY_POLICY).and_then(|value| value.to_str().ok()).unwrap_or("");
  assert!(csp.contains("default-src 'self'"), "a built-in route carries the CSP: {csp}");
  // The merged route gets the same headers.
  let request = http::Request::builder().uri("/discuss/plain").body(axum::body::Body::empty()).expect("request");
  let response = app.axum().clone().oneshot(request).await.expect("response");
  assert_eq!(response.status(), 200);
  let headers = response.headers();
  let csp = headers.get(header::CONTENT_SECURITY_POLICY).and_then(|value| value.to_str().ok()).unwrap_or("");
  assert!(csp.contains("default-src 'self'"), "the extra route carries the global CSP: {csp}");
  assert_eq!(headers.get(header::X_CONTENT_TYPE_OPTIONS).and_then(|value| value.to_str().ok()), Some("nosniff"));
  assert_eq!(headers.get(header::REFERRER_POLICY).and_then(|value| value.to_str().ok()), Some("same-origin"));
  // SPEC §14 names no framing directive, so the layer adds one.
  assert_eq!(headers.get(header::X_FRAME_OPTIONS).and_then(|value| value.to_str().ok()), Some("DENY"));
  // A handler that set its own CSP keeps it, and gets no extra framing header.
  let request = http::Request::builder().uri("/discuss/file").body(axum::body::Body::empty()).expect("request");
  let response = app.axum().clone().oneshot(request).await.expect("response");
  let headers = response.headers();
  assert_eq!(headers.get(header::CONTENT_SECURITY_POLICY).and_then(|value| value.to_str().ok()), Some("sandbox"), "the handler's CSP survives");
  assert!(headers.get(header::X_FRAME_OPTIONS).is_none(), "sandbox already refuses framing");
  }

/// A connection slot that accepts every rebind. The test never forwards.
struct OpenSlot;

impl ovms_http::ClientSlot for OpenSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: std::net::IpAddr) -> ovms_http::Rebind
    {
    ovms_http::Rebind::Ok
    }
  }

/// A connection identity fixture.
fn parts() -> ConnParts
  {
  ConnParts
    {
    id: 1,
    proto: "HTTP",
    peer: SocketAddr::from(([198, 51, 100, 7], 40000)),
    local: SocketAddr::from(([127, 0, 0, 1], 6868)),
    slot: Arc::new(OpenSlot),
    }
  }

/// Review sec H1: a merged route gets the client-address layer and the body
/// timeout. The normal path echoes the peer address; a body that is not
/// finished within the limit answers `408` `request_timeout`.
#[tokio::test]
async fn extra_routes_get_client_address_and_body_timeout()
  {
  let extra = Router::new().route("/discuss/who", get(who));
  let app = layered(30, extra).await;
  let request = http::Request::builder()
    .uri("/discuss/who")
    .extension(Arc::new(parts()))
    .body(axum::body::Body::empty())
    .expect("request");
  let response = app.axum().clone().oneshot(request).await.expect("response");
  assert_eq!(response.status(), 200);
  let bytes = axum::body::to_bytes(response.into_body(), 1024).await.expect("body");
  assert_eq!(String::from_utf8_lossy(&bytes), "198.51.100.7", "the client-address layer ran on the extra route");
  // The refusal: the body is never finished, and the limit is one second.
  let slow = layered(1, Router::new().route("/discuss/slow", get(|| async { "late" }))).await;
  let body = axum::body::Body::from_stream(futures_util::stream::pending::<Result<Vec<u8>, std::io::Error>>());
  let request = http::Request::builder().uri("/discuss/slow").header(header::CONTENT_LENGTH, "8").body(body).expect("request");
  let response = tokio::time::timeout(Duration::from_secs(5), slow.axum().clone().oneshot(request)).await.expect("the body timeout answers").expect("response");
  assert_eq!(response.status(), 408, "a body that is not finished in time is refused");
  let bytes = axum::body::to_bytes(response.into_body(), 2048).await.expect("body");
  let text = String::from_utf8_lossy(&bytes);
  assert!(text.contains("request_timeout"), "the refusal names request_timeout: {text}");
  }
