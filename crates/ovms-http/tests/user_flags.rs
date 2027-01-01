// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 / SPEC §9.1 "Account flags": `moderator` and `support` are set by
//! `users.create` and `user.update` (admin only), returned by `user.get`,
//! `users.list` and `me.get`, and take effect on the next request.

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
  HourGate,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MinuteGate,
  MqttHand,
  ReloadHook,
  };
use ovms_mail::{MailSettings, Mailer, TlsKind, TransportKind};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  };
use serde_json::
  {
  json,
  Value,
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

/// The settings snapshot for the user-flags suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: "https://ovms.test".to_string(),
    public_name: "OVMS Server".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    registration: true,
    password_reset: true,
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 50,
    password_reset_per_hour: 50,
    totp_per_minute: 50,
    ceremony_per_minute: 1000,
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

/// Starts the lab: seeded store, router, kernel and auth.
async fn lab() -> (Temp, App, CoreStore, Core, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-flags-{}-{n}", std::process::id()));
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
    auth: auth.clone(),
    store: store.clone(),
    history,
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
  let app = ovms_http::router(Arc::new(Fixed(snapshot())), false, services);
  (Temp(dir), app, store, core, auth)
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

/// One authenticated request with a JSON body.
async fn send(app: &App, method: &str, path: &str, body: Value, token: &str) -> Hit
  {
  // SPEC §8.4: a PATCH body is `application/merge-patch+json`; the other
  // methods send plain JSON.
  let content_type = if method == "PATCH"
    {
    "application/merge-patch+json"
    }
  else
    {
    "application/json"
    };
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .header(http::header::AUTHORIZATION, format!("Bearer {token}"))
    .header(http::header::CONTENT_TYPE, content_type)
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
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
  Hit
    {
    status,
    body,
    }
  }

/// A plain account with a usable hash, made directly through the registry.
async fn member(core: &Core, auth: &Auth, name: &str) -> String
  {
  let user = core
    .registry()
    .create_user(&NewUser
      {
      username: name.to_string(),
      email: None,
      email_verified: false,
      password_hash: Some("hash".to_string()),
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      })
    .await
    .expect("user");
  auth.issue_jwt(&user.username, "read command vehicle").expect("token").expose().to_string()
  }

/// An admin token: a fresh admin account through the registry, so the
/// bootstrap admin's forced password change stays out of the way.
async fn admin(core: &Core, auth: &Auth, name: &str) -> String
  {
  let user = core
    .registry()
    .create_user(&NewUser
      {
      username: name.to_string(),
      email: None,
      email_verified: false,
      password_hash: Some("hash".to_string()),
      must_change_password: false,
      disabled: false,
      is_admin: true,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      })
    .await
    .expect("admin");
  auth.issue_jwt(&user.username, "admin").expect("token").expose().to_string()
  }

/// The normal path: the admin sets `support` through `user.update` and
/// `users.create`, `user.get` and `users.list` show it. The refusal: a
/// non-admin patching the flags answers `403` `forbidden`, as for `admin`,
/// and changes nothing.
#[tokio::test]
async fn user_flags_admin_only()
  {
  let (temp, app, _store, core, auth) = lab().await;
  let admin = admin(&core, &auth, "FlagBoss").await;
  let pat = member(&core, &auth, "Pat").await;

  // The normal path: the admin creates an account with the support flag.
  let made = send(&app, "POST", "/api/v2/users", json!({"username": "Quinn", "password": "quinn-pass-01", "support": true}), &admin).await;
  assert_eq!(made.status, 201, "{}", made.body);
  assert_eq!(made.body["support"], true, "{}", made.body);
  assert_eq!(made.body["moderator"], false);
  // The admin sets the flag on an existing account.
  let set = send(&app, "PATCH", "/api/v2/users/Pat", json!({"support": true}), &admin).await;
  assert_eq!(set.status, 200, "{}", set.body);
  assert_eq!(set.body["support"], true);
  assert_eq!(set.body["moderator"], false, "an untouched key keeps its flag");
  // `user.get` shows it, and so does `users.list`.
  let seen = send(&app, "GET", "/api/v2/users/Pat", json!({}), &admin).await;
  assert_eq!(seen.status, 200, "{}", seen.body);
  assert_eq!(seen.body["support"], true);
  let list = send(&app, "GET", "/api/v2/users", json!({}), &admin).await;
  assert_eq!(list.status, 200, "{}", list.body);
  let pat_row = list.body["items"].as_array().expect("items").iter().find(|row| row["username"] == "Pat").expect("Pat");
  assert_eq!(pat_row["support"], true);

  // The refusal: a non-admin cannot set the flags.
  let refused = send(&app, "PATCH", "/api/v2/users/Pat", json!({"moderator": true}), &pat).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  // The same for `users.create`.
  let refused = send(&app, "POST", "/api/v2/users", json!({"username": "Nope", "password": "nope-pass-011", "moderator": true}), &pat).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  // And nothing changed.
  let seen = send(&app, "GET", "/api/v2/users/Pat", json!({}), &admin).await;
  assert_eq!(seen.body["moderator"], false, "the refused patch changed nothing");
  // An admin can take the flag away again.
  let cleared = send(&app, "PATCH", "/api/v2/users/Pat", json!({"support": false, "moderator": true}), &admin).await;
  assert_eq!(cleared.status, 200, "{}", cleared.body);
  assert_eq!(cleared.body["support"], false);
  assert_eq!(cleared.body["moderator"], true);
  drop(temp);
  }

/// SPEC §9.1: `me.get` returns the caller's own flags, and a change through
/// `user.update` reaches the next request.
#[tokio::test]
async fn me_get_returns_own_flags()
  {
  let (temp, app, _store, core, auth) = lab().await;
  let admin = admin(&core, &auth, "MeBoss").await;
  let tok = member(&core, &auth, "Robin").await;

  let me = send(&app, "GET", "/api/v2/me", json!({}), &tok).await;
  assert_eq!(me.status, 200, "{}", me.body);
  assert_eq!(me.body["moderator"], false);
  assert_eq!(me.body["support"], false);

  // The admin promotes; the next request sees it.
  let set = send(&app, "PATCH", "/api/v2/users/Robin", json!({"moderator": true}), &admin).await;
  assert_eq!(set.status, 200, "{}", set.body);
  let me = send(&app, "GET", "/api/v2/me", json!({}), &tok).await;
  assert_eq!(me.status, 200, "{}", me.body);
  assert_eq!(me.body["moderator"], true, "the change takes effect on the next request");
  assert_eq!(me.body["support"], false);
  // The account's own token cannot promote itself.
  let refused = send(&app, "PATCH", "/api/v2/users/Robin", json!({"support": true}), &tok).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  let me = send(&app, "GET", "/api/v2/me", json!({}), &tok).await;
  assert_eq!(me.body["support"], false);
  drop(temp);
  }
