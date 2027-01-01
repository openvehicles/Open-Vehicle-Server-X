// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The admin broadcast over HTTP v2 (SPEC §33.12): who may call it, the
//! one-broadcast-at-a-time refusal, and the refusal when no phone would be
//! reached. The delivery itself is the ovms-push crate's.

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
use ovms_push::
  {
  ExpoConfig,
  Push,
  PushSettings,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewPush,
  NewUser,
  NewVehicle,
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
    appdata_bytes: 65_536,
    appdata_keys: 32,
    metric_history: true,
    list_metrics_max: 16,
    metric_names_max: 64,
    push_registrations_per_minute_per_user: 60,
    }
  }

/// The push settings of the lab: the Expo endpoint is dead, so every send
/// fails after its retries; `rate` is `limits.broadcast_pushes_per_minute`.
fn push_settings(expo: &str, rate: u64) -> PushSettings
  {
  PushSettings
    {
    apns: None,
    fcm: None,
    expo: ExpoConfig
      {
      endpoint: expo.to_string(),
      receipt_check: Duration::ZERO,
      },
    workers: 2,
    send_timeout: Duration::from_secs(15),
    targets_per_delivery: 20,
    deliveries_per_minute: 60,
    broadcast_pushes_per_minute: rate,
    receipt_tick: Duration::from_millis(50),
    }
  }

/// The lab: the bootstrap admin, and a running push delivery. `rate` paces
/// the shared sender. Returns the store, the auth service and the push
/// handle so the tests can add accounts, keys, vehicles and registrations.
async fn lab(rate: u64) -> (Temp, App, CoreStore, Auth, ovms_push::PushHandle)
  {
  lab_with(rate, false).await.0
  }

/// The lab with or without a history store, and its core and history.
async fn lab_with(rate: u64, stored: bool) -> ((Temp, App, CoreStore, Auth, ovms_push::PushHandle), Core, HistoryStore)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-broadcast-http-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = if stored
    {
    HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("history.db").display()), "").await.expect("history").0
    }
  else
    {
    HistoryStore::none()
    };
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
  // The push delivery, exactly as the server starts it, installed on the
  // handle the handlers read.
  let push_handle = ovms_push::handle();
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mail.clone(), push_settings("http://127.0.0.1:1", rate), inbox).expect("push");
  push_handle.store(Arc::new(Some(push)));
  let reload = ReloadHook::new();
  reload.install(|| Ok(()));
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store: store.clone(),
    history: history.clone(),
    mail,
    push: push_handle.clone(),
    push_gate: MinuteGate::new(),
    registration_gate: HourGate::new(),
    reset_gate: HourGate::new(),
    totp_gate: MinuteGate::new(),
    notify_gate: MinuteGate::new(),
    ceremony_gate: MinuteGate::new(),
    push_resend_gate: HourGate::new(),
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
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let app = router(Arc::new(Fixed(snapshot())), false, services);
  ((Temp(dir), app, store, auth, push_handle), core, history)
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

async fn send(app: &App, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Hit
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
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
  Hit
    {
    status,
    body,
    }
  }

/// The bootstrap admin, password changed, with a fresh access token.
async fn admin_token(app: &App, temp: &Temp) -> String
  {
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim().to_string();
  let login = send(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": password})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access_token").to_string();
  let changed = send(app, "PUT", "/api/v2/me/password", Some(json!({"current_password": password, "new_password": "admin-pass-01"})), Some(&token)).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  changed.body["access_token"].as_str().expect("the fresh access token").to_string()
  }

/// An account with a password, created by the admin; its access token.
async fn user_token(app: &App, admin: &str, username: &str, password: &str) -> String
  {
  let created = send(app, "POST", "/api/v2/users", Some(json!({"username": username, "password": password})), Some(admin)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let login = send(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  login.body["access_token"].as_str().expect("access").to_string()
  }

/// An API key of the admin user with the permissions named.
async fn key_of(auth: &Auth, store: &CoreStore, permissions: &[&str]) -> String
  {
  let admin = store.get_user_by_username("admin").await.expect("admin");
  let (_, key) = auth
    .create_api_key(admin.id, "test-key", &permissions.iter().map(|name| name.to_string()).collect::<Vec<_>>())
    .await
    .expect("key");
  key.expose().to_string()
  }

/// Waits until the running broadcast has finished.
async fn wait_done(push: &ovms_push::PushHandle)
  {
  for _ in 0..900
    {
    if let Some(progress) = push.load_full().as_ref().as_ref().and_then(|push| push.broadcast_last())
      && progress.finished_at.is_some()
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the broadcast did not finish");
  }

/// SPEC §33.12: the broadcast operations take an administrator — a user
/// without the flag, and a key without the `admin` permission, are 403; a
/// key with `admin` and an admin user are served. The normal path first:
/// the admin user's GET is served before the refusals are asked for.
#[tokio::test]
async fn broadcast_is_admin_only()
  {
  let (temp, app, store, auth, push_handle) = lab(0).await;
  let admin = admin_token(&app, &temp).await;
  // The normal path: an administrator reads the broadcast state.
  let state = send(&app, "GET", "/api/v2/admin/push/broadcast", None, Some(&admin)).await;
  assert_eq!(state.status, 200, "{}", state.body);
  assert_eq!(state.body["phones"]["total"], 0);
  assert_eq!(state.body["last"], Value::Null);

  // A user who is not an administrator: 403 on both operations.
  let driver = user_token(&app, &admin, "driver", "driver-pass-1").await;
  for (method, path) in [("GET", "/api/v2/admin/push/broadcast"), ("POST", "/api/v2/admin/push/broadcast")]
    {
    let hit = send(&app, method, path, Some(json!({"type": "info", "text": "hi"})), Some(&driver)).await;
    assert_eq!(hit.status, 403, "{method} {}", hit.body);
    }

  // An administrator's key without the `admin` permission: 403 too.
  let weak = key_of(&auth, &store, &["read"]).await;
  let hit = send(&app, "GET", "/api/v2/admin/push/broadcast", None, Some(&weak)).await;
  assert_eq!(hit.status, 403, "{}", hit.body);
  let hit = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "info", "text": "hi"})), Some(&weak)).await;
  assert_eq!(hit.status, 403, "{}", hit.body);

  // A key with `admin` is served: the phone is registered, so the create
  // would start a broadcast — read the state with it, then create with the
  // admin user.
  let strong = key_of(&auth, &store, &["admin"]).await;
  let owner = store.get_user_by_username("driver").await.expect("driver");
  store
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "CAR1".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: vec![0u8; 24],
      password_ciphertext: vec![1, 2, 3, 4],
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
      phone: String::new(),
      })
    .await
    .expect("vehicle");
  store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "phone".to_string(),
      push_type: "expo".to_string(),
      key_type: "production".to_string(),
      token: "ExponentPushToken[phone]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("push");
  let state = send(&app, "GET", "/api/v2/admin/push/broadcast", None, Some(&strong)).await;
  assert_eq!(state.status, 200, "{}", state.body);
  assert_eq!(state.body["phones"]["total"], 1, "{}", state.body);
  let created = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "info", "text": "hello phones"})), Some(&admin)).await;
  assert_eq!(created.status, 202, "{}", created.body);
  assert_eq!(created.body["phones"]["total"], 1, "{}", created.body);
  assert_eq!(created.body["last"]["finished_at"], Value::Null);
  wait_done(&push_handle).await;
  }

/// SPEC §33.12: a second create while one is still running is
/// `409` `broadcast_running`; when it has finished, the next one starts.
/// The normal path first: the first create answers `202` and runs.
#[tokio::test]
async fn broadcast_refuses_a_second_run()
  {
  let (temp, app, store, auth, push_handle) = lab(120).await;
  let _ = auth;
  let admin = admin_token(&app, &temp).await;
  // One enabled owner with one vehicle and two phones.
  let owner = store
    .create_user(&NewUser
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
      })
    .await
    .expect("user");
  store
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "CAR1".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: vec![0u8; 24],
      password_ciphertext: vec![1, 2, 3, 4],
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
      phone: String::new(),
      })
    .await
    .expect("vehicle");
  for app_id in ["phone-a", "phone-b"]
    {
    store
      .upsert_push(&NewPush
        {
        vehicle_id: "CAR1".to_string(),
        app_id: app_id.to_string(),
        push_type: "expo".to_string(),
        key_type: "production".to_string(),
        token: format!("ExponentPushToken[{app_id}]"),
        at: unix_ms(),
        verified: true,
        sid: None,
        api_key_id: None,
        types: None,
        name: None,
        via: None,
        })
      .await
      .expect("push");
    }
  // The normal path: the first broadcast starts and answers its state.
  let first = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "alert", "text": "first"})), Some(&admin)).await;
  assert_eq!(first.status, 202, "{}", first.body);
  assert_eq!(first.body["last"]["type"], "alert");
  assert_eq!(first.body["last"]["finished_at"], Value::Null);
  // 120 pushes per minute: the two sends take about a second each, so a
  // create asked at once is refused while it runs.
  let second = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "alert", "text": "second"})), Some(&admin)).await;
  assert_eq!(second.status, 409, "{}", second.body);
  assert_eq!(second.body["code"], "broadcast_running", "{}", second.body);
  // When it has finished, the next one starts.
  wait_done(&push_handle).await;
  let third = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "info", "text": "third"})), Some(&admin)).await;
  assert_eq!(third.status, 202, "{}", third.body);
  wait_done(&push_handle).await;
  }

/// SPEC §33.12: when no phone would be reached, the create is
/// `409` `broadcast_empty`. The normal path first: the state answers `200`
/// with no phones and no last broadcast.
#[tokio::test]
async fn broadcast_with_no_phones_is_refused()
  {
  let (temp, app, _store, _auth, _) = lab(0).await;
  let admin = admin_token(&app, &temp).await;
  // The normal path: the state of a server with no registrations.
  let state = send(&app, "GET", "/api/v2/admin/push/broadcast", None, Some(&admin)).await;
  assert_eq!(state.status, 200, "{}", state.body);
  assert_eq!(state.body["phones"]["total"], 0, "{}", state.body);
  assert_eq!(state.body["last"], Value::Null);
  // The refusal.
  let created = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "info", "text": "nobody hears this"})), Some(&admin)).await;
  assert_eq!(created.status, 409, "{}", created.body);
  assert_eq!(created.body["code"], "broadcast_empty", "{}", created.body);
  }

/// SPEC §33.12: the message is in the notification list of every car with a
/// registration of a reached phone, once per car, and of no other car.
#[tokio::test]
async fn broadcast_is_listed_with_each_car_it_goes_to()
  {
  let ((temp, app, store, _auth, push_handle), core, history) = lab_with(0, true).await;
  let admin = admin_token(&app, &temp).await;
  let owner = store.get_user_by_username("admin").await.expect("admin").id;
  for vehicle in ["CAR1", "CAR2", "CAR3"]
    {
    core
      .registry()
      .create_vehicle(&NewVehicle
        {
        vehicle_id: vehicle.to_string(),
        owner_id: owner,
        name: None,
        password_nonce: vec![0u8; 24],
        password_ciphertext: vec![1, 2, 3, 4],
        is_public: false,
        disabled: false,
        created_at: unix_ms(),
        phone: String::new(),
        })
      .await
      .expect("vehicle");
    }
  // One phone on two cars, and a second phone on the first car.
  for (vehicle, phone) in [("CAR1", "a"), ("CAR2", "a"), ("CAR1", "b")]
    {
    store
      .upsert_push(&NewPush
        {
        vehicle_id: vehicle.to_string(),
        app_id: format!("phone-{phone}"),
        push_type: "expo".to_string(),
        key_type: "production".to_string(),
        token: format!("ExponentPushToken[{phone}]"),
        at: unix_ms(),
        verified: true,
        sid: None,
        api_key_id: None,
        types: None,
        name: None,
        via: None,
        })
      .await
      .expect("push");
    }
  let hit = send(&app, "POST", "/api/v2/admin/push/broadcast", Some(json!({"type": "info", "text": "Maintenance, tonight"})), Some(&admin)).await;
  assert_eq!(hit.status, 202, "{}", hit.body);
  assert_eq!(hit.body["phones"]["total"], 2, "{}", hit.body);
  // The server's writer task stores the queued records.
  let mut inbox = core.take_history_inbox().expect("inbox");
  while let Ok(record) = inbox.try_recv()
    {
    history.append(&record).await.expect("stored");
    }
  for (vehicle, count) in [("CAR1", 1), ("CAR2", 1), ("CAR3", 0)]
    {
    let list = send(&app, "GET", &format!("/api/v2/vehicles/{vehicle}/notifications"), None, Some(&admin)).await;
    assert_eq!(list.status, 200, "{}", list.body);
    let items = list.body["items"].as_array().expect("items");
    assert_eq!(items.len(), count, "{vehicle}: {}", list.body);
    for item in items
      {
      assert_eq!((&item["type"], &item["text"]), (&json!("info"), &json!("Maintenance, tonight")));
      }
    }
  wait_done(&push_handle).await;
  }
