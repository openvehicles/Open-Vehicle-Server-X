// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s3: the passkey endpoints through the axum router. The
//! ceremonies themselves are covered by the crate-level tests in
//! ovms-auth; the gate here asserts the HTTP shapes: options answer a
//! challenge with the relying party, a failed assertion is 401
//! `passkey_invalid`, API keys are refused on the credential operations,
//! and everything is disabled without `http.public_url`. Each named test
//! asserts the normal path before the refusal.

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

struct NoSlot;

impl ovms_http::ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: std::net::IpAddr) -> ovms_http::Rebind
    {
    ovms_http::Rebind::Ok
    }
  }

/// A passkey lab: `public_url` set (the feature on) or empty (the feature
/// off). The snapshot's public URL is what the hello flag reports; the
/// relying party itself is wired through `Auth::configure_passkeys`.
fn snapshot(public_url: &str) -> HttpSnapshot
  {
  let enabled = !public_url.is_empty();
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: public_url.to_string(),
    public_name: "OVMS Test".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    registration: true,
    password_reset: false,
    // With the feature off the lab registers straight through, so the
    // refusal tests never depend on the mail flow.
    email_verification: enabled,
    email_verification_required: enabled,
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

/// Starts the lab with the public URL given.
async fn lab_with(public_url: &str) -> (Temp, App, CoreStore, Mailer)
  {
  lab_snap(snapshot(public_url)).await
  }

/// Starts the lab with the snapshot given.
async fn lab_snap(snap: HttpSnapshot) -> (Temp, App, CoreStore, Mailer)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-passkey-http-{}-{n}", std::process::id()));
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
  // The wiring under test, exactly as the server does it at startup.
  auth.configure_passkeys(&snap.public_url, "OVMS Test");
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
  let app = router(Arc::new(Fixed(snap)), false, services);
  (Temp(dir), app, store, tests_mail)
  }

/// Starts the lab with the default settings.
async fn lab() -> (Temp, App, CoreStore, Mailer)
  {
  lab_with("https://ovms.test").await
  }

/// Starts the lab with the passkey feature disabled.
async fn lab_disabled() -> (Temp, App, CoreStore, Mailer)
  {
  lab_with("").await
  }

/// Review S4: a lab whose ceremony budget is two starts per minute, so the
/// test can assert the normal path and then the flood refusal.
async fn lab_tight() -> (Temp, App, CoreStore, Mailer)
  {
  let mut snap = snapshot("https://ovms.test");
  snap.ceremony_per_minute = 2;
  // The test speaks through the loopback peer, so the forwarded address is
  // trusted the way the v1 rate test trusts it.
  snap.trusted = vec!["127.0.0.1/32".parse().expect("cidr")];
  lab_snap(snap).await
  }

struct Hit
  {
  status: u16,
  body: Value,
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

/// Register, verify through the sink, and sign in; returns the access token.
async fn signup(app: &App, temp: &Temp, mail: &Mailer, username: &str, password: &str, email: &str) -> String
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": password, "email": email})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let token = last_token(temp, mail).await;
  let verified = req(app, "POST", "/api/v2/auth/verify-email", Some(json!({"token": token})), None).await;
  assert_eq!(verified.status, 204, "{}", verified.body);
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  signed.body["access_token"].as_str().expect("access_token").to_string()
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

/// The contract: `auth.passkey.options` answers a challenge with the
/// relying party, and `auth.passkey.verify` without a valid credential is
/// 401 `passkey_invalid` — for a garbage credential, an unknown challenge,
/// and a spent challenge alike, so nothing can be probed.
#[tokio::test]
async fn passkey_invalid_credential_refused()
  {
  let (temp, app, _store, mail) = lab().await;
  // The normal path: options answer a challenge for the browser.
  let options = req(&app, "POST", "/api/v2/auth/passkey/options", Some(json!({"purpose": "authenticate"})), None).await;
  assert_eq!(options.status, 200, "{}", options.body);
  let challenge_id = options.body["challenge_id"].as_str().expect("challenge_id").to_string();
  assert!(challenge_id.starts_with("ch_"));
  let public_key = &options.body["options"]["publicKey"];
  assert!(public_key["challenge"].as_str().expect("challenge").len() > 8);
  assert_eq!(public_key["rpId"], "ovms.test");
  // The register purpose answers the same shape for a signed-in user.
  let token = signup(&app, &temp, &mail, "ver", "ver-pass-01", "ver@example.test").await;
  let register_options = req(&app, "POST", "/api/v2/auth/passkey/options", Some(json!({"purpose": "register"})), Some(&token)).await;
  assert_eq!(register_options.status, 200, "{}", register_options.body);
  assert!(register_options.body["challenge_id"].as_str().expect("challenge_id").starts_with("ch_"));
  assert_eq!(register_options.body["options"]["publicKey"]["rp"]["id"], "ovms.test");
  assert!(register_options.body["options"]["publicKey"]["user"]["id"].as_str().expect("user id").len() > 8);
  // The refusal: a garbage credential against a live challenge.
  let refused = req(&app, "POST", "/api/v2/auth/passkey/verify", Some(json!({"challenge_id": challenge_id, "credential": {}})), None).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  assert_eq!(refused.body["code"], "passkey_invalid");
  // The refusal: an unknown challenge, answered the same way.
  let unknown = req(&app, "POST", "/api/v2/auth/passkey/verify", Some(json!({"challenge_id": "ch_nope", "credential": {}})), None).await;
  assert_eq!(unknown.status, 401, "{}", unknown.body);
  assert_eq!(unknown.body["code"], "passkey_invalid");
  // A spent challenge is refused with the same answer: nothing to probe.
  let spent = req(&app, "POST", "/api/v2/auth/passkey/verify", Some(json!({"challenge_id": challenge_id, "credential": {}})), None).await;
  assert_eq!(spent.status, 401, "{}", spent.body);
  assert_eq!(spent.body["code"], "passkey_invalid");
  drop(temp);
  }

/// The contract: API keys are refused on `me.passkeys.create` and
/// `me.passkeys.delete` (403 `forbidden`, the credential-ops rule);
/// `me.passkeys.list` allows the `read` permission.
#[tokio::test]
async fn passkey_endpoints_refuse_api_keys()
  {
  let (temp, app, _store, mail) = lab().await;
  let token = signup(&app, &temp, &mail, "key", "key-pass-01", "key@example.test").await;
  // The normal path: an API key with `read` lists the passkeys.
  let created = req(&app, "POST", "/api/v2/me/keys", Some(json!({"name": "gate", "permissions": ["read"]})), Some(&token)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let api_key = created.body["key"].as_str().expect("key").to_string();
  let listed = req(&app, "GET", "/api/v2/me/passkeys", None, Some(&api_key)).await;
  assert_eq!(listed.status, 200, "{}", listed.body);
  assert_eq!(listed.body["items"], json!([]));
  // The refusals: create and delete are interactive-only.
  let created = req(&app, "POST", "/api/v2/me/passkeys", Some(json!({"challenge_id": "ch_x", "credential": {}})), Some(&api_key)).await;
  assert_eq!(created.status, 403, "{}", created.body);
  assert_eq!(created.body["code"], "forbidden");
  let deleted = req(&app, "DELETE", "/api/v2/me/passkeys/whatever", None, Some(&api_key)).await;
  assert_eq!(deleted.status, 403, "{}", deleted.body);
  assert_eq!(deleted.body["code"], "forbidden");
  drop(temp);
  }

/// SPEC §9.1: without `http.public_url` the passkey operations answer
/// 404 `feature_disabled`, and the hello flag reports the feature off.
#[tokio::test]
async fn passkey_disabled_without_public_url()
  {
  let (temp, app, _store, _mail) = lab_disabled().await;
  // The normal path of a disabled feature: the hello flag says so.
  let hello = req(&app, "GET", "/api/v2", None, None).await;
  assert_eq!(hello.status, 200, "{}", hello.body);
  assert_eq!(hello.body["auth"]["passkeys"], false);
  // The refusals: every passkey operation is disabled, signed in or not.
  let options = req(&app, "POST", "/api/v2/auth/passkey/options", Some(json!({"purpose": "authenticate"})), None).await;
  assert_eq!(options.status, 404, "{}", options.body);
  assert_eq!(options.body["code"], "feature_disabled");
  let verify = req(&app, "POST", "/api/v2/auth/passkey/verify", Some(json!({"challenge_id": "ch_x", "credential": {}})), None).await;
  assert_eq!(verify.status, 404, "{}", verify.body);
  assert_eq!(verify.body["code"], "feature_disabled");
  let registered = req(&app, "POST", "/api/v2/auth/register", Some(json!({"username": "off", "password": "off-pass-01", "email": "off@example.test"})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "off", "password": "off-pass-01"})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let token = signed.body["access_token"].as_str().expect("access_token").to_string();
  let listed = req(&app, "GET", "/api/v2/me/passkeys", None, Some(&token)).await;
  assert_eq!(listed.status, 404, "{}", listed.body);
  assert_eq!(listed.body["code"], "feature_disabled");
  let created = req(&app, "POST", "/api/v2/me/passkeys", Some(json!({"challenge_id": "ch_x", "credential": {}})), Some(&token)).await;
  assert_eq!(created.status, 404, "{}", created.body);
  assert_eq!(created.body["code"], "feature_disabled");
  let deleted = req(&app, "DELETE", "/api/v2/me/passkeys/x", None, Some(&token)).await;
  assert_eq!(deleted.status, 404, "{}", deleted.body);
  assert_eq!(deleted.body["code"], "feature_disabled");
  drop(temp);
  }

/// Review S3: `auth.passkey.options` is always a discoverable ceremony.
/// A known account, an unknown name, a passkey-less account, and no name at
/// all answer the same shape: an empty `allowCredentials` and no credential
/// ids. Nothing about the name changes the answer.
#[tokio::test]
async fn passkey_options_uniform_for_known_unknown_and_passkeyless()
  {
  let (temp, app, _store, mail) = lab().await;
  let _token = signup(&app, &temp, &mail, "alice", "alice-pass-01", "alice@example.test").await;
  let _bob = signup(&app, &temp, &mail, "bob", "bob-pass-001", "bob@example.test").await;
  // The normal path first: no name answers the discoverable shape.
  let bare = req(&app, "POST", "/api/v2/auth/passkey/options", Some(json!({"purpose": "authenticate"})), None).await;
  assert_eq!(bare.status, 200, "{}", bare.body);
  let public_key = &bare.body["options"]["publicKey"];
  assert_eq!(public_key["allowCredentials"], json!([]), "no credentials are listed");
  assert!(public_key["challenge"].is_string(), "a challenge is issued");
  let shape = public_key.clone();
  // A known account, an unknown name, and a passkey-less account all answer
  // that same shape, apart from the fresh challenge. Nothing about the name
  // changes the answer.
  for name in ["alice", "bob", "nosuchuser"]
    {
    let hit = req(&app, "POST", "/api/v2/auth/passkey/options", Some(json!({"purpose": "authenticate", "username": name})), None).await;
    assert_eq!(hit.status, 200, "{name}: {}", hit.body);
    let mut got = hit.body["options"]["publicKey"].clone();
    assert!(got["challenge"].is_string(), "{name} gets a challenge");
    got["challenge"] = shape["challenge"].clone();
    assert_eq!(got, shape, "{name} must answer the same shape");
    }
  drop(temp);
  }

/// Review S4: the ceremony starts are budgeted per source address. The
/// normal path comes first (two starts succeed), then the flood is refused
/// with 429, and a different address still has its own budget.
#[tokio::test]
async fn ceremony_start_per_address_budget()
  {
  let (temp, app, _store, _mail) = lab_tight().await;
  // The normal path first: the budget is two.
  assert_eq!(from(&app, "9.9.9.9").await, 200, "the first start succeeds");
  assert_eq!(from(&app, "9.9.9.9").await, 200, "the second start succeeds");
  // The flood: the third start from the same address is refused.
  assert_eq!(from(&app, "9.9.9.9").await, 429, "the third start is over the budget");
  // A different address has its own budget.
  assert_eq!(from(&app, "8.8.8.8").await, 200, "the limit is per address");
  drop(temp);
  }

/// One ceremony start from a forwarded address, through the loopback peer
/// the tight lab trusts.
async fn from(app: &App, peer: &str) -> u16
  {
  let request = http::Request::builder()
    .method("POST")
    .uri("/api/v2/auth/passkey/options")
    .header(http::header::CONTENT_TYPE, "application/json")
    .header("x-forwarded-for", peer)
    .extension(std::sync::Arc::new(ovms_http::ConnParts
      {
      id: 1,
      proto: "http",
      peer: "127.0.0.1:1".parse().expect("peer"),
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: std::sync::Arc::new(NoSlot),
      }))
    .body(axum::body::Body::from(json!({"purpose": "authenticate"}).to_string()))
    .expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  response.status().as_u16()
  }