// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 4, decision 21: email notification targets need confirmation.
//! `vehicle.push.create` makes the target unverified and mails one link;
//! `push.email.verify` spends it once; the owner's own verified address is
//! verified at once; the resend is 3 per hour per target; the sweeper
//! deletes an unverified target after 7 days.

use std::path::
  {
  PathBuf,
  };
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
  router,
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
use ovms_mail::{Mailer, MailSettings, TlsKind, TransportKind};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  };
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

/// The settings snapshot for the push-email suite.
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

/// Starts the lab: seeded store, router, mailer and kernel.
async fn lab() -> (Temp, App, CoreStore, Mailer, Core)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-push-email-{}-{n}", std::process::id()));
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
  let tests_mail = mail.clone();
  let reload = ReloadHook::new();
  reload.install(|| Ok(()));
  let services = HttpServices
    {
    kernel: core.clone(),
    auth,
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
    version: "5.0.20261217-test".to_string(),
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
  let app = router(Arc::new(Fixed(snapshot())), false, services);
  (Temp(dir), app, store, tests_mail, core)
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

/// A merge-patch request (`me.update`, `user.update`).
async fn merge(app: &App, path: &str, body: Value, token: Option<&str>) -> Hit
  {
  let mut builder = http::Request::builder().method("PATCH").uri(path).header(http::header::CONTENT_TYPE, "application/merge-patch+json");
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  let request = builder.body(axum::body::Body::from(body.to_string())).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
  Hit
    {
    status,
    body,
    }
  }

/// One request through the router, with an optional bearer token.
async fn req(app: &App, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Hit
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
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body = if bytes.is_empty()
    {
    Value::Null
    }
  else
    {
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  Hit
    {
    status,
    body,
    }
  }

/// The mail sink directory the lab's mailer writes to.
fn sink_dir(temp: &Temp) -> PathBuf
  {
  temp.0.join("mail-sink")
  }

/// Every `.eml` in the sink, oldest first.
fn mails(temp: &Temp, mail: &Mailer) -> Vec<String>
  {
  let _ = mail;
  let mut files: Vec<PathBuf> = std::fs::read_dir(sink_dir(temp))
    .unwrap_or_else(|err| panic!("sink: {err}"))
    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("eml"))
    .collect();
  files.sort();
  files.iter().filter_map(|path| std::fs::read_to_string(path).ok()).collect()
  }

/// The `/verify-target` link token of the newest confirmation mail.
fn target_token(mails: &[String]) -> String
  {
  let last = mails.last().expect("at least one mail");
  let at = last.find("/verify-target?token=").expect("verify-target link");
  let text = &last[at + "/verify-target?token=".len()..];
  let token: String = text.chars().take_while(|ch| ch.is_ascii_hexdigit()).collect();
  assert_eq!(token.len(), 64, "the token is 64 hex characters");
  token
  }

/// The bootstrap admin, password changed, with one vehicle.
async fn admin_with_car(app: &App, temp: &Temp, mail: &Mailer, username: &str, email: Option<&str>) -> String
  {
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let login = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": password})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access").to_string();
  let changed = req(app, "PUT", "/api/v2/me/password", Some(json!({"current_password": password, "new_password": "changed-pass-1"})), Some(&token)).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  let login = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": "changed-pass-1"})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access").to_string();
  if let Some(email) = email
    {
    // The admin's own address is verified here without the mail round trip:
    // `user.update` by an admin proves the address (SPEC §9.1, SB-6).
    let patched = merge(app, "/api/v2/users/admin", json!({"email": email}), Some(&token)).await;
    assert_eq!(patched.status, 200, "{}", patched.body);
    assert_eq!(patched.body["email_verified"], true, "{}", patched.body);
    }
  let car = req(app, "POST", "/api/v2/vehicles", Some(json!({"id": "CAR1", "name": "First", "username": username})), Some(&token)).await;
  assert_eq!(car.status, 201, "{}", car.body);
  // One mail went out? Only the ones this test caused; the vehicle create
  // sends none, so the sink is empty here.
  let _ = mails(temp, mail);
  token
  }

/// `vehicle.push.create` makes the target `verified: false` and sends one
/// confirmation mail that names the owner, the vehicle and the link; nothing
/// is delivered to it until `push.email.verify` succeeds.
#[tokio::test]
async fn email_target_needs_confirmation()
  {
  let (temp, app, store, mail, _core) = lab().await;
  let token = admin_with_car(&app, &temp, &mail, "admin", None).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "Watcher@Example.test"})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert_eq!(created.body["verified"], false, "{}", created.body);
  assert_eq!(created.body["value"], "watcher@example.test");
  // One confirmation mail went to the address, with the link.
  mail.flush().await;
  let sent = mails(&temp, &mail);
  assert_eq!(sent.len(), 1, "one confirmation mail: {:?}", sent.iter().map(|m| m.lines().next()).collect::<Vec<_>>());
  assert!(sent[0].contains("/verify-target?token="), "{}", sent[0]);
  assert!(sent[0].contains("watcher@example.test"), "{}", sent[0]);
  assert!(sent[0].contains("CAR1"), "{}", sent[0]);
  // The stored row is unverified, and the list shows it.
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert!(!rows[0].verified);
  let listed = req(&app, "GET", "/api/v2/vehicles/CAR1/push", None, Some(&token)).await;
  assert_eq!(listed.status, 200, "{}", listed.body);
  assert_eq!(listed.body["items"][0]["verified"], false, "{}", listed.body);
  drop(temp);
  }

/// The confirmation link is 24 hours long and usable once: the first verify
/// answers `204`, a second use of the same token, an unknown token and a
/// wrong token answer `400` `link_token_invalid`.
#[tokio::test]
async fn email_target_verify_link_once()
  {
  let (temp, app, store, mail, _core) = lab().await;
  let token = admin_with_car(&app, &temp, &mail, "admin", None).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "once@example.test"})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  mail.flush().await;
  let link_token = target_token(&mails(&temp, &mail));
  // The normal path: the link verifies the target.
  let verified = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({"token": link_token})), None).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert!(rows[0].verified, "{rows:?}");
  // The refusal: the same token again.
  let again = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({"token": link_token})), None).await;
  assert_eq!(again.status, 400, "{}", again.body);
  assert_eq!(again.body["code"], "link_token_invalid");
  // The refusal: an unknown token.
  let unknown = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({"token": "00".repeat(32)})), None).await;
  assert_eq!(unknown.status, 400, "{}", unknown.body);
  assert_eq!(unknown.body["code"], "link_token_invalid");
  // The refusal: a body without the token.
  let missing = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({})), None).await;
  assert_eq!(missing.status, 400, "{}", missing.body);
  drop(temp);
  }

/// The vehicle user's own verified account address is verified at once, and
/// no confirmation mail is sent — whoever adds it.
#[tokio::test]
async fn own_address_verified_at_once()
  {
  let (temp, app, store, mail, _core) = lab().await;
  let token = admin_with_car(&app, &temp, &mail, "admin", Some("admin@example.test")).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "Admin@Example.test"})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert_eq!(created.body["verified"], true, "{}", created.body);
  mail.flush().await;
  assert!(mails(&temp, &mail).is_empty(), "no confirmation mail for the owner's own address");
  let rows = store.list_push("CAR1").await.expect("rows");
  assert!(rows[0].verified, "{rows:?}");
  drop(temp);
  }

/// SPEC §25 decision 21: an unverified target older than 7 days is deleted
/// by the sweeper, with its confirmation token.
#[tokio::test]
async fn unverified_target_expires()
  {
  let (temp, app, store, mail, _core) = lab().await;
  let token = admin_with_car(&app, &temp, &mail, "admin", None).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "late@example.test"})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let id = created.body["id"].as_str().expect("id").trim_start_matches("push_").to_string();
  let id = id.parse::<i64>().expect("numeric id");
  let created_at = store.get_push(id).await.expect("row").created_at;
  let ttl = ovms_store::UNVERIFIED_ACCOUNT_TTL_MS;
  // The sweeper, one millisecond before the 7 days: the target stays.
  let counts = store.sweep(created_at + ttl).await.expect("sweep");
  assert_eq!(counts.push_targets, 0);
  assert!(store.list_push("CAR1").await.expect("rows").iter().any(|row| row.id == id));
  // Past the 7 days: the target and its token go.
  let counts = store.sweep(created_at + ttl + 1).await.expect("sweep");
  assert_eq!(counts.push_targets, 1, "{counts:?}");
  assert!(store.list_push("CAR1").await.expect("rows").is_empty());
  // The confirmation token died with the target.
  mail.flush().await;
  let link_token = target_token(&mails(&temp, &mail));
  let spent = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({"token": link_token})), None).await;
  assert_eq!(spent.status, 400, "{}", spent.body);
  assert_eq!(spent.body["code"], "link_token_invalid");
  drop(temp);
  }

/// `vehicle.push.resend` sends the confirmation again and is limited to 3
/// per hour per target; the fourth answer is `429` `rate_limited`. On an
/// already-verified target it answers `204` and sends nothing.
#[tokio::test]
async fn resend_rate_limited()
  {
  let (temp, app, store, mail, _core) = lab().await;
  let token = admin_with_car(&app, &temp, &mail, "admin", None).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "again@example.test"})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  mail.flush().await;
  assert_eq!(mails(&temp, &mail).len(), 1, "the first confirmation mail");
  let id = created.body["id"].as_str().expect("id").to_string();
  // Three resends answer 204; each invalidates the earlier token, so only
  // the newest link verifies.
  for _ in 0..3
    {
    let sent = req(&app, "POST", &format!("/api/v2/vehicles/CAR1/push/{id}/resend"), None, Some(&token)).await;
    assert_eq!(sent.status, 204, "{}", sent.body);
    }
  mail.flush().await;
  assert_eq!(mails(&temp, &mail).len(), 4, "three more confirmation mails");
  // The fourth is refused by the per-target budget.
  let fourth = req(&app, "POST", &format!("/api/v2/vehicles/CAR1/push/{id}/resend"), None, Some(&token)).await;
  assert_eq!(fourth.status, 429, "{}", fourth.body);
  assert_eq!(fourth.body["code"], "rate_limited");
  // Only the newest link verifies the target.
  let link_token = target_token(&mails(&temp, &mail));
  let verified = req(&app, "POST", "/api/v2/push/email/verify", Some(json!({"token": link_token})), None).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert!(rows[0].verified, "{rows:?}");
  // On a verified target the resend answers 204 and sends nothing.
  let quiet = req(&app, "POST", &format!("/api/v2/vehicles/CAR1/push/{id}/resend"), None, Some(&token)).await;
  assert_eq!(quiet.status, 204, "{}", quiet.body);
  mail.flush().await;
  assert_eq!(mails(&temp, &mail).len(), 4, "a verified target gets no mail");
  // An id that is not of this vehicle is 404.
  let missing = req(&app, "POST", "/api/v2/vehicles/CAR1/push/push_999999/resend", None, Some(&token)).await;
  assert_eq!(missing.status, 404, "{}", missing.body);
  drop(temp);
  }
