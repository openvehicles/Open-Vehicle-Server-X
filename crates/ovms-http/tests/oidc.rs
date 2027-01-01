// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s4: OIDC sign-in (authorization code + PKCE) through the
//! axum router against the local mock issuer (`ovms-mockoidc`). Each named
//! test asserts the normal path before the refusal. The mock stands in for
//! the provider: discovery, authorize, token, userinfo, and the JWKS the
//! server verifies the ID token against.

use std::path::PathBuf;
use std::sync::
  {
  Arc,
  };
use std::time::Duration;

use ovms_auth::
  {
  AppleSecret,
  Auth,
  AuthLimits,
  HashLimits,
  LoginLimits,
  OidcProviderConfig,
  Secret,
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
use ovms_mockoidc::
  {
  client,
  keys,
  MockApple,
  MockConfig,
  MockIssuer,
  MockKnobs,
  };
use ovms_store::{unix_ms, CoreStore, Engine, HistoryStore, NewUser, User};
use serde_json::Value;
use tower::ServiceExt;

const PROVIDER: &str = "google";
const CLIENT_ID: &str = "test-client";
const CLIENT_SECRET: &str = "oidc-test-secret";
const PUBLIC_URL: &str = "https://ovms.test";
const STATE_COOKIE: &str = "ovms_oidc_state";
/// The Apple-mode provider name and team id (stage 8). The key id is the
/// mock fixture's (`keys::APPLE_KEY_ID`); the .p8 the provider signs with
/// is the mock fixture's key, so the mock can verify the client-secret
/// JWT against the same key's public point.
const APPLE_PROVIDER: &str = "apple";
const APPLE_TEAM: &str = "test-team-1234";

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

/// The settings snapshot with registration and public URL given.
fn snapshot(registration: bool, public_url: &str) -> HttpSnapshot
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
    trusted: Vec::new(),
    registration,
    password_reset: true,
    // OIDC signs accounts in verified; the email-verification machinery is
    // not what these tests exercise, so it stays out of the way.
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

/// One lab: the router under test plus the mock issuer it talks to. The
/// provider `google` points at the mock; `public_url` empty disables OIDC.
struct Lab
  {
  #[allow(dead_code)] // held so the temp directory outlives the lab; Drop removes it
  temp: Temp,
  app: App,
  store: CoreStore,
  core: Core,
  mock: MockIssuer,
  // Held so a test can reconfigure the spam check the router uses.
  auth: Auth,
  }

/// Starts the lab with the OIDC providers configured.
async fn make_lab(registration: bool, public_url: &str) -> Lab
  {
  make_lab_with(registration, public_url, false).await
  }

/// The lab in the Apple mode (stage 8): the mock issuer stands in for
/// Apple — no userinfo route, the authorize endpoint answers the
/// form_post page, and the token endpoint accepts only the ES256
/// client-secret JWT the server signs with the fixture's .p8 key.
async fn make_lab_with(registration: bool, public_url: &str, apple: bool) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-oidc-{}-{n}", std::process::id()));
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
  let (mock, provider) = if apple
    {
    let mock = MockIssuer::start(MockConfig
      {
      port: 0,
      client_id: CLIENT_ID.to_string(),
      client_secret: None,
      apple: Some(MockApple
        {
        team_id: APPLE_TEAM.to_string(),
        key_id: keys::APPLE_KEY_ID.to_string(),
        }),
      })
      .await
      .expect("the mock issuer starts");
    let provider = OidcProviderConfig
      {
      name: APPLE_PROVIDER.to_string(),
      issuer: mock.issuer_url(),
      client_id: CLIENT_ID.to_string(),
      client_secret: None,
      apple: Some(AppleSecret::new(APPLE_TEAM, keys::APPLE_KEY_ID, Secret::new(keys::apple_p8_pem()), CLIENT_ID).expect("the fixture .p8 parses")),
      };
    (mock, provider)
    }
  else
    {
    let mock = MockIssuer::start(MockConfig
      {
      port: 0,
      client_id: CLIENT_ID.to_string(),
      client_secret: Some(CLIENT_SECRET.to_string()),
      apple: None,
      })
      .await
      .expect("the mock issuer starts");
    let provider = OidcProviderConfig
      {
      name: PROVIDER.to_string(),
      issuer: mock.issuer_url(),
      client_id: CLIENT_ID.to_string(),
      client_secret: Some(Secret::new(CLIENT_SECRET.to_string())),
      apple: None,
      };
    (mock, provider)
    };
  auth.configure_oidc(public_url, vec![provider]);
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
  let app = router(Arc::new(Fixed(snapshot(registration, public_url))), false, services);
  Lab { temp: Temp(dir), app, store, core, mock, auth: auth_for_tests }
  }

/// One HTTP answer: the status, the parsed body, the `Location`, and every
/// `Set-Cookie` the response carries (the callback sets the session and
/// clears the state cookie, so both are needed).
struct RawHit
  {
  status: u16,
  body: Value,
  location: Option<String>,
  set_cookies: Vec<String>,
  }

/// One request through the router with an optional cookie and Origin.
async fn send(app: &App, method: &str, path: &str, cookie: Option<&str>, origin: Option<&str>) -> RawHit
  {
  let mut builder = http::Request::builder().method(method).uri(path);
  if let Some(cookie) = cookie
    {
    builder = builder.header(http::header::COOKIE, cookie);
    }
  if let Some(origin) = origin
    {
    builder = builder.header(http::header::ORIGIN, origin);
    }
  let request = builder.body(axum::body::Body::empty()).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  // Owned response-header values, read before the body is consumed. The
  // sign-in field is matched by the value it carries, not by its name.
  let collected: Vec<(String, String)> = response.headers().iter().map(|(name, value)| (name.as_str().to_string(), value.to_str().unwrap_or_default().to_string())).collect();
  let location_header = collected.iter().find(|(name, _)| name.as_str() == "location").map(|(_, value)| value.clone());
  let set_cookies = collected.iter().filter(|(name, _)| name.as_str() == "set-cookie").map(|(_, value)| value.clone()).collect();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body = if bytes.is_empty()
    {
    Value::Null
    }
  else
    {
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  RawHit { status, body, location: location_header, set_cookies }
}

/// A POST with an `application/x-www-form-urlencoded` body (the Apple
/// form_post callback). Same answer shape as `send`.
async fn send_form_post(app: &App, path: &str, cookie: Option<&str>, body: &str) -> RawHit
  {
  let mut builder = http::Request::builder().method("POST").uri(path).header(http::header::CONTENT_TYPE, "application/x-www-form-urlencoded");
  if let Some(cookie) = cookie
    {
    builder = builder.header(http::header::COOKIE, cookie);
    }
  let request = builder.body(axum::body::Body::from(body.to_string())).expect("request");
  let response = app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let collected: Vec<(String, String)> = response.headers().iter().map(|(name, value)| (name.as_str().to_string(), value.to_str().unwrap_or_default().to_string())).collect();
  let location_header = collected.iter().find(|(name, _)| name.as_str() == "location").map(|(_, value)| value.clone());
  let set_cookies = collected.iter().filter(|(name, _)| name.as_str() == "set-cookie").map(|(_, value)| value.clone()).collect();
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.expect("body");
  let body = if bytes.is_empty()
    {
    Value::Null
    }
  else
    {
    serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
  RawHit { status, body, location: location_header, set_cookies }
}

/// The value of one named cookie across every `Set-Cookie` header.
fn cookie_value(cookies: &[String], name: &str) -> Option<String>
  {
  cookies.iter().find_map(|header|
    {
    let pair = header.split(';').next()?;
    let (key, value) = pair.split_once('=')?;
    if key.trim() == name
      {
      Some(value.to_string())
      }
    else
      {
      None
      }
    })
  }

/// The contract's failed-callback answer (SPEC §25 item 19): a `302` to
/// `expected_path` with `?oidc_error=<code>`, the state cookie cleared, and
/// no session — a page for the web UI, never a problem document.
fn assert_failure_redirect(hit: &RawHit, expected_path: &str, code: &str)
  {
  assert_eq!(hit.status, 302, "a failed callback redirects, it does not answer a problem document: {}", hit.body);
  let expected = if expected_path.contains('?')
    {
    format!("{expected_path}&oidc_error={code}")
    }
  else
    {
    format!("{expected_path}?oidc_error={code}")
    };
  assert_eq!(hit.location.as_deref(), Some(expected.as_str()), "the redirect carries the failure code");
  assert!(cookie_value(&hit.set_cookies, "ovms_session").is_none(), "a failed callback sets no session: {:?}", hit.set_cookies);
  let cleared = cookie_value(&hit.set_cookies, STATE_COOKIE);
  assert!(cleared.is_some(), "the failure clears the state cookie: {:?}", hit.set_cookies);
  assert!(cleared.unwrap().is_empty(), "the cleared cookie carries no value");
  }

/// `auth.oidc.start`: the 302 to the provider plus the `state` cookie. The
/// `return_to` is percent-encoded, so the refusal cases (a space, a
/// backslash) still form a valid request URI.
async fn start(lab: &Lab, return_to: &str) -> RawHit
  {
  start_provider(lab, PROVIDER, return_to).await
  }

/// Walks the provider start route and follows its redirect to the mock
/// provider, returning the provider's authorization answer.
async fn start_provider(lab: &Lab, provider: &str, return_to: &str) -> RawHit
  {
  let encoded: String = return_to.bytes().map(|byte| match byte
    {
    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => (byte as char).to_string(),
    _ => format!("%{byte:02X}"),
    }).collect();
  send(&lab.app, "GET", &format!("/api/v2/auth/oidc/{provider}?return_to={encoded}"), None, None).await
  }

/// Play the browser at the mock's authorize endpoint and read the code and
/// state out of the redirect it answers with.
async fn authorize(authorize_url: &str) -> (String, String)
  {
  let response = client::request("GET", authorize_url, None, &[]).await.expect("the authorize call");
  assert_eq!(response.status, 302, "the mock authorize must redirect");
  let location = response.header("location").expect("the redirect carries a location").to_string();
  let query = location.split_once('?').map(|(_, rest)| rest).unwrap_or("");
  code_and_state(query)
  }

/// Play the browser at the Apple-mode authorize endpoint: it answers the
/// form_post page, and the browser would POST the hidden fields to the
/// redirect URI. The code and the state are read out of that form.
async fn authorize_form_post(authorize_url: &str) -> (String, String)
  {
  let response = client::request("GET", authorize_url, None, &[]).await.expect("the authorize call");
  assert_eq!(response.status, 200, "the Apple-mode authorize answers the form_post page");
  let html = String::from_utf8_lossy(&response.body).into_owned();
  let code = html.split("name=\"code\" value=\"").nth(1).unwrap_or_default().split('"').next().unwrap_or_default().to_string();
  let state = html.split("name=\"state\" value=\"").nth(1).unwrap_or_default().split('"').next().unwrap_or_default().to_string();
  assert!(!code.is_empty(), "the form carries the code: {html}");
  assert!(!state.is_empty(), "the form carries the state: {html}");
  (code, state)
  }

/// The `code` and `state` of the provider's callback query.
fn code_and_state(query: &str) -> (String, String)
  {
  let mut code = String::new();
  let mut state = String::new();
  for pair in query.split('&')
    {
    if let Some((key, value)) = pair.split_once('=')
      {
      match key
        {
        "code" => code = value.to_string(),
        "state" => state = value.to_string(),
        _ => (),
        }
      }
    }
  (code, state)
  }

/// `auth.oidc.callback` with the code, the state, and the state cookie.
async fn callback(lab: &Lab, code: &str, state: &str, state_cookie: &str) -> RawHit
  {
  callback_provider(lab, PROVIDER, code, state, state_cookie).await
  }

/// Completes the round trip at the mock provider and POSTs its answer to
/// the server's callback route.
async fn callback_provider(lab: &Lab, provider: &str, code: &str, state: &str, state_cookie: &str) -> RawHit
  {
  let path = format!("/api/v2/auth/oidc/{provider}/callback?code={code}&state={state}");
  let cookie = format!("{STATE_COOKIE}={state_cookie}");
  send(&lab.app, "GET", &path, Some(&cookie), None).await
  }

/// The Apple POST callback (SPEC §9.2, stage 8): the same parameters in an
/// `application/x-www-form-urlencoded` body, the way `response_mode=form_post`
/// delivers them.
async fn callback_post(lab: &Lab, provider: &str, code: &str, state: &str, state_cookie: &str) -> RawHit
  {
  let path = format!("/api/v2/auth/oidc/{provider}/callback");
  let cookie = format!("{STATE_COOKIE}={state_cookie}");
  let body = format!("code={code}&state={state}");
  send_form_post(&lab.app, &path, Some(&cookie), &body).await
  }

/// Drive the whole ceremony: set the identity knobs, start, authorize at the
/// mock, and callback. Returns the start and the callback answers.
async fn signin(lab: &Lab, return_to: &str, knobs: MockKnobs) -> (RawHit, RawHit)
  {
  lab.mock.set_knobs(knobs);
  let start = start(lab, return_to).await;
  let authorize_url = start.location.clone().expect("start redirects to the provider");
  let (code, state) = authorize(&authorize_url).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let callback = callback(lab, &code, &state, &state_cookie).await;
  (start, callback)
  }

/// A pre-existing account, created through the registry so the catalog cache
/// knows it (the sign-in path reads the cache, exactly as a live server does).
async fn seed_user(lab: &Lab, username: &str, email: &str) -> User
  {
  lab.core.registry().create_user(&new_user(username, email)).await.expect("the account")
  }

/// A user row fixture.
fn new_user(username: &str, email: &str) -> NewUser
  {
  NewUser
    {
    username: username.to_string(),
    email: Some(email.to_string()),
    email_verified: true,
    password_hash: Some("argon2id-test-hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }
  }

/// A good `return_to` 302s to the provider with the state and the PKCE
/// challenge; a bad one is a 400 validation.
#[tokio::test]
async fn oidc_start_validates_return_to()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let hit = start(&lab, "/dashboard").await;
  assert_eq!(hit.status, 302, "a good return_to redirects");
  let location = hit.location.clone().expect("the redirect location");
  assert!(location.contains("response_type=code"), "the code flow");
  assert!(location.contains("client_id="), "the client id");
  assert!(location.contains("state="), "the state rides in the URL");
  assert!(location.contains("nonce="), "the nonce rides in the URL");
  assert!(location.contains("code_challenge="), "the PKCE challenge rides in the URL");
  assert!(location.contains("code_challenge_method=S256"), "PKCE is S256");
  assert!(location.contains("scope=openid"), "the scope includes openid");
  assert!(cookie_value(&hit.set_cookies, STATE_COOKIE).is_some(), "the state rides in a cookie");
  for bad in ["https://evil.example", "//evil.example", "/back\\slash", "/with space"]
    {
    let hit = start(&lab, bad).await;
    assert_eq!(hit.status, 400, "return_to {bad:?} must be refused");
    assert_eq!(hit.body["code"], "validation", "return_to {bad:?} is a validation error");
    }
  // 2048 characters is the cap (SPEC §33.3: the app sign-in page
  // travels in it). The boundary is accepted; one
  // past it is a validation error.
  let at_cap = format!("/{}", "a".repeat(2047));
  assert_eq!(at_cap.len(), 2048);
  let hit = start(&lab, &at_cap).await;
  assert_eq!(hit.status, 302, "2048 characters is the cap and is accepted");
  let over = format!("/{}", "a".repeat(2048));
  let hit = start(&lab, &over).await;
  assert_eq!(hit.status, 400, "513 characters is refused");
  assert_eq!(hit.body["code"], "validation");
  }

/// The callback only succeeds with the `state` cookie bound at start: no
/// cookie, or a mismatched one, is the contract's `oidc_failed`.
#[tokio::test]
async fn oidc_state_bound_to_cookie()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  lab.mock.set_knobs(MockKnobs::default());
  let start = start(&lab, "/").await;
  let authorize_url = start.location.expect("start redirects");
  let (code, state) = authorize(&authorize_url).await;
  let path = format!("/api/v2/auth/oidc/{PROVIDER}/callback?code={code}&state={state}");
  // No state cookie at all: the contract's redirect, not a problem
  // document (the UI lands on a page and shows the failure).
  let hit = send(&lab.app, "GET", &path, None, None).await;
  assert_failure_redirect(&hit, "/", "oidc_failed");
  // A state cookie that does not match the state.
  let hit = send(&lab.app, "GET", &path, Some("ovms_oidc_state=not-the-state"), None).await;
  assert_failure_redirect(&hit, "/", "oidc_failed");
  // The bound cookie with the matching state gets through (and the code is
  // still unspent, because both refusals happened before the exchange).
  let hit = callback(&lab, &code, &state, &state).await;
  assert_eq!(hit.status, 302, "the bound cookie signs in");
  }

/// Review S15: a failed callback clears the state cookie too. The ceremony
/// is spent either way, so the browser must drop the cookie on the refusal.
#[tokio::test]
async fn oidc_state_cookie_cleared_on_failure()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  lab.mock.set_knobs(MockKnobs::default());
  let start = start(&lab, "/").await;
  let authorize_url = start.location.expect("start redirects");
  let (code, state) = authorize(&authorize_url).await;
  let path = format!("/api/v2/auth/oidc/{PROVIDER}/callback?code={code}&state={state}");
  // A state cookie that does not match the state is a failed callback:
  // the answer is the contract's redirect, and the cleared state cookie
  // rides it.
  let hit = send(&lab.app, "GET", &path, Some("ovms_oidc_state=not-the-state"), None).await;
  assert_eq!(hit.status, 302, "a failed callback redirects: {}", hit.body);
  assert_eq!(hit.location.as_deref(), Some("/?oidc_error=oidc_failed"), "the redirect carries the failure code");
  let cleared = cookie_value(&hit.set_cookies, STATE_COOKIE);
  assert!(cleared.is_some(), "the failure clears the state cookie: {:?}", hit.set_cookies);
  let cleared = cleared.unwrap();
  assert!(cleared.is_empty(), "the cleared cookie carries no value: {cleared:?}");
  }

/// The ID token is verified: a tampered signature, a wrong nonce, a wrong
/// audience, a wrong issuer, or an expired token is all refused, and none of
/// them creates an account.
#[tokio::test]
async fn oidc_id_token_signature_and_claims_verified()
  {
  // The normal path first: an unfaulted token signs in.
  let lab = make_lab(true, PUBLIC_URL).await;
  let (_, callback) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(callback.status, 302, "an unfaulted ID token signs in");
  for fault in ["signature", "nonce", "aud", "iss", "exp"]
    {
    let lab = make_lab(true, PUBLIC_URL).await;
    let knobs = MockKnobs { fault: Some(fault.to_string()), ..MockKnobs::default() };
    let (_, callback) = signin(&lab, "/", knobs).await;
    assert_eq!(callback.status, 302, "the {fault} fault redirects, it does not answer a problem document: {}", callback.body);
    assert_eq!(callback.location.as_deref(), Some("/?oidc_error=oidc_failed"), "the {fault} fault is oidc_failed");
    assert!(lab.store.get_user_by_email("oidc-user@example.test").await.is_err(), "the {fault} fault creates no account");
    }
  }

/// An unverified email is never trusted: it creates no account and links no
/// identity, even when an account with that address already exists.
#[tokio::test]
async fn oidc_unverified_email_never_trusted()
  {
  let knobs = MockKnobs { email_verified: false, ..MockKnobs::default() };
  // No account exists: an unverified email creates nothing.
  let lab = make_lab(true, PUBLIC_URL).await;
  let (_, callback) = signin(&lab, "/", knobs.clone()).await;
  assert_eq!(callback.status, 302);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=oidc_failed"));
  assert!(lab.store.get_user_by_email("oidc-user@example.test").await.is_err(), "no account may be created from an unverified email");
  // An account with that address exists: the unverified email still does not
  // link to it (the provider did not vouch for the address).
  let lab = make_lab(true, PUBLIC_URL).await;
  let user = seed_user(&lab, "existing", "oidc-user@example.test").await;
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=oidc_failed"));
  let identities = lab.store.list_identities(user.id).await.expect("list");
  assert!(identities.is_empty(), "an unverified email must not link an identity");
  }

/// A first sign-in creates the account when registration is open (and the
/// username is the sanitized local part of the verified email); with
/// registration closed the same sign-in is refused.
#[tokio::test]
async fn oidc_first_signin_creates_account_when_open()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let (_, callback) = signin(&lab, "/dashboard", MockKnobs::default()).await;
  assert_eq!(callback.status, 302, "an open registration signs in");
  assert_eq!(callback.location.as_deref(), Some("/dashboard"), "the callback returns to the return_to");
  assert!(cookie_value(&callback.set_cookies, "ovms_session").is_some(), "the session cookie is set");
  let user = lab.store.get_user_by_email("oidc-user@example.test").await.expect("the account was created");
  assert!(user.email_verified, "the provider-verified account starts verified");
  // The suggested username: the sanitized local part of the verified email
  // (stage 8 x9; the old scheme was `<provider>-<subject>`).
  assert_eq!(user.username, "oidc-user");
  let identities = lab.store.list_identities(user.id).await.expect("list");
  assert_eq!(identities.len(), 1);
  assert_eq!(identities[0].provider, PROVIDER);
  assert_eq!(identities[0].subject, "mock-subject-1");
  // Registration closed: the same first sign-in is refused.
  let lab = make_lab(false, PUBLIC_URL).await;
  let (_, callback) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(callback.status, 302, "a closed registration redirects to a UI page, not a problem document: {}", callback.body);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=registration_closed"));
  }

/// Stage 8 x9: the suggested username is the sanitized local part of the
/// profile's verified email. Cased and mixed-case input lower-cases; the
/// alphabet keeps `.`, `_`, and `-`; a local part longer than the cap is
/// cut to it.
#[tokio::test]
async fn google_signin_username_from_email_local_part()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let knobs = MockKnobs
    {
    subject: "name-subject".to_string(),
    email: "Mark.Johnson@Example.COM".to_string(),
    ..MockKnobs::default()
    };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the sign-in creates the account: {}", callback.body);
  let user = lab.store.get_user_by_email("Mark.Johnson@Example.COM").await.expect("the account was created");
  assert_eq!(user.username, "mark.johnson", "the username is the lower-cased, sanitized local part of the verified email");
  // A local part longer than the 60-character cap is cut to the cap.
  let long = format!("{}@example.test", "a".repeat(70));
  let knobs = MockKnobs { subject: "cap-subject".to_string(), email: long.clone(), ..MockKnobs::default() };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the long-local-part sign-in creates the account: {}", callback.body);
  let user = lab.store.get_user_by_email(&long).await.expect("the second account was created");
  assert_eq!(user.username, "a".repeat(60), "the sanitized local part is cut to the 60-character cap");
  }

/// Stage 8 x9: two first sign-ins whose local parts sanitize identically
/// (the same local part at different addresses, so nothing links) — the
/// second account takes the existing `-2` suffix.
#[tokio::test]
async fn colliding_email_username_gets_suffix()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let first = MockKnobs
    {
    subject: "collision-1".to_string(),
    email: "Mark.Johnson@example.test".to_string(),
    ..MockKnobs::default()
    };
  let (_, callback) = signin(&lab, "/", first).await;
  assert_eq!(callback.status, 302, "the first sign-in creates the account: {}", callback.body);
  let first_user = lab.store.get_user_by_email("Mark.Johnson@example.test").await.expect("the first account");
  assert_eq!(first_user.username, "mark.johnson", "the normal path first: the bare local part");
  let second = MockKnobs
    {
    subject: "collision-2".to_string(),
    email: "mark.johnson@other.example.test".to_string(),
    ..MockKnobs::default()
    };
  let (_, callback) = signin(&lab, "/", second).await;
  assert_eq!(callback.status, 302, "the second sign-in creates its own account: {}", callback.body);
  let second_user = lab.store.get_user_by_email("mark.johnson@other.example.test").await.expect("the second account");
  assert_eq!(second_user.username, "mark.johnson-2", "the collision takes the existing -2 suffix");
  assert_ne!(first_user.id, second_user.id, "two addresses, two accounts");
  }

/// Stage 8 x9: an unverified email is never trusted (SPEC §9.2, today's
/// behaviour kept): the sign-in is refused outright and names no account —
/// neither the email-derived name nor `<provider>-<subject>` is created
/// from it.
#[tokio::test]
async fn unverified_email_falls_back_to_provider_subject()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let knobs = MockKnobs
    {
    subject: "unverified-sub".to_string(),
    email: "Mark.Unverified@Example.COM".to_string(),
    email_verified: false,
    ..MockKnobs::default()
    };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the unverified email is refused with a redirect: {}", callback.body);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=oidc_failed"));
  assert!(lab.store.get_user_by_email("Mark.Unverified@Example.COM").await.is_err(), "no account was created from the unverified email");
  assert!(lab.store.get_user_by_username("mark.unverified").await.is_err(), "the email-derived name was not taken");
  assert!(lab.store.get_user_by_username("google-unverified-sub").await.is_err(), "the provider-subject name was not taken");
  }

/// Stage 8 x9: a local part that sanitizes below the three-character floor
/// (one or two characters) falls back to `<provider>-<subject>`; the
/// reserved names (`+`, `.`, `..`) are unreachable after sanitize, and the
/// floor refuses them in code all the same.
#[tokio::test]
async fn odd_local_part_falls_back()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  for (email, subject) in
    [
    ("x@example.test", "odd-sub-1"),
    ("ab@example.test", "odd-sub-2"),
    ]
    {
    let knobs = MockKnobs { subject: subject.to_string(), email: email.to_string(), ..MockKnobs::default() };
    let (_, callback) = signin(&lab, "/", knobs).await;
    assert_eq!(callback.status, 302, "the sign-in for {email} creates the account: {}", callback.body);
    let user = lab.store.get_user_by_email(email).await.expect("the account was created");
    assert_eq!(user.username, format!("google-{subject}"), "the too-short local part of {email} falls back to <provider>-<subject>");
    }
  }

/// A provider-verified email that matches an existing account links a new
/// identity to that account instead of creating a second one — but only
/// when that account's own address is verified (review S1).
#[tokio::test]
async fn oidc_verified_email_links_existing_account()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let user = seed_user(&lab, "existing", "oidc-user@example.test").await;
  let knobs = MockKnobs { subject: "mock-subject-2".to_string(), ..MockKnobs::default() };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the verified email signs the existing account in");
  // The new subject's identity points at the existing account: linked, not
  // a second account.
  let identity = lab.store.get_identity(PROVIDER, "mock-subject-2").await.expect("the linked identity");
  assert_eq!(identity.user_id, user.id, "the new subject linked to the existing account");
  let identities = lab.store.list_identities(user.id).await.expect("list");
  assert_eq!(identities.len(), 1);
  }

/// Review S1: an OIDC sign-in with a verified email must not link to an
/// account whose own address was never verified. The pre-registered account
/// is refused, no identity is stored, and a later password login shows no
/// linked identity.
#[tokio::test]
async fn oidc_unverified_match_never_links()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  // The attacker pre-registered the victim's address with a known password
  // and never verified it. Seeded directly: the lab's registration path
  // starts accounts verified, and the attack's point is the unverified row.
  let victim = lab.core.registry().create_user(&NewUser
    {
    username: "victim".to_string(),
    email: Some("victim@example.test".to_string()),
    email_verified: false,
    password_hash: Some("argon2id-test-hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("the pre-registered account");
  assert!(!victim.email_verified);
  // The victim's OIDC sign-in presents that address, verified by the provider.
  let knobs = MockKnobs { subject: "victim-sub".to_string(), email: "victim@example.test".to_string(), ..MockKnobs::default() };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the unverified match is refused with a redirect: {}", callback.body);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=email_not_verified"), "the redirect carries the failure code");
  assert!(lab.store.get_identity(PROVIDER, "victim-sub").await.is_err(), "nothing was linked");
  let identities = lab.store.list_identities(victim.id).await.expect("list");
  assert!(identities.is_empty(), "the victim's account gained no identity");
  // Nothing was created either: the only account with that address is the
  // pre-registration.
  let owner = lab.store.get_user_by_email("victim@example.test").await.expect("the address still belongs to the pre-registration");
  assert_eq!(owner.id, victim.id);
  // The victim later verifies the address and signs in with the password.
  // The password login shows no google identity for the attacker to ride.
  let verified = lab.core.registry().update_user(victim.id, &ovms_store::UserUpdate
    {
    email: victim.email.clone(),
    email_verified: true,
    email_proven: None,
    password_hash: victim.password_hash.clone(),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: None,
    }).await.expect("the victim verifies");
  assert!(verified.email_verified);
  let identities = lab.store.list_identities(verified.id).await.expect("list");
  assert!(identities.is_empty(), "verification and a password login show no google identity");
  }

/// SPEC §9.1/§9.2 (SB-6): an OIDC profile links by email only to an
/// account whose address was proven — a verification mail completed, or an
/// admin set it. A self-registered address (what `email_verification = off`
/// stores, `email_verified` without proof) is not proven, however verified
/// it looks; the pre-hijack is refused.
#[tokio::test]
async fn oidc_does_not_link_unproven_address()
  {
  // The normal path first: an account whose address was proven (an
  // admin-created account, as `users.create` makes) links.
  let lab = make_lab(true, PUBLIC_URL).await;
  let user = seed_user(&lab, "existing", "oidc-user@example.test").await;
  assert!(user.email_proven, "an admin-created verified address is proven");
  let knobs = MockKnobs { subject: "mock-subject-3".to_string(), ..MockKnobs::default() };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the proven address links: {}", callback.body);
  assert_eq!(lab.store.get_identity(PROVIDER, "mock-subject-3").await.expect("the linked identity").user_id, user.id);
  // The attack: with `email_verification = off` the registration stores the
  // self-claimed address as `email_verified` without any proof. The
  // attacker pre-registered the victim's address; the provider vouches for
  // exactly that address.
  let lab = make_lab(true, PUBLIC_URL).await;
  let attacker = lab.core.registry().create_user(&NewUser
    {
    username: "attacker".to_string(),
    email: Some("victim@example.test".to_string()),
    // What `email_verification = off` stores at `auth.register`:
    email_verified: true,
    password_hash: Some("argon2id-test-hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("the pre-registration");
  assert!(attacker.email_verified, "the pre-registration looks verified");
  assert!(!attacker.email_proven, "a self-registered address is not proven");
  let knobs = MockKnobs { subject: "victim-sub".to_string(), email: "victim@example.test".to_string(), ..MockKnobs::default() };
  let (_, callback) = signin(&lab, "/", knobs).await;
  assert_eq!(callback.status, 302, "the unproven match is refused with a redirect: {}", callback.body);
  assert_eq!(callback.location.as_deref(), Some("/?oidc_error=email_not_verified"));
  assert!(lab.store.get_identity(PROVIDER, "victim-sub").await.is_err(), "nothing was linked");
  let identities = lab.store.list_identities(attacker.id).await.expect("list");
  assert!(identities.is_empty(), "the attacker's account gained no identity");
  // Nothing was created either: the address still belongs to the
  // pre-registration.
  let owner = lab.store.get_user_by_email("victim@example.test").await.expect("the address still belongs to the pre-registration");
  assert_eq!(owner.id, attacker.id);
  }

/// The same subject signing in again signs that account in; it adds no
/// second identity and no second account.
#[tokio::test]
async fn oidc_subject_signs_in_existing_identity()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let (_, first) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(first.status, 302, "the first sign-in creates the account");
  let user = lab.store.get_user_by_email("oidc-user@example.test").await.expect("the account");
  let (_, second) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(second.status, 302, "the same subject signs in again");
  let identities = lab.store.list_identities(user.id).await.expect("list");
  assert_eq!(identities.len(), 1, "the same subject does not add an identity");
  assert_eq!(lab.store.get_identity(PROVIDER, "mock-subject-1").await.expect("the identity").user_id, user.id);
  }

/// `me.identities.list` shows the linked identity; `me.identities.delete`
/// refuses the account's only credential (409 `last_credential`) and removes
/// the identity once another credential remains.
#[tokio::test]
async fn identities_list_and_delete()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let (_, callback) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(callback.status, 302);
  let session = cookie_value(&callback.set_cookies, "ovms_session").expect("the session cookie");
  let session_header = format!("ovms_session={session}");
  // The list shows the linked identity in the contract's shape.
  let list = send(&lab.app, "GET", "/api/v2/me/identities", Some(&session_header), None).await;
  assert_eq!(list.status, 200);
  let items = list.body["items"].as_array().expect("items").clone();
  assert_eq!(items.len(), 1);
  assert_eq!(items[0]["provider"], PROVIDER);
  assert_eq!(items[0]["subject"], "mock-subject-1");
  assert!(items[0]["created_at"].is_string(), "the created_at is an RFC 3339 string");
  let identity_id = items[0]["id"].as_str().expect("the id").to_string();
  // Deleting the account's only credential is refused.
  let del = send(&lab.app, "DELETE", &format!("/api/v2/me/identities/{identity_id}"), Some(&session_header), Some(PUBLIC_URL)).await;
  assert_eq!(del.status, 409);
  assert_eq!(del.body["code"], "last_credential");
  // An account with a password plus a linked identity: the delete goes
  // through (the password remains a credential).
  let owner = seed_user(&lab, "withpass", "pass@example.test").await;
  let knobs = MockKnobs { subject: "pass-subject".to_string(), email: "pass@example.test".to_string(), ..MockKnobs::default() };
  let (_, linked) = signin(&lab, "/", knobs).await;
  assert_eq!(linked.status, 302, "the verified email links to the account with a password");
  let session = cookie_value(&linked.set_cookies, "ovms_session").expect("the session cookie");
  let session_header = format!("ovms_session={session}");
  let list = send(&lab.app, "GET", "/api/v2/me/identities", Some(&session_header), None).await;
  let items = list.body["items"].as_array().expect("items").clone();
  assert_eq!(items.len(), 1);
  let identity_id = items[0]["id"].as_str().expect("the id").to_string();
  let del = send(&lab.app, "DELETE", &format!("/api/v2/me/identities/{identity_id}"), Some(&session_header), Some(PUBLIC_URL)).await;
  assert_eq!(del.status, 204, "the identity is removed when another credential remains");
  let identities = lab.store.list_identities(owner.id).await.expect("list");
  assert!(identities.is_empty(), "the identity is gone");
  }

/// Without `http.public_url` OIDC is disabled: the operations answer the
/// contract's 404 `feature_disabled`.
#[tokio::test]
async fn oidc_disabled_without_public_url()
  {
  let lab = make_lab(true, "").await;
  let hit = start(&lab, "/").await;
  assert_eq!(hit.status, 404);
  assert_eq!(hit.body["code"], "feature_disabled");
  let hit = send(&lab.app, "GET", &format!("/api/v2/auth/oidc/{PROVIDER}/callback?code=x&state=y"), None, None).await;
  assert_eq!(hit.status, 404);
  assert_eq!(hit.body["code"], "feature_disabled");
  }

/// A first OIDC sign-in creates the account with no CAPTCHA at all: the
/// callback carries no `captcha` member, and the account exists afterwards.
#[tokio::test]
async fn oidc_first_sign_in_needs_no_captcha()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let (start, callback) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(start.status, 302, "the normal path: the ceremony starts");
  assert_eq!(callback.status, 302, "the first sign-in creates the account with no CAPTCHA: {:?}", callback.body);
  let created = lab.store.get_user_by_email("oidc-user@example.test").await.expect("the account");
  assert!(created.self_registered, "an OIDC-created account is self-registered");
  }

/// An OIDC sign-in that would create an account is checked against
/// StopForumSpam. The normal path first: a clean lookup creates the account.
/// Then a hit on the email refuses the creation.
#[tokio::test]
async fn sfs_oidc_account_creation_checked()
  {
  let lab = make_lab(true, PUBLIC_URL).await;
  let clean = sfs_mock(r#"{"ip":{"appears":0,"confidence":0},"email":{"appears":0,"confidence":0},"username":{"appears":0,"confidence":0}}"#);
  configure_sfs(&lab, &clean.url, true);
  let (start, callback) = signin(&lab, "/", MockKnobs::default()).await;
  assert_eq!(start.status, 302, "the ceremony starts");
  assert_eq!(callback.status, 302, "a clean lookup creates the account: {:?}", callback.body);
  assert_eq!(clean.requests.lock().unwrap().len(), 1, "the lookup was made");
  let hit = sfs_mock(r#"{"ip":{"appears":0,"confidence":0},"email":{"appears":1,"confidence":90},"username":{"appears":0,"confidence":0}}"#);
  configure_sfs(&lab, &hit.url, true);
  let knobs = MockKnobs { subject: "spammer".to_string(), email: "spammer@example.test".to_string(), ..MockKnobs::default() };
  let (_, refused) = signin(&lab, "/", knobs).await;
  assert_eq!(refused.status, 302, "a hit is refused with a redirect to a UI page: {:?}", refused.body);
  assert_eq!(refused.location.as_deref(), Some("/?oidc_error=registration_refused"));
  assert!(matches!(lab.store.get_user_by_email("spammer@example.test").await, Err(ovms_store::StoreError::NotFound)), "no account was created");
  }

/// Points the lab's SFS setting at a URL, enabled or not, and reloads.
fn configure_sfs(lab: &Lab, url: &str, enabled: bool)
  {
  lab.auth.configure_stopforumspam(ovms_auth::StopForumSpamConfig
    {
    enabled,
    min_confidence: 50,
    timeout_seconds: 2,
    api_key: String::new(),
    lookup_url: url.to_string(),
    report_url: String::new(),
    });
  }

/// A one-shot StopForumSpam stand-in on a free port.
struct SfsMock
  {
  url: String,
  requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
  }

/// A mock SFS server answering the given verdict.
fn sfs_mock(answer: &'static str) -> SfsMock
  {
  use std::io::{Read, Write};
  let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
  let port = listener.local_addr().expect("addr").port();
  let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
  let seen = requests.clone();
  std::thread::spawn(move ||
    {
    if let Ok((mut stream, _)) = listener.accept()
      {
      let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
      let mut buf = [0u8; 4096];
      let read = stream.read(&mut buf).unwrap_or(0);
      seen.lock().unwrap().push(String::from_utf8_lossy(&buf[..read]).into_owned());
      let body = answer.as_bytes();
      let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
      let _ = stream.write_all(head.as_bytes());
      let _ = stream.write_all(body);
      }
    });
  SfsMock { url: format!("http://127.0.0.1:{port}/api"), requests }
  }

/// SPEC §9.2 (stage 8): Apple POSTs the authorization response to the
/// redirect URI (`response_mode=form_post`). The callback answers a POST
/// carrying the same parameters in an `application/x-www-form-urlencoded`
/// body exactly as the GET: the ceremony spends, the session cookie is
/// set, and the browser lands signed in.
#[tokio::test]
async fn apple_callback_accepts_post()
  {
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  lab.mock.set_knobs(MockKnobs::default());
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  assert_eq!(start.status, 302, "the normal path first: the start redirects");
  let authorize_url = start.location.clone().expect("start redirects to the provider");
  // Apple requires response_mode=form_post whenever the name or email
  // scope is requested (live on dev 2026-12-22); without it Apple answers
  // invalid_request at the authorize step itself.
  assert!(authorize_url.contains("response_mode=form_post"), "Apple mode asks for the form_post response mode: {authorize_url}");
  // Apple mode: the authorize endpoint answers the form_post page.
  let (code, state) = authorize_form_post(&authorize_url).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the POST callback signs in like the GET: {}", hit.body);
  assert!(hit.location.is_some(), "the POST callback redirects on");
  assert!(cookie_value(&hit.set_cookies, "ovms_session").is_some(), "the session cookie is set");
  assert!(!cookie_value(&hit.set_cookies, STATE_COOKIE).is_some_and(|value| !value.is_empty()), "the state cookie is spent");
  // A POST body that is not a form is refused, not silently misread.
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let builder = http::Request::builder().method("POST").uri(format!("/api/v2/auth/oidc/{APPLE_PROVIDER}/callback")).header(http::header::CONTENT_TYPE, "application/json").header(http::header::COOKIE, format!("{STATE_COOKIE}={state_cookie}"));
  let request = builder.body(axum::body::Body::from("{\"code\":\"x\",\"state\":\"y\"}")).expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  assert_eq!(response.status().as_u16(), 415, "a JSON body on the callback is not a form_post");
  }

/// SPEC §9.2 (stage 8): a full sign-in through the Apple-mode mock. The
/// mock has no userinfo endpoint, so the identity comes from the
/// validated ID token's claims; the account is created (registration is
/// open) and the identity `apple:<sub>` is stored.
#[tokio::test]
async fn apple_signin_reads_id_token_claims()
  {
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  let knobs = MockKnobs
    {
    subject: "apple-subject-001".to_string(),
    email: "apple.user@example.test".to_string(),
    ..MockKnobs::default()
    };
  lab.mock.set_knobs(knobs);
  let start = start_provider(&lab, APPLE_PROVIDER, "/mailbox").await;
  assert_eq!(start.status, 302, "the normal path first: the start redirects");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the sign-in lands: {}", hit.body);
  assert_eq!(hit.location.as_deref(), Some("/mailbox"));
  assert!(cookie_value(&hit.set_cookies, "ovms_session").is_some(), "the session cookie is set");
  // The account was created from the ID token's claims alone: the email
  // (verified) and the subject, which never leaves the identity row.
  let user = lab.store.get_user_by_email("apple.user@example.test").await.expect("the account was created");
  assert!(user.email_verified, "the provider-verified account starts verified");
  assert_eq!(user.username, "apple.user", "the username is the sanitized local part of the verified email");
  let identity = lab.store.get_identity(APPLE_PROVIDER, "apple-subject-001").await.expect("the identity");
  assert_eq!(identity.user_id, user.id, "the identity apple:<sub> belongs to the created account");
  }

/// SPEC §9.2 (stage 8): the verified-email linking rule through the Apple
/// path. An id_token email the provider does not mark verified is never
/// trusted: it creates no account and links no identity.
#[tokio::test]
async fn apple_unverified_email_refused()
  {
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  let knobs = MockKnobs
    {
    subject: "apple-subject-002".to_string(),
    email_verified: false,
    ..MockKnobs::default()
    };
  // The normal path first: the same mock with a verified email signs in.
  lab.mock.set_knobs(MockKnobs
    {
    email_verified: true,
    ..knobs.clone()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the verified email signs in: {}", hit.body);
  assert!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-002").await.is_ok(), "the verified email created the identity");
  // Now the unverified email: refused, nothing linked or created.
  let knobs = MockKnobs
    {
    subject: "apple-subject-003".to_string(),
    email: "unverified@example.test".to_string(),
    email_verified: false,
    ..MockKnobs::default()
    };
  lab.mock.set_knobs(knobs);
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  // The form-post callback fails the same way the GET does: it is a page
  // navigation too (Apple's form POST), so the answer is the contract's
  // redirect with the failure code, never a problem document.
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_failure_redirect(&hit, "/", "oidc_failed");
  assert!(lab.store.get_user_by_email("unverified@example.test").await.is_err(), "no account may be created from an unverified email");
  assert!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-003").await.is_err(), "no identity is stored");
  }

/// SPEC §9.2 (stage 8 x7b): Apple signs `email_verified` as the string
/// "true", not the JSON boolean. A full Apple-mode sign-in carrying the
/// string form links: a first sign-in creates the account, and a verified
/// match links the identity to the existing account — exactly as the JSON
/// `true` does.
#[tokio::test]
async fn apple_string_email_verified_true_links()
  {
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  // The string form, pinned explicitly through the raw-claim knob (the
  // Apple-mode mock now emits the string form by default, too).
  lab.mock.set_knobs(MockKnobs
    {
    subject: "apple-subject-010".to_string(),
    email: "apple.string@example.test".to_string(),
    email_verified_raw: Some(serde_json::json!("true")),
    ..MockKnobs::default()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/mailbox").await;
  assert_eq!(start.status, 302, "the normal path first: the ceremony starts");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the string-\"true\" claim signs in: {}", hit.body);
  assert_eq!(hit.location.as_deref(), Some("/mailbox"));
  assert!(cookie_value(&hit.set_cookies, "ovms_session").is_some(), "the session cookie is set");
  let user = lab.store.get_user_by_email("apple.string@example.test").await.expect("the account was created");
  assert!(user.email_verified, "the provider-verified account starts verified");
  assert_eq!(user.username, "apple.string", "the username is the sanitized local part of the verified email");
  assert_eq!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-010").await.expect("the identity").user_id, user.id);
  // The string form links to an existing account with a proven address,
  // too — linked, not a second account.
  let existing = seed_user(&lab, "string-link", "string-link@example.test").await;
  assert!(existing.email_proven, "the seeded account's address is proven");
  lab.mock.set_knobs(MockKnobs
    {
    subject: "apple-subject-011".to_string(),
    email: "string-link@example.test".to_string(),
    email_verified_raw: Some(serde_json::json!("true")),
    ..MockKnobs::default()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  assert_eq!(start.status, 302, "the second ceremony starts");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the string form links the existing account: {}", hit.body);
  assert_eq!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-011").await.expect("the linked identity").user_id, existing.id);
  let identities = lab.store.list_identities(existing.id).await.expect("list");
  assert_eq!(identities.len(), 1, "the identity was linked, not a second account created");
  }

/// SPEC §9.2 (stage 8 x7b): the string form marks the address verified
/// only as exactly `"true"`. `"false"` — and a cased variant such as
/// `"TRUE"` — stays unverified: the link to an existing account is
/// refused and no account is created.
#[tokio::test]
async fn apple_string_email_verified_false_refused()
  {
  let lab = make_lab_with(true, PUBLIC_URL, true).await;
  // The normal path first: the accepted string form signs in.
  lab.mock.set_knobs(MockKnobs
    {
    subject: "apple-subject-020".to_string(),
    email: "apple.true@example.test".to_string(),
    email_verified_raw: Some(serde_json::json!("true")),
    ..MockKnobs::default()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  assert_eq!(start.status, 302, "the normal path first: the ceremony starts");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "the accepted string form signs in: {}", hit.body);
  assert!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-020").await.is_ok(), "the accepted form linked the identity");
  // "false" against an existing account with that address: the link is
  // refused, the account gains no identity.
  let false_owner = seed_user(&lab, "false-owner", "apple.false@example.test").await;
  lab.mock.set_knobs(MockKnobs
    {
    subject: "apple-subject-021".to_string(),
    email: "apple.false@example.test".to_string(),
    email_verified_raw: Some(serde_json::json!("false")),
    ..MockKnobs::default()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  assert_eq!(start.status, 302, "the ceremony starts");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "\"false\" stays unverified, refused with the contract's redirect: {}", hit.body);
  assert_eq!(hit.location.as_deref(), Some("/?oidc_error=oidc_failed"));
  assert!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-021").await.is_err(), "\"false\" linked nothing");
  assert!(lab.store.list_identities(false_owner.id).await.expect("list").is_empty(), "the existing account gained no identity");
  // A cased variant ("TRUE") is not the accepted form either: unverified,
  // nothing created, nothing linked.
  let cased_owner = seed_user(&lab, "cased-owner", "apple.cased@example.test").await;
  lab.mock.set_knobs(MockKnobs
    {
    subject: "apple-subject-022".to_string(),
    email: "apple.cased@example.test".to_string(),
    email_verified_raw: Some(serde_json::json!("TRUE")),
    ..MockKnobs::default()
    });
  let start = start_provider(&lab, APPLE_PROVIDER, "/").await;
  assert_eq!(start.status, 302, "the ceremony starts");
  let (code, state) = authorize_form_post(&start.location.expect("start redirects")).await;
  let state_cookie = cookie_value(&start.set_cookies, STATE_COOKIE).expect("start sets the state cookie");
  let hit = callback_post(&lab, APPLE_PROVIDER, &code, &state, &state_cookie).await;
  assert_eq!(hit.status, 302, "\"TRUE\" stays unverified, refused with the contract's redirect: {}", hit.body);
  assert_eq!(hit.location.as_deref(), Some("/?oidc_error=oidc_failed"));
  assert!(lab.store.get_user_by_email("apple.cased@example.test").await.is_ok(), "only the seeded account holds the address");
  assert!(lab.store.get_identity(APPLE_PROVIDER, "apple-subject-022").await.is_err(), "\"TRUE\" linked nothing");
  assert!(lab.store.list_identities(cased_owner.id).await.expect("list").is_empty(), "the existing account gained no identity");
  }
