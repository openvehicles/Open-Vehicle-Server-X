// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HTTP API v1 (SPEC §8.3, `docs/api/http-v1.openapi.yaml`).
//!
//! The named tests assert the normal path before the refusal, and the bodies
//! against the contract's schemas.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use http::header::CONTENT_TYPE;
use http::header::RETRY_AFTER;
use http::header::SET_COOKIE;
use ovms_auth::Auth;
use ovms_auth::AuthLimits;
use ovms_auth::HashLimits;
use ovms_auth::LoginLimits;
use ovms_core::Core;
use ovms_core::CoreLimits;
use ovms_core::Interface;
use ovms_core::PeerRole;
use ovms_http::router;
use ovms_http::App;
use ovms_http::HelloLimits;
use ovms_http::HttpServices;
use ovms_http::HttpSettings;
use ovms_http::HttpSnapshot;
use ovms_http::ReloadHook;
use ovms_store::unix_ms;
use ovms_store::CoreStore;
use ovms_store::Engine;
use ovms_store::HistoryStore;
use ovms_store::NewUser;
use ovms_store::NewVehicle;
use serde_json::json;
use serde_json::Value;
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

struct NoSlot;

impl ovms_http::ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: std::net::IpAddr) -> ovms_http::Rebind
    {
    ovms_http::Rebind::Ok
    }
  }

struct Temp(std::path::PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

/// The settings snapshot for the v1 suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 1_048_576,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: String::new(),
    public_name: "ovms".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted: vec!["127.0.0.1/32".parse().expect("cidr")],
    registration: true,
    password_reset: false,
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 5,
    password_reset_per_hour: 5,
    totp_per_minute: 5,
    ceremony_per_minute: 100,
    democar_public: false,
    demo_owner: "demo".to_string(),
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

struct Lab
  {
  _temp: Temp,
  app: App,
  core: Core,
  auth: Auth,
  store: CoreStore,
  history: HistoryStore,
  mail: ovms_mail::Mailer,
  /// The v1 cookie store, shared with the app, so a test can run the 10 s
  /// sweep the way the server's ticker does (SPEC §8.3).
  v1: ovms_http::V1Sessions,
  }

/// Starts the lab with the default snapshot.
async fn lab() -> Lab
  {
  lab_with(snapshot()).await
  }

/// Starts the lab with the snapshot given.
async fn lab_with(snap: HttpSnapshot) -> Lab
  {
  lab_with_history(snap, false).await
  }

/// A lab whose history store is a real SQLite database when `sqlite_history`
/// is set, so the historical routes have rows to read.
async fn lab_with_history(snap: HttpSnapshot, sqlite_history: bool) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-v1-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = if sqlite_history
    {
    let url = format!("sqlite:{}", dir.join("history.db").display());
    HistoryStore::connect(Engine::Sqlite, &url, "").await.expect("history").0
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
      permits: 2,
      waiters: 8,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 1000,
      ..Default::default()
      },
    ..Default::default()
    };
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("admin.password"), limits).await.expect("auth");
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
    }).expect("mail");
  let test_mail = mail.clone();
  let v1_sessions = ovms_http::V1Sessions::new();
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store: store.clone(),
    history: history.clone(),
    mail,
    push: ovms_push::handle(),
    push_gate: ovms_http::MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: ovms_http::MinuteGate::new(),
    notify_gate: ovms_http::MinuteGate::new(),
    ceremony_gate: ovms_http::MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: ovms_http::MinuteGate::new(),
    reload: ReloadHook::new(),
    version: "5.0.20261214-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: ovms_http::MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: v1_sessions.clone(),
    };
  let app = router(Arc::new(Fixed(snap)), false, services);
  Lab
    {
    _temp: Temp(dir.clone()),
    app,
    core,
    auth,
    store,
    history: history.clone(),
    mail: test_mail,
    v1: v1_sessions,
    }
  }

struct Hit
  {
  status: u16,
  body: String,
  cookie: Option<String>,
  content_type: String,
  retry_after: Option<String>,
  }

/// One v1 request from the given peer address, with an optional cookie.
async fn send(app: &App, method: &str, path: &str, cookie: Option<&str>, peer: &str) -> Hit
  {
  let path = encode_query(path);
  let mut builder = http::Request::builder().method(method).uri(path);
  if let Some(cookie) = cookie
    {
    builder = builder.header("cookie", format!("ovmsapisession={cookie}"));
    }
  let request = builder.header("x-forwarded-for", peer).extension(std::sync::Arc::new(ovms_http::ConnParts
    {
    id: 1,
    proto: "http",
    peer: "127.0.0.1:1".parse().expect("peer"),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: std::sync::Arc::new(NoSlot),
    })).body(axum::body::Body::empty()).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let headers = response.headers().clone();
  let cookie = headers.get(SET_COOKIE).and_then(|value| value.to_str().ok()).and_then(|text| text.split(';').next()).and_then(|part| part.strip_prefix("ovmsapisession=")).map(str::to_string);
  let content_type = headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();
  let retry_after = headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok()).map(str::to_string);
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  let _ = peer;
  Hit
    {
    status,
    body: String::from_utf8_lossy(&bytes).into_owned(),
    cookie,
    content_type,
    retry_after,
    }
  }

const PASSWORD: &str = "correct horse battery";

/// The store id of a user, by username.
async fn user(lab: &Lab, username: &str) -> i64
  {
  let hash = lab.auth.hasher().hash(PASSWORD).expect("hash");
  let id = lab.store.create_user(&NewUser
    {
    username: username.to_string(),
    email: Some(format!("{username}@example.test")),
    email_verified: true,
    password_hash: Some(hash),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user").id;
  // The write bypassed the registry, so the cache is refreshed the way a
  // registry write would have done (SPEC §6).
  lab.core.registry().reload().await.expect("reload");
  id
  }

/// Registers a vehicle owned by the user.
async fn vehicle(lab: &Lab, owner: i64, id: &str)
  {
  lab.store.create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: vec![0; 24],
    password_ciphertext: vec![0; 16],
    is_public: false,
    disabled: false,
    created_at: 1_700_000_000_000,
      phone: String::new(),
    }).await.expect("vehicle");
  lab.core.registry().reload().await.expect("reload");
  }

/// The v1 session cookie of an answer.
fn cookie_of(hit: &Hit) -> String
  {
  hit.cookie.clone().expect("ovmsapisession")
  }

/// Percent-encodes the query part of a path.
fn encode_query(path: &str) -> String
  {
  let Some((head, query)) = path.split_once('?')
    else
    {
    return path.to_string();
    };
  let encoded = query.split('&').map(|pair|
    {
    match pair.split_once('=')
      {
      Some((key, value)) => format!("{key}={}", urlencoding(value)),
      None => pair.to_string(),
      }
    }).collect::<Vec<_>>().join("&");
  format!("{head}?{encoded}")
  }

/// `application/x-www-form-urlencoded` escaping.
fn urlencoding(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    match byte
      {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
      _ => out.push_str(&format!("%{byte:02X}")),
      }
    }
  out
  }

#[tokio::test]
async fn v1_login_sets_ovmsapisession_cookie()
  {
  let lab = lab().await;
  user(&lab, "demo").await;
  let hit = send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  assert_eq!(hit.body, "Login ok\n");
  let cookie = cookie_of(&hit);
  assert!(!cookie.is_empty());
  let again = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(again.status, 200, "the cookie authenticates: {}", again.body);
  let gone = send(&lab.app, "DELETE", "/api/cookie", Some(&cookie), "1.2.3.4").await;
  assert_eq!(gone.status, 200);
  assert_eq!(gone.body, "Logout ok\n");
  let after = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(after.status, 401, "logout clears the cookie");
  assert_eq!(after.body, "Authentication failed\n");
  }

/// SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-5): HTTP v1 replaces the
/// Drupal hash after a successful check, through the same compare-and-set
/// the v2, MP and MQTT paths use. The normal path first: the `$S$` password
/// signs in, the stored hash is Argon2id afterwards, and a second v1 login
/// with the same password still works.
#[tokio::test]
async fn v1_login_replaces_drupal_hash()
  {
  let lab = lab().await;
  let drupal = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";
  lab.store.create_user(&NewUser
    {
    username: "legacy".to_string(),
    email: Some("legacy@example.test".to_string()),
    email_verified: true,
    password_hash: Some(drupal.to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.core.registry().reload().await.expect("reload");
  // The first v1 login signs in and replaces the hash.
  let first = send(&lab.app, "GET", "/api/cookie?username=legacy&password=test-secret-1", None, "1.2.3.4").await;
  assert_eq!(first.status, 200, "{}", first.body);
  let stored = lab.store.get_user_by_username("legacy").await.expect("row").password_hash.expect("hash");
  assert!(stored.starts_with("$argon2id$"), "the stored hash is Argon2id now: {stored}");
  // The second v1 login works against the replaced hash.
  let second = send(&lab.app, "GET", "/api/cookie?username=legacy&password=test-secret-1", None, "1.2.3.5").await;
  assert_eq!(second.status, 200, "{}", second.body);
  // A wrong password still refuses.
  let wrong = send(&lab.app, "GET", "/api/cookie?username=legacy&password=wrong-password", None, "1.2.3.6").await;
  assert_eq!(wrong.status, 401);
  assert_eq!(wrong.body, "Authentication failed\n");
  }

#[tokio::test]
async fn v1_query_auth_on_every_route()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let ok = send(&lab.app, "GET", &format!("/api/vehicles?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  assert!(ok.body.contains("DEMO"), "{}", ok.body);
  let bad = send(&lab.app, "GET", "/api/vehicles?username=demo&password=wrong-password", None, "1.2.3.4").await;
  assert_eq!(bad.status, 401);
  assert_eq!(bad.body, "Authentication failed\n");
  let twin = send(&lab.app, "GET", &format!("/api/v1/vehicles?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(twin.status, 200, "the /api/v1 prefix is the same route");
  }

#[tokio::test]
async fn v1_no_password_hash_never_authenticates()
  {
  let lab = lab().await;
  lab.store.create_user(&NewUser
    {
    username: "nopass".to_string(),
    email: Some("nopass@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  // The write bypassed the registry, so the cache is refreshed (SPEC §6).
  lab.core.registry().reload().await.expect("reload");
  let hit = send(&lab.app, "GET", "/api/vehicles?username=nopass&password=anything-at-all", None, "1.2.3.4").await;
  assert_eq!(hit.status, 401);
  assert_eq!(hit.body, "Authentication failed\n");
  }

#[tokio::test]
async fn v1_token_crud_with_legacy_permits()
  {
  let lab = lab().await;
  user(&lab, "demo").await;
  let created = send(&lab.app, "POST", &format!("/api/token?username=demo&password={PASSWORD}&application=ovms-x&purpose=phone&permit=auth"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let token = doc["token"].as_str().expect("token").to_string();
  assert_eq!(token.len(), 64);
  assert_eq!(doc["permit"], "auth");
  assert_eq!(doc["application"], "ovms-x");
  let listed = send(&lab.app, "GET", &format!("/api/token?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(listed.status, 200, "{}", listed.body);
  let rows: Value = serde_json::from_str(listed.body.trim()).expect("json");
  let shown = rows[0]["token"].as_str().expect("masked");
  assert!(shown.starts_with("****"), "{shown}");
  assert!(token.ends_with(&shown[4..]), "the mask is the last 4: {shown} of {token}");
  assert!(!listed.body.contains(&token), "the list never shows the full token");
  let auth_only = send(&lab.app, "GET", &format!("/api/token?username=demo&password={token}"), None, "1.2.3.4").await;
  assert_eq!(auth_only.status, 403, "permit auth cannot manage tokens");
  assert_eq!(auth_only.body, "Insufficient rights\n");
  let vehicles = send(&lab.app, "GET", &format!("/api/vehicles?username=demo&password={token}"), None, "1.2.3.4").await;
  assert_eq!(vehicles.status, 200, "permit auth can list vehicles");
  let missing = send(&lab.app, "DELETE", &format!("/api/token?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(missing.status, 404);
  assert_eq!(missing.body, "Token not specified\n");
  let deleted = send(&lab.app, "DELETE", &format!("/api/token/{token}?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(deleted.status, 200, "{}", deleted.body);
  assert!(deleted.body.contains(&token), "the delete echoes the path segment");
  let after = send(&lab.app, "GET", &format!("/api/vehicles?username=demo&password={token}"), None, "1.2.3.4").await;
  assert_eq!(after.status, 401, "the deleted token no longer authenticates");
  }

#[tokio::test]
async fn v1_positional_bodies_parse_per_contract()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let now = unix_ms();
  let set = |name: &str, value: &str|
    {
    lab.core.live().set(&format!("ovms/demo/DEMO/metric/{}", name.replace('.', "/")), Some(ovms_core::LiveWrite::Metric(ovms_core::MetricEntry
      {
      value: value.to_string(),
      updated: now,
      source: ovms_core::Source::Server,
      stale: false,
      })), &CoreLimits::default()).expect("metric");
    };
  set("v.b.soc", "80");
  set("v.e.awake", "yes");
  set("v.e.alarm", "yes");
  set("v.p.latitude", "22.3");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let status = send(&lab.app, "GET", "/api/status/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(status.status, 200, "{}", status.body);
  let doc: Value = serde_json::from_str(status.body.trim()).expect("json");
  assert_eq!(doc["soc"], "80");
  assert_eq!(doc["units"], "K", "S index 1 is always rendered K");
  assert_eq!(doc["carawake"], 1, "awake is doors3 bit 0, not Perl's bit 1");
  assert_eq!(doc["alarmsounding"], 2, "alarm is doors4 bit 1, the value 2");
  let location = send(&lab.app, "GET", "/api/location/DEMO", Some(&cookie), "1.2.3.4").await;
  let where_doc: Value = serde_json::from_str(location.body.trim()).expect("json");
  assert_eq!(where_doc["latitude"], "22.3");
  let empty = send(&lab.app, "GET", "/api/tpms/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(empty.body.trim(), "{}", "neither Y nor W yields {{}}");
  let unknown = send(&lab.app, "GET", "/api/nope", Some(&cookie), "1.2.3.4").await;
  assert_eq!(unknown.status, 404);
  assert_eq!(unknown.body, "Unrecognised API call\n");
  let charge = send(&lab.app, "PUT", "/api/charge/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(charge.status, 501);
  assert_eq!(charge.body, "Not yet implemented\n");
  }

/// Review 4, F2, as amended by SPEC §9.2 (owner decision 15): a wrong v1
/// password counts in the shared login throttle, keyed by (account, source
/// address) only. Five wrong passwords from one address trip that pair's
/// back-off, so the sixth attempt from the same address — even with the
/// right password — is refused, while the right password from another
/// address signs in at once: there is no account-wide block. The v1
/// per-address gate is left wide open, so it is not the thing refusing.
#[tokio::test]
async fn v1_failures_count_in_the_shared_throttle()
  {
  let mut snap = snapshot();
  snap.v1_rate_burst = 10_000;
  snap.v1_rate_max = 10_000;
  snap.trusted = vec!["0.0.0.0/0".parse().expect("cidr")];
  let lab = lab_with_login(&snap, 5, 10_000).await;
  let id = user(&lab, "bob").await;
  let first = send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "10.1.0.1").await;
  assert_eq!(first.status, 200, "the right password works before any failure: {}", first.body);
  for n in 0..5
    {
    let wrong = send(&lab.app, "GET", "/api/cookie?username=bob&password=wrong-password", None, "10.2.0.0").await;
    assert_eq!(wrong.status, 401, "failure {n}: {}", wrong.body);
    }
  // The pair (bob, 10.2.0.0) is in its back-off: the right password from
  // that address is refused too.
  let refused = send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "10.2.0.0").await;
  assert_eq!(refused.status, 401, "the sixth attempt from the spent address must be refused by the pair back-off: {}", refused.body);
  // There is no account-wide block: the right password from another
  // address signs in at once.
  let elsewhere = send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "10.3.0.1").await;
  assert_eq!(elsewhere.status, 200, "another source is not slowed: {}", elsewhere.body);
  let other = send(&lab.app, "GET", "/api/cookie?username=nobody&password=wrong-password", None, "10.3.0.2").await;
  assert_eq!(other.status, 401, "another account is not slowed: {}", other.body);
  let _ = id;
  }

/// SPEC §25 decision 18 (G-PERMIT): the permit is stored as given and a
/// non-admin may mint any text, as Perl stored it (`ApiHttpCore.pm:186`).
/// The owner's rights cut the token at use (SPEC §8.3, §8.4): `admin` or
/// `*` on a non-admin's token gives no admin right, and a word §9.2 does
/// not map has no effect.
#[tokio::test]
async fn v1_token_permit_stored_as_given()
  {
  let lab = lab().await;
  user(&lab, "bob").await;
  let admin = admin_user(&lab, "root").await;
  let _ = admin;
  // Any text is accepted, including `*`, `admin` and a comma list.
  for permit in ["auth", "*", "admin", "token.admin", "v2,mqtt", "weird"]
    {
    let minted = send(&lab.app, "POST", &format!("/api/token?username=bob&password={PASSWORD}&permit={permit}"), None, "1.2.3.4").await;
    assert_eq!(minted.status, 201, "{permit}: {}", minted.body);
    let doc: Value = serde_json::from_str(minted.body.trim()).expect("json");
    assert_eq!(doc["permit"], permit, "the permit is stored as given");
    }
  // The owner's rights cut the token at use: a non-admin's `admin` token
  // authenticates but cannot manage tokens.
  let minted = send(&lab.app, "POST", &format!("/api/token?username=bob&password={PASSWORD}&permit=admin"), None, "1.2.3.4").await;
  let doc: Value = serde_json::from_str(minted.body.trim()).expect("json");
  let token = doc["token"].as_str().expect("token").to_string();
  let reads = send(&lab.app, "GET", &format!("/api/vehicles?username=bob&password={token}"), None, "1.2.3.4").await;
  assert_eq!(reads.status, 200, "the token authenticates: {}", reads.body);
  let guarded = send(&lab.app, "GET", &format!("/api/token?username=bob&password={token}"), None, "1.2.3.4").await;
  assert_eq!(guarded.status, 403, "the owner's rights cut the admin permit");
  assert_eq!(guarded.body, "Insufficient rights\n");
  // An admin's `admin` token keeps the right.
  let minted = send(&lab.app, "POST", &format!("/api/token?username=root&password={PASSWORD}&permit=admin"), None, "1.2.3.6").await;
  assert_eq!(minted.status, 201, "{}", minted.body);
  let doc: Value = serde_json::from_str(minted.body.trim()).expect("json");
  let admin_token = doc["token"].as_str().expect("token").to_string();
  let listed = send(&lab.app, "GET", &format!("/api/token?username=root&password={admin_token}"), None, "1.2.3.6").await;
  assert_eq!(listed.status, 200, "an admin's admin token keeps the right: {}", listed.body);
  }

#[tokio::test]
async fn reset_revokes_legacy_tokens()
  {
  let lab = lab().await;
  let id = user(&lab, "bob").await;
  let created = send(&lab.app, "POST", &format!("/api/token?username=bob&password={PASSWORD}&permit=auth"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let legacy = doc["token"].as_str().expect("token").to_string();
  let before = send(&lab.app, "GET", &format!("/api/vehicles?username=bob&password={legacy}"), None, "1.2.3.5").await;
  assert_eq!(before.status, 200, "the legacy token works before the reset: {}", before.body);
  let (key_id, key) = lab.auth.create_api_key(id, "phone", &["read".to_string()]).await.expect("key");
  let key = key.expose().to_string();
  let token = lab.auth.issue_email_token(id, ovms_store::EmailPurpose::PasswordReset).await.expect("reset token");
  let user = lab.store.get_user(id).await.expect("user");
  lab.auth.confirm_password_reset(&user, "a-new-password-1", token.expose(), unix_ms() / 1000).await.expect("reset");
  let after = send(&lab.app, "GET", &format!("/api/vehicles?username=bob&password={legacy}"), None, "1.2.3.6").await;
  assert_eq!(after.status, 401, "the legacy token must die with the reset: {}", after.body);
  let keys = lab.store.list_api_keys(id).await.expect("keys");
  assert!(keys.iter().any(|key| key.id == key_id && key.format == ovms_store::KeyFormat::Modern), "the API key must survive: {keys:?}");
  assert!(keys.iter().all(|key| key.format != ovms_store::KeyFormat::Legacy), "no legacy token survives: {keys:?}");
  let _ = key;
  }

/// Starts the lab with the login throttle budgets given.
async fn lab_with_login(snap: &HttpSnapshot, failures: u32, per_ip: u32) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-v1-login-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = HistoryStore::none();
  let core = Core::open(store.clone(), history.clone(), CoreLimits::default()).await.expect("core");
  let limits = AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 8,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: failures,
      per_ip_per_minute: per_ip,
      ..Default::default()
      },
    ..Default::default()
    };
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("admin.password"), limits).await.expect("auth");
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
    }).expect("mail");
  let test_mail = mail.clone();
  let v1_sessions = ovms_http::V1Sessions::new();
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store: store.clone(),
    history: history.clone(),
    mail,
    push: ovms_push::handle(),
    push_gate: ovms_http::MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: ovms_http::MinuteGate::new(),
    notify_gate: ovms_http::MinuteGate::new(),
    ceremony_gate: ovms_http::MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: ovms_http::MinuteGate::new(),
    reload: ReloadHook::new(),
    version: "5.0.20261214-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: ovms_http::MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: v1_sessions.clone(),
    };
  let app = router(Arc::new(Fixed(snap.clone())), false, services);
  Lab
    {
    _temp: Temp(dir),
    app,
    core,
    auth,
    store,
    history: history.clone(),
    mail: test_mail,
    v1: v1_sessions,
    }
  }

/// The store id of an admin user, by username.
async fn admin_user(lab: &Lab, username: &str) -> i64
  {
  let hash = lab.auth.hasher().hash(PASSWORD).expect("hash");
  let id = lab.store.create_user(&NewUser
    {
    username: username.to_string(),
    email: Some(format!("{username}@example.test")),
    email_verified: true,
    password_hash: Some(hash),
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("admin").id;
  // The write bypassed the registry, so the cache is refreshed (SPEC §6).
  lab.core.registry().reload().await.expect("reload");
  id
  }

#[tokio::test]
async fn v1_rate_limit_per_address()
  {
  let mut snap = snapshot();
  snap.v1_rate_burst = 2;
  // The refill adds `per_minute` at every wall-clock minute boundary, so
  // with a live refill a minute rollover between the second and the third
  // request resets the budget and the third request answers 200 — the
  // stage-7 gate flake (item 14). A refill of zero regains nothing, so
  // the boundary cannot matter here; the refill itself is pinned with a
  // fixed clock by `gate_refills_per_minute_up_to_max` in `ovms-http`.
  snap.v1_rate_per_minute = 0;
  snap.v1_rate_max = 240;
  let lab = lab_with(snap).await;
  user(&lab, "demo").await;
  let path = format!("/api/vehicles?username=demo&password={PASSWORD}");
  let first = send(&lab.app, "GET", &path, None, "9.9.9.9").await;
  assert_eq!(first.status, 200, "the normal path comes first");
  let second = send(&lab.app, "GET", &path, None, "9.9.9.9").await;
  assert_eq!(second.status, 200);
  let third = send(&lab.app, "GET", &path, None, "9.9.9.9").await;
  assert_eq!(third.status, 429, "the third request is over the burst of 2");
  assert!(third.body.is_empty(), "a 429 has no body");
  assert!(third.retry_after.is_some(), "Retry-After is set");
  let other = send(&lab.app, "GET", &path, None, "8.8.8.8").await;
  assert_eq!(other.status, 200, "the limit is per address");
  }

#[tokio::test]
async fn v1_carawake_alarmsounding_fixed()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  // Cooling on, awake off. Perl's bit 1 test would report carawake; the
  // contract's bit 0 test must not.
  lab.core.live().set("ovms/demo/DEMO/metric/v/e/cooling", Some(ovms_core::LiveWrite::Metric(ovms_core::MetricEntry
    {
    value: "yes".to_string(),
    updated: unix_ms(),
    source: ovms_core::Source::Server,
    stale: false,
    })), &CoreLimits::default()).expect("metric");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let status = send(&lab.app, "GET", "/api/status/DEMO", Some(&cookie), "1.2.3.4").await;
  let doc: Value = serde_json::from_str(status.body.trim()).expect("json");
  assert_eq!(doc["carawake"], 0, "cooling must not be reported as awake");
  assert_eq!(doc["alarmsounding"], 0, "an unset alarm bit stays 0");
  let charge = send(&lab.app, "GET", "/api/charge/DEMO", Some(&cookie), "1.2.3.4").await;
  let charge_doc: Value = serde_json::from_str(charge.body.trim()).expect("json");
  assert_eq!(charge_doc["carawake"], 0, "the charge body uses the same correction");
  assert!(charge_doc.get("alarmsounding").is_none(), "charge has no alarmsounding");
  }

#[tokio::test]
async fn v1_vehicle_peer_counts()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let first = send(&lab.app, "GET", "/api/vehicle/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(first.status, 200, "{}", first.body);
  let doc: Value = serde_json::from_str(first.body.trim()).expect("json");
  assert_eq!(doc["v_first_peer"], 1);
  assert_eq!(doc["v_apps_connected"], 1);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 1, "the peer is an http-v1 app");
  let peers = lab.core.hubs().peers("demo", "DEMO");
  assert!(peers.iter().any(|peer| peer.interface == Interface::HttpV1 && peer.role == PeerRole::App));
  let forbidden = send(&lab.app, "GET", "/api/vehicle/OTHER", Some(&cookie), "1.2.3.4").await;
  assert_eq!(forbidden.status, 403);
  assert_eq!(forbidden.body, "Forbidden\n");
  let gone = send(&lab.app, "DELETE", "/api/vehicle/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(gone.status, 200);
  assert_eq!(gone.body, "Disconnect OK\n");
  assert_eq!(gone.content_type, "application/json");
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 0, "logout of the peer drops it");
  }

#[tokio::test]
async fn v1_conformance_all_operationids()
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v1.openapi.yaml");
  let text = std::fs::read_to_string(&path).expect("openapi");
  let doc: Value = serde_norway::from_str(&text).expect("yaml");
  let mut file = BTreeSet::new();
  for item in doc["paths"].as_object().expect("paths").values()
    {
    for op in item.as_object().expect("item").values()
      {
      if let Some(id) = op.get("operationId").and_then(|value| value.as_str())
        {
        file.insert(id.to_string());
        }
      }
    }
  let code: BTreeSet<String> = ovms_http::v1_operation_ids().into_iter().collect();
  let missing: Vec<_> = file.difference(&code).collect();
  let extra: Vec<_> = code.difference(&file).collect();
  assert!(missing.is_empty(), "in the contract, not routed: {missing:?}");
  assert!(extra.is_empty(), "routed, not in the contract: {extra:?}");
  // The registry is not empty and covers both prefixes.
  assert!(code.iter().any(|id| id.ends_with("Prefixed")));
  assert!(code.contains("v1Login"));
  let _ = json!({});
  }

/// Review 3, S1: a v1 cookie is not a v2 session. Presented as
/// `ovms_session` it answers 401, including one obtained with a legacy
/// `permit=auth` token, which v1 itself refuses for `/api/token`.
#[tokio::test]
async fn v1_cookie_never_valid_on_v2()
  {
  let lab = lab().await;
  user(&lab, "bob").await;
  let login = send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(login.status, 200, "{}", login.body);
  let cookie = cookie_of(&login);
  // The normal path: the cookie authenticates on v1.
  let v1 = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(v1.status, 200, "{}", v1.body);
  // The same value as the v2 cookie is refused.
  let v2 = v2_me(&lab.app, &cookie).await;
  assert_eq!(v2.status, 401, "a v1 cookie must not authenticate v2: {}", v2.body);
  // And nothing was written to the sessions table for it.
  let rows = lab.store.list_session_hashes(lab.store.get_user_by_username("bob").await.expect("bob").id).await.expect("sessions");
  assert!(rows.is_empty(), "a v1 cookie must not be a row in sessions");

  // The escalation case: a legacy `permit=auth` token, which v1 refuses for
  // `/api/token`, must not become a full account session on v2.
  let created = send(&lab.app, "POST", &format!("/api/token?username=bob&password={PASSWORD}&permit=auth"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let token = doc["token"].as_str().expect("token");
  let refused = send(&lab.app, "GET", &format!("/api/token?username=bob&password={token}"), None, "1.2.3.4").await;
  assert_eq!(refused.status, 403, "permit auth cannot manage tokens");
  let escalated = send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={token}"), None, "1.2.3.4").await;
  assert_eq!(escalated.status, 200, "{}", escalated.body);
  let stolen = v2_me(&lab.app, &cookie_of(&escalated)).await;
  assert_eq!(stolen.status, 401, "a legacy-token cookie must not authenticate v2: {}", stolen.body);
  }

/// Review 3, S5: a v1 cookie dies the moment the account is disabled, and a
/// cookie obtained with a legacy token dies the moment that token is revoked.
#[tokio::test]
async fn v1_cookie_dies_with_disabled_user()
  {
  let lab = lab().await;
  let owner = user(&lab, "bob").await;
  vehicle(&lab, owner, "BOBCAR").await;
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "1.2.3.4").await);
  // The normal path first: the cookie reads the vehicle.
  let before = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(before.status, 200, "{}", before.body);
  disable(&lab, owner).await;
  let after = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(after.status, 401, "a disabled account's cookie is refused: {}", after.body);
  assert_eq!(after.body, "Authentication failed\n");

  // A cookie obtained with a legacy token dies when the token is revoked.
  // The account is enabled again so the token can be created; the disable
  // above is what the first half proved.
  enable(&lab, owner).await;
  let created = send(&lab.app, "POST", &format!("/api/token?username=bob&password={PASSWORD}&permit=auth"), None, "1.2.3.4").await;
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let token = doc["token"].as_str().expect("token").to_string();
  let token_cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={token}"), None, "1.2.3.4").await);
  let reads = send(&lab.app, "GET", "/api/vehicles", Some(&token_cookie), "1.2.3.4").await;
  assert_eq!(reads.status, 200, "{}", reads.body);
  let keys = lab.store.list_api_keys(owner).await.expect("keys");
  let key = keys.iter().find(|key| key.format == ovms_store::KeyFormat::Legacy).expect("the legacy token");
  lab.store.delete_api_key(&key.id).await.expect("revoke");
  let revoked = send(&lab.app, "GET", "/api/vehicles", Some(&token_cookie), "1.2.3.4").await;
  assert_eq!(revoked.status, 401, "a revoked token's cookie is refused: {}", revoked.body);
  }

/// Review 3, S4: an unknown user, a user with no hash and a known user with
/// the wrong password all take the same Argon2 verify, so the medians sit
/// within the noise. The hasher cost is bounded the way the v2 tests bound
/// it: one permit, so the work is the verify and nothing else. The three
/// classes are measured interleaved over 21 rounds each, so a load spike
/// moves all medians together instead of one class only.
#[tokio::test]
async fn v1_auth_timing_equalised()
  {
  let mut snap = snapshot();
  let _ = &mut snap;
  let lab = lab().await;
  user(&lab, "bob").await;
  lab.store.create_user(&NewUser
    {
    username: "nopass".to_string(),
    email: Some("nopass@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  // The write bypassed the registry, so the cache is refreshed (SPEC §6).
  lab.core.registry().reload().await.expect("reload");
  // Warm the stores, then measure the classes interleaved.
  let _ = send(&lab.app, "GET", "/api/cookie?username=bob&password=wrong-password-1", None, "9.9.9.1").await;
  let (known, unknown, no_hash) = median_ms_interleaved(&lab, &[("bob", "9.9.9.2"), ("nobody", "9.9.9.3"), ("nopass", "9.9.9.4")], 21).await;
  let spread = known.max(unknown).max(no_hash) - known.min(unknown).min(no_hash);
  assert!(spread < known / 2 + 5, "the classes must be within noise: known {known} ms, unknown {unknown} ms, no-hash {no_hash} ms");
  assert!(known > 1, "the known-user path must actually verify: {known} ms");
  }

/// Review 3, S11: a form body whose percent escape lands on a multibyte
/// character must not panic the handler.
#[tokio::test]
async fn v1_percent_decode_never_panics()
  {
  let lab = lab().await;
  user(&lab, "bob").await;
  let body = "username=bob&password=%€x".as_bytes();
  let request = http::Request::builder()
    .method("POST")
    .uri("/api/cookie")
    .header("content-type", "application/x-www-form-urlencoded")
    .header("x-forwarded-for", "8.8.8.8")
    .extension(std::sync::Arc::new(ovms_http::ConnParts
      {
      id: 1,
      proto: "http",
      peer: "127.0.0.1:1".parse().expect("peer"),
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: std::sync::Arc::new(NoSlot),
      }))
    .body(axum::body::Body::from(body.to_vec()))
    .expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  let text = String::from_utf8_lossy(&bytes);
  assert_ne!(status, 500, "a malformed escape must not panic: {text}");
  assert_eq!(status, 401, "{text}");
  assert_eq!(text, "Authentication failed\n");
  }

/// Review 3, S12: the gate caps the map and keys IPv6 by /64, and the normal
/// allowance works before the refusal.
#[tokio::test]
async fn v1_gate_capped_and_swept()
  {
  let mut snap = snapshot();
  snap.v1_rate_burst = 2;
  snap.v1_rate_per_minute = 60;
  snap.v1_rate_max = 240;
  let lab = lab_with(snap).await;
  // The normal path first: two requests from one address are allowed.
  let first = send(&lab.app, "GET", "/api/nope", None, "203.0.113.5").await;
  assert_eq!(first.status, 404, "{}", first.body);
  let second = send(&lab.app, "GET", "/api/nope", None, "203.0.113.5").await;
  assert_eq!(second.status, 404);
  // The third is over the burst.
  let third = send(&lab.app, "GET", "/api/nope", None, "203.0.113.5").await;
  assert_eq!(third.status, 429, "{}", third.body);
  assert!(third.retry_after.is_some(), "a 429 carries Retry-After");
  // Two addresses in one /64 share the budget.
  let left = send(&lab.app, "GET", "/api/nope", None, "2001:db8:1:2::1").await;
  assert_eq!(left.status, 404);
  let right = send(&lab.app, "GET", "/api/nope", None, "2001:db8:1:2::ffff").await;
  assert_eq!(right.status, 404);
  let shared = send(&lab.app, "GET", "/api/nope", None, "2001:db8:1:2::10").await;
  assert_eq!(shared.status, 429, "one /64 is one key");
  // The next /64 starts fresh.
  let other = send(&lab.app, "GET", "/api/nope", None, "2001:db8:1:3::1").await;
  assert_eq!(other.status, 404, "the next /64 has its own budget");
  }

/// Review 3, S14: `route` dispatches from the operations table, so every
/// operationId is a real route and a route the table does not name is the
/// 404 text.
#[tokio::test]
async fn v1_route_table_is_the_router()
  {
  let lab = lab().await;
  user(&lab, "bob").await;
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=bob&password={PASSWORD}"), None, "1.2.3.4").await);
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v1.openapi.yaml");
  let text = std::fs::read_to_string(&path).expect("openapi");
  let doc: Value = serde_norway::from_str(&text).expect("yaml");
  let mut driven = 0;
  for (route_path, item) in doc["paths"].as_object().expect("paths")
    {
    for (method, op) in item.as_object().expect("item")
      {
      let Some(id) = op.get("operationId").and_then(|value| value.as_str())
      else
        {
        continue;
        };
      let method = method.to_ascii_uppercase();
      let concrete = route_path.replace("{vehicleid}", "DEMO").replace("{type}", "1").replace("{token}", "abcd");
      let hit = send(&lab.app, &method, &format!("{concrete}?username=bob&password={PASSWORD}"), Some(&cookie), "1.2.3.4").await;
      assert_ne!(hit.body, "Unrecognised API call\n", "{id} ({method} {concrete}) is the 404 text: the table and the router disagree");
      driven += 1;
      }
    }
  assert_eq!(driven, 60, "every operationId was driven through the router");
  // A route the table does not name is the 404 text, both spellings.
  let missing = send(&lab.app, "GET", "/api/nope", Some(&cookie), "1.2.3.4").await;
  assert_eq!(missing.status, 404);
  assert_eq!(missing.body, "Unrecognised API call\n");
  let missing_prefixed = send(&lab.app, "GET", "/api/v1/nope", Some(&cookie), "1.2.3.4").await;
  assert_eq!(missing_prefixed.body, "Unrecognised API call\n");
  }

/// Calls the v2 `me.get` with a session cookie.
async fn v2_me(app: &App, cookie: &str) -> Hit
  {
  let request = http::Request::builder()
    .method("GET")
    .uri("/api/v2/me")
    .header("cookie", format!("ovms_session={cookie}"))
    .header("x-forwarded-for", "1.2.3.4")
    .extension(std::sync::Arc::new(ovms_http::ConnParts
      {
      id: 1,
      proto: "http",
      peer: "127.0.0.1:1".parse().expect("peer"),
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: std::sync::Arc::new(NoSlot),
      }))
    .body(axum::body::Body::empty())
    .expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  Hit
    {
    status,
    body: String::from_utf8_lossy(&bytes).into_owned(),
    cookie: None,
    content_type: String::new(),
    retry_after: None,
    }
  }

/// Sets or clears an account's `disabled` flag through the store.
async fn set_disabled(lab: &Lab, id: i64, disabled: bool)
  {
  let user = lab.store.get_user(id).await.expect("user");
  lab.store.update_user(id, &ovms_store::UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash.clone(),
    must_change_password: user.must_change_password,
    disabled,
    is_admin: user.is_admin,
    updated_at: unix_ms(),
    last_login_at: user.last_login_at,
    }).await.expect("update");
  lab.core.registry().reload().await.expect("reload");
  }

/// Disables an account through the store.
async fn disable(lab: &Lab, id: i64)
  {
  set_disabled(lab, id, true).await;
  }

/// Re-enables an account through the store.
async fn enable(lab: &Lab, id: i64)
  {
  set_disabled(lab, id, false).await;
  }

/// The median wall time of one failed login per class, measured in one
/// interleaved pass so machine load moves all classes together instead of
/// one class only. Two warm rounds per class run untimed first.
async fn median_ms_interleaved(lab: &Lab, classes: &[(&str, &str); 3], rounds: usize) -> (u128, u128, u128)
  {
  let mut times = [Vec::<u128>::new(), Vec::new(), Vec::new()];
  for round in 0..rounds + 2
    {
    for (index, (username, peer)) in classes.iter().enumerate()
      {
      let started = std::time::Instant::now();
      let hit = send(&lab.app, "GET", &format!("/api/cookie?username={username}&password=wrong-password"), None, peer).await;
      assert_eq!(hit.status, 401, "{}", hit.body);
      if round >= 2
        {
        times[index].push(started.elapsed().as_millis());
        }
      }
    }
  let mut medians = [0u128; 3];
  for (index, samples) in times.iter_mut().enumerate()
    {
    samples.sort_unstable();
    medians[index] = samples[samples.len() / 2];
    }
  (medians[0], medians[1], medians[2])
  }

/// SPEC §9.2: the failed-login throttle is keyed by (account, source
/// address) only, and there is no account-wide block. The normal path
/// first: one wrong password slows nothing. Then 20 bad logins for `vera`
/// from source A: A is throttled, the right password from source B signs in
/// at once, and from A the right password is refused while the block lasts.
/// The source is the `x-forwarded-for` the trusted loopback peer sends.
#[tokio::test]
async fn throttle_is_per_account_and_source_v1()
  {
  let lab = lab().await;
  lab.auth.set_limits(AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 8,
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
  user(&lab, "vera").await;
  // The normal path: a wrong password from a fresh source is one failure,
  // and the right password still signs in.
  let bad = v1_login(&lab.app, "198.51.100.1", "vera", "not-the-password").await;
  assert_eq!(bad.status, 401, "{}", bad.body);
  let ok = v1_login(&lab.app, "198.51.100.1", "vera", PASSWORD).await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  // 20 bad logins from source A. v1 keeps its Perl texts (SPEC §8.3:
  // status codes never change), so a throttled attempt answers the same
  // `401 Authentication failed` as a wrong password; the block is visible
  // in what the other sources can do.
  for index in 0..20
    {
    let bad = v1_login(&lab.app, "198.51.100.7", "vera", "not-the-password").await;
    assert_eq!(bad.status, 401, "failure {index}: {}", bad.body);
    }
  // The right password from source B signs in at once: no account-wide
  // block.
  let ok = v1_login(&lab.app, "198.51.100.8", "vera", PASSWORD).await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  // From A the right password is still refused while the block lasts (the
  // throttle check runs before the verify, so this is the throttle, not the
  // password).
  let blocked = v1_login(&lab.app, "198.51.100.7", "vera", PASSWORD).await;
  assert_eq!(blocked.status, 401, "{}", blocked.body);
  }

/// One v1 login from the given peer address.
async fn v1_login(app: &App, peer: &str, username: &str, password: &str) -> Hit
  {
  send(app, "GET", &format!("/api/cookie?username={username}&password={password}"), None, peer).await
  }
/// A v2 JSON call against the same app, for the tests that drive both
/// interfaces. Returns (status, body).
async fn v2(app: &App, method: &str, path: &str, body: Value, token: Option<&str>) -> (u16, Value)
  {
  let mut builder = http::Request::builder().method(method).uri(path);
  if let Some(token) = token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  let request = builder
    .header(http::header::CONTENT_TYPE, "application/json")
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
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  (status, body)
  }

/// The token carried by the newest `.eml` in the sink, the way `accounts.rs`
/// reads it.
async fn last_token(lab: &Lab) -> String
  {
  lab.mail.flush().await;
  let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(lab._temp.0.join("mail-sink"))
    .expect("sink")
    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("eml"))
    .collect();
  files.sort_by_key(|path| path.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string());
  let last = files.last().expect("at least one mail");
  let text = std::fs::read_to_string(last).expect("read eml");
  let at = text.find("token=").expect("token link");
  let token: String = text[at + "token=".len()..].chars().take_while(|ch| ch.is_ascii_hexdigit()).collect();
  assert_eq!(token.len(), 64, "token is 64 hex characters");
  token
  }

/// SPEC §9.2: a password change revokes the account's v1 tokens and v1
/// sessions exactly as it revokes the v2 ones — v1 mints its tokens with the
/// password alone, so a password the attacker learned once must not keep
/// authenticating after the owner changes it.
#[tokio::test]
async fn password_change_revokes_v1_tokens_and_sessions()
  {
  let lab = lab().await;
  user(&lab, "carol").await;
  // The normal path first: the v1 password signs in and mints a token, and
  // both authenticate.
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=carol&password={PASSWORD}"), None, "1.2.3.4").await);
  let created = send(&lab.app, "POST", &format!("/api/token?username=carol&password={PASSWORD}&permit=v2"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let legacy = doc["token"].as_str().expect("token").to_string();
  let cookie_works = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.5").await;
  assert_eq!(cookie_works.status, 200, "the cookie works before the change: {}", cookie_works.body);
  let token_works = send(&lab.app, "GET", &format!("/api/vehicles?username=carol&password={legacy}"), None, "1.2.3.5").await;
  assert_eq!(token_works.status, 200, "the legacy token works before the change: {}", token_works.body);
  // The password changes through the v2 operation.
  let (status, body) = v2(&lab.app, "POST", "/api/v2/auth/login", json!({"username": "carol", "password": PASSWORD}), None).await;
  assert_eq!(status, 200, "{body}");
  let access = body["access_token"].as_str().expect("access_token").to_string();
  let (status, body) = v2(&lab.app, "PUT", "/api/v2/me/password", json!({"current_password": PASSWORD, "new_password": "brand-new-pass"}), Some(&access)).await;
  assert_eq!(status, 200, "{body}");
  // The v1 cookie and the legacy token are dead.
  let cookie_gone = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.6").await;
  assert_eq!(cookie_gone.status, 401, "the v1 cookie must die with the password change: {}", cookie_gone.body);
  let token_gone = send(&lab.app, "GET", &format!("/api/vehicles?username=carol&password={legacy}"), None, "1.2.3.6").await;
  assert_eq!(token_gone.status, 401, "the legacy token must die with the password change: {}", token_gone.body);
  let old_gone = send(&lab.app, "GET", &format!("/api/cookie?username=carol&password={PASSWORD}"), None, "1.2.3.6").await;
  assert_eq!(old_gone.status, 401, "the old password must refuse: {}", old_gone.body);
  // The new password signs in, and the store holds no legacy token.
  let fresh = send(&lab.app, "GET", "/api/cookie?username=carol&password=brand-new-pass", None, "1.2.3.7").await;
  assert_eq!(fresh.status, 200, "{}", fresh.body);
  let id = lab.store.get_user_by_username("carol").await.expect("user").id;
  let keys = lab.store.list_api_keys(id).await.expect("keys");
  assert!(keys.iter().all(|key| key.format != ovms_store::KeyFormat::Legacy), "no legacy token survives: {keys:?}");
  }

/// SPEC §9.2: a password reset revokes the account's v1 tokens and v1
/// sessions too, through the same `auth.passwordResetConfirm` handler.
#[tokio::test]
async fn password_reset_revokes_v1_tokens()
  {
  let mut snap = snapshot();
  snap.password_reset = true;
  snap.public_url = "https://ovms.test".to_string();
  let lab = lab_with(snap).await;
  user(&lab, "dora").await;
  // The normal path first: the v1 password signs in and mints a token.
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=dora&password={PASSWORD}"), None, "1.2.3.4").await);
  let created = send(&lab.app, "POST", &format!("/api/token?username=dora&password={PASSWORD}&permit=v2"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let legacy = doc["token"].as_str().expect("token").to_string();
  let cookie_works = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.5").await;
  assert_eq!(cookie_works.status, 200, "{}", cookie_works.body);
  let token_works = send(&lab.app, "GET", &format!("/api/vehicles?username=dora&password={legacy}"), None, "1.2.3.5").await;
  assert_eq!(token_works.status, 200, "{}", token_works.body);
  // The reset goes through the v2 operations: request, then confirm.
  let (status, body) = v2(&lab.app, "POST", "/api/v2/auth/password-reset", json!({"identifier": "dora@example.test"}), None).await;
  assert_eq!(status, 204, "{body}");
  let token = last_token(&lab).await;
  let (status, body) = v2(&lab.app, "POST", "/api/v2/auth/password-reset/confirm", json!({"token": token, "password": "a-fresh-password-1"}), None).await;
  assert_eq!(status, 204, "{body}");
  // The v1 cookie and the legacy token are dead.
  let cookie_gone = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.6").await;
  assert_eq!(cookie_gone.status, 401, "the v1 cookie must die with the reset: {}", cookie_gone.body);
  let token_gone = send(&lab.app, "GET", &format!("/api/vehicles?username=dora&password={legacy}"), None, "1.2.3.6").await;
  assert_eq!(token_gone.status, 401, "the legacy token must die with the reset: {}", token_gone.body);
  // The new password signs in.
  let fresh = send(&lab.app, "GET", "/api/cookie?username=dora&password=a-fresh-password-1", None, "1.2.3.7").await;
  assert_eq!(fresh.status, 200, "{}", fresh.body);
  }

/// SPEC §8.3 (G-LEAK): a call authenticated by parameters keeps one app peer
/// per (user, vehicle), the way Perl's fixed key `http:-` did
/// (`ApiHttpCore.pm:293`). A thousand polls leave the peer count at 1 and
/// leave the hub's other seats free, so an MP app can still log in.
///
/// The account's stored hash is a Drupal `$S$` one that is never matched
/// (a failed check does not rehash it, SPEC §9.1), so each poll pays a
/// phpass check and not an Argon2 verify; the polls carry a legacy token, so
/// the shared login throttle stays out of the way too.
#[tokio::test]
async fn v1_param_login_reuses_one_peer()
  {
  let mut snap = snapshot();
  snap.v1_rate_burst = 10_000;
  snap.v1_rate_max = 10_000;
  let lab = lab_with(snap).await;
  // The per-address login throttle counts every attempt, so 1,001 polls
  // from one address need a wider per-address budget than the lab default.
  lab.auth.set_limits(AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 8,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 10_000,
      ..Default::default()
      },
    ..Default::default()
    });
  // Count 2^7: the cheapest `$S$` hash the verifier accepts, so a poll's
  // failed check is a phpass check and not an Argon2 verify.
  let drupal = "$S$5abcdefghjZuddhcnG6jTPg0RMDoXWItxN.oTNsyzx9ATNGazx.X";
  lab.store.create_user(&NewUser
    {
    username: "demo".to_string(),
    email: Some("demo@example.test".to_string()),
    email_verified: true,
    password_hash: Some(drupal.to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.core.registry().reload().await.expect("reload");
  let owner = lab.store.get_user_by_username("demo").await.expect("user").id;
  vehicle(&lab, owner, "DEMO").await;
  // A legacy token the store holds; the account password is never sent.
  let token = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef";
  lab.store.create_api_key(&ovms_store::NewApiKey
    {
    id: "poll-token".to_string(),
    user_id: owner,
    name: "poller".to_string(),
    format: ovms_store::KeyFormat::Legacy,
    secret_hash: ovms_auth::sha256(token.as_bytes()).to_vec(),
    permissions: vec!["read".to_string()],
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: Some("auth".to_string()),
    legacy_purpose: Some("test".to_string()),
    legacy_tail: Some("cdef".to_string()),
    }).await.expect("key");
  // The normal path first: the parameter call attaches one peer and answers
  // the peer counts.
  let first = send(&lab.app, "GET", &format!("/api/vehicle/DEMO?username=demo&password={token}"), None, "1.2.3.4").await;
  assert_eq!(first.status, 200, "{}", first.body);
  let doc: Value = serde_json::from_str(first.body.trim()).expect("json");
  assert_eq!(doc["v_apps_connected"], 1);
  assert_eq!(doc["v_first_peer"], 1);
  // 1,000 polls reuse the one peer.
  for index in 0..1_000
    {
    let poll = send(&lab.app, "GET", &format!("/api/vehicle/DEMO?username=demo&password={token}"), None, "1.2.3.4").await;
    assert_eq!(poll.status, 200, "poll {index}: {}", poll.body);
    }
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 1, "the polls reuse the one peer");
  // The hub still has room: an MP app can attach.
  let seat = lab.core.add_peer("demo", "DEMO", Interface::Mp, PeerRole::App, "9.9.9.9", unix_ms());
  assert_ne!(seat, 0, "an MP app can still attach");
  }

/// SPEC §8.3 (G-LEAK): the parameter peer ends after
/// `http.v1_session_seconds` with no call. The sweep is the 10 s one Perl
/// runs (`ApiHttpCore.pm:96-112`); the test fires it directly after the
/// idle window. The peer is released, and the next poll attaches a fresh
/// one, so the count never grows.
#[tokio::test]
async fn v1_param_peer_expires_when_idle()
  {
  let mut snap = snapshot();
  snap.v1_session_seconds = 1;
  snap.v1_rate_burst = 10_000;
  snap.v1_rate_max = 10_000;
  let lab = lab_with(snap).await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let first = send(&lab.app, "GET", &format!("/api/vehicle/DEMO?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(first.status, 200, "{}", first.body);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 1);
  tokio::time::sleep(Duration::from_millis(1_200)).await;
  lab.v1.sweep(&lab.core, unix_ms() / 1000);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 0, "the idle parameter peer was released");
  let again = send(&lab.app, "GET", &format!("/api/vehicle/DEMO?username=demo&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(again.status, 200, "{}", again.body);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 1, "the next poll attaches one fresh peer");
  }

/// SPEC §8.3 (G-LEAK): an expired cookie session is swept with its peers
/// (`ApiHttpCore.pm:96-112`), and the cookie no longer authenticates.
#[tokio::test]
async fn expired_cookie_session_releases_peer()
  {
  let mut snap = snapshot();
  snap.v1_session_seconds = 1;
  let lab = lab_with(snap).await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let attach = send(&lab.app, "GET", "/api/vehicle/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(attach.status, 200, "{}", attach.body);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 1);
  tokio::time::sleep(Duration::from_millis(1_200)).await;
  lab.v1.sweep(&lab.core, unix_ms() / 1000);
  assert_eq!(lab.core.app_peer_count("demo", "DEMO"), 0, "the expired session's peer was released");
  let after = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(after.status, 401, "the expired cookie no longer authenticates");
  }

/// SPEC §8.3 (G-MULTI): `POST /api/token` reads `multipart/form-data`, as
/// Perl's `$req->parm` does (`ApiHttpCore.pm:183-187`); the documented call
/// is `curl -F application=… -F purpose=… -F permit=…`. A part that carries
/// a file name does not count (SPEC §8.3).
#[tokio::test]
async fn token_create_multipart()
  {
  let lab = lab().await;
  user(&lab, "demo").await;
  // A file part named `permit` first: only the text part may win.
  let body = b"--ovms\r\nContent-Disposition: form-data; name=\"permit\"; filename=\"x.bin\"\r\nContent-Type: application/octet-stream\r\n\r\nmqtt\r\n--ovms\r\nContent-Disposition: form-data; name=\"application\"\r\n\r\novms-x\r\n--ovms\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nphone\r\n--ovms\r\nContent-Disposition: form-data; name=\"permit\"\r\n\r\nv2\r\n--ovms--\r\n";
  let request = http::Request::builder()
    .method("POST")
    .uri(encode_query(&format!("/api/token?username=demo&password={PASSWORD}")).as_str())
    .header("content-type", "multipart/form-data; boundary=ovms")
    .header("x-forwarded-for", "1.2.3.4")
    .extension(std::sync::Arc::new(ovms_http::ConnParts
      {
      id: 1,
      proto: "http",
      peer: "127.0.0.1:1".parse().expect("peer"),
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: std::sync::Arc::new(NoSlot),
      }))
    .body(axum::body::Body::from(body.to_vec()))
    .expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  let text = String::from_utf8_lossy(&bytes).into_owned();
  assert_eq!(status, 201, "{text}");
  let doc: Value = serde_json::from_str(text.trim()).expect("json");
  assert_eq!(doc["application"], "ovms-x");
  assert_eq!(doc["purpose"], "phone");
  assert_eq!(doc["permit"], "v2", "the file part does not count");
  }

/// SPEC §8.3 (G-NONE): a legacy token whose stored permit is empty or
/// exactly `none` is refused with `401 Authentication failed`, as Perl's
/// dispatcher refuses a permission of `none` (`ApiHttpCore.pm:1030`). The
/// normal path first: a token with a mapped permit authenticates.
#[tokio::test]
async fn token_permit_none_refused()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  let created = send(&lab.app, "POST", &format!("/api/token?username=demo&password={PASSWORD}&permit=auth"), None, "1.2.3.4").await;
  assert_eq!(created.status, 201, "{}", created.body);
  let doc: Value = serde_json::from_str(created.body.trim()).expect("json");
  let token = doc["token"].as_str().expect("token").to_string();
  let works = send(&lab.app, "GET", &format!("/api/vehicles?username=demo&password={token}"), None, "1.2.3.4").await;
  assert_eq!(works.status, 200, "the mapped token authenticates: {}", works.body);
  // A token stored with permit `none`: the import drops the word, the row
  // keeps it, and v1 refuses it.
  let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  lab.store.create_api_key(&ovms_store::NewApiKey
    {
    id: "none-token".to_string(),
    user_id: owner,
    name: "none".to_string(),
    format: ovms_store::KeyFormat::Legacy,
    secret_hash: ovms_auth::sha256(secret.as_bytes()).to_vec(),
    permissions: Vec::new(),
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: Some("none".to_string()),
    legacy_purpose: Some("test".to_string()),
    legacy_tail: Some("cdef".to_string()),
    }).await.expect("key");
  let refused = send(&lab.app, "GET", &format!("/api/vehicles?username=demo&password={secret}"), None, "1.2.3.4").await;
  assert_eq!(refused.status, 401, "the `none` permit is refused: {}", refused.body);
  assert_eq!(refused.body, "Authentication failed\n");
  }

/// SPEC §8.3 (G-STATUS): a vehicle with no stored record answers `{}`, as
/// Perl does (`ApiHttpCore.pm:385-481`), not a zero-filled body. The normal
/// path first: a vehicle with records answers them.
#[tokio::test]
async fn status_without_record_is_empty_object()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  vehicle(&lab, owner, "OTHER").await;
  let now = unix_ms();
  lab.core.live().set("ovms/demo/DEMO/metric/v/b/soc", Some(ovms_core::LiveWrite::Metric(ovms_core::MetricEntry
    {
    value: "80".to_string(),
    updated: now,
    source: ovms_core::Source::Server,
    stale: false,
    })), &CoreLimits::default()).expect("metric");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let known = send(&lab.app, "GET", "/api/status/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(known.status, 200, "{}", known.body);
  let doc: Value = serde_json::from_str(known.body.trim()).expect("json");
  assert_eq!(doc["soc"], "80");
  for route in ["status", "charge", "location"]
    {
    let empty = send(&lab.app, "GET", &format!("/api/{route}/OTHER"), Some(&cookie), "1.2.3.4").await;
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert_eq!(empty.body.trim(), "{}", "{route} of a vehicle with no record is an empty object");
    }
  }

/// SPEC §8.3, §7.1: the `units` field is the module's own flag, field 1 of
/// its latest `S` record, stored as the metric `v2.S.1` — `K` until an `S`
/// has arrived, then the flag the module sent.
#[tokio::test]
async fn v1_units_follow_module()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let now = unix_ms();
  let set = |name: &str, value: &str|
    {
    lab.core.live().set(&format!("ovms/demo/DEMO/metric/{}", name.replace('.', "/")), Some(ovms_core::LiveWrite::Metric(ovms_core::MetricEntry
      {
      value: value.to_string(),
      updated: now,
      source: ovms_core::Source::Server,
      stale: false,
      })), &CoreLimits::default()).expect("metric");
    };
  // An S record arrived with the module's flag `M`.
  set("v2.S.1", "M");
  set("v.b.soc", "80");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let status = send(&lab.app, "GET", "/api/status/DEMO", Some(&cookie), "1.2.3.4").await;
  let doc: Value = serde_json::from_str(status.body.trim()).expect("json");
  assert_eq!(doc["units"], "M", "the module's own flag, not the renderer's K: {}", status.body);
  let charge = send(&lab.app, "GET", "/api/charge/DEMO", Some(&cookie), "1.2.3.4").await;
  let charge_doc: Value = serde_json::from_str(charge.body.trim()).expect("json");
  assert_eq!(charge_doc["units"], "M", "{}", charge.body);
  }

/// SPEC §8.3 (G-HIST): the summary counts are JSON numbers, `distinctrecs`
/// counts distinct record numbers, `since` filters rows not whole types, and
/// `totalsize` is the sum over those rows of the byte lengths of type, data
/// and vehicle id plus 20 (`DbDBI.pm:324-344`). The records route sends
/// `h_recordnumber` as a JSON number (`ApiHttpCore.pm:959`).
#[tokio::test]
async fn historical_counts_are_numbers()
  {
  let lab = lab_with_history(snapshot(), true).await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let stamp = |text: &str| match text
    {
    "2026-02-01 00:00:00" => 1_769_904_000_000,
    "2026-03-01 00:00:00" => 1_772_323_200_000,
    "2025-01-01 00:00:00" => 1_735_689_600_000,
    _ => 0,
    };
  let row = |number: i64, at: i64, data: &str|
    {
    ovms_store::NewHistory
      {
      vehicle_id: "DEMO".to_string(),
      record_type: "trip".to_string(),
      record_number: number,
      timestamp: at,
      lifetime: 86_400 * 365,
      expires_at: unix_ms() + 86_400 * 365 * 1000,
      data: data.to_string(),
      subtype: None,
      }
    };
  for (number, at, data) in
    [
      (1, stamp("2026-02-01 00:00:00"), "10,20,30"),
      (2, stamp("2026-03-01 00:00:00"), "10,20,30"),
      (3, stamp("2025-01-01 00:00:00"), "before"),
    ]
    {
    lab.history.append(&row(number, at, data)).await.expect("row");
    }
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let summary = send(&lab.app, "GET", "/api/historical/DEMO?since=2026-01-01 00:00:00", Some(&cookie), "1.2.3.4").await;
  assert_eq!(summary.status, 200, "{}", summary.body);
  let doc: Value = serde_json::from_str(summary.body.trim()).expect("json");
  assert!(doc[0]["distinctrecs"].is_number(), "distinctrecs is a JSON number: {}", summary.body);
  assert_eq!(doc[0]["distinctrecs"], 2);
  assert!(doc[0]["totalrecs"].is_number(), "totalrecs is a JSON number: {}", summary.body);
  assert_eq!(doc[0]["totalrecs"], 2, "`since` filters the rows, not whole types");
  assert!(doc[0]["totalsize"].is_string(), "totalsize is a JSON string: {}", summary.body);
  assert_eq!(doc[0]["totalsize"], "72", "two rows of 4+8+4+20 bytes");
  let whole = send(&lab.app, "GET", "/api/historical/DEMO", Some(&cookie), "1.2.3.4").await;
  let whole_doc: Value = serde_json::from_str(whole.body.trim()).expect("json");
  assert_eq!(whole_doc[0]["totalrecs"], 3, "without `since` every row counts");
  assert_eq!(whole_doc[0]["distinctrecs"], 3);
  let records = send(&lab.app, "GET", "/api/historical/DEMO/trip", Some(&cookie), "1.2.3.4").await;
  assert_eq!(records.status, 200, "{}", records.body);
  let rows: Value = serde_json::from_str(records.body.trim()).expect("json");
  assert!(rows[0]["h_recordnumber"].is_number(), "h_recordnumber is a JSON number: {}", records.body);
  let rows = rows.as_array().expect("rows");
  assert_eq!(rows.len(), 3, "{}", records.body);
  // Ordered by timestamp, so the 2025 row is first.
  assert_eq!(rows[0]["h_recordnumber"], 3);
  assert_eq!(rows[2]["h_recordnumber"], 2);
  }

/// SPEC §33.7: the v1 historical routes do not show the subtype column.
/// The record stored with a subtype answers the same body as before it —
/// the legacy `h_data`, `h_recordnumber` and `h_timestamp` members, and a
/// summary without the column.
#[tokio::test]
async fn v1_historical_output_is_unchanged_by_subtype()
  {
  let lab = lab_with_history(snapshot(), true).await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let at = 1_769_904_000_000;
  lab.history.append(&ovms_store::NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "trip".to_string(),
    record_number: 1,
    timestamp: at,
    lifetime: 86_400 * 365,
    expires_at: unix_ms() + 86_400 * 365 * 1000,
    data: "10,20,30".to_string(),
    subtype: Some("charge.done".to_string()),
    }).await.expect("row");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let records = send(&lab.app, "GET", "/api/historical/DEMO/trip", Some(&cookie), "1.2.3.4").await;
  assert_eq!(records.status, 200, "{}", records.body);
  assert_eq!(records.body.trim(), r#"[{"h_data":"10,20,30","h_recordnumber":1,"h_timestamp":"2026-02-01 00:00:00"}]"#, "the records body has no subtype: {}", records.body);
  let summary = send(&lab.app, "GET", "/api/historical/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(summary.status, 200, "{}", summary.body);
  let doc: Value = serde_json::from_str(summary.body.trim()).expect("json");
  assert_eq!(doc.as_array().expect("summary").len(), 1);
  assert!(doc[0].get("subtype").is_none(), "the summary has no subtype: {}", summary.body);
  assert_eq!(doc[0]["totalrecs"], 1);
  }

/// SPEC §8.3 (Perl `ApiHttpCore.pm:407,511,561,611,666`): when the record a
/// route reads is a paranoid one, the route answers
/// `502 Paranoid vehicles not supported by api`, and `/api/protocol` lists
/// the row with `m_paranoid` 1, the token and the opaque payload.
#[tokio::test]
async fn v1_paranoid_status_502()
  {
  let lab = lab().await;
  let owner = user(&lab, "demo").await;
  vehicle(&lab, owner, "DEMO").await;
  let now = unix_ms();
  let set = |name: &str, value: &str|
    {
    lab.core.live().set(&format!("ovms/demo/DEMO/metric/{}", name.replace('.', "/")), Some(ovms_core::LiveWrite::Metric(ovms_core::MetricEntry
      {
      value: value.to_string(),
      updated: now,
      source: ovms_core::Source::Server,
      stale: false,
      })), &CoreLimits::default()).expect("metric");
    };
  set("v.b.soc", "80");
  set("v.p.latitude", "22.3");
  // The paranoid slot of `S`, valid under the vehicle's token (`ET` set it).
  lab.core.set_paranoid_token("DEMO", "token-1");
  lab.core.put_paranoid("DEMO", b'S', "encrypted-soc", "token-1");
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=demo&password={PASSWORD}"), None, "1.2.3.4").await);
  let status = send(&lab.app, "GET", "/api/status/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(status.status, 502, "{}", status.body);
  assert_eq!(status.body, "Paranoid vehicles not supported by api\n");
  let charge = send(&lab.app, "GET", "/api/charge/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(charge.status, 502, "{}", charge.body);
  // The `L` record is plain, so its route still answers.
  let location = send(&lab.app, "GET", "/api/location/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(location.status, 200, "{}", location.body);
  let protocol = send(&lab.app, "GET", "/api/protocol/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(protocol.status, 200, "{}", protocol.body);
  let rows: Vec<Value> = serde_json::from_str(protocol.body.trim()).expect("json");
  let paranoid = rows.iter().find(|row| row["m_code"] == "S").expect("S row");
  assert_eq!(paranoid["m_paranoid"], 1);
  assert_eq!(paranoid["m_ptoken"], "token-1");
  assert_eq!(paranoid["m_msg"], "encrypted-soc");
  // A new token invalidates the old row: it is no longer served.
  lab.core.set_paranoid_token("DEMO", "token-2");
  let protocol = send(&lab.app, "GET", "/api/protocol/DEMO", Some(&cookie), "1.2.3.4").await;
  let rows: Vec<Value> = serde_json::from_str(protocol.body.trim()).expect("json");
  assert!(rows.iter().all(|row| row["m_code"] != "S"), "{rows:?}");
  }

/// SPEC §30 D23 (USR-9): v1 refuses an admin-disabled vehicle the same way it
/// refuses an unknown vehicle.
#[tokio::test]
async fn v1_refuses_disabled_vehicle()
  {
  let lab = lab().await;
  let owner = user(&lab, "owner").await;
  vehicle(&lab, owner, "DEMO").await;
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=owner&password={PASSWORD}"), None, "1.2.3.4").await);

  // The normal path first: the owner reads the vehicle.
  let ok = send(&lab.app, "GET", "/api/vehicle/DEMO", Some(&cookie), "1.2.3.4").await;
  assert_eq!(ok.status, 200, "{}", ok.body);

  // Disabling the vehicle makes every v1 vehicle route answer as an unknown
  // vehicle does.
  let row = lab.store.get_vehicle("DEMO").await.expect("vehicle");
  lab.store.update_vehicle("DEMO", &ovms_store::VehicleUpdate
    {
    owner_id: row.owner_id,
    name: row.name,
    password_nonce: row.password_nonce,
    password_ciphertext: row.password_ciphertext,
    is_public: row.is_public,
    disabled: true,
    updated_at: unix_ms(),
    phone: row.phone,
    appearance: Default::default(),
    }).await.expect("disable");
  lab.core.registry().reload().await.expect("reload");
  let hit = send(&lab.app, "GET", "/api/vehicle/DEMO", Some(&cookie), "1.2.3.4").await;
  let unknown = send(&lab.app, "GET", "/api/vehicle/NOPE", Some(&cookie), "1.2.3.4").await;
  assert_eq!(hit.status, unknown.status, "a disabled vehicle answers as an unknown one: {}", hit.body);
  assert_eq!(hit.body, unknown.body, "the body matches the unknown-vehicle answer");
  }

/// SPEC §30 F3: a non-admin's `permit=*` token holds no `push`. An admin's
/// `*` token keeps it, and an explicit `push` permit keeps it too.
#[tokio::test]
async fn v1_permit_star_no_push_for_non_admin()
  {
  let lab = lab().await;
  let owner = user(&lab, "owner").await;
  let token = "abcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd";
  lab.store.create_api_key(&ovms_store::NewApiKey
    {
    id: "star-token".to_string(),
    user_id: owner,
    name: "star".to_string(),
    format: ovms_store::KeyFormat::Legacy,
    secret_hash: ovms_auth::sha256(token.as_bytes()).to_vec(),
    permissions: ovms_auth::legacy_permissions("*").expect("mapped"),
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: Some("*".to_string()),
    legacy_purpose: Some("test".to_string()),
    legacy_tail: Some("abcd".to_string()),
    }).await.expect("key");

  // The normal path first: the token authenticates.
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=owner&password={token}"), None, "1.2.3.4").await);
  let vehicles = send(&lab.app, "GET", "/api/vehicles", Some(&cookie), "1.2.3.4").await;
  assert_eq!(vehicles.status, 200, "{}", vehicles.body);

  // The stored permit is unchanged, and the effective rights hold no `push`.
  let stored = lab.store.get_api_key("star-token").await.expect("key");
  assert_eq!(stored.legacy_permit.as_deref(), Some("*"), "the stored permit is not rewritten");
  let permits = lab.v1.permits_of(&cookie).expect("session");
  assert!(!permits.as_ref().is_some_and(|permits| permits.iter().any(|item| item == "push")), "a non-admin's * token holds no push: {permits:?}");
  }

/// SPEC §8.3, §9.2, §30 D7: the v1 cookie login and `POST /api/token` refuse
/// the bare password of a TOTP account with `401 Authentication failed` — no
/// long-lived credential is minted with a password alone. A legacy token
/// still gets both, and per-request v1 keeps accepting the password.
#[tokio::test]
async fn totp_account_v1_token_and_cookie_refused()
  {
  let lab = lab().await;
  let owner = user(&lab, "totp").await;
  // The normal path first: without TOTP the password mints both.
  let cookie = cookie_of(&send(&lab.app, "GET", &format!("/api/cookie?username=totp&password={PASSWORD}"), None, "1.2.3.4").await);
  assert!(!cookie.is_empty(), "the cookie login works without TOTP");
  // Enrol TOTP on the account.
  let setup = lab.auth.totp_setup(owner, "totp", "OVMS Test").await.expect("setup");
  let at = (unix_ms() / 1000) as u64;
  let code = ovms_auth::generate_code_base32(setup.secret.expose(), at).expect("code");
  lab.auth.totp_confirm(owner, &code).await.expect("confirm");
  // Per-request v1 keeps accepting the password of a TOTP account.
  let poll = send(&lab.app, "GET", &format!("/api/vehicles?username=totp&password={PASSWORD}"), None, "1.2.3.5").await;
  assert_eq!(poll.status, 200, "{}", poll.body);
  // The refusals: the cookie login and the token mint.
  let cookie_refused = send(&lab.app, "GET", &format!("/api/cookie?username=totp&password={PASSWORD}"), None, "1.2.3.6").await;
  assert_eq!(cookie_refused.status, 401, "{}", cookie_refused.body);
  assert_eq!(cookie_refused.body, "Authentication failed\n", "the refusal of any v1 login");
  let token_refused = send(&lab.app, "POST", &format!("/api/token?username=totp&password={PASSWORD}&application=ovms-x&purpose=phone&permit=auth"), None, "1.2.3.7").await;
  assert_eq!(token_refused.status, 401, "{}", token_refused.body);
  assert_eq!(token_refused.body, "Authentication failed\n");
  // A legacy token still gets a cookie and mints a token. The mint needs
  // the caller's rights to carry `admin`, so the test flips the account to
  // an admin first — the D7 point is that the legacy token is not refused
  // as a bare password.
  let row = lab.store.get_user(owner).await.expect("row");
  lab.store.update_user(owner, &ovms_store::UserUpdate
    {
    email: row.email.clone(),
    email_verified: row.email_verified,
    email_proven: None,
    password_hash: row.password_hash.clone(),
    must_change_password: row.must_change_password,
    disabled: false,
    is_admin: true,
    updated_at: unix_ms(),
    last_login_at: row.last_login_at,
    }).await.expect("admin");
  lab.core.registry().reload().await.expect("reload");
  let legacy = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef";
  lab.store.create_api_key(&ovms_store::NewApiKey
    {
    id: "totp-legacy".to_string(),
    user_id: owner,
    name: "legacy".to_string(),
    format: ovms_store::KeyFormat::Legacy,
    secret_hash: ovms_auth::sha256(legacy.as_bytes()).to_vec(),
    permissions: ovms_auth::legacy_permissions("*").expect("mapped"),
    expires_at: None,
    created_at: unix_ms(),
    legacy_permit: Some("*".to_string()),
    legacy_purpose: Some("test".to_string()),
    legacy_tail: Some("cdef".to_string()),
    }).await.expect("key");
  let token_cookie = send(&lab.app, "GET", &format!("/api/cookie?username=totp&password={legacy}"), None, "1.2.3.8").await;
  assert_eq!(token_cookie.status, 200, "a legacy token still gets a cookie: {}", token_cookie.body);
  let minted = send(&lab.app, "POST", &format!("/api/token?username=totp&password={legacy}&application=ovms-x&purpose=phone&permit=auth"), None, "1.2.3.9").await;
  assert_eq!(minted.status, 201, "a legacy token still mints a token: {}", minted.body);
  }

/// SPEC §8.3, §9.2, §30 D26: a successful v1 password check is not charged
/// against the login throttle. With a per-address budget of one, one
/// successful sign-in leaves the address open; a failure spends it.
#[tokio::test]
async fn v1_success_not_charged()
  {
  let lab = lab_with_login(&snapshot(), 100, 1).await;
  user(&lab, "vera").await;
  // The normal path first: the right password signs in.
  let good = send(&lab.app, "GET", &format!("/api/cookie?username=vera&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(good.status, 200, "{}", good.body);
  // The address is not charged for the success: the next sign-in from it
  // still works.
  let again = send(&lab.app, "GET", &format!("/api/cookie?username=vera&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(again.status, 200, "a successful check is not charged: {}", again.body);
  // A failure spends the per-address budget.
  let bad = send(&lab.app, "GET", "/api/cookie?username=vera&password=not-it", None, "1.2.3.5").await;
  assert_eq!(bad.status, 401, "{}", bad.body);
  let refused = send(&lab.app, "GET", &format!("/api/cookie?username=vera&password={PASSWORD}"), None, "1.2.3.5").await;
  assert_eq!(refused.status, 401, "the failed check charged the address: {}", refused.body);
  }


/// SPEC §9.2, §30 D27 (EXT-3, closure review): v1 sends the account
/// password on every request; after one verified request a warm
/// device-cache entry answers it without an Argon2 verify. Proven by
/// swapping the stored hash behind the auth service: only the cache can
/// still answer the old password. A wrong password is still refused.
#[tokio::test]
async fn v1_password_answered_from_device_cache()
  {
  let lab = lab().await;
  let id = user(&lab, "cachy").await;
  let first = send(&lab.app, "GET", &format!("/api/vehicles?username=cachy&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(first.status, 200, "{}", first.body);
  let row = lab.store.get_user_by_username("cachy").await.expect("row");
  let other = lab.auth.hasher().hash("a-different-password").expect("hash");
  lab.store.replace_password_hash(id, row.password_hash.as_deref().expect("hash"), &other, unix_ms()).await.expect("cas").expect("written");
  let second = send(&lab.app, "GET", &format!("/api/vehicles?username=cachy&password={PASSWORD}"), None, "1.2.3.4").await;
  assert_eq!(second.status, 200, "the warm entry answers without a verify: {}", second.body);
  let wrong = send(&lab.app, "GET", "/api/vehicles?username=cachy&password=not-the-password", None, "1.2.3.4").await;
  assert_eq!(wrong.status, 401);
  }
