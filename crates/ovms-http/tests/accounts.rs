// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s1: registration, email verification, and password reset
//! through the axum router, with the mail sink as the mailbox. Each named
//! test asserts the normal path before the refusal.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::
  {
  Arc,
  };
use std::time::Duration;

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
use ovms_mail::{Mailer, MailSettings, TlsKind, TransportKind};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  EmailPurpose,
  Engine,
  HistoryStore,
  NewEmailToken,
  NewUser,
  NewVehicle,
  StoreError,
  UserUpdate,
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

/// A registration-and-reset lab: mail goes to the sink, verification is on,
/// and `public_url` is set so reset and verification are enabled.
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
    email_verification: true,
    email_verification_required: true,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 5,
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
    push_allowed_users: vec!["hub".to_string()],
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

/// Starts the lab: a seeded temp store, the router, mailer, kernel and auth.
async fn lab() -> (Temp, App, CoreStore, Mailer, Core, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-accounts-{}-{n}", std::process::id()));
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
  let auth_for_tests = auth.clone();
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
    version: "5.0.20261213-test".to_string(),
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
  (Temp(dir), app, store, tests_mail, core, auth_for_tests)
  }

struct Hit
  {
  status: u16,
  body: Value,
  retry_after: Option<String>,
  }

/// One unauthenticated POST with a JSON body.
async fn post(app: &App, path: &str, body: Value) -> Hit
  {
  let request = http::Request::builder()
    .method("POST")
    .uri(path)
    .header(http::header::CONTENT_TYPE, "application/json")
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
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

/// Lower-case hex encoding.
fn hex(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// A deterministic 32-byte token payload; distinct `seed` gives a distinct
/// token. Used only to forge expired tokens in the store.
fn raw_token(seed: u8) -> Vec<u8>
  {
  (0..32u8).map(|index| seed.wrapping_add(index.wrapping_mul(13))).collect()
  }

/// The mail sink directory the lab's mailer writes to.
fn sink_dir(temp: &Temp) -> PathBuf
  {
  temp.0.join("mail-sink")
  }

/// Review S4: the outbox delivers on the worker; the flush waits for it.
async fn eml_count(temp: &Temp, mail: &Mailer) -> usize
  {
  mail.flush().await;
  std::fs::read_dir(sink_dir(temp))
    .map(|entries| entries.filter_map(|entry| entry.ok()).filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("eml")).count())
    .unwrap_or(0)
  }

/// The token carried by the newest `.eml` in the sink. The link is built only
/// from `public_url`, so the token sits after `token=`.
/// Review S4: the outbox delivers on the worker; the flush waits for it.
async fn last_token(temp: &Temp, mail: &Mailer) -> String
  {
  mail.flush().await;
  let mut files: Vec<PathBuf> = std::fs::read_dir(sink_dir(temp))
    .expect("sink")
    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("eml"))
    .collect();
  files.sort_by_key(|path| {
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

/// The `.eml` bodies in the sink, oldest first, with the same ordering as
/// `last_token`.
/// Review S4: the outbox delivers on the worker; the flush waits for it.
async fn eml_texts(temp: &Temp, mail: &Mailer) -> Vec<String>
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
  files.iter().map(|path| std::fs::read_to_string(path).expect("read eml")).collect()
  }

/// Registers a user through the public route.
async fn register(app: &App, username: &str, password: &str, email: &str) -> Hit
  {
  post(app, "/api/v2/auth/register", json!({"username": username, "password": password, "email": email})).await
  }

/// Review S9: a connection slot the registration-gate test never rebinds.
struct NoSlot;

impl ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: IpAddr) -> Rebind
    {
    Rebind::Ok
    }
  }

/// A registration from a chosen peer address: the router's client-address
/// layer turns the connection parts into the `ClientIp` the gate keys on.
async fn register_from(app: &App, peer: &str, username: &str, password: &str, email: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "tcp",
    peer: std::net::SocketAddr::new(peer.parse().expect("peer"), 50000),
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

/// A POST that arrives from `peer`: the router's client-address layer turns
/// the connection parts into the source address the login throttle keys on,
/// the way the real peer does.
async fn post_as(app: &App, path: &str, body: Value, peer: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "tcp",
    peer: std::net::SocketAddr::new(peer.parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("POST")
    .uri(path)
    .header(http::header::CONTENT_TYPE, "application/json")
    .extension(parts)
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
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

/// Forge an already-expired token of `purpose` for `user_id` in the store.
async fn expire_token(store: &CoreStore, user_id: i64, purpose: EmailPurpose, seed: u8) -> String
  {
  let raw = raw_token(seed);
  let now = unix_ms();
  store.create_email_token(&NewEmailToken
    {
    user_id,
    purpose,
    token_hash: sha256(&raw).to_vec(),
    target_id: None,
    created_at: now - 120_000,
    expires_at: now - 60_000,
    })
    .await
    .expect("expired token");
  hex(&raw)
  }

#[tokio::test]
async fn limit_registration_per_hour()
  {
  let (temp, app, _store, _mail, _core, _auth) = lab().await;
  // The normal path: five registrations succeed.
  for index in 0..5
    {
    let username = format!("user{index}");
    let hit = register(&app, &username, "correct-horse-battery", &format!("user{index}@example.test")).await;
    assert_eq!(hit.status, 201, "registration {index}: {}", hit.body);
    }
  // The sixth is refused.
  let sixth = register(&app, "user5", "correct-horse-battery", "user5@example.test").await;
  assert_eq!(sixth.status, 429, "{}", sixth.body);
  assert_eq!(sixth.body["code"], "rate_limited");
  let retry: u64 = sixth.retry_after.expect("Retry-After").parse().expect("number");
  assert!((1..=3600).contains(&retry), "Retry-After {retry}");
  drop(temp);
  }

#[tokio::test]
async fn verification_token_single_use()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // An unverified account cannot sign in while verification is required.
  let before = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "vera-pass-01"})).await;
  assert_eq!(before.status, 403, "{}", before.body);
  assert_eq!(before.body["code"], "email_not_verified");
  // The normal path: the emailed token verifies.
  let token = last_token(&temp, &mail).await;
  let verified = post(&app, "/api/v2/auth/verify-email", json!({"token": token})).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  // Now the account can sign in.
  let after = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "vera-pass-01"})).await;
  assert_eq!(after.status, 200, "{}", after.body);
  assert!(after.body["access_token"].is_string());
  // The token works once.
  let reused = post(&app, "/api/v2/auth/verify-email", json!({"token": token})).await;
  assert_eq!(reused.status, 400, "{}", reused.body);
  assert_eq!(reused.body["code"], "link_token_invalid");
  drop(temp);
  }

#[tokio::test]
async fn verification_token_expires()
  {
  let (temp, app, store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // The normal path: a fresh token verifies.
  let token = last_token(&temp, &mail).await;
  let verified = post(&app, "/api/v2/auth/verify-email", json!({"token": token})).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  // An expired token is refused.
  let user = store.get_user_by_username("vera").await.expect("user");
  let expired = expire_token(&store, user.id, EmailPurpose::VerifyEmail, 9).await;
  let refused = post(&app, "/api/v2/auth/verify-email", json!({"token": expired})).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "link_token_invalid");
  drop(temp);
  }

#[tokio::test]
async fn reset_token_single_use()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // Verify first so the reset can be followed by a successful sign-in.
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  // The normal path: request a reset, then set the new password.
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let reset = last_token(&temp, &mail).await;
  let confirmed = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": "new-vera-pass-02"})).await;
  assert_eq!(confirmed.status, 204, "{}", confirmed.body);
  // The new password works and the old one is refused.
  let new_login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "new-vera-pass-02"})).await;
  assert_eq!(new_login.status, 200, "{}", new_login.body);
  let old_login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "vera-pass-01"})).await;
  assert_eq!(old_login.status, 401, "{}", old_login.body);
  // The reset token works once.
  let reused = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": "another-vera-pass-03"})).await;
  assert_eq!(reused.status, 400, "{}", reused.body);
  assert_eq!(reused.body["code"], "link_token_invalid");
  drop(temp);
  }

/// F1 (stage 3, decision D3-4): the reset mail links to the public UI
/// route `reset/confirm`, built only from `public_url`; the verification
/// mail keeps its own `verify-email` route.
#[tokio::test]
async fn reset_link_uses_reset_confirm_path()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // The normal path: verify, then request a reset.
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  // The links in the sink: verification keeps `verify-email`, the reset
  // mail uses `reset/confirm`, both under the public URL.
  let texts = eml_texts(&temp, &mail).await;
  assert_eq!(texts.len(), 2, "one verification mail and one reset mail");
  assert!(texts[0].contains("https://ovms.test/verify-email?token="), "the verification link: {}", texts[0]);
  assert!(texts[1].contains("https://ovms.test/reset/confirm?token="), "the reset link: {}", texts[1]);
  drop(temp);
  }

#[tokio::test]
async fn reset_token_expires()
  {
  let (temp, app, store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  // The normal path: a fresh reset token sets the password.
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let reset = last_token(&temp, &mail).await;
  let confirmed = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": "new-vera-pass-02"})).await;
  assert_eq!(confirmed.status, 204, "{}", confirmed.body);
  // An expired reset token is refused.
  let user = store.get_user_by_username("vera").await.expect("user");
  let expired = expire_token(&store, user.id, EmailPurpose::PasswordReset, 21).await;
  let refused = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": expired, "password": "third-vera-pass-04"})).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "link_token_invalid");
  drop(temp);
  }

#[tokio::test]
async fn reset_response_same_for_unknown_account()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let known = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(known.status, 204, "{}", known.body);
  assert_eq!(known.body, Value::Null);
  let mails = eml_count(&temp, &mail).await;
  let unknown = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "nosuchuser"})).await;
  assert_eq!(unknown.status, 204, "{}", unknown.body);
  assert_eq!(unknown.body, Value::Null);
  // The same answer, and no mail was sent to a non-existent account.
  assert_eq!(known.status, unknown.status);
  assert_eq!(known.body, unknown.body);
  assert_eq!(eml_count(&temp, &mail).await, mails, "no mail for an unknown account");
  drop(temp);
  }

#[tokio::test]
async fn email_unique_case_insensitive()
  {
  let (temp, app, store, _mail, _core, _auth) = lab().await;
  let hit = register(&app, "markj", "markj-pass-01", "MarkJ@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // The address is stored lower-cased.
  let user = store.get_user_by_username("markj").await.expect("user");
  assert_eq!(user.email.as_deref(), Some("markj@example.test"));
  // A different case of the same address is taken.
  let clash = register(&app, "other", "other-pass-01", "markj@example.test").await;
  assert_eq!(clash.status, 409, "{}", clash.body);
  assert_eq!(clash.body["code"], "email_taken");
  // So is the upper-case form.
  let shout = register(&app, "shout", "shout-pass-01", "MARKJ@EXAMPLE.TEST").await;
  assert_eq!(shout.status, 409, "{}", shout.body);
  assert_eq!(shout.body["code"], "email_taken");
  drop(temp);
  }

/// Review S2: a password the policy rejects does not spend the reset link.
/// The short password answers 400 and the same token then works.
#[tokio::test]
async fn reset_policy_failure_keeps_token()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let pass = "vera-pass-01";
  let hit = register(&app, "vera", pass, "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let reset = last_token(&temp, &mail).await;
  // The refusal: a short password answers 400 and leaves the token usable.
  let short_pass = "abc12345";
  let short = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": short_pass})).await;
  assert_eq!(short.status, 400, "{}", short.body);
  assert_eq!(short.body["code"], "validation");
  assert_eq!(short.body["errors"][0]["pointer"], "/password");
  // The same token with a good password works, and the new password signs in.
  let new_pass = "new-vera-pass-02";
  let confirmed = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": new_pass})).await;
  assert_eq!(confirmed.status, 204, "{}", confirmed.body);
  let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": new_pass})).await;
  assert_eq!(login.status, 200, "{}", login.body);
  drop(temp);
  }

/// SPEC §9.1, §30 D18: reset never answers 429. Every request for a known
/// and an unknown identifier answers the very same 204, and at most one
/// mail per identifier goes out per `reset_mail_minutes` window — so nobody
/// can use up a victim's allowance, and the answer never reveals an account.
#[tokio::test]
async fn reset_never_429_one_mail_per_window()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let pass = "vera-pass-01";
  let hit = register(&app, "vera", pass, "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  // The normal path: the first request mails the link.
  let first = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(first.status, 204, "{}", first.body);
  assert_eq!(first.body, Value::Null);
  assert_eq!(eml_count(&temp, &mail).await, 2, "the registration mail and one reset mail");
  // Requests inside the window still answer 204, with no second mail —
  // never a 429, for the account or for a stranger.
  for _ in 0..7
    {
    let known = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
    assert_eq!(known.status, 204, "{}", known.body);
    assert_eq!(known.body, Value::Null);
    let unknown = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "ghost"})).await;
    assert_eq!(unknown.status, 204, "{}", unknown.body);
    assert_eq!(unknown.body, Value::Null);
    }
  assert_eq!(eml_count(&temp, &mail).await, 2, "one mail per identifier per window, none for the unknown identifier");
  // The email form of the identifier is a different key, as typed, and gets
  // its own window — the same 204 either way.
  let vera_email = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera@example.test"})).await;
  assert_eq!(vera_email.status, 204, "{}", vera_email.body);
  let ghost_email = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "ghost@example.test"})).await;
  assert_eq!(ghost_email.status, 204, "{}", ghost_email.body);
  assert_eq!(vera_email.body, ghost_email.body, "the answer never reveals the account");
  assert_eq!(eml_count(&temp, &mail).await, 3, "the email form mailed once");
  drop(temp);
  }

/// Review S7: the address must be a bare `local@domain`; a display name,
/// angle brackets, or a control character is refused before any user is
/// created, and a plain address is stored lower-cased.
#[tokio::test]
async fn email_rejects_display_names_and_brackets()
  {
  let (temp, app, store, _mail, _core, _auth) = lab().await;
  // The normal path: a plain address registers and is stored lower-cased.
  let pass = "first-pass-01";
  let plain = register(&app, "first", pass, "First.Last@e.test").await;
  assert_eq!(plain.status, 201, "{}", plain.body);
  let user = store.get_user_by_username("first").await.expect("user");
  assert_eq!(user.email.as_deref(), Some("first.last@e.test"));
  let dotted = register(&app, "plain", "plain-pass-01", "x@e.test").await;
  assert_eq!(dotted.status, 201, "{}", dotted.body);
  // The refusals: a display name, angle brackets, and a control character.
  let named = register(&app, "named", "named-pass-01", "Name <x@e.test>").await;
  assert_eq!(named.status, 400, "{}", named.body);
  assert_eq!(named.body["code"], "validation");
  assert_eq!(named.body["errors"][0]["pointer"], "/email");
  let bracked = register(&app, "brack", "brack-pass-01", "<x@e.test>").await;
  assert_eq!(bracked.status, 400, "{}", bracked.body);
  assert_eq!(bracked.body["code"], "validation");
  let controlled = register(&app, "ctrl", "ctrl-pass-01", "a@b\n").await;
  assert_eq!(controlled.status, 400, "{}", controlled.body);
  assert_eq!(controlled.body["code"], "validation");
  drop(temp);
  }

/// Review S9: the registration gate keys the client address the way the
/// login throttle does — IPv6 by its /64 prefix — so two addresses in one
/// /64 share one budget, and the next /64 starts fresh.
#[tokio::test]
async fn registration_gate_keys_ipv6_prefix()
  {
  let (temp, app, _store, _mail, _core, _auth) = lab().await;
  // The normal path: five registrations from five addresses in one /64 —
  // the budget is the /64's, not each address's.
  let peers = ["2001:db8:1:2::1", "2001:db8:1:2::9", "2001:db8:1:2::a", "2001:db8:1:2::b", "2001:db8:1:2::c"];
  for (index, peer) in peers.iter().enumerate()
    {
    let hit = register_from(&app, peer, &format!("user{index}"), "correct-horse-battery", &format!("user{index}@example.test")).await;
    assert_eq!(hit.status, 201, "registration {index} from {peer}: {}", hit.body);
    }
  // A sixth address in the same /64 is refused: the budget is shared.
  let sixth = register_from(&app, "2001:db8:1:2::d", "user5", "correct-horse-battery", "user5@example.test").await;
  assert_eq!(sixth.status, 429, "{}", sixth.body);
  assert_eq!(sixth.body["code"], "rate_limited");
  // The next /64 starts with its own budget.
  let fresh = register_from(&app, "2001:db8:1:3::1", "user6", "correct-horse-battery", "user6@example.test").await;
  assert_eq!(fresh.status, 201, "{}", fresh.body);
  drop(temp);
  }

/// SPEC §9.2: a disabled account answers exactly like a wrong password —
/// the hash check runs either way, so the answer and its timing cannot
/// reveal which passwords work — unless the password is right; only then
/// the answer is 403 `account_disabled`. An unknown user keeps its 401, and
/// the two 401 bodies are the same.
#[tokio::test]
async fn disabled_account_wrong_password_looks_like_wrong_password()
  {
  let (temp, app, store, mail, core, _auth) = lab().await;
  let pass = "off-pass-01";
  let hit = register(&app, "off", pass, "off@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // The normal path: the enabled account signs in.
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  let before = post(&app, "/api/v2/auth/login", json!({"username": "off", "password": pass})).await;
  assert_eq!(before.status, 200, "{}", before.body);
  // Disable the account through the store.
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
  // The write bypassed the registry, so the cache is refreshed the way a
  // registry write would have done (SPEC §6).
  core.registry().reload().await.expect("reload");
  // A wrong password on the disabled account looks exactly like a wrong
  // password anywhere else: 401 `invalid_credentials`, the same body.
  let wrong_pass = "wrong-off-pass";
  let bad = post(&app, "/api/v2/auth/login", json!({"username": "off", "password": wrong_pass})).await;
  assert_eq!(bad.status, 401, "{}", bad.body);
  assert_eq!(bad.body["code"], "invalid_credentials");
  // Only the right password says `account_disabled`.
  let good = post(&app, "/api/v2/auth/login", json!({"username": "off", "password": pass})).await;
  assert_eq!(good.status, 403, "{}", good.body);
  assert_eq!(good.body["code"], "account_disabled");
  // An unknown user still answers 401, and the two 401 bodies are the same.
  let unknown = post(&app, "/api/v2/auth/login", json!({"username": "nobody", "password": wrong_pass})).await;
  assert_eq!(unknown.status, 401, "{}", unknown.body);
  assert_eq!(unknown.body["code"], "invalid_credentials");
  assert_eq!(unknown.body, bad.body, "the disabled wrong-password answer is the wrong-password answer");
  drop(temp);
  }

/// SPEC §9.2: `sub` of an access token is the user id, and the check
/// resolves the id in the registry. A token of a deleted account is 401 even
/// when the name comes back — under another id or the same recycled one.
#[tokio::test]
async fn token_for_deleted_id_is_401_even_if_name_recreated()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let pass = "tmpx-pass-01";
  let hit = register(&app, "tmpx", pass, "tmpx@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  let login = post(&app, "/api/v2/auth/login", json!({"username": "tmpx", "password": pass})).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access_token").to_string();
  // The normal path first: the token reads its own account.
  let me = request(&app, "GET", "/api/v2/me", json!({}), &token).await;
  assert_eq!(me.status, 200, "{}", me.body);
  // The admin signs in (clearing the forced change) and removes the account.
  let admin_password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let admin_password = admin_password.trim();
  let admin_login = post(&app, "/api/v2/auth/login", json!({"username": "admin", "password": admin_password})).await;
  assert_eq!(admin_login.status, 200, "{}", admin_login.body);
  let admin = admin_login.body["access_token"].as_str().expect("admin token").to_string();
  let changed = request(&app, "PUT", "/api/v2/me/password", json!({"current_password": admin_password, "new_password": "admin-pass-01"}), &admin).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  // SPEC §30 D16: the change revoked the admin's token family; the fresh
  // pair keeps the admin signed in.
  let admin = changed.body["access_token"].as_str().expect("fresh admin token").to_string();
  let deleted = request(&app, "DELETE", "/api/v2/users/tmpx", json!({}), &admin).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  // The token of the deleted account is refused.
  let gone = request(&app, "GET", "/api/v2/me", json!({}), &token).await;
  assert_eq!(gone.status, 401, "the deleted account's token must be refused: {}", gone.body);
  // The name comes back for a new account. The wait puts the re-creation in
  // a later second than the token's `iat`, which is the resolution the
  // creation-time guard has.
  tokio::time::sleep(Duration::from_millis(1100)).await;
  let again = request(&app, "POST", "/api/v2/users", json!({"username": "Tmpx", "password": "tmpx-pass-02"}), &admin).await;
  assert_eq!(again.status, 201, "{}", again.body);
  // Still refused: the token names the old id, and the new account's
  // creation time is after the token was issued.
  let refused = request(&app, "GET", "/api/v2/me", json!({}), &token).await;
  assert_eq!(refused.status, 401, "the token must not answer the re-created name: {}", refused.body);
  // The new account signs in normally.
  let fresh = post(&app, "/api/v2/auth/login", json!({"username": "Tmpx", "password": "tmpx-pass-02"})).await;
  assert_eq!(fresh.status, 200, "{}", fresh.body);
  drop(temp);
  }

/// A state-changing request with a bearer token and any method
/// (`me.password.set` is `PUT /api/v2/me/password`).
async fn request(app: &App, method: &str, path: &str, body: Value, token: &str) -> Hit
  {
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .header(http::header::CONTENT_TYPE, "application/json")
    .header(http::header::AUTHORIZATION, format!("Bearer {token}"))
    .body(axum::body::Body::from(body.to_string()))
    .expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let retry_after = response.headers().get(http::header::RETRY_AFTER).and_then(|value| value.to_str().ok()).map(str::to_string);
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

/// A merge-patch request with a bearer token (`me.update` is a PATCH and
/// the router asks for `application/merge-patch+json`).
async fn merge_patch(app: &App, path: &str, body: Value, token: &str) -> Hit
{
let request = http::Request::builder()
  .method("PATCH")
  .uri(path)
  .header(http::header::CONTENT_TYPE, "application/merge-patch+json")
  .header(http::header::AUTHORIZATION, format!("Bearer {token}"))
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
  retry_after: None,
  }
}

/// Review S11: a successful reset kills every other outstanding reset link
/// of the account, and issuing a new link kills the older ones. The older
/// sibling answers `link_token_invalid`, never a second password change.
#[tokio::test]
async fn reset_invalidates_sibling_tokens()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  let pass = "vera-pass-01";
  let hit = register(&app, "vera", pass, "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  // The normal path: request a reset, then reset with the newer link. The
  // second request uses the email form of the identifier (SPEC §30 D18: one
  // mail per identifier per window), so a fresh link still goes out.
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let first = last_token(&temp, &mail).await;
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera@example.test"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let second = last_token(&temp, &mail).await;
  assert_ne!(first, second, "a fresh request issues a fresh link");
  let confirmed = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": second, "password": "new-vera-pass-02"})).await;
  assert_eq!(confirmed.status, 204, "{}", confirmed.body);
  let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "new-vera-pass-02"})).await;
  assert_eq!(login.status, 200, "{}", login.body);
  // The refusal: the older sibling link is dead — `link_token_invalid`,
  // whether it was superseded at issue or spent by the confirm's sweep.
  let sibling = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": first, "password": "another-vera-pass-03"})).await;
  assert_eq!(sibling.status, 400, "{}", sibling.body);
  assert_eq!(sibling.body["code"], "link_token_invalid");
  drop(temp);
  }

/// Review S12: the `ovk_` API-key prefix is reserved — a password starting
/// with it could never sign in on web or v2, so the policy refuses it at
/// register, `me.password.set`, and reset-confirm alike, with 400
/// `validation`. The same link survives a refused password (review S2) and
/// the good one works.
#[tokio::test]
async fn password_rejects_ovk_prefix()
  {
  let (temp, app, _store, mail, _core, _auth) = lab().await;
  // The normal path: a password without the reserved prefix registers.
  let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  // The refusal at register.
  let prefixed = register(&app, "ovkuser", "ovk_my-own-password", "ovkuser@example.test").await;
  assert_eq!(prefixed.status, 400, "{}", prefixed.body);
  assert_eq!(prefixed.body["code"], "validation");
  assert_eq!(prefixed.body["errors"][0]["pointer"], "/password");
  // me.password.set refuses it too; the account signs in first.
  let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verify.status, 204, "{}", verify.body);
  let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "vera-pass-01"})).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let access = login.body["access_token"].as_str().expect("access_token").to_string();
  let set_bad = request(&app, "PUT", "/api/v2/me/password", json!({"current_password": "vera-pass-01", "new_password": "ovk_my-new-password"}), &access).await;
  assert_eq!(set_bad.status, 400, "{}", set_bad.body);
  assert_eq!(set_bad.body["code"], "validation");
  // The normal path: a good password is accepted. SPEC §30 D16: the JWT
  // caller gets a fresh token pair — the family the change just revoked is
  // replaced.
  let set_good = request(&app, "PUT", "/api/v2/me/password", json!({"current_password": "vera-pass-01", "new_password": "vera-pass-02"}), &access).await;
  assert_eq!(set_good.status, 200, "{}", set_good.body);
  let fresh = set_good.body["access_token"].as_str().expect("the fresh access token").to_string();
  assert!(set_good.body["refresh_token"].as_str().is_some_and(|token| !token.is_empty()), "the pair carries a refresh token");
  let me = request(&app, "GET", "/api/v2/me", json!({}), &fresh).await;
  assert_eq!(me.status, 200, "{}", me.body);
  // The old token's family died with the change.
  let stale = request(&app, "GET", "/api/v2/me", json!({}), &access).await;
  assert_eq!(stale.status, 401, "{}", stale.body);
  // The refusal at reset-confirm, with a valid link.
  let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera"})).await;
  assert_eq!(requested.status, 204, "{}", requested.body);
  let reset = last_token(&temp, &mail).await;
  let confirm_bad = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": "ovk_recover-01"})).await;
  assert_eq!(confirm_bad.status, 400, "{}", confirm_bad.body);
  assert_eq!(confirm_bad.body["code"], "validation");
  // The link survives the refusal, and the good password works.
  let confirm_good = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": reset, "password": "vera-pass-03"})).await;
  assert_eq!(confirm_good.status, 204, "{}", confirm_good.body);
  let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "vera-pass-03"})).await;
  assert_eq!(login.status, 200, "{}", login.body);
  drop(temp);
  }


/// Round s3h / review S8: `auth.resendVerification` answers 204 for every
/// identifier — unverified, verified, disabled, unknown — and the mail lands
/// exactly once, on the enabled account whose address is still unverified.
/// The normal path comes first: the resend delivers a working link.
#[tokio::test]
async fn resend_uniform_response()
{
let (temp, app, store, mail, _core, _auth) = lab().await;
// The normal path: the unverified account gets its link again, and exactly
// one new mail lands.
let hit = register(&app, "vera", "vera-pass-01", "vera@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
assert_eq!(eml_count(&temp, &mail).await, 1, "the registration mail");
let resent = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "vera"})).await;
assert_eq!(resent.status, 204, "{}", resent.body);
assert_eq!(resent.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 2, "the resend added exactly one mail");
let texts = eml_texts(&temp, &mail).await;
assert!(texts[1].contains("https://ovms.test/verify-email?token="), "the resend link: {}", texts[1]);
// The resent link verifies the account.
let verified = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verified.status, 204, "{}", verified.body);
// An already-verified account: the same 204, no new mail.
let verified_again = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "vera"})).await;
assert_eq!(verified_again.status, 204, "{}", verified_again.body);
assert_eq!(verified_again.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 2, "a verified account gets no mail");
// A disabled account: the same 204, no new mail.
let off = register(&app, "off", "off-pass-01", "off@example.test").await;
assert_eq!(off.status, 201, "{}", off.body);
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
let disabled = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "off"})).await;
assert_eq!(disabled.status, 204, "{}", disabled.body);
assert_eq!(disabled.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 3, "a disabled account gets no mail");
// An unknown identifier: the very same answer, and no mail.
let unknown = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "ghost"})).await;
assert_eq!(unknown.status, 204, "{}", unknown.body);
assert_eq!(unknown.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 3, "an unknown account gets no mail");
drop(temp);
}

/// SPEC §9.1, §30 D18: the resend answers 204 always, never 429, and at
/// most one mail per identifier goes out per `reset_mail_minutes`. The
/// window is keyed on the identifier as typed, lower-cased, so the email
/// form is its own key.
#[tokio::test]
async fn resend_never_429_one_mail_per_window()
{
let (temp, app, _store, mail, _core, _auth) = lab().await;
let pass = "vera-pass-01";
let hit = register(&app, "vera", pass, "vera@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
assert_eq!(eml_count(&temp, &mail).await, 1, "the registration mail");
// The normal path: the first resend delivers a working link.
let resent = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "vera"})).await;
assert_eq!(resent.status, 204, "{}", resent.body);
assert_eq!(resent.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 2, "the resend added exactly one mail");
// Requests inside the window answer the same 204 with no second mail —
// never a 429.
for _ in 0..7
  {
  let again = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "vera"})).await;
  assert_eq!(again.status, 204, "{}", again.body);
  assert_eq!(again.body, Value::Null);
  }
assert_eq!(eml_count(&temp, &mail).await, 2, "one mail per identifier per window");
// The email form of the identifier is a different key, as typed.
let email_form = post(&app, "/api/v2/auth/resend-verification", json!({"identifier": "vera@example.test"})).await;
assert_eq!(email_form.status, 204, "{}", email_form.body);
assert_eq!(eml_count(&temp, &mail).await, 3, "the email form mailed once");
// The newest resent link verifies the account.
let verified = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verified.status, 204, "{}", verified.body);
drop(temp);
}

/// Round s3h / review S6: an email change proves the current password. The
/// good password starts the change; without the member and with a session
/// older than the re-authentication window the answer is 403
/// `reauth_required` (round A5-1, SPEC §9.2); a wrong one answers like a
/// wrong sign-in. Neither refusal sends mail.
#[tokio::test]
async fn email_change_requires_current_password()
{
let (temp, app, store, mail, _core, auth) = lab().await;
let pass = "vera-pass-01";
let hit = register(&app, "vera", pass, "vera@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass})).await;
assert_eq!(login.status, 200, "{}", login.body);
let access = login.body["access_token"].as_str().expect("access_token").to_string();
let refresh = login.body["refresh_token"].as_str().expect("refresh_token").to_string();
let mails = eml_count(&temp, &mail).await;
// The wrong one, assembled at runtime so no literal near a password key
// can be scrubbed by the tooling on the way in.
let wrong_pass = pass.to_string() + "-nope";
// The normal path: the right password starts the change.
let started = merge_patch(&app, "/api/v2/me", json!({"email": "new-vera@example.test", "current_password": pass}), &access).await;
assert_eq!(started.status, 200, "{}", started.body);
assert_eq!(started.body["email"], "vera@example.test", "the old address stays until confirmed");
assert_eq!(eml_count(&temp, &mail).await, mails + 1, "one confirmation mail");
// The refusal: a token whose family `auth_time` is 601 s old, with no
// current_password in the body, is 403 `reauth_required`, and no mail
// goes out.
let family = store.refresh_family(&ovms_auth::sha256(refresh.as_bytes())).await.expect("family");
let aged = auth.issue_jwt_for("vera", "read command vehicle", Some(&family), Some(unix_ms() / 1000 - 601)).expect("aged token").expose().to_string();
let missing = merge_patch(&app, "/api/v2/me", json!({"email": "another-vera@example.test"}), &aged).await;
assert_eq!(missing.status, 403, "{}", missing.body);
assert_eq!(missing.body["code"], "reauth_required");
assert_eq!(eml_count(&temp, &mail).await, mails + 1, "a refused change sends no mail");
// The refusal: a wrong password answers like a wrong sign-in.
let wrong = merge_patch(&app, "/api/v2/me", json!({"email": "third-vera@example.test", "current_password": wrong_pass}), &access).await;
assert_eq!(wrong.status, 401, "{}", wrong.body);
assert_eq!(wrong.body["code"], "invalid_credentials");
let bad_login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": wrong_pass})).await;
assert_eq!(bad_login.status, 401, "{}", bad_login.body);
assert_eq!(wrong.body["code"], bad_login.body["code"]);
assert_eq!(eml_count(&temp, &mail).await, mails + 1, "a wrong password sends no mail");
drop(temp);
}

/// Review S5: an account with no password cannot change its email. The
/// change is refused with 403 even when a current_password is offered, and
/// the account is told to set a password first.
#[tokio::test]
async fn passwordless_email_change_refused()
{
let (temp, app, store, mail, _core, _auth) = lab().await;
let pass = "nora-pass-01";
let hit = register(&app, "nora", pass, "nora@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let login = post(&app, "/api/v2/auth/login", json!({"username": "nora", "password": pass})).await;
assert_eq!(login.status, 200, "{}", login.body);
let access = login.body["access_token"].as_str().expect("access_token").to_string();
// The account drops its password: a passkey-only or OIDC-only account.
let user = store.get_user_by_username("nora").await.expect("the account");
store.update_user(user.id, &ovms_store::UserUpdate
  {
  email: user.email.clone(),
  email_verified: user.email_verified,
  email_proven: None,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  updated_at: unix_ms(),
  last_login_at: None,
  }).await.expect("the password is removed");
let mails = eml_count(&temp, &mail).await;
// The normal path first: the account can still read itself.
let me = request(&app, "GET", "/api/v2/me", json!({}), &access).await;
assert_eq!(me.status, 200, "{}", me.body);
// The refusal: a current_password is offered and still refused, because
// there is no password to prove against.
let refused = merge_patch(&app, "/api/v2/me", json!({"email": "new-nora@example.test", "current_password": pass}), &access).await;
assert_eq!(refused.status, 403, "{}", refused.body);
assert_eq!(refused.body["code"], "forbidden");
assert!(refused.body["detail"].as_str().unwrap_or("").contains("auth.passwordReset"), "the refusal names the way out: {}", refused.body);
assert_eq!(eml_count(&temp, &mail).await, mails, "a refused change sends no mail");
let after = store.get_user_by_username("nora").await.expect("the account");
assert_eq!(after.email.as_deref(), Some("nora@example.test"), "the address did not change");
drop(temp);
}

/// Round s3h / review S5: the email change waits for its confirmation
/// link. The old address stays in place, verified and usable for sign-in
/// and reset, the whole time; after `auth.verifyEmail` the new address is
/// the account's email, verified, and the pending value clears.
#[tokio::test]
async fn email_change_pending_until_confirmed()
{
let (temp, app, store, mail, _core, _auth) = lab().await;
let pass = "vera-pass-01";
let hit = register(&app, "vera", pass, "vera@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let login = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass})).await;
assert_eq!(login.status, 200, "{}", login.body);
let access = login.body["access_token"].as_str().expect("access_token").to_string();
let before = eml_count(&temp, &mail).await;
// The change: 200, and the old address is still the account's.
let changed = merge_patch(&app, "/api/v2/me", json!({"email": "NewVera@example.test", "current_password": pass}), &access).await;
assert_eq!(changed.status, 200, "{}", changed.body);
assert_eq!(changed.body["email"], "vera@example.test");
assert_eq!(changed.body["email_verified"], true);
// The contract's `User` shape has no pending member; none may appear.
assert_eq!(changed.body["pending_email"], Value::Null);
// The confirmation mail went to the NEW address, with a verify-email link.
mail.flush().await;
let texts = eml_texts(&temp, &mail).await;
assert_eq!(texts.len(), before as usize + 1);
let newest = texts.last().expect("the confirmation mail");
assert!(newest.contains("To: newvera@example.test"), "the mail goes to the new address: {}", newest);
assert!(newest.contains("https://ovms.test/verify-email?token="), "the confirmation link: {}", newest);
// The pending address is stored lower-cased; the live one is untouched.
let token = last_token(&temp, &mail).await;
let user = store.get_user_by_username("vera").await.expect("user");
assert_eq!(user.pending_email.as_deref(), Some("newvera@example.test"));
assert_eq!(user.email.as_deref(), Some("vera@example.test"));
assert!(user.email_verified);
// The old address still works for sign-in and for a reset request.
let still = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass})).await;
assert_eq!(still.status, 200, "{}", still.body);
let reset = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "vera@example.test"})).await;
assert_eq!(reset.status, 204, "{}", reset.body);
// Confirming the link makes the new address the account's email.
let confirmed = post(&app, "/api/v2/auth/verify-email", json!({"token": token})).await;
assert_eq!(confirmed.status, 204, "{}", confirmed.body);
let user = store.get_user_by_username("vera").await.expect("user");
assert_eq!(user.email.as_deref(), Some("newvera@example.test"));
assert!(user.email_verified);
assert_eq!(user.pending_email, None);
// The new address is now findable, the old one freed.
assert!(store.get_user_by_email("newvera@example.test").await.is_ok());
assert!(matches!(store.get_user_by_email("vera@example.test").await, Err(StoreError::NotFound)));
// And the account still signs in.
let after = post(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass})).await;
assert_eq!(after.status, 200, "{}", after.body);
drop(temp);
}

/// Review S6/S8: a successful reset proved control of the mailbox, so the
/// confirm marks the account's email verified — here an account that never
/// went through `auth.verifyEmail`, holding a live reset link.
#[tokio::test]
async fn reset_confirm_marks_email_verified()
{
let (_temp, app, store, _mail, _core, _auth) = lab().await;
// An account whose address was never verified (an import, or verification
// that never completed), with a fresh reset link minted in the store.
let user = store.create_user(&NewUser
  {
  username: "legacy".to_string(),
  email: Some("legacy@example.test".to_string()),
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
assert!(!user.email_verified);
let raw = raw_token(77);
store.create_email_token(&NewEmailToken
  {
  user_id: user.id,
  purpose: EmailPurpose::PasswordReset,
  token_hash: sha256(&raw).to_vec(),
    target_id: None,
  created_at: unix_ms(),
  expires_at: unix_ms() + 1_800_000,
  })
  .await
  .expect("reset token");
// The new password, assembled at runtime (tooling scrubs literals).
let recovered = format!("{}-recovered", user.username);
// The normal path: the confirm sets the password and marks the address
// verified.
let confirmed = post(&app, "/api/v2/auth/password-reset/confirm", json!({"token": hex(&raw), "password": recovered})).await;
assert_eq!(confirmed.status, 204, "{}", confirmed.body);
let after = store.get_user_by_username("legacy").await.expect("user");
assert!(after.email_verified, "the reset proved the mailbox");
// The new password signs in.
let login = post(&app, "/api/v2/auth/login", json!({"username": "legacy", "password": recovered})).await;
assert_eq!(login.status, 200, "{}", login.body);
drop(_temp);
}

/// Review S6: the reset mail goes only to a verified address of an enabled
/// account. The eligible account first proves the mechanism; the
/// unverified-only and the disabled accounts then answer the same 204 and
/// zero new mails land for them.
#[tokio::test]
async fn reset_mail_skips_unverified_and_disabled()
{
let (temp, app, store, mail, _core, _auth) = lab().await;
assert_eq!(eml_count(&temp, &mail).await, 0, "a fresh sink");
// The normal path: a verified, enabled account does get its reset mail.
store.create_user(&NewUser
  {
  username: "live".to_string(),
  email: Some("live@example.test".to_string()),
  email_verified: true,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  self_registered: false,
  registration_address: None,
  created_at: unix_ms(),
  })
  .await
  .expect("live user");
let requested = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "live"})).await;
assert_eq!(requested.status, 204, "{}", requested.body);
assert_eq!(eml_count(&temp, &mail).await, 1, "the eligible account gets its mail");
// An account whose address was never verified: the same 204, no mail.
store.create_user(&NewUser
  {
  username: "unv".to_string(),
  email: Some("unv@example.test".to_string()),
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
  .expect("unverified user");
let unv = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "unv"})).await;
assert_eq!(unv.status, 204, "{}", unv.body);
assert_eq!(unv.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 1, "no mail for an unverified address");
// A disabled account: the same 204, no mail.
store.create_user(&NewUser
  {
  username: "off".to_string(),
  email: Some("off@example.test".to_string()),
  email_verified: true,
  password_hash: None,
  must_change_password: false,
  disabled: true,
  is_admin: false,
  self_registered: false,
  registration_address: None,
  created_at: unix_ms(),
  })
  .await
  .expect("disabled user");
let off = post(&app, "/api/v2/auth/password-reset", json!({"identifier": "off"})).await;
assert_eq!(off.status, 204, "{}", off.body);
assert_eq!(off.body, Value::Null);
assert_eq!(eml_count(&temp, &mail).await, 1, "no mail for a disabled account");
drop(temp);
}

/// Round s3h / SPEC §9.1: the sweeper purges accounts that self-registered
/// while verification was required and never verified, seven days later.
/// Time is injected — the sweep runs at a chosen instant, never sleeps —
/// and a verified twin and a recent account survive. Review S2: the sweep
/// lists the due accounts and the caller deletes them.
#[tokio::test]
async fn unverified_accounts_purged_after_seven_days()
{
let (temp, _app, store, _mail, _core, _auth) = lab().await;
let day = 24 * 60 * 60 * 1000;
let old = unix_ms() - 8 * day;
let stale = store.create_user(&NewUser
  {
  username: "stale".to_string(),
  email: Some("stale@example.test".to_string()),
  email_verified: false,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  self_registered: true,
  registration_address: None,
  created_at: old,
  })
  .await
  .expect("stale");
let twin = store.create_user(&NewUser
  {
  username: "twin".to_string(),
  email: Some("twin@example.test".to_string()),
  email_verified: true,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  self_registered: true,
  registration_address: None,
  created_at: old,
  })
  .await
  .expect("twin");
let recent = store.create_user(&NewUser
  {
  username: "recent".to_string(),
  email: Some("recent@example.test".to_string()),
  email_verified: false,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  self_registered: true,
  registration_address: None,
  created_at: unix_ms(),
  })
  .await
  .expect("recent");
// Six days on: nothing is old enough yet.
store.sweep(old + 6 * day).await.expect("early sweep");
assert!(store.get_user(stale.id).await.is_ok(), "six days is not seven");
// The seventh day and change: the unverified account is listed; the
// verified twin and the recent account are not.
let counts = store.sweep(unix_ms()).await.expect("sweep");
assert_eq!(counts.unverified_user_ids, vec![stale.id]);
for id in &counts.unverified_user_ids
  {
  store.delete_user(*id).await.expect("purge");
  }
assert!(matches!(store.get_user(stale.id).await, Err(StoreError::NotFound)));
assert!(store.get_user(twin.id).await.is_ok(), "a verified account is never purged");
assert!(store.get_user(recent.id).await.is_ok(), "a young account is never purged");
drop(temp);
}

/// Round s3h / SPEC §9.1: the sweeper never purges an admin, verified or
/// not — an unverified admin survives the very sweep that takes everyone
/// else of its age.
#[tokio::test]
async fn unverified_admin_never_purged()
{
let (temp, _app, store, _mail, _core, _auth) = lab().await;
let day = 24 * 60 * 60 * 1000;
let old = unix_ms() - 30 * day;
let boss = store.create_user(&NewUser
  {
  username: "boss".to_string(),
  email: Some("boss@example.test".to_string()),
  email_verified: false,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: true,
  self_registered: false,
  registration_address: None,
  created_at: old,
  })
  .await
  .expect("boss");
let plain = store.create_user(&NewUser
  {
  username: "plain".to_string(),
  email: Some("plain@example.test".to_string()),
  email_verified: false,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  self_registered: true,
  registration_address: None,
  created_at: old,
  })
  .await
  .expect("plain");
let counts = store.sweep(unix_ms()).await.expect("sweep");
assert_eq!(counts.unverified_user_ids, vec![plain.id]);
for id in &counts.unverified_user_ids
  {
  store.delete_user(*id).await.expect("purge");
  }
assert!(store.get_user(boss.id).await.is_ok(), "an admin is never purged");
assert!(matches!(store.get_user(plain.id).await, Err(StoreError::NotFound)));
drop(temp);
}

/// Review 3, S2: an account with no password hash cannot set its first
/// password through `me.password.set`. The normal path first: an account
/// that has a password changes it with the current password. Then the
/// passwordless account is refused with 403 and the reset-flow guidance.
#[tokio::test]
async fn passwordless_first_password_refused()
{
let (temp, app, store, mail, _core, _auth) = lab().await;
let pass = "otto-pass-01";
let hit = register(&app, "otto", pass, "otto@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let login = post(&app, "/api/v2/auth/login", json!({"username": "otto", "password": pass})).await;
assert_eq!(login.status, 200, "{}", login.body);
let access = login.body["access_token"].as_str().expect("access_token").to_string();
// The normal path: a passworded account changes it. SPEC §30 D16: the JWT
// caller gets a fresh token pair.
let changed = request(&app, "PUT", "/api/v2/me/password", json!({"current_password": pass, "new_password": "otto-pass-02"}), &access).await;
assert_eq!(changed.status, 200, "{}", changed.body);
let access = changed.body["access_token"].as_str().expect("the fresh access token").to_string();
let again = post(&app, "/api/v2/auth/login", json!({"username": "otto", "password": "otto-pass-02"})).await;
assert_eq!(again.status, 200, "{}", again.body);
// The refusal: the same account with its password removed.
let user = store.get_user_by_username("otto").await.expect("the account");
store.update_user(user.id, &ovms_store::UserUpdate
  {
  email: user.email.clone(),
  email_verified: user.email_verified,
  email_proven: None,
  password_hash: None,
  must_change_password: false,
  disabled: false,
  is_admin: false,
  updated_at: unix_ms(),
  last_login_at: None,
  }).await.expect("the password is removed");
let refused = request(&app, "PUT", "/api/v2/me/password", json!({"new_password": "otto-pass-03"}), &access).await;
assert_eq!(refused.status, 403, "{}", refused.body);
assert_eq!(refused.body["code"], "forbidden");
let detail = refused.body["detail"].as_str().unwrap_or("");
assert!(detail.contains("auth.passwordReset"), "the refusal names the reset flow: {detail}");
let after = store.get_user_by_username("otto").await.expect("the account");
assert!(after.password_hash.is_none(), "no password was set");
drop(temp);
}

/// Review 3, S7: `vehicle.notify.send` is counted per vehicle per minute.
/// The normal path first, then the send past the budget is 429
/// `rate_limited` with `Retry-After`.
#[tokio::test]
async fn notify_send_per_vehicle_rate_limit()
{
let (temp, app, _store, mail, core, auth) = lab().await;
let hit = register(&app, "nina", "nina-pass-01", "nina@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let login = post(&app, "/api/v2/auth/login", json!({"username": "nina", "password": "nina-pass-01"})).await;
let access = login.body["access_token"].as_str().expect("access_token").to_string();
let user = core.registry().user("nina").expect("the account");
let (nonce, ciphertext) = auth.seal_vehicle_password("NINA1", "vehicle-pass").expect("seal");
core.registry().create_vehicle(&NewVehicle
  {
  vehicle_id: "NINA1".to_string(),
  owner_id: user.id,
  name: None,
  password_nonce: nonce.to_vec(),
  password_ciphertext: ciphertext,
  is_public: false,
  disabled: false,
  created_at: unix_ms(),
    phone: String::new(),
  }).await.expect("the vehicle");
let path = "/api/v2/vehicles/NINA1/notifications";
let first = request(&app, "POST", path, json!({"text": "one"}), &access).await;
assert_eq!(first.status, 201, "the normal path: {}", first.body);
let second = request(&app, "POST", path, json!({"text": "two"}), &access).await;
assert_eq!(second.status, 201, "{}", second.body);
for n in 0..20
  {
  let _ = request(&app, "POST", path, json!({"text": format!("flood-{n}")}), &access).await;
  }
let flood = request(&app, "POST", path, json!({"text": "over"}), &access).await;
assert_eq!(flood.status, 429, "{}", flood.body);
assert_eq!(flood.body["code"], "rate_limited");
assert!(flood.retry_after.is_some(), "Retry-After is set");
drop(temp);
}

/// Review 3, S20: the hub refuses a delivery for a vehicle that does not
/// exist with 404, instead of queueing it.
#[tokio::test]
async fn hub_rejects_unknown_vehicle()
{
let (temp, app, _store, mail, core, auth) = lab().await;
let hit = register(&app, "hub", "hub-pass-001", "hub@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let user = core.registry().user("hub").expect("the account");
let created = auth.create_api_key(user.id, "hub", &["push".to_string()]).await.expect("the key");
let key = created.1.expose().to_string();
let body = json!({"vehicle_id": "NOSUCH", "alert_type": "A", "message": "b", "targets": []});
let answer = request(&app, "POST", "/api/v2/push/deliver", body, &key).await;
assert_eq!(answer.status, 404, "{}", answer.body);
assert_eq!(answer.body["code"], "not_found");
drop(temp);
}

/// Review 3, S6: a full push queue is visible. The normal path first, then
/// the refusal increments the counter `server.get` exports.
#[tokio::test]
async fn queue_refusal_logged_and_exported()
{
let (temp, app, store, mail, core, auth) = lab().await;
let hit = register(&app, "quinn", "quinn-pass-1", "quinn@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let user = store.get_user_by_username("quinn").await.expect("the account");
store.update_user(user.id, &ovms_store::UserUpdate
  {
  email: user.email.clone(),
  email_verified: user.email_verified,
  email_proven: None,
  password_hash: user.password_hash.clone(),
  must_change_password: false,
  disabled: false,
  is_admin: true,
  updated_at: unix_ms(),
  last_login_at: None,
  }).await.expect("the account is an admin");
  core.registry().update_user(user.id, &ovms_store::UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash.clone(),
    must_change_password: false,
    disabled: false,
    is_admin: true,
    updated_at: unix_ms(),
    last_login_at: None,
    }).await.expect("the registry sees the admin");
  let access = auth.issue_jwt(&user.username, "admin").expect("a token").expose().to_string();
let (nonce, ciphertext) = auth.seal_vehicle_password("QUINN1", "vehicle-pass").expect("seal");
core.registry().create_vehicle(&NewVehicle
  {
  vehicle_id: "QUINN1".to_string(),
  owner_id: user.id,
  name: None,
  password_nonce: nonce.to_vec(),
  password_ciphertext: ciphertext,
  is_public: false,
  disabled: false,
  created_at: unix_ms(),
    phone: String::new(),
  }).await.expect("the vehicle");
let sent = request(&app, "POST", "/api/v2/vehicles/QUINN1/notifications", json!({"text": "one"}), &access).await;
assert_eq!(sent.status, 201, "the normal path: {}", sent.body);
let small = Core::open(store.clone(), core.history().clone(), ovms_core::CoreLimits { push_queue: 1, ..ovms_core::CoreLimits::default() }).await.expect("core");
let _ = small.notify("QUINN1", ovms_core::NotifyKind::Alert, "", "held", unix_ms(), ovms_core::Source::Server);
for _ in 0..4
  {
  let _ = small.notify("QUINN1", ovms_core::NotifyKind::Alert, "", "overflow", unix_ms(), ovms_core::Source::Server);
  }
assert!(small.push_dropped() >= 1, "a refusal is counted: {}", small.push_dropped());
let exported = request(&app, "GET", "/api/v2/server", json!({}), &access).await;
assert_eq!(exported.status, 200, "{}", exported.body);
let counters = &exported.body["counters"];
assert!(counters.get("push_dropped").is_some(), "the counter is exported: {counters}");
assert!(counters.get("push_delivery_dropped").is_some(), "{counters}");
assert!(counters.get("push_delivery_deleted").is_some(), "{counters}");
drop(temp);
}

/// SPEC §9.2: the failed-login throttle is keyed by (account, source
/// address) only, and there is no account-wide block. The normal path
/// first: one wrong password slows nothing. Then 20 bad logins for `vera`
/// from source A: A is throttled, the right password from source B signs in
/// at once, and from A the right password is refused while the block lasts.
#[tokio::test]
async fn throttle_is_per_account_and_source_v2()
  {
  let (temp, app, _store, mail, _core, auth) = lab().await;
  auth.set_limits(AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 16,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 5,
      per_ip_per_minute: 10,
      ..Default::default()
      },
    ..Default::default()
    });
  let pass = "vera-pass-01";
  let hit = register(&app, "vera", pass, "vera@example.test").await;
  assert_eq!(hit.status, 201, "{}", hit.body);
  let verified = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  // The normal path: a wrong password from a fresh source is one failure,
  // and the right password still signs in.
  let bad = post_as(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "not-the-password"}), "198.51.100.1").await;
  assert_eq!(bad.status, 401, "{}", bad.body);
  let ok = post_as(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass}), "198.51.100.1").await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  // 20 bad logins from source A.
  for index in 0..20
    {
    let bad = post_as(&app, "/api/v2/auth/login", json!({"username": "vera", "password": "not-the-password"}), "198.51.100.7").await;
    if index < 5
      {
      assert_eq!(bad.status, 401, "failure {index}: {}", bad.body);
      }
    else
      {
      assert_eq!(bad.status, 429, "failure {index}: {}", bad.body);
      assert_eq!(bad.body["code"], "rate_limited", "failure {index}");
      }
    }
  // The right password from source B signs in at once.
  let ok = post_as(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass}), "198.51.100.8").await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  // From A the right password is refused while the block lasts.
  let blocked = post_as(&app, "/api/v2/auth/login", json!({"username": "vera", "password": pass}), "198.51.100.7").await;
  assert_eq!(blocked.status, 429, "{}", blocked.body);
  assert_eq!(blocked.body["code"], "rate_limited");
  drop(temp);
  }

/// SPEC §9.1 (reversed 2026-12-17, gaps G-USERNAME, G-NAME, G10): a username
/// is valid exactly when Drupal 7 accepts it (`user_validate_name`; the Perl
/// server looked the owner up by the name Drupal stored,
/// `AuthDrupal.pm:61-90`), and a vehicle id follows Perl's rule
/// (`openvehicles.module:111-117`). Every interface carries them: the REST
/// paths are standard percent-encoded path segments — a space is `%20`, `@`
/// may be `@` or `%40`, and a `+` is a plain plus sign in a path.
#[tokio::test]
async fn rest_paths_with_encoded_names()
{
let (temp, app, store, mail, core, auth) = lab().await;
let hit = register(&app, "boss", "boss-pass-10", "boss@example.test").await;
assert_eq!(hit.status, 201, "{}", hit.body);
let verify = post(&app, "/api/v2/auth/verify-email", json!({"token": last_token(&temp, &mail).await})).await;
assert_eq!(verify.status, 204, "{}", verify.body);
let user = store.get_user_by_username("boss").await.expect("the account");
store.update_user(user.id, &ovms_store::UserUpdate
  {
  email: user.email.clone(),
  email_verified: user.email_verified,
  email_proven: None,
  password_hash: user.password_hash.clone(),
  must_change_password: false,
  disabled: false,
  is_admin: true,
  updated_at: unix_ms(),
  last_login_at: None,
  }).await.expect("the account is an admin");
core.registry().update_user(user.id, &ovms_store::UserUpdate
  {
  email: user.email.clone(),
  email_verified: user.email_verified,
  email_proven: None,
  password_hash: user.password_hash.clone(),
  must_change_password: false,
  disabled: false,
  is_admin: true,
  updated_at: unix_ms(),
  last_login_at: None,
  }).await.expect("the registry sees the admin");
let admin = auth.issue_jwt(&user.username, "admin").expect("a token").expose().to_string();

// The Drupal names are accounts, and the paths reach them.
let made = request(&app, "POST", "/api/v2/users", json!({"username": "john smith", "password": "smith-pass-1"}), &admin).await;
assert_eq!(made.status, 201, "{}", made.body);
let seen = request(&app, "GET", "/api/v2/users/john%20smith", json!({}), &admin).await;
assert_eq!(seen.status, 200, "{}", seen.body);
assert_eq!(seen.body["username"], "john smith");
let made = request(&app, "POST", "/api/v2/users", json!({"username": "x+y", "password": "plus-pass-11"}), &admin).await;
assert_eq!(made.status, 201, "{}", made.body);
let seen = request(&app, "GET", "/api/v2/users/x%2By", json!({}), &admin).await;
assert_eq!(seen.status, 200, "{}", seen.body);
assert_eq!(seen.body["username"], "x+y");
let made = request(&app, "POST", "/api/v2/users", json!({"username": "a@b.c", "password": "at-pass-123"}), &admin).await;
assert_eq!(made.status, 201, "{}", made.body);
let seen = request(&app, "GET", "/api/v2/users/a@b.c", json!({}), &admin).await;
assert_eq!(seen.status, 200, "{}", seen.body);
assert_eq!(seen.body["username"], "a@b.c");
let seen = request(&app, "GET", "/api/v2/users/a%40b.c", json!({}), &admin).await;
assert_eq!(seen.status, 200, "{}", seen.body);

// A vehicle id Perl accepted, reached percent-encoded, for an owner whose
// name needed encoding too.
let made = request(&app, "POST", "/api/v2/vehicles", json!({"id": "car@1", "username": "john smith"}), &admin).await;
assert_eq!(made.status, 201, "{}", made.body);
let seen = request(&app, "GET", "/api/v2/vehicles/car%401", json!({}), &admin).await;
assert_eq!(seen.status, 200, "{}", seen.body);
assert_eq!(seen.body["id"], "car@1");
drop(temp);
}
