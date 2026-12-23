// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Accept, cap, PROXY, TLS, then the protocol handler.

use std::net::SocketAddr;
use std::sync::
  {
  atomic::
    {
    AtomicUsize,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use ovms_core::
  {
  escape_peer_text,
  PrefixedIo,
  };
use ovms_http::
  {
  serve_connection,
  ClientSlot,
  ConnParts,
  };
use proxy_header::
  {
  ParseConfig,
  ProxyHeader,
  };
use tokio::io::AsyncReadExt;
use tokio::net::
  {
  TcpListener,
  TcpStream,
  };
use tokio::sync::watch;
use tokio::time::
  {
  timeout,
  timeout_at,
  Instant,
  };
use tokio_rustls::TlsAcceptor;
use tracing::Instrument;

use crate::config::Config;
use crate::limits::
  {
  counter,
  AddressRefuse,
  Permit,
  PreauthRefuse,
  SourcePermit,
  };
use crate::log::
  {
  scope,
  warn_limited,
  };
use crate::mp::
  {
  classify,
  log_text,
  read_first_line,
  LineError,
  };
use crate::net::Io;
use crate::server::
  {
  track_connection,
  track_shared,
  Bound,
  Shared,
  };

const PROXY_BYTES: usize = 65_536;

/// The pre-authentication admission: the per-listener cap first, then the
/// per-source cap (SPEC §14, SA-3). A connection over either cap is closed
/// at once, with one rate-limited WARN like the per-listener cap's. The
/// source address is the client after PROXY processing; on the HTTP
/// listeners, where `X-Forwarded-For` is per request, a trusted peer is not
/// counted against its own address.
fn preauth_admit(shared: &Arc<Shared>, preauth: &Arc<AtomicUsize>, component: &'static str, local: SocketAddr, ip: std::net::IpAddr) -> Option<SourcePermit>
  {
  let snapshot = shared.config.load();
  let listener_limit = usize::try_from(snapshot.limits.pre_auth_per_listener).unwrap_or(usize::MAX);
  let source_limit = usize::try_from(snapshot.limits.pre_auth_per_source).unwrap_or(usize::MAX);
  match shared.preauth_sources.try_acquire(preauth, listener_limit, source_limit, ip)
    {
    Ok(permit) => Some(permit),
    Err(PreauthRefuse::Listener) =>
      {
      warn_limited(component, &format!("pre-auth:{local}"), "pre-authentication cap");
      None
      }
    Err(PreauthRefuse::Source) =>
      {
      warn_limited(component, &format!("pre-auth-source:{}", crate::limits::address_prefix(ip)), "pre-authentication cap per source");
      None
      }
    }
  }


/// Which protocol family a listener serves; it picks the caps, the
/// keepalive policy, and the connection handler.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role
  {
  Mp,
  Http,
  Mqtt,
  }

/// One configured listener: its log name, component, role, TLS flag, caps,
/// and the address it bound.
struct Port
  {
  name: &'static str,
  component: &'static str,
  role: Role,
  tls: bool,
  cap: Arc<AtomicUsize>,
  preauth: Arc<AtomicUsize>,
  local: SocketAddr,
  }

/// The stream after PROXY parsing: untouched TCP, or TCP with the bytes
/// left over after the header replayed first.
enum Plain
  {
  Tcp(TcpStream),
  Replay(PrefixedIo<TcpStream>),
  }

/// Why a TLS wrap failed: the handshake overran its deadline, or the
/// peer spoke something that is not TLS.
enum TlsFail
  {
  Timeout,
  Protocol,
  }

/// Binds every configured listener — MP, HTTP, MQTT, and their TLS pairs
/// (SPEC §5) — each with its own accept loop. Returns the bound addresses.
pub(crate) async fn open_listeners(shared: &Arc<Shared>) -> Result<Bound, String>
  {
  let config = shared.config.load_full();
  let mut bound = Bound::default();
  if let Some(addr) = bind_port(shared, &config.v2.listen, "v2.listen", "v2", Role::Mp, false).await?
    {
    bound.mp = Some(addr);
    }
  if let Some(addr) = bind_port(shared, &config.v2.tls_listen, "v2.tls_listen", "v2", Role::Mp, true).await?
    {
    bound.mp_tls = Some(addr);
    }
  if let Some(addr) = bind_port(shared, &config.http.listen, "http.listen", "http", Role::Http, false).await?
    {
    bound.http = Some(addr);
    }
  if let Some(addr) = bind_port(shared, &config.http.tls_listen, "http.tls_listen", "http", Role::Http, true).await?
    {
    bound.https = Some(addr);
    shared.https_port.store(addr.port(), Ordering::Release);
    }
  if let Some(addr) = bind_port(shared, &config.mqtt.listen, "mqtt.listen", "mqtt", Role::Mqtt, false).await?
    {
    bound.mqtt = Some(addr);
    }
  if let Some(addr) = bind_port(shared, &config.mqtt.tls_listen, "mqtt.tls_listen", "mqtt", Role::Mqtt, true).await?
    {
    bound.mqtt_tls = Some(addr);
    }
  Ok(bound)
  }

/// Parses and binds one `listen` address and spawns its accept loop; an
/// empty address means the listener is off. Any bind failure fails the
/// start with an error naming the config key.
async fn bind_port(shared: &Arc<Shared>, text: &str, name: &'static str, component: &'static str, role: Role, tls: bool) -> Result<Option<SocketAddr>, String>
  {
  if text.is_empty()
    {
    return Ok(None);
    }
  let addr: SocketAddr = text.parse().map_err(|err| format!("{name}: {err}"))?;
  let listener = TcpListener::bind(addr).await.map_err(|err| format!("{name} {text}: {err}"))?;
  let local = listener.local_addr().map_err(|err| format!("{name}: {err}"))?;
  tracing::info!(target: "server", "listening {name} {local}");
  let port = Port
    {
    name,
    component,
    role,
    tls,
    cap: counter(),
    preauth: counter(),
    local,
    };
  let task_shared = Arc::clone(shared);
  let shutdown = task_shared.shutdown_tx.subscribe();
  let task = tokio::spawn(async move
    {
    scope(task_shared.local.clone(), accept_loop(listener, port, task_shared, shutdown)).await;
    });
  track_shared(shared, task);
  Ok(Some(local))
  }

/// Accepts until shutdown, admitting each connection; a shutdown wins over
/// a pending accept, and accept errors are retried after a short backoff.
async fn accept_loop(listener: TcpListener, port: Port, shared: Arc<Shared>, mut shutdown: watch::Receiver<bool>)
  {
  loop
    {
    tokio::select!
      {
      biased;
      changed = shutdown.changed() =>
        {
        if changed.is_err() || *shutdown.borrow()
          {
          break;
          }
        }
      accepted = listener.accept() =>
        {
        match accepted
          {
          Ok((stream, peer)) => admit(stream, peer, &port, &shared),
          Err(err) =>
            {
            if *shutdown.borrow()
              {
              break;
              }
            warn_limited("server", &format!("accept:{}", port.name), &format!("accept {}: {err}", port.name));
            tokio::time::sleep(Duration::from_millis(50)).await;
            }
          }
        }
      }
    }
  }

/// The MP and HTTP accept path, on the socket's own task: keepalive and
/// TCP_NODELAY, the per-listener cap (SPEC §14), then the connection task
/// that runs PROXY, TLS, and the protocol handler.
fn admit(stream: TcpStream, peer: SocketAddr, port: &Port, shared: &Arc<Shared>)
  {
  let _ = stream.set_nodelay(true);
  // SPEC §8.1 (ApiV2.pm:86-96,122-125): every plain and TLS TCP socket of
  // the MP and MQTT listeners gets SO_KEEPALIVE, idle 240 s, interval
  // 240 s, 9 probes, next to TCP_NODELAY. A dead cellular link is then
  // found in about 40 minutes at worst, before a NAT forgets the flow.
  if matches!(port.role, Role::Mp | Role::Mqtt)
    {
    apply_keepalive(&stream);
    }
  if port.role == Role::Mqtt
    {
    admit_mqtt(stream, peer, port, shared);
    return;
    }
  let limit = cap_limit(&shared.config.load_full(), port.role);
  let Some(permit) = Permit::try_acquire(&port.cap, limit)
  else
    {
    let key = format!("listener:{}:{}", port.name, port.local);
    warn_limited(port.component, &key, "connection cap");
    return;
    };
  shared.inflight.fetch_add(1, Ordering::AcqRel);
  let inflight = Arc::clone(&shared.inflight);
  let kind = match port.role
    {
    Role::Mp => Arc::clone(&shared.mp_live),
    Role::Http => Arc::clone(&shared.http_live),
    Role::Mqtt => Arc::clone(&shared.mqtt.connections()),
    };
  kind.fetch_add(1, Ordering::AcqRel);
  let opened = Opened
    {
    shared: Arc::clone(shared),
    id: shared.ids.fetch_add(1, Ordering::Relaxed) + 1,
    peer,
    local: port.local,
    tls: port.tls,
    preauth: Arc::clone(&port.preauth),
    stream,
    };
  let role = port.role;
  let logged = opened.shared.local.clone();
  let conn = conn_text(opened.id, peer, match role
    {
    Role::Mp => "mp",
    Role::Http => "http",
    Role::Mqtt =>
      {
      if port.tls
        {
        "mqtts"
        }
      else
        {
        "mqtt"
        }
      }
    });
  let task = tokio::spawn(async move
    {
    let _flight = Flight
      {
      all: inflight,
      kind,
      };
    let _permit = permit;
    scope(logged, connection(role, opened)).await;
    });
  track_connection(shared, task, conn);
  }

/// The MQTT accept path. MQTT takes the broker's own slot cap instead of
/// the shared per-listener cap, then runs the MQTT connection task.
fn admit_mqtt(stream: TcpStream, peer: SocketAddr, port: &Port, shared: &Arc<Shared>)
  {
  let Some(slot) = shared.mqtt.acquire()
  else
    {
    warn_limited("mqtt", &format!("listener:{}", port.local), "connection cap");
    return;
    };
  shared.inflight.fetch_add(1, Ordering::AcqRel);
  let inflight = Arc::clone(&shared.inflight);
  let id = shared.ids.fetch_add(1, Ordering::Relaxed) + 1;
  let opened = Opened
    {
    shared: Arc::clone(shared),
    id,
    peer,
    local: port.local,
    tls: port.tls,
    preauth: Arc::clone(&port.preauth),
    stream,
    };
  let proto = if port.tls { "mqtts" } else { "mqtt" };
  let conn = conn_text(id, peer, proto);
  let logged = shared.local.clone();
  let task = tokio::spawn(async move
    {
    let _slot = slot;
    let _inflight = InflightGuard(inflight);
    scope(logged, mqtt_connection(opened)).await;
    });
  track_connection(shared, task, conn);
  }

/// Per-MQTT-connection: the (shrinkable) CONNECT wait covers PROXY, then
/// the per-address caps, pre-auth admission (SPEC §14), TLS wrap, and the
/// broker.
async fn mqtt_connection(opened: Opened)
  {
  let Opened { shared, id, peer, local, tls, preauth, stream } = opened;
  let proto = if tls { "mqtts" } else { "mqtt" };
  let opened = conn_text(id, peer, proto);
  let span = tracing::info_span!(target: "mqtt", "connection", conn = opened.as_str(), user = "", authenticated = false);
  async move
    {
    // D28 (SPEC §8.1): the MQTT CONNECT wait shrinks while the listener's
    // pre-authentication pool is more than half full. This connection
    // holds no permit yet.
    let snapshot = shared.config.load();
    let held = preauth.load(Ordering::Relaxed);
    let wait = Duration::from_secs(crate::limits::first_line_seconds(&snapshot, held, snapshot.limits.mqtt_connect_seconds).max(1));
    let trusted = shared.config.load().trusted().iter().any(|cidr| cidr.contains(peer.ip()));
    let (plain, client) = match take_proxy(stream, peer, trusted, wait).await
      {
      Ok(ready) => ready,
      Err(()) => return,
      };
    tracing::Span::current().record("conn", conn_text(id, client, proto).as_str());
    let address = match shared.addresses.try_acquire(client.ip())
      {
      Ok(address) => address,
      Err(AddressRefuse::Rate) =>
        {
        warn_limited("mqtt", &format!("address-rate:{}", crate::limits::address_prefix(client.ip())), "per-address rate");
        return;
        }
      Err(AddressRefuse::Concurrent) =>
        {
        warn_limited("mqtt", &format!("address-cap:{}", crate::limits::address_prefix(client.ip())), "per-address cap");
        return;
        }
      };
    let Some(mut held) = preauth_admit(&shared, &preauth, "mqtt", local, client.ip())
    else
      {
      return;
      };
    let io = match wrap_tls(&shared, plain, tls, Role::Mqtt).await
      {
      Ok(io) => io,
      Err(_) => return,
      };
    shared.mqtt.serve(io, local, client, tls, Some(Box::new(move || held.release()))).await;
    drop(address);
    }
  .instrument(span)
  .await;
  }

/// Drops one inflight-connection count when the guard leaves scope.
struct InflightGuard(Arc<AtomicUsize>);

impl Drop for InflightGuard
  {
  /// Drops the one inflight count.
  fn drop(&mut self)
    {
    self.0.fetch_sub(1, Ordering::AcqRel);
    }
  }

/// Drops the process-wide and per-kind live counts when the connection
/// task's scope ends.
struct Flight
  {
  all: Arc<AtomicUsize>,
  kind: Arc<AtomicUsize>,
  }

impl Drop for Flight
  {
  /// Drops both counts, all and kind.
  fn drop(&mut self)
    {
    self.all.fetch_sub(1, Ordering::AcqRel);
    self.kind.fetch_sub(1, Ordering::AcqRel);
    }
  }

/// Everything an accepted connection carries into its handler task.
struct Opened
  {
  shared: Arc<Shared>,
  id: u64,
  peer: SocketAddr,
  local: SocketAddr,
  tls: bool,
  preauth: Arc<AtomicUsize>,
  stream: TcpStream,
  }

/// Dispatches an admitted connection to its role's handler.
async fn connection(role: Role, opened: Opened)
  {
  match role
    {
    Role::Mp => mp_connection(opened).await,
    Role::Http => http_connection(opened).await,
    Role::Mqtt => {}
    }
  }

/// Per-MP-connection: PROXY (under the first-line deadline, D28), the
/// per-address caps, pre-auth admission, TLS wrap, then the first line —
/// which routes to the MP session or the /apiv2 upgrade (SPEC §8.1).
async fn mp_connection(opened: Opened)
  {
  let Opened { shared, id, peer, local, tls, preauth, stream } = opened;
  let opened = conn_text(id, peer, "mp");
    let span = tracing::info_span!(target: "v2", "connection", conn = opened.as_str(), vehicle = tracing::field::Empty, user = tracing::field::Empty, authenticated = false);
  async move
    {
    // D28 (SPEC §8.1): the first-line deadline also covers the PROXY
    // header, and shrinks while the listener's pre-authentication pool is
    // more than half full. This connection holds no permit yet.
    let snapshot = shared.config.load();
    let held = preauth.load(Ordering::Relaxed);
    let wait = Duration::from_secs(crate::limits::first_line_seconds(&snapshot, held, snapshot.limits.mp_first_line_seconds));
    let trusted = shared.config.load().trusted().iter().any(|cidr| cidr.contains(peer.ip()));
    let (plain, client) = match take_proxy(stream, peer, trusted, wait).await
      {
      Ok(ready) => ready,
      Err(()) =>
        {
        tracing::debug!(target: "v2", "proxy header rejected");
        return;
        }
      };
    tracing::Span::current().record("conn", conn_text(id, client, "mp").as_str());
    let slot = match shared.addresses.try_acquire(client.ip())
      {
      Ok(slot) => slot,
      Err(AddressRefuse::Rate) =>
        {
        warn_limited("v2", &format!("address-rate:{}", crate::limits::address_prefix(client.ip())), "per-address rate");
        return;
        }
      Err(AddressRefuse::Concurrent) =>
        {
        warn_limited("v2", &format!("address-cap:{}", crate::limits::address_prefix(client.ip())), "per-address cap");
        return;
        }
      };
    let Some(held) = preauth_admit(&shared, &preauth, "v2", local, client.ip())
    else
      {
      return;
      };
    let io = match wrap_tls(&shared, plain, tls, Role::Mp).await
      {
      Ok(io) => io,
      Err(_) => return,
      };
    tracing::debug!(target: "v2", "accepted");
    let max = usize::try_from(shared.config.load().limits.mp_line_bytes).unwrap_or(usize::MAX);
    // D28 (SPEC §8.1): the first-line wait, shortened while the listener's
    // pre-authentication pool is more than half full (this connection's
    // own permit is already held).
    let snapshot = shared.config.load();
    let pool_held = preauth.load(Ordering::Relaxed);
    let wait = Duration::from_secs(crate::limits::first_line_seconds(&snapshot, pool_held, snapshot.limits.mp_first_line_seconds));
    drop(snapshot);
    // SPEC §8.1: on /apiv2 the first-line deadline covers the whole
    // pre-upgrade exchange, up to the 101. The clock starts here, before
    // the first line is read, and the remainder is what the upgrade phase
    // gets.
    let first_line_started = std::time::Instant::now();
    match read_first_line(io, max, wait).await
      {
      Ok(head) =>
        {
        let text = String::from_utf8_lossy(&head.line);
        let kind = classify(text.trim_end_matches(['\r', '\n']));
        tracing::Span::current().record("conn", conn_text(id, client, kind).as_str());
        let message = log_text(&head.line);
        tracing::debug!(target: "v2", "{message}");
        let line = String::from_utf8_lossy(&head.line).trim_end_matches(['\r', '\n']).to_string();
        if kind == "mp-ws"
          {
          // The remaining share of the one pre-upgrade deadline. A client
          // that spent nearly all of it on the first line still gets a
          // floor of 1 s for the header exchange.
          let spent = first_line_started.elapsed();
          let remaining = wait.saturating_sub(spent).max(Duration::from_secs(1));
          crate::apiv2::serve(shared.clone(), head.replay(), client, tls, held, remaining, Arc::clone(&preauth)).await;
          }
        else
          {
          crate::session::serve(shared.clone(), head.rest, line, client, tls, held).await;
          }
        drop(slot);
        }
      Err(LineError::Timeout) => tracing::debug!(target: "v2", "mp first line timed out"),
      Err(LineError::TooLong) => tracing::debug!(target: "v2", "mp first line too long"),
      Err(LineError::Eof) => tracing::debug!(target: "v2", "mp first line closed"),
      Err(LineError::Io(err)) => tracing::warn!(target: "v2", "mp first line: {err}"),
      }
    }
    .instrument(span)
    .await;
  }

/// Per-HTTP-connection: the per-address caps, pre-auth admission, TLS wrap,
/// then the Axum app via `ovms-http`.
async fn http_connection(opened: Opened)
  {
  let Opened { shared, id, peer, local, tls, preauth, stream } = opened;
  let opened = conn_text(id, peer, "http");
  let span = tracing::info_span!(target: "http", "connection", conn = opened.as_str());
  async move
    {
    let slot = match shared.addresses.try_acquire(peer.ip())
      {
      Ok(slot) => slot,
      Err(AddressRefuse::Rate) =>
        {
        warn_limited("http", &format!("address-rate:{}", crate::limits::address_prefix(peer.ip())), "per-address rate");
        return;
        }
      Err(AddressRefuse::Concurrent) =>
        {
        warn_limited("http", &format!("address-cap:{}", crate::limits::address_prefix(peer.ip())), "per-address cap");
        return;
        }
      };
    let Some(mut preauth_permit) = preauth_admit(&shared, &preauth, "http", local, peer.ip())
    else
      {
      return;
      };
    let io = match wrap_tls(&shared, Plain::Tcp(stream), tls, Role::Http).await
      {
      Ok(io) => io,
      Err(_) => return,
      };
    tracing::debug!(target: "http", "accepted");
    let snapshot = shared.config.load();
    // D28 (SPEC §8.1): the header wait shrinks while the listener's
    // pre-authentication pool is more than half full (this connection's
    // own permit is already held).
    let held = preauth.load(Ordering::Relaxed);
    let header_timeout = Duration::from_secs(crate::limits::first_line_seconds(&snapshot, held, snapshot.limits.http_header_seconds));
    let header_limit = usize::try_from(snapshot.limits.http_header_bytes).unwrap_or(usize::MAX);
    let write_timeout = Duration::from_secs(snapshot.limits.write_seconds);
    drop(snapshot);
    let app = if tls
      {
      shared.https.clone()
      }
    else
      {
      shared.http.clone()
      };
    // SPEC section 26.1: the discussion routes join the HTTP app when the
    // `support` or `forum` feature is built. A default build has neither.
    #[cfg(any(feature = "support", feature = "forum"))]
    let app = crate::discuss::mount(app, &shared, shared.services(), tls);
    let slot: Arc<dyn ClientSlot> = slot.into_arc();
    let meta = Arc::new(ConnParts
      {
      id,
      proto: "http",
      peer,
      local,
      slot,
      });
    let release_preauth = move || preauth_permit.release();
    if let Err(err) = serve_connection(io, &app, meta, header_timeout, header_limit, write_timeout, release_preauth).await
      {
      tracing::debug!(target: "http", "connection closed: {err}");
      }
    }
    .instrument(span)
    .await;
  }

/// On a trusted peer, reads until a PROXY header parses — bounded by the
/// `wait` deadline and `PROXY_BYTES` — and returns the proxied client
/// address with any remaining bytes replayed first. An untrusted peer (or
/// a non-PROXY first byte) passes through with its real address.
async fn take_proxy(mut stream: TcpStream, peer: SocketAddr, trusted: bool, wait: Duration) -> Result<(Plain, SocketAddr), ()>
  {
  if !trusted
    {
    return Ok((Plain::Tcp(stream), peer));
    }
  let mut buf = Vec::new();
  let deadline = Instant::now() + wait;
  loop
    {
    match ProxyHeader::parse(&buf, ParseConfig::default())
      {
      Ok((header, consumed)) =>
        {
        let addr = header.proxied_address().map(|item| item.source).unwrap_or(peer);
        let rest = buf.split_off(consumed);
        return Ok((Plain::Replay(PrefixedIo::new(rest, stream)), addr));
        }
      Err(proxy_header::Error::BufferTooShort) =>
        {
        if buf.len() >= PROXY_BYTES
          {
          return Err(());
          }
        let mut tmp = [0u8; 256];
        let read = match timeout_at(deadline, stream.read(&mut tmp)).await
          {
          Ok(Ok(0)) | Err(_) => return Err(()),
          Ok(Ok(n)) => n,
          Ok(Err(_)) => return Err(()),
          };
        buf.extend_from_slice(&tmp[..read]);
        }
      Err(_) => return Ok((Plain::Replay(PrefixedIo::new(buf, stream)), peer)),
      }
    }
  }

/// Wraps the plain stream in TLS when the listener is a TLS one, under the
/// configured handshake deadline; a TLS listener with no certificate is a
/// server bug, not a peer failure.
async fn wrap_tls(shared: &Shared, plain: Plain, tls: bool, role: Role) -> Result<Io, TlsFail>
  {
  if !tls
    {
    return Ok(match plain
      {
      Plain::Tcp(io) => Io::Tcp(io),
      Plain::Replay(io) => Io::Replay(io),
      });
    }
  let Some(acceptor) = shared.acceptor.clone()
  else
    {
    tracing::error!(target: "server", "tls listener has no certificate");
    return Err(TlsFail::Protocol);
    };
  let seconds = shared.config.load().limits.tls_handshake_seconds;
  let result = handshake(&acceptor, plain, seconds).await;
  if matches!(result, Err(TlsFail::Timeout))
    {
    match role
      {
      Role::Http => tracing::warn!(target: "http", "tls handshake timed out"),
      Role::Mp => tracing::warn!(target: "v2", "tls handshake timed out"),
      Role::Mqtt => tracing::warn!(target: "mqtt", "tls handshake timed out"),
      }
    }
  result
  }

/// One TLS handshake with its timeout, keeping the replayed prefix when
/// the plain stream had one.
async fn handshake(acceptor: &TlsAcceptor, plain: Plain, seconds: u64) -> Result<Io, TlsFail>
  {
  let wait = Duration::from_secs(seconds);
  match plain
    {
    Plain::Tcp(io) => match timeout(wait, acceptor.accept(io)).await
      {
      Ok(Ok(io)) => Ok(Io::Tls(io)),
      Ok(Err(_)) => Err(TlsFail::Protocol),
      Err(_) => Err(TlsFail::Timeout),
      },
    Plain::Replay(io) => match timeout(wait, acceptor.accept(io)).await
      {
      Ok(Ok(io)) => Ok(Io::TlsReplay(io)),
      Ok(Err(_)) => Err(TlsFail::Protocol),
      Err(_) => Err(TlsFail::Timeout),
      },
    }
  }

/// The per-listener connection cap for a role, from the live config.
fn cap_limit(config: &Config, role: Role) -> usize
  {
  let value = match role
    {
    Role::Mp => config.limits.mp_connections,
    Role::Http => config.limits.http_connections,
    Role::Mqtt => config.limits.mqtt_connections,
    };
  usize::try_from(value).unwrap_or(usize::MAX)
  }

/// The log label for a connection: `#id@peer/proto`, with the peer escaped.
fn conn_text(id: u64, peer: SocketAddr, proto: &str) -> String
  {
  format!("#{id}@{}/{proto}", escape_peer_text(&peer.to_string()))
  }

/// The keep-alive numbers of `ApiV2.pm:86-96` (SPEC §8.1): idle 240 s,
/// interval 240 s, 9 probes.
fn keepalive_settings() -> (u64, u64, u32)
  {
  (240, 240, 9)
  }

/// `SO_KEEPALIVE` with Perl's numbers on one accepted socket. `with_time`
/// and `with_interval` are refused by the platforms that have no such
/// socket option; a refusal is not a connection failure, so it is ignored.
fn apply_keepalive(stream: &TcpStream)
  {
  let (idle, interval, retries) = keepalive_settings();
  let keepalive = tcp_keepalive(idle, interval, retries);
  let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive);
  }

/// The keepalive settings for this platform. `with_retries` exists only on
/// Linux and Fuchsia; the other variant drops it.
#[cfg(any(target_os = "linux", target_os = "fuchsia"))]
fn tcp_keepalive(idle: u64, interval: u64, retries: u32) -> socket2::TcpKeepalive
  {
  socket2::TcpKeepalive::new().with_time(Duration::from_secs(idle)).with_interval(Duration::from_secs(interval)).with_retries(retries)
  }

/// The same settings without `with_retries`, which the other platforms
/// have no socket option for.
#[cfg(not(any(target_os = "linux", target_os = "fuchsia")))]
fn tcp_keepalive(idle: u64, interval: u64, retries: u32) -> socket2::TcpKeepalive
  {
  let _ = retries;
  socket2::TcpKeepalive::new().with_time(Duration::from_secs(idle)).with_interval(Duration::from_secs(interval))
  }

#[cfg(test)]
mod keepalive
  {
  use super::keepalive_settings;

  /// SPEC §8.1 (`ApiV2.pm:90-96`): SO_KEEPALIVE idle 240 s, interval
  /// 240 s, 9 probes, on every MP and MQTT socket.
  #[test]
  fn keepalive_as_perl()
    {
    assert_eq!(keepalive_settings(), (240, 240, 9));
    }
  }
