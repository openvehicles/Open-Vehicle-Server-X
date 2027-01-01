// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Each implemented operation, through the axum router, against the OpenAPI schemas.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::
  {
  Arc,
  Condvar,
  Mutex,
  };
use std::time::Duration;

use http::header::
  {
  ALLOW,
  CACHE_CONTROL,
  CONTENT_TYPE,
  LOCATION,
  RETRY_AFTER,
  SET_COOKIE,
  WWW_AUTHENTICATE,
  };
use ovms_auth::
  {
  Auth,
  AuthLimits,
  HashLimits,
  Hasher,
  LoginLimits,
  };
use ovms_core::
  {
  Core,
  CoreLimits,
  ModuleUplink,
  Outbound,
  UplinkKind,
  };
use ovms_http::
  {
  router,
  App,
  HelloLimits,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  MqttHand,
  ReloadHook,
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

struct Sink;

impl ModuleUplink for Sink
  {
  /// A module uplink that swallows the command.
  fn deliver(&self, _command: &Outbound) {}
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

struct Temp(PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

struct Contract
  {
  doc: Value,
  cache: RefCell<HashMap<String, jsonschema::Validator>>,
  }

impl Contract
  {
  /// Reads the OpenAPI contract, with an empty validator cache.
  fn load() -> Self
    {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v2.openapi.yaml");
    let text = std::fs::read_to_string(path).expect("openapi");
    let doc: Value = serde_norway::from_str(&text).expect("yaml");
    Self
      {
      doc,
      cache: RefCell::new(HashMap::new()),
      }
    }

  /// Validates a response body against the contract's schema, with the
  /// validators cached per operation, status and code.
  fn validate(&self, operation: &str, status: u16, body: &Value)
    {
    let key = format!("{operation}:{status}:{}", body.get("code").and_then(|item| item.as_str()).unwrap_or(""));
    if !self.cache.borrow().contains_key(&key)
      {
      let schema = self.schema(operation, status, body);
      let root = json!(
        {
        "components": self.doc["components"].clone(),
        "defs": schema,
        "$ref": "#/defs",
        });
      let validator = jsonschema::validator_for(&root).unwrap_or_else(|err| panic!("{operation} schema: {err}"));
      self.cache.borrow_mut().insert(key.clone(), validator);
      }
    let cache = self.cache.borrow();
    let validator = cache.get(&key).expect("validator");
    let errors: Vec<String> = validator.iter_errors(body).take(6).map(|err| err.to_string()).collect();
    assert!(errors.is_empty(), "{operation} {status} does not match the schema: {errors:?}\n{}", redact(body));
    }

  /// The response schema of an operation and status, or a permissive
  /// fallback when the contract does not name one.
  fn schema(&self, operation: &str, status: u16, body: &Value) -> Value
    {
    if let Some(found) = response_schema(&self.doc, operation, status)
      {
      return found;
      }
    let name = if body.get("code").and_then(|item| item.as_str()) == Some("validation")
      {
      "ValidationProblem"
      }
    else
      {
      "Problem"
      };
    json!({ "$ref": format!("#/components/schemas/{name}") })
    }
  }

/// The response schema of one operation and status in the contract.
fn response_schema(doc: &Value, operation: &str, status: u16) -> Option<Value>
  {
  let paths = doc.get("paths")?.as_object()?;
  for item in paths.values()
    {
    let item = item.as_object()?;
    for op in item.values()
      {
      if op.get("operationId").and_then(|value| value.as_str()) != Some(operation)
        {
        continue;
        }
      let node = op.get("responses")?.get(status.to_string())?;
      let response = resolve(doc, node);
      let content = response.get("content")?;
      let schema = content.get("application/json").or_else(|| content.get("application/problem+json"))?.get("schema")?;
      return Some(schema.clone());
      }
    }
  None
  }

/// Resolves `$ref` nodes against the document root.
fn resolve<'a>(doc: &'a Value, node: &'a Value) -> &'a Value
  {
  let Some(reference) = node.get("$ref").and_then(|value| value.as_str())
  else
    {
    return node;
    };
  let mut cursor = doc;
  for part in reference.trim_start_matches("#/").split('/')
    {
    let part = part.replace("~1", "/").replace("~0", "~");
    cursor = cursor.get(part).unwrap_or(&Value::Null);
    }
  cursor
  }

/// A body with email-shaped values replaced, so fixtures with random
/// local parts compare equal.
fn redact(value: &Value) -> String
  {
  let mut copy = value.clone();
  redact_in(&mut copy);
  copy.to_string()
  }

/// The in-place form of [`redact`].
fn redact_in(value: &mut Value)
  {
  match value
    {
    Value::Object(map) =>
      {
      for (key, item) in map.iter_mut()
        {
        if matches!(key.as_str(), "password" | "current_password" | "new_password" | "vehicle_password" | "access_token" | "refresh_token" | "key" | "password_hash")
          {
          *item = json!("***");
          }
        else
          {
          redact_in(item);
          }
        }
      }
    Value::Array(items) =>
      {
      for item in items
        {
        redact_in(item);
        }
      }
    _ => {}
    }
  }

struct Call<'a>
  {
  method: &'a str,
  path: &'a str,
  token: Option<&'a str>,
  cookie: Option<&'a str>,
  origin: Option<&'a str>,
  host: Option<&'a str>,
  content_type: Option<&'a str>,
  content_length: Option<&'a str>,
  body: Option<&'a str>,
  }

impl<'a> Call<'a>
  {
  /// A GET call description.
  fn get(path: &'a str) -> Self
    {
    Self::bare("GET", path)
    }

  /// A POST call description.
  fn post(path: &'a str) -> Self
    {
    Self::bare("POST", path)
    }

  /// A PUT call description.
  fn put(path: &'a str) -> Self
    {
    Self::bare("PUT", path)
    }

  /// A PATCH call description.
  fn patch(path: &'a str) -> Self
    {
    Self::bare("PATCH", path)
    }

  /// A DELETE call description.
  fn delete(path: &'a str) -> Self
    {
    Self::bare("DELETE", path)
    }

  /// A call with method and path only.
  fn bare(method: &'a str, path: &'a str) -> Self
    {
    Self
      {
      method,
      path,
      token: None,
      cookie: None,
      origin: None,
      host: None,
      content_type: None,
      content_length: None,
      body: None,
      }
    }

  /// Adds a Bearer token.
  fn bearer(mut self, token: &'a str) -> Self
    {
    self.token = Some(token);
    self
    }

  /// Adds a session cookie.
  fn cookie(mut self, cookie: &'a str) -> Self
    {
    self.cookie = Some(cookie);
    self
    }

  /// Adds an Origin header.
  fn origin(mut self, origin: &'a str) -> Self
    {
    self.origin = Some(origin);
    self.host = Some("localhost");
    self
    }

  /// Adds a JSON body.
  fn json(mut self, body: &'a str) -> Self
    {
    self.body = Some(body);
    self.content_type = Some("application/json");
    self
    }

  /// Adds a merge-patch body.
  fn merge(mut self, body: &'a str) -> Self
    {
    self.body = Some(body);
    self.content_type = Some("application/merge-patch+json");
    self
    }

  /// Adds a body with an explicit content type.
  fn typed(mut self, content_type: &'a str, body: &'a str) -> Self
    {
    self.body = Some(body);
    self.content_type = Some(content_type);
    self
    }
  }

struct Hit
  {
  status: u16,
  path: String,
  headers: http::HeaderMap,
  body: Value,
  }

/// One request through the router, with its recorded status, headers and
/// body.
async fn send(app: &App, call: Call<'_>) -> Hit
  {
  let mut builder = http::Request::builder().method(call.method).uri(call.path);
  if let Some(token) = call.token
    {
    builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
  if let Some(cookie) = call.cookie
    {
    builder = builder.header(http::header::COOKIE, cookie);
    }
  if let Some(origin) = call.origin
    {
    builder = builder.header(http::header::ORIGIN, origin);
    }
  if let Some(host) = call.host
    {
    builder = builder.header(http::header::HOST, host);
    }
  if let Some(content_type) = call.content_type
    {
    builder = builder.header(http::header::CONTENT_TYPE, content_type);
    }
  if let Some(length) = call.content_length
    {
    builder = builder.header(http::header::CONTENT_LENGTH, length);
    }
  let request = builder.body(axum::body::Body::from(call.body.unwrap_or("").to_string())).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let headers = response.headers().clone();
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
    path: call.path.to_string(),
    headers,
    body,
    }
  }

/// Asserts a hit against the contract's status and problem code.
fn expect(contract: &Contract, hit: &Hit, operation: &str, status: u16, code: Option<&str>)
  {
  assert_eq!(hit.status, status, "{operation} {}", redact(&hit.body));
  if let Some(code) = code
    {
    assert_eq!(hit.body["code"].as_str(), Some(code), "{operation} {}", redact(&hit.body));
    }
  if status == 204
    {
    assert!(hit.body.is_null(), "{operation} 204 has a body");
    return;
    }
  contract.validate(operation, status, &hit.body);
  let media = hit.headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("");
  if status >= 400
    {
    assert!(media.starts_with("application/problem+json"), "{operation} content-type {media}");
    }
  else
    {
    assert!(media.starts_with("application/json"), "{operation} content-type {media}");
    }
  if hit.path.starts_with("/api/")
    {
    let cache = hit.headers.get(CACHE_CONTROL).and_then(|value| value.to_str().ok()).unwrap_or("");
    assert_eq!(cache, "no-store", "{operation} cache");
    }
  assert!(hit.body.get("type").is_none() || hit.body["type"] == "about:blank" || status < 400);
  }

/// The `WWW-Authenticate` header, when sent.
fn www(hit: &Hit) -> Option<&str>
  {
  hit.headers.get(WWW_AUTHENTICATE).and_then(|value| value.to_str().ok())
  }

/// The `Set-Cookie` header as one `name=value` pair.
fn cookie_pair(hit: &Hit) -> String
  {
  let raw = hit.headers.get(SET_COOKIE).and_then(|value| value.to_str().ok()).expect("set-cookie");
  raw.split(';').next().expect("cookie").trim().to_string()
  }

/// The settings snapshot of the conformance suite.
fn snapshot() -> HttpSnapshot
  {
  HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: String::new(),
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

/// Starts the lab with the default snapshot.
async fn lab() -> (Temp, App, Core, Auth)
  {
  lab_with(snapshot()).await
  }

/// Starts the lab with the snapshot given.
async fn lab_with(snap: HttpSnapshot) -> (Temp, App, Core, Auth)
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-http-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = HistoryStore::none();
  let core = Core::open(store.clone(), history.clone(), CoreLimits::default()).await.expect("core");
  let limits = AuthLimits
    {
    hash: HashLimits
      {
      permits: 1,
      waiters: 0,
      wait: Duration::from_secs(1),
      },
    login: LoginLimits
      {
      failures_per_minute: 3,
      per_ip_per_minute: 100,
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
    store,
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
  let app = router(Arc::new(Fixed(snap)), false, services);
  (Temp(dir), app, core, auth)
  }

struct Hold
  {
  gate: Arc<(Mutex<bool>, Condvar)>,
  thread: Option<std::thread::JoinHandle<()>>,
  }

impl Drop for Hold
  {
  /// Opens the gate when the hold drops.
  fn drop(&mut self)
    {
    let (lock, cv) = &*self.gate;
    let mut flag = lock.lock().expect("lock");
    *flag = false;
    cv.notify_all();
    drop(flag);
    if let Some(thread) = self.thread.take()
      {
      let _ = thread.join();
      }
    }
  }

/// A login verifier for the seeded user, to hold the permit against.
fn hold_permit(hasher: &Hasher) -> Hold
  {
  let gate = Arc::new((Mutex::new(false), Condvar::new()));
  let started = gate.clone();
  let hasher = hasher.clone();
  let thread = std::thread::spawn(move ||
    {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
    runtime.block_on(hasher.run(move ||
      {
      let (lock, cv) = &*started;
      let mut flag = lock.lock().expect("lock");
      *flag = true;
      cv.notify_all();
      while *flag
        {
        flag = cv.wait(flag).expect("wait");
        }
      }))
      .expect("hold");
    });
  let (lock, cv) = &*gate;
  let mut flag = lock.lock().expect("lock");
  while !*flag
    {
    flag = cv.wait(flag).expect("wait");
    }
  drop(flag);
  Hold
    {
    gate,
    thread: Some(thread),
    }
  }

#[tokio::test]
async fn implemented_operations_match_the_contract()
  {
  let (temp, app, core, auth) = lab().await;
  let contract = Contract::load();
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let new_password = "admin-pass-1";

  let root = send(&app, Call::get("/api/v2")).await;
  expect(&contract, &root, "api.get", 200, None);
  assert_eq!(root.body["api_version"], "2");
  assert_eq!(root.body["auth"]["registration"], true);
  assert_eq!(root.body["auth"]["password_reset"], true);
  assert_eq!(root.body["auth"]["email_verification"], false);
  let leaked = send(&app, Call::get("/api/v2?access_token=nope")).await;
  expect(&contract, &leaked, "api.get", 400, Some("validation"));
  assert_eq!(leaked.body["errors"][0]["pointer"], "/params/access_token");
  let stale = send(&app, Call::get("/api/v2").cookie("ovms_session=not-a-session")).await;
  expect(&contract, &stale, "api.get", 200, None);
  let stale_out = send(&app, Call::post("/api/v2/auth/logout").cookie("ovms_session=not-a-session").origin("http://localhost")).await;
  expect(&contract, &stale_out, "auth.logout", 204, None);

  let missing = send(&app, Call::get("/api/v2/me")).await;
  expect(&contract, &missing, "me.get", 401, Some("unauthenticated"));
  let challenge = www(&missing).expect("challenge");
  assert!(challenge.starts_with("Bearer"), "{challenge}");
  assert!(!challenge.contains("invalid_token"), "{challenge}");
  let bad = send(&app, Call::get("/api/v2/me").bearer("not-a-token")).await;
  expect(&contract, &bad, "me.get", 401, Some("invalid_token"));
  assert!(www(&bad).is_some_and(|value| value.contains("invalid_token")));

  let wrong = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": "not-the-password"}).to_string())).await;
  expect(&contract, &wrong, "auth.login", 401, Some("invalid_credentials"));
  assert!(www(&wrong).is_some_and(|value| !value.contains("invalid_token")));

  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": password}).to_string())).await;
  expect(&contract, &login, "auth.login", 200, None);
  let token = login.body["access_token"].as_str().expect("access").to_string();
  let refresh = login.body["refresh_token"].as_str().expect("refresh").to_string();
  let me = send(&app, Call::get("/api/v2/me").bearer(&token)).await;
  expect(&contract, &me, "me.get", 200, None);
  assert_eq!(me.body["must_change_password"], true);
  assert_eq!(me.body["username"], "admin");

  let blocked = send(&app, Call::get("/api/v2/vehicles").bearer(&token)).await;
  expect(&contract, &blocked, "vehicles.list", 403, Some("password_change_required"));
  assert!(www(&blocked).is_none());

  let rotated = send(&app, Call::post("/api/v2/auth/refresh").json(&json!({"refresh_token": refresh}).to_string())).await;
  expect(&contract, &rotated, "auth.refresh", 200, None);
  let reused = send(&app, Call::post("/api/v2/auth/refresh").json(&json!({"refresh_token": refresh}).to_string())).await;
  expect(&contract, &reused, "auth.refresh", 401, Some("invalid_token"));
  // SPEC §9.2: the replay revoked the whole family, so the original access
  // token — its `sid` is now in the revocation set — is dead with it.
  let dead = send(&app, Call::get("/api/v2/me").bearer(&token)).await;
  expect(&contract, &dead, "me.get", 401, Some("invalid_token"));
  // A fresh sign-in is the caller from here on.
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": password}).to_string())).await;
  expect(&contract, &login, "auth.login", 200, None);
  let token = login.body["access_token"].as_str().expect("access").to_string();

  let bad_current = send(&app, Call::put("/api/v2/me/password").bearer(&token).json(&json!({"current_password": "not-the-password", "new_password": new_password}).to_string())).await;
  // SPEC §9.2: a wrong inline `current_password` is a failed login, not a
  // validation error: 401 `invalid_credentials`.
  expect(&contract, &bad_current, "me.password.set", 401, Some("invalid_credentials"));
  let changed = send(&app, Call::put("/api/v2/me/password").bearer(&token).json(&json!({"current_password": password, "new_password": new_password}).to_string())).await;
  // SPEC §30 D16: the JWT caller gets a fresh token pair.
  expect(&contract, &changed, "me.password.set", 200, None);
  let token = changed.body["access_token"].as_str().expect("the fresh access token").to_string();
  let me = send(&app, Call::get("/api/v2/me").bearer(&token)).await;
  expect(&contract, &me, "me.get", 200, None);
  assert_eq!(me.body["must_change_password"], false);

  let session = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": new_password, "session": true}).to_string())).await;
  expect(&contract, &session, "auth.login", 200, None);
  assert_eq!(session.body["username"], "admin");
  let pair = cookie_pair(&session);
  let bare = send(&app, Call::post("/api/v2/auth/logout").cookie(&pair)).await;
  expect(&contract, &bare, "auth.logout", 403, Some("forbidden"));
  let gone = send(&app, Call::post("/api/v2/auth/logout").cookie(&pair).origin("http://localhost")).await;
  expect(&contract, &gone, "auth.logout", 204, None);
  assert!(cookie_pair(&gone).contains("ovms_session="));

  let vehicles = send(&app, Call::get("/api/v2/vehicles").bearer(&token)).await;
  expect(&contract, &vehicles, "vehicles.list", 200, None);
  assert!(vehicles.body["items"].as_array().is_some_and(|items| items.is_empty()));

  let server = send(&app, Call::get("/api/v2/server").bearer(&token)).await;
  expect(&contract, &server, "server.get", 200, None);
  assert_eq!(server.body["connections"]["mqtt"], 0);
  assert_eq!(server.body["connections"]["ws"], 0);
  let reloaded = send(&app, Call::post("/api/v2/server/reload").bearer(&token)).await;
  expect(&contract, &reloaded, "server.reload", 200, None);
  assert_eq!(reloaded.body["applied"][0], "config");

  let media = send(&app, Call::patch("/api/v2/me").bearer(&token).typed("application/json", "{\"email\":\"admin@example.com\"}")).await;
  expect(&contract, &media, "me.update", 415, Some("unsupported_media_type"));
  // Round s3h: an email change needs the current password. Round A5-1
  // (SPEC §9.2): without the member and with a session whose last
  // credential check is older than 10 minutes, the answer is 403
  // `reauth_required`, and no address changes.
  let aged = auth.issue_jwt_for("admin", "read command vehicle push admin", None, Some(unix_ms() / 1000 - 601)).expect("aged token").expose().to_string();
  let missing = send(&app, Call::patch("/api/v2/me").bearer(&aged).merge("{\"email\":\"other@example.com\"}")).await;
  expect(&contract, &missing, "me.update", 403, Some("reauth_required"));
  // With verification and public_url off this lab cannot build a
  // confirmation link, so the change applies at once (SPEC §9.1).
  let patch_body = format!("{{\"email\":\"admin@example.com\",\"current_password\":{}}}", serde_json::to_string(new_password).expect("quote"));
  let patched = send(&app, Call::patch("/api/v2/me").bearer(&token).merge(&patch_body)).await;
  expect(&contract, &patched, "me.update", 200, None);
  assert_eq!(patched.body["email"], "admin@example.com");
  assert_eq!(patched.body["email_verified"], true);

  let created = send(&app, Call::post("/api/v2/users").bearer(&token).json(&json!({"username": "driver", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract, &created, "users.create", 201, None);
  assert!(created.headers.get(LOCATION).and_then(|value| value.to_str().ok()).is_some_and(|value| value.ends_with("/driver")));
  let again = send(&app, Call::post("/api/v2/users").bearer(&token).json(&json!({"username": "driver", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract, &again, "users.create", 409, Some("username_taken"));
  let driver_login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "driver", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract, &driver_login, "auth.login", 200, None);
  let driver = driver_login.body["access_token"].as_str().expect("driver").to_string();

  let denied = send(&app, Call::get("/api/v2/server").bearer(&driver)).await;
  expect(&contract, &denied, "server.get", 403, Some("forbidden"));
  let denied = send(&app, Call::post("/api/v2/server/reload").bearer(&driver)).await;
  expect(&contract, &denied, "server.reload", 403, Some("forbidden"));

  let grant = send(&app, Call::post("/api/v2/me/keys").bearer(&driver).json(&json!({"name": "too much", "permissions": ["admin"]}).to_string())).await;
  expect(&contract, &grant, "me.keys.create", 403, Some("forbidden"));
  let grant = send(&app, Call::post("/api/v2/me/keys").bearer(&driver).json(&json!({"name": "too much", "permissions": ["push"]}).to_string())).await;
  expect(&contract, &grant, "me.keys.create", 403, Some("forbidden"));
  let made = send(&app, Call::post("/api/v2/me/keys").bearer(&driver).json(&json!({"name": "reader", "permissions": ["read"]}).to_string())).await;
  expect(&contract, &made, "me.keys.create", 201, None);
  let read_key = made.body["key"].as_str().expect("key").to_string();
  let read_id = made.body["id"].as_str().expect("id").to_string();
  let via = send(&app, Call::get("/api/v2/vehicles").bearer(&read_key)).await;
  expect(&contract, &via, "vehicles.list", 200, None);
  let mqtt = send(&app, Call::post("/api/v2/me/keys").bearer(&driver).json(&json!({"name": "mqtt", "permissions": ["mqtt"]}).to_string())).await;
  expect(&contract, &mqtt, "me.keys.create", 201, None);
  let mqtt_key = mqtt.body["key"].as_str().expect("key").to_string();
  let mqtt_id = mqtt.body["id"].as_str().expect("id").to_string();
  let scope = send(&app, Call::get("/api/v2/vehicles").bearer(&mqtt_key)).await;
  expect(&contract, &scope, "vehicles.list", 403, Some("insufficient_scope"));
  assert!(www(&scope).is_some_and(|value| value.contains("insufficient_scope") && value.contains("read")));
  let interactive = send(&app, Call::put("/api/v2/me/password").bearer(&read_key).json(&json!({"current_password": "driver-pass-1", "new_password": "driver-pass-2"}).to_string())).await;
  expect(&contract, &interactive, "me.password.set", 403, Some("forbidden"));
  assert!(www(&interactive).is_none());
  let interactive = send(&app, Call::delete("/api/v2/me").bearer(&read_key)).await;
  expect(&contract, &interactive, "me.delete", 403, Some("forbidden"));
  let keys = send(&app, Call::get("/api/v2/me/keys").bearer(&driver)).await;
  expect(&contract, &keys, "me.keys.list", 200, None);
  let keys = send(&app, Call::get("/api/v2/me/keys")).await;
  expect(&contract, &keys, "me.keys.list", 401, Some("unauthenticated"));
  let removed = send(&app, Call::delete(&format!("/api/v2/me/keys/{mqtt_id}")).bearer(&driver)).await;
  expect(&contract, &removed, "me.keys.delete", 204, None);
  let removed = send(&app, Call::delete(&format!("/api/v2/me/keys/{mqtt_id}")).bearer(&driver)).await;
  expect(&contract, &removed, "me.keys.delete", 404, Some("not_found"));

  let car = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "CAR1", "name": "First"}).to_string())).await;
  expect(&contract, &car, "vehicles.create", 201, None);
  assert!(car.headers.get(LOCATION).and_then(|value| value.to_str().ok()).is_some_and(|value| value.ends_with("/CAR1")));
  // SPEC §16 (round A9): the create answer carries the password once,
  // whoever the owner is.
  assert!(car.body["vehicle_password"].as_str().is_some_and(|value| !value.is_empty()), "the create answer carries the password: {}", serde_json::to_string(&car.body).unwrap_or_default());
  let taken = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "CAR1"}).to_string())).await;
  expect(&contract, &taken, "vehicles.create", 409, Some("vehicle_id_taken"));
  let got = send(&app, Call::get("/api/v2/vehicles/CAR1").bearer(&token)).await;
  expect(&contract, &got, "vehicle.get", 200, None);
  assert_eq!(got.body["connection"]["online"], false);
  assert!(got.body.get("vehicle_password").is_none());
  let missing = send(&app, Call::get("/api/v2/vehicles/NOPE").bearer(&token)).await;
  expect(&contract, &missing, "vehicle.get", 404, Some("not_found"));
  let media = send(&app, Call::patch("/api/v2/vehicles/CAR1").bearer(&token).typed("application/json", "{\"name\":\"Renamed\"}")).await;
  expect(&contract, &media, "vehicle.update", 415, Some("unsupported_media_type"));
  let renamed = send(&app, Call::patch("/api/v2/vehicles/CAR1").bearer(&token).merge("{\"name\":\"Renamed\"}")).await;
  expect(&contract, &renamed, "vehicle.update", 200, None);
  assert_eq!(renamed.body["name"], "Renamed");
  let temp_car = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "TEMP"}).to_string())).await;
  expect(&contract, &temp_car, "vehicles.create", 201, None);
  let deleted = send(&app, Call::delete("/api/v2/vehicles/TEMP").bearer(&token)).await;
  expect(&contract, &deleted, "vehicle.delete", 204, None);
  let deleted = send(&app, Call::delete("/api/v2/vehicles/TEMP").bearer(&token)).await;
  expect(&contract, &deleted, "vehicle.delete", 404, Some("not_found"));

  let car = send(&app, Call::post("/api/v2/vehicles").bearer(&driver).json(&json!({"id": "CAR2"}).to_string())).await;
  expect(&contract, &car, "vehicles.create", 201, None);
  let reserved = send(&app, Call::post("/api/v2/vehicles").bearer(&driver).json(&json!({"id": "DEMO"}).to_string())).await;
  expect(&contract, &reserved, "vehicles.create", 409, Some("conflict"));
  let reserved = send(&app, Call::post("/api/v2/vehicles").bearer(&driver).json(&json!({"id": "demo"}).to_string())).await;
  expect(&contract, &reserved, "vehicles.create", 409, Some("conflict"));
  let reserved = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "DEMO"}).to_string())).await;
  expect(&contract, &reserved, "vehicles.create", 201, None);
  let reveal = send(&app, Call::post("/api/v2/vehicles/CAR2/password/reveal").bearer(&token)).await;
  // Round A9: the admin may reveal another user's vehicle password.
  expect(&contract, &reveal, "vehicle.password.reveal", 200, None);
  assert!(reveal.body["vehicle_password"].as_str().is_some_and(|value| value.len() >= 8));
  // A non-owner who is not an admin still cannot tell the vehicle exists.
  let stranger = send(&app, Call::post("/api/v2/vehicles/CAR1/password/reveal").bearer(&driver)).await;
  expect(&contract, &stranger, "vehicle.password.reveal", 404, Some("not_found"));
  let reveal = send(&app, Call::post("/api/v2/vehicles/CAR2/password/reveal").bearer(&driver)).await;
  expect(&contract, &reveal, "vehicle.password.reveal", 200, None);
  assert!(reveal.body["vehicle_password"].as_str().is_some_and(|value| value.len() >= 8));
  let regen = send(&app, Call::post("/api/v2/vehicles/CAR2/password/regenerate").bearer(&driver)).await;
  expect(&contract, &regen, "vehicle.password.regenerate", 200, None);
  assert!(regen.body["vehicle_password"].as_str().is_some_and(|value| value.len() >= 8));

  for (operation, path) in
    [
      ("vehicle.metrics.list", "/api/v2/vehicles/CAR1/metrics"),
      ("vehicle.apps.list", "/api/v2/vehicles/CAR1/apps"),
      ("vehicle.notifications.list", "/api/v2/vehicles/CAR1/notifications"),
      ("vehicle.history.summary", "/api/v2/vehicles/CAR1/history/summary"),
      ("vehicle.history.list", "/api/v2/vehicles/CAR1/history"),
      ("vehicle.metrics.history", "/api/v2/vehicles/CAR1/metrics/history?names=v.b.soc"),
    ]
    {
    let hit = send(&app, Call::get(path).bearer(&token)).await;
    expect(&contract, &hit, operation, 200, None);
    let miss = send(&app, Call::get(&path.replace("CAR1", "NOPE")).bearer(&token)).await;
    expect(&contract, &miss, operation, 404, Some("not_found"));
    }
  assert!(send(&app, Call::get("/api/v2/vehicles/CAR1/metrics").bearer(&token)).await.body["items"].as_array().is_some_and(|items| items.is_empty()));
  let bad_from = send(&app, Call::get("/api/v2/vehicles/CAR1/history?from=not-a-date").bearer(&token)).await;
  expect(&contract, &bad_from, "vehicle.history.list", 400, Some("validation"));
  let bad_order = send(&app, Call::get("/api/v2/vehicles/CAR1/history?order=newest").bearer(&token)).await;
  expect(&contract, &bad_order, "vehicle.history.list", 400, Some("validation"));
  let desc = send(&app, Call::get("/api/v2/vehicles/CAR1/history?order=desc").bearer(&token)).await;
  expect(&contract, &desc, "vehicle.history.list", 200, None);

  let watched = send(&app, Call::post("/api/v2/vehicles/CAR1/commands?monitor=true").bearer(&token).json("{\"text\":\"stat\"}")).await;
  expect(&contract, &watched, "vehicle.commands.create", 400, Some("validation"));
  assert_eq!(watched.body["errors"][0]["pointer"], "/params/monitor");
  core.commands().attach_module("CAR1", UplinkKind::Mp, Arc::new(Sink));
  let queued = send(&app, Call::post("/api/v2/vehicles/CAR1/commands").bearer(&token).json("{\"text\":\"stat\"}")).await;
  expect(&contract, &queued, "vehicle.commands.create", 202, None);
  let location = queued.headers.get(LOCATION).and_then(|value| value.to_str().ok()).expect("location").to_string();
  assert!(location.contains("/api/v2/vehicles/CAR1/commands/"));
  let command_id = location.rsplit('/').next().expect("id");
  let one = send(&app, Call::get(&format!("/api/v2/vehicles/CAR1/commands/{command_id}")).bearer(&token)).await;
  expect(&contract, &one, "vehicle.command.get", 200, None);
  let missing = send(&app, Call::get("/api/v2/vehicles/CAR1/commands/not-a-uuid").bearer(&token)).await;
  expect(&contract, &missing, "vehicle.command.get", 400, Some("validation"));
  let missing = send(&app, Call::get("/api/v2/vehicles/CAR1/commands/00000000-0000-0000-0000-000000000000").bearer(&token)).await;
  expect(&contract, &missing, "vehicle.command.get", 404, Some("not_found"));
  let list = send(&app, Call::get("/api/v2/vehicles/CAR1/commands").bearer(&token)).await;
  expect(&contract, &list, "vehicle.commands.list", 200, None);
  let list = send(&app, Call::get("/api/v2/vehicles/NOPE/commands").bearer(&token)).await;
  expect(&contract, &list, "vehicle.commands.list", 404, Some("not_found"));

  let users = send(&app, Call::get("/api/v2/users").bearer(&token)).await;
  expect(&contract, &users, "users.list", 200, None);
  let users = send(&app, Call::get("/api/v2/users").bearer(&driver)).await;
  expect(&contract, &users, "users.list", 403, Some("forbidden"));
  let user = send(&app, Call::get("/api/v2/users/driver").bearer(&token)).await;
  expect(&contract, &user, "user.get", 200, None);
  let user = send(&app, Call::get("/api/v2/users/nobody").bearer(&token)).await;
  expect(&contract, &user, "user.get", 404, Some("not_found"));
  let demote = send(&app, Call::patch("/api/v2/users/admin").bearer(&token).merge("{\"admin\":false}")).await;
  expect(&contract, &demote, "user.update", 409, Some("last_admin"));
  let reserved = send(&app, Call::post("/api/v2/users").bearer(&driver).json(&json!({"username": "demo", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract, &reserved, "users.create", 409, Some("conflict"));
  let reserved = send(&app, Call::post("/api/v2/users").bearer(&driver).json(&json!({"username": "DeMo", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract, &reserved, "users.create", 409, Some("conflict"));
  let owner = send(&app, Call::post("/api/v2/users").bearer(&token).json(&json!({"username": "demo", "password": "demo-pass-01"}).to_string())).await;
  expect(&contract, &owner, "users.create", 201, None);
  let temp_user = send(&app, Call::post("/api/v2/users").bearer(&token).json(&json!({"username": "tempone", "password": "temp-pass-01"}).to_string())).await;
  expect(&contract, &temp_user, "users.create", 201, None);
  let updated = send(&app, Call::patch("/api/v2/users/tempone").bearer(&token).merge("{\"email\":\"temp@example.com\"}")).await;
  expect(&contract, &updated, "user.update", 200, None);
  assert_eq!(updated.body["email"], "temp@example.com");
  let kept = send(&app, Call::delete("/api/v2/users/admin").bearer(&token)).await;
  expect(&contract, &kept, "user.delete", 409, Some("last_admin"));
  let deleted = send(&app, Call::delete("/api/v2/users/tempone").bearer(&token)).await;
  expect(&contract, &deleted, "user.delete", 204, None);
  let deleted = send(&app, Call::delete("/api/v2/users/tempone").bearer(&token)).await;
  expect(&contract, &deleted, "user.delete", 404, Some("not_found"));

  let fleet = send(&app, Call::get("/api/v2/admin/vehicles").bearer(&token)).await;
  expect(&contract, &fleet, "admin.vehicles.list", 200, None);
  let fleet = send(&app, Call::get("/api/v2/admin/vehicles").bearer(&driver)).await;
  expect(&contract, &fleet, "admin.vehicles.list", 403, Some("forbidden"));
  let listed = send(&app, Call::get("/api/v2/users/driver/keys").bearer(&token)).await;
  expect(&contract, &listed, "user.keys.list", 200, None);
  let removed = send(&app, Call::delete(&format!("/api/v2/users/driver/keys/{read_id}")).bearer(&token)).await;
  expect(&contract, &removed, "user.keys.delete", 204, None);
  let removed = send(&app, Call::delete(&format!("/api/v2/users/driver/keys/{read_id}")).bearer(&token)).await;
  expect(&contract, &removed, "user.keys.delete", 404, Some("not_found"));
  let listed = send(&app, Call::get("/api/v2/users/nobody/keys").bearer(&token)).await;
  expect(&contract, &listed, "user.keys.list", 404, Some("not_found"));

  let later = send(&app, Call::get("/api/v2/me/totp").bearer(&token)).await;
  expect(&contract, &later, "me.totp.get", 200, None);
  assert_eq!(later.body["enabled"], false);
  assert_eq!(later.body["recovery_codes_remaining"], 0);
  assert!(later.body["enabled_at"].is_null());
  let later = send(&app, Call::post("/api/v2/auth/register").json("{}")).await;
  expect(&contract, &later, "auth.register", 400, Some("validation"));
  let reserved = send(&app, Call::post("/api/v2/auth/register").json(&json!({"username": "demo", "password": "demo-pass-01"}).to_string())).await;
  expect(&contract, &reserved, "auth.register", 409, Some("conflict"));

  let mut huge = Call::post("/api/v2/auth/login").json("{}");
  huge.content_length = Some("70000");
  let large = send(&app, huge).await;
  expect(&contract, &large, "auth.login", 413, Some("payload_too_large"));

  let mut limited = 0;
  for _ in 0..4
    {
    let hit = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "nobody", "password": "not-a-real-password"}).to_string())).await;
    limited = hit.status;
    if hit.status == 429
      {
      expect(&contract, &hit, "auth.login", 429, Some("rate_limited"));
      let retry = hit.headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok()).expect("retry");
      assert!(retry.parse::<u64>().unwrap_or(0) >= 1);
      break;
      }
    }
  assert_eq!(limited, 429, "login was not throttled");

  let _held = hold_permit(auth.hasher());
  let busy = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": "not-the-password"}).to_string())).await;
  expect(&contract, &busy, "auth.login", 503, Some("unavailable"));

  // `/api` and `/api/v1` are HTTP API v1 (SPEC §8.3), not v2. An empty path
  // is Perl's `not found`; a bare prefix is an unrecognised call.
  let old = send(&app, Call::get("/api")).await;
  assert_eq!(old.status, 404);
  assert_eq!(old.body, json!("not found\n"));
  let old = send(&app, Call::get("/api/v1")).await;
  assert_eq!(old.status, 404);
  assert_eq!(old.body, json!("Unrecognised API call\n"));
  let method = send(&app, Call::post("/api/v2").json("{}")).await;
  expect(&contract, &method, "api.get", 405, Some("method_not_allowed"));
  let allow = method.headers.get(ALLOW).and_then(|value| value.to_str().ok()).unwrap_or("");
  assert!(allow.contains("GET"), "{allow}");
  }

/// SPEC §15, contract `ApiInfo.connect`: `api.get` reports where a module or
/// app connects — the host of `http.public_url` when it is set, else the
/// request's host without the port, and the `v2.*` and `mqtt.*` listen
/// ports (0 when a listener is off).
#[tokio::test]
async fn api_get_has_connect_ports_and_host()
  {
  let mut snap = snapshot();
  snap.public_url = "https://ovms.test:8443/base".to_string();
  snap.connect = ovms_http::ListenPorts
    {
    mp: 6867,
    mp_tls: 6870,
    mqtt: 1883,
    mqtt_tls: 8883,
    };
  let (_temp, app, _core, _auth) = lab_with(snap).await;
  let root = send(&app, Call::get("/api/v2")).await;
  assert_eq!(root.status, 200, "{}", root.body);
  assert_eq!(root.body["connect"]["host"], "ovms.test", "the public_url host, no port or path");
  assert_eq!(root.body["connect"]["mp"]["port"], 6867);
  assert_eq!(root.body["connect"]["mp"]["tls_port"], 6870);
  assert_eq!(root.body["connect"]["mqtt"]["port"], 1883);
  assert_eq!(root.body["connect"]["mqtt"]["tls_port"], 8883);
  // Without `public_url` the request's host decides, without the port.
  let (_temp, app, _core, _auth) = lab_with(snapshot()).await;
  let with_host = Call
    {
    host: Some("server.example:6868"),
    ..Call::get("/api/v2")
    };
  let root = send(&app, with_host).await;
  assert_eq!(root.status, 200, "{}", root.body);
  assert_eq!(root.body["connect"]["host"], "server.example");
  assert_eq!(root.body["connect"]["mp"]["port"], 0, "a listener that is off reports 0");
  assert_eq!(root.body["connect"]["mqtt"]["tls_port"], 0);
  }

/// SPEC §9.1 (section 25 decision 18, G8/G11): a vehicle carries an optional
/// `phone`, free text of digits, spaces and `+ - ( )`, at most 32 characters.
/// `vehicles.create` takes it, `vehicle.update` patches and clears it, and
/// `Vehicle` carries it back.
#[tokio::test]
async fn vehicle_phone_round_trip()
  {
  let (temp, app, _core, _auth) = lab().await;
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": password}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();
  // The bootstrap admin must change its password before it may call.
  let changed = send(&app, Call::put("/api/v2/me/password").bearer(&token).json(&json!({"current_password": password, "new_password": "admin-pass-2"}).to_string())).await;
  // SPEC §30 D16: the JWT caller gets a fresh pair.
  assert_eq!(changed.status, 200, "{}", changed.body);
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": "admin-pass-2"}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();

  let created = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "PHONE1", "phone": "+852 5555 0100"}).to_string())).await;
  assert_eq!(created.status, 201, "{}", created.body);
  assert_eq!(created.body["phone"], "+852 5555 0100", "{}", created.body);
  let got = send(&app, Call::get("/api/v2/vehicles/PHONE1").bearer(&token)).await;
  assert_eq!(got.body["phone"], "+852 5555 0100");

  // A value outside the rule is a validation error with the pointer.
  let bad = send(&app, Call::patch("/api/v2/vehicles/PHONE1").bearer(&token).merge(&json!({"phone": "call me; 08:00"}).to_string())).await;
  assert_eq!(bad.status, 400, "{}", bad.body);
  assert_eq!(bad.body["errors"][0]["pointer"], "/phone", "{}", bad.body);

  let cleared = send(&app, Call::patch("/api/v2/vehicles/PHONE1").bearer(&token).merge(&json!({"phone": null}).to_string())).await;
  assert_eq!(cleared.status, 200, "{}", cleared.body);
  assert_eq!(cleared.body["phone"], "");

  let set = send(&app, Call::patch("/api/v2/vehicles/PHONE1").bearer(&token).merge(&json!({"phone": "(852) 5555-0100"}).to_string())).await;
  assert_eq!(set.status, 200, "{}", set.body);
  assert_eq!(set.body["phone"], "(852) 5555-0100");
  let listed = send(&app, Call::get("/api/v2/vehicles").bearer(&token)).await;
  assert!(listed.body["items"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == "PHONE1" && item["phone"] == "(852) 5555-0100")), "{}", listed.body);
  drop(temp);
  }

/// SPEC §33.14: the appearance is a merge patch inside the merge patch. A
/// member that is left out stays, `null` clears, a bad value is refused
/// with its pointer and changes nothing.
#[tokio::test]
async fn vehicle_appearance_round_trip()
  {
  let (temp, app, _core, _auth) = lab().await;
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": password}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();
  // The bootstrap admin must change its password before it may call.
  let changed = send(&app, Call::put("/api/v2/me/password").bearer(&token).json(&json!({"current_password": password, "new_password": "admin-pass-2"}).to_string())).await;
  // SPEC §30 D16: the JWT caller gets a fresh pair.
  assert_eq!(changed.status, 200, "{}", changed.body);
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": "admin-pass-2"}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();

  let contract = contract_lab();
  let none = json!({"model": null, "paint": null, "wheels": null});
  let created = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "LOOK1"}).to_string())).await;
  assert_eq!(created.body["appearance"], none, "{}", created.body);
  let body = |value: Value| json!({"appearance": value}).to_string();

  let set = send(&app, Call::patch("/api/v2/vehicles/LOOK1").bearer(&token).merge(&body(json!({"model": "nissan-leaf-2018", "paint": "#1f5fd0", "wheels": "black"})))).await;
  expect(&contract, &set, "vehicle.update", 200, None);
  let one = send(&app, Call::patch("/api/v2/vehicles/LOOK1").bearer(&token).merge(&body(json!({"paint": "#e9ebea", "wheels": null})))).await;
  let kept = json!({"model": "nissan-leaf-2018", "paint": "#e9ebea", "wheels": null});
  assert_eq!(one.body["appearance"], kept, "{}", one.body);
  for (value, pointer) in [
    (json!({"model": "no spaces"}), "/appearance/model"),
    (json!({"paint": "#E9EBEA"}), "/appearance/paint"),
    (json!({"wheels": 4}), "/appearance/wheels"),
    (json!({"roof": "black"}), "/appearance/roof"),
    (json!("red"), "/appearance"),
    ]
    {
    let bad = send(&app, Call::patch("/api/v2/vehicles/LOOK1").bearer(&token).merge(&body(value))).await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert_eq!(bad.body["errors"][0]["pointer"], pointer, "{}", bad.body);
    }
  // A rename leaves the appearance alone, and every read shows it.
  let renamed = send(&app, Call::patch("/api/v2/vehicles/LOOK1").bearer(&token).merge(&json!({"name": "Leaf"}).to_string())).await;
  assert_eq!(renamed.body["appearance"], kept, "{}", renamed.body);
  let got = send(&app, Call::get("/api/v2/vehicles/LOOK1").bearer(&token)).await;
  expect(&contract, &got, "vehicle.get", 200, None);
  assert_eq!(got.body["appearance"], kept, "{}", got.body);
  let all = send(&app, Call::get("/api/v2/admin/vehicles").bearer(&token)).await;
  expect(&contract, &all, "admin.vehicles.list", 200, None);
  assert!(all.body["items"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == "LOOK1" && item["appearance"] == kept)), "{}", all.body);

  let cleared = send(&app, Call::patch("/api/v2/vehicles/LOOK1").bearer(&token).merge(&body(Value::Null))).await;
  assert_eq!(cleared.body["appearance"], none, "{}", cleared.body);
  drop(temp);
  }

/// SPEC §8.4 (decision 19 G3): `admin.vehicles.list` takes `username` (only
/// that user's vehicles) and `q` (case-insensitive substring over vehicle
/// id, name, phone and the owner's username and email); `users.list` takes
/// `q` over username, email and the ids and names of the user's vehicles.
/// Both answer `total`, the number of matching rows over all pages.
#[tokio::test]
async fn admin_vehicles_filters_by_username_and_q()
  {
  let (temp, app, _core, _auth) = lab().await;
  let password = std::fs::read_to_string(temp.0.join("initial-admin-password")).expect("password file");
  let password = password.trim();
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": password}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();
  let changed = send(&app, Call::put("/api/v2/me/password").bearer(&token).json(&json!({"current_password": password, "new_password": "admin-pass-9"}).to_string())).await;
  assert_eq!(changed.status, 200, "{}", changed.body);
  let login = send(&app, Call::post("/api/v2/auth/login").json(&json!({"username": "admin", "password": "admin-pass-9"}).to_string())).await;
  let token = login.body["access_token"].as_str().expect("access").to_string();

  let driver = send(&app, Call::post("/api/v2/users").bearer(&token).json(&json!({"username": "driver", "password": "driver-pass-1"}).to_string())).await;
  expect(&contract_lab(), &driver, "users.create", 201, None);
  let _ = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "ADMINCAR", "name": "Admin One", "phone": "+852 5555 0100"}).to_string())).await;
  let _ = send(&app, Call::post("/api/v2/vehicles").bearer(&token).json(&json!({"id": "DRIVERCAR", "name": "Driver One", "username": "driver"}).to_string())).await;

  // The username filter: only the driver's vehicles.
  let only = send(&app, Call::get("/api/v2/admin/vehicles?username=driver").bearer(&token)).await;
  expect(&contract_lab(), &only, "admin.vehicles.list", 200, None);
  let ids: Vec<&str> = only.body["items"].as_array().expect("items").iter().filter_map(|item| item["id"].as_str()).collect();
  assert_eq!(ids, vec!["DRIVERCAR"], "{}", only.body);
  assert_eq!(only.body["total"], 1, "{}", only.body);
  // An unknown username matches nothing.
  let none = send(&app, Call::get("/api/v2/admin/vehicles?username=nobody").bearer(&token)).await;
  expect(&contract_lab(), &none, "admin.vehicles.list", 200, None);
  assert!(none.body["items"].as_array().is_some_and(|items| items.is_empty()), "{}", none.body);
  assert_eq!(none.body["total"], 0);
  // `q` matches the vehicle id, the name, the phone, and the owner's name.
  for (query, expect_ids) in
    [
      ("q=drivercar", vec!["DRIVERCAR"]),
      ("q=driver%20one", vec!["DRIVERCAR"]),
      ("q=5555%200100", vec!["ADMINCAR"]),
      ("q=DRIVER", vec!["DRIVERCAR"]),
      ("q=admin", vec!["ADMINCAR"]),
      ]
    {
    let found = send(&app, Call::get(&format!("/api/v2/admin/vehicles?{query}")).bearer(&token)).await;
    expect(&contract_lab(), &found, "admin.vehicles.list", 200, None);
    let ids: Vec<&str> = found.body["items"].as_array().expect("items").iter().filter_map(|item| item["id"].as_str()).collect();
    assert_eq!(ids, expect_ids, "{query}: {}", found.body);
    assert_eq!(found.body["total"], expect_ids.len(), "{query}");
    }
  // A too-long `q` is a validation error.
  let long = "x".repeat(65);
  let refused = send(&app, Call::get(&format!("/api/v2/admin/vehicles?q={long}")).bearer(&token)).await;
  expect(&contract_lab(), &refused, "admin.vehicles.list", 400, Some("validation"));
  assert_eq!(refused.body["errors"][0]["pointer"], "/params/q");

  // `users.list` q reaches the user's vehicles' ids and names.
  let users = send(&app, Call::get("/api/v2/users?q=drivercar").bearer(&token)).await;
  expect(&contract_lab(), &users, "users.list", 200, None);
  let names: Vec<&str> = users.body["items"].as_array().expect("items").iter().filter_map(|item| item["username"].as_str()).collect();
  assert_eq!(names, vec!["driver"], "{}", users.body);
  assert_eq!(users.body["total"], 1);
  let all = send(&app, Call::get("/api/v2/users").bearer(&token)).await;
  expect(&contract_lab(), &all, "users.list", 200, None);
  assert_eq!(all.body["total"], 2, "{}", all.body);
  // Each row carries `vehicle_count`, the vehicles the user owns (owner,
  // 2026-12-20), on the cursor path and on the offset path.
  let fleet = send(&app, Call::get("/api/v2/admin/vehicles?limit=1000").bearer(&token)).await;
  let owned = fleet.body["items"].as_array().expect("items").iter().filter(|item| item["username"] == "driver").count();
  assert!(owned > 0, "the driver owns vehicles here: {}", fleet.body);
  for path in ["/api/v2/users", "/api/v2/users?offset=0&limit=10"]
    {
    let listed = send(&app, Call::get(path).bearer(&token)).await;
    expect(&contract_lab(), &listed, "users.list", 200, None);
    let driver = listed.body["items"].as_array().expect("items").iter().find(|item| item["username"] == "driver").expect("driver row").clone();
    assert_eq!(driver["vehicle_count"], owned, "{path}: {}", listed.body);
    }
  drop(temp);
  }

/// A contract checker for the extra tests, built once per call.
fn contract_lab() -> Contract
  {
  Contract::load()
  }
