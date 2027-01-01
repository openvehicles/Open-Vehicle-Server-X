// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Round A5-1: recent re-authentication (SPEC §9.2). `auth_time` on the
//! access token and the cookie session, the 10-minute window on the guarded
//! operations, `403 reauth_required`, and `auth.reauth`. Each named test
//! asserts the normal path before the refusal; the aged rows are written
//! through the store directly.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ecdsa::signature::Signer as _;
use ovms_auth::
  {
  sha256,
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
use p256::NistP256;
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewSession,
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

/// The settings snapshot for the reauth suite.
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
async fn lab() -> (Temp, App, CoreStore, Auth)
  {
  lab_with(LoginLimits
    {
    failures_per_minute: 100,
    per_ip_per_minute: 100,
    ..Default::default()
    }).await
  }

/// The lab with chosen login-throttle limits; the throttle tests need a
/// five-failure budget.
async fn lab_with(login: LoginLimits) -> (Temp, App, CoreStore, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-reauth-{}-{n}", std::process::id()));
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
    login,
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
  (Temp(dir), app, store, auth)
  }

struct Hit
  {
  status: u16,
  body: Value,
  set_cookie: Option<String>,
  }

/// One request with an optional bearer token, cookie and Origin header.
async fn send(app: &App, method: &str, path: &str, body: Option<Value>, token: Option<&str>, cookie: Option<&str>, origin: bool) -> Hit
  {
  let mut builder = http::Request::builder().method(method).uri(path);
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  if let Some(cookie) = cookie
    {
    builder = builder.header(http::header::COOKIE, format!("ovms_session={cookie}"));
    }
  if origin
    {
    // A cookie request that changes state needs a matching Origin (SPEC §9.2).
    builder = builder.header(http::header::ORIGIN, "https://ovms.test");
    }
  let request = match body
    {
    Some(body) => builder.header(http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).expect("request"),
    None => builder.body(axum::body::Body::empty()).expect("request"),
    };
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let set_cookie = response.headers().get(http::header::SET_COOKIE).and_then(|value| value.to_str().ok()).map(str::to_string);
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
    set_cookie,
    }
  }

/// One request through the router, with an optional bearer token.
async fn req(app: &App, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Hit
  {
  send(app, method, path, body, token, None, false).await
  }

/// A cookie request; state-changing ones carry the matching `Origin`.
async fn cookie_req(app: &App, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Hit
  {
  send(app, method, path, body, None, Some(cookie), true).await
  }

/// The bare cookie value out of a `Set-Cookie: ovms_session=…` header.
fn cookie_of(hit: &Hit) -> String
  {
  let header = hit.set_cookie.as_deref().expect("set cookie");
  let value = header.split(';').next().expect("pair");
  value.strip_prefix("ovms_session=").expect("session cookie").to_string()
  }

/// Register and sign in with a token pair; returns (access, refresh).
async fn signup(app: &App, username: &str, password: &str) -> (String, String)
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": password, "email": format!("{username}@example.test")})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let access = signed.body["access_token"].as_str().expect("access_token").to_string();
  let refresh = signed.body["refresh_token"].as_str().expect("refresh_token").to_string();
  (access, refresh)
  }

/// Sets the family's `auth_time` `seconds_ago` in the past, through the
/// store row itself.
async fn age_family(store: &CoreStore, refresh: &str, seconds_ago: i64)
  {
  let family = store.refresh_family(&sha256(refresh.as_bytes())).await.expect("family");
  store.set_refresh_family_auth_time(&family, unix_ms() / 1000 - seconds_ago).await.expect("age family");
  }

/// The `auth_time` claim of an access token, read without verification.
fn claim_auth_time(token: &str) -> i64
  {
  let part = token.split('.').nth(1).expect("jwt payload");
  let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part).expect("base64");
  let claims: Value = serde_json::from_slice(&bytes).expect("claims");
  claims["auth_time"].as_i64().expect("auth_time")
  }

/// Ages a cookie session's `auth_time` through the service, so the in-memory
/// session cache (SPEC §9.2, E1) moves with the store row.
async fn age_session(auth: &Auth, cookie: &str, seconds_ago: i64)
  {
  auth.set_session_auth_time(cookie, unix_ms() / 1000 - seconds_ago).await.expect("age session");
  }

/// `me.keys.create` is the guarded operation the tests ride on.
async fn create_key(app: &App, token: Option<&str>, cookie: Option<&str>) -> Hit
  {
  let body = json!({"name": "test", "permissions": ["read"]});
  match token
    {
    Some(token) => req(app, "POST", "/api/v2/me/keys", Some(body), Some(token)).await,
    None => cookie_req(app, "POST", "/api/v2/me/keys", Some(body), cookie.expect("cookie")).await,
    }
  }

/// A connection slot the throttle test never rebinds.
struct NoSlot;

impl ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: std::net::IpAddr) -> Rebind
    {
    Rebind::Ok
    }
  }

/// A request that arrives from `peer`: the router's client-address layer
/// turns the connection parts into the source address the login throttle
/// keys on, the way the real peer does.
async fn send_as(app: &App, method: &str, path: &str, body: Value, token: Option<&str>, peer: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "tcp",
    peer: std::net::SocketAddr::new(peer.parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let mut builder = http::Request::builder().method(method).uri(path).extension(parts);
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  // `me.update` is a PATCH and takes `application/merge-patch+json` (SPEC §8.4).
  let media = if method == "PATCH"
    {
    "application/merge-patch+json"
    }
  else
    {
    "application/json"
    };
  let request = builder.header(http::header::CONTENT_TYPE, media).body(axum::body::Body::from(body.to_string())).expect("request");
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
    set_cookie: None,
    }
  }

/// A merge-patch request (`me.update` is a PATCH and takes
/// `application/merge-patch+json`, SPEC §8.4).
async fn merge_patch(app: &App, path: &str, body: Value, token: Option<&str>) -> Hit
  {
  let mut builder = http::Request::builder().method("PATCH").uri(path);
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  let request = builder
    .header(http::header::CONTENT_TYPE, "application/merge-patch+json")
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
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
    set_cookie: None,
    }
  }

/// Start TOTP enrolment and confirm it with a current code; returns the
/// secret and the eight recovery codes. The code is computed the way
/// `totp.rs` does, from the base32 secret the setup answers once.
async fn enrol_totp(app: &App, token: &str) -> (String, Vec<String>)
  {
  let setup = req(app, "POST", "/api/v2/me/totp", None, Some(token)).await;
  assert_eq!(setup.status, 201, "{}", setup.body);
  let secret = setup.body["secret"].as_str().expect("secret").to_string();
  let code = totp_code(&secret, 0);
  let confirmed = req(app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": code})), Some(token)).await;
  assert_eq!(confirmed.status, 200, "{}", confirmed.body);
  let codes: Vec<String> = serde_json::from_value(confirmed.body["recovery_codes"].clone()).expect("recovery codes");
  assert_eq!(codes.len(), 8);
  (secret, codes)
  }

/// A current TOTP code for a base32 secret, `offset_secs` from now.
fn totp_code(secret_base32: &str, offset_secs: u64) -> String
  {
  let secret = totp_rs::Secret::try_from_base32(secret_base32).expect("secret");
  let totp = totp_rs::Builder::new().with_secret(secret).build().expect("totp");
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("time").as_secs();
  totp.generate(now + offset_secs).to_string()
  }

#[tokio::test]
async fn reauth_fresh_login_allows_key_create()
  {
  let (_temp, app, _store, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path: a fresh sign-in is within the window.
  let created = create_key(&app, Some(&access), None).await;
  assert_eq!(created.status, 201, "{}", created.body);
  }

#[tokio::test]
async fn reauth_old_session_refused()
  {
  let (_temp, app, _store, auth) = lab().await;
  let registered = req(&app, "POST", "/api/v2/auth/register", Some(json!({"username": "vera", "password": "vera-pass-01", "email": "vera@example.test"})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "vera", "password": "vera-pass-01", "session": true})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let cookie = cookie_of(&signed);
  // The normal path: the fresh cookie session creates a key.
  let fresh = create_key(&app, None, Some(&cookie)).await;
  assert_eq!(fresh.status, 201, "{}", fresh.body);
  // 601 s later the session is too old.
  age_session(&auth, &cookie, 601).await;
  let refused = create_key(&app, None, Some(&cookie)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "reauth_required");
  // `auth.reauth` with the right password answers 200 and holds only
  // `auth_time` for a cookie session.
  let reauthed = cookie_req(&app, "POST", "/api/v2/auth/reauth", Some(json!({"password": "vera-pass-01"})), &cookie).await;
  assert_eq!(reauthed.status, 200, "{}", reauthed.body);
  assert!(reauthed.body["auth_time"].is_string(), "{}", reauthed.body);
  assert!(reauthed.body["access_token"].is_null(), "{}", reauthed.body);
  // The same call now works.
  let created = create_key(&app, None, Some(&cookie)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  }

#[tokio::test]
async fn reauth_refresh_keeps_auth_time()
  {
  let (_temp, app, store, _auth) = lab().await;
  let (access, refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path first.
  let fresh = create_key(&app, Some(&access), None).await;
  assert_eq!(fresh.status, 201, "{}", fresh.body);
  age_family(&store, &refresh, 601).await;
  let old = unix_ms() / 1000 - 601;
  // `auth.refresh` gives the new token the family's `auth_time`.
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": refresh})), None).await;
  assert_eq!(rotated.status, 200, "{}", rotated.body);
  let renewed = rotated.body["access_token"].as_str().expect("access_token").to_string();
  let carried = claim_auth_time(&renewed);
  assert!((carried - old).abs() <= 2, "the refreshed token keeps the family's auth_time: {carried} vs {old}");
  // The guarded operation still refuses.
  let refused = create_key(&app, Some(&renewed), None).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "reauth_required");
  }

#[tokio::test]
async fn reauth_api_key_forbidden()
  {
  let (_temp, app, _store, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  let created = create_key(&app, Some(&access), None).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let key = created.body["key"].as_str().expect("key").to_string();
  // The normal path: the key reads.
  let me = req(&app, "GET", "/api/v2/me", None, Some(&key)).await;
  assert_eq!(me.status, 200, "{}", me.body);
  // `auth.reauth` refuses an API key with 403 forbidden.
  let reauthed = req(&app, "POST", "/api/v2/auth/reauth", Some(json!({"password": "vera-pass-01"})), Some(&key)).await;
  assert_eq!(reauthed.status, 403, "{}", reauthed.body);
  assert_eq!(reauthed.body["code"], "forbidden");
  // And so does a guarded operation: forbidden, never reauth_required.
  let refused = req(&app, "DELETE", "/api/v2/me/passkeys/some-id", None, Some(&key)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  }

#[tokio::test]
async fn reauth_inline_current_password_still_works()
  {
  let (_temp, app, _store, auth) = lab().await;
  let registered = req(&app, "POST", "/api/v2/auth/register", Some(json!({"username": "vera", "password": "vera-pass-01", "email": "vera@example.test"})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "vera", "password": "vera-pass-01", "session": true})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let cookie = cookie_of(&signed);
  // The normal path: the inline proof works on a fresh session too.
  let first = cookie_req(&app, "PUT", "/api/v2/me/password", Some(json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02"})), &cookie).await;
  assert_eq!(first.status, 204, "{}", first.body);
  // 601 s later, without the inline proof: reauth_required.
  age_session(&auth, &cookie, 601).await;
  let missing = cookie_req(&app, "PUT", "/api/v2/me/password", Some(json!({"new_password": "vera-pass-03"})), &cookie).await;
  assert_eq!(missing.status, 403, "{}", missing.body);
  assert_eq!(missing.body["code"], "reauth_required");
  // The correct inline `current_password` is accepted as the proof.
  let inline = cookie_req(&app, "PUT", "/api/v2/me/password", Some(json!({"current_password": "vera-pass-02", "new_password": "vera-pass-03"})), &cookie).await;
  assert_eq!(inline.status, 204, "{}", inline.body);
  }

/// SPEC §9.2: the inline `current_password` of `me.password.set` is a login,
/// not a bare verify. It counts against the same login throttle as
/// `auth.login`, for (account, source): a throttled account answers 429 even
/// for the right password, and another source still works.
#[tokio::test]
async fn inline_current_password_is_throttled()
  {
  let (_temp, app, _store, auth) = lab_with(LoginLimits
    {
    failures_per_minute: 5,
    per_ip_per_minute: 100,
    ..Default::default()
    }).await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path first: the right inline password changes the password.
  // SPEC §30 D16: the JWT caller gets a fresh pair, because the change
  // revoked the family the old token belongs to.
  let good = send_as(&app, "PUT", "/api/v2/me/password", json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02"}), Some(&access), "203.0.113.10").await;
  assert_eq!(good.status, 200, "{}", good.body);
  let access = good.body["access_token"].as_str().expect("the fresh access token").to_string();
  // Five wrong tries from one source fill the (account, source) budget; each
  // answers 401 `invalid_credentials` like a failed login.
  for attempt in 0..5
    {
    let wrong = send_as(&app, "PUT", "/api/v2/me/password", json!({"current_password": format!("not-it-{attempt}"), "new_password": "vera-pass-03"}), Some(&access), "203.0.113.11").await;
    assert_eq!(wrong.status, 401, "attempt {attempt}: {}", wrong.body);
    assert_eq!(wrong.body["code"], "invalid_credentials");
    }
  // The budget is spent: even the right password answers 429 now.
  let throttled = send_as(&app, "PUT", "/api/v2/me/password", json!({"current_password": "vera-pass-02", "new_password": "vera-pass-03"}), Some(&access), "203.0.113.11").await;
  assert_eq!(throttled.status, 429, "{}", throttled.body);
  assert_eq!(throttled.body["code"], "rate_limited");
  // The email change takes its inline proof through the same throttle. It
  // comes before the next password change: the first back-off is one second,
  // and hashing takes longer than that on a slow machine.
  let change = send_as(&app, "PATCH", "/api/v2/me", json!({"email": "vera2@example.test", "current_password": "not-it"}), Some(&access), "203.0.113.11").await;
  assert_eq!(change.status, 429, "{}", change.body);
  assert_eq!(change.body["code"], "rate_limited");
  // Another source is its own (account, source) pair and still works.
  let elsewhere = send_as(&app, "PUT", "/api/v2/me/password", json!({"current_password": "vera-pass-02", "new_password": "vera-pass-03"}), Some(&access), "203.0.113.12").await;
  assert_eq!(elsewhere.status, 200, "{}", elsewhere.body);
  let _ = auth;
  }

/// SPEC §9.2: an account with TOTP must also send a valid code with the
/// inline `current_password`; a missing one is 401 `totp_required`, a wrong
/// one 401 `totp_invalid`, in `me.password.set` and in an email change.
#[tokio::test]
async fn inline_current_password_needs_totp()
  {
  let (_temp, app, _store, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path first: enrol TOTP on the fresh session.
  let (secret, recovery) = enrol_totp(&app, &access).await;
  // Without a code the inline proof is refused like a login without one.
  let missing = req(&app, "PUT", "/api/v2/me/password", Some(json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02"})), Some(&access)).await;
  assert_eq!(missing.status, 401, "{}", missing.body);
  assert_eq!(missing.body["code"], "totp_required");
  let missing_change = merge_patch(&app, "/api/v2/me", json!({"email": "vera2@example.test", "current_password": "vera-pass-01"}), Some(&access)).await;
  assert_eq!(missing_change.status, 401, "{}", missing_change.body);
  assert_eq!(missing_change.body["code"], "totp_required");
  // A wrong code is `totp_invalid`.
  let wrong = req(&app, "PUT", "/api/v2/me/password", Some(json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02", "totp": "000000"})), Some(&access)).await;
  assert_eq!(wrong.status, 401, "{}", wrong.body);
  assert_eq!(wrong.body["code"], "totp_invalid");
  // With a valid code the inline proof goes through. The enrolment step is
  // spent, so the code comes from the next step (`totp.rs` does the same).
  let good = req(&app, "PUT", "/api/v2/me/password", Some(json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02", "totp": totp_code(&secret, 30)})), Some(&access)).await;
  assert_eq!(good.status, 200, "{}", good.body);
  // SPEC §30 D16: the change gives the JWT caller a fresh pair.
  let access = good.body["access_token"].as_str().expect("the fresh access token").to_string();
  // The email change proves itself with a recovery code: the step of the
  // code above is spent, and a recovery code is a valid second factor.
  let changed = merge_patch(&app, "/api/v2/me", json!({"email": "vera2@example.test", "current_password": "vera-pass-02", "totp": recovery[0]}), Some(&access)).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  }

/// SPEC §9.2 and §8.4: `me.totp.setup`, `me.totp.confirm` and
/// `me.passkeys.create` are among the nine operations that need a recent
/// re-authentication. A fresh session passes; an `auth_time` older than the
/// window answers 403 `reauth_required` on all three.
#[tokio::test]
async fn totp_setup_confirm_and_passkey_create_need_recent_reauth()
  {
  let (_temp, app, store, auth) = lab().await;
  let (access, refresh) = signup(&app, "vera", "vera-pass-01").await;
  auth.configure_passkeys("https://ovms.test", "OVMS Test");
  // The normal path: a fresh sign-in is within the window, so enrolment
  // starts and a passkey registration reaches its ceremony checks.
  let fresh_setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&access)).await;
  assert_eq!(fresh_setup.status, 201, "{}", fresh_setup.body);
  let fresh_passkey = req(&app, "POST", "/api/v2/me/passkeys", Some(json!({})), Some(&access)).await;
  assert_eq!(fresh_passkey.status, 400, "past the re-authentication gate, into the body checks: {}", fresh_passkey.body);
  assert_eq!(fresh_passkey.body["code"], "validation");
  // 601 s old: all three refuse with 403 `reauth_required`.
  let family = store.refresh_family(&ovms_auth::sha256(refresh.as_bytes())).await.expect("family");
  let old = unix_ms() / 1000 - 601;
  let aged = auth.issue_jwt_for("vera", "read command vehicle", Some(&family), Some(old)).expect("aged token").expose().to_string();
  let setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&aged)).await;
  assert_eq!(setup.status, 403, "{}", setup.body);
  assert_eq!(setup.body["code"], "reauth_required");
  let confirm = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": "123456"})), Some(&aged)).await;
  assert_eq!(confirm.status, 403, "{}", confirm.body);
  assert_eq!(confirm.body["code"], "reauth_required");
  let passkey = req(&app, "POST", "/api/v2/me/passkeys", Some(json!({})), Some(&aged)).await;
  assert_eq!(passkey.status, 403, "{}", passkey.body);
  assert_eq!(passkey.body["code"], "reauth_required");
  }

#[tokio::test]
async fn reauth_null_auth_time_is_too_old()
  {
  let (_temp, app, store, auth) = lab().await;
  let (_access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  let user = store.get_user_by_username("vera").await.expect("user");
  // A pre-feature session row: `auth_time` is NULL, the session is valid,
  // and the guarded operation still refuses.
  let raw = b"pre-feature-cookie-value";
  store.create_session(&NewSession
    {
    user_id: user.id,
    token_hash: sha256(raw).to_vec(),
    created_at: unix_ms(),
    expires_at: unix_ms() + 3_600_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("pre-feature session");
  let cookie = String::from_utf8(raw.to_vec()).expect("cookie");
  let me = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let refused = create_key(&app, None, Some(&cookie)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "reauth_required");
  // A token minted before the feature carries no `auth_time` either.
  let old = auth.issue_jwt("vera", "read command vehicle").expect("old token").expose().to_string();
  let refused = create_key(&app, Some(&old), None).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "reauth_required");
  }

// --- Review 2, R2-1: a passkey re-authentication belongs to the caller ---

/// The soft authenticator, the same fixture `ovms-auth`'s passkey tests
/// sign with: a fixed P-256 key, "none" attestation, DER ECDSA assertions.
/// The key and credential ids are test fixtures only.
fn signing_key() -> ecdsa::SigningKey<NistP256>
  {
  ecdsa::SigningKey::from_slice(&[7u8; 32]).expect("fixed test key")
  }

/// The ES256 COSE public key: kty EC2, alg -7, curve P-256, x, y.
fn cose_public_key() -> Vec<u8>
  {
  let point = signing_key().verifying_key().to_sec1_point(false);
  let bytes = point.as_bytes();
  let (x, y) = (bytes[1..33].to_vec(), bytes[33..65].to_vec());
  let mut map = std::collections::BTreeMap::<i64, serde_cbor_2::Value>::new();
  map.insert(1, serde_cbor_2::Value::Integer(2));
  map.insert(3, serde_cbor_2::Value::Integer(-7));
  map.insert(-1, serde_cbor_2::Value::Integer(1));
  map.insert(-2, serde_cbor_2::Value::Bytes(x));
  map.insert(-3, serde_cbor_2::Value::Bytes(y));
  serde_cbor_2::to_vec(&map).expect("cose cbor")
  }

/// authData for a registration: rpIdHash, flags (UP | UV | attested
/// credential data), counter, then the ACD with the simulator's key.
fn registration_auth_data(cred_id: &[u8]) -> Vec<u8>
  {
  let mut out = Vec::new();
  out.extend_from_slice(&sha256(b"ovms.test"));
  out.push(0x45);
  out.extend_from_slice(&0u32.to_be_bytes());
  out.extend_from_slice(&[0u8; 16]);
  out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
  out.extend_from_slice(cred_id);
  out.extend_from_slice(&cose_public_key());
  out
  }

/// authData for an assertion: rpIdHash, flags (UP | UV), counter.
fn assertion_auth_data(counter: u32) -> Vec<u8>
  {
  let mut out = Vec::new();
  out.extend_from_slice(&sha256(b"ovms.test"));
  out.push(0x05);
  out.extend_from_slice(&counter.to_be_bytes());
  out
  }

/// The client data JSON the browser would build for a ceremony.
fn client_data(ceremony_type: &str, challenge: &[u8]) -> Vec<u8>
  {
  serde_json::to_vec(&json!(
    {
    "type": ceremony_type,
    "challenge": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(challenge),
    "origin": "https://ovms.test",
    })).expect("client data json")
  }

/// The registration response: a "none" attestation over the simulator's
/// authData, which the crate accepts without a signature.
fn registration_credential(challenge: &[u8], cred_id: &[u8]) -> Value
  {
  let auth_data = registration_auth_data(cred_id);
  let mut attestation = std::collections::BTreeMap::<&str, serde_cbor_2::Value>::new();
  attestation.insert("fmt", serde_cbor_2::Value::Text("none".to_string()));
  attestation.insert("attStmt", serde_cbor_2::Value::Map(std::collections::BTreeMap::new()));
  attestation.insert("authData", serde_cbor_2::Value::Bytes(auth_data.clone()));
  let attestation = serde_cbor_2::to_vec(&attestation).expect("attestation cbor");
  let client = client_data("webauthn.create", challenge);
  json!(
    {
    "id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "rawId": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "response":
      {
      "attestationObject": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&attestation),
      "clientDataJSON": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&client),
      },
    "type": "public-key",
    "clientExtensionResults": {},
    })
  }

/// The assertion response: a DER ECDSA signature over authData followed by
/// the SHA-256 of the client data, as WebAuthn defines.
fn assertion_credential(challenge: &[u8], cred_id: &[u8], handle: &[u8], counter: u32) -> Value
  {
  let auth_data = assertion_auth_data(counter);
  let client = client_data("webauthn.get", challenge);
  let mut verification = auth_data.clone();
  verification.extend_from_slice(&sha256(&client));
  let signature: ecdsa::Signature<NistP256> = signing_key().sign(verification.as_slice());
  let signature = signature.to_der().to_bytes();
  json!(
    {
    "id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "rawId": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "response":
      {
      "clientDataJSON": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&client),
      "authenticatorData": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&auth_data),
      "signature": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&signature),
      "userHandle": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(handle),
      },
    "type": "public-key",
    "clientExtensionResults": {},
    })
  }

/// The challenge bytes the options carry, for the simulator's client data.
fn options_challenge(options: &Value) -> Vec<u8>
  {
  let text = options["publicKey"]["challenge"].as_str().expect("challenge");
  base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).expect("challenge b64")
  }

/// Enrol one passkey on the account through the auth service.
async fn enrol(auth: &Auth, user: &ovms_store::User, name: &str, cred_id: &[u8])
  {
  let (challenge_id, options) = auth.passkey_begin_register(user).await.expect("options");
  let challenge = options_challenge(&options);
  let credential = registration_credential(&challenge, cred_id);
  auth.passkey_finish_register(user, &challenge_id, &credential, name).await.expect("finish registration");
  }

/// The account's stored WebAuthn user handle.
async fn handle_of(store: &CoreStore, user_id: i64) -> Vec<u8>
  {
  store.get_webauthn_handle(user_id).await.expect("handle read").expect("handle stored")
  }

/// SPEC §9.2 (review 2, R2-1): `auth.reauth` with a passkey asserts the
/// caller's own credential. The normal path first — the account's own
/// passkey re-authenticates the session. Then another account's passkey:
/// the assertion is valid and resolves to its owner, but it is not the
/// caller's, so it is an authentication failure like a wrong password —
/// 401 `passkey_invalid`, a throttle count, and `auth_time` unchanged, so
/// a protected operation still answers `reauth_required`.
#[tokio::test]
async fn reauth_passkey_of_another_account_is_refused()
  {
  let (temp, app, store, auth) = lab().await;
  auth.configure_passkeys("https://ovms.test", "OVMS Test");
  let registered = req(&app, "POST", "/api/v2/auth/register", Some(json!({"username": "vera", "password": "vera-pass-01", "email": "vera@example.test"})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "vera", "password": "vera-pass-01", "session": true})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let cookie = cookie_of(&signed);
  // Bob is a second account on the same server, with its own passkey.
  let bob_signed_up = req(&app, "POST", "/api/v2/auth/register", Some(json!({"username": "bob", "password": "bob-pass-001", "email": "bob@example.test"})), None).await;
  assert_eq!(bob_signed_up.status, 201, "{}", bob_signed_up.body);
  let vera = store.get_user_by_username("vera").await.expect("vera");
  let bob = store.get_user_by_username("bob").await.expect("bob");
  enrol(&auth, &vera, "Laptop", b"vera-reauth-cred!!!!!!!!").await;
  enrol(&auth, &bob, "Other", b"bob-reauth-cred!!!!!!!!!!").await;
  // The normal path: vera's own passkey re-authenticates her session.
  age_session(&auth, &cookie, 601).await;
  let (challenge_id, options) = auth.passkey_begin_authenticate(None).await.expect("options");
  let challenge = options_challenge(&options);
  let own = assertion_credential(&challenge, b"vera-reauth-cred!!!!!!!!", &handle_of(&store, vera.id).await, 1);
  let reauthed = cookie_req(&app, "POST", "/api/v2/auth/reauth", Some(json!({"challenge_id": challenge_id, "credential": own})), &cookie).await;
  assert_eq!(reauthed.status, 200, "{}", reauthed.body);
  assert!(reauthed.body["auth_time"].is_string(), "{}", reauthed.body);
  // The refusal: bob's passkey against vera's session. The ceremony is
  // real — the assertion resolves to bob — and that is exactly the hole
  // the ownership check closes.
  age_session(&auth, &cookie, 601).await;
  let before = store.get_session(&sha256(cookie.as_bytes())).await.expect("session").auth_time;
  let (challenge_id, options) = auth.passkey_begin_authenticate(None).await.expect("options");
  let challenge = options_challenge(&options);
  let alien = assertion_credential(&challenge, b"bob-reauth-cred!!!!!!!!!!", &handle_of(&store, bob.id).await, 1);
  let refused = cookie_req(&app, "POST", "/api/v2/auth/reauth", Some(json!({"challenge_id": challenge_id, "credential": alien})), &cookie).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  assert_eq!(refused.body["code"], "passkey_invalid", "{}", refused.body);
  // `auth_time` is unchanged, and a protected operation still refuses.
  let after = store.get_session(&sha256(cookie.as_bytes())).await.expect("session").auth_time;
  assert_eq!(after, before, "the refused re-auth leaves auth_time alone");
  let locked = create_key(&app, None, Some(&cookie)).await;
  assert_eq!(locked.status, 403, "{}", locked.body);
  assert_eq!(locked.body["code"], "reauth_required");
  drop(temp);
  }
