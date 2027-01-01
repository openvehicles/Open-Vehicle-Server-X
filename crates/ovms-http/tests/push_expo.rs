// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Phone push registration over HTTP v2 (SPEC §33.1). Expo registration
//! needs no mail, a repeat keeps the id, a grantee is 404, an admin who
//! is not the owner and a cookie session are 403, logout and sign-out of
//! others delete the session's rows, an API key delete drops its rows,
//! and the per-user minute limit answers 429 with Retry-After.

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

/// The settings snapshot for the Expo registration suite.
fn snapshot(limit: u64) -> HttpSnapshot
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
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    push_registrations_per_minute_per_user: limit,
    }
  }

/// Starts the lab. `mail_on` selects a sink mailer; otherwise mail is off.
async fn lab(mail_on: bool, limit: u64) -> (Temp, App, CoreStore, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-push-expo-{}-{n}", std::process::id()));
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
    transport: if mail_on { TransportKind::Sink } else { TransportKind::Smtp },
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: TlsKind::None,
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
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let app = router(Arc::new(Fixed(snapshot(limit))), false, services);
  (Temp(dir), app, store, auth)
  }

struct Hit
  {
  status: u16,
  body: Value,
  retry_after: Option<String>,
  set_cookie: Option<String>,
  }

/// One request against the router.
struct Call<'a>
  {
  method: &'a str,
  path: String,
  body: Option<Value>,
  token: Option<&'a str>,
  cookie: Option<&'a str>,
  origin: bool,
  }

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
    builder = builder.header(http::header::ORIGIN, "https://ovms.test");
    }
  let request = match call.body
    {
    Some(body) => builder.header(http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).expect("request"),
    None => builder.body(axum::body::Body::empty()).expect("request"),
    };
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let retry_after = response.headers().get(http::header::RETRY_AFTER).and_then(|value| value.to_str().ok()).map(str::to_string);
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
    retry_after,
    set_cookie,
    }
  }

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
    }).await
  }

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
    }).await
  }

fn cookie_of(hit: &Hit) -> String
  {
  let header = hit.set_cookie.as_deref().expect("set cookie");
  let value = header.split(';').next().expect("pair");
  value.strip_prefix("ovms_session=").expect("session cookie").to_string()
  }

async fn register(app: &App, username: &str, password: &str)
  {
  let registered = req(app, "POST", "/api/v2/auth/register", Some(json!({"username": username, "password": password, "email": format!("{username}@example.test")})), None).await;
  assert_eq!(registered.status, 201, "{}", registered.body);
  }

async fn login_pair(app: &App, username: &str, password: &str) -> (String, String)
  {
  let signed = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let access = signed.body["access_token"].as_str().expect("access_token").to_string();
  let refresh = signed.body["refresh_token"].as_str().expect("refresh_token").to_string();
  (access, refresh)
  }

async fn cookie_login(app: &App, username: &str, password: &str) -> String
  {
  let signed = send(app, Call
    {
    method: "POST",
    path: "/api/v2/auth/login".to_string(),
    body: Some(json!({"username": username, "password": password, "session": true})),
    token: None,
    cookie: None,
    origin: false,
    }).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  cookie_of(&signed)
  }

/// Bootstrap admin, password changed, then a regular owner with a car.
async fn owner_ready(app: &App, temp: &Temp) -> (String, String)
  {
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let login = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": password})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let token = login.body["access_token"].as_str().expect("access").to_string();
  let changed = req(app, "PUT", "/api/v2/me/password", Some(json!({"current_password": password, "new_password": "changed-pass-1"})), Some(&token)).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  let login = req(app, "POST", "/api/v2/auth/login", Some(json!({"username": "admin", "password": "changed-pass-1"})), None).await;
  assert_eq!(login.status, 200, "{}", login.body);
  let admin = login.body["access_token"].as_str().expect("access").to_string();
  register(app, "driver", "driver-pass-1").await;
  let car = req(app, "POST", "/api/v2/vehicles", Some(json!({"id": "CAR1", "name": "First", "username": "driver"})), Some(&admin)).await;
  assert_eq!(car.status, 201, "{}", car.body);
  let (owner, _) = login_pair(app, "driver", "driver-pass-1").await;
  (admin, owner)
  }

fn expo_body(app_id: &str, token: &str) -> Value
  {
  json!(
    {
    "type": "expo",
    "value": token,
    "app_id": app_id,
    "name": "Mark's iPhone",
    "types": ["alert", "error"],
    })
  }

/// SPEC §33.1: Expo registration works without `[mail]`; mail still
/// answers `feature_disabled`.
#[tokio::test]
async fn expo_registration_needs_no_mail_config()
  {
  let (temp, app, store, _auth) = lab(false, 60).await;
  let (_admin, owner) = owner_ready(&app, &temp).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-1", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert_eq!(created.body["type"], "expo", "{}", created.body);
  assert_eq!(created.body["name"], "Mark's iPhone", "{}", created.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].via.as_deref(), Some("http-v2"));
  let mail = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "mail", "value": "box@example.test"})), Some(&owner)).await;
  assert_eq!(mail.status, 404, "{}", mail.body);
  assert_eq!(mail.body["code"], "feature_disabled", "{}", mail.body);
  drop(temp);
  }

/// SPEC §33.1: the first call is 201; a repeat is 200 with the same id
/// and one row, and the new token is stored.
#[tokio::test]
async fn expo_registration_repeat_keeps_the_id()
  {
  let (temp, app, store, _auth) = lab(true, 60).await;
  let (_admin, owner) = owner_ready(&app, &temp).await;
  let first = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-1", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(first.status, 201, "{}", first.body);
  let id = first.body["id"].as_str().expect("id").to_string();
  let second = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-1"})), Some(&owner)).await;
  assert_eq!(second.status, 200, "{}", second.body);
  assert_eq!(second.body["id"], id, "{}", second.body);
  assert!(second.body.get("name").is_none(), "a repeat without name clears it: {}", second.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].token, "ExpoPushToken[eeeeffff00001111]");
  assert_eq!(rows[0].name, None);
  drop(temp);
  }

/// SPEC §33.1: a grantee is 404; an admin who is not the owner and a
/// cookie session are 403. The owner's token session is the normal path.
#[tokio::test]
async fn expo_registration_is_refused_for_grantee_admin_and_cookie()
  {
  let (temp, app, _store, _auth) = lab(true, 60).await;
  let (admin, owner) = owner_ready(&app, &temp).await;
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-1", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  register(&app, "reader", "reader-pass-1").await;
  let grant = req(&app, "POST", "/api/v2/vehicles/CAR1/grants", Some(json!({"grantee": "reader", "perms": "read", "expires_at": "2027-01-15T00:00:00Z"})), Some(&owner)).await;
  assert_eq!(grant.status, 201, "{}", grant.body);
  let (reader, _) = login_pair(&app, "reader", "reader-pass-1").await;
  let refused = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-2", "ExponentPushToken[1111222233334444]")), Some(&reader)).await;
  assert_eq!(refused.status, 404, "{}", refused.body);
  assert_eq!(refused.body["code"], "not_found", "{}", refused.body);
  let admin_try = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-3", "ExponentPushToken[5555666677778888]")), Some(&admin)).await;
  assert_eq!(admin_try.status, 403, "{}", admin_try.body);
  assert_eq!(admin_try.body["code"], "forbidden", "{}", admin_try.body);
  let cookie = cookie_login(&app, "driver", "driver-pass-1").await;
  let cookie_try = cookie_req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-4", "ExponentPushToken[9999aaaabbbbcccc]")), &cookie).await;
  assert_eq!(cookie_try.status, 403, "{}", cookie_try.body);
  assert_eq!(cookie_try.body["code"], "forbidden", "{}", cookie_try.body);
  drop(temp);
  }

/// SPEC §33.1: `auth.logout` deletes the phone registration of its `sid`
/// and leaves another session's row.
#[tokio::test]
async fn logout_deletes_the_phone_registration()
  {
  let (temp, app, store, _auth) = lab(true, 60).await;
  let (_admin, first) = owner_ready(&app, &temp).await;
  let (second, _) = login_pair(&app, "driver", "driver-pass-1").await;
  let a = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-a", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&first)).await;
  assert_eq!(a.status, 201, "{}", a.body);
  let b = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-b", "ExponentPushToken[eeeeffff00001111]")), Some(&second)).await;
  assert_eq!(b.status, 201, "{}", b.body);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 2);
  let out = req(&app, "POST", "/api/v2/auth/logout", None, Some(&first)).await;
  assert_eq!(out.status, 204, "{}", out.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].app_id, "phone-b");
  drop(temp);
  }

/// SPEC §33.1: `me.sessions.deleteOthers` deletes every row whose `sid`
/// is not the current one, including a family that no longer exists.
#[tokio::test]
async fn sign_out_others_deletes_rows_of_expired_sessions()
  {
  let (temp, app, store, auth) = lab(true, 60).await;
  let (_admin, first) = owner_ready(&app, &temp).await;
  let (second, _) = login_pair(&app, "driver", "driver-pass-1").await;
  let a = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-a", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&first)).await;
  assert_eq!(a.status, 201, "{}", a.body);
  let b = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-b", "ExponentPushToken[eeeeffff00001111]")), Some(&second)).await;
  assert_eq!(b.status, 201, "{}", b.body);
  let sid = store.list_push("CAR1").await.expect("rows").into_iter().find(|row| row.app_id == "phone-a").and_then(|row| row.sid).expect("sid");
  let user = store.get_user_by_username("driver").await.expect("driver");
  store.delete_refresh_family(user.id, &sid).await.expect("drop family");
  let listed = req(&app, "GET", "/api/v2/me/sessions", None, Some(&second)).await;
  assert_eq!(listed.status, 200, "{}", listed.body);
  let ids: Vec<String> = listed.body["items"].as_array().expect("items").iter().filter_map(|row| row["id"].as_str().map(str::to_string)).collect();
  assert!(!ids.iter().any(|id| id == &format!("t_{sid}")), "the expired family is gone from the list: {ids:?}");
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 2, "the registration of the expired session is still there");
  let out = req(&app, "POST", "/api/v2/me/sessions/sign-out-others", None, Some(&second)).await;
  assert_eq!(out.status, 204, "{}", out.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].app_id, "phone-b");
  let _ = auth;
  drop(temp);
  }

/// SPEC §33.1: deleting an API key deletes the rows that carry its id.
#[tokio::test]
async fn api_key_delete_deletes_its_registrations()
  {
  let (temp, app, store, auth) = lab(true, 60).await;
  let (_admin, owner) = owner_ready(&app, &temp).await;
  let session_row = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-session", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(session_row.status, 201, "{}", session_row.body);
  // Only an admin can mint a `push` key over HTTP (SPEC §8.5). The test
  // mints one for the owner through the auth service, which is the same
  // row `me.keys.delete` later removes.
  let driver = store.get_user_by_username("driver").await.expect("driver");
  let (key_id, secret) = auth.create_api_key(driver.id, "phone", &["push".to_string()]).await.expect("key");
  let secret = secret.expose().to_string();
  let keyed = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-key", "ExponentPushToken[eeeeffff00001111]")), Some(&secret)).await;
  assert_eq!(keyed.status, 201, "{}", keyed.body);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 2);
  let gone = req(&app, "DELETE", &format!("/api/v2/me/keys/{key_id}"), None, Some(&owner)).await;
  assert_eq!(gone.status, 204, "{}", gone.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].app_id, "phone-session");
  drop(temp);
  }

/// SPEC §33.1: over `[limits] push_registrations_per_minute_per_user` the
/// answer is 429 with Retry-After. The first call is the normal path.
#[tokio::test]
async fn limit_push_registrations_per_minute_per_user()
  {
  let (temp, app, store, _auth) = lab(true, 1).await;
  let (_admin, owner) = owner_ready(&app, &temp).await;
  let first = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-1", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(first.status, 201, "{}", first.body);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 1);
  let second = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-2", "ExponentPushToken[eeeeffff00001111]")), Some(&owner)).await;
  assert_eq!(second.status, 429, "{}", second.body);
  assert_eq!(second.body["code"], "rate_limited", "{}", second.body);
  assert!(second.retry_after.as_deref().is_some_and(|text| text.parse::<u64>().is_ok()), "Retry-After is set: {:?}", second.retry_after);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 1);
  drop(temp);
  }

/// The first field error pointer of a problem answer.
fn pointer_of(hit: &Hit) -> String
  {
  hit.body["errors"][0]["pointer"].as_str().unwrap_or_default().to_string()
  }

/// SPEC §33.1: a bad `value`, `app_id` or `name` answers `400` `validation`
/// with the pointer of the member, never the store's `503`. The normal path
/// runs first. An empty `name` counts as absent.
#[tokio::test]
async fn expo_registration_bad_input_has_a_pointer()
  {
  let (temp, app, store, _auth) = lab(true, 60).await;
  let (_admin, owner) = owner_ready(&app, &temp).await;
  let good = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-ok", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&owner)).await;
  assert_eq!(good.status, 201, "{}", good.body);
  let long_token = format!("ExponentPushToken[{}]", "x".repeat(512));
  let too_long = format!("ExponentPushToken[{}]", "x".repeat(513));
  let long_name = "n".repeat(65);
  let cases: &[(Value, &str)] = &[
    (json!({"type": "expo", "value": "not-a-token", "app_id": "phone-1"}), "/value"),
    (json!({"type": "expo", "value": long_token, "app_id": "phone-1"}), "/value"),
    (json!({"type": "expo", "value": too_long, "app_id": "phone-1"}), "/value"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": ""}), "/app_id"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "mail:box@example.test"}), "/app_id"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": format!("bad{}", '\u{7}')}), "/app_id"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-2", "name": long_name}), "/name"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-2", "name": format!("bad{}", '\u{7}')}), "/name"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-2", "types": ["alert", "nope"]}), "/types"),
    (json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-2", "types": ["alert", "alert"]}), "/types"),
    ];
  for (body, pointer) in cases
    {
    let hit = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(body.clone()), Some(&owner)).await;
    assert_eq!(hit.status, 400, "{body}: {}", hit.body);
    assert_eq!(hit.body["code"], "validation", "{body}: {}", hit.body);
    assert_eq!(pointer_of(&hit), *pointer, "{body}: {}", hit.body);
    }
  // An empty `name` counts as absent: the registration answers and stores none.
  let empty = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(json!({"type": "expo", "value": "ExpoPushToken[eeeeffff00001111]", "app_id": "phone-2", "name": ""})), Some(&owner)).await;
  assert_eq!(empty.status, 201, "{}", empty.body);
  assert!(empty.body.get("name").is_none(), "{}", empty.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 2);
  assert_eq!(rows.iter().find(|row| row.app_id == "phone-2").expect("row").name, None);
  drop(temp);
  }

/// SPEC §33.1: `me.sessions.delete` and `user.sessions.delete` delete the
/// phone registrations of the session they revoke.
#[tokio::test]
async fn session_delete_deletes_the_phone_registration()
  {
  let (temp, app, store, _auth) = lab(true, 60).await;
  let (admin, first) = owner_ready(&app, &temp).await;
  let (second, _) = login_pair(&app, "driver", "driver-pass-1").await;
  let a = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-a", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&first)).await;
  assert_eq!(a.status, 201, "{}", a.body);
  let b = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-b", "ExponentPushToken[eeeeffff00001111]")), Some(&second)).await;
  assert_eq!(b.status, 201, "{}", b.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  let sid_a = rows.iter().find(|row| row.app_id == "phone-a").and_then(|row| row.sid.clone()).expect("sid");
  let sid_b = rows.iter().find(|row| row.app_id == "phone-b").and_then(|row| row.sid.clone()).expect("sid");
  // The normal path: the other registration is still there before either delete.
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 2);
  // `me.sessions.delete`: the caller revokes the first session.
  let gone = req(&app, "DELETE", &format!("/api/v2/me/sessions/t_{sid_a}"), None, Some(&second)).await;
  assert_eq!(gone.status, 204, "{}", gone.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].app_id, "phone-b");
  // `user.sessions.delete`: the admin revokes the second session.
  let gone = req(&app, "DELETE", &format!("/api/v2/users/driver/sessions/t_{sid_b}"), None, Some(&admin)).await;
  assert_eq!(gone.status, 204, "{}", gone.body);
  assert!(store.list_push("CAR1").await.expect("rows").is_empty());
  drop(temp);
  }

/// SPEC §33.1: reuse of a rotated refresh token revokes the family and
/// deletes its phone registrations.
#[tokio::test]
async fn refresh_reuse_deletes_the_phone_registration()
  {
  let (temp, app, store, _auth) = lab(true, 60).await;
  let (_admin, _owner) = owner_ready(&app, &temp).await;
  let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "driver", "password": "driver-pass-1"})), None).await;
  assert_eq!(signed.status, 200, "{}", signed.body);
  let access = signed.body["access_token"].as_str().expect("access").to_string();
  let refresh = signed.body["refresh_token"].as_str().expect("refresh").to_string();
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-1", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&access)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 1);
  // The normal rotation: the family stays, the registration stays.
  let rotated = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": refresh})), None).await;
  assert_eq!(rotated.status, 200, "{}", rotated.body);
  assert_eq!(store.list_push("CAR1").await.expect("rows").len(), 1);
  // The replay of the rotated token revokes the family: the registration
  // made by that family goes with it.
  let replay = req(&app, "POST", "/api/v2/auth/refresh", Some(json!({"refresh_token": refresh})), None).await;
  assert_eq!(replay.status, 401, "{}", replay.body);
  assert!(store.list_push("CAR1").await.expect("rows").is_empty());
  drop(temp);
  }

/// SPEC §33.1: an Expo registration needs an API key with the `push`
/// permission. A key without it is `403` `forbidden`.
#[tokio::test]
async fn expo_registration_needs_the_push_permission()
  {
  let (temp, app, store, auth) = lab(true, 60).await;
  let (_admin, _owner) = owner_ready(&app, &temp).await;
  let driver = store.get_user_by_username("driver").await.expect("driver");
  let (_push_id, push_secret) = auth.create_api_key(driver.id, "push-phone", &["push".to_string()]).await.expect("push key");
  let push_secret = push_secret.expose().to_string();
  // The normal path: a key with `push` registers.
  let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-key", "ExponentPushToken[aaaabbbbccccdddd]")), Some(&push_secret)).await;
  assert_eq!(created.status, 201, "{}", created.body);
  let (_read_id, read_secret) = auth.create_api_key(driver.id, "read-phone", &["read".to_string()]).await.expect("read key");
  let read_secret = read_secret.expose().to_string();
  let refused = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body("phone-2", "ExponentPushToken[eeeeffff00001111]")), Some(&read_secret)).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "insufficient_scope", "{}", refused.body);
  let rows = store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].app_id, "phone-key");
  drop(temp);
  }

/// SPEC §33.1: a registration whose save lands after its session was
/// revoked is removed again, and the caller is answered `401`. The session
/// delete and the save run side by side, as they do in production; either
/// way no registration of the revoked session survives.
#[tokio::test]
async fn registration_after_a_revoked_session_is_removed()
  {
  let (temp, app, store, auth) = lab(true, 0).await;
  let (_admin, _owner) = owner_ready(&app, &temp).await;
  for attempt in 0..40_u32
    {
    let signed = req(&app, "POST", "/api/v2/auth/login", Some(json!({"username": "driver", "password": "driver-pass-1"})), None).await;
    assert_eq!(signed.status, 200, "{}", signed.body);
    let access = signed.body["access_token"].as_str().expect("access").to_string();
    // The normal path: the first registration of the session is saved.
    let created = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body(&format!("phone-{attempt}"), "ExponentPushToken[aaaabbbbccccdddd]")), Some(&access)).await;
    assert_eq!(created.status, 201, "{}", created.body);
    let sid = store.list_push("CAR1").await.expect("rows").into_iter().find(|row| row.app_id == format!("phone-{attempt}")).and_then(|row| row.sid).expect("sid");
    let user = store.get_user_by_username("driver").await.expect("driver");
    // The session delete of `revoke_session`: the family row, the
    // revocation of the `sid`, and the registrations of the family.
    let store_for_task = store.clone();
    let auth_for_task = auth.clone();
    let sid_for_task = sid.clone();
    let revoke = tokio::spawn(async move
      {
      for _ in 0..20
        {
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        }
      let _ = store_for_task.delete_refresh_family(user.id, &sid_for_task).await;
      auth_for_task.revoke_family_access(&sid_for_task);
      let _ = store_for_task.delete_push_by_sid(&sid_for_task).await;
      });
    // A registration of the same session, still holding the access token
    // that passed authentication before the delete.
    let again = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body(&format!("again-{attempt}"), "ExponentPushToken[eeeeffff00001111]")), Some(&access)).await;
    assert!(matches!(again.status, 201 | 401), "{attempt}: {}", again.body);
    revoke.await.expect("revoke task");
    // The `sid` is revoked from here on: a registration with the same
    // token is refused at once.
    let refused = req(&app, "POST", "/api/v2/vehicles/CAR1/push", Some(expo_body(&format!("late-{attempt}"), "ExponentPushToken[eeeeffff00001111]")), Some(&access)).await;
    assert_eq!(refused.status, 401, "{attempt}: {}", refused.body);
    // No registration of the revoked session survives.
    let left = store.list_push("CAR1").await.expect("rows").into_iter().filter(|row| row.sid.as_deref() == Some(sid.as_str())).count();
    assert_eq!(left, 0, "{attempt}: a registration of the revoked session survived");
    }
  drop(temp);
  }
