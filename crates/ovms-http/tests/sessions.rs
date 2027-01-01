// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Round A5-2: sign-in sessions (SPEC §9.2). `me.sessions.list` shows the
//! cookie sessions and the refresh-token families, `me.sessions.delete`
//! revokes one of the caller's own sessions — the family's access tokens
//! stop working at once, another user's id is the same 404 as an unknown
//! one, and an API key is refused on the delete. Each named test asserts
//! the normal path before the refusal.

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
  App,
  HelloLimits,
  HourGate,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MinuteGate,
  MqttHand,
  ReloadHook,
  router,
  };
use ovms_store::unix_ms;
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

/// The settings snapshot for the session suite.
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
async fn lab() -> (Temp, App, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-sessions-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = ovms_store::HistoryStore::none();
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
  (Temp(dir), app, auth)
  }

struct Hit
  {
  status: u16,
  body: Value,
  set_cookie: Option<String>,
  }

/// One request against the router: the caller, the cookies and headers,
/// and the JSON body.
struct Call<'a>
  {
  method: &'a str,
  path: String,
  body: Option<Value>,
  token: Option<&'a str>,
  cookie: Option<&'a str>,
  origin: bool,
  agent: Option<&'a str>,
  }

/// One request through the router from the caller description.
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
  if call.origin
    {
    // A cookie request that changes state needs a matching Origin (SPEC §9.2).
    builder = builder.header(http::header::ORIGIN, "https://ovms.test");
    }
  if let Some(agent) = call.agent
    {
    builder = builder.header(http::header::USER_AGENT, agent);
    }
  let request = match call.body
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
  send(app, Call
    {
    method,
    path: path.to_string(),
    body,
    token,
    cookie: None,
    origin: false,
    agent: None,
    }).await
  }

/// A cookie request; state-changing ones carry the matching `Origin`.
async fn cookie_req(app: &App, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Hit
  {
  send(app, Call
    {
    method,
    path: path.to_string(),
    body,
    token: None,
    cookie: Some(cookie),
    origin: true,
    agent: None,
    }).await
  }

/// The bare cookie value out of a `Set-Cookie: ovms_session=…` header.
fn cookie_of(hit: &Hit) -> String
  {
  let header = hit.set_cookie.as_deref().expect("set cookie");
  let value = header.split(';').next().expect("pair");
  value.strip_prefix("ovms_session=").expect("session cookie").to_string()
  }

/// Register an account.
async fn register(app: &App, username: &str, password: &str)
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": password, "email": format!("{username}@example.test")})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  }

/// A token sign-in of an existing account; returns (access, refresh).
async fn login_pair(app: &App, username: &str, password: &str) -> (String, String)
  {
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let access = signed.body["access_token"].as_str().expect("access_token").to_string();
  let refresh = signed.body["refresh_token"].as_str().expect("refresh_token").to_string();
  (access, refresh)
  }

/// Register and sign in with a token pair; returns (access, refresh).
async fn signup(app: &App, username: &str, password: &str) -> (String, String)
  {
  register(app, username, password).await;
  login_pair(app, username, password).await
  }

/// A cookie sign-in of an existing account; `agent` is sent as the
/// `User-Agent`.
async fn cookie_login(app: &App, username: &str, password: &str, agent: Option<&str>) -> String
  {
  let signed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/login".to_string(),
    body: Some(json!({"username": username, "password": password, "session": true})),
    token: None,
    cookie: None,
    origin: false,
    agent,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  cookie_of(&signed)
  }

/// The `me.sessions.list` items of one answer.
async fn list(app: &App, token: Option<&str>, cookie: Option<&str>) -> Vec<Value>
  {
  let hit = match token
    {
    Some(token) => req(app, "GET", "/api/v2/me/sessions", None, Some(token)).await,
    None => cookie_req(app, "GET", "/api/v2/me/sessions", None, cookie.expect("cookie")).await,
    };
  assert_eq!(hit.status, 200, "{}", hit.body);
  hit.body["items"].as_array().expect("items").clone()
  }

/// The row with `id`, out of one list answer.
fn row_of<'a>(items: &'a [Value], id: &str) -> &'a Value
  {
  items.iter().find(|row| row["id"] == json!(id)).unwrap_or_else(|| panic!("no row {id} in {items:?}"))
  }

/// A server RFC 3339 timestamp back to epoch milliseconds (the server
/// always answers UTC `Z`).
fn epoch_ms(text: &str) -> i64
  {
  let (date, clock) = text.split_once('T').expect("date-time");
  let mut day = date.split('-');
  let year: i64 = day.next().expect("year").parse().expect("year");
  let month: usize = day.next().expect("month").parse().expect("month");
  let dom: i64 = day.next().expect("day").parse().expect("day");
  let rest = clock.strip_suffix('Z').unwrap_or(clock);
  let (time, fraction) = rest.split_once('.').unwrap_or((rest, ""));
  let mut clock_parts = time.split(':');
  let hour: i64 = clock_parts.next().expect("hour").parse().expect("hour");
  let minute: i64 = clock_parts.next().expect("minute").parse().expect("minute");
  let second: i64 = clock_parts.next().expect("second").parse().expect("second");
  let millis = format!("{fraction:0<3}").parse::<i64>().unwrap_or(0);
  let leap = |year: i64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
  let before: i64 = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][month - 1] + i64::from(month > 2 && leap(year));
  let days = 365 * (year - 1970) + (1970..year).filter(|year| leap(*year)).count() as i64 + before + dom - 1;
  (days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000 + millis
  }

#[tokio::test]
async fn sessions_list_shows_cookie_and_token_sessions()
  {
  let (_temp, app, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  // A 300-octet agent: the stored value is cut at 256 octets (SPEC §14).
  // A header value must be visible ASCII, so the multibyte cut at a UTF-8
  // boundary and the control-character removal never see a header here.
  let long_agent = "x".repeat(300);
  let cookie = cookie_login(&app, "vera", "vera-pass-01", Some(&long_agent)).await;
  // The normal path: the cookie caller sees both rows, and only its own is
  // current.
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 2, "{items:?}");
  let cookie_row = items.iter().find(|row| row["kind"] == json!("cookie")).expect("cookie row");
  let token_row = items.iter().find(|row| row["kind"] == json!("token")).expect("token row");
  assert_eq!(cookie_row["current"], json!(true), "{items:?}");
  assert_eq!(token_row["current"], json!(false), "{items:?}");
  for field in ["id", "created_at", "last_used_at", "address", "user_agent", "current"]
    {
    assert!(!cookie_row[field].is_null(), "missing {field}: {cookie_row}");
    assert!(!token_row[field].is_null(), "missing {field}: {token_row}");
    }
  assert_eq!(cookie_row["address"], json!("127.0.0.1"), "{cookie_row}");
  assert_eq!(cookie_row["user_agent"].as_str().expect("agent").len(), 256, "cut at 256 octets: {}", cookie_row["user_agent"]);
  let now = unix_ms();
  assert!((epoch_ms(token_row["created_at"].as_str().expect("created_at")) - now).abs() < 60_000, "{}", token_row["created_at"]);
  assert!((epoch_ms(cookie_row["last_used_at"].as_str().expect("last_used_at")) - now).abs() < 60_000, "{}", cookie_row["last_used_at"]);
  // The token caller sees the same two rows, and only its family is current.
  let items = list(&app, Some(&access), None).await;
  assert_eq!(items.len(), 2, "{items:?}");
  assert_eq!(row_of(&items, token_row["id"].as_str().expect("id"))["current"], json!(true), "{items:?}");
  assert_eq!(row_of(&items, cookie_row["id"].as_str().expect("id"))["current"], json!(false), "{items:?}");
  }

#[tokio::test]
async fn sessions_list_refresh_updates_last_used_at()
  {
  let (_temp, app, _auth) = lab().await;
  let (access, refresh) = signup(&app, "vera", "vera-pass-01").await;
  let items = list(&app, Some(&access), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  let before = epoch_ms(items[0]["last_used_at"].as_str().expect("last_used_at"));
  // A second sign-in would make a second family; a refresh stays one row.
  tokio::time::sleep(Duration::from_millis(1100)).await;
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": refresh})), None).await;
  assert_eq!(rotated.status, 200, "{}", rotated.body);
  let renewed = rotated.body["access_token"].as_str().expect("access_token").to_string();
  let items = list(&app, Some(&renewed), None).await;
  assert_eq!(items.len(), 1, "still one row per family: {items:?}");
  let after = epoch_ms(items[0]["last_used_at"].as_str().expect("last_used_at"));
  assert!(after > before, "the refresh raised last_used_at: {before} -> {after}");
  // The refreshed token is the current one.
  assert_eq!(items[0]["current"], json!(true), "{items:?}");
  }

#[tokio::test]
async fn sessions_delete_token_family_revokes_access_at_once()
  {
  let (_temp, app, _auth) = lab().await;
  let (first, first_refresh) = signup(&app, "vera", "vera-pass-01").await;
  let (second, _second_refresh) = login_pair(&app, "vera", "vera-pass-01").await;
  let items = list(&app, Some(&second), None).await;
  assert_eq!(items.len(), 2, "{items:?}");
  let doomed = items.iter().find(|row| row["kind"] == json!("token") && row["current"] == json!(false)).expect("the other family")["id"].as_str().expect("id").to_string();
  // The normal path first: the first token reads.
  let me = req(&app, "GET", "/api/v2/me", None, Some(&first)).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let deleted = req(&app, "DELETE", &format!("/api/v2/me/sessions/{doomed}"), None, Some(&second)).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  // The deleted family's access token stops working at once.
  let refused = req(&app, "GET", "/api/v2/me", None, Some(&first)).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  // Its refresh token is refused too.
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": first_refresh})), None).await;
  assert_eq!(rotated.status, 401, "{}", rotated.body);
  // The other family still works.
  let kept = req(&app, "GET", "/api/v2/me", None, Some(&second)).await;
  assert_eq!(kept.status, 200, "{}", kept.body);
  let items = list(&app, Some(&second), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  }

#[tokio::test]
async fn sessions_delete_cookie_session()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let cookie = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let other = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 2, "{items:?}");
  let doomed = items.iter().find(|row| row["current"] == json!(false)).expect("the other session")["id"].as_str().expect("id").to_string();
  // The normal path first: both cookies read.
  let me = cookie_req(&app, "GET", "/api/v2/me", None, &other).await;
  assert_eq!(me.status, 200, "{}", me.body);
  // The caller deletes the other session (its own stays).
  let deleted = cookie_req(&app, "DELETE", &format!("/api/v2/me/sessions/{doomed}"), None, &cookie).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  // The deleted session's cookie gets 401 on the next request.
  let dropped = cookie_req(&app, "GET", "/api/v2/me", None, &other).await;
  assert_eq!(dropped.status, 401, "{}", dropped.body);
  // The caller's own session still works.
  let kept = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(kept.status, 200, "{}", kept.body);
  }

/// Deleting the caller's own current session is allowed and behaves like
/// `auth.logout`: the answer clears the cookie.
#[tokio::test]
async fn sessions_delete_current_cookie_is_logout()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let cookie = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 1, "{items:?}");
  let id = items[0]["id"].as_str().expect("id").to_string();
  assert_eq!(items[0]["current"], json!(true), "{items:?}");
  let deleted = cookie_req(&app, "DELETE", &format!("/api/v2/me/sessions/{id}"), None, &cookie).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  let cleared = deleted.set_cookie.as_deref().expect("clearing cookie");
  assert!(cleared.starts_with("ovms_session="), "{cleared}");
  let dropped = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(dropped.status, 401, "{}", dropped.body);
  }

#[tokio::test]
async fn sessions_delete_other_users_id_is_404()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let (wren_access, _wren_refresh) = signup(&app, "wren", "wren-pass-01").await;
  let (_wren_second, _wren_second_refresh) = login_pair(&app, "wren", "wren-pass-01").await;
  let items = list(&app, Some(&wren_access), None).await;
  assert_eq!(items.len(), 2, "{items:?}");
  let doomed = items.iter().find(|row| row["current"] == json!(false)).expect("the other family")["id"].as_str().expect("id").to_string();
  // The normal path first: wren deletes her own session by that id.
  let own = req(&app, "DELETE", &format!("/api/v2/me/sessions/{doomed}"), None, Some(&wren_access)).await;
  assert_eq!(own.status, 204, "{}", own.body);
  // Vera, a different user, offers the same id: 404, like an unknown one.
  let (vera_access, _vera_refresh) = login_pair(&app, "vera", "vera-pass-01").await;
  let refused = req(&app, "DELETE", &format!("/api/v2/me/sessions/{doomed}"), None, Some(&vera_access)).await;
  assert_eq!(refused.status, 404, "{}", refused.body);
  assert_eq!(refused.body["code"], json!("not_found"), "{}", refused.body);
  }

#[tokio::test]
async fn sessions_delete_unknown_id_is_404()
  {
  let (_temp, app, _auth) = lab().await;
  let (_first, _first_refresh) = signup(&app, "vera", "vera-pass-01").await;
  let (second, _second_refresh) = login_pair(&app, "vera", "vera-pass-01").await;
  let items = list(&app, Some(&second), None).await;
  assert_eq!(items.len(), 2, "{items:?}");
  // The normal path first: the real id deletes.
  let own = req(&app, "DELETE", &format!("/api/v2/me/sessions/{}", items.iter().find(|row| row["current"] == json!(false)).expect("the other family")["id"].as_str().expect("id")), None, Some(&second)).await;
  assert_eq!(own.status, 204, "{}", own.body);
  // An unknown id is the same 404 (the surviving session asks).
  let refused = req(&app, "DELETE", "/api/v2/me/sessions/t_00000000-0000-0000-0000-000000000000", None, Some(&second)).await;
  assert_eq!(refused.status, 404, "{}", refused.body);
  assert_eq!(refused.body["code"], json!("not_found"), "{}", refused.body);
  // So is a malformed id.
  let refused = req(&app, "DELETE", "/api/v2/me/sessions/nonsense", None, Some(&second)).await;
  assert_eq!(refused.status, 404, "{}", refused.body);
  }

#[tokio::test]
async fn sessions_delete_api_key_forbidden()
  {
  let (_temp, app, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  let created = req(&app, "POST", "/api/v2/me/keys", Some(json!({"name": "test", "permissions": ["read"]})), Some(&access)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let key = created.body["key"].as_str().expect("key").to_string();
  // The normal path first: a read key lists the sessions.
  let items = list(&app, Some(&key), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  assert_eq!(items[0]["current"], json!(false), "an API key has no current row: {items:?}");
  // The delete refuses an API key with 403 forbidden.
  let refused = req(&app, "DELETE", &format!("/api/v2/me/sessions/{}", items[0]["id"].as_str().expect("id")), None, Some(&key)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], json!("forbidden"), "{}", refused.body);
  // The session survives.
  let items = list(&app, Some(&key), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  }

/// Round A5-4: `me.delete` carries the same `Set-Cookie` clear header
/// `me.sessions.delete` sends when the caller deletes their own cookie
/// session (SPEC §9.1). The normal path first: the cookie caller reads
/// `me`, then deletes the account, and the cookie no longer reads.
#[tokio::test]
async fn me_delete_clears_session_cookie()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let cookie = cookie_login(&app, "vera", "vera-pass-01", None).await;
  // The normal path: a fresh cookie sign-in passes the recent
  // re-authentication and reads `me`.
  let me = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let deleted = cookie_req(&app, "DELETE", "/api/v2/me", None, &cookie).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  let cleared = deleted.set_cookie.as_deref().expect("clearing cookie");
  assert!(cleared.starts_with("ovms_session="), "{cleared}");
  assert!(cleared.contains("Max-Age=0"), "{cleared}");
  // The account is gone, so the cookie no longer reads.
  let dropped = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(dropped.status, 401, "{}", dropped.body);
  }

/// A token caller deleting the account gets no cookie header at all.
#[tokio::test]
async fn me_delete_token_caller_gets_no_cookie()
  {
  let (_temp, app, _auth) = lab().await;
  let (access, _refresh) = signup(&app, "vera", "vera-pass-01").await;
  let deleted = req(&app, "DELETE", "/api/v2/me", None, Some(&access)).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  assert!(deleted.set_cookie.is_none(), "a token caller gets no Set-Cookie: {:?}", deleted.set_cookie);
  }

/// SPEC §9.2: `auth.logout` with a Bearer token revokes that token's whole
/// refresh family — the rows are deleted and the `sid` joins the revocation
/// set, so the family's other access tokens stop at once. This is the same
/// answer `me.sessions.delete` gives for that session.
#[tokio::test]
async fn bearer_logout_revokes_refresh_family()
  {
  let (_temp, app, auth) = lab().await;
  let (access, refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path first: the token reads, and its family is the `t_` row.
  let me = req(&app, "GET", "/api/v2/me", None, Some(&access)).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let items = list(&app, Some(&access), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  let family = items[0]["id"].as_str().expect("id").strip_prefix("t_").expect("family id").to_string();
  // The logout carries the Bearer token and no body.
  let out = req(&app, "POST", "/api/v2/auth/logout", None, Some(&access)).await;
  assert_eq!(out.status, 204, "{}", out.body);
  // The access token is dead (its `jti` was revoked).
  let refused = req(&app, "GET", "/api/v2/me", None, Some(&access)).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  // The family is deleted: the refresh token is refused too.
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": refresh})), None).await;
  assert_eq!(rotated.status, 401, "{}", rotated.body);
  // The `sid` is in the revocation set: a freshly minted access token
  // carrying the same family id is refused at once.
  let minted = auth.issue_jwt_for("vera", "read command vehicle", Some(&family), Some(unix_ms() / 1000)).expect("minted token").expose().to_string();
  let stopped = req(&app, "GET", "/api/v2/me", None, Some(&minted)).await;
  assert_eq!(stopped.status, 401, "the revoked family's sid must refuse a fresh access token: {}", stopped.body);
  }

/// SPEC §9.2: reusing a refresh token that has already been rotated revokes
/// the whole family, and its `sid` joins the revocation set, so the
/// family's live access tokens stop at once instead of riding out their
/// 15 minutes.
#[tokio::test]
async fn refresh_reuse_stops_family_access_tokens()
  {
  let (_temp, app, auth) = lab().await;
  let (first, first_refresh) = signup(&app, "vera", "vera-pass-01").await;
  // The normal path first: the token reads, then rotates once.
  let me = req(&app, "GET", "/api/v2/me", None, Some(&first)).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let items = list(&app, Some(&first), None).await;
  assert_eq!(items.len(), 1, "{items:?}");
  let family = items[0]["id"].as_str().expect("id").strip_prefix("t_").expect("family id").to_string();
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": first_refresh})), None).await;
  assert_eq!(rotated.status, 200, "{}", rotated.body);
  let second = rotated.body["access_token"].as_str().expect("access_token").to_string();
  let kept = req(&app, "GET", "/api/v2/me", None, Some(&second)).await;
  assert_eq!(kept.status, 200, "{}", kept.body);
  // The replay: the old refresh token is presented again.
  let replay = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": first_refresh})), None).await;
  assert_eq!(replay.status, 401, "{}", replay.body);
  assert_eq!(replay.body["code"], "invalid_token");
  // Both access tokens of the family stop at once.
  for token in [&first, &second]
    {
    let refused = req(&app, "GET", "/api/v2/me", None, Some(token)).await;
    assert_eq!(refused.status, 401, "{token}: {}", refused.body);
    }
  // And a freshly minted token for the same family is refused too.
  let minted = auth.issue_jwt_for("vera", "read command vehicle", Some(&family), Some(unix_ms() / 1000)).expect("minted token").expose().to_string();
  let stopped = req(&app, "GET", "/api/v2/me", None, Some(&minted)).await;
  assert_eq!(stopped.status, 401, "the reused family's sid must refuse a fresh access token: {}", stopped.body);
  }

/// SPEC §25 decision 20: `me.sessions.delete` of ANOTHER cookie session
/// never sends `Set-Cookie` — only deleting the caller's own cookie session
/// clears `ovms_session`. The browser keeps its cookie and the session
/// keeps working.
#[tokio::test]
async fn deleting_another_session_keeps_the_cookie()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let cookie = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let other = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 2, "{items:?}");
  let doomed = items.iter().find(|row| row["current"] == json!(false)).expect("the other session")["id"].as_str().expect("id").to_string();
  // The normal path first: both cookies read.
  let me = cookie_req(&app, "GET", "/api/v2/me", None, &other).await;
  assert_eq!(me.status, 200, "{}", me.body);
  // The caller deletes the other session from their own browser.
  let deleted = cookie_req(&app, "DELETE", &format!("/api/v2/me/sessions/{doomed}"), None, &cookie).await;
  assert_eq!(deleted.status, 204, "{}", deleted.body);
  assert!(deleted.set_cookie.is_none(), "deleting another session must not clear the caller's cookie: {:?}", deleted.set_cookie);
  // The deleted session is gone; the caller's own session still reads.
  let dropped = cookie_req(&app, "GET", "/api/v2/me", None, &other).await;
  assert_eq!(dropped.status, 401, "{}", dropped.body);
  let kept = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(kept.status, 200, "{}", kept.body);
  }

/// SPEC §25 decision 21: `me.sessions.deleteOthers` revokes every session
/// of the caller except the current one, never sends `Set-Cookie`, and
/// answers `204` also when there was no other session.
#[tokio::test]
async fn sign_out_others_keeps_current()
  {
  let (_temp, app, _auth) = lab().await;
  register(&app, "vera", "vera-pass-01").await;
  let cookie = cookie_login(&app, "vera", "vera-pass-01", None).await;
  let (first, first_refresh) = login_pair(&app, "vera", "vera-pass-01").await;
  let (second, _second_refresh) = login_pair(&app, "vera", "vera-pass-01").await;
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 3, "{items:?}");
  // The normal path first: the other sessions read.
  let me = req(&app, "GET", "/api/v2/me", None, Some(&first)).await;
  assert_eq!(me.status, 200, "{}", me.body);
  let out = cookie_req(&app, "POST", "/api/v2/me/sessions/sign-out-others", None, &cookie).await;
  assert_eq!(out.status, 204, "{}", out.body);
  assert!(out.set_cookie.is_none(), "sign-out-others never sends Set-Cookie: {:?}", out.set_cookie);
  // The current session stays, the others are gone.
  let kept = cookie_req(&app, "GET", "/api/v2/me", None, &cookie).await;
  assert_eq!(kept.status, 200, "{}", kept.body);
  let items = list(&app, None, Some(&cookie)).await;
  assert_eq!(items.len(), 1, "{items:?}");
  assert_eq!(items[0]["current"], json!(true), "{items:?}");
  // The revoked families' access tokens and refresh tokens stop at once.
  let refused = req(&app, "GET", "/api/v2/me", None, Some(&first)).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  let refused = req(&app, "GET", "/api/v2/me", None, Some(&second)).await;
  assert_eq!(refused.status, 401, "{}", refused.body);
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": first_refresh})), None).await;
  assert_eq!(rotated.status, 401, "{}", rotated.body);
  // A second call answers 204 as well: there was nothing left to revoke.
  let again = cookie_req(&app, "POST", "/api/v2/me/sessions/sign-out-others", None, &cookie).await;
  assert_eq!(again.status, 204, "{}", again.body);
  }
