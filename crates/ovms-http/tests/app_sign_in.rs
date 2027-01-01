// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Browser sign-in for the app (SPEC §33.3). Each named test asserts the
//! normal path before the refusal. Codes and verifiers are never printed.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ecdsa::signature::Signer as _;
use ovms_auth::
  {
  pkce_s256,
  sha256,
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  OidcProviderConfig,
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
use ovms_mockoidc::{client, MockConfig, MockIssuer};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  UserUpdate,
  };
use p256::NistP256;
use serde_json::{json, Value};
use totp_rs::{Builder, Secret as TotpSecret};
use tower::ServiceExt;

const REDIRECT: &str = "com.openvehicles.ovmsx:/sign-in";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const STATE: &str = "k3J9xQ2mZpL0";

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

/// The settings snapshot for the app sign-in suite.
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
    push_registrations_per_minute_per_user: 60,
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    }
  }

/// Starts the lab: seeded store, router and auth.
async fn lab() -> (Temp, App, Auth, CoreStore, Core)
  {
  lab_with(100).await
  }

/// The lab with a chosen per-address login limit.
async fn lab_with(per_ip: u32) -> (Temp, App, Auth, CoreStore, Core)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-app-sign-in-{}-{n}", std::process::id()));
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
      per_ip_per_minute: per_ip,
      ..Default::default()
      },
    ..Default::default()
    };
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), limits).await.expect("auth");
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
  (Temp(dir), app, auth, store, core)
  }

/// One HTTP answer: the status, the parsed body, the `Location`, and every
/// `Set-Cookie` header (the ceremonies set more than one).
struct Hit
  {
  status: u16,
  body: Value,
  set_cookies: Vec<String>,
  retry_after: Option<String>,
  location: Option<String>,
  }

struct Call<'a>
  {
  method: &'a str,
  path: String,
  body: Option<Value>,
  token: Option<&'a str>,
  cookie: Option<&'a str>,
  origin: Option<&'a str>,
  }

/// One request through the router.
async fn send(app: &App, call: Call<'_>) -> Hit
  {
  let mut builder = http::Request::builder().method(call.method).uri(call.path);
  if let Some(token) = call.token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  if let Some(cookie) = call.cookie
    {
    builder = builder.header(http::header::COOKIE, format!("ovms_session={cookie}"));
    }
  if let Some(origin) = call.origin
    {
    builder = builder.header(http::header::ORIGIN, origin);
    }
  let request = match call.body
    {
    Some(body) => builder.header(http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).expect("request"),
    None => builder.body(axum::body::Body::empty()).expect("request"),
    };
  finish_send(app, request).await
  }

/// One request through the router with a raw `Cookie` header, for the
/// ceremonies that bind to their own cookie (`ovms_oidc_state`).
async fn send_raw_cookie(app: &App, method: &str, path: String, cookie_header: &str) -> Hit
  {
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .header(http::header::COOKIE, cookie_header)
    .body(axum::body::Body::empty())
    .expect("request");
  finish_send(app, request).await
  }

/// The response half of [`send`]: status, body, the headers of interest.
async fn finish_send(app: &App, request: http::Request<axum::body::Body>) -> Hit
  {
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let header = |name: http::HeaderName| response.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
  let set_cookies: Vec<String> = response.headers().get_all(http::header::SET_COOKIE).iter().filter_map(|value| value.to_str().ok().map(str::to_string)).collect();
  let retry_after = header(http::header::RETRY_AFTER);
  let location = header(http::header::LOCATION);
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
    set_cookies,
    retry_after,
    location,
    }
  }

/// The bare cookie value out of a `Set-Cookie` header.
fn cookie_of(hit: &Hit) -> String
  {
  let header = hit.set_cookies.iter().find(|header| header.starts_with("ovms_session=")).expect("session cookie");
  let value = header.split(';').next().expect("pair");
  value.strip_prefix("ovms_session=").expect("session cookie").to_string()
  }

/// Register an account.
async fn register(app: &App, username: &str, password: &str)
  {
  let registered = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/register".to_string(),
    body: Some(json!({"username": username, "password": password, "email": format!("{username}@example.test")})),
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  }

/// A cookie sign-in of an existing account.
async fn cookie_login(app: &App, username: &str, password: &str) -> String
  {
  let signed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/login".to_string(),
    body: Some(json!({"username": username, "password": password, "session": true})),
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  cookie_of(&signed)
  }

/// A token sign-in of an existing account.
async fn token_login(app: &App, username: &str, password: &str) -> String
  {
  let signed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/login".to_string(),
    body: Some(json!({"username": username, "password": password})),
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  signed.body["access_token"].as_str().expect("access_token").to_string()
  }

/// The S256 challenge of [`VERIFIER`].
fn challenge() -> String
  {
  pkce_s256(VERIFIER)
  }

/// The authorize body of the happy path.
fn authorize_body(approve: bool) -> Value
  {
  json!(
    {
    "redirect": REDIRECT,
    "state": STATE,
    "code_challenge": challenge(),
    "approve": approve,
    })
  }

/// Cookie `auth.app.authorize`.
async fn authorize(app: &App, cookie: &str, body: Value) -> Hit
  {
  send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/authorize".to_string(),
    body: Some(body),
    token: None,
    cookie: Some(cookie),
    origin: Some("https://ovms.test"),
    }).await
  }

/// `auth.app.token` with no credential.
async fn redeem(app: &App, code: &str, verifier: &str) -> Hit
  {
  send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/token".to_string(),
    body: Some(json!({"code": code, "code_verifier": verifier})),
    token: None,
    cookie: None,
    origin: None,
    }).await
  }

/// The `code` query of a `redirect_to` answer. The value is not logged.
fn code_of(redirect_to: &str) -> String
  {
  let query = redirect_to.split_once('?').map(|(_, query)| query).unwrap_or("");
  for pair in query.split('&')
    {
    if let Some(value) = pair.strip_prefix("code=")
      {
      return value.to_string();
      }
    }
  panic!("redirect_to has no code");
  }

/// The `auth_time` claim of an access token, read without verification.
fn claim_auth_time(token: &str) -> i64
  {
  let part = token.split('.').nth(1).expect("jwt payload");
  let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part).expect("base64");
  let claims: Value = serde_json::from_slice(&bytes).expect("claims");
  claims["auth_time"].as_i64().expect("auth_time")
  }

/// Register, cookie-sign-in, authorize and return `(cookie, code)`.
async fn issued(app: &App, username: &str) -> (String, String)
  {
  register(app, username, "app-pass-01").await;
  let cookie = cookie_login(app, username, "app-pass-01").await;
  let approved = authorize(app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let redirect_to = approved.body["redirect_to"].as_str().expect("redirect_to").to_string();
  assert!(redirect_to.starts_with(&format!("{REDIRECT}?code=")), "{redirect_to}");
  (cookie, code_of(&redirect_to))
  }

#[tokio::test]
async fn app_sign_in_round_trip()
  {
  let (_temp, app, auth, _store, _core) = lab().await;
  register(&app, "rider", "app-pass-01").await;
  let cookie = cookie_login(&app, "rider", "app-pass-01").await;
  let session = auth.session_open(&cookie, unix_ms()).await.expect("session");
  let web_auth_time = session.auth_time.expect("web auth_time");
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let redirect_to = approved.body["redirect_to"].as_str().expect("redirect_to");
  assert!(redirect_to.starts_with("com.openvehicles.ovmsx:/sign-in?code="), "{redirect_to}");
  assert!(redirect_to.contains(&format!("state={STATE}")), "{redirect_to}");
  let code = code_of(redirect_to);
  let tokens = redeem(&app, &code, VERIFIER).await;
  assert_eq!(tokens.status, 200, "{}", tokens.body);
  let access = tokens.body["access_token"].as_str().expect("access_token");
  assert_eq!(claim_auth_time(access), web_auth_time, "the token keeps the web session auth_time");
  let me = send(&app, Call
    {
    method: "GET",
    path: "/api/v2/me".to_string(),
    body: None,
    token: Some(access),
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(me.status, 200, "{}", me.body);
  assert_eq!(me.body["username"], json!("rider"));
  let sessions = send(&app, Call
    {
    method: "GET",
    path: "/api/v2/me/sessions".to_string(),
    body: None,
    token: Some(access),
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(sessions.status, 200, "{}", sessions.body);
  let items = sessions.body["items"].as_array().expect("items");
  assert!(items.iter().any(|row| row["kind"] == json!("token") && row["current"] == json!(true)), "{items:?}");
  }

#[tokio::test]
async fn app_code_is_single_use()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  let (_cookie, code) = issued(&app, "once").await;
  let first = redeem(&app, &code, VERIFIER).await;
  assert_eq!(first.status, 200, "{}", first.body);
  let second = redeem(&app, &code, VERIFIER).await;
  assert_eq!(second.status, 400, "{}", second.body);
  assert_eq!(second.body["code"], json!("app_code_invalid"));
  }

#[tokio::test]
async fn app_code_wrong_verifier_spends_the_code()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  let (_cookie, good) = issued(&app, "pkce").await;
  let ok = redeem(&app, &good, VERIFIER).await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  let (_cookie, code) = issued(&app, "pkce2").await;
  let wrong = redeem(&app, &code, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").await;
  assert_eq!(wrong.status, 400, "{}", wrong.body);
  assert_eq!(wrong.body["code"], json!("app_code_invalid"));
  let again = redeem(&app, &code, VERIFIER).await;
  assert_eq!(again.status, 400, "{}", again.body);
  assert_eq!(again.body["code"], json!("app_code_invalid"));
  }

#[tokio::test]
async fn app_code_expires()
  {
  let (_temp, app, auth, _store, _core) = lab().await;
  auth.configure_app_sign_in(vec![REDIRECT.to_string()], 60);
  let (_cookie, live) = issued(&app, "live").await;
  let first = redeem(&app, &live, VERIFIER).await;
  assert_eq!(first.status, 200, "{}", first.body);
  auth.configure_app_sign_in(vec![REDIRECT.to_string()], 1);
  let (_cookie, code) = issued(&app, "late").await;
  tokio::time::sleep(Duration::from_millis(1100)).await;
  let expired = redeem(&app, &code, VERIFIER).await;
  assert_eq!(expired.status, 400, "{}", expired.body);
  assert_eq!(expired.body["code"], json!("app_code_invalid"));
  }

#[tokio::test]
async fn app_code_is_void_after_the_web_session_ends()
  {
  let (_temp, app, _auth, store, core) = lab().await;
  let (_cookie, code) = issued(&app, "stay").await;
  let first = redeem(&app, &code, VERIFIER).await;
  assert_eq!(first.status, 200, "{}", first.body);
  let (cookie, code) = issued(&app, "gone").await;
  let logout = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/logout".to_string(),
    body: Some(json!({})),
    token: None,
    cookie: Some(&cookie),
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(logout.status, 204, "{}", logout.body);
  let ended = redeem(&app, &code, VERIFIER).await;
  assert_eq!(ended.status, 400, "{}", ended.body);
  assert_eq!(ended.body["code"], json!("app_code_invalid"));
  let (_cookie, code) = issued(&app, "off").await;
  let user = store.get_user_by_username("off").await.expect("user");
  store.update_user(user.id, &UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash.clone(),
    must_change_password: user.must_change_password,
    disabled: true,
    is_admin: user.is_admin,
    updated_at: unix_ms(),
    last_login_at: user.last_login_at,
    })
    .await
    .expect("disable");
  core.registry().reload().await.expect("reload");
  let disabled = redeem(&app, &code, VERIFIER).await;
  assert_eq!(disabled.status, 400, "{}", disabled.body);
  assert_eq!(disabled.body["code"], json!("app_code_invalid"));
  }

#[tokio::test]
async fn app_redirect_must_match_exactly()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "exact", "app-pass-01").await;
  let cookie = cookie_login(&app, "exact", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  for redirect in
    [
    "com.openvehicles.ovmsx:/sign-in/extra",
    "com.openvehicles.ovmsx:/sign",
    "COM.openvehicles.ovmsx:/sign-in",
    "https://ovms.test/sign-in",
    ]
    {
    let refused = authorize(&app, &cookie, json!(
      {
      "redirect": redirect,
      "state": STATE,
      "code_challenge": challenge(),
      "approve": true,
      })).await;
    assert_eq!(refused.status, 400, "{redirect}: {}", refused.body);
    assert_eq!(refused.body["code"], json!("app_redirect_invalid"), "{redirect}");
    }
  }

#[tokio::test]
async fn app_authorize_needs_the_cookie_and_origin()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "cookie", "app-pass-01").await;
  let cookie = cookie_login(&app, "cookie", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let jwt = token_login(&app, "cookie", "app-pass-01").await;
  let bearer = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/authorize".to_string(),
    body: Some(authorize_body(true)),
    token: Some(&jwt),
    cookie: None,
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(bearer.status, 403, "{}", bearer.body);
  assert_eq!(bearer.body["code"], json!("forbidden"));
  let created = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/me/keys".to_string(),
    body: Some(json!({"name": "app-key", "permissions": ["read"]})),
    token: None,
    cookie: Some(&cookie),
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let key = created.body["key"].as_str().expect("api key").to_string();
  let keyed = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/authorize".to_string(),
    body: Some(authorize_body(true)),
    token: Some(&key),
    cookie: None,
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(keyed.status, 403, "{}", keyed.body);
  assert_eq!(keyed.body["code"], json!("forbidden"));
  let none = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/authorize".to_string(),
    body: Some(authorize_body(true)),
    token: None,
    cookie: None,
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(none.status, 401, "{}", none.body);
  assert_eq!(none.body["code"], json!("unauthenticated"));
  let foreign = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/app/authorize".to_string(),
    body: Some(authorize_body(true)),
    token: None,
    cookie: Some(&cookie),
    origin: Some("https://evil.test"),
    }).await;
  assert_eq!(foreign.status, 403, "{}", foreign.body);
  assert_eq!(foreign.body["code"], json!("forbidden"));
  }

#[tokio::test]
async fn app_sign_in_denied_returns_access_denied()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "deny", "app-pass-01").await;
  let cookie = cookie_login(&app, "deny", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let denied = authorize(&app, &cookie, json!(
    {
    "redirect": REDIRECT,
    "state": "a b&c",
    "code_challenge": challenge(),
    "approve": false,
    })).await;
  assert_eq!(denied.status, 200, "{}", denied.body);
  let redirect_to = denied.body["redirect_to"].as_str().expect("redirect_to");
  assert_eq!(redirect_to, "com.openvehicles.ovmsx:/sign-in?error=access_denied&state=a%20b%26c");
  // Cancel on the sign-in form: no credential, the same answer. The
  // redirect must still be an entry.
  for (redirect, status) in [(REDIRECT, 200), ("https://evil.test/", 400)]
    {
    let hit = send(&app, Call
      {
      method: "POST",
      path: "/api/v2/auth/app/authorize".to_string(),
      body: Some(json!({"redirect": redirect, "state": "s", "code_challenge": challenge(), "approve": false})),
      token: None,
      cookie: None,
      origin: Some("https://ovms.test"),
      }).await;
    assert_eq!(hit.status, status, "{}", hit.body);
    if status == 200
      {
      assert_eq!(hit.body, json!({"redirect_to": "com.openvehicles.ovmsx:/sign-in?error=access_denied&state=s"}));
      }
    }
  }

#[tokio::test]
async fn app_redirects_empty_turns_the_feature_off()
  {
  let (_temp, app, auth, _store, _core) = lab().await;
  let info = send(&app, Call
    {
    method: "GET",
    path: "/api/v2".to_string(),
    body: None,
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(info.status, 200, "{}", info.body);
  assert_eq!(info.body["app"]["sign_in_url"], json!("https://ovms.test/app-sign-in"));
  register(&app, "feat", "app-pass-01").await;
  let cookie = cookie_login(&app, "feat", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  auth.configure_app_sign_in(Vec::new(), 60);
  let off = send(&app, Call
    {
    method: "GET",
    path: "/api/v2".to_string(),
    body: None,
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(off.status, 200, "{}", off.body);
  assert_eq!(off.body["app"]["sign_in_url"], Value::Null);
  let authorize_off = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(authorize_off.status, 404, "{}", authorize_off.body);
  assert_eq!(authorize_off.body["code"], json!("feature_disabled"));
  let token_off = redeem(&app, "no-such-code", VERIFIER).await;
  assert_eq!(token_off.status, 404, "{}", token_off.body);
  assert_eq!(token_off.body["code"], json!("feature_disabled"));
  }

#[tokio::test]
async fn app_token_counts_against_the_login_limit()
  {
  let (_temp, app, _auth, _store, _core) = lab_with(2).await;
  let (_cookie, code) = issued(&app, "limit").await;
  // Cookie login charged one place; this token call is the normal path.
  let first = redeem(&app, &code, VERIFIER).await;
  assert_eq!(first.status, 200, "{}", first.body);
  let limited = redeem(&app, "no-such-code", VERIFIER).await;
  assert_eq!(limited.status, 429, "{}", limited.body);
  assert_eq!(limited.body["code"], json!("rate_limited"));
  assert!(limited.retry_after.as_deref().and_then(|value| value.parse::<u64>().ok()).unwrap_or(0) >= 1);
  }

/// A current TOTP code for a base32 secret, `offset_secs` from now. Fixed
/// time in; the verifier accepts it within its ±1 step window.
fn totp_code(secret_base32: &str, offset_secs: u64) -> String
  {
  let secret = TotpSecret::try_from_base32(secret_base32).expect("secret");
  let totp = Builder::new().with_secret(secret).build().expect("totp");
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("time").as_secs();
  totp.generate(now + offset_secs).to_string()
  }

/// Enrol TOTP on the caller's account through the cookie session; the
/// secret and the codes never leave this process.
async fn enrol_totp(app: &App, cookie: &str) -> String
  {
  let setup = send(app, Call
    {
    method: "POST",
    path: "/api/v2/me/totp".to_string(),
    body: Some(json!({})),
    token: None,
    cookie: Some(cookie),
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(setup.status, 201, "{}", setup.body);
  let secret = setup.body["secret"].as_str().expect("secret").to_string();
  let confirmed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/me/totp/confirm".to_string(),
    body: Some(json!({"code": totp_code(&secret, 0)})),
    token: None,
    cookie: Some(cookie),
    origin: Some("https://ovms.test"),
    }).await;
  assert_eq!(confirmed.status, 200, "{}", confirmed.body);
  secret
  }

/// Sign in with the password and a current TOTP code, and return the
/// session cookie of that sign-in.
async fn totp_cookie_login(app: &App, username: &str, password: &str, secret: &str) -> String
  {
  let signed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/login".to_string(),
    body: Some(json!({"username": username, "password": password, "totp": totp_code(secret, 30), "session": true})),
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  cookie_of(&signed)
  }

/// From a working token pair back to the account: the normal end of every
/// sign-in-method test.
async fn token_pair_reaches_the_account(app: &App, redirect_to: &str, username: &str)
  {
  let code = code_of(redirect_to);
  let tokens = redeem(app, &code, VERIFIER).await;
  assert_eq!(tokens.status, 200, "{}", tokens.body);
  let access = tokens.body["access_token"].as_str().expect("access_token").to_string();
  let me = send(app, Call
    {
    method: "GET",
    path: "/api/v2/me".to_string(),
    body: None,
    token: Some(&access),
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(me.status, 200, "{}", me.body);
  assert_eq!(me.body["username"], json!(username));
  }

/// SPEC §33.3: a TOTP sign-in in the browser hands the app a working
/// token pair. The normal path first; the refusal lives in the other
/// tests of this file.
#[tokio::test]
async fn app_sign_in_after_totp()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "twofactor", "app-pass-01").await;
  let first = cookie_login(&app, "twofactor", "app-pass-01").await;
  let secret = enrol_totp(&app, &first).await;
  let cookie = totp_cookie_login(&app, "twofactor", "app-pass-01", &secret).await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let redirect_to = approved.body["redirect_to"].as_str().expect("redirect_to").to_string();
  token_pair_reaches_the_account(&app, &redirect_to, "twofactor").await;
  }

/// The OIDC lab: the app sign-in lab with the mock provider configured,
/// as `tests/oidc.rs` sets it up.
async fn oidc_lab() -> (Temp, App, Auth, CoreStore, Core, MockIssuer)
  {
  let (temp, app, auth, store, core) = lab().await;
  let mock = MockIssuer::start(MockConfig
    {
    port: 0,
    client_id: "test-client".to_string(),
    client_secret: Some("oidc-test-secret".to_string()),
    apple: None,
    }).await.expect("the mock issuer starts");
  let provider = OidcProviderConfig
    {
    name: "google".to_string(),
    issuer: mock.issuer_url(),
    client_id: "test-client".to_string(),
    client_secret: Some(ovms_auth::Secret::new("oidc-test-secret".to_string())),
    apple: None,
    };
  auth.configure_oidc("https://ovms.test", vec![provider]);
  (temp, app, auth, store, core, mock)
  }

/// The query the browser came back with, as `return_to` on the provider
/// start route.
fn app_return_to() -> String
  {
  format!("/app-sign-in?redirect={}&state={}&code_challenge={}", REDIRECT, STATE, challenge())
  }

/// Walk the OIDC ceremony at the mock provider and return the session
/// cookie the callback set.
async fn oidc_cookie_login(app: &App) -> String
  {
  let return_to = app_return_to();
  // The start route's own query must not swallow the return address, so
  // everything past the unreserved set is percent-encoded.
  let encoded: String = return_to.bytes().map(|byte| match byte
    {
    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => (byte as char).to_string(),
    _ => format!("%{byte:02X}"),
    }).collect();
  let started = send(app, Call
    {
    method: "GET",
    path: format!("/api/v2/auth/oidc/google?return_to={encoded}"),
    body: None,
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(started.status, 302, "{}", started.body);
  let authorize_url = started.location.as_deref().expect("start redirects to the provider");
  let response = client::request("GET", authorize_url, None, &[]).await.expect("the authorize call");
  assert_eq!(response.status, 302, "the mock authorize must redirect");
  let location = response.header("location").expect("the redirect carries a location").to_string();
  let mut code = String::new();
  let mut state = String::new();
  for pair in location.split_once('?').map(|(_, rest)| rest).unwrap_or("").split('&')
    {
    if let Some((key, value)) = pair.split_once('=')
      {
      if key == "code"
        {
        code = value.to_string();
        }
      if key == "state"
        {
        state = value.to_string();
        }
      }
    }
  assert!(!code.is_empty(), "the provider answered a code");
  let state_cookie = started.set_cookies.iter().find(|header| header.starts_with("ovms_oidc_state=")).expect("start sets the state cookie").clone();
  let state_value = state_cookie.split(';').next().expect("pair").strip_prefix("ovms_oidc_state=").expect("state cookie").to_string();
  let back = send_raw_cookie(app, "GET", format!("/api/v2/auth/oidc/google/callback?code={code}&state={state}"), &format!("ovms_oidc_state={state_value}")).await;
  assert_eq!(back.status, 302, "{}", back.body);
  assert_eq!(back.location.as_deref(), Some(return_to.as_str()), "the callback returns to the app sign-in page");
  cookie_of(&back)
  }

/// SPEC §33.3: an OIDC sign-in in the browser hands the app a working
/// token pair.
#[tokio::test]
async fn app_sign_in_after_oidc()
  {
  let (_temp, app, _auth, _store, _core, _mock) = oidc_lab().await;
  let cookie = oidc_cookie_login(&app).await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let redirect_to = approved.body["redirect_to"].as_str().expect("redirect_to").to_string();
  token_pair_reaches_the_account(&app, &redirect_to, "oidc-user").await;
  }

/// The soft authenticator, the fixture `tests/reauth.rs` signs with: a
/// fixed P-256 key, "none" attestation, DER ECDSA assertions.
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
  attestation.insert("authData", serde_cbor_2::Value::Bytes(auth_data));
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
  json!(
    {
    "id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "rawId": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cred_id),
    "response":
      {
      "clientDataJSON": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&client),
      "authenticatorData": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&auth_data),
      "signature": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(signature.to_der().to_bytes()),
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

/// SPEC §33.3: a passkey sign-in in the browser hands the app a working
/// token pair.
#[tokio::test]
async fn app_sign_in_after_passkey()
  {
  let (_temp, app, auth, store, _core) = lab().await;
  auth.configure_passkeys("https://ovms.test", "OVMS Test");
  register(&app, "keyholder", "app-pass-01").await;
  let user = store.get_user_by_username("keyholder").await.expect("user");
  let cred_id = b"app-sign-in-cred-1234567890!".to_vec();
  let (challenge_id, options) = auth.passkey_begin_register(&user).await.expect("options");
  let credential = registration_credential(&options_challenge(&options), &cred_id);
  auth.passkey_finish_register(&user, &challenge_id, &credential, "Simulator").await.expect("finish registration");
  let (challenge_id, options) = auth.passkey_begin_authenticate(None).await.expect("options");
  let handle = store.get_webauthn_handle(user.id).await.expect("handle read").expect("handle stored");
  let assertion = assertion_credential(&options_challenge(&options), &cred_id, &handle, 1);
  let signed = send(&app, Call
    {
    method: "POST",
    path: "/api/v2/auth/passkey/verify".to_string(),
    body: Some(json!({"challenge_id": challenge_id, "credential": assertion, "session": true})),
    token: None,
    cookie: None,
    origin: None,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let cookie = cookie_of(&signed);
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  let redirect_to = approved.body["redirect_to"].as_str().expect("redirect_to").to_string();
  token_pair_reaches_the_account(&app, &redirect_to, "keyholder").await;
  }

/// SPEC §33.3: a bad `state` or `code_challenge` is `400` `validation`
/// with a pointer; the app gets no redirect.
#[tokio::test]
async fn app_authorize_bad_input_has_a_pointer()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "pointed", "app-pass-01").await;
  let cookie = cookie_login(&app, "pointed", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  for (body, pointer) in
    [
    (json!({"redirect": REDIRECT, "state": "", "code_challenge": challenge(), "approve": true}), "/state"),
    (json!({"redirect": REDIRECT, "state": "x".repeat(513), "code_challenge": challenge(), "approve": true}), "/state"),
    (json!({"redirect": REDIRECT, "state": STATE, "code_challenge": "too-short", "approve": true}), "/code_challenge"),
    (json!({"redirect": REDIRECT, "state": STATE, "code_challenge": format!("{}+", "a".repeat(42)), "approve": true}), "/code_challenge"),
    ]
    {
    let refused = authorize(&app, &cookie, body).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.body["code"], json!("validation"));
    assert_eq!(refused.body["errors"][0]["pointer"], json!(pointer), "{}", refused.body);
    }
  }

/// SPEC §33.3: one user holds at most 10 live codes; a new one drops that
/// user's own oldest, never another user's.
#[tokio::test]
async fn app_codes_per_user_are_bounded()
  {
  let (_temp, app, _auth, _store, _core) = lab().await;
  register(&app, "hoarder", "app-pass-01").await;
  let cookie = cookie_login(&app, "hoarder", "app-pass-01").await;
  let approved = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(approved.status, 200, "{}", approved.body);
  // The normal path: a fresh code redeems.
  let first = approved.body["redirect_to"].as_str().expect("redirect_to").to_string();
  let first_code = code_of(&first);
  let ok = redeem(&app, &first_code, VERIFIER).await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  // Eleven more codes push the first of them out; the other ten stay live.
  let mut codes = Vec::new();
  for _ in 0..11
    {
    let approved = authorize(&app, &cookie, authorize_body(true)).await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    codes.push(code_of(approved.body["redirect_to"].as_str().expect("redirect_to")));
    }
  let oldest = redeem(&app, &codes[0], VERIFIER).await;
  assert_eq!(oldest.status, 400, "the user's own oldest code is gone: {}", oldest.body);
  assert_eq!(oldest.body["code"], json!("app_code_invalid"));
  let kept = redeem(&app, &codes[1], VERIFIER).await;
  assert_eq!(kept.status, 200, "the newer codes stay live: {}", kept.body);
  let last = redeem(&app, &codes[10], VERIFIER).await;
  assert_eq!(last.status, 200, "{}", last.body);
  }

/// SPEC §33.3, §8.4: a session whose user must change the password
/// cannot approve an app sign-in; the browser sends the user to the
/// password change first.
#[tokio::test]
async fn app_authorize_is_refused_while_the_password_must_change()
  {
  let (_temp, app, auth, store, core) = lab().await;
  // The normal path first: an ordinary session approves.
  let (_cookie, code) = issued(&app, "normal").await;
  let ok = redeem(&app, &code, VERIFIER).await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  let user = store.create_user(&NewUser
    {
    username: "forced".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  auth.set_password(&user, "forced-pass-01", None, 0).await.expect("password");
  // The forced flag goes on after the password, the way an admin-created
  // account or an import leaves it (a deliberate password set clears it).
  // Re-read first: the row now carries the hash the set wrote.
  let user = store.get_user(user.id).await.expect("user");
  store.update_user(user.id, &UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash.clone(),
    must_change_password: true,
    disabled: false,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: None,
    }).await.expect("flag");
  core.registry().reload().await.expect("reload");
  let cookie = cookie_login(&app, "forced", "forced-pass-01").await;
  let refused = authorize(&app, &cookie, authorize_body(true)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], json!("password_change_required"));
  }
