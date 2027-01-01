// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §9.2/§14 (SB-8): the session cookie's `Secure` flag and HSTS. The
//! cookie is `Secure` when the request came over TLS, when a trusted
//! proxy's `X-Forwarded-Proto: https` says the browser side was HTTPS, or
//! when `http.public_url` is an `https://` URL; HSTS rides the same
//! responses. On plain local HTTP the cookie stays without `Secure` and no
//! HSTS goes out. The v1 cookie gets `Path=/` and the same rule.

use std::net::
  {
  IpAddr,
  SocketAddr,
  };
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use http::
  {
  header,
  HeaderMap,
  };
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
  ClientSlot,
  ConnParts,
  HelloLimits,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  ReloadHook,
  };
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

const PASSWORD: &str = "correct horse battery";

struct Fixed(HttpSnapshot);

impl HttpSettings for Fixed
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.0.clone()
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

struct NoSlot;

impl ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: IpAddr) -> ovms_http::Rebind
    {
    ovms_http::Rebind::Ok
    }
  }

/// The settings snapshot with the public URL and trusted proxies given.
fn snapshot(public_url: &str, trusted: Vec<ovms_core::Cidr>) -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: public_url.to_string(),
    public_name: "OVMS Server".to_string(),
    https_port: None,
    cors_origins: Vec::new(),
    trusted,
    registration: true,
    password_reset: true,
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 100,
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
  store: CoreStore,
  core: Core,
  auth: Auth,
  }

/// Starts the lab behind the given public URL and proxy list.
async fn make_lab(public_url: &str, trusted: Vec<ovms_core::Cidr>) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-cookies-{}-{n}", std::process::id()));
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
    push_gate: ovms_http::MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: ovms_http::MinuteGate::new(),
    notify_gate: ovms_http::MinuteGate::new(),
    ceremony_gate: ovms_http::MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: ovms_http::MinuteGate::new(),
    reload,
    version: "5.0.20261217-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: ovms_http::MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let app = router(Arc::new(Fixed(snapshot(public_url, trusted))), false, services);
  Lab
    {
    _temp: Temp(dir.clone()),
    app,
    store,
    core,
    auth,
    }
  }

/// An account with a password, created the way an admin creates one.
async fn user(lab: &Lab, username: &str)
  {
  let hash = lab.auth.hasher().hash(PASSWORD).expect("hash");
  lab.store.create_user(&NewUser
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
    }).await.expect("user");
  lab.core.registry().reload().await.expect("reload");
  }

struct Hit
  {
  status: u16,
  body: Value,
  set_cookie: Option<String>,
  hsts: Option<String>,
  }

/// One request with an optional source address and forwarded protocol.
async fn send(app: &App, method: &str, path: &str, body: Option<Value>, peer: Option<SocketAddr>, forwarded_proto: Option<&str>) -> Hit
  {
  let mut builder = http::Request::builder().method(method).uri(path);
  if body.is_some()
    {
    builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
  if let Some(proto) = forwarded_proto
    {
    builder = builder.header("x-forwarded-proto", proto);
    }
  let mut request = builder.body(Body::from(body.map(|body| body.to_string()).unwrap_or_default())).expect("request");
  if let Some(peer) = peer
    {
    // The connection identity the live listener inserts before the router.
    request.extensions_mut().insert(Arc::new(ConnParts
      {
      id: 1,
      proto: "http",
      peer,
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: Arc::new(NoSlot),
      }));
    }
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let headers: HeaderMap = response.headers().clone();
  let set_cookie = headers.get(header::SET_COOKIE).and_then(|value| value.to_str().ok()).map(str::to_string);
  let hsts = headers.get(header::STRICT_TRANSPORT_SECURITY).and_then(|value| value.to_str().ok()).map(str::to_string);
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
    set_cookie,
    hsts,
    }
  }

/// A web sign-in that asks for the session cookie.
async fn session_login(app: &App, peer: Option<SocketAddr>, forwarded_proto: Option<&str>) -> Hit
  {
  send(app, "POST", "/api/v2/auth/login", Some(json!(
    {
    "username": "alice",
    "password": PASSWORD,
    "session": true,
    })), peer, forwarded_proto).await
  }

/// The cookie is `Secure` and HSTS rides the response when the request came
/// over TLS, or when `http.public_url` is https, or when a trusted proxy's
/// `X-Forwarded-Proto` says https. A forged `X-Forwarded-Proto` from an
/// untrusted peer does neither.
#[tokio::test]
async fn cookie_secure_and_hsts_on_tls_or_https_public_url()
  {
  // The normal path first: an https `public_url` on the plain listener.
  let lab = make_lab("https://ovms.test", Vec::new()).await;
  user(&lab, "alice").await;
  let hit = session_login(&lab.app, None, None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.clone().expect("set cookie");
  assert!(cookie.starts_with("ovms_session="), "{cookie}");
  assert!(cookie.contains("; Secure"), "the cookie is Secure: {cookie}");
  assert_eq!(hit.hsts.as_deref(), Some("max-age=31536000"), "HSTS rides the response");
  // A trusted proxy's `X-Forwarded-Proto: https` counts too.
  let lab = make_lab("", vec!["10.0.0.0/8".parse::<ovms_core::Cidr>().expect("cidr")]).await;
  user(&lab, "alice").await;
  let peer = "10.0.0.9:41000".parse::<SocketAddr>().expect("peer");
  let hit = session_login(&lab.app, Some(peer), Some("https")).await;
  assert_eq!(hit.status, 200);
  assert!(hit.set_cookie.expect("set cookie").contains("; Secure"), "the proxied TLS request is Secure");
  assert_eq!(hit.hsts.as_deref(), Some("max-age=31536000"), "HSTS rides the proxied response");
  // The same header from an untrusted peer is attacker input: ignored.
  let lab = make_lab("", Vec::new()).await;
  user(&lab, "alice").await;
  let peer = "203.0.113.9:41000".parse::<SocketAddr>().expect("peer");
  let hit = session_login(&lab.app, Some(peer), Some("https")).await;
  assert_eq!(hit.status, 200);
  let cookie = hit.set_cookie.expect("set cookie");
  assert!(!cookie.contains("; Secure"), "a forged X-Forwarded-Proto does not secure the cookie: {cookie}");
  assert!(hit.hsts.is_none(), "no HSTS without TLS");
  }

/// On plain local HTTP with no https `public_url` the cookie stays without
/// `Secure` and no HSTS goes out — the dev setup must keep working.
#[tokio::test]
async fn cookie_not_secure_on_plain_local_http()
  {
  let lab = make_lab("", Vec::new()).await;
  user(&lab, "alice").await;
  let hit = session_login(&lab.app, None, None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("set cookie");
  assert!(cookie.contains("HttpOnly"), "the cookie keeps its flags: {cookie}");
  assert!(!cookie.contains("Secure"), "plain local HTTP stays without Secure: {cookie}");
  assert!(hit.hsts.is_none(), "no HSTS on plain HTTP");
  // A plain-http `public_url` does not secure it either.
  let lab = make_lab("http://ovms.test", Vec::new()).await;
  user(&lab, "alice").await;
  let hit = session_login(&lab.app, None, None).await;
  assert_eq!(hit.status, 200);
  assert!(!hit.set_cookie.expect("set cookie").contains("Secure"), "an http public_url is not secure");
  assert!(hit.hsts.is_none());
  }

/// SPEC §8.3/§9.2 (SB-8): the v1 cookie gets `Path=/` and the same `Secure`
/// rule as the session cookie.
#[tokio::test]
async fn v1_cookie_has_path_and_secure_rule()
  {
  // The normal path first: the v1 cookie sign-in works on plain HTTP and
  // carries `Path=/` without `Secure`.
  let lab = make_lab("", Vec::new()).await;
  user(&lab, "alice").await;
  let hit = send(&lab.app, "GET", "/api/cookie?username=alice&password=correct%20horse%20battery", None, None, None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("v1 set cookie");
  assert!(cookie.starts_with("ovmsapisession="), "{cookie}");
  assert!(cookie.contains("; Path=/"), "the v1 cookie has Path=/: {cookie}");
  assert!(!cookie.contains("Secure"), "plain local HTTP stays without Secure: {cookie}");
  // The same rule as the session cookie: an https `public_url` secures it.
  let lab = make_lab("https://ovms.test", Vec::new()).await;
  user(&lab, "alice").await;
  let hit = send(&lab.app, "GET", "/api/cookie?username=alice&password=correct%20horse%20battery", None, None, None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("v1 set cookie");
  assert!(cookie.contains("; Path=/"), "the v1 cookie has Path=/: {cookie}");
  assert!(cookie.contains("; Secure"), "the v1 cookie follows the Secure rule: {cookie}");
  assert_eq!(hit.hsts.as_deref(), Some("max-age=31536000"), "HSTS rides the response");
  }

/// A request with an `Origin` header, the shape a state-changing cookie
/// request arrives in.
async fn send_origin(app: &App, method: &str, path: &str, cookie: &str, origin: &str, peer: Option<SocketAddr>, forwarded_proto: Option<&str>) -> Hit
  {
  let mut builder = http::Request::builder().method(method).uri(path)
    .header(header::COOKIE, cookie)
    .header(header::ORIGIN, origin)
    .header(header::CONTENT_TYPE, "application/json");
  if let Some(proto) = forwarded_proto
    {
    builder = builder.header("x-forwarded-proto", proto);
    }
  let mut request = builder.body(Body::empty()).expect("request");
  if let Some(peer) = peer
    {
    request.extensions_mut().insert(Arc::new(ConnParts
      {
      id: 1,
      proto: "http",
      peer,
      local: "127.0.0.1:6868".parse().expect("local"),
      slot: Arc::new(NoSlot),
      }));
    }
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
  Hit
    {
    status,
    body: if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) },
    set_cookie: None,
    hsts: None,
    }
  }

/// SPEC §9.2, §30 F1: the Origin check builds the scheme with
/// `request_scheme`. A trusted proxy's `X-Forwarded-Proto: https` makes an
/// `https://` Origin the request's own; a forged header from an untrusted
/// peer does not, and on plain http the `https://` Origin is refused.
#[tokio::test]
async fn origin_check_uses_forwarded_proto()
  {
  let lab = make_lab("", vec!["10.0.0.0/8".parse::<ovms_core::Cidr>().expect("cidr")]).await;
  user(&lab, "alice").await;
  let proxy = "10.0.0.9:41000".parse::<SocketAddr>().expect("peer");
  let stranger = "203.0.113.9:41000".parse::<SocketAddr>().expect("peer");
  // The normal path first: on plain http, the http Origin matches.
  let hit = send(&lab.app, "POST", "/api/v2/auth/login", Some(json!({"username": "alice", "password": PASSWORD, "session": true})), Some(proxy), None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("cookie").split(';').next().unwrap_or("").to_string();
  let logout = send_origin(&lab.app, "POST", "/api/v2/auth/logout", &cookie, "http://localhost", Some(proxy), None).await;
  assert_eq!(logout.status, 204, "{}", logout.body);
  // A trusted proxy's `X-Forwarded-Proto: https` makes the https Origin
  // the request's own.
  let hit = send(&lab.app, "POST", "/api/v2/auth/login", Some(json!({"username": "alice", "password": PASSWORD, "session": true})), Some(proxy), Some("https")).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("cookie").split(';').next().unwrap_or("").to_string();
  let logout = send_origin(&lab.app, "POST", "/api/v2/auth/logout", &cookie, "https://localhost", Some(proxy), Some("https")).await;
  assert_eq!(logout.status, 204, "the proxied TLS request matches its https Origin: {}", logout.body);
  // The same request without the proxy header: the scheme is http, and the
  // https Origin does not match.
  let hit = send(&lab.app, "POST", "/api/v2/auth/login", Some(json!({"username": "alice", "password": PASSWORD, "session": true})), Some(proxy), None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("cookie").split(';').next().unwrap_or("").to_string();
  let refused = send_origin(&lab.app, "POST", "/api/v2/auth/logout", &cookie, "https://localhost", Some(proxy), None).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "forbidden");
  // A forged `X-Forwarded-Proto` from an untrusted peer stays http.
  let hit = send(&lab.app, "POST", "/api/v2/auth/login", Some(json!({"username": "alice", "password": PASSWORD, "session": true})), Some(stranger), None).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let cookie = hit.set_cookie.expect("cookie").split(';').next().unwrap_or("").to_string();
  let forged = send_origin(&lab.app, "POST", "/api/v2/auth/logout", &cookie, "https://localhost", Some(stranger), Some("https")).await;
  assert_eq!(forged.status, 403, "a forged X-Forwarded-Proto does not change the scheme: {}", forged.body);
  // And on the https-schemed request the http Origin no longer matches.
  let stale = send_origin(&lab.app, "POST", "/api/v2/auth/logout", &cookie, "http://localhost", Some(proxy), Some("https")).await;
  assert_eq!(stale.status, 403, "{}", stale.body);
  }
