// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! JSON-RPC 2.0 over `GET /api/v2/ws`. SPEC §8.4 and `ws-v2.asyncapi.yaml`.

use std::collections::
  {
  BTreeMap,
  HashMap,
  HashSet,
  VecDeque,
  };
use std::sync::
  {
  atomic::
    {
    AtomicBool,
    AtomicU64,
    AtomicUsize,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use axum::extract::ws::
  {
  CloseFrame,
  Message,
  WebSocket,
  WebSocketUpgrade,
  };
use axum::extract::FromRequestParts;
use axum::response::Response;
use axum::body::Bytes;
use futures_util::
  {
  SinkExt,
  StreamExt,
  };
use http::
  {
  header,
  HeaderMap,
  HeaderValue,
  };
use ovms_auth::
  {
  origin_matches,
  set_cookie,
  Caller,
  COOKIE,
  };
use ovms_core::
  {
  escape_peer_text,
  truncate_peer_text,
  CatalogEvent,
  Event,
  Interface,
  PeerRole,
  Recv,
  };
use ovms_store::unix_ms;
use serde_json::
  {
  json,
  Map,
  Value,
  };
use tokio::sync::
  {
  mpsc,
  Notify,
  };
use tokio::task::JoinHandle;
use tokio::time::
  {
  Instant,
  MissedTickBehavior,
  };
use tracing::Instrument;

use crate::feed::
  {
  admit,
  apply_metrics,
  changes_of,
  commit,
  rows_of,
  Admit,
  MetricFilter,
  Pend,
  };
use crate::handle::
  {
  invoke,
  Ctx,
  };
use crate::router::ClientIp;
use crate::ops::operation;
use crate::problem::
  {
  forbidden,
  internal,
  payload_too_large,
  too_many,
  unauthorized,
  unavailable,
  validation,
  Problem,
  };
use crate::router::
  {
  problem_response,
  ConnParts,
  HttpSettings,
  HttpSnapshot,
  };
use crate::state::HttpServices;

const SUBPROTOCOL: &str = "ovms.jsonrpc.v1";
const AUTH_EVERY: Duration = Duration::from_secs(30);
const QUEUE_OVER: Duration = Duration::from_secs(30);
/// SPEC §14 has no WebSocket call rate. 2000/s stops a single socket from
/// spending a core on JSON-RPC while still filling a stalled outbound queue
/// fast enough for the 30 s close.
const WS_CALLS_PER_SEC: u32 = 2000;

/// D32 (SPEC §14, decision D32): the outbound bytes queued for all
/// WebSocket connections together. The cap itself is
/// `[limits] ws_outbound_total_bytes`, read live per enqueue (hot
/// reloads); this counter is the sum. A connection whose enqueue would go
/// over the cap is closed with the per-connection cap's close code (4429).
static WS_OUTBOUND_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// One rate-limited WARN for the global cap: at most one line per minute,
/// with the enqueues refused since the last line. `ovms-http` sits below
/// the server's `warn_limited`, so it keeps its own.
static WS_OUTBOUND_WARN: Mutex<Option<(std::time::Instant, u64)>> = Mutex::new(None);

/// SPEC §8.4, decision D22: `[limits] ws_access_recheck_seconds`, published by
/// the server on start and on each reload. The WS session reads it live, so a
/// reload applies to the next sweep. `0` turns the sweep off. The default is
/// the SPEC value, so a server that never publishes it still sweeps.
static WS_ACCESS_RECHECK_SECONDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(30);

/// Publish the recheck interval. Called by the server; a test sets it to a
/// short value so the sweep can be observed.
pub fn set_access_recheck_seconds(seconds: u64)
  {
  WS_ACCESS_RECHECK_SECONDS.store(seconds, std::sync::atomic::Ordering::Relaxed);
  }

/// The access-recheck interval, clamped to at least one second.
fn access_recheck_seconds() -> u64
  {
  WS_ACCESS_RECHECK_SECONDS.load(std::sync::atomic::Ordering::Relaxed)
  }

/// The process-wide outbound byte counter shared by all sockets.
fn ws_outbound_total() -> &'static AtomicUsize
  {
  &WS_OUTBOUND_TOTAL
  }

/// The rate-limited WARN of the global cap (one per minute, with the count).
fn warn_outbound_total()
  {
  let mut held = WS_OUTBOUND_WARN.lock().expect("ws outbound warn");
  let now = std::time::Instant::now();
  match held.as_mut()
    {
    Some((at, count)) if now.duration_since(*at) < Duration::from_secs(60) =>
      {
      *count += 1;
      }
    Some((at, count)) =>
      {
      tracing::warn!(target: "ws", "ws outbound total cap; closing the connection over it count={}", *count + 1);
      *at = now;
      *count = 0;
      }
    None =>
      {
      tracing::warn!(target: "ws", "ws outbound total cap; closing the connection over it count=1");
      *held = Some((now, 0));
      }
    }
  }

/// The `GET /api/v2/ws` upgrade (SPEC §9.2): version and subprotocol
/// checks, the Origin check, the connection and per-account limits, then
/// the axum upgrade into a [`Session`].
pub(crate) async fn upgrade(settings: Arc<dyn HttpSettings>, services: HttpServices, secure: bool, mut request: axum::extract::Request) -> Response
  {
  let snap = settings.load();
  let headers = request.headers().clone();
  if version_header(&headers) != Some("13")
    {
    let mut problem = validation("", "Sec-WebSocket-Version must be 13.");
    problem.status = 426;
    problem.code = "upgrade_required";
    problem.title = "Upgrade Required";
    return problem_response(problem, None);
    }
  if !offers_protocol(&headers)
    {
    return problem_response(validation("", "The subprotocol ovms.jsonrpc.v1 is required."), None);
    }
  let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost");
  // `api.get`'s `connect.host` is the request's host without the port
  // (SPEC §15); the Origin check above wants the header as sent.
  let bare_host = crate::router::host_without_port(host).to_string();
  let scheme = if secure { "https" } else { "http" };
  if let Some(origin) = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok())
    && !origin_matches(origin, &snap.public_url, scheme, host)
    {
    return problem_response(forbidden("forbidden", "The Origin header does not match this server."), None);
    }
  // SPEC §25 decision 20: the query parameter `client` labels the peer.
  // `web` is the web UI's socket; every other value is reserved and
  // ignored, leaving an `app` peer.
  let client_kind = request.uri().query().and_then(|query|
    query.split('&').find_map(|pair|
      pair.split_once('=').filter(|(name, _)| *name == "client").map(|(_, value)| value))
    ).filter(|value| *value == "web")
    .map(|_| ovms_core::PeerKind::Web)
    .unwrap_or(ovms_core::PeerKind::App);
  let agent = truncate_peer_text(headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or(""), 256);
  let cred = match credential(&services, &headers).await
    {
    Ok(cred) => cred,
    Err(problem) => return problem_response(problem, None),
    };
  let refresh = match &cred
    {
    Cred::Cookie(cookie, _) => services.auth.resume_session(cookie, unix_ms()).await.ok().map(|(_, refresh)| (cookie.clone(), refresh)),
    _ => None,
    };
  let hold = Hold::enter(&services.ws, snap.ws_connections);
  if !hold.held
    {
    return problem_response(unavailable("The WebSocket connection limit was reached."), None);
    }
  // SPEC §14, E2: the per-account cap, at the seat insert. Over it the new
  // socket is refused the way a full server is; the existing ones stay.
  let account_cap = snap.connections_per_account;
  if account_cap > 0 && cred.caller().and_then(|caller| caller.principal.username()).is_some_and(|name| services.ws_board.user_count(name) >= usize::try_from(account_cap).unwrap_or(usize::MAX))
    {
    return problem_response(unavailable("The account connection limit was reached."), None);
    }
  let preauth = request.extensions_mut().remove::<crate::serve::PreauthGate>();
  let peer = request.extensions().get::<Arc<ConnParts>>().map(|parts| parts.peer.to_string()).unwrap_or_else(|| "127.0.0.1:0".to_string());
  let ip = request.extensions().get::<ClientIp>().map(|ip| ip.0.to_string()).or_else(|| request.extensions().get::<Arc<ConnParts>>().map(|parts| parts.peer.ip().to_string())).unwrap_or_else(|| "127.0.0.1".to_string());
  let (mut parts, body) = request.into_parts();
  let upgraded = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await
    {
    Ok(upgraded) => upgraded,
    Err(_rejection) => return problem_response(validation("", "The WebSocket upgrade headers are not valid."), None),
    };
  let inbound = usize::try_from(snap.hello.inbound_message_bytes).unwrap_or(usize::MAX).max(1);
  let cred_for_socket = cred.clone_cred();
  let hold = Arc::new(hold);
  let kept = hold.clone();
  // The upgrade task is spawned without the connection span; carry it so the
  // session's WARN lines still name `#<id>@<peer>/<proto>` (SPEC §13).
  let span = tracing::Span::current();
  let mut response = upgraded
    .protocols([SUBPROTOCOL])
    .max_message_size(inbound)
    .max_frame_size(inbound)
    .on_upgrade(move |socket| async move
      {
      let _hold = kept;
      let mut session = Session::new(settings, services, secure, ip, peer, bare_host, cred_for_socket, preauth, client_kind, agent);
      session.run(socket).await;
      }
      .instrument(span));
  if let Some((cookie, true)) = refresh.as_ref()
    && let Ok(value) = HeaderValue::from_str(&set_cookie(cookie, secure))
    {
    response.headers_mut().insert(header::SET_COOKIE, value);
    }
  let _ = body;
  response
  }

/// The `Sec-WebSocket-Version` the client asked for.
fn version_header(headers: &HeaderMap) -> Option<&str>
  {
  headers.get(header::SEC_WEBSOCKET_VERSION).and_then(|value| value.to_str().ok())
  }

/// Whether any offered subprotocol is the v2 one.
fn offers_protocol(headers: &HeaderMap) -> bool
  {
  headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter().filter_map(|value| value.to_str().ok()).flat_map(|value| value.split(',')).any(|item| item.trim() == SUBPROTOCOL)
  }

/// Resolves the socket's credential: a Bearer token, or the session cookie
/// (`Cred::None` when neither is presented).
async fn credential(services: &HttpServices, headers: &HeaderMap) -> Result<Cred, Problem>
  {
  if let Some(header) = headers.get(header::AUTHORIZATION)
    {
    let Ok(text) = header.to_str()
    else
      {
      crate::problem::note_auth_failed(true);
      return Err(unauthorized("invalid_token", "The Authorization header is not valid.", true));
      };
    let Some((scheme, token)) = text.split_once(' ')
    else
      {
      crate::problem::note_auth_failed(true);
      return Err(unauthorized("invalid_token", "The Authorization scheme is not Bearer.", true));
      };
    if !scheme.eq_ignore_ascii_case("bearer")
      {
      crate::problem::note_auth_failed(true);
      return Err(unauthorized("invalid_token", "The Authorization scheme is not Bearer.", true));
      }
    if token.is_empty() || token.as_bytes().iter().any(u8::is_ascii_whitespace)
      {
      crate::problem::note_auth_failed(true);
      return Err(unauthorized("invalid_token", "The bearer token is not valid.", true));
      }
    return match open_token(services, token).await
      {
      Ok(caller) => Ok(Cred::Token(token.to_string(), caller)),
      Err(err) => Err(auth_problem(err)),
      };
    }
  if let Some(cookie) = cookie_of(headers)
    {
    return match services.auth.session_open(&cookie, unix_ms()).await
      {
      Ok(caller) => Ok(Cred::Cookie(cookie, caller)),
      Err(err) => Err(auth_problem(err)),
      };
    }
  Ok(Cred::None)
  }

/// The session cookie's value, when sent.
fn cookie_of(headers: &HeaderMap) -> Option<String>
  {
  let header = headers.get(header::COOKIE)?.to_str().ok()?;
  for part in header.split(';')
    {
    let part = part.trim();
    if let Some(value) = part.strip_prefix(COOKIE).and_then(|rest| rest.strip_prefix('='))
      && !value.is_empty()
      {
      return Some(value.to_string());
      }
    }
  None
  }

/// Verifies a Bearer token: an API key (`ovk_`) or a JWT.
async fn open_token(services: &HttpServices, token: &str) -> Result<Caller, ovms_auth::AuthError>
  {
  if token.starts_with("ovk_")
    {
    services.auth.authenticate_api_key(token).await
    }
  else
    {
    services.auth.verify_jwt(token).await
    }
  }

/// The board key of a caller's sign-in session: a cookie socket keeps the
/// `session:<hash hex>` credential id, a JWT socket names its refresh family
/// in `sid`. `None` for an API key or a token with no family (SPEC §9.2).
fn session_key(caller: &Caller) -> Option<String>
  {
  if caller.credential_id.starts_with("session:")
    {
    return Some(caller.credential_id.clone());
    }
  caller.sid.as_ref().map(|sid| format!("family:{sid}"))
  }

/// Maps an auth failure to its problem, noting the WARN for a refused
/// credential (SPEC §13).
fn auth_problem(err: ovms_auth::AuthError) -> Problem
  {
  match err
    {
    ovms_auth::AuthError::Disabled => forbidden("account_disabled", "The account is disabled."),
    ovms_auth::AuthError::Unavailable => unavailable("The server is too busy."),
    // The upgrade carried a credential and it was refused (SPEC §13).
    ovms_auth::AuthError::InvalidCredentials =>
      {
      crate::problem::note_auth_failed(true);
      unauthorized("invalid_token", "The credential is not valid.", true)
      }
    _ => unauthorized("invalid_token", "The credential is not valid.", true),
    }
  }

enum Cred
  {
  None,
  Cookie(String, Caller),
  Token(String, Caller),
  }

impl Cred
  {
  /// The resolved caller, if any.
  fn caller(&self) -> Option<&Caller>
    {
    match self
      {
      Self::None => None,
      Self::Cookie(_, caller) | Self::Token(_, caller) => Some(caller),
      }
    }

  /// A deep copy of the credential.
  fn clone_cred(&self) -> Self
    {
    match self
      {
      Self::None => Self::None,
      Self::Cookie(cookie, caller) => Self::Cookie(cookie.clone(), caller.clone()),
      Self::Token(token, caller) => Self::Token(token.clone(), caller.clone()),
      }
    }

  /// Whether a credential was presented (and is valid so far).
  fn authenticated(&self) -> bool
    {
    !matches!(self, Self::None)
    }
  }

struct Hold
  {
  count: Arc<AtomicUsize>,
  held: bool,
  }

impl Hold
  {
  /// Takes one slot of the limit; `held` is false when it was full.
  fn enter(count: &Arc<AtomicUsize>, limit: u64) -> Self
    {
    let prev = count.fetch_add(1, Ordering::Relaxed);
    if prev as u64 >= limit
      {
      count.fetch_sub(1, Ordering::Relaxed);
      Self
        {
        count: Arc::clone(count),
        held: false,
        }
      }
    else
      {
      Self
        {
        count: Arc::clone(count),
        held: true,
        }
      }
    }
  }

impl Drop for Hold
  {
  /// Gives the slot back when the upgrade did not hold it.
  fn drop(&mut self)
    {
    if self.held
      {
      self.count.fetch_sub(1, Ordering::Relaxed);
      }
    }
  }

struct Permit(Arc<AtomicUsize>);

impl Drop for Permit
  {
  /// Returns the per-account connection slot (SPEC §14, decision E2).
  fn drop(&mut self)
    {
    self.0.fetch_sub(1, Ordering::Relaxed);
    }
  }

enum Out
  {
  Text(String),
  Ping,
  Close(u16, &'static str),
  }

enum Wake
  {
  Hub(String, Event),
  Lag(String),
  Dirty(String),
  /// SPEC §8.4, decision D22: a catalog change that can end a subscription
  /// (a grant revoked, the admin flag removed). The sweep runs at once.
  Recheck,
  }

struct Done
  {
  body: String,
  }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind
  {
  Document(&'static str),
  List(&'static str),
  Append(&'static str),
  }

/// The snapshot field a subscription kind watches.
fn field_of(kind: Kind) -> &'static str
  {
  match kind
    {
    Kind::Document(key) | Kind::List(key) | Kind::Append(key) => key,
    }
  }

/// The subscription kind of a subscribable operation: a document, a list,
/// or an append-only log.
fn kind_of(method: &str) -> Option<Kind>
  {
  match method
    {
    "me.get" => Some(Kind::Document("me")),
    "server.get" => Some(Kind::Document("server")),
    "vehicle.get" => Some(Kind::Document("vehicle")),
    "vehicle.command.get" => Some(Kind::Document("command")),
    "vehicles.list" => Some(Kind::List("id")),
    "vehicle.metrics.list" => Some(Kind::List("name")),
    "vehicle.apps.list" => Some(Kind::List("id")),
    "vehicle.notifications.list" => Some(Kind::Append("id")),
    // SPEC §8.4: the access log is an append view; a coalesced row update
    // re-sends the row with the same id as a `replace`.
    "vehicle.access.list" => Some(Kind::Append("id")),
    _ => None,
    }
  }

/// Which subscriptions make the socket an app peer of their vehicle (SPEC
/// §7.2): the live metric stream of the vehicle page and a pending command.
/// A list (`vehicles.list`) or a single row (`vehicle.get`, the demo card)
/// does not, so a module sees an app only while someone has its page open
/// (owner, 2026-12-19).
fn attaches_peer(method: &str) -> bool
  {
  matches!(method, "vehicle.metrics.list" | "vehicle.command.get")
  }

struct Sub
  {
  method: String,
  params: Value,
  kind: Kind,
  credit: u64,
  interval: Duration,
  version: u64,
  acked: u64,
  last_sent: Instant,
  snapshot: Value,
  pending: Option<Value>,
  sent: BTreeMap<String, Value>,
  row_pending: BTreeMap<String, Pend>,
  stamp: u64,
  lagged: Arc<AtomicBool>,
  dirty: bool,
  /// Hub wakes seen. `refresh_one` compares the count it started with
  /// against the count at the tail: a wake that arrived during the
  /// dispatch await must not be cleared with the finished one, or the
  /// refresh that follows it is lost until the next event.
  wakes: u64,
  monitor: bool,
  tasks: Vec<JoinHandle<()>>,
  vehicle: Option<String>,
  /// SPEC §8.4, D22: the subscription names a vehicle, so the access sweep
  /// re-checks it.
  vehicle_scoped: bool,
  }

struct Session
  {
  services: HttpServices,
  settings: Arc<dyn HttpSettings>,
  secure: bool,
  ip: String,
  peer: String,
  host: String,
  cred: Cred,
  hello: bool,
  inflight: Arc<AtomicUsize>,
  ids: HashSet<String>,
  subs: HashMap<String, Sub>,
  next_sub: u64,
  peers: HashMap<String, (String, u64, u32)>,
  tx: mpsc::Sender<Out>,
  close_tx: mpsc::Sender<(u16, &'static str)>,
  queued_bytes: Arc<AtomicUsize>,
  /// D32: the global outbound cap closed this connection. The loop top
  /// checks it and sends the 4429 close at once.
  total_closed: bool,
  over_since: Option<Instant>,
  parked: VecDeque<Out>,
  reading: bool,
  rate_left: u32,
  rate_at: Instant,
  fatal: Option<(u16, &'static str)>,
  last_in: Instant,
  opened: Instant,
  /// SPEC §8.4, D22: when the access sweep last ran.
  last_recheck: Instant,
  preauth: Option<crate::serve::PreauthGate>,
  access: mpsc::Sender<crate::board::Lost>,
  board_id: Arc<AtomicU64>,
  /// SPEC §25 decision 20: this socket's peer kind (`web` for `?client=web`)
  /// and its `User-Agent`, cut at 256 characters.
  peer_kind: ovms_core::PeerKind,
  agent: String,
  }

impl Session
  {
  /// Builds the session state for one upgraded socket: channels, limits
  /// read live from the snapshot, and the socket's peer identity.
  #[allow(clippy::too_many_arguments)]
  fn new(settings: Arc<dyn HttpSettings>, services: HttpServices, secure: bool, ip: String, peer: String, host: String, cred: Cred, preauth: Option<crate::serve::PreauthGate>, peer_kind: ovms_core::PeerKind, agent: String) -> Self
    {
    let (tx, _rx) = mpsc::channel(1);
    let (access, _access_rx) = mpsc::channel(8);
    Self
      {
      services,
      settings,
      secure,
      ip,
      peer,
      host,
      cred,
      hello: false,
      inflight: Arc::new(AtomicUsize::new(0)),
      ids: HashSet::new(),
      subs: HashMap::new(),
      next_sub: 1,
      peers: HashMap::new(),
      tx,
      close_tx: mpsc::channel(1).0,
      queued_bytes: Arc::new(AtomicUsize::new(0)),
      total_closed: false,
      over_since: None,
      parked: VecDeque::new(),
      reading: true,
      rate_left: WS_CALLS_PER_SEC,
      rate_at: Instant::now(),
      fatal: None,
      last_in: Instant::now(),
      opened: Instant::now(),
      last_recheck: Instant::now(),
      preauth,
      access,
      board_id: Arc::new(AtomicU64::new(0)),
      peer_kind,
      agent,
      }
    }

  /// The client name and version this socket reports (SPEC §7.2, decisions
  /// 19 and 20): `OVMS web UI` and the server version for a `web` peer, the
  /// `User-Agent` product for an app socket that sent one.
  fn client_identity(&self) -> (String, String)
    {
    if self.peer_kind == ovms_core::PeerKind::Web
      {
      return ("OVMS web UI".to_string(), self.services.version.clone());
      }
    let (name, version) = ovms_core::user_agent_client(&self.agent);
    (name, version)
    }

  /// This socket's app peers by vehicle id, handed to `vehicle.apps.list`
  /// so the caller's own row carries `current` (SPEC §25 decision 20).
  fn peer_map(&self) -> Option<std::sync::Arc<std::collections::HashMap<String, u64>>>
    {
    if self.peers.is_empty()
      {
      return None;
      }
    Some(std::sync::Arc::new(self.peers.iter().map(|(vehicle, (_, id, _))| (vehicle.clone(), *id)).collect()))
    }

  /// The socket's main loop: hello handshake, inbound frames, outbound
  /// queue, pings and the access recheck, until a close is due (SPEC §9.2).
  async fn run(&mut self, socket: WebSocket)
    {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Out>(64);
    let (close_tx, mut close_rx) = mpsc::channel::<(u16, &'static str)>(1);
    self.tx = tx.clone();
    let queued_bytes = Arc::clone(&self.queued_bytes);
    let outbound_total = ws_outbound_total();
    let drained = Arc::new(Notify::new());
    let drained_writer = Arc::clone(&drained);
    let mut writer = tokio::spawn(async move
      {
      loop
        {
        let item = tokio::select!
          {
          biased;
          closing = close_rx.recv() =>
            {
            if let Some((code, reason)) = closing
              {
              let _ = sink.send(Message::Close(Some(CloseFrame
                {
                code,
                reason: reason.into(),
                }))).await;
              }
            break;
            }
          incoming = rx.recv() =>
            {
            let Some(item) = incoming
            else
              {
              break;
              };
            item
            }
          };
        let (message, bytes) = match item
          {
          Out::Text(text) =>
            {
            let bytes = text.len();
            (Message::Text(text.into()), bytes)
            }
          Out::Ping => (Message::Ping(Bytes::new()), 0),
          Out::Close(code, reason) =>
            {
            let _ = sink.send(Message::Close(Some(CloseFrame
              {
              code,
              reason: reason.into(),
              }))).await;
            break;
            }
          };
        let send = sink.send(message);
        tokio::pin!(send);
        let sent = tokio::select!
          {
          biased;
          closing = close_rx.recv() =>
            {
              {
              let _release = send;
              }
            if let Some((code, reason)) = closing
              {
              let _ = tokio::time::timeout(Duration::from_secs(15), sink.send(Message::Close(Some(CloseFrame
                {
                code,
                reason: reason.into(),
                })))).await;
              }
            break;
            }
          result = &mut send => result,
          };
        if sent.is_err()
          {
          break;
          }
        if bytes > 0
          {
          let previous = queued_bytes.fetch_sub(bytes, Ordering::Relaxed);
          // D32: the global outbound total releases what the writer sent.
          outbound_total.fetch_sub(bytes, Ordering::Relaxed);
          if previous == bytes
            {
            drained_writer.notify_one();
            }
          }
        }
      // The bytes still sitting in the channel — a close frame, a send
      // error or a dropped sender ended the loop — come off both counters
      // here, so the global outbound total never counts a dead socket.
      while let Ok(item) = rx.try_recv()
        {
        if let Out::Text(text) = item
          {
          let bytes = text.len();
          queued_bytes.fetch_sub(bytes, Ordering::Relaxed);
          outbound_total.fetch_sub(bytes, Ordering::Relaxed);
          }
        }
      });
    self.close_tx = close_tx;
    let (access_tx, mut access_rx) = mpsc::channel::<crate::board::Lost>(8);
    self.access = access_tx;
    let board_id = Arc::clone(&self.board_id);
    let board = self.services.ws_board.clone();
    let _board = BoardHold
      {
      board,
      id: board_id,
      };
    let (wake_tx, mut wake_rx) = mpsc::channel::<Wake>(64);
    // SPEC §8.4, decision D22: a grant change or a lost admin flag re-runs
    // the access sweep at once, so a subscription ends without waiting for
    // the interval.
    let access_wake = wake_tx.clone();
    let mut catalog = self.services.kernel.registry().subscribe_catalog();
    let caller_name = self.cred.caller().and_then(|caller| caller.principal.username().map(str::to_string)).unwrap_or_default();
    tokio::spawn(async move
      {
      loop
        {
        let mine = match catalog.recv().await
          {
          Ok(CatalogEvent::Grant(_)) => true,
          Ok(CatalogEvent::AdminLost(name)) => name.eq_ignore_ascii_case(&caller_name),
          Ok(_) => false,
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
          Err(_) => break,
          };
        if mine && access_wake.send(Wake::Recheck).await.is_err()
          {
          break;
          }
        }
      });
    let mut ping = tokio::time::interval(self.ping_every());
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping.tick().await;
    let mut auth = tokio::time::interval(AUTH_EVERY);
    auth.set_missed_tick_behavior(MissedTickBehavior::Delay);
    auth.tick().await;
    let (call_tx, mut call_rx) = mpsc::channel::<Done>(32);
    loop
      {
      // D32: the global outbound cap is gone over — close at once with the
      // per-connection cap's code.
      if self.total_closed
        {
        self.close(4429, "queue").await;
        break;
        }
      if self.over_due()
        {
        self.close(4429, "queue").await;
        break;
        }
      if self.queued_now() == 0
        {
        self.reading = true;
        if self.parked.is_empty()
          {
          self.over_since = None;
          }
        }
      if let Some((code, reason)) = self.pending_close()
        {
        self.close(code, reason).await;
        break;
        }
      self.drain_parked();
      let flush_at = self.flush_at();
      let queue_at = self.over_since.map(|at| at + QUEUE_OVER);
      tokio::select!
        {
        biased;
        incoming = stream.next(), if self.reading =>
          {
          match incoming
            {
            None => break,
            Some(Err(err)) =>
              {
              let (code, reason) = close_for(&err.to_string());
              self.close(code, reason).await;
              break;
              }
            Some(Ok(Message::Close(_))) => break,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) =>
              {
              self.last_in = Instant::now();
              }
            Some(Ok(Message::Binary(_))) =>
              {
              self.close(1003, "binary").await;
              break;
              }
        Some(Ok(Message::Text(text))) =>
          {
          self.last_in = Instant::now();
          self.on_text(&text, &call_tx, &wake_tx).await;
          if let Some((code, reason)) = self.pending_close()
            {
            self.close(code, reason).await;
            break;
            }
          if self.over_due()
            {
            self.close(4429, "queue").await;
            break;
            }
          }
            }
          }
        Some(done) = call_rx.recv() =>
          {
          if done.body.is_empty()
            {
            self.close(1009, "too_big").await;
            break;
            }
          self.enqueue(done.body);
          }
        Some(lost) = access_rx.recv() =>
          {
          self.on_lost(lost);
          if let Some((code, reason)) = self.pending_close()
            {
            self.close(code, reason).await;
            break;
            }
          }
        Some(wake) = wake_rx.recv() =>
          {
          match wake
            {
            Wake::Hub(id, event) => self.on_hub(&id, event),
            Wake::Lag(id) =>
              {
              if let Some(sub) = self.subs.get_mut(&id)
                {
                sub.lagged.store(true, Ordering::Relaxed);
                }
              }
            Wake::Dirty(id) =>
              {
              if let Some(sub) = self.subs.get_mut(&id)
                {
                sub.dirty = true;
                }
              }
            // SPEC §8.4, D22: a grant change or a lost admin flag. The sweep
            // runs now, not at the next interval.
            Wake::Recheck =>
              {
              self.last_recheck = Instant::now() - self.access_recheck();
              self.recheck_access().await;
              }
            }
          }
        _ = ping.tick() =>
          {
          self.push(Out::Ping, 0);
          }
        _ = tokio::time::sleep_until(flush_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))), if flush_at.is_some() =>
          {
          self.flush_subs(&wake_tx).await;
          }
        _ = tokio::time::sleep_until(queue_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))), if queue_at.is_some() =>
          {
          }
        _ = drained.notified(), if self.fatal.is_some() =>
          {
          }
        _ = auth.tick(), if self.hello =>
          {
          if self.credential_dead().await
            {
            self.close(4401, "auth").await;
            break;
            }
          // SPEC §8.4, D22: the access sweep rides the same tick. A
          // subscription whose caller lost access ends with `unavailable`.
          self.recheck_access().await;
          }
        _ = tokio::time::sleep_until(self.opened + self.hello_wait()), if !self.hello =>
          {
          self.close(4408, "no_hello").await;
          break;
          }
        _ = tokio::time::sleep_until(self.last_in + self.idle_wait()), if self.hello =>
          {
          self.close(1001, "idle").await;
          break;
          }
        }
      }
    // SPEC §25 decision 20: the socket is over — close frame or dropped TCP.
    // The app peer leaves the vehicle's app list now, before the writer is
    // drained, so the module's app count drops at once.
    self.drop_peers();
    let tx = std::mem::replace(&mut self.tx, mpsc::channel(1).0);
    drop(tx);
    tokio::select!
      {
      _ = &mut writer => {}
      _ = tokio::time::sleep(Duration::from_secs(10)) =>
        {
        writer.abort();
        let _ = writer.await;
        }
      }
    // D32: whatever this connection still holds of the global outbound
    // total — the parked frames the writer never took — goes back before
    // the session ends, so the sum never counts a dead socket.
    self.release_total();
    for sub in self.subs.values()
      {
      for task in &sub.tasks
        {
        task.abort();
        }
      }
    self.subs.clear();
    }

  /// The live settings snapshot, reloaded on every read (SPEC §12).
  fn snap(&self) -> HttpSnapshot
    {
    self.settings.load()
    }

  /// How often access is rechecked against the registry.
  fn access_recheck(&self) -> Duration
    {
    Duration::from_secs(access_recheck_seconds().max(1))
    }

  /// The ping interval (`hello.ping_interval_s`).
  fn ping_every(&self) -> Duration
    {
    Duration::from_secs(self.snap().hello.ping_interval_s.max(1))
    }

  /// The hello handshake deadline.
  fn hello_wait(&self) -> Duration
    {
    Duration::from_secs(self.snap().hello.hello_timeout_s.max(1))
    }

  /// The idle-socket deadline.
  fn idle_wait(&self) -> Duration
    {
    Duration::from_secs(self.snap().hello.idle_timeout_s.max(1))
    }

  /// The outbound queue's byte cap.
  fn queue_cap(&self) -> usize
    {
    usize::try_from(self.snap().hello.outbound_queue_bytes).unwrap_or(usize::MAX)
    }

  /// One outbound message's byte cap.
  fn message_cap(&self) -> usize
    {
    usize::try_from(self.snap().hello.outbound_message_bytes).unwrap_or(usize::MAX).max(1)
    }

  /// Whether the queue has stayed over its cap long enough to close.
  fn over_due(&self) -> bool
    {
    self.over_since.is_some_and(|at| at.elapsed() >= QUEUE_OVER)
    }

  /// The fatal close to send once the queue has drained.
  fn pending_close(&mut self) -> Option<(u16, &'static str)>
    {
    if self.fatal.is_some() && self.queued_now() == 0
      {
      self.fatal.take()
      }
    else
      {
      None
      }
    }

  /// The bytes currently queued outbound.
  fn queued_now(&self) -> usize
    {
    self.queued_bytes.load(Ordering::Relaxed)
    }

  /// Marks the queue over its cap and stops reading until it drains.
  fn mark_over(&mut self)
    {
    if self.over_since.is_none()
      {
      self.over_since = Some(Instant::now());
      }
    self.reading = false;
    }

  /// Accounts one queued frame against the per-socket and process-wide
  /// outbound budgets.
  fn note_queued(&mut self, bytes: usize)
    {
    let now = self.queued_bytes.fetch_add(bytes, Ordering::Relaxed).saturating_add(bytes);
    if now >= self.queue_cap()
      {
      self.mark_over();
      }
    self.note_total(bytes);
    }

  /// D32 (SPEC §14): the global outbound cap. The bytes join the sum of all
  /// connections' queued outbound bytes; an enqueue that would go over
  /// `[limits] ws_outbound_total_bytes` closes this connection with the
  /// per-connection cap's close code (4429) and logs one rate-limited WARN.
  /// The cap is read live, so a reload applies at once.
  fn note_total(&mut self, bytes: usize)
    {
    if bytes == 0
      {
      return;
      }
    let total = ws_outbound_total().fetch_add(bytes, Ordering::Relaxed).saturating_add(bytes);
    let cap = usize::try_from(self.settings.ws_outbound_total_bytes()).unwrap_or(usize::MAX);
    if total > cap
      {
      self.total_closed = true;
      self.reading = false;
      warn_outbound_total();
      }
    }

  /// What this connection still holds of the global outbound total: the
  /// bytes parked (the channel's share was released by the writer). The
  /// caller runs it once the writer is done, and releases it.
  fn release_total(&mut self)
    {
    let left = self.queued_bytes.swap(0, Ordering::Relaxed);
    if left > 0
      {
      ws_outbound_total().fetch_sub(left, Ordering::Relaxed);
      }
    }

  /// Queues one outbound item if it fits the caps; `false` when it cannot.
  fn push(&mut self, item: Out, bytes: usize) -> bool
    {
    if bytes > 0 && matches!(admit(self.queued_now(), bytes, self.queue_cap()), Admit::Stop)
      {
      self.mark_over();
      return false;
      }
    match self.tx.try_send(item)
      {
      Ok(()) =>
        {
        if bytes > 0
          {
          self.note_queued(bytes);
          }
        true
        }
      Err(mpsc::error::TrySendError::Full(item)) =>
        {
        self.parked.push_back(item);
        if bytes > 0
          {
          self.note_queued(bytes);
          }
        true
        }
      Err(mpsc::error::TrySendError::Closed(_)) => false,
      }
    }

  /// Retries the frames parked while the queue was over its cap.
  fn drain_parked(&mut self)
    {
    while let Some(item) = self.parked.pop_front()
      {
      match self.tx.try_send(item)
        {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(item)) =>
          {
          self.parked.push_front(item);
          break;
          }
        Err(mpsc::error::TrySendError::Closed(_)) => break,
        }
      }
    }

  /// Queues one text frame, refusing one over the message cap.
  fn enqueue(&mut self, text: String) -> bool
    {
    if text.len() > self.message_cap()
      {
      return false;
      }
    let bytes = text.len();
    self.push(Out::Text(text), bytes)
    }

  /// SPEC §25 decision 20: the peer goes when the socket does — on a close
  /// frame or a dropped TCP connection the app list is updated at once, not
  /// after the writer drains. Idempotent; `run` and `Drop` both call it.
  /// Removes the vehicle hubs the socket joined.
  fn drop_peers(&mut self)
    {
    for (vehicle, (owner, id, _)) in self.peers.drain()
      {
      self.services.kernel.hubs().remove_peer(&owner, &vehicle, id);
      }
    }

  /// Asks the writer task to close the socket with a code and reason.
  async fn close(&mut self, code: u16, reason: &'static str)
    {
    let _ = self.close_tx.try_send((code, reason));
    }

  /// Handles one inbound text frame: a call, a subscribe, an ack, or a
  /// cancel, under the per-socket call rate limit.
  async fn on_text(&mut self, text: &str, call_tx: &mpsc::Sender<Done>, wake_tx: &mpsc::Sender<Wake>)
    {
    let (id, method, params, notification) = match parse_inbound(text)
      {
      Parsed::Call { id, method, params, notification } => (id, method, params, notification),
      Parsed::Silent => return,
      Parsed::Error { id, code, message, data } =>
        {
        self.reply_error(id.as_ref(), code, message, data);
        return;
        }
      };
    if let Some(value) = &id
      {
      let key = id_key(value);
      if !self.ids.insert(key)
        {
        self.reply_error(Some(value), -32600, "Invalid request", None);
        return;
        }
      }
    if !self.hello && method != "session.hello"
      {
      self.finish_id(&id);
      if !notification
        {
        self.reply_app(&id, unauthorized("unauthenticated", "session.hello is required first.", false));
        }
      return;
      }
    if method != "session.hello" && method != "session.ping" && !self.allow_call()
      {
      self.finish_id(&id);
      if !notification
        {
        self.reply_app(&id, too_many("rate_limited", "Too many calls on this socket.", 1));
        }
      return;
      }
    match method.as_str()
      {
      "session.hello" => self.hello(&id, &params).await,
      "session.reauth" => self.reauth(&id, &params).await,
      "session.ping" =>
        {
        if id.is_some()
          {
          self.finish_id(&id);
          self.reply_result(&id, json!({}));
          }
        }
      "subscription.create" => self.subscribe(&id, &params, wake_tx).await,
      "subscription.ack" => self.ack(&id, &params).await,
      "subscription.cancel" => self.cancel(&id, &params),
      "vehicle.commands.create" =>
        {
        if let Some(id) = id
          {
          self.command_create(id, params, wake_tx).await;
          }
        }
      _ => self.call(id, method, params, call_tx).await,
      }
    }

  /// Hook for post-response work on an id; currently nothing.
  fn finish_id(&mut self, _id: &Option<Value>)
    {
    }

  /// The `session.hello` handshake: credential binding and the hello
  /// limits reply (SPEC §9.2).
  async fn hello(&mut self, id: &Option<Value>, params: &Value)
    {
    if self.hello
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32600, "Invalid request", None);
      return;
      }
    let Some(map) = params.as_object()
    else
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", None);
      return;
      };
    if map.keys().any(|key| key != "api_version" && key != "client" && key != "token")
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "unexpected member"})));
      return;
      }
    if map.get("api_version").and_then(Value::as_i64) != Some(1)
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "api_version must be 1"})));
      return;
      }
    if let Some(client) = map.get("client")
      {
      let Some(client) = client.as_str()
      else
        {
        self.finish_id(id);
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "client must be a string"})));
        return;
        };
      if client.chars().count() > 128
        {
        self.finish_id(id);
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "client is too long"})));
        return;
        }
      tracing::debug!(target: "http", client = %escape_peer_text(client), "ws hello");
      }
    if map.contains_key("token") && self.cred.authenticated()
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "the socket is already authenticated"})));
      return;
      }
    if let Some(token) = map.get("token")
      {
      let Some(token) = token.as_str().filter(|token| !token.is_empty())
      else
        {
        self.finish_id(id);
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "token must be a string"})));
        return;
        };
      match open_token(&self.services, token).await
        {
        Ok(caller) => self.cred = Cred::Token(token.to_string(), caller),
        Err(_) =>
          {
          self.finish_id(id);
          crate::problem::note_auth_failed(true);
          self.reply_app(id, unauthorized("invalid_token", "The credential is not valid.", true));
          self.fatal = Some((4401, "auth"));
          return;
          }
        }
      }
    if !self.cred.authenticated()
      {
      self.finish_id(id);
      self.reply_app(id, unauthorized("unauthenticated", "Sign in is required.", false));
      self.fatal = Some((4401, "auth"));
      return;
      }
    self.hello = true;
    if let Some(name) = self.cred.caller().and_then(|caller| caller.principal.username().map(str::to_string))
      {
      let key = self.cred.caller().and_then(session_key);
      let id = self.services.ws_board.join(name.clone(), key, self.access.clone());
      // R2-3: the login read the registry before the socket joined; the seat
      // went in only now. If the user is gone already, `close_user` in the
      // removal cascade has run and will never visit this seat (SPEC §9.1
      // step 4), so cancel it and close with 4401.
      if !self.services.kernel.registry().session_alive(&name, "")
        {
        self.services.ws_board.leave(id);
        tracing::info!(target: "http", "seat cancelled: the account went away during login");
        self.fatal = Some((4401, "auth"));
        return;
        }
      self.board_id.store(id, Ordering::Relaxed);
      }
    if let Some(gate) = self.preauth.as_ref()
      {
      gate.release();
      }
    let snap = self.snap();
    let hello = &snap.hello;
    self.finish_id(id);
    self.reply_result(id, json!(
      {
      "api_version": 1,
      "server": {"name": "ovms-server-x", "version": self.services.version},
      "boot": self.services.boot,
      "limits":
        {
        "concurrent_calls": hello.concurrent_calls,
        "subscriptions": hello.subscriptions,
        "inbound_message_bytes": hello.inbound_message_bytes,
        "outbound_message_bytes": hello.outbound_message_bytes,
        "outbound_queue_bytes": hello.outbound_queue_bytes,
        "credit_default": hello.credit_default,
        "credit_max": hello.credit_max,
        "min_interval_ms_default": hello.min_interval_ms_default,
        "min_interval_ms_min": hello.min_interval_ms_min,
        "ping_interval_s": hello.ping_interval_s,
        "idle_timeout_s": hello.idle_timeout_s,
        "hello_timeout_s": hello.hello_timeout_s,
        },
      }));
    }

  /// The `auth.reauth` method over the socket: a fresh token rebinds the
  /// credential, or the socket closes with 4401.
  async fn reauth(&mut self, id: &Option<Value>, params: &Value)
    {
    let Some(token) = params.get("token").and_then(Value::as_str).filter(|token| !token.is_empty())
    else
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "token is required"})));
      return;
      };
    if params.as_object().is_some_and(|map| map.len() != 1)
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "unexpected member"})));
      return;
      }
    if !self.jwt_socket()
      {
      self.finish_id(id);
      self.reply_app(id, validation("", "session.reauth is only for a JWT socket."));
      return;
      }
    if token.starts_with("ovk_")
      {
      self.finish_id(id);
      self.reply_app(id, validation("", "token must be a JWT."));
      return;
      }
    match self.services.auth.verify_jwt(token).await
      {
      Ok(caller) =>
        {
        if let Some(current) = self.cred.caller().and_then(|caller| caller.principal.username())
          && caller.principal.username() != Some(current)
          {
          self.finish_id(id);
          self.reply_app(id, unauthorized("invalid_token", "The credential is not valid.", true));
          crate::problem::note_auth_failed(true);
          self.fatal = Some((4401, "auth"));
          return;
          }
        self.cred = Cred::Token(token.to_string(), caller);
        self.finish_id(id);
        self.reply_result(id, json!({}));
        }
      Err(_) =>
        {
        self.finish_id(id);
        self.reply_app(id, unauthorized("invalid_token", "The credential is not valid.", true));
        crate::problem::note_auth_failed(true);
        self.fatal = Some((4401, "auth"));
        }
      }
    }

  /// Whether the socket holds a JWT (not an API key): its expiry is
  /// checked on the access recheck.
  fn jwt_socket(&self) -> bool
    {
    matches!(&self.cred, Cred::Token(token, _) if !token.starts_with("ovk_"))
    }

  /// The board key of the socket's sign-in session, compared against a
  /// `Lost::Session` note (SPEC §9.2).
  fn session_key(&self) -> Option<String>
    {
    self.cred.caller().and_then(session_key)
    }

  /// SPEC §8.4, decision D22: re-run the access check for each vehicle-scoped
  /// subscription. A subscription whose caller no longer has access ends with
  /// `subscription.end` reason `unavailable`, and sends nothing after it. The
  /// interval is `[limits] ws_access_recheck_seconds`; `0` turns the sweep
  /// off. An admin keeps access, so removing the admin flag ends a foreign
  /// subscription the same way a grant revocation does.
  async fn recheck_access(&mut self)
    {
    if access_recheck_seconds() == 0
      {
      return;
      }
    if self.last_recheck.elapsed() < self.access_recheck()
      {
      return;
      }
    self.last_recheck = Instant::now();
    let Some(caller) = self.cred.caller().cloned()
    else
      {
      return;
      };
    let lost: Vec<String> = self.subs.iter().filter(|(_, sub)| sub.vehicle_scoped && !self.still_allowed(&caller, sub)).map(|(id, _)| id.clone()).collect();
    for id in lost
      {
      self.end_sub(&id, "unavailable");
      }
    }

  /// Whether the caller may still hold this subscription. The registry
  /// answers: the owner may, an admin may, a grantee with a live grant may.
  /// A revoked grant, an expired grant, a disabled vehicle or a removed
  /// admin flag all end it.
  fn still_allowed(&self, caller: &Caller, sub: &Sub) -> bool
    {
    let Some(vehicle) = &sub.vehicle
    else
      {
      return true;
      };
    let Some(username) = caller.principal.username()
    else
      {
      return false;
      };
    self.services.kernel.registry().may_read(username, vehicle)
    }

  /// Whether the credential has ended: a revoked session, an expired JWT,
  /// or a disabled account. `true` closes the socket with 4401.
  async fn credential_dead(&mut self) -> bool
    {
    match &self.cred
      {
      Cred::None => false,
      Cred::Cookie(cookie, _) =>
        {
        match self.services.auth.session_open(cookie, unix_ms()).await
          {
          Ok(caller) =>
            {
            self.cred = Cred::Cookie(cookie.clone(), caller);
            false
            }
          Err(_) => true,
          }
        }
      Cred::Token(token, _) =>
        {
        match open_token(&self.services, token).await
          {
          Ok(caller) =>
            {
            self.cred = Cred::Token(token.clone(), caller);
            false
            }
          Err(_) => true,
          }
        }
      }
    }

  /// Runs one call off the socket: a rate-limited, concurrent `invoke`
  /// whose answer comes back through `call_tx`.
  async fn call(&mut self, id: Option<Value>, method: String, params: Value, call_tx: &mpsc::Sender<Done>)
    {
    let Some(id) = id
    else
      {
      return;
      };
    let key = id_key(&id);
    let limit = self.snap().hello.concurrent_calls.max(1);
    let prev = self.inflight.fetch_add(1, Ordering::Relaxed);
    if prev as u64 >= limit
      {
      self.inflight.fetch_sub(1, Ordering::Relaxed);
      self.ids.remove(&key);
      self.reply_app(&Some(id), too_many("rate_limited", "Too many calls are in flight.", 1));
      return;
      }
    let permit = Permit(Arc::clone(&self.inflight));
    let services = self.services.clone();
    let settings = Arc::clone(&self.settings);
    let cred = self.cred.clone_cred();
    let secure = self.secure;
    let ip = self.ip.clone();
    let host = self.host.clone();
    let tx = call_tx.clone();
    let peers = self.peer_map();
    tokio::spawn(async move
      {
      let _permit = permit;
      let cookie = match &cred
        {
        Cred::Cookie(cookie, _) => Some(cookie.clone()),
        _ => None,
        };
      let body = dispatch(&services, &settings, cred.caller(), cookie.as_deref(), secure, &ip, &host, &method, params, false, peers).await;
      let text = frame_result(&id, body, usize::try_from(settings.load().hello.outbound_message_bytes).unwrap_or(usize::MAX));
      let _ = tx.send(Done
        {
        body: text,
        }).await;
      });
    }

  /// The `subscribe` method: a snapshot, a row id, and the watcher tasks
  /// that keep the subscription fresh (SPEC §6).
  async fn subscribe(&mut self, id: &Option<Value>, params: &Value, wake_tx: &mpsc::Sender<Wake>)
    {
    let Some(map) = params.as_object()
    else
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", None);
      return;
      };
    if map.keys().any(|key| !matches!(key.as_str(), "method" | "params" | "credit" | "min_interval_ms"))
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "unexpected member"})));
      return;
      }
    let Some(method) = map.get("method").and_then(Value::as_str)
    else
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "method is required"})));
      return;
      };
    let Some(kind) = kind_of(method).filter(|_| operation(method).is_some_and(|op| op.subscribable))
    else
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32601, "Method not found", Some(json!({"method": method})));
      return;
      };
    let inner = map.get("params").cloned().unwrap_or_else(|| Value::Object(Map::new()));
    if !inner.is_object()
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "params must be an object"})));
      return;
      }
    if inner.get("limit").is_some() || inner.get("cursor").is_some()
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "limit and cursor are not used on a subscription"})));
      return;
      }
    // SPEC §26.14: `q` and `type` are for REST and WebSocket calls. The
    // subscription takes neither.
    if method == "vehicle.notifications.list" && (inner.get("q").is_some() || inner.get("type").is_some())
      {
      self.finish_id(id);
      self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "q and type are not used on a subscription"})));
      return;
      }
    let snap = self.snap();
    let credit = match map.get("credit")
      {
      None => snap.hello.credit_default,
      Some(value) =>
        {
        let Some(credit) = value.as_u64()
        else
          {
          self.finish_id(id);
          self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "credit must be an integer"})));
          return;
          };
        if credit == 0 || credit > snap.hello.credit_max
          {
          self.finish_id(id);
          self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "credit is out of range"})));
          return;
          }
        credit
        }
      };
    let interval_ms = match map.get("min_interval_ms")
      {
      None => snap.hello.min_interval_ms_default,
      Some(value) =>
        {
        let Some(interval) = value.as_u64()
        else
          {
          self.finish_id(id);
          self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "min_interval_ms must be an integer"})));
          return;
          };
        if interval < snap.hello.min_interval_ms_min
          {
          self.finish_id(id);
          self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "min_interval_ms is below the minimum"})));
          return;
          }
        interval
        }
      };
    if self.subs.len() as u64 >= snap.hello.subscriptions
      {
      self.finish_id(id);
      self.reply_app(id, too_many("rate_limited", "The subscription limit was reached.", 1));
      return;
      }
    let outcome = dispatch(&self.services, &self.settings, self.cred.caller(), self.cookie(), self.secure, &self.ip, &self.host, method, inner.clone(), true, self.peer_map()).await;
    let snapshot = match outcome
      {
      Dispatch::Ok(value) => value,
      Dispatch::App(problem) =>
        {
        self.finish_id(id);
        self.reply_app(id, problem);
        return;
        }
      Dispatch::Unknown =>
        {
        self.finish_id(id);
        self.reply_error(id.as_ref(), -32601, "Method not found", Some(json!({"method": method})));
        return;
        }
      };
    let sub_id = format!("s{}", self.next_sub);
    self.next_sub += 1;
    let vehicle = vehicle_param(&inner);
    if attaches_peer(method)
      {
      self.attach_peer(vehicle.as_deref());
      }
    let lagged = Arc::new(AtomicBool::new(false));
    let mut tasks = Vec::new();
    if let Some(task) = self.watch(vehicle.as_deref(), Arc::clone(&lagged), wake_tx, &sub_id)
      {
      tasks.push(task);
      }
    if let Some(task) = self.watch_catalog(method, vehicle.as_deref(), wake_tx, &sub_id)
      {
      tasks.push(task);
      }
    if let Some(task) = self.watch_access(method, vehicle.as_deref(), wake_tx, &sub_id)
      {
      tasks.push(task);
      }
    if method == "vehicles.list"
      {
      for vehicle in &vehicle_ids(&snapshot)
        {
        if let Some(task) = self.watch(Some(vehicle), Arc::clone(&lagged), wake_tx, &sub_id)
          {
          tasks.push(task);
          }
        }
      }
    self.subs.insert(sub_id.clone(), Sub
      {
      method: method.to_string(),
      params: inner,
      kind,
      credit,
      interval: Duration::from_millis(interval_ms),
      version: 1,
      acked: 1,
      last_sent: Instant::now(),
      snapshot: snapshot.clone(),
      pending: None,
      sent: rows_of(matches!(kind, Kind::List(_) | Kind::Append(_)), field_of(kind), &snapshot),
      row_pending: BTreeMap::new(),
      stamp: 0,
      lagged,
      dirty: false,
      wakes: 0,
      monitor: false,
      tasks,
      vehicle: vehicle.clone(),
      vehicle_scoped: vehicle.is_some(),
      });
    self.finish_id(id);
    self.reply_result(id, json!({"subscription": sub_id, "version": 1, "snapshot": snapshot}));
    }

  /// Spawns the catalog watcher for a list-type subscription whose rows
  /// change outside any vehicle hub (`me.get`, `vehicles.list`,
  /// `server.get`, `me.grants.list`), and for `vehicle.get`, whose name and
  /// appearance are changed by an update and not by the module.
  fn watch_catalog(&self, method: &str, vehicle: Option<&str>, wake_tx: &mpsc::Sender<Wake>, id: &str) -> Option<JoinHandle<()>>
    {
    if !matches!(method, "me.get" | "vehicles.list" | "vehicle.get" | "server.get" | "me.grants.list")
      {
      return None;
      }
    let username = self.cred.caller().and_then(|caller| caller.principal.username().map(str::to_string)).unwrap_or_default();
    let self_id = if username.is_empty() { None } else { self.services.kernel.registry().user(&username).map(|user| user.id) };
    let mut rx = self.services.kernel.registry().subscribe_catalog();
    let kernel = self.services.kernel.clone();
    let vehicle = vehicle.map(str::to_string);
    let wake = wake_tx.clone();
    let id = id.to_string();
    let method = method.to_string();
    Some(tokio::spawn(async move
      {
      loop
        {
        let wake_it = match rx.recv().await
          {
          Ok(CatalogEvent::User(name)) => method == "server.get" || method == "me.get" && name.eq_ignore_ascii_case(&username) || method == "vehicles.list" && name.eq_ignore_ascii_case(&username),
          Ok(CatalogEvent::Vehicle(name)) if method == "vehicle.get" =>
            {
            let row = vehicle.as_deref().and_then(|vehicle| kernel.registry().vehicle(vehicle));
            row.is_some_and(|row| row.owner_username.eq_ignore_ascii_case(&name))
            }
          Ok(CatalogEvent::Vehicle(name)) => method == "server.get" || method == "vehicles.list" && name.eq_ignore_ascii_case(&username),
          // SPEC §8.4 "Lists": a grant created, revoked or expired wakes the
          // grantee's `vehicles.list` and `me.grants.list`.
          Ok(CatalogEvent::Grant(id)) => (method == "vehicles.list" || method == "me.grants.list") && self_id == Some(id),
          // SPEC §8.4, D22: the admin-flag loss is handled by the access
          // sweep, not by a list subscription.
          Ok(CatalogEvent::AdminLost(_)) => false,
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =>
            {
            if wake.send(Wake::Lag(id.clone())).await.is_err()
              {
              break;
              }
            continue;
            }
          Err(_) => break,
          };
        if wake_it && wake.send(Wake::Dirty(id.clone())).await.is_err()
          {
          break;
          }
        }
      }))
    }

  /// The `vehicle.access.list` wake: a new access log row, or a coalesced
  /// row the flush wrote, dirties the subscription (the contract: it "wakes
  /// on new access log rows").
  fn watch_access(&self, method: &str, vehicle: Option<&str>, wake_tx: &mpsc::Sender<Wake>, id: &str) -> Option<JoinHandle<()>>
    {
    if method != "vehicle.access.list"
      {
      return None;
      }
    let vehicle = vehicle?.to_string();
    let mut rx = self.services.kernel.access_log().subscribe();
    let wake = wake_tx.clone();
    let id = id.to_string();
    Some(tokio::spawn(async move
      {
      loop
        {
        match rx.recv().await
          {
          Ok(changed) if changed.eq_ignore_ascii_case(&vehicle) =>
            {
            if wake.send(Wake::Dirty(id.clone())).await.is_err()
              {
              break;
              }
            }
          Ok(_) => {}
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =>
            {
            if wake.send(Wake::Lag(id.clone())).await.is_err()
              {
              break;
              }
            }
          Err(_) => break,
          }
        }
      }))
    }

  /// Spawns the vehicle hub watcher that wakes the subscription on hub
  /// events.
  fn watch(&self, vehicle: Option<&str>, lagged: Arc<AtomicBool>, wake_tx: &mpsc::Sender<Wake>, id: &str) -> Option<JoinHandle<()>>
    {
    let vehicle = vehicle?;
    let cached = self.services.kernel.registry().vehicle(vehicle)?;
    let mut subscription = self.services.kernel.subscribe(&cached.owner_username, &cached.vehicle_id);
    let wake = wake_tx.clone();
    let id = id.to_string();
    Some(tokio::spawn(async move
      {
      loop
        {
        match subscription.recv().await
          {
          Recv::Event(event) =>
            {
            if wake.send(Wake::Hub(id.clone(), event)).await.is_err()
              {
              break;
              }
            }
          Recv::Resync(_) =>
            {
            lagged.store(true, Ordering::Relaxed);
            if wake.send(Wake::Lag(id.clone())).await.is_err()
              {
              break;
              }
            }
          Recv::Closed => break,
          }
        }
      }))
    }

  /// Joins the vehicle hub, or the app hub when the subscription is not
  /// vehicle-scoped.
  fn attach_peer(&mut self, vehicle: Option<&str>)
    {
    let Some(vehicle) = vehicle
    else
      {
      return;
      };
    if let Some((_, _, count)) = self.peers.get_mut(vehicle)
      {
      *count += 1;
      return;
      }
    let Some(cached) = self.services.kernel.registry().vehicle(vehicle)
    else
      {
      return;
      };
    let (client_name, client_version) = self.client_identity();
    let id = self.services.kernel.hubs().add_peer_full(&cached.owner_username, &cached.vehicle_id, Interface::WsV2, PeerRole::App, self.peer_kind, ovms_core::PeerEnd
      {
      address: self.peer.clone(),
      client_id: self.peer.clone(),
      }, &client_name, &client_version, &self.agent, unix_ms());
    if id == 0
      {
      return;
      }
    self.peers.insert(cached.vehicle_id.clone(), (cached.owner_username, id, 1));
    }

  /// Leaves the hub a subscription joined.
  fn detach_peer(&mut self, vehicle: Option<&str>)
    {
    let Some(vehicle) = vehicle
    else
      {
      return;
      };
    let Some((owner, id, count)) = self.peers.get_mut(vehicle)
    else
      {
      return;
      };
    *count = count.saturating_sub(1);
    if *count == 0
      {
      let owner = owner.clone();
      let id = *id;
      self.peers.remove(vehicle);
      self.services.kernel.hubs().remove_peer(&owner, vehicle, id);
      }
    }

  /// The `ack` method: releases a subscription's held rows for delivery.
  async fn ack(&mut self, id: &Option<Value>, params: &Value)
    {
    let Some(sub_id) = params.get("subscription").and_then(Value::as_str)
    else
      {
      self.finish_id(id);
      if id.is_some()
        {
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "subscription is required"})));
        }
      return;
      };
    let Some(version) = params.get("version").and_then(Value::as_u64)
    else
      {
      self.finish_id(id);
      if id.is_some()
        {
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "version is required"})));
        }
      return;
      };
    let Some(sub) = self.subs.get_mut(sub_id)
    else
      {
      self.finish_id(id);
      if id.is_some()
        {
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "unknown subscription"})));
        }
      return;
      };
    if version > sub.version
      {
      self.finish_id(id);
      if id.is_some()
        {
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "version is ahead of the subscription"})));
        }
      return;
      }
    sub.acked = sub.acked.max(version);
    self.finish_id(id);
    if id.is_some()
      {
      self.reply_result(id, json!({}));
      }
    }

  /// The `unsubscribe` method: ends one subscription.
  fn cancel(&mut self, id: &Option<Value>, params: &Value)
    {
    let Some(sub_id) = params.get("subscription").and_then(Value::as_str).map(str::to_string)
    else
      {
      self.finish_id(id);
      if id.is_some()
        {
        self.reply_error(id.as_ref(), -32602, "Invalid params", Some(json!({"detail": "subscription is required"})));
        }
      return;
      };
    self.drop_sub(&sub_id);
    self.finish_id(id);
    if id.is_some()
      {
      self.reply_result(id, json!({}));
      }
    }

  /// Tears one subscription down: its tasks, its hub seat and its state.
  fn drop_sub(&mut self, id: &str)
    {
    if let Some(sub) = self.subs.remove(id)
      {
      for task in sub.tasks
        {
        task.abort();
        }
      if attaches_peer(&sub.method)
        {
        self.detach_peer(sub.vehicle.as_deref());
        }
      }
    }

  /// Folds one hub event into a subscription's pending changes, or marks
  /// it dirty for a full refresh.
  fn on_hub(&mut self, id: &str, event: Event)
    {
    let admin = self.show_source();
    let Some(sub) = self.subs.get_mut(id)
    else
      {
      return;
      };
    if sub.method == "vehicle.metrics.list"
      {
      if !matches!(event, Event::Metrics { .. })
        {
        return;
        }
      // SPEC §33.5: the stream keeps the asked `prefix`, or the exact
      // `names`, or every metric.
      let filter = metric_filter(&sub.params);
      apply_metrics(&sub.sent, &mut sub.row_pending, &event, filter.as_ref(), admin);
      return;
      }
    if sub.method == "vehicle.get" && matches!(event, Event::Metrics { .. })
      {
      return;
      }
    if !subscription_wakes(&sub.method, &event)
      {
      return;
      }
    sub.dirty = true;
    sub.wakes = sub.wakes.wrapping_add(1);
    }

  /// Sends a subscription's pending `changes` frame.
  fn emit_rows(&mut self, id: &str)
    {
    let Some(sub) = self.subs.get_mut(id)
    else
      {
      return;
      };
    let changes = changes_of(&sub.sent, &sub.row_pending);
    if changes.is_empty()
      {
      sub.row_pending.clear();
      return;
      }
    let version = sub.version + 1;
    commit(&mut sub.sent, &sub.row_pending);
    sub.row_pending.clear();
    sub.version = version;
    sub.last_sent = Instant::now();
    sub.dirty = false;
    let note = json!(
      {
      "jsonrpc": "2.0",
      "method": "subscription.update",
      "params": {"subscription": id, "version": version, "changes": changes},
      });
    let text = note.to_string();
    if text.len() > self.message_cap()
      {
      self.end_sub(id, "limit");
      return;
      }
    if !self.enqueue(text)
      && let Some(sub) = self.subs.get_mut(id)
      {
      sub.dirty = true;
      }
    }

  /// Whether the caller may see a metric's source: admins and API keys
  /// only (SPEC §7.1).
  fn show_source(&self) -> bool
    {
    let Some(caller) = self.cred.caller()
    else
      {
      return false;
      };
    match &caller.principal
      {
      ovms_core::Principal::User
        {
        username,
        } => self.services.kernel.registry().user(username).is_some_and(|user| user.is_admin),
      ovms_core::Principal::ApiKey
        {
        username,
        permissions,
        ..
        } => permissions.iter().any(|item| item == "admin") && self.services.kernel.registry().user(username).is_some_and(|user| user.is_admin),
      ovms_core::Principal::Vehicle
        {
        ..
        } => false,
      }
    }

  /// A stamp over the registry, live-store and hub generations, so a
  /// `server.get` subscription refreshes when any of them moves.
  fn server_stamp(&self) -> u64
    {
    let (users, vehicles) = self.services.kernel.registry().counts();
    let live = self.services.kernel.live().count();
    let presence = self.services.kernel.hubs().presence_generation();
    (self.services.mp.load(Ordering::Relaxed) as u64)
      ^ (self.services.mqtt.load(Ordering::Relaxed) as u64).rotate_left(8)
      ^ (self.services.http.load(Ordering::Relaxed) as u64).rotate_left(16)
      ^ (self.services.ws.load(Ordering::Relaxed) as u64).rotate_left(24)
      ^ (users as u64).rotate_left(32)
      ^ (vehicles as u64).rotate_left(40)
      ^ live.rotate_left(48)
      ^ presence.rotate_left(56)
    }

  /// The per-socket call rate limit (SPEC §9.2): the budget refills each
  /// second.
  fn allow_call(&mut self) -> bool
    {
    let now = Instant::now();
    if now.duration_since(self.rate_at) >= Duration::from_secs(1)
      {
      self.rate_left = WS_CALLS_PER_SEC;
      self.rate_at = now;
      }
    if self.rate_left == 0
      {
      return false;
      }
    self.rate_left -= 1;
    true
    }

  /// The earliest moment a subscription needs a flush, or `None`.
  fn flush_at(&self) -> Option<Instant>
    {
    let now = Instant::now();
    let stamp = self.server_stamp();
    let mut due = None;
    for sub in self.subs.values()
      {
      let pending = sub.dirty || sub.pending.is_some() || !sub.row_pending.is_empty() || sub.lagged.load(Ordering::Relaxed);
      let counters = sub.method == "server.get" && sub.stamp != stamp;
      if !pending && !counters
        {
        continue;
        }
      let ready = sub.last_sent + sub.interval;
      let at = if ready <= now { now } else { ready };
      due = Some(due.map_or(at, |old: Instant| old.min(at)));
      }
    due
    }

  /// Refreshes every subscription that is dirty, drained, lagged, or
  /// whose server stamp moved.
  async fn flush_subs(&mut self, _wake: &mpsc::Sender<Wake>)
    {
    let stamp = self.server_stamp();
    let due: Vec<String> = self.subs.iter().filter(|(_, sub)| sub.dirty || sub.pending.is_some() || !sub.row_pending.is_empty() || sub.lagged.load(Ordering::Relaxed) || (sub.method == "server.get" && sub.stamp != stamp)).map(|(id, _)| id.clone()).collect();
    for id in due
      {
      self.refresh_one(&id).await;
      }
    }

  /// Rebuilds one subscription: the fresh snapshot, pending row changes,
  /// and the terminal state that ends it (SPEC §6).
  async fn refresh_one(&mut self, id: &str)
    {
    let ready = {
      let Some(sub) = self.subs.get(id)
      else
        {
        return;
        };
      if sub.last_sent.elapsed() < sub.interval && !sub.lagged.load(Ordering::Relaxed)
        {
        return;
        }
      if sub.version.saturating_sub(sub.acked) >= sub.credit
        {
        return;
        }
      if sub.method == "vehicle.metrics.list" && !sub.lagged.load(Ordering::Relaxed)
        {
        if sub.row_pending.is_empty()
          {
          return;
          }
        None
        }
      else if !sub.dirty && sub.pending.is_none() && !sub.lagged.load(Ordering::Relaxed)
        {
        return;
        }
      else
        {
        Some((sub.method.clone(), sub.params.clone(), sub.monitor, sub.wakes))
        }
      };
    let Some((method, params, monitor, wakes)) = ready
    else
      {
      self.emit_rows(id);
      return;
      };
    if method == "server.get"
      {
      let stamp = self.server_stamp();
      if let Some(sub) = self.subs.get_mut(id)
        {
        sub.stamp = stamp;
        }
      }
    let outcome = dispatch(&self.services, &self.settings, self.cred.caller(), self.cookie(), self.secure, &self.ip, &self.host, &method, params, true, self.peer_map()).await;
    let fresh = match outcome
      {
      Dispatch::Ok(value) => value,
      Dispatch::App(problem) =>
        {
        let reason = if problem.status == 404
          {
          "deleted"
          }
        else if problem.status == 503
          {
          "unavailable"
          }
        else
          {
          "failed"
          };
        self.end_sub(id, reason);
        return;
        }
      Dispatch::Unknown =>
        {
        self.end_sub(id, "failed");
        return;
        }
      };
    let (text, sent_snapshot, version) =
      {
      let Some(sub) = self.subs.get_mut(id)
      else
        {
        return;
        };
      let lagged = sub.lagged.load(Ordering::Relaxed);
      let unacked = sub.version.saturating_sub(sub.acked);
      if unacked >= sub.credit
        {
        sub.pending = Some(fresh);
        sub.dirty = true;
        return;
        }
      let previous = sub.snapshot.clone();
      let kind = sub.kind;
      let version = sub.version + 1;
      if lagged
        {
        sub.row_pending.clear();
        }
      let changes = diff_or_reset(kind, &previous, &fresh);
      if changes.is_empty()
        {
        sub.snapshot = fresh;
        sub.pending = None;
        // A wake that arrived during the dispatch await survives the empty
        // diff: the fresh snapshot was read before it landed in the store.
        sub.dirty = sub.wakes != wakes;
        sub.lagged.store(false, Ordering::Relaxed);
        sub.last_sent = Instant::now();
        return;
        }
      let note = json!(
        {
        "jsonrpc": "2.0",
        "method": "subscription.update",
        "params": {"subscription": id, "version": version, "changes": changes},
        });
      (note.to_string(), fresh, version)
      };
    if text.len() > self.message_cap()
      {
      self.end_sub(id, "limit");
      return;
      }
    if !self.enqueue(text)
      {
      if let Some(sub) = self.subs.get_mut(id)
        {
        sub.pending = Some(sent_snapshot);
        sub.dirty = true;
        }
      return;
      }
    if let Some(sub) = self.subs.get_mut(id)
      {
      sub.snapshot = sent_snapshot.clone();
      sub.version = version;
      sub.pending = None;
      // The same wake-during-dispatch guard as the empty-diff tail above.
      sub.dirty = sub.wakes != wakes;
      sub.lagged.store(false, Ordering::Relaxed);
      sub.last_sent = Instant::now();
      }
    if monitor
      && let Some(reason) = terminal_reason(&sent_snapshot)
      {
      self.end_sub(id, reason);
      }
    }

  /// The session cookie the socket holds, if any.
  fn cookie(&self) -> Option<&str>
    {
    match &self.cred
      {
      Cred::Cookie(cookie, _) => Some(cookie.as_str()),
      _ => None,
      }
    }

  /// The `vehicle.commands.create` method: the call plus, on `monitor`,
  /// the command-monitor subscription that streams the command's state.
  async fn command_create(&mut self, id: Value, mut params: Value, wake_tx: &mpsc::Sender<Wake>)
    {
    let key = id_key(&id);
    let monitor = match params.get("monitor")
      {
      None => false,
      Some(Value::Bool(flag)) => *flag,
      Some(_) =>
        {
        self.ids.remove(&key);
        self.reply_error(Some(&id), -32602, "Invalid params", Some(json!({"detail": "monitor must be a boolean"})));
        return;
        }
      };
    if let Some(map) = params.as_object_mut()
      {
      map.remove("monitor");
      }
    let snap = self.snap();
    if monitor && self.subs.len() as u64 >= snap.hello.subscriptions
      {
      self.ids.remove(&key);
      self.reply_app(&Some(id), too_many("rate_limited", "The subscription limit was reached.", 1));
      return;
      }
    let limit = snap.hello.concurrent_calls.max(1);
    let prev = self.inflight.fetch_add(1, Ordering::Relaxed);
    if prev as u64 >= limit
      {
      self.inflight.fetch_sub(1, Ordering::Relaxed);
      self.ids.remove(&key);
      self.reply_app(&Some(id), too_many("rate_limited", "Too many calls are in flight.", 1));
      return;
      }
    let outcome = dispatch(&self.services, &self.settings, self.cred.caller(), self.cookie(), self.secure, &self.ip, &self.host, "vehicle.commands.create", params, false, self.peer_map()).await;
    self.inflight.fetch_sub(1, Ordering::Relaxed);
    self.ids.remove(&key);
    let mut body = match outcome
      {
      Dispatch::Ok(value) => value,
      Dispatch::App(problem) =>
        {
        self.reply_app(&Some(id), problem);
        return;
        }
      Dispatch::Unknown =>
        {
        self.reply_error(Some(&id), -32601, "Method not found", Some(json!({"method": "vehicle.commands.create"})));
        return;
        }
      };
    if monitor
      && let Some(vehicle) = body.get("vehicle").and_then(Value::as_str).map(str::to_string)
      && let Some(monitor_body) = self.attach_monitor(&vehicle, &mut body, wake_tx).await
      {
      body["monitor"] = monitor_body;
      }
    self.reply_result(&Some(id), body);
    }

  /// Acts on a board note: an account or session loss closes the socket,
  /// a vehicle loss ends the subscriptions that hold it.
  fn on_lost(&mut self, lost: crate::board::Lost)
    {
    match lost
      {
      crate::board::Lost::User =>
        {
        self.fatal = Some((4401, "auth"));
        }
      crate::board::Lost::Session
        {
        key,
        } =>
        {
        // SPEC §9.2: the sockets of the deleted session close with 4401;
        // the user's other sessions stay open.
        if self.session_key().as_deref() == Some(key.as_str())
          {
          self.fatal = Some((4401, "auth"));
          }
        }
      crate::board::Lost::Shutdown =>
        {
        self.fatal = Some((1001, "shutdown"));
        }
      crate::board::Lost::Vehicle
        {
        id,
        reason,
        } =>
        {
        if self.can_read(&id)
          {
          return;
          }
        // A `vehicles.list` subscription is a view of the whole list, not of
        // one vehicle: the catalog event wakes it and the row leaves as a
        // `delete` change (SPEC §8.4). Only a subscription scoped to the
        // vehicle itself ends here (`sub.vehicle` is its `vehicle_id`
        // parameter, so it covers `vehicle_param` too).
        let ended: Vec<String> = self.subs.iter().filter(|(_, sub)| sub.vehicle.as_deref() == Some(id.as_str())).map(|(key, _)| key.clone()).collect();
        for key in ended
          {
          self.end_sub(&key, reason);
          }
        }
      }
    }

  /// Whether the caller may read the vehicle: registry access, owner,
  /// admin or public demo.
  fn can_read(&self, vehicle: &str) -> bool
    {
    let Some(caller) = self.cred.caller()
    else
      {
      return false;
      };
    let Some(name) = caller.principal.username()
    else
      {
      return false;
      };
    let Some(row) = self.services.kernel.registry().vehicle(vehicle)
    else
      {
      return false;
      };
    if row.disabled
      {
      return false;
      }
    if self.services.kernel.registry().user(name).is_some_and(|user| user.is_admin)
      {
      return true;
      }
    if row.owner_username.eq_ignore_ascii_case(name)
      {
      return true;
      }
    // SPEC §16: while the demo car is public, every signed-in user may read
    // it. A disabled owner or vehicle hides it, and an API key is not a
    // sign-in session, so it stays out.
    let owner_disabled = self.services.kernel.registry().user(&row.owner_username).is_some_and(|user| user.disabled);
    if self.settings.load().democar_public && vehicle.eq_ignore_ascii_case("DEMO") && !owner_disabled && matches!(caller.principal, ovms_core::Principal::User { .. })
      {
      return true;
      }
    // SPEC §8.4: a grantee keeps a subscription only while the grant is
    // active. A revoke, an expiry or an owner change makes this false, and
    // the subscription ends with the reason the note carried. An API key
    // never holds a grant, so this is false for one.
    matches!(self.services.kernel.registry().vehicle_access(&caller.principal, vehicle, unix_ms()), ovms_core::Access::Grant(_))
    }

  /// Ends one subscription with a reason note to the client (SPEC §6).
  fn end_sub(&mut self, id: &str, reason: &str)
    {
    if !self.subs.contains_key(id)
      {
      return;
      }
    let note = json!(
      {
      "jsonrpc": "2.0",
      "method": "subscription.end",
      "params": {"subscription": id, "reason": reason},
      });
    self.enqueue(note.to_string());
    self.drop_sub(id);
    }

  /// Queues a JSON-RPC result frame; a frame over the message cap closes
  /// the socket with 1009.
  fn reply_result(&mut self, id: &Option<Value>, result: Value)
    {
    let text = json!({"jsonrpc": "2.0", "id": id.clone().unwrap_or(Value::Null), "result": result}).to_string();
    if !self.enqueue(text)
      {
      let err = error_frame(id.as_ref(), -32000, "Application error", Some(json!({"status": 500, "problem": internal().json()})));
      if !self.enqueue(err)
        {
        let _ = self.tx.try_send(Out::Close(1009, "too_big"));
        }
      }
    }

  /// Queues a JSON-RPC error frame.
  fn reply_error(&mut self, id: Option<&Value>, code: i64, message: &str, data: Option<Value>)
    {
    self.enqueue(error_frame(id, code, message, data));
    }

  /// A `Problem` as the JSON-RPC application error with its problem body.
  fn reply_app(&mut self, id: &Option<Value>, problem: Problem)
    {
    let data = json!({"status": problem.status, "problem": problem.json()});
    self.reply_error(id.as_ref(), -32000, "Application error", Some(data));
    }

  /// Attaches the command-monitor subscription of a `monitor` call, as
  /// the reply's `monitor` object.
  async fn attach_monitor(&mut self, vehicle: &str, command: &mut Value, wake_tx: &mpsc::Sender<Wake>) -> Option<Value>
    {
    let snap = self.snap();
    if self.subs.len() as u64 >= snap.hello.subscriptions
      {
      return None;
      }
    if terminal_reason(command).is_some()
      {
      return None;
      }
    let command_id = command.get("id").and_then(Value::as_str)?;
    let sub_id = format!("s{}", self.next_sub);
    self.next_sub += 1;
    let params = json!({"vehicle_id": vehicle, "command_id": command_id});
    self.attach_peer(Some(vehicle));
    let lagged = Arc::new(AtomicBool::new(false));
    let task = self.watch(Some(vehicle), Arc::clone(&lagged), wake_tx, &sub_id);
    self.subs.insert(sub_id.clone(), Sub
      {
      method: "vehicle.command.get".to_string(),
      params,
      kind: Kind::Document("command"),
      credit: snap.hello.credit_default,
      interval: Duration::from_millis(snap.hello.min_interval_ms_default),
      version: 1,
      acked: 1,
      last_sent: Instant::now(),
      snapshot: command.clone(),
      pending: None,
      sent: rows_of(false, "command", command),
      row_pending: BTreeMap::new(),
      stamp: 0,
      lagged,
      dirty: false,
      wakes: 0,
      monitor: true,
      tasks: task.into_iter().collect(),
      vehicle: Some(vehicle.to_string()),
      vehicle_scoped: true,
      });
    if let Ok(command_id) = uuid::Uuid::parse_str(command_id)
      && let Ok(Some(view)) = self.services.kernel.commands().load(command_id).await
      && matches!(view.state, ovms_core::CommandState::Completed | ovms_core::CommandState::Failed | ovms_core::CommandState::Expired)
      {
      self.drop_sub(&sub_id);
      *command = crate::handle::command_json(&view);
      return None;
      }
    Some(json!({"subscription": sub_id, "version": 1}))
    }
  }

impl Drop for Session
  {
  /// Aborts the subscription tasks and leaves the hubs when the socket
  /// state is dropped.
  fn drop(&mut self)
    {
    for sub in self.subs.values()
      {
      for task in &sub.tasks
        {
        task.abort();
        }
      }
    // SPEC §25 decision 20: even an abnormal exit (a panic between the loop
    // and the drain) leaves no app peer behind.
    self.drop_peers();
    }
  }

enum Dispatch
  {
  Ok(Value),
  App(Problem),
  Unknown,
  }

/// Runs one WebSocket call through `invoke`: the same authn, access and
/// handler path as REST (SPEC §9).
#[allow(clippy::too_many_arguments)]
async fn dispatch(services: &HttpServices, settings: &Arc<dyn HttpSettings>, caller: Option<&Caller>, cookie: Option<&str>, secure: bool, ip: &str, host: &str, method: &str, mut params: Value, subscribed: bool, peers: Option<std::sync::Arc<std::collections::HashMap<String, u64>>>) -> Dispatch
  {
  let Some(op) = operation(method)
  else
    {
    return Dispatch::Unknown;
    };
  if !op.websocket
    {
    return Dispatch::Unknown;
    }
  let snap = settings.load();
  let body = params.as_object_mut().and_then(|map| map.remove("body")).unwrap_or_else(|| Value::Object(Map::new()));
  let encoded = serde_json::to_vec(&body).unwrap_or_default();
  // SPEC §33.9: `me.appdata.set` takes the PUT route's cap over the
  // WebSocket too — `appdata_bytes` plus 1 KiB for the other members — in
  // place of the generic 64 KiB body cap of section 14. The handler bounds
  // the serialised data itself.
  let cap = if method == "me.appdata.set"
    {
    snap.appdata_bytes.saturating_add(1024)
    }
  else
    {
    snap.body_bytes
    };
  if encoded.len() as u64 > cap
    {
    return Dispatch::App(payload_too_large());
    }
  let problem_cookie: crate::handle::ProblemCookie = std::sync::Arc::new(std::sync::Mutex::new(None));
  let ctx = Ctx
    {
    services,
    snap: &snap,
    ip,
    secure,
    cookie,
    // The OIDC operations are REST-only (`x-websocket: false`), so a
    // WebSocket connection never carries their state cookie.
    oidc_state: None,
    problem_cookie: &problem_cookie,
    user_agent: None,
    host,
    unpaged: subscribed,
    ws_peers: peers,
    };
  match invoke(&ctx, caller, method, &params, &body).await
    {
    Ok(answer) =>
      {
      if answer.status == 204
        {
        Dispatch::Ok(Value::Null)
        }
      else
        {
        Dispatch::Ok(answer.body)
        }
      }
    // Review 2, R2-11: a cookie socket carries the `Caller` read at connect
    // (and again only at the 30 s check). `auth.reauth` is REST-only, so a
    // re-authenticated session looked stale here for up to one check period.
    // Before answering `reauth_required`, re-read the session once and retry
    // the decision — the contract says a cookie socket reads `auth_time`
    // from its session (`ws-v2.asyncapi.yaml`).
    Err(problem) if cookie.is_some() && problem.code == "reauth_required" =>
      {
      let fresh = services.auth.session_open(cookie.expect("cookie checked above"), unix_ms()).await.ok();
      let retried = match fresh
        {
        Some(ref fresh) => Some(invoke(&ctx, Some(fresh), method, &params, &body).await),
        None => None,
        };
      match retried
        {
        Some(Ok(answer)) =>
          {
          if answer.status == 204
            {
            Dispatch::Ok(Value::Null)
            }
          else
            {
            Dispatch::Ok(answer.body)
            }
          }
        // The session is gone, still stale, or the retry failed for another
        // reason: the original refusal stands.
        _ => Dispatch::App(problem),
        }
      }
    Err(problem) => Dispatch::App(problem),
    }
  }

/// Frames a dispatch outcome as a JSON-RPC result or error string.
fn frame_result(id: &Value, outcome: Dispatch, cap: usize) -> String
  {
  let text = match outcome
    {
    Dispatch::Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    Dispatch::App(problem) => error_frame(Some(id), -32000, "Application error", Some(json!({"status": problem.status, "problem": problem.json()}))),
    Dispatch::Unknown => error_frame(Some(id), -32601, "Method not found", None),
    };
  if text.len() > cap
    {
    let err = error_frame(Some(id), -32000, "Application error", Some(json!({"status": 500, "problem": internal().json()})));
    if err.len() > cap
      {
      return String::new();
      }
    return err;
    }
  text
  }

/// The pure parse stage of the session's `on_text`: JSON-RPC text to a method,
/// params, and id, before any session state is read or written. `Error` carries
/// the exact fields of the error frame; `Silent` is a frame that gets no reply.
pub enum Parsed
  {
  Call
    {
    id: Option<Value>,
    method: String,
    params: Value,
    notification: bool,
    },
  Silent,
  Error
    {
    id: Option<Value>,
    code: i64,
    message: &'static str,
    data: Option<Value>,
    },
  }

/// Fuzzed by `fuzz/v2_ws_jsonrpc.rs`.
pub fn parse_inbound(text: &str) -> Parsed
  {
  let value: Value = match serde_json::from_str(text)
    {
    Ok(value) => value,
    Err(_) =>
      {
      return Parsed::Error { id: None, code: -32700, message: "Parse error", data: None };
      }
    };
  if value.is_array()
    {
    return Parsed::Error { id: None, code: -32600, message: "Invalid request", data: None };
    }
  let Some(map) = value.as_object()
  else
    {
    return Parsed::Error { id: None, code: -32600, message: "Invalid request", data: None };
    };
  let id = match request_id(map.get("id"))
    {
    Id::Absent => None,
    Id::Valid(value) => Some(value),
    Id::Invalid =>
      {
      return Parsed::Error { id: None, code: -32600, message: "Invalid request", data: None };
      }
    };
  if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
    {
    return Parsed::Error { id, code: -32600, message: "Invalid request", data: None };
    }
  let Some(method) = map.get("method").and_then(Value::as_str)
  else
    {
    return Parsed::Error { id, code: -32600, message: "Invalid request", data: None };
    };
  let method = method.to_string();
  let notification = id.is_none();
  if notification && !matches!(method.as_str(), "subscription.ack" | "subscription.cancel" | "session.ping")
    {
    tracing::warn!(target: "http", method = %method, "ws notification ignored");
    return Parsed::Silent;
    }
  if map.get("params").is_some_and(|params| !params.is_object())
    {
    if notification
      {
      return Parsed::Silent;
      }
    return Parsed::Error { id, code: -32602, message: "Invalid params", data: Some(json!({"detail": "params must be an object"})) };
    }
  let params = map.get("params").cloned().unwrap_or_else(|| Value::Object(Map::new()));
  Parsed::Call { id, method, params, notification }
  }

enum Id
  {
  Absent,
  Valid(Value),
  Invalid,
  }

/// The JSON-RPC request id: absent, valid (string up to 64 characters, or
/// an integer), or invalid.
fn request_id(value: Option<&Value>) -> Id
  {
  match value
    {
    None => Id::Absent,
    Some(Value::String(text)) if (1..=64).contains(&text.chars().count()) => Id::Valid(Value::String(text.clone())),
    Some(Value::Number(number)) if number.is_i64() || number.is_u64() => Id::Valid(Value::Number(number.clone())),
    _ => Id::Invalid,
    }
  }

/// The map key of a request id.
fn id_key(value: &Value) -> String
  {
  value.to_string()
  }

/// A JSON-RPC error frame.
fn error_frame(id: Option<&Value>, code: i64, message: &str, data: Option<Value>) -> String
  {
  let mut error = json!({"code": code, "message": message});
  if let Some(data) = data
    {
    error["data"] = data;
    }
  json!({"jsonrpc": "2.0", "id": id.cloned().unwrap_or(Value::Null), "error": error}).to_string()
  }

/// The `vehicle_id` parameter of a call, when present.
fn vehicle_param(params: &Value) -> Option<String>
  {
  params.get("vehicle_id").and_then(Value::as_str).map(str::to_string)
  }

struct BoardHold
  {
  board: crate::board::WsBoard,
  id: Arc<AtomicU64>,
  }

impl Drop for BoardHold
  {
  /// Leaves the board when the socket ends.
  fn drop(&mut self)
    {
    self.board.leave(self.id.load(Ordering::Relaxed));
    }
  }

/// The vehicle ids of a list snapshot.
fn vehicle_ids(snapshot: &Value) -> Vec<String>
  {
  snapshot.get("items").and_then(Value::as_array).map(|items| items.iter().filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string)).collect()).unwrap_or_default()
  }

/// The end reason of a command monitor, when the command reached a
/// terminal state.
fn terminal_reason(command: &Value) -> Option<&'static str>
  {
  match command.get("state").and_then(Value::as_str)
    {
    Some("completed") => Some("completed"),
    Some("failed") => Some("failed"),
    Some("expired") => Some("expired"),
    _ => None,
    }
  }

/// The close code for an inbound-frame error: 1007 for text that is not
/// UTF-8, 1002 otherwise.
fn close_for(text: &str) -> (u16, &'static str)
  {
  let text = text.to_ascii_lowercase();
  if text.contains("utf-8") || text.contains("utf8")
    {
    (1007, "utf8")
    }
  else if text.contains("too long") || text.contains("capacity") || text.contains("message too")
    {
    (1009, "too_big")
    }
  else
    {
    (1002, "protocol")
    }
  }

/// The `reset` change that carries a whole fresh snapshot.
fn reset_change(snapshot: &Value) -> Value
  {
  json!({"reset": {"snapshot": snapshot}})
  }

/// The `changes` entries between two snapshots: per-row add/replace for a
/// list, or a reset when the shape does not allow a diff.
fn diff_or_reset(kind: Kind, old: &Value, new: &Value) -> Vec<Value>
  {
  if old == new
    {
    return Vec::new();
    }
  let changes = match kind
    {
    Kind::Document(key) => vec![document_change(key, old, new)],
    Kind::List(key) | Kind::Append(key) => list_changes(key, old, new).unwrap_or_else(|| vec![reset_change(new)]),
    };
  if changes_reach(kind, old, new, &changes)
    {
    changes
    }
  else
    {
    vec![reset_change(new)]
    }
  }

/// The replay check of `diff_or_reset`: applying `changes` to `old` must give
/// `new`. A keyed list compares by key, because row order is not part of the
/// replay invariant (`ws-v2.asyncapi.yaml`): `apply_changes` appends an `add`
/// row, while a fresh snapshot is sorted. Without the by-key comparison an
/// added row that sorts before an existing one degraded the whole update to
/// a `reset`, so a `vehicles.list` subscriber never saw a plain `add`.
fn changes_reach(kind: Kind, old: &Value, new: &Value, changes: &[Value]) -> bool
  {
  let applied = apply_changes(kind, old, changes);
  match kind
    {
    Kind::Document(_) => applied == *new,
    Kind::List(field) | Kind::Append(field) => keyed_equal(field, &applied, new),
    }
  }

/// Two keyed-list snapshots are the same view: same `next_cursor` and the
/// same rows by key, in any order.
fn keyed_equal(field: &str, applied: &Value, fresh: &Value) -> bool
  {
  if applied.get("next_cursor") != fresh.get("next_cursor")
    {
    return false;
    }
  let (Some(applied_rows), Some(fresh_rows)) = (keyed_rows(field, applied), keyed_rows(field, fresh))
    else
    {
    return applied == fresh;
    };
  applied_rows == fresh_rows
  }

/// A list snapshot as rows keyed by the id field.
fn keyed_rows(field: &str, snapshot: &Value) -> Option<BTreeMap<String, Value>>
  {
  let items = snapshot.get("items")?.as_array()?;
  let mut rows = BTreeMap::new();
  for item in items
    {
    let key = item.get(field)?.as_str()?;
    rows.insert(key.to_string(), item.clone());
    }
  Some(rows)
  }

/// A document change: a merge patch when it reproduces the new value
/// exactly and contains no `null`s, else the whole row.
fn document_change(key: &str, old: &Value, new: &Value) -> Value
  {
  if let Some(patch) = merge_patch(old, new)
    && apply_merge(old, &patch) == *new
    && !has_null(&patch)
    {
    return json!({"replace": {"key": key, "patch": patch}});
    }
  json!({"replace": {"key": key, "row": new}})
  }

/// The per-row add/replace/delete changes between two list snapshots, or
/// `None` when the shape (a moved cursor) forces a reset.
fn list_changes(key: &str, old: &Value, new: &Value) -> Option<Vec<Value>>
  {
  let old_items = old.get("items")?.as_array()?;
  let new_items = new.get("items")?.as_array()?;
  if old.get("next_cursor") != new.get("next_cursor")
    {
    return None;
    }
  let old_rows = keyed(key, old_items)?;
  let new_rows = keyed(key, new_items)?;
  let mut changes = Vec::new();
  let mut kept = Vec::new();
  for (item_key, row) in &old_rows
    {
    if !new_rows.iter().any(|(key, _)| key == item_key)
      {
      changes.push(json!({"delete": {"key": item_key}}));
      }
    else
      {
      kept.push((item_key.clone(), row.clone()));
      }
    }
  for (item_key, row) in &new_rows
    {
    if let Some((_, previous)) = kept.iter().find(|(key, _)| key == item_key)
      && previous != row
      {
      changes.push(row_replace(item_key, previous, row));
      }
    }
  for (item_key, row) in &new_rows
    {
    if !old_rows.iter().any(|(key, _)| key == item_key)
      {
      changes.push(json!({"add": {"key": item_key, "row": row}}));
      }
    }
  Some(changes)
  }

/// List items as (key, row) pairs, `None` when an item lacks its key.
fn keyed(field: &str, items: &[Value]) -> Option<Vec<(String, Value)>>
  {
  let mut rows = Vec::new();
  for item in items
    {
    let key = item.get(field)?.as_str()?.to_string();
    if rows.iter().any(|(existing, _)| existing == &key)
      {
      return None;
      }
    rows.push((key, item.clone()));
    }
  Some(rows)
  }

/// A row change, as a merge patch when exact, else the whole row.
fn row_replace(key: &str, old: &Value, new: &Value) -> Value
  {
  if let Some(patch) = merge_patch(old, new)
    && apply_merge(old, &patch) == *new
    && !has_null(&patch)
    {
    return json!({"replace": {"key": key, "patch": patch}});
    }
  json!({"replace": {"key": key, "row": new}})
  }

/// A client's snapshot after applying the changes; also the check that the
/// streamed state matches a fresh fetch.
fn apply_changes(kind: Kind, snapshot: &Value, changes: &[Value]) -> Value
  {
  if changes.len() == 1
    && let Some(reset) = changes[0].get("reset").and_then(|item| item.get("snapshot"))
    {
    return reset.clone();
    }
  match kind
    {
    Kind::Document(_) =>
      {
      let mut current = snapshot.clone();
      for change in changes
        {
        if let Some(replace) = change.get("replace")
          {
          if let Some(row) = replace.get("row")
            {
            current = row.clone();
            }
          else if let Some(patch) = replace.get("patch")
            {
            current = apply_merge(&current, patch);
            }
          }
        }
      current
      }
    Kind::List(_) | Kind::Append(_) =>
      {
      let mut current = snapshot.clone();
      let items = current.get_mut("items").and_then(Value::as_array_mut);
      let Some(items) = items
      else
        {
        return current;
        };
      let field = match kind
        {
        Kind::List(field) | Kind::Append(field) => field,
        Kind::Document(_) => "",
        };
      for change in changes
        {
        if let Some(delete) = change.get("delete").and_then(|item| item.get("key")).and_then(Value::as_str)
          {
          items.retain(|item| item.get(field).and_then(Value::as_str) != Some(delete));
          }
        else if let Some(replace) = change.get("replace")
          {
          let key = replace.get("key").and_then(Value::as_str).unwrap_or("");
          if let Some(slot) = items.iter_mut().find(|item| item.get(field).and_then(Value::as_str) == Some(key))
            {
            if let Some(row) = replace.get("row")
              {
              *slot = row.clone();
              }
            else if let Some(patch) = replace.get("patch")
              {
              *slot = apply_merge(slot, patch);
              }
            }
          }
        else if let Some(add) = change.get("add")
          && let Some(row) = add.get("row")
          {
          items.push(row.clone());
          }
        }
      current
      }
    }
  }

/// The JSON merge patch between two values, or `None` when the new value
/// contains a `null` (a delete, which a replace carries instead).
fn merge_patch(old: &Value, new: &Value) -> Option<Value>
  {
  if has_null(new)
    {
    return None;
    }
  let patch = build_patch(old, new)?;
  if has_null(&patch)
    {
    return None;
    }
  Some(patch)
  }

/// Builds the merge patch from one object to another.
fn build_patch(old: &Value, new: &Value) -> Option<Value>
  {
  match (old, new)
    {
    (Value::Object(before), Value::Object(after)) =>
      {
      let mut patch = Map::new();
      for key in before.keys()
        {
        if !after.contains_key(key)
          {
          return None;
          }
        }
      for (key, after_value) in after
        {
        match before.get(key)
          {
          Some(before_value) if before_value == after_value => {}
          Some(before_value) =>
            {
            patch.insert(key.clone(), build_patch(before_value, after_value)?);
            }
          None =>
            {
            patch.insert(key.clone(), after_value.clone());
            }
          }
        }
      Some(Value::Object(patch))
      }
    _ => Some(new.clone()),
    }
  }

/// Applies a JSON merge patch to a document (RFC 7386).
fn apply_merge(doc: &Value, patch: &Value) -> Value
  {
  let (Some(doc), Some(patch)) = (doc.as_object(), patch.as_object())
  else
    {
    return patch.clone();
    };
  let mut out = doc.clone();
  for (key, value) in patch
    {
    if value.is_null()
      {
      out.remove(key);
      }
    else if value.is_object() && out.get(key).is_some_and(|item| item.is_object())
      {
      let merged = apply_merge(&out[key], value);
      out.insert(key.clone(), merged);
      }
    else
      {
      out.insert(key.clone(), value.clone());
      }
    }
  Value::Object(out)
  }

/// Whether the value contains a `null` anywhere.
fn has_null(value: &Value) -> bool
  {
  match value
    {
    Value::Null => true,
    Value::Array(items) => items.iter().any(has_null),
    Value::Object(map) => map.values().any(has_null),
    _ => false,
    }
  }

/// Whether a hub event wakes a subscription of the method: metric events
/// only matter to the metrics and history streams.
fn subscription_wakes(method: &str, event: &Event) -> bool
  {
  match method
    {
    "vehicle.apps.list" => matches!(event, Event::Peers | Event::Presence(_)),
    // The stored notifications wake on the delivery event and again on the
    // writer's commit (SPEC §7.5, §26.14): the row the delivery event points
    // at is only queued then, and the commit is when the store can answer it.
    "vehicle.notifications.list" => matches!(event, Event::Notification { .. } | Event::History),
    "vehicle.command.get" => matches!(event, Event::CommandResult(_)),
    _ => true,
    }
  }

/// The stream filter of a `vehicle.metrics.list` subscription (SPEC §33.5):
/// the exact `names` when given, else the `prefix`, else everything. The
/// parameters were validated when the subscription was created.
fn metric_filter(params: &Value) -> Option<MetricFilter>
  {
  if let Some(text) = params.get("names").and_then(Value::as_str)
    {
    let names: std::collections::HashSet<String> = text.split(',').filter(|name| !name.is_empty()).map(str::to_string).collect();
    return Some(MetricFilter::Names(names));
    }
  params.get("prefix").and_then(Value::as_str).map(|prefix| MetricFilter::Prefix(prefix.to_string()))
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    apply_changes,
    diff_or_reset,
    subscription_wakes,
    Kind,
    };
  use ovms_core::Event;

  #[test]
  fn metric_events_do_not_wake_apps_notifications_or_the_command_monitor()
    {
    let metrics = Event::Metrics
      {
      set: Vec::new(),
      del: Vec::new(),
      source: ovms_core::Source::Server,
      };
    assert!(!subscription_wakes("vehicle.apps.list", &metrics));
    assert!(!subscription_wakes("vehicle.notifications.list", &metrics));
    assert!(!subscription_wakes("vehicle.command.get", &metrics));
    assert!(subscription_wakes("vehicle.apps.list", &Event::Peers));
    assert!(subscription_wakes("vehicle.metrics.list", &metrics));
    }

  /// SPEC §7.5, §26.14: the writer's commit wake re-reads the stored
  /// notifications (the delivery event raced the write queue), and no other
  /// list loses its own wake rule over it.
  #[test]
  fn the_history_commit_wakes_the_stored_notifications()
    {
    assert!(subscription_wakes("vehicle.notifications.list", &Event::History));
    assert!(subscription_wakes("vehicle.notifications.list", &Event::Notification
      {
      note: ovms_core::Notification
        {
        kind: ovms_core::NotifyKind::Alert,
        subtype: String::new(),
        text: "wake".to_string(),
        at: 0,
        id: String::new(),
        },
      source: ovms_core::Source::Mp,
      }));
    }

  use serde_json::json;

  #[test]
  fn applying_changes_matches_a_fresh_snapshot()
  {
  let mut state = 0_u64;
  let mut next = ||
    {
    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    state
    };
  let mut rows = Vec::new();
  for index in 0..6
    {
    rows.push(json!({"name": format!("m{index}"), "value": format!("{index}"), "stale": false}));
    }
  let mut snapshot = json!({"items": rows, "next_cursor": null});
  for _ in 0..40
    {
    let mut items = snapshot["items"].as_array().cloned().unwrap_or_default();
    match next() % 4
      {
      0 =>
        {
        let name = format!("n{}", next() % 20);
        if !items.iter().any(|item| item["name"] == name)
          {
          items.push(json!({"name": name, "value": format!("{}", next() % 50), "stale": false}));
          }
        }
      1 if !items.is_empty() =>
        {
        let index = (next() as usize) % items.len();
        items.remove(index);
        }
      2 if !items.is_empty() =>
        {
        let index = (next() as usize) % items.len();
        items[index]["value"] = json!(format!("{}", next() % 50));
        if next() % 5 == 0
          {
          items[index]["note"] = json!(null);
          }
        }
      _ =>
        {
        if let Some(item) = items.first_mut()
          {
          item["stale"] = json!(true);
          }
        }
      }
    items.sort_by(|left, right| left["name"].as_str().unwrap_or("").cmp(right["name"].as_str().unwrap_or("")));
    let fresh = json!({"items": items, "next_cursor": null});
    let changes = diff_or_reset(Kind::List("name"), &snapshot, &fresh);
    let applied = apply_changes(Kind::List("name"), &snapshot, &changes);
    assert_eq!(applied, fresh, "{changes:?}");
    snapshot = fresh;
    }
  let old = json!({"id": "DEMO", "name": "Car", "online": true});
  let newer = json!({"id": "DEMO", "name": "Car", "online": false});
  let changes = diff_or_reset(Kind::Document("vehicle"), &old, &newer);
  assert_eq!(apply_changes(Kind::Document("vehicle"), &old, &changes), newer);
  let with_null = json!({"id": "DEMO", "name": null, "online": false});
  let changes = diff_or_reset(Kind::Document("vehicle"), &newer, &with_null);
  assert!(changes[0]["replace"].get("row").is_some(), "{changes:?}");
  assert_eq!(apply_changes(Kind::Document("vehicle"), &newer, &changes), with_null);
  }
  }
