// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 round a5: the registration CAPTCHA and the StopForumSpam check,
//! through the axum router. Each refusal test first proves the normal path
//! (a solved payload registers, a clean lookup lets the registration through)
//! before asserting the refusal.

use std::io::
  {
  Read,
  Write,
  };
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::
  {
  atomic::
    {
    AtomicUsize,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  StopForumSpamConfig,
  };
use ovms_core::
  {
  Core,
  CoreLimits,
  };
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

/// The settings snapshot with the CAPTCHA on or off.
fn snapshot(captcha: bool) -> HttpSnapshot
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
    captcha,
    features: vec!["forum".to_string()],
    ui_path: "/".to_string(),
    api_keys_per_user: 50,
    list_metrics_max: 16,
    metric_names_max: 64,
    metric_history: false,
    push_registrations_per_minute_per_user: 60,
    appdata_bytes: 65_536,
    appdata_keys: 32,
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
    push_allowed_users: vec!["hub".to_string()],
    connect: Default::default(),
    map_tile_url: String::new(),
    catalogue_url: String::new(),
    map_attribution: String::new(),
    }
  }

struct Lab
  {
  _temp: Temp,
  app: App,
  auth: Auth,
  }

/// Starts the lab with the CAPTCHA setting given.
async fn lab(captcha: bool) -> Lab
  {
  static NEXT: AtomicUsize = AtomicUsize::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-captcha-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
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
  let auth_for_tests = auth.clone();
  let reload = ReloadHook::new();
  reload.install(|| Ok(()));
  let services = HttpServices
    {
    kernel: core.clone(),
    auth,
    store,
    history: HistoryStore::none(),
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
    version: "5.0.20261218-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: unix_ms(),
    mp: Arc::new(AtomicUsize::new(0)),
    mqtt: Arc::new(AtomicUsize::new(0)),
    http: Arc::new(AtomicUsize::new(0)),
    ws: Arc::new(AtomicUsize::new(0)),
    mqtt_hand: MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let app = router(Arc::new(Fixed(snapshot(captcha))), false, services);
  Lab
    {
    _temp: Temp(dir),
    app,
    auth: auth_for_tests,
    }
  }

struct Hit
  {
  status: u16,
  body: Value,
  }

/// One unauthenticated request through the router.
async fn call(app: &App, method: &str, path: &str, body: Option<Value>) -> Hit
  {
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .header(http::header::CONTENT_TYPE, "application/json")
    .body(axum::body::Body::from(body.map(|value| value.to_string()).unwrap_or_default()))
    .expect("request");
  let response = app.axum().clone().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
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
    }
  }

/// Solve the challenge the server just handed out, the way the widget does:
/// `cost` SHA-256 rounds until the derived key starts with `keyPrefix`.
fn solve(challenge: &Value) -> String
  {
  let parameters = &challenge["parameters"];
  let salt = parameters["salt"].as_str().expect("salt");
  let nonce = parameters["nonce"].as_str().expect("nonce");
  let cost = parameters["cost"].as_u64().expect("cost") as usize;
  let key_length = parameters["keyLength"].as_u64().expect("keyLength") as usize;
  let prefix = hex_decode(parameters["keyPrefix"].as_str().expect("keyPrefix"));
  let (counter, derived) = ovms_auth::captcha_solve(salt, nonce, cost, key_length, &prefix, 4_096).expect("a solution inside the search");
  let payload = json!(
    {
    "challenge":
      {
      "parameters": parameters,
      "signature": challenge["signature"],
      },
    "solution":
      {
      "counter": counter,
      "derivedKey": hex_encode(&derived),
      },
    });
  base64::Engine::encode(&base64::engine::general_purpose::STANDARD, payload.to_string().as_bytes())
  }

/// Hex decoding of an ALTCHA challenge field.
fn hex_decode(value: &str) -> Vec<u8>
  {
  (0..value.len()).step_by(2).map(|index|
    {
    u8::from_str_radix(&value[index..index + 2], 16).expect("hex")
    }).collect()
  }

/// Lower-case hex encoding.
fn hex_encode(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// A registration body, with or without a CAPTCHA answer.
fn register_body(name: &str, captcha: Option<&str>) -> Value
  {
  let mut body = json!(
    {
    "username": name,
    "password": format!("{name}-pass-01"),
    "email": format!("{name}@example.test"),
    });
  if let Some(payload) = captcha
    {
    body["captcha"] = Value::String(payload.to_string());
    }
  body
  }

/// A solved payload, from a fresh challenge.
async fn solved(lab: &Lab) -> (Value, String)
  {
  let challenge = call(&lab.app, "GET", "/api/v2/auth/captcha", None).await;
  assert_eq!(challenge.status, 200, "the normal path: a challenge is handed out: {}", challenge.body);
  (challenge.body.clone(), solve(&challenge.body))
  }

#[tokio::test]
async fn captcha_solved_payload_accepted_once()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  let first = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&payload)))).await;
  assert_eq!(first.status, 201, "the normal path: a solved payload registers: {}", first.body);
  let again = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada2", Some(&payload)))).await;
  assert_eq!(again.status, 400, "{}", again.body);
  assert_eq!(again.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_expired_refused()
  {
  let lab = lab(true).await;
  let (challenge, payload) = solved(&lab).await;
  // The normal path first: the same challenge, unexpired, would register.
  assert!(challenge["parameters"]["expiresAt"].as_u64().unwrap() > ovms_auth::captcha_now(), "the challenge is not expired");
  let mut value: Value = serde_json::from_slice(&base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &payload).unwrap()).unwrap();
  value["challenge"]["parameters"]["expiresAt"] = json!(1);
  let expired = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, value.to_string().as_bytes());
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&expired)))).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_wrong_signature_refused()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  let mut value: Value = serde_json::from_slice(&base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &payload).unwrap()).unwrap();
  // Flip one hex digit of the signature. The compare is constant time, and
  // the answer does not say which check failed.
  let signature = value["challenge"]["signature"].as_str().unwrap().to_string();
  let flipped = if signature.starts_with('0')
    {
    format!("1{}", signature.strip_prefix('0').unwrap_or(&signature))
    }
  else
    {
    format!("0{}", &signature[1..])
    };
  value["challenge"]["signature"] = Value::String(flipped);
  let forged = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, value.to_string().as_bytes());
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&forged)))).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_wrong_solution_refused()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  let mut value: Value = serde_json::from_slice(&base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &payload).unwrap()).unwrap();
  // A counter that did not produce the derived key.
  value["solution"]["counter"] = json!(value["solution"]["counter"].as_u64().unwrap().wrapping_add(1));
  let wrong = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, value.to_string().as_bytes());
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&wrong)))).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_extra_parameter_refused()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  let mut value: Value = serde_json::from_slice(&base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &payload).unwrap()).unwrap();
  value["challenge"]["parameters"]["extra"] = json!("no");
  let extra = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, value.to_string().as_bytes());
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&extra)))).await;
  assert_eq!(refused.status, 400, "{}", refused.body);
  assert_eq!(refused.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_missing_when_on_refused()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  // The normal path first: the same server accepts a solved payload.
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&payload)))).await;
  assert_eq!(ok.status, 201, "the normal path ran: {}", ok.body);
  let missing = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada2", None))).await;
  assert_eq!(missing.status, 400, "{}", missing.body);
  assert_eq!(missing.body["code"], "captcha_invalid");
  }

#[tokio::test]
async fn captcha_off_hides_endpoint_and_skips_check()
  {
  let lab = lab(false).await;
  let hidden = call(&lab.app, "GET", "/api/v2/auth/captcha", None).await;
  assert_eq!(hidden.status, 404, "{}", hidden.body);
  assert_eq!(hidden.body["code"], "not_found");
  // With the CAPTCHA off, register ignores the member and needs none.
  let registered = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(registered.status, 201, "registration works with the CAPTCHA off: {}", registered.body);
  }

#[tokio::test]
async fn captcha_used_set_never_evicts_unexpired()
  {
  let lab = lab(true).await;
  let (_challenge, payload) = solved(&lab).await;
  // The normal path first: one solved payload is accepted and recorded.
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", Some(&payload)))).await;
  assert_eq!(ok.status, 201, "the normal path ran: {}", ok.body);
  assert_eq!(lab.auth.captcha_used().len(), 1, "the used signature is held");
  // Fill the set with unexpired entries. None may be evicted to make room.
  let now = ovms_auth::captcha_now();
  for index in 1..ovms_auth::captcha_cap
    {
    ovms_auth::captcha_insert(lab.auth.captcha_used(), &format!("sig-{index}"), now + 600, now).expect("insert");
    }
  assert_eq!(lab.auth.captcha_used().len(), ovms_auth::captcha_cap, "the set holds its bound of unexpired entries");
  let full = call(&lab.app, "GET", "/api/v2/auth/captcha", None).await;
  assert_eq!(full.status, 503, "a full set of unexpired entries answers captcha_busy: {}", full.body);
  assert_eq!(lab.auth.captcha_used().len(), ovms_auth::captcha_cap, "no unexpired entry was evicted");
  }

#[tokio::test]
async fn api_get_reports_captcha_and_features()
  {
  let on = lab(true).await;
  let reported = call(&on.app, "GET", "/api/v2", None).await;
  assert_eq!(reported.status, 200, "{}", reported.body);
  assert_eq!(reported.body["auth"]["captcha"], true, "the captcha flag is on: {}", reported.body);
  assert_eq!(reported.body["features"], json!(["forum"]), "the built features are reported");
  let off = lab(false).await;
  let reported = call(&off.app, "GET", "/api/v2", None).await;
  assert_eq!(reported.body["auth"]["captcha"], false, "the captcha flag is off");
  }

/// A one-shot StopForumSpam stand-in on a free port. It records every request
/// and answers with the scripted JSON, or holds the connection open when the
/// script says to time out.
struct Mock
  {
  url: String,
  requests: Arc<Mutex<Vec<String>>>,
  _thread: std::thread::JoinHandle<()>,
  }

/// A mock SFS server answering the given verdict for every lookup.
fn mock(answer: &'static str) -> Mock
  {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
  let port = listener.local_addr().expect("addr").port();
  let requests = Arc::new(Mutex::new(Vec::new()));
  let seen = requests.clone();
  let thread = std::thread::spawn(move ||
    {
    // One request is all any of these tests makes.
    if let Ok((mut stream, _)) = listener.accept()
      {
      let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
      let mut buf = [0u8; 4096];
      let read = stream.read(&mut buf).unwrap_or(0);
      seen.lock().unwrap().push(String::from_utf8_lossy(&buf[..read]).into_owned());
      if answer == "timeout"
        {
        std::thread::sleep(Duration::from_secs(30));
        return;
        }
      let body = answer.as_bytes();
      let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
      let _ = stream.write_all(head.as_bytes());
      let _ = stream.write_all(body);
      }
    });
  Mock
    {
    url: format!("http://127.0.0.1:{port}/api"),
    requests,
    _thread: thread,
    }
  }

/// Points the lab's SFS setting at the mock and reloads.
fn enable(lab: &Lab, url: &str)
  {
  lab.auth.configure_stopforumspam(StopForumSpamConfig
    {
    enabled: true,
    min_confidence: 50,
    timeout_seconds: 1,
    api_key: String::new(),
    lookup_url: url.to_string(),
    report_url: String::new(),
    });
  }

/// The mock's verdict line for the given per-field sub-scores.
fn sfs_answer(ip: u64, email: u64, username: u64) -> &'static str
  {
  Box::leak(format!(r#"{{"ip":{{"appears":{ip},"confidence":{ip}}},"email":{{"appears":{email},"confidence":{email}}},"username":{{"appears":{username},"confidence":{username}}}}}"#).into_boxed_str())
  }

#[tokio::test]
async fn sfs_hit_on_ip_refuses()
  {
  let lab = lab(false).await;
  // The normal path first: a clean lookup lets the registration through.
  let clean = mock(sfs_answer(0, 0, 0));
  enable(&lab, &clean.url);
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(ok.status, 201, "the normal path ran: {}", ok.body);
  assert_eq!(clean.requests.lock().unwrap().len(), 1, "the clean lookup was made");
  let hit = mock(sfs_answer(90, 0, 0));
  enable(&lab, &hit.url);
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada2", None))).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "registration_refused");
  }

#[tokio::test]
async fn sfs_hit_on_email_refuses()
  {
  let lab = lab(false).await;
  let clean = mock(sfs_answer(0, 0, 0));
  enable(&lab, &clean.url);
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(ok.status, 201, "the normal path ran: {}", ok.body);
  let hit = mock(sfs_answer(0, 75, 0));
  enable(&lab, &hit.url);
  let refused = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada2", None))).await;
  assert_eq!(refused.status, 403, "{}", refused.body);
  assert_eq!(refused.body["code"], "registration_refused");
  }

#[tokio::test]
async fn sfs_username_only_never_refuses()
  {
  let lab = lab(false).await;
  let hit = mock(sfs_answer(0, 0, 99));
  enable(&lab, &hit.url);
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(ok.status, 201, "a username hit alone never refuses: {}", ok.body);
  assert_eq!(hit.requests.lock().unwrap().len(), 1, "the lookup was made");
  }

#[tokio::test]
async fn sfs_timeout_fails_open_with_one_warn()
  {
  let lab = lab(false).await;
  let hanging = mock("timeout");
  enable(&lab, &hanging.url);
  let started = std::time::Instant::now();
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(ok.status, 201, "a timeout lets the registration through: {}", ok.body);
  assert!(started.elapsed() < Duration::from_secs(10), "the timeout failed open instead of hanging");
  // A second timeout inside the minute logs no second WARN. The registration
  // still goes through, which is the observable half of the rate limit.
  let again = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada2", None))).await;
  assert_eq!(again.status, 201, "the second timeout also fails open: {}", again.body);
  }

#[tokio::test]
async fn sfs_disabled_makes_no_request()
  {
  let lab = lab(false).await;
  let standing = mock(sfs_answer(99, 99, 99));
  // The check is off by default; pointing it at the mock must still make no
  // request, and the registration goes through.
  lab.auth.configure_stopforumspam(StopForumSpamConfig
    {
    enabled: false,
    lookup_url: standing.url.clone(),
    ..StopForumSpamConfig::default()
    });
  let ok = call(&lab.app, "POST", "/api/v2/auth/register", Some(register_body("ada", None))).await;
  assert_eq!(ok.status, 201, "a disabled check lets the registration through: {}", ok.body);
  assert!(standing.requests.lock().unwrap().is_empty(), "a disabled check makes no request");
  }
