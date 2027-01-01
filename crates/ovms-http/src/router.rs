// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HTTP v2 routes generated from the operation table, plus response headers and body limits.

use std::net::
  {
  IpAddr,
  SocketAddr,
  };
use std::sync::Arc;
use std::time::Duration;

use axum::extract::
  {
  Request,
  State,
  };
use axum::middleware::
  {
  self,
  Next,
  };
use axum::response::
  {
  IntoResponse,
  Response,
  };
use axum::routing::any;
use axum::Router;
use http::
  {
  header,
  HeaderValue,
  Method,
  StatusCode,
  };
use ovms_auth::
  {
  clear_cookie,
  set_cookie,
  };
use ovms_core::
  {
  escape_peer_text,
  Cidr,
  };
use serde_json::Value;

use crate::call::prepare;
use crate::handle::
  {
  invoke,
  Ctx,
  };
use crate::ops::
  {
  match_route,
  paths,
  RouteHit,
  };
use crate::problem::
  {
  internal,
  method_not_allowed,
  not_found,
  payload_too_large,
  request_timeout,
  too_many,
  unavailable,
  unsupported_media_type,
  validation,
  Answer,
  Problem,
  SessionCookie,
  };
use crate::state::HttpServices;
use crate::v1::
  {
  handle as v1_handle,
  V1Gate,
  V1State,
  };
use crate::
  {
  STRICT_TRANSPORT_SECURITY,
  content_security_policy,
  };

/// WebSocket hello limits reported by `api.get`. Credit and `min_interval_ms`
/// are the SPEC defaults; the rest come from `[limits]`.
#[derive(Debug, Clone, Default)]
pub struct HelloLimits
  {
  pub concurrent_calls: u64,
  pub subscriptions: u64,
  pub inbound_message_bytes: u64,
  pub outbound_message_bytes: u64,
  pub outbound_queue_bytes: u64,
  pub credit_default: u64,
  pub credit_max: u64,
  pub min_interval_ms_default: u64,
  pub min_interval_ms_min: u64,
  pub ping_interval_s: u64,
  pub idle_timeout_s: u64,
  pub hello_timeout_s: u64,
  }

/// The MP and MQTT listen ports `api.get`'s `connect` object reports
/// (SPEC §15, contract `ApiInfo.connect`). A port is 0 when that listener is
/// off, as the contract's `ListenerPorts` says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListenPorts
  {
  pub mp: u16,
  pub mp_tls: u16,
  pub mqtt: u16,
  pub mqtt_tls: u16,
  }

/// Values the HTTP stack reads on each request so a reload is visible immediately.
#[derive(Debug, Clone, Default)]
pub struct HttpSnapshot
  {
  pub body_bytes: u64,
  pub body_seconds: u64,
  pub redirect_to_https: bool,
  pub public_url: String,
  pub public_name: String,
  pub https_port: Option<u16>,
  pub cors_origins: Vec<String>,
  pub trusted: Vec<Cidr>,
  pub registration: bool,
  pub password_reset: bool,
  pub email_verification: bool,
  pub email_verification_required: bool,
  /// SPEC §25 decision 22: `[mail]` is set up, so the server can send mail.
  pub mail: bool,
  /// SPEC §9.1: the CAPTCHA is on (`auth.captcha = altcha`).
  pub captcha: bool,
  /// SPEC §17, §26.1: the built feature names, empty in a default build.
  pub features: Vec<String>,
  /// SPEC §14: registration attempts per hour per source address.
  pub registration_per_hour: u64,
  /// SPEC §14: password reset attempts per hour per account.
  pub password_reset_per_hour: u64,
  /// SPEC §14: TOTP attempts per minute per account.
  pub totp_per_minute: u64,
  /// Review S4: ceremony starts (`auth.passkey.options`, `auth.oidc.start`)
  /// per minute per source address. SPEC §14 names no budget for these, so
  /// the value follows the per-address login limit's shape (10/min) and is
  /// pending owner.
  pub ceremony_per_minute: u64,
  pub democar_public: bool,
  /// `democar.owner`. Non-admins cannot take this username.
  pub demo_owner: String,
  pub hello: HelloLimits,
  pub ws_connections: u64,
  /// SPEC §14, decision E2: connections per account. `0` means no cap. The
  /// default is 0 so a hand-built snapshot that does not name it imposes no
  /// cap; the server sets the configured value.
  #[doc(hidden)]
  pub connections_per_account: u64,
  /// SPEC §14: MQTT connections, including `/mqtt` WebSockets.
  pub mqtt_connections: u64,
  /// SPEC §8.3: `http.v1_session_seconds`, fixed from the login that set it.
  pub v1_session_seconds: u64,
  /// SPEC §14: the Perl per-address values (`ApiHttp.pm:129-175`).
  pub v1_rate_burst: u64,
  pub v1_rate_per_minute: u64,
  pub v1_rate_max: u64,
  /// SPEC §8.5: targets accepted by one `push.deliver`.
  pub push_targets_per_delivery: u64,
  /// SPEC §14: push-hub deliveries per minute per key.
  pub push_deliveries_per_minute: u64,
  /// SPEC §14: `vehicle.notify.send` per minute per vehicle.
  pub notification_sends_per_minute_per_vehicle: u64,
  /// `limits.push_hub_body_bytes`. The hub body cap.
  pub push_hub_body_bytes: u64,
  /// SPEC §8.4: the grant limits of `[limits]`, read at use time so a reload
  /// applies without a restart. `grants_per_hour` of 0 means no limit.
  pub grants_per_hour: u64,
  pub grants_per_vehicle: u64,
  /// `limits.grant_max_days`: the furthest `expires_at` a grant may carry.
  pub grant_max_days: u64,
  /// SPEC §8.4, §30 D21 (stage 7 x4a): grant mails per grantee per UTC day.
  /// `0` means no limit. Read at use time so a reload applies.
  pub grant_mails_per_grantee_day: u64,
  /// SPEC §8.6: the newest stored module summaries kept per vehicle.
  pub module_summaries_per_vehicle: u64,
  /// Usernames allowed to call `push.deliver` (SPEC §8.5).
  pub push_allowed_users: Vec<String>,
  /// SPEC §15: the `v2.*` and `mqtt.*` listen ports, read from config so a
  /// reload is visible.
  pub connect: ListenPorts,
  /// SPEC §15, §25 decision 20: the location map. An empty `map_tile_url`
  /// turns the map off; both reload.
  pub map_tile_url: String,
  pub map_attribution: String,
  /// SPEC §33.14: the list of the vehicle pictures. Empty turns them off;
  /// reloads.
  pub catalogue_url: String,
  /// SPEC §12, §15: the path under which the web UI, its assets and its
  /// routes are served. Starts and ends with `/`; hot-reloadable.
  pub ui_path: String,
  /// SPEC §14 (owner 2026-12-19): modern keys and legacy v1 tokens of one
  /// user, together. `0` means no limit. Read per request, so a reload applies
  /// at once.
  pub api_keys_per_user: u64,
  /// SPEC §33.5: the most names one `vehicles.list` `metrics` parameter
  /// takes. Read per request, so a reload applies at once.
  pub list_metrics_max: u64,
  /// SPEC §33.5: the most names one `vehicle.metrics.list` `names` parameter
  /// takes. Read per request, so a reload applies at once.
  pub metric_names_max: u64,
  /// SPEC §33.1: Expo registrations over HTTP v2, per user per minute.
  /// `0` means no limit. Read per request, so a reload applies at once.
  pub push_registrations_per_minute_per_user: u64,
  /// SPEC §33.9: `[limits] appdata_bytes`, the size of the serialised
  /// `data` of one app settings document. At least 1. Read per request, so
  /// a reload applies at once.
  pub appdata_bytes: u64,
  /// SPEC §33.9: `[limits] appdata_keys`, the app settings documents of
  /// one user. At least 1. Read per request, so a reload applies at once.
  pub appdata_keys: u64,
  /// SPEC §33.6: whether the metric sampler is running — `sample_minutes`
  /// above 0, a non-empty `sample_metrics` and a history backend. It decides
  /// the `app.metric_history` flag of `api.get`. Read per request, so a
  /// reload applies at once.
  pub metric_history: bool,
  }

pub trait HttpSettings: Send + Sync
  {
  /// The live settings snapshot, reloaded on every read (SPEC §12).
  fn load(&self) -> HttpSnapshot;
  /// D32 (SPEC §14): the whole-handler timeout in seconds, `0` = off. The
  /// default is the SPEC default (`[limits] handler_timeout_seconds`); the
  /// server's live settings override it so a reload applies to new
  /// requests.
  fn handler_timeout_seconds(&self) -> u64
    {
    10
    }
  /// D32 (SPEC §14): outbound WebSocket bytes held for all connections
  /// together (`[limits] ws_outbound_total_bytes`). The server's live
  /// settings override it from the config.
  fn ws_outbound_total_bytes(&self) -> u64
    {
    536_870_912
    }
  /// SPEC §32 M11: the `[mcp]` section. The defaults are the SPEC defaults
  /// (`enabled = true`, `raw_console = false`, `command_wait_seconds = 5`);
  /// the server's live settings override it, so all three hot-reload.
  fn mcp(&self) -> McpSettings
    {
    McpSettings::default()
    }
  }

/// The `[mcp]` settings of one request (SPEC §32 M11). Read per request, so
/// a reload applies without a restart. Not a member of [`HttpSnapshot`]:
/// the MCP route is the only reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpSettings
  {
  /// With `false`, `POST /api/v2/mcp` answers `404` (SPEC §32 M1).
  pub enabled: bool,
  /// `run_console_command` is listed and callable only with `true` and a
  /// key with `command` (SPEC §32 M7).
  pub raw_console: bool,
  /// How long an action waits for its command before it answers with the
  /// state and id and points at `get_command` (SPEC §32 M7). Never past
  /// `handler_timeout_seconds` minus 2.
  pub command_wait_seconds: u64,
  }

impl Default for McpSettings
  {
  /// The SPEC defaults (SPEC §32 M11).
  fn default() -> Self
    {
    Self
      {
      enabled: true,
      raw_console: false,
      command_wait_seconds: 5,
      }
    }
  }

/// Result of moving a connection onto the client address named by `X-Forwarded-For`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rebind
  {
  Ok,
  RateLimited,
  Full,
  }

/// Moves a connection's per-address slot when `X-Forwarded-For` names another client.
pub trait ClientSlot: Send + Sync
  {
  /// Moves the connection's per-address slot to another client address,
  /// or refuses it (`RateLimited`, `Full`).
  fn rebind(&self, to: IpAddr) -> Rebind;
  }

/// Identity of the connection, inserted before the router runs.
#[derive(Clone)]
pub struct ConnParts
  {
  pub id: u64,
  pub proto: &'static str,
  pub peer: SocketAddr,
  pub local: SocketAddr,
  pub slot: Arc<dyn ClientSlot>,
  }

/// The client address after `X-Forwarded-For` from a trusted proxy. SPEC §14.
#[derive(Clone, Copy, Debug)]
pub struct ClientIp(pub IpAddr);

/// SPEC §9.2/§14 (SB-8): whether this request counts as HTTPS for the
/// cookie `Secure` flag and HSTS. True when the listener socket is TLS,
/// when `http.public_url` is an `https://` URL, or when a trusted proxy's
/// `X-Forwarded-Proto: https` says the browser side was HTTPS. The
/// `X-Forwarded-Proto` header counts only from a peer in `trusted_proxies`
/// — from any other peer it is attacker-controlled input.
pub fn secure_request(tls: bool, public_url: &str, peer: Option<IpAddr>, trusted: &[Cidr], headers: &http::HeaderMap) -> bool
  {
  if tls
    {
    return true;
    }
  if public_url.trim().to_ascii_lowercase().starts_with("https://")
    {
    return true;
    }
  let Some(peer) = peer
  else
    {
    return false;
    };
  if !trusted.iter().any(|cidr| cidr.contains(peer))
    {
    return false;
    }
  headers
    .get("x-forwarded-proto")
    .and_then(|value| value.to_str().ok())
    .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
  }

/// The request's HTTPS verdict, inserted by the `client_address` middleware
/// and read by the cookie paths and the WS upgrades.
#[derive(Clone, Copy, Debug)]
pub struct RequestSecure(pub bool);

/// The scheme the browser used, for an Origin check that compares against
/// the request's own origin (SPEC §9.2, device checkpoint of 2026-12-17).
/// The same rule as [`secure_request`], minus `public_url`: the TLS listener
/// is `https`, and so is a trusted proxy's `X-Forwarded-Proto: https`. A
/// `public_url` of `https://` does not change what *this* request arrived
/// as, and a forged `X-Forwarded-Proto` from an untrusted peer does not
/// either.
pub fn request_scheme(tls: bool, peer: Option<IpAddr>, trusted: &[Cidr], headers: &http::HeaderMap) -> &'static str
  {
  if tls
    {
    return "https";
    }
  let Some(peer) = peer
  else
    {
    return "http";
    };
  if trusted.iter().any(|cidr| cidr.contains(peer))
    && headers
      .get("x-forwarded-proto")
      .and_then(|value| value.to_str().ok())
      .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
    {
    return "https";
    }
  "http"
  }

#[derive(Clone)]
struct AppState
  {
  settings: Arc<dyn HttpSettings>,
  tls: bool,
  services: HttpServices,
  v1: V1State,
  }

/// The buffered request body, inserted by the `body_buffer` middleware.
#[derive(Clone)]
pub struct RawBody(pub Vec<u8>);

/// The HTTP stack: the axum router, the v1 state, and the settings.
#[derive(Clone)]
pub struct App
  {
  router: Router,
  state: AppState,
  }

/// Builds the app: the operation table's paths as catch-all routes, the
/// global layers, and the 10-second v1 session sweep shared by both
/// listeners (SPEC §8.3).
pub fn router(settings: Arc<dyn HttpSettings>, tls: bool, services: HttpServices) -> App
  {
  let v1_sessions = services.v1_sessions.clone();
  // SPEC §8.3: the 10 s sweep over the v1 sessions (`ApiHttpCore.pm:60`),
  // one per server, shared by both listeners through `v1_sessions`.
  let sweep_kernel = services.kernel.clone();
  let sweep_sessions = v1_sessions.clone();
  tokio::spawn(async move
    {
    loop
      {
      tokio::time::sleep(Duration::from_secs(10)).await;
      sweep_sessions.sweep_due(&sweep_kernel, ovms_store::unix_ms() / 1000);
      }
    });
  let state = AppState
    {
    settings,
    tls,
    services,
    v1: V1State
      {
      gate: V1Gate::new(),
      sessions: v1_sessions,
      },
    };
  let mut router = Router::new();
  for path in paths()
    {
    router = router.route(path, any(entry));
    }
  let router = layered(router.fallback(entry), &state)
    .with_state(state.clone())
    .layer(tower_http::catch_panic::CatchPanicLayer::custom(|_| problem_response(internal(), None)));
  App
    {
    router,
    state,
    }
  }

/// The global layers, outermost last: security headers, client address,
/// the https redirect and the body buffer. Every route the server serves
/// gets them, the discussion routes of `with_extra` included (review sec5
/// H1: a router merged after layering gets none of them).
fn layered<S>(router: Router<S>, state: &AppState) -> Router<S>
  where S: Clone + Send + Sync + 'static
  {
  router
    // Innermost: the D32 handler timeout wraps the handler future only, up
    // to the response head. The body read happens in `body_buffer`, outside
    // it, and a streamed response body flows after it returned.
    .layer(middleware::from_fn_with_state(state.clone(), handler_timeout))
    .layer(middleware::from_fn_with_state(state.clone(), body_buffer))
    .layer(middleware::from_fn_with_state(state.clone(), redirect))
    .layer(middleware::from_fn_with_state(state.clone(), client_address))
    .layer(middleware::from_fn_with_state(state.clone(), security_headers))
  }

/// D32 (SPEC §14, decision D32): the whole-handler timeout. A handler over
/// `[limits] handler_timeout_seconds` answers `503` problem+json. The
/// timeout covers the handler future up to the response head: a streamed
/// download body is not cut, and the two routes that read or live longer by
/// design — the `POST /files` upload and the `GET /api/v2/ws` upgrade — are
/// not covered at all. `0` turns the timeout off. Read per request, so a
/// reload applies to new requests.
async fn handler_timeout(State(state): State<AppState>, request: Request, next: Next) -> Response
  {
  let seconds = state.settings.handler_timeout_seconds();
  let path = request.uri().path().to_string();
  if seconds == 0
    || (path == "/files" && request.method() == Method::POST)
    || path == "/api/v2/ws"
    {
    return next.run(request).await;
    }
  match tokio::time::timeout(Duration::from_secs(seconds), next.run(request)).await
    {
    Ok(response) => response,
    Err(_) =>
      {
      tracing::warn!(target: "http", path = %path, "handler timeout");
      problem_response(unavailable("The handler did not answer in time."), None)
      }
    }
  }

impl App
  {
  /// The inner axum router, for embedding or test drivers.
  pub fn axum(&self) -> Router
    {
    self.router.clone()
    }

  /// The discussion routes of a `forum` or `support` build, merged in so
  /// they are served by the same listeners (SPEC section 26.1). A default
  /// build never calls this.
  pub fn with_extra(self, extra: Router) -> Self
    {
    let extra = layered(extra, &self.state)
      .layer(tower_http::catch_panic::CatchPanicLayer::custom(|_| problem_response(internal(), None)));
    Self
      {
      router: self.router.merge(extra),
      state: self.state,
      }
    }
  }

/// The hub body cap. `limits.push_hub_body_bytes` (review 3, S16).
///
/// D31 (SPEC §14, §30): before the session is checked, a support form or
/// reply body is read only up to `http_body_bytes` (64 KiB); the larger
/// discussion caps apply after sign-in. SCL-05 (closure review): the
/// session cookie is validated here, before the body is read (a warm
/// session is answered from the E1 cache), so a forged or expired cookie
/// keeps the 64 KiB cap. Every other route keeps the plain 64 KiB buffer.
async fn body_limit(path: &str, method: &Method, snap: &HttpSnapshot, headers: &http::HeaderMap, services: &HttpServices) -> u64
  {
  if path == "/api/v2/push/deliver"
    {
    snap.push_hub_body_bytes
    }
  else if path.starts_with("/api/v2/me/appdata/") && method == Method::PUT
    {
    // SPEC §33.9: the PUT route's cap is `appdata_bytes` plus 1 KiB for
    // the other members, in place of the generic 64 KiB cap of section 14.
    // The handler bounds the serialised data itself.
    snap.appdata_bytes.max(1).saturating_add(1024)
    }
  else if (path == "/support/new" || support_reply(path)) && valid_session(headers, services).await
    {
    // The no-JS ticket forms carry files (SPEC §26.8). The handler
    // re-checks against `attachment_max_bytes`; this only stops the
    // 64 KiB buffer refusing a real attachment after sign-in.
    form_body_cap(snap)
    }
  else
    {
    snap.body_bytes
    }
  }

/// Whether the request carries a valid `ovms_session` cookie. Does not
/// slide the session (`session_open`).
async fn valid_session(headers: &http::HeaderMap, services: &HttpServices) -> bool
  {
  let Some(cookie) = headers.get(header::COOKIE).and_then(|value| value.to_str().ok()).and_then(|cookies|
    cookies.split(';').find_map(|cookie| cookie.trim().strip_prefix("ovms_session=").filter(|value| !value.is_empty()).map(str::to_string)))
  else
    {
    return false;
    };
  services.auth.session_open(&cookie, ovms_store::unix_ms()).await.is_ok()
  }

/// `POST /support/t/{id}/reply`, and nothing else. The id is digits.
fn support_reply(path: &str) -> bool
  {
  let Some(rest) = path.strip_prefix("/support/t/")
  else
    {
    return false;
    };
  let Some((id, tail)) = rest.split_once('/')
  else
    {
    return false;
    };
  tail == "reply" && !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
  }

/// What one ticket form may carry: the default `attachment_max_bytes`
/// (10 MiB, SPEC §26.9) times the files one post may hold, plus 64 KiB for
/// the fields and the multipart framing (SPEC §26.8). No per-post file count
/// is configured, so the cap is five. The handler re-checks each file
/// against the configured `attachment_max_bytes`.
fn form_body_cap(_snap: &HttpSnapshot) -> u64
  {
  const FILES_PER_POST: u64 = 5;
  const ATTACHMENT_MAX_BYTES: u64 = 10 * 1024 * 1024;
  ATTACHMENT_MAX_BYTES.saturating_mul(FILES_PER_POST).saturating_add(64 * 1024)
  }

/// Buffers the request body under its cap: 413 for a declared length over
/// the limit (answered before reading), a timeout for a slow body, and the
/// raw octets in the extensions for the handler. `POST /files` passes
/// through unread (SPEC §26.8).
async fn body_buffer(State(state): State<AppState>, request: Request, next: Next) -> Response
  {
  let snap = state.settings.load();
  let path = request.uri().path().to_string();
  // `POST /files` (forum and support builds) reads its own body with the
  // attachment cap after checking Origin and sign-in (SPEC §26.8), so it is
  // passed through unread here, never buffered without a cap. In a build
  // without the route the fallback answers without reading the body.
  if path == "/files"
    {
    return next.run(request).await;
    }
  let limit = body_limit(&path, request.method(), &snap, request.headers(), &state.services).await;
  if let Some(length) = content_length(request.headers())
    && length > limit
    {
    // Answer 413 at once, without reading the body. A client that declared
    // more than the cap must not be able to hold the connection by sending
    // slowly; the status is sent and the connection closes.
    return problem_response(payload_too_large(), None);
    }
  let (mut parts, body) = request.into_parts();
  let capped = usize::try_from(limit).unwrap_or(usize::MAX);
  let read = tokio::time::timeout(Duration::from_secs(snap.body_seconds), axum::body::to_bytes(body, capped)).await;
  let bytes = match read
    {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(err)) =>
      {
      let text = err.to_string();
      if text.to_ascii_lowercase().contains("length") || text.to_ascii_lowercase().contains("limit")
        {
        return problem_response(payload_too_large(), None);
        }
      return problem_response(validation("", "The body could not be read."), None);
      }
    Err(_) =>
      {
      let mut response = problem_response(request_timeout(), None);
      response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
      return response;
      }
    };
  parts.extensions.insert(RawBody(bytes.to_vec()));
  next.run(Request::from_parts(parts, axum::body::Body::from(bytes))).await
  }

/// The first dispatch: HEAD rewritten to GET, the site and UI routes, the
/// two WebSocket upgrades, the legacy v1 API, then the v2 operation table.
async fn entry(State(state): State<AppState>, request: Request) -> Response
  {
  // SPEC §5 (owner 2026-12-19): every GET route also answers HEAD, with the
  // GET status and headers and an empty body. One rewrite covers the UI,
  // v1, v2, discuss, files and assets; the handler never sees HEAD.
  let head = request.method() == Method::HEAD;
  let request = if head
    {
    let (mut parts, body) = request.into_parts();
    parts.method = Method::GET;
    Request::from_parts(parts, body)
    }
  else
    {
    request
    };
  let mut response = entry_get(state, request).await;
  if head
    {
    *response.body_mut() = axum::body::Body::empty();
    }
  response
  }

/// The GET dispatch after the HEAD rewrite: the MCP endpoint, the OAuth
/// discovery probes, site routes, the UI fallback, the WebSocket upgrades,
/// v1, then the v2 REST path.
async fn entry_get(state: AppState, request: Request) -> Response
  {
  // SPEC §32 M1: the MCP endpoint answers before the generic REST path.
  // With `[mcp] enabled = false` it answers `404` for every method (M1);
  // otherwise any method but `POST` is `405` with `Allow: POST`.
  if request.uri().path() == "/api/v2/mcp"
    {
    return crate::mcp::serve(&state.settings, state.tls, state.services.clone(), request).await;
    }
  if request.method() == Method::GET
    {
    let path = request.uri().path();
    // SPEC §32 M10: MCP clients probe the OAuth and OpenID discovery
    // paths after a `401`; the web UI fallback would answer `200` with
    // HTML. They answer `404`, with or without a path suffix. Every other
    // `/.well-known/` path keeps today's answer.
    if let Some(rest) = path.strip_prefix("/.well-known/")
      && well_known_probe(rest)
      {
      return problem_response(not_found("No such resource."), None);
      }
    // SPEC §12, §15: the UI, its assets and its client routes live under
    // `ui_path`, read from the snapshot so a reload applies at once.
    let snap = state.settings.load();
    // SPEC §26.14: /sitemap.xml, /sitemap-{n}.xml and /robots.txt are
    // server routes in every build, decided before the UI fallback, which
    // would otherwise claim the path under a `ui_path` of `/`.
    if let Some(answer) = crate::site::serve(&snap, state.services.store.clone(), path).await
      {
      return answer;
      }
    if let Some(rest) = ui_route(&snap.ui_path, path)
      {
      // The landing pages of a `site` build (SPEC §26.14): the index page
      // with the landing head, under `ui_path` wherever it points (SPEC
      // §15). This is the one landing server of a `site` build, with or
      // without `forum` — the discussion SSR router no longer claims the
      // landing paths, so a sub-path UI serves them at `/app/aboutus` and
      // never at the absolute path. Without `site` the paths stay unknown
      // UI paths.
      #[cfg(feature = "site")]
      if let Some(answer) = crate::site::landing(&snap, rest)
        {
        return answer;
        }
      return crate::ui::serve(rest, &snap.ui_path);
      }
    }
  if request.method() == Method::GET && request.uri().path() == "/api/v2/ws"
    {
    return crate::ws::upgrade(state.settings.clone(), state.services.clone(), secure_of(&request, &state), request).await;
    }
  if request.method() == Method::GET && request.uri().path() == "/mqtt"
    {
    return crate::mqtt_ws::upgrade(state.settings.clone(), state.services.clone(), state.tls, request).await;
    }
  if is_v1(request.uri().path())
    {
    return v1_handle(&state.services, &state.v1, &state.settings.load(), secure_of(&request, &state), request).await;
    }
  entry_rest(state, request).await
  }

/// SPEC §9.2/§14 (SB-8): the request's HTTPS verdict. The
/// `client_address` middleware computes it once; without that middleware
/// (a bare test router) the listener socket and `public_url` decide.
fn secure_of(request: &Request, state: &AppState) -> bool
  {
  if let Some(secure) = request.extensions().get::<RequestSecure>()
    {
    return secure.0;
    }
  let snap = state.settings.load();
  let peer = request.extensions().get::<Arc<ConnParts>>().map(|parts| parts.peer.ip());
  secure_request(state.tls, &snap.public_url, peer, &snap.trusted, request.headers())
  }

/// The UI's file route under `ui_path` (`/app/vehicles` → `vehicles`,
/// `/app/` → the empty root), or `None` when the path is not under
/// `ui_path` and must not serve the UI. With the default `/` every GET
/// outside the server routes is the UI, as before; with a sub-path UI the
/// root (`/`) and everything above `ui_path` falls through to the server's
/// own routing. The server routes (`/api`, `/mqtt`, `/apiv2`) never serve
/// the UI, wherever `ui_path` points.
fn ui_route<'a>(ui_path: &str, path: &'a str) -> Option<&'a str>
  {
  if is_server_route(path)
    {
    return None;
    }
  if ui_path == "/"
    {
    return Some(path);
    }
  path.strip_prefix(ui_path)
  }

/// Whether the path under `/.well-known/` is one of the OAuth and OpenID
/// discovery paths MCP clients probe (SPEC §32 M10). The suffix form
/// (`/.well-known/oauth-protected-resource/…`) matches too.
fn well_known_probe(rest: &str) -> bool
  {
  ["oauth-protected-resource", "oauth-authorization-server", "openid-configuration"].iter().any(|name| rest == *name || rest.strip_prefix(name).is_some_and(|tail| tail.starts_with('/')))
  }

/// Whether the path is one of the server's own route trees: the API, the
/// MQTT WebSocket, or the v2 WebSocket. These never serve the UI.
fn is_server_route(path: &str) -> bool
  {
  path.starts_with("/api") || path == "/mqtt" || path.starts_with("/mqtt/") || path == "/apiv2" || path.starts_with("/apiv2/")
  }

/// `/api/<fn>` and `/api/v1/<fn>`, but not `/api/v2`. SPEC §8.3.
fn is_v1(path: &str) -> bool
  {
  if path == "/api"
    {
    return true;
    }
  let Some(rest) = path.strip_prefix("/api/")
  else
    {
    return false;
    };
  !rest.is_empty() && rest != "v2" && !rest.starts_with("v2/")
  }

/// The v2 REST path: route match, query and body parsing, credential
/// preparation, the `Ctx`, and the `invoke` call into the handlers,
/// answered as JSON (SPEC §9).
async fn entry_rest(state: AppState, request: Request) -> Response
  {
  let mut method = request.method().clone();
  let path = request.uri().path().to_string();
  let mut query = request.uri().query().unwrap_or("").to_string();
  let snap = state.settings.load();
  let mut raw = request.extensions().get::<RawBody>().map(|body| body.0.clone()).unwrap_or_default();
  // SPEC §9.2 (stage 8): Apple POSTs the authorization response to the
  // redirect URI (`response_mode=form_post` is its web default), so the
  // OIDC callback accepts POST as well as GET, with the same parameters.
  // The form body carries exactly what the GET query would, so a POST to
  // the callback is answered as the GET is: the form is folded into the
  // query and the request continues as a GET. (The contract describes the
  // GET; the POST is the same operation.)
  let callback = path.trim_end_matches('/').strip_prefix("/api/v2/auth/oidc/").and_then(|rest| rest.strip_suffix("/callback")).filter(|provider| !provider.is_empty() && !provider.contains('/')).is_some();
  if callback && method == Method::POST
    {
    let form_type = request.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(|value| value.split(';').next().unwrap_or(value).trim().to_ascii_lowercase());
    if !raw.is_empty() && form_type.as_deref() != Some("application/x-www-form-urlencoded")
      {
      return problem_response(unsupported_media_type("The OIDC callback accepts an application/x-www-form-urlencoded body."), None);
      }
    if !raw.is_empty()
      {
      let form = String::from_utf8_lossy(&raw).into_owned();
      query = if query.is_empty()
        {
        form
        }
      else
        {
        format!("{query}&{form}")
        };
      }
    raw = Vec::new();
    method = Method::GET;
    }
  let hit = match_route(&method, &path);
  let (op, mut params) = match hit
    {
    RouteHit::Found
      {
      op,
      params,
      } => (Some(op), params),
    RouteHit::MethodNotAllowed
      {
      allow,
      } => return problem_response(method_not_allowed(allow), None),
    RouteHit::Miss => return problem_response(not_found("No such resource."), None),
    };
  let Some(op) = op
  else
    {
    return problem_response(not_found("No such resource."), None);
    };
  if let Err(problem) = crate::call::merge_query(&mut params, &query)
    {
    return problem_response(problem, None);
    }
  let body = if matches!(method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE)
    {
    match crate::call::parse_body(&raw)
      {
      Ok(body) => body,
      Err(problem) => return problem_response(problem, None),
      }
    }
  else
    {
    Value::Object(serde_json::Map::new())
    };
  let prepared = match prepare(&state.services, crate::call::CallMeta
    {
    headers: request.headers(),
    extensions: request.extensions(),
    method: &method,
    body_empty: body.as_object().is_some_and(|map| map.is_empty()) && raw.iter().all(|byte| byte.is_ascii_whitespace()),
    tls: state.tls,
    }, op, &snap).await
    {
    Ok(prepared) => prepared,
    Err(problem) => return problem_response(problem, None),
    };
  let user = prepared.caller.as_ref().and_then(|caller| caller.principal.username()).unwrap_or("-");
  let shown = escape_peer_text(&format!("{method} {path}"));
  tracing::debug!(target: "http", user, "{shown}");
  // SPEC §9.2/§14 (SB-8): the cookie `Secure` rule, not the listener socket.
  let secure = secure_of(&request, &state);
  let problem_cookie: crate::handle::ProblemCookie = std::sync::Arc::new(std::sync::Mutex::new(None));
  let ctx = Ctx
    {
    services: &state.services,
    snap: &snap,
    ip: &prepared.ip,
    secure,
    cookie: prepared.cookie.as_deref(),
    oidc_state: prepared.oidc_state.as_deref(),
    problem_cookie: &problem_cookie,
    // Sign-in stores it with the session, cut at 256 octets (SPEC §14).
    user_agent: request.headers().get(header::USER_AGENT).and_then(|value| value.to_str().ok()),
    // The request's host, without the port. `api.get`'s `connect` uses it
    // when `http.public_url` is unset (SPEC §15).
    host: host_without_port(request.headers().get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("")),
    unpaged: false,
    ws_peers: None,
    };
  let result = invoke(&ctx, prepared.caller.as_ref(), op.id, &params, &body).await;
  let refresh = if prepared.refresh_cookie
    {
    prepared.cookie.clone()
    }
  else
    {
    None
    };
  let mut response = respond(result, secure, &problem_cookie);
  if let Some(cookie) = refresh.as_deref()
    && !response.headers().contains_key(header::SET_COOKIE)
    && let Ok(value) = HeaderValue::from_str(&set_cookie(cookie, secure))
    {
    response.headers_mut().insert(header::SET_COOKIE, value);
    }
  response
  }

/// An `invoke` result as a JSON response: status, `Location`, one
/// `Set-Cookie` header per cookie, or a problem document.
fn respond(result: Result<Answer, Problem>, secure: bool, cookie: &crate::handle::ProblemCookie) -> Response
  {
  match result
    {
    Ok(answer) =>
      {
      let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::OK);
      // 204 sends no body; so do the 3xx redirects (the contract's 302
      // responses carry Location, Set-Cookie, and Cache-Control only).
      let mut response = if answer.status == 204 || (300..400).contains(&answer.status)
        {
        status.into_response()
        }
      else
        {
        (
          status,
          [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))],
          serde_json::to_vec(&answer.body).unwrap_or_default(),
        )
          .into_response()
        };
      if let Some(location) = &answer.location
        && let Ok(value) = HeaderValue::from_str(location)
        {
        response.headers_mut().insert(header::LOCATION, value);
        }
      if let Some(cookie) = &answer.cookie
        {
        let text = match cookie
          {
          SessionCookie::Set(value) => value.clone(),
          SessionCookie::Clear => clear_cookie(secure),
          };
        // One `Set-Cookie` header per cookie. A comma joins cookies only
        // inside the value the handler hands over; each becomes its own
        // header, because a cookie attribute may itself contain a comma.
        for part in text.split(", ")
          {
          if let Ok(value) = HeaderValue::from_str(part)
            {
            response.headers_mut().append(header::SET_COOKIE, value);
            }
          }
        }
      response
      }
    Err(problem) => problem_response(problem, Some(cookie)),
    }
  }

/// A `Problem` as a `problem+json` response, with its `WWW-Authenticate`,
/// `Retry-After` and `Allow` headers, and the cookie a handler staged for
/// an error answer (SPEC §13).
pub(crate) fn problem_response(problem: Problem, cookie: Option<&crate::handle::ProblemCookie>) -> Response
  {
  let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
  let mut response = (
    status,
    [(header::CONTENT_TYPE, HeaderValue::from_static("application/problem+json"))],
    serde_json::to_vec(&problem.json()).unwrap_or_default(),
  )
    .into_response();
  if let Some(value) = problem.authenticate.as_deref().and_then(|text| HeaderValue::from_str(text).ok())
    {
    response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
  if let Some(cookie) = cookie.and_then(|slot| slot.lock().ok()).and_then(|mut slot| slot.take()).and_then(|text| HeaderValue::from_str(&text).ok())
    {
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
  if let Some(seconds) = problem.retry_after
    && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
    response.headers_mut().insert(header::RETRY_AFTER, value);
    }
  if let Some(allow) = problem.allow.as_deref()
    && let Ok(value) = HeaderValue::from_str(allow)
    {
    response.headers_mut().insert(header::ALLOW, value);
    }
  response
  }

/// The outermost layer: CSP and the other security headers, the CORS
/// verdict (and the OPTIONS preflight), and `no-store` on `/api/` (SPEC
/// §9.2, §14).
async fn security_headers(State(state): State<AppState>, request: Request, next: Next) -> Response
  {
  let path = request.uri().path().to_string();
  let origin = request.headers().get(header::ORIGIN).cloned();
  let snap = state.settings.load();
  // SPEC §9.2/§14 (SB-8): HSTS rides TLS responses and `https://` public
  // URLs — the same rule as the cookie `Secure` flag. The verdict is
  // computed here from the outer request; the inner middleware's
  // extension is not visible yet.
  let parts = request.extensions().get::<Arc<ConnParts>>();
  let secure = secure_request(state.tls, &snap.public_url, parts.map(|parts| parts.peer.ip()), &snap.trusted, request.headers());
  if request.method() == http::Method::OPTIONS
    && let Some(response) = preflight(&snap, origin.as_ref())
    {
    return response;
    }
  let mut response = next.run(request).await;
  let headers = response.headers_mut();
  // SPEC §14, §25 decision 20: the CSP carries the map's tile origin, read
  // from the snapshot so a reload applies to new responses.
  // A handler that set its own, stricter policy keeps it (`/files/{id}/{name}`
  // sends `sandbox`; the unsubscribe page sends `no-referrer`).
  if !headers.contains_key(header::CONTENT_SECURITY_POLICY)
    && let Ok(value) = HeaderValue::from_str(&content_security_policy(&snap.map_tile_url, &snap.catalogue_url))
    {
    headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
  insert(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
  // SPEC §14 and §15 name the CSP exactly and say nothing about framing.
  // `X-Frame-Options: DENY` adds the protection without changing that
  // policy. A handler that already refuses framing keeps its answer:
  // `/files` sends `Content-Security-Policy: sandbox`, which implies
  // `frame-ancestors 'none'`.
  if !framing_refused(headers)
    {
    insert(headers, header::X_FRAME_OPTIONS, "DENY");
    }
  if !headers.contains_key(header::REFERRER_POLICY)
    {
    insert(headers, header::REFERRER_POLICY, "same-origin");
    }
  if secure
    {
    insert(headers, header::STRICT_TRANSPORT_SECURITY, STRICT_TRANSPORT_SECURITY);
    }
  if path.starts_with("/api/")
    {
    insert(headers, header::CACHE_CONTROL, "no-store");
    }
  apply_cors(headers, &snap, origin.as_ref());
  response
  }

/// Redirects plain-HTTP requests to HTTPS when `[http] redirect_to_https`
/// is on (SPEC §9.2); the target is `public_url` when set, else the host
/// and the HTTPS port.
async fn redirect(State(state): State<AppState>, request: Request, next: Next) -> Response
  {
  let snap = state.settings.load();
  if !state.tls && snap.redirect_to_https
    {
    let host = request
      .headers()
      .get(header::HOST)
      .and_then(|value| value.to_str().ok())
      .unwrap_or("localhost");
    let path = request.uri().path();
    let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    if let Some(target) = redirect_target(&snap, host, path, &query)
      {
      return
        (
          StatusCode::PERMANENT_REDIRECT,
          [(header::LOCATION, target)],
        )
          .into_response();
      }
    }
  next.run(request).await
  }

/// Computes the request's HTTPS verdict once, resolves the client address
/// through `X-Forwarded-For` (rebinding the per-address slot), and inserts
/// both as extensions for the handlers (SPEC §9.2, §14).
async fn client_address(State(state): State<AppState>, mut request: Request, next: Next) -> Response
  {
  let snap = state.settings.load();
  let parts = request.extensions().get::<Arc<ConnParts>>().cloned();
  let peer = parts.as_ref().map(|parts| parts.peer.ip());
  // SPEC §9.2/§14 (SB-8): the HTTPS verdict is computed once, from the
  // listener socket, `public_url`, and a trusted proxy's
  // `X-Forwarded-Proto`.
  let secure = secure_request(state.tls, &snap.public_url, peer, &snap.trusted, request.headers());
  request.extensions_mut().insert(RequestSecure(secure));
  let Some(parts) = parts
  else
    {
    return next.run(request).await;
    };
  let header = request.headers().get("x-forwarded-for").and_then(|value| value.to_str().ok());
  let chosen = forwarded_client(parts.peer.ip(), header, &snap.trusted);
  request.extensions_mut().insert(ClientIp(chosen));
  if chosen != parts.peer.ip()
    {
    match parts.slot.rebind(chosen)
      {
      Rebind::Ok =>
        {
        }
      Rebind::RateLimited => return problem_response(too_many("rate_limited", "Per-address rate limit.", 1), None),
      Rebind::Full => return problem_response(unavailable("Per-address connection limit."), None),
      }
    let peer = escape_peer_text(&format!("{chosen}:0"));
    let text = format!("#{}@{peer}/{}", parts.id, parts.proto);
    tracing::Span::current().record("conn", text.as_str());
    }
  next.run(request).await
  }

/// The client behind `X-Forwarded-For`: the outermost untrusted hop, from
/// a trusted proxy only. Without a trusted peer or a usable header, the
/// direct peer (SPEC §14).
fn forwarded_client(peer: IpAddr, header: Option<&str>, trusted: &[Cidr]) -> IpAddr
  {
  if !trusted.iter().any(|cidr| cidr.contains(peer))
    {
    return peer;
    }
  let Some(header) = header
  else
    {
    return peer;
    };
  let hops: Vec<IpAddr> = header.split(',').filter_map(|part| part.trim().parse().ok()).collect();
  if hops.is_empty()
    {
    return peer;
    }
  for ip in hops.iter().rev()
    {
    if !trusted.iter().any(|cidr| cidr.contains(*ip))
      {
      return *ip;
      }
    }
  hops[0]
  }

/// The redirect target: `public_url` plus the request path, else the
/// request host and the configured HTTPS port.
fn redirect_target(snap: &HttpSnapshot, host: &str, path: &str, query: &str) -> Option<String>
  {
  if let Some(origin) = origin_of(&snap.public_url)
    {
    return Some(format!("{origin}{path}{query}"));
    }
  let port = snap.https_port?;
  let host_only = host_without_port(host);
  if port == 443
    {
    Some(format!("https://{host_only}{path}{query}"))
    }
  else
    {
    Some(format!("https://{host_only}:{port}{path}{query}"))
    }
  }

/// `public_url` without its trailing slash, or `None` when unset.
fn origin_of(public_url: &str) -> Option<String>
  {
  let public_url = public_url.trim().trim_end_matches('/');
  if public_url.is_empty()
    {
    return None;
    }
  Some(public_url.to_string())
  }

/// The host of a `Host` header, without the port but with IPv6 brackets.
pub(crate) fn host_without_port(host: &str) -> &str
  {
  if let Some(end) = host.find(']')
    {
    return &host[..=end];
    }
  host.split(':').next().unwrap_or(host)
  }

/// The declared `Content-Length`, if any.
fn content_length(headers: &http::HeaderMap) -> Option<u64>
  {
  headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
  }

/// Inserts one static header value.
fn insert(headers: &mut http::HeaderMap, name: header::HeaderName, value: &'static str)
  {
  headers.insert(name, HeaderValue::from_static(value));
  }

/// Whether the response already refuses framing. `X-Frame-Options` says so
/// outright. `Content-Security-Policy: sandbox` implies `frame-ancestors
/// 'none'` (CSP2). The global policy itself names `frame-ancestors 'none'`
/// (SPEC §30 F2) and still sends `X-Frame-Options: DENY`, so the layer adds
/// the header unless the handler already set one or sent `sandbox`.
fn framing_refused(headers: &http::HeaderMap) -> bool
  {
  if headers.contains_key(header::X_FRAME_OPTIONS)
    {
    return true;
    }
  let Some(policy) = headers.get(header::CONTENT_SECURITY_POLICY).and_then(|value| value.to_str().ok())
  else
    {
    return false;
    };
  policy.split(';').any(|directive|
    {
    let directive = directive.trim();
    directive == "sandbox" || directive.starts_with("sandbox ")
    })
  }

/// The CORS verdict for an `Origin`: `*` for the wildcard-only list, or an
/// echo with credentials for a listed origin (SPEC §9.2). No header, and
/// no echo, otherwise.
fn apply_cors(headers: &mut http::HeaderMap, snap: &HttpSnapshot, origin: Option<&HeaderValue>)
  {
  let Some(origin) = origin.and_then(|value| value.to_str().ok())
  else
    {
    return;
    };
  if snap.cors_origins.iter().any(|allowed| allowed == "*") && snap.cors_origins.len() == 1
    {
    insert(headers, header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    return;
    }
  if snap.cors_origins.iter().any(|allowed| allowed == origin)
    && let Ok(value) = HeaderValue::from_str(origin)
    {
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    insert(headers, header::VARY, "origin");
    insert(headers, header::ACCESS_CONTROL_ALLOW_CREDENTIALS, "true");
    insert(headers, header::ACCESS_CONTROL_EXPOSE_HEADERS, "location, retry-after, www-authenticate");
    }
  }

/// The `204` answer to a CORS preflight, with the allowed methods,
/// headers and a 10-minute max-age — only when origins are configured.
fn preflight(snap: &HttpSnapshot, origin: Option<&HeaderValue>) -> Option<Response>
  {
  if snap.cors_origins.is_empty()
    {
    return None;
    }
  let mut response = StatusCode::NO_CONTENT.into_response();
  apply_cors(response.headers_mut(), snap, origin);
  insert(response.headers_mut(), header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, PUT, PATCH, DELETE, OPTIONS");
  insert(response.headers_mut(), header::ACCESS_CONTROL_ALLOW_HEADERS, "authorization, content-type");
  insert(response.headers_mut(), header::ACCESS_CONTROL_MAX_AGE, "600");
  Some(response)
  }

#[cfg(test)]
mod tests
  {
  use std::net::IpAddr;

  use axum::routing::get;
  use axum::Router;
  use http::header;
  use ovms_core::Cidr;
  use tower::ServiceExt;

  use super::
    {
    forwarded_client,
    internal,
    problem_response,
    request_timeout,
    };

  /// The panicking handler fixture.
  async fn boom() -> &'static str
    {
    panic!("boom")
    }

  #[tokio::test]
  async fn handler_panic_returns_a_problem()
    {
    let app = Router::new()
      .route("/boom", get(boom))
      .layer(tower_http::catch_panic::CatchPanicLayer::custom(|_| problem_response(internal(), None)));
    let response = app.oneshot(axum::http::Request::builder().uri("/boom").body(axum::body::Body::empty()).unwrap()).await.expect("response");
    assert_eq!(response.status(), 500);
    let bytes = axum::body::to_bytes(response.into_body(), 2048).await.expect("body");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"code\":\"internal\""), "{text}");
    }

  #[test]
  fn login_address_is_the_forwarded_client()
    {
    let proxy: IpAddr = "10.0.0.1".parse().expect("proxy");
    let client: IpAddr = "203.0.113.9".parse().expect("client");
    let trusted = vec!["10.0.0.0/8".parse::<Cidr>().expect("cidr")];
    assert_eq!(forwarded_client(proxy, Some("203.0.113.9"), &trusted), client);
    assert_eq!(forwarded_client(client, Some("198.51.100.1"), &trusted), client);
    }

  #[tokio::test]
  async fn request_timeout_is_problem_json()
    {
    let response = problem_response(request_timeout(), None);
    assert_eq!(response.status(), 408);
    assert_eq!(response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()), Some("application/problem+json"));
    let bytes = axum::body::to_bytes(response.into_body(), 2048).await.expect("body");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"code\":\"request_timeout\""), "{text}");
    }
  }
