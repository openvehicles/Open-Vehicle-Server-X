// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s2: TOTP through the axum router, with the mail sink as the
//! mailbox for registration. Each named test asserts the normal path before
//! the refusal. The functional labs raise `totp_per_minute` so the rate limit
//! does not interfere; `limit_totp_per_minute` trips it on purpose.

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
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  };
use serde_json::{json, Value};
use totp_rs::{Builder, Secret};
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

/// The settings snapshot with the TOTP budget given.
fn snapshot(totp_per_minute: u64) -> HttpSnapshot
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
    email_verification: true,
    email_verification_required: true,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 100,
    password_reset_per_hour: 100,
    totp_per_minute,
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

/// Starts the lab with the TOTP budget given.
async fn lab_with(totp_per_minute: u64) -> (Temp, App, CoreStore, Mailer)
  {
  lab_with_limits(totp_per_minute, 20).await
  }

/// Starts the lab with the TOTP and daily-failure budgets given.
async fn lab_with_limits(totp_per_minute: u64, totp_failures_per_day: u64) -> (Temp, App, CoreStore, Mailer)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-totp-{}-{n}", std::process::id()));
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
    totp_failures_per_day,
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
    version: "5.0.20261214-test".to_string(),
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
  let app = router(Arc::new(Fixed(snapshot(totp_per_minute))), false, services);
  (Temp(dir), app, store, tests_mail)
  }

/// Starts the lab with the default settings.
async fn lab() -> (Temp, App, CoreStore, Mailer)
  {
  lab_with(100).await
  }

struct Hit
  {
  status: u16,
  body: Value,
  retry_after: Option<String>,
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
  let retry_after = response
    .headers()
    .get(http::header::RETRY_AFTER)
    .and_then(|value| value.to_str().ok())
    .map(str::to_string);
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
    retry_after,
    }
  }

/// The mail sink directory the lab's mailer writes to.
fn sink_dir(temp: &Temp) -> PathBuf
  {
  temp.0.join("mail-sink")
  }

/// The link token carried by the newest `.eml` in the sink.
/// Review S4: the outbox delivers on the worker; the flush waits for it.
async fn last_token(temp: &Temp, mail: &Mailer) -> String
  {
  mail.flush().await;
  let mut files: Vec<PathBuf> = std::fs::read_dir(sink_dir(temp))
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
  let last = files.last().expect("at least one mail");
  let text = std::fs::read_to_string(last).expect("read eml");
  let at = text.find("token=").expect("token link");
  let token: String = text[at + "token=".len()..].chars().take_while(|ch| ch.is_ascii_hexdigit()).collect();
  assert_eq!(token.len(), 64, "token is 64 hex characters");
  token
  }

/// Register, verify through the sink, and sign in; returns the access token.
async fn signup(app: &App, temp: &Temp, mail: &Mailer, username: &str, password: &str, email: &str) -> String
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": password, "email": email})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let verified = req(app, "POST", "/api/v2/auth/verify-email", Some(json!({"token": last_token(temp, mail).await})), None).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  signed.body["access_token"].as_str().expect("access_token").to_string()
  }

/// Start enrolment and confirm it with a current code; returns the secret and
/// the eight recovery codes. The secret is only ever held in this process.
async fn enrol(app: &App, token: &str) -> (String, Vec<String>)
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

/// A current TOTP code for a base32 secret, `offset_secs` from now. Fixed
/// time in; the verifier accepts it within its ±1 step window.
fn totp_code(secret_base32: &str, offset_secs: u64) -> String
  {
  let secret = Secret::try_from_base32(secret_base32).expect("secret");
  let totp = Builder::new().with_secret(secret).build().expect("totp");
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("time").as_secs();
  totp.generate(now + offset_secs).to_string()
  }

/// `me.totp.setup` answers `409` once TOTP is enabled; before that it creates
/// and replaces a pending secret.
#[tokio::test]
async fn totp_setup_conflict_when_enabled()
  {
  let (temp, app, _store, mail) = lab().await;
  let token = signup(&app, &temp, &mail, "conf", "conf-pass-01", "conf@example.test").await;
  // The normal path: setup creates a pending secret, and confirm enables it.
  let setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(setup.status, 201, "{}", setup.body);
  assert_eq!(setup.body["algorithm"], "SHA1");
  assert_eq!(setup.body["digits"], 6);
  assert_eq!(setup.body["period"], 30);
  assert!(setup.body["otpauth_uri"].as_str().unwrap_or("").starts_with("otpauth://totp/"));
  let secret = setup.body["secret"].as_str().expect("secret").to_string();
  let confirmed = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": totp_code(&secret, 0)})), Some(&token)).await;
  assert_eq!(confirmed.status, 200, "{}", confirmed.body);
  // The refusal: with TOTP enabled, a fresh setup is a conflict.
  let clash = req(&app, "POST", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(clash.status, 409, "{}", clash.body);
  assert_eq!(clash.body["code"], "conflict");
  drop(temp);
  }

/// `me.totp.disable` needs a current code. With the right code TOTP is gone;
/// with no code or a wrong code it is refused.
#[tokio::test]
async fn totp_disable_requires_code()
  {
  let (temp, app, _store, mail) = lab().await;
  let token = signup(&app, &temp, &mail, "dis", "dis-pass-01", "dis@example.test").await;
  let (secret, _codes) = enrol(&app, &token).await;
  // The normal path: the right code disables TOTP, and it is gone.
  let disabled = req(&app, "DELETE", "/api/v2/me/totp", Some(json!({"code": totp_code(&secret, 0)})), Some(&token)).await;
  assert_eq!(disabled.status, 204, "{}", disabled.body);
  let status = req(&app, "GET", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(status.status, 200, "{}", status.body);
  assert_eq!(status.body["enabled"], false);
  let login = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "dis", "password": "dis-pass-01"})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  // The refusals: re-enable, then disable with no code, then with a wrong one.
  let (secret2, _codes2) = enrol(&app, &token).await;
  let no_code = req(&app, "DELETE", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(no_code.status, 400, "{}", no_code.body);
  let wrong = req(&app, "DELETE", "/api/v2/me/totp", Some(json!({"code": totp_code(&secret2, 300)})), Some(&token)).await;
  assert_eq!(wrong.status, 401, "{}", wrong.body);
  assert_eq!(wrong.body["code"], "totp_invalid");
  drop(temp);
  }

/// `auth.login` enforces the second factor: a missing code is `totp_required`,
/// a wrong or reused one `totp_invalid`, and a recovery code works once.
#[tokio::test]
async fn login_totp_required_and_invalid()
  {
  let (temp, app, _store, mail) = lab().await;
  let token = signup(&app, &temp, &mail, "log", "log-pass-01", "log@example.test").await;
  let (secret, codes) = enrol(&app, &token).await;
  // The normal path: a code from a fresh step signs in. The enrolment code
  // itself is spent by the confirm (review S14), so the login uses the next
  // step's code — still a current code, accepted within its ±1 step window.
  let good = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01", "totp": totp_code(&secret, 30)})), None).await;
  assert_eq!(good.status, 200, "{}", good.body);
  // The refusal: no code.
  let missing = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01"})), None).await;
  assert_eq!(missing.status, 401, "{}", missing.body);
  assert_eq!(missing.body["code"], "totp_required");
  // The refusal: a wrong code (ten steps ahead, never valid).
  let wrong = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01", "totp": totp_code(&secret, 300)})), None).await;
  assert_eq!(wrong.status, 401, "{}", wrong.body);
  assert_eq!(wrong.body["code"], "totp_invalid");
  // The normal path: a recovery code signs in, once.
  let recovery = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01", "totp": codes[0]})), None).await;
  assert_eq!(recovery.status, 200, "{}", recovery.body);
  let reused = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01", "totp": codes[0]})), None).await;
  assert_eq!(reused.status, 401, "{}", reused.body);
  assert_eq!(reused.body["code"], "totp_invalid");
  // The cookie login (session: true) enforces the same second factor.
  let cookie_missing = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": "log-pass-01", "session": true})), None).await;
  assert_eq!(cookie_missing.status, 401, "{}", cookie_missing.body);
  assert_eq!(cookie_missing.body["code"], "totp_required");
  // A recovery code also signs a cookie login in, once.
  let cookie_pass = "log-pass-01";
  let cookie_recovery = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "log", "password": cookie_pass, "session": true, "totp": codes[1]})), None).await;
  assert_eq!(cookie_recovery.status, 200, "{}", cookie_recovery.body);
  drop(temp);
  }

/// Review S1: the login second factor is rate limited per account. The gate
/// counts code checks only (SPEC §14, d58aa14): the confirm spends one of
/// the six, so five wrong codes are refused as 401 by the code check and
/// the sixth is refused by the gate itself with 429.
#[tokio::test]
async fn login_totp_rate_gate()
  {
  let (temp, app, _store, mail) = lab_with(6).await;
  let pass = "gate-pass-01";
  let token = signup(&app, &temp, &mail, "gate", pass, "gate@example.test").await;
  let (secret, _codes) = enrol(&app, &token).await;
  // The normal path: five wrong codes are refused as 401, each spending one
  // place in the gate.
  for attempt in 0..5
    {
    let wrong = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "gate", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
    assert_eq!(wrong.status, 401, "attempt {attempt}: {}", wrong.body);
    assert_eq!(wrong.body["code"], "totp_invalid");
    }
  // The sixth is refused by the gate, before the code is checked.
  let sixth = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "gate", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
  assert_eq!(sixth.status, 429, "{}", sixth.body);
  assert_eq!(sixth.body["code"], "rate_limited");
  assert!(sixth.retry_after.is_some());
  drop(temp);
  }

/// `me.totp.get` is a read an API key may make; `me.totp.setup`, `confirm`,
/// and `disable` refuse API keys with `403` `forbidden`.
#[tokio::test]
async fn totp_endpoints_refuse_api_keys()
  {
  let (temp, app, _store, mail) = lab().await;
  let token = signup(&app, &temp, &mail, "key", "key-pass-01", "key@example.test").await;
  let created = req(&app, "POST", "/api/v2/me/keys", Some(json!({"name": "totp-key", "permissions": ["read"]})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let api_key = created.body["key"].as_str().expect("key").to_string();
  // The normal path: a read key may read the TOTP status.
  let status = req(&app, "GET", "/api/v2/me/totp", None, Some(&api_key)).await;
  assert_eq!(status.status, 200, "{}", status.body);
  // The refusals: the write operations refuse the key.
  let setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&api_key)).await;
  assert_eq!(setup.status, 403, "{}", setup.body);
  assert_eq!(setup.body["code"], "forbidden");
  let confirm = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": "123456"})), Some(&api_key)).await;
  assert_eq!(confirm.status, 403, "{}", confirm.body);
  let disable = req(&app, "DELETE", "/api/v2/me/totp", Some(json!({"code": "123456"})), Some(&api_key)).await;
  assert_eq!(disable.status, 403, "{}", disable.body);
  drop(temp);
  }

/// SPEC §14 (d58aa14): the TOTP limit counts code checks only. With a
/// budget of 2 the confirm that carries a code spends one and the first
/// login code spends the second; the third code check is refused with `429`
/// and `Retry-After`.
#[tokio::test]
async fn limit_totp_per_minute()
  {
  let (temp, app, _store, mail) = lab_with(2).await;
  let token = signup(&app, &temp, &mail, "lim", "lim-pass-01", "lim@example.test").await;
  // Setup carries no code and does not spend the budget.
  let setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(setup.status, 201, "{}", setup.body);
  let secret = setup.body["secret"].as_str().expect("secret").to_string();
  // The confirm carries a code: the first of the two.
  let confirmed = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": totp_code(&secret, 0)})), Some(&token)).await;
  assert_eq!(confirmed.status, 200, "{}", confirmed.body);
  // The first login code: the second of the two.
  let pass = "lim-pass-01";
  let first_code = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lim", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
  assert_eq!(first_code.status, 401, "{}", first_code.body);
  assert_eq!(first_code.body["code"], "totp_invalid");
  // The third code check is refused by the gate.
  let third = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lim", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
  assert_eq!(third.status, 429, "{}", third.body);
  assert_eq!(third.body["code"], "rate_limited");
  assert!(third.retry_after.is_some());
  drop(temp);
  }
/// SPEC §14 (device checkpoint d58aa14): only a request that carries a code
/// counts against the 5 per minute per account TOTP limit. Setup and the
/// code-less first login step guess nothing, so they do not spend the
/// budget: setup, one wrong confirm, the right confirm, the code-less login
/// step and the login with a code stay inside a budget of exactly 5.
#[tokio::test]
async fn totp_limit_counts_only_code_checks()
  {
  let (temp, app, _store, mail) = lab_with(5).await;
  let pass = "count-pass-01";
  let token = signup(&app, &temp, &mail, "count", pass, "count@example.test").await;
  // Setup carries no code: it does not spend the budget.
  let setup = req(&app, "POST", "/api/v2/me/totp", None, Some(&token)).await;
  assert_eq!(setup.status, 201, "{}", setup.body);
  let secret = setup.body["secret"].as_str().expect("secret").to_string();
  // A wrong confirm carries a code: it spends one.
  let wrong = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": totp_code(&secret, 300)})), Some(&token)).await;
  assert_eq!(wrong.status, 401, "{}", wrong.body);
  assert_eq!(wrong.body["code"], "totp_invalid");
  // The right confirm spends the second.
  let confirmed = req(&app, "POST", "/api/v2/me/totp/confirm", Some(json!({"code": totp_code(&secret, 0)})), Some(&token)).await;
  assert_eq!(confirmed.status, 200, "{}", confirmed.body);
  // The code-less first login step is only a pending state: it spends none.
  let missing = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "count", "password": pass})), None).await;
  assert_eq!(missing.status, 401, "{}", missing.body);
  assert_eq!(missing.body["code"], "totp_required");
  // The login with a code spends the third — and the budget of 5 is not hit.
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "count", "password": pass, "totp": totp_code(&secret, 30)})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  drop(temp);
  }

/// The `.eml` files in the sink, after the outbox worker has flushed.
async fn eml_texts(temp: &Temp, mail: &Mailer) -> Vec<String>
  {
  mail.flush().await;
  let mut files: Vec<PathBuf> = std::fs::read_dir(sink_dir(temp))
    .expect("sink")
    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("eml"))
    .collect();
  files.sort();
  files.iter().filter_map(|path| std::fs::read_to_string(path).ok()).collect()
  }

/// SPEC §9.2, §30 D17: after `totp_failures_per_day` wrong codes in a day
/// the account's TOTP logins lock for one hour — 429 `rate_limited` with
/// `Retry-After`, even for a correct code — and the owner gets exactly one
/// mail. The normal path comes first: a wrong code is an ordinary refusal.
#[tokio::test]
async fn totp_lock_after_daily_failures_mails_owner()
  {
  let (temp, app, _store, mail) = lab_with_limits(100, 3).await;
  let pass = "lock-pass-01";
  let token = signup(&app, &temp, &mail, "lock", pass, "lock@example.test").await;
  let (secret, codes) = enrol(&app, &token).await;
  // The normal path first: a wrong code is 401 `totp_invalid`.
  for attempt in 0..2
    {
    let wrong = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lock", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
    assert_eq!(wrong.status, 401, "attempt {attempt}: {}", wrong.body);
    assert_eq!(wrong.body["code"], "totp_invalid");
    }
  assert_eq!(eml_texts(&temp, &mail).await.len(), 1, "no owner mail before the lock");
  // The third wrong code reaches the budget: the lock begins.
  let locked = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lock", "password": pass, "totp": totp_code(&secret, 300)})), None).await;
  assert_eq!(locked.status, 429, "{}", locked.body);
  assert_eq!(locked.body["code"], "rate_limited");
  assert!(locked.retry_after.is_some(), "the lock carries Retry-After");
  // One mail, to the owner.
  let mails = eml_texts(&temp, &mail).await;
  assert_eq!(mails.len(), 2, "the registration mail and one lock mail: {mails:?}");
  assert!(mails[1].contains("lock@example.test"), "the mail goes to the owner: {}", mails[1]);
  assert!(mails[1].contains("locked for one hour"), "{}", mails[1]);
  // The rest of the hour: every login is 429, correct code included, and
  // no second mail goes out.
  let correct = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lock", "password": pass, "totp": totp_code(&secret, 30)})), None).await;
  assert_eq!(correct.status, 429, "{}", correct.body);
  let recovery = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "lock", "password": pass, "totp": codes[0]})), None).await;
  assert_eq!(recovery.status, 429, "{}", recovery.body);
  assert_eq!(eml_texts(&temp, &mail).await.len(), 2, "the owner is mailed once per lock");
  drop(temp);
  }
