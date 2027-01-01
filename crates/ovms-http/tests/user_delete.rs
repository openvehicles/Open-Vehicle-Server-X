// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Round A5-3: one account removal. `user.delete` and `me.delete` share the
//! full cascade of SPEC §9.1, and `vehicle.delete` removes the vehicle's
//! history rows. Each named test asserts the normal path first. The live
//! MP/MQTT/WS sessions are covered in `ovms-server-x/tests/user_delete.rs`;
//! here the store rows, the registry, the live store and the history store
//! are checked through the axum router.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  sha256,
  };
use ovms_core::
  {
  Change,
  Core,
  CoreLimits,
  Source,
  };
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
use ovms_store::
  {
  unix_ms,
  CoreStore,
  EmailPurpose,
  Engine,
  HistoryFilter,
  HistoryStore,
  NewAudit,
  NewEmailToken,
  NewHistory,
  NewIdentity,
  NewPasskey,
  NewPush,
  NewSession,
  StoreError,
  Totp,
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

/// The settings snapshot for the user-delete suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: String::new(),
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

/// Starts the lab: seeded store, router, kernel, auth and history.
async fn lab() -> (Temp, App, CoreStore, Core, Auth, HistoryStore)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-user-delete-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history_url = format!("sqlite:{}", dir.join("history.db").display());
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &history_url, "").await.expect("history");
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
    history: history.clone(),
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
    version: "5.0.20261216-test".to_string(),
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
  (Temp(dir), app, store, core, auth, history)
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

/// One request through the router, with an optional bearer token.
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
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  Hit
    {
    status,
    body,
    }
  }

/// A PATCH with `application/merge-patch+json`, as `user.update` wants.
async fn send_merge(app: &App, path: &str, body: Value, token: &str) -> Hit
  {
  let builder = http::Request::builder().method("PATCH").uri(path).header(http::header::AUTHORIZATION, format!("Bearer {token}")).header(http::header::CONTENT_TYPE, "application/merge-patch+json");
  let request = builder.body(axum::body::Body::from(body.to_string())).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body: Value = if bytes.is_empty()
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

/// A ready admin: the initial `must_change_password` is cleared, so the
/// admin operations answer normally.
async fn admin_token(app: &App, temp: &Temp) -> String
  {
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim().to_string();
  let login = send(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": password})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access_token").to_string();
  let changed = send(app, "PUT", "/api/v2/me/password", Some(json!({"current_password": password, "new_password": "admin-pass-01"})), Some(&token)).await;
  // SPEC §30 D16: the change gives the JWT caller a fresh pair; keep it.
  assert_eq!(changed.status, 200, "{}", changed.body);
  changed.body["access_token"].as_str().expect("the fresh access token").to_string()
  }

/// A user with a password, created by the admin; returns the user id from
/// the store row (the API payload has no id).
async fn make_user(app: &App, admin: &str, store: &CoreStore, username: &str) -> i64
  {
  let created = send(app, "POST", "/api/v2/users", Some(json!({"username": username, "password": format!("{username}-pass-01")})), Some(admin)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  store.get_user_by_username(username).await.expect("user row").id
  }

/// Sign in and return (access, refresh).
async fn sign_in(app: &App, username: &str) -> (String, String)
  {
  let login = send(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": format!("{username}-pass-01")})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let access = login.body["access_token"].as_str().expect("access_token").to_string();
  let refresh = login.body["refresh_token"].as_str().expect("refresh_token").to_string();
  (access, refresh)
  }

/// Registers a vehicle owned by the token's user.
async fn make_vehicle(app: &App, token: &str, id: &str)
  {
  let created = send(app, "POST", "/api/v2/vehicles", Some(json!({"id": id})), Some(token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  }

/// The credential rows a full account holds: an API key, a cookie session,
/// a passkey, TOTP, an OIDC identity and an email token. Returns the email
/// token hash, so the test can look the row up after the cascade.
async fn seed_credential_rows(store: &CoreStore, auth: &Auth, user_id: i64, vehicle: &str) -> Vec<u8>
  {
  let now = unix_ms();
  let (_id, _secret) = auth.create_api_key(user_id, "test", &["read".to_string()]).await.expect("api key");
  store.create_session(&NewSession
    {
    user_id,
    token_hash: vec![7u8; 32],
    created_at: now,
    expires_at: now + 86_400_000,
    auth_time: Some(now / 1000),
    client_address: "127.0.0.1".to_string(),
    user_agent: String::new(),
    }).await.expect("session");
  store.create_passkey(&NewPasskey
    {
    id: format!("pk-{user_id}"),
    user_id,
    name: "test".to_string(),
    credential: vec![1u8; 8],
    counter: 0,
    created_at: now,
    }).await.expect("passkey");
  store.upsert_totp(&Totp
    {
    user_id,
    secret_nonce: vec![2u8; 24],
    secret_ciphertext: vec![3u8; 8],
    enabled: true,
    enabled_at: Some(now),
    last_step: None,
    recovery_hashes: vec![4u8; 32],
    recovery_used: 0,
    }).await.expect("totp");
  store.create_identity(&NewIdentity
    {
    user_id,
    provider: "test".to_string(),
    subject: format!("subject-{user_id}"),
    created_at: now,
    }).await.expect("identity");
  let token_hash = sha256(b"email-token");
  store.create_email_token(&NewEmailToken
    {
    user_id,
    purpose: EmailPurpose::VerifyEmail,
    token_hash: token_hash.to_vec(),
    target_id: None,
    created_at: now,
    expires_at: now + 3_600_000,
    }).await.expect("email token");
  store.upsert_push(&NewPush
    {
    vehicle_id: vehicle.to_string(),
    app_id: "test-app".to_string(),
    push_type: "apns".to_string(),
    key_type: "sandbox".to_string(),
    token: "push-token".to_string(),
    at: now,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await.expect("push");
  token_hash.to_vec()
  }

/// Plants live metrics for a vehicle in the kernel's live store.
fn plant_live_metrics(core: &Core, username: &str, vehicle: &str)
  {
  assert!(core.apply(Change::Metric
    {
    username: username.to_string(),
    vehicle: vehicle.to_string(),
    path: "v/b/soc".to_string(),
    value: "80".to_string(),
    source: Source::Server,
    updated: unix_ms(),
    }).is_ok(), "the live metric is held");
  }

/// Plants one stored history record for a vehicle.
async fn plant_history(history: &HistoryStore, vehicle: &str, record_number: i64)
  {
  let now = unix_ms();
  history.append(&NewHistory
    {
    vehicle_id: vehicle.to_string(),
    record_type: "D".to_string(),
    record_number,
    timestamp: now,
    lifetime: 86_400,
    expires_at: now + 86_400_000,
    data: "1,2,3".to_string(),
    subtype: None,
    }).await.expect("history row");
  }

/// How many history records a vehicle holds.
async fn history_rows(history: &HistoryStore, vehicle: &str) -> usize
  {
  history.query_newest(&HistoryFilter
    {
    vehicle_id: vehicle.to_string(),
    record_type: None,
    from: None,
    to: None,
    now: unix_ms(),
    limit: 1000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history query").len()
  }

/// The normal path: `user.delete` with the full cascade. The user holds two
/// vehicles, an API key, a refresh token, a cookie session, a passkey, a
/// TOTP, an identity, an email token, a push registration, live metrics and
/// history rows; after the delete every table is empty for that user, the
/// registry and the live store dropped the account, the history rows are
/// gone, `command_audit` stays, and the old access token gets 401.
#[tokio::test]
async fn user_delete_cascades_everything()
  {
  let (_temp, app, store, core, auth, history) = lab().await;
  let admin = admin_token(&app, &_temp).await;
  let victor = make_user(&app, &admin, &store, "victor").await;
  let (access, _refresh) = sign_in(&app, "victor").await;
  make_vehicle(&app, &access, "vica").await;
  make_vehicle(&app, &access, "vicb").await;
  let token_hash = seed_credential_rows(&store, &auth, victor, "vica").await;
  plant_live_metrics(&core, "victor", "vica");
  plant_live_metrics(&core, "victor", "vicb");
  plant_history(&history, "vica", 1).await;
  plant_history(&history, "vica", 2).await;
  plant_history(&history, "vicb", 1).await;
  store.append_audit(&NewAudit
    {
    created_at: unix_ms(),
    vehicle_id: "vica".to_string(),
    username: Some("victor".to_string()),
    interface: "http-v2".to_string(),
    text: "C7,stat".to_string(),
    code: Some(7),
    params: None,
    result: Some(0),
    output: None,
    command_id: None,
    }).await.expect("audit row");
  // The normal path first: the rows and the live state are there.
  assert!(!store.list_api_keys(victor).await.expect("keys").is_empty(), "the api key row is there");
  assert!(!store.list_user_families(victor).await.expect("families").is_empty(), "the refresh family is there");
  assert!(!store.list_sessions_for_user(victor).await.expect("sessions").is_empty(), "the cookie session is there");
  assert!(!store.list_passkeys(victor).await.expect("passkeys").is_empty(), "the passkey row is there");
  assert!(store.get_totp(victor).await.is_ok(), "the TOTP row is there");
  assert!(!store.list_identities(victor).await.expect("identities").is_empty(), "the identity row is there");
  assert!(store.peek_email_token(&token_hash, unix_ms()).await.is_ok(), "the email token is there");
  assert!(!store.list_push("vica").await.expect("push").is_empty(), "the push registration is there");
  assert!(!core.live().metrics("victor", "vica").is_empty(), "the live metrics are there");
  assert!(history_rows(&history, "vica").await == 2, "the history rows are there");

  let deleted = send(&app, "DELETE", "/api/v2/users/victor", None, Some(&admin)).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  assert!(deleted.body.is_null(), "204 has no body");

  // Every table is empty for the user.
  assert!(matches!(store.get_user(victor).await, Err(StoreError::NotFound)), "the user row is gone");
  assert!(store.list_vehicles_by_owner(victor).await.expect("vehicles").is_empty(), "the vehicles are gone");
  assert!(store.list_api_keys(victor).await.expect("keys").is_empty(), "the api keys are gone");
  assert!(store.list_user_families(victor).await.expect("families").is_empty(), "the refresh tokens are gone");
  assert!(store.list_sessions_for_user(victor).await.expect("sessions").is_empty(), "the sessions are gone");
  assert!(store.list_passkeys(victor).await.expect("passkeys").is_empty(), "the passkeys are gone");
  assert!(matches!(store.get_totp(victor).await, Err(StoreError::NotFound)), "the TOTP is gone");
  assert!(store.list_identities(victor).await.expect("identities").is_empty(), "the identities are gone");
  assert!(matches!(store.peek_email_token(&token_hash, unix_ms()).await, Err(StoreError::NotFound)), "the email token is gone");
  assert!(store.list_push("vica").await.expect("push").is_empty(), "the push registration is gone");
  // The registry holds neither the user nor the vehicles.
  assert!(core.registry().user("victor").is_none(), "the registry dropped the user");
  assert!(core.registry().vehicle("vica").is_none(), "the registry dropped vica");
  assert!(core.registry().vehicle("vicb").is_none(), "the registry dropped vicb");
  // The LiveStore holds no `ovms/victor/` keys.
  assert!(core.live().metrics("victor", "vica").is_empty(), "the live metrics of vica are gone");
  assert!(core.live().metrics("victor", "vicb").is_empty(), "the live metrics of vicb are gone");
  assert!(!core.live().contains("ovms/victor/vica/metric/v/b/soc"), "the topic is purged");
  // The history rows are gone; `command_audit` is kept (90 days).
  assert_eq!(history_rows(&history, "vica").await, 0, "the vica history rows are gone");
  assert_eq!(history_rows(&history, "vicb").await, 0, "the vicb history rows are gone");
  assert_eq!(store.list_audit("vica").await.expect("audit").len(), 1, "command_audit stays");
  // The user's access token stops working at once.
  let me = send(&app, "GET", "/api/v2/me", None, Some(&access)).await;
  assert_eq!(me.status, 401, "{}", me.body);
  assert_eq!(me.body["code"], "invalid_token");
  }

/// The normal path first: deleting a non-last admin works. Then the last
/// enabled admin is refused with 409 `last_admin` and every row stays.
#[tokio::test]
async fn user_delete_last_admin_409_nothing_changes()
  {
  let (_temp, app, store, core, _auth, _history) = lab().await;
  let admin = admin_token(&app, &_temp).await;
  let spare = make_user(&app, &admin, &store, "spare").await;
  // The normal path: the admin makes `spare` an admin and deletes them.
  let promoted = send_merge(&app, "/api/v2/users/spare", json!({"admin": true}), &admin).await;
  assert_eq!(promoted.status, 200, "{}", promoted.body);
  let deleted = send(&app, "DELETE", "/api/v2/users/spare", None, Some(&admin)).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  assert!(matches!(store.get_user(spare).await, Err(StoreError::NotFound)), "spare is gone");
  // The last enabled admin is refused, and nothing changes.
  let refused = send(&app, "DELETE", "/api/v2/users/admin", None, Some(&admin)).await;
  assert_eq!(refused.status, 409, "{}", refused.body);
  assert_eq!(refused.body["code"], "last_admin");
  let row = store.get_user_by_username("admin").await.expect("admin row");
  assert_eq!(row.id, 1, "the admin row is untouched");
  assert!(!row.disabled, "the admin is still enabled");
  assert!(core.registry().user("admin").is_some(), "the registry still holds the admin");
  }

/// A fresh sign-in passes the recent re-authentication and `me.delete`
/// removes the account; an aged session gets `403 reauth_required`; an API
/// key gets `403 forbidden`.
#[tokio::test]
async fn me_delete_needs_recent_reauth()
  {
  let (_temp, app, store, core, auth, _history) = lab().await;
  let admin = admin_token(&app, &_temp).await;
  make_user(&app, &admin, &store, "paula").await;
  // The normal path: a fresh sign-in deletes the account.
  let (access, _refresh) = sign_in(&app, "paula").await;
  let deleted = send(&app, "DELETE", "/api/v2/me", None, Some(&access)).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  assert!(matches!(store.get_user_by_username("paula").await, Err(StoreError::NotFound)), "the account is gone");
  assert!(core.registry().user("paula").is_none(), "the registry dropped the account");
  // An aged session is refused before anything happens.
  make_user(&app, &admin, &store, "quinn").await;
  let aged = unix_ms() / 1000 - 601;
  let old = auth.issue_jwt_for("quinn", "read command vehicle", None, Some(aged)).expect("aged token").expose().to_string();
  let refused = send(&app, "DELETE", "/api/v2/me", None, Some(&old)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "reauth_required");
  assert!(store.get_user_by_username("quinn").await.is_ok(), "the account is untouched");
  // An API key never gets through: 403 forbidden.
  let (access, _refresh) = sign_in(&app, "quinn").await;
  let key = send(&app, "POST", "/api/v2/me/keys", Some(json!({"name": "test", "permissions": ["read"]})), Some(&access)).await;
  assert_eq!(key.status, 201, "{}", key.body);
  let secret = key.body["key"].as_str().expect("key").to_string();
  let refused = send(&app, "DELETE", "/api/v2/me", None, Some(&secret)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  assert!(store.get_user_by_username("quinn").await.is_ok(), "the account is untouched");
  }

/// The last enabled admin cannot remove their own account: 409 `last_admin`.
#[tokio::test]
async fn me_delete_last_admin_409()
  {
  let (_temp, app, store, _core, _auth, _history) = lab().await;
  let admin = admin_token(&app, &_temp).await;
  let refused = send(&app, "DELETE", "/api/v2/me", None, Some(&admin)).await;
  assert_eq!(refused.status, 409, "{}", refused.body);
  assert_eq!(refused.body["code"], "last_admin");
  assert!(store.get_user_by_username("admin").await.is_ok(), "the account is untouched");
  }

/// SPEC §9.1 (owner, 2026-12-16): `users.create` takes only a Drupal `$S$`
/// hash. The normal path first: a `$S$` hash is accepted and the account
/// signs in with the password it verifies. An `$argon2id$` string answers
/// `400` `validation` at `/password_hash` and no user is created.
#[tokio::test]
async fn users_create_refuses_argon2id_hash()
  {
  let (temp, app, store, _core, _auth, _history) = lab().await;
  let admin = admin_token(&app, &temp).await;
  // The normal path: a `$S$` hash is accepted, and it signs in.
  let drupal = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";
  let created = send(&app, "POST", "/api/v2/users", Some(json!({"username": "imported", "password_hash": drupal})), Some(&admin)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let login = send(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "imported", "password": "test-secret-1"})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  // An Argon2id hash is refused: 400 `validation`, pointer `/password_hash`.
  let argon2id = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$Zm9vYmFyZm9vYmFyZm9vYmFy";
  let refused = send(&app, "POST", "/api/v2/users", Some(json!({"username": "argonuser", "password_hash": argon2id})), Some(&admin)).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "validation", "{}", refused.body);
  let pointers: Vec<&str> = refused.body["errors"].as_array().expect("errors").iter().filter_map(|error| error["pointer"].as_str()).collect();
  assert!(pointers.contains(&"/password_hash"), "{pointers:?}");
  assert!(store.get_user_by_username("argonuser").await.is_err(), "no user was created");
  drop(temp);
  }
