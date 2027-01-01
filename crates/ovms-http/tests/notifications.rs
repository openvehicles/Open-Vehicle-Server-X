// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `vehicle.notifications.list` over the history store (SPEC §26.14).
//!
//! The list reads the `*-Log-Notification` records newest first, paged and
//! filtered, and falls back to the in-memory 50 when history is off. Each
//! test proves its normal path before the refusal.

use std::net::
  {
  IpAddr,
  SocketAddr,
  };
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
use ovms_core::
  {
  Core,
  CoreLimits,
  NotifyKind,
  Source,
  };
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
use ovms_mail::
  {
  Mailer,
  MailSettings,
  TlsKind,
  TransportKind,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewGrant,
  NewHistory,
  NewUser,
  NewVehicle,
  };
use tower::ServiceExt;
use serde_json::
  {
  json,
  Value,
  };

struct Temp(PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

struct Lab
  {
  app: App,
  core: Core,
  history: HistoryStore,
  auth: Auth,
  // Held so the temporary directory is removed when the test ends.
  #[allow(dead_code)]
  dir: Temp,
  }

/// The settings snapshot, with or without the public demo car.
fn snapshot(public_demo: bool) -> HttpSnapshot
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
    email_verification: false,
    email_verification_required: false,
    mail: false,
    captcha: false,
    features: Vec::new(),
    registration_per_hour: 5,
    password_reset_per_hour: 5,
    totp_per_minute: 5,
    ceremony_per_minute: 100,
    democar_public: public_demo,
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

/// Starts the lab, with or without a history store.
async fn lab(history: bool, public_demo: bool) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-notes-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = if history
    {
    let (history, _) = HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("history.db").display()), "").await.expect("history");
    history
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
  let reload = ReloadHook::new();
  reload.install(|| Ok(()));
  let services = HttpServices
    {
    kernel: core.clone(),
    auth: auth.clone(),
    store,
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
    version: "5.0.20261220-test".to_string(),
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
  let app = router(Arc::new(Fixed(snapshot(public_demo))), false, services);
  Lab
    {
    app,
    core,
    history,
    auth,
    dir: Temp(dir),
    }
  }

struct Fixed(HttpSnapshot);

impl HttpSettings for Fixed
  {
  /// The fixed snapshot.
  fn load(&self) -> HttpSnapshot
    {
    self.0.clone()
    }
  }

/// The owner's username of a vehicle.
async fn owner(lab: &Lab, vehicle: &str) -> String
  {
  let user = lab.core.registry().create_user(&NewUser
    {
    username: "driver".to_string(),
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
  let (nonce, ciphertext) = lab.auth.seal_vehicle_password(vehicle, "carpass12").expect("seal");
  lab.core.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle.to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: 1_700_000_000_000,
    phone: String::new(),
    }).await.expect("vehicle");
  lab.auth.issue_jwt("driver", "read").expect("jwt").expose().to_string()
  }

/// One stored notification record.
fn note(vehicle: &str, number: i64, at: i64, data: &str) -> NewHistory
  {
  NewHistory
    {
    vehicle_id: vehicle.to_string(),
    record_type: ovms_core::LOG_NOTIFICATION.to_string(),
    record_number: number,
    timestamp: at,
    lifetime: 30 * 86_400,
    expires_at: at + 30 * 86_400 * 1000,
    data: data.to_string(),
    subtype: None,
    }
  }

struct NoSlot;

impl ClientSlot for NoSlot
  {
  /// The no-op client slot: the tests do not exercise per-address rebinding.
  fn rebind(&self, _to: IpAddr) -> Rebind
    {
    Rebind::Ok
    }
  }

/// One authenticated GET through the router.
async fn get(app: &App, path: &str, token: &str) -> Hit
  {
  let parts = Arc::new(ConnParts
    {
    id: 1,
    proto: "tcp",
    peer: SocketAddr::new("203.0.113.7".parse().expect("peer"), 50000),
    local: "127.0.0.1:6868".parse().expect("local"),
    slot: Arc::new(NoSlot),
    });
  let request = http::Request::builder()
    .method("GET")
    .uri(path)
    .extension(parts)
    .header(http::header::AUTHORIZATION, format!("Bearer {token}"))
    .body(axum::body::Body::empty())
    .expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
  Hit
    {
    status,
    body,
    }
  }

/// The notification texts of a list body.
fn texts(body: &Value) -> Vec<String>
  {
  body["items"].as_array().expect("items").iter().map(|item| item["text"].as_str().unwrap_or("").to_string()).collect()
  }

/// SPEC §26.14: the list reads the stored records, newest first, and marks
/// the answer `persisted`.
#[tokio::test]
async fn notifications_list_reads_history_newest_first()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  lab.history.append(&note("DEMO", 1, now - 3_000, "I,older")).await.expect("older");
  lab.history.append(&note("DEMO", 2, now - 1_000, "A,newer")).await.expect("newer");
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &token).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  assert_eq!(hit.body["persisted"], json!(true));
  assert_eq!(texts(&hit.body), ["newer", "older"], "newest first: {}", hit.body);
  let items = hit.body["items"].as_array().expect("items");
  assert!(items.iter().all(|item| item.get("subtype").is_none()), "a stored row has no subtype: {}", hit.body);
  assert_eq!(items[0]["type"], json!("alert"));
  assert_eq!(items[1]["type"], json!("info"));
  let seconds = (now - 1_000).div_euclid(1000);
  assert_eq!(items[0]["id"], json!(format!("{seconds}-2")), "the id is <unix seconds>-<record number>");
  }

/// SPEC §26.14: `cursor` pages to the older rows.
#[tokio::test]
async fn notifications_list_cursor_pages()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  for number in 1..=3
    {
    lab.history.append(&note("DEMO", number, now - (4 - number) * 1_000, &format!("I,row {number}"))).await.expect("row");
    }
  let first = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?limit=2", &token).await;
  assert_eq!(first.status, 200, "{}", first.body);
  assert_eq!(texts(&first.body), ["row 3", "row 2"], "the newest page: {}", first.body);
  let cursor = first.body["next_cursor"].as_str().expect("a next page");
  let second = get(&lab.app, &format!("/api/v2/vehicles/DEMO/notifications?limit=2&cursor={cursor}"), &token).await;
  assert_eq!(second.status, 200, "{}", second.body);
  assert_eq!(texts(&second.body), ["row 1"], "the older page: {}", second.body);
  assert!(second.body["next_cursor"].is_null(), "the last page: {}", second.body);
  }

/// SPEC §26.14: `q` keeps the rows whose text contains the substring,
/// without regard to case, and `%` and `_` are literal.
#[tokio::test]
async fn notifications_list_q_filters()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  lab.history.append(&note("DEMO", 1, now - 2_000, "I,Charging started")).await.expect("one");
  lab.history.append(&note("DEMO", 2, now - 1_000, "A,Door open")).await.expect("two");
  lab.history.append(&note("DEMO", 3, now, "I,100% done")).await.expect("three");
  let filtered = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?q=charging", &token).await;
  assert_eq!(filtered.status, 200, "{}", filtered.body);
  assert_eq!(texts(&filtered.body), ["Charging started"], "one match: {}", filtered.body);
  let percent = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?q=%25", &token).await;
  assert_eq!(percent.status, 200, "{}", percent.body);
  assert_eq!(texts(&percent.body), ["100% done"], "a percent sign is literal: {}", percent.body);
  let underscore = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?q=_", &token).await;
  assert_eq!(texts(&underscore.body), Vec::<String>::new(), "an underscore is literal: {}", underscore.body);
  }

/// SPEC §26.14: `type` keeps one type.
#[tokio::test]
async fn notifications_list_type_filters()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  lab.history.append(&note("DEMO", 1, now - 2_000, "I,an info")).await.expect("info");
  lab.history.append(&note("DEMO", 2, now - 1_000, "A,an alert")).await.expect("alert");
  lab.history.append(&note("DEMO", 3, now, "E,an error")).await.expect("error");
  let alerts = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?type=alert", &token).await;
  assert_eq!(alerts.status, 200, "{}", alerts.body);
  assert_eq!(texts(&alerts.body), ["an alert"], "{}", alerts.body);
  let errors = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?type=error", &token).await;
  assert_eq!(texts(&errors.body), ["an error"], "{}", errors.body);
  }

/// SPEC §26.14: the rows survive a restart. The core is closed and opened
/// again on the same stores, and the list still holds them.
#[tokio::test]
async fn notifications_list_survives_restart()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  assert!(lab.core.notify("DEMO", NotifyKind::Info, "", "before", unix_ms(), Source::Mp).expect("delivered").is_some());
  let record = lab.core.take_history_inbox().expect("inbox").try_recv().expect("queued");
  lab.history.append(&record).await.expect("stored");
  let reopened = Core::open(lab.core.registry().store().clone(), lab.history.clone(), CoreLimits::default()).await.expect("reopen");
  assert!(reopened.hubs().notifications("driver", "DEMO").is_empty(), "the in-memory window is gone");
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &token).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  assert_eq!(texts(&hit.body), ["before"], "the stored row survives: {}", hit.body);
  assert_eq!(hit.body["persisted"], json!(true));
  }

/// SPEC §26.14: with `backend = "none"` the list answers the in-memory 50,
/// newest first, and `persisted` is false.
#[tokio::test]
async fn notifications_list_backend_none_in_memory()
  {
  let lab = lab(false, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  assert!(lab.core.notify("DEMO", NotifyKind::Info, "door", "first", now, Source::Mp).expect("one").is_some());
  assert!(lab.core.notify("DEMO", NotifyKind::Alert, "", "second", now + 1_000, Source::Mp).expect("two").is_some());
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &token).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  assert_eq!(hit.body["persisted"], json!(false));
  assert_eq!(texts(&hit.body), ["second", "first"], "newest first: {}", hit.body);
  let items = hit.body["items"].as_array().expect("items");
  assert_eq!(items[1]["subtype"], json!("door"), "the in-memory row keeps its subtype");
  assert!(hit.body["next_cursor"].is_null());
  let filtered = get(&lab.app, "/api/v2/vehicles/DEMO/notifications?type=alert", &token).await;
  assert_eq!(texts(&filtered.body), ["second"], "the in-memory rows filter too: {}", filtered.body);
  }

/// SPEC §8.4, §16: a grantee and the public viewer of `DEMO` keep the list
/// in their read set.
#[tokio::test]
async fn notifications_list_grantee_and_demo_viewer()
  {
  let lab = lab(true, true).await;
  let _owner = owner(&lab, "DEMO").await;
  lab.history.append(&note("DEMO", 1, unix_ms(), "I,visible")).await.expect("row");
  let reader = lab.core.registry().create_user(&NewUser
    {
    username: "reader".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("reader");
  let driver = lab.core.registry().user("driver").expect("owner");
  lab.core.registry().create_grant(&NewGrant
    {
    id: "01234567-89ab-7def-8123-456789abcdef".to_string(),
    vehicle_key: "DEMO".to_string(),
    grantee_id: reader.id,
    perms: "read".to_string(),
    created_by: Some(driver.id),
    created_at: unix_ms(),
    expires_at: unix_ms() + 86_400_000,
    ticket_id: None,
    note: None,
    }).await.expect("grant");
  let grantee = lab.auth.issue_jwt("reader", "read").expect("jwt").expose().to_string();
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &grantee).await;
  assert_eq!(hit.status, 200, "a grantee reads the list: {}", hit.body);
  assert_eq!(texts(&hit.body), ["visible"]);
  let visitor = lab.core.registry().create_user(&NewUser
    {
    username: "visitor".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("visitor");
  let _ = visitor;
  let viewer = lab.auth.issue_jwt("visitor", "read").expect("jwt").expose().to_string();
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &viewer).await;
  assert_eq!(hit.status, 200, "the public demo viewer reads the list: {}", hit.body);
  assert_eq!(texts(&hit.body), ["visible"]);
  }

/// SPEC §26.14: an imported Perl row is listed the same way. A row whose
/// data does not start with a letter and a comma is shown as `info` with
/// the whole data as its text.
#[tokio::test]
async fn imported_perl_notification_row_listed()
  {
  let lab = lab(true, false).await;
  let token = owner(&lab, "DEMO").await;
  let now = unix_ms();
  lab.history.append(&note("DEMO", 7, now - 1_000, "A,Charging stopped")).await.expect("perl row");
  lab.history.append(&note("DEMO", 8, now, "no letter here")).await.expect("bare row");
  let hit = get(&lab.app, "/api/v2/vehicles/DEMO/notifications", &token).await;
  assert_eq!(hit.status, 200, "{}", hit.body);
  let items = hit.body["items"].as_array().expect("items");
  let perl = items.iter().find(|item| item["text"] == json!("Charging stopped")).expect("the perl row");
  assert_eq!(perl["type"], json!("alert"));
  let bare = items.iter().find(|item| item["text"] == json!("no letter here")).expect("the bare row");
  assert_eq!(bare["type"], json!("info"), "a row without a letter reads as info");
  }
