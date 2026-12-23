// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `GET /apiv2` on the MP ports. Hyper performs the RFC 6455 upgrade.
//! OVMS-X connects to `wss://<host>:<port>/apiv2` with no subprotocol
//! (`ovmsv2api.ts`) and sends `MP-A 1` as a text frame. Text and binary frames
//! are both accepted (`ApiV2.pm:366`). The server sends text frames.
//!
//! SPEC §8.1: an HTTP request on this port that is not a valid `/apiv2`
//! upgrade gets one error answer and the connection is closed (no
//! keep-alive), and the pre-upgrade phase runs under the one first-line
//! deadline that ends at the `101`.

use std::net::SocketAddr;
use std::sync::
  {
  atomic::
    {
    AtomicBool,
    AtomicUsize,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use axum::extract::
  {
  ws::
    {
    Message,
    WebSocket,
    WebSocketUpgrade,
    },
  Extension,
  };
use axum::http::
  {
  header::CONNECTION,
  StatusCode,
  };
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::
  {
  TokioIo,
  TokioTimer,
  };
use tokio::io::
  {
  AsyncRead,
  AsyncWrite,
  };
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::limits::SourcePermit;
use crate::log::warn_limited;
use crate::server::Shared;
use crate::session;

/// Per-connection metadata carried into the upgraded session: the peer
/// address, whether TLS wrapped the socket, and the pre-authentication
/// permit held until the first frame arrives.
struct Meta
  {
  peer: SocketAddr,
  tls: bool,
  preauth: Mutex<Option<SourcePermit>>,
  /// D28 (SPEC §8.1): the MP listener's pre-authentication pool counter,
  /// so the first-frame wait shrinks while the pool is more than half full.
  preauth_count: Arc<AtomicUsize>,
  }

/// Drive one accepted MP-port connection through the `/apiv2` upgrade:
/// hyper answers the HTTP phase (no keep-alive, SPEC §8.1), the axum router
/// upgrades `/apiv2`, and the pre-upgrade phase runs under one deadline
/// that ends at the `101`.
pub(crate) async fn serve<IO>(shared: Arc<Shared>, io: IO, peer: SocketAddr, tls: bool, preauth: SourcePermit, pre_upgrade: Duration, preauth_count: Arc<AtomicUsize>)
where
  IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
  {
  let meta = Arc::new(Meta
    {
    peer,
    tls,
    preauth: Mutex::new(Some(preauth)),
    preauth_count,
    });
  let shared_for_service = shared.clone();
  let router = Router::new().route("/apiv2", get(upgrade)).route("/apiv2/", get(upgrade)).layer(Extension(shared)).layer(Extension(meta));
  // Set as soon as the router answers `101`: from then on the connection is
  // a WebSocket and the pre-upgrade deadline no longer applies.
  let upgraded = Arc::new(AtomicBool::new(false));
  let flag = upgraded.clone();
  let service = service_fn(move |request: hyper::Request<Incoming>|
    {
    let router = router.clone();
    let flag = flag.clone();
    async move
      {
      let request = request.map(axum::body::Body::new);
      let response = router.oneshot(request).await.map_err(|err| match err {})?;
      // SPEC §8.1: no keep-alive on this port. A response that is not the
      // `101` is the one answer the connection gets; `Connection: close`
      // makes hyper shut it down after writing it.
      if response.status() != StatusCode::SWITCHING_PROTOCOLS
        {
        let (mut parts, body) = response.into_parts();
        parts.headers.append(CONNECTION, axum::http::HeaderValue::from_static("close"));
        return Ok::<_, std::convert::Infallible>(axum::response::Response::from_parts(parts, body));
        }
      flag.store(true, Ordering::Release);
      Ok::<_, std::convert::Infallible>(response)
      }
    });
  let limits = shared_for_service.config.load();
  let wait = Duration::from_secs(limits.limits.http_header_seconds);
  let header_limit = usize::try_from(limits.limits.http_header_bytes).unwrap_or(16 * 1024).max(8 * 1024);
  let mut builder = hyper::server::conn::http1::Builder::new();
  builder.timer(TokioTimer::new()).header_read_timeout(wait).max_buf_size(header_limit);
  let io = TokioIo::new(io);
  // SPEC §8.1: the whole pre-upgrade exchange runs under one deadline that
  // ends at the `101`. Once the flag is set the sleep branch is disabled, so
  // an upgraded WebSocket lives past the deadline. A non-upgrade connection
  // closes here even if hyper's own per-read timeouts have not expired.
  tokio::select!
    {
    result = builder.serve_connection(io, service).with_upgrades() =>
      {
      if let Err(err) = result
        {
        tracing::debug!(target: "v2", "apiv2 upgrade: {err}");
        }
      }
    _ = tokio::time::sleep(pre_upgrade), if !upgraded.load(Ordering::Acquire) =>
      {
      tracing::debug!(target: "v2", "apiv2 pre-upgrade deadline");
      }
    }
  }

/// The axum route: hand the socket to [`run`] once the RFC 6455 upgrade
/// completes, with the inbound frame cap from the live config.
async fn upgrade(ws: WebSocketUpgrade, Extension(shared): Extension<Arc<Shared>>, Extension(meta): Extension<Arc<Meta>>) -> impl IntoResponse
  {
  let inbound = usize::try_from(shared.config.load().limits.ws_inbound_bytes).unwrap_or(1024 * 1024);
  ws.max_message_size(inbound).max_frame_size(inbound).on_upgrade(move |socket| run(socket, shared, meta))
  }

/// The upgraded OVMS-X session: wait for the first `MP-A 1` frame under
/// the D28 deadline, then pump frames between the socket and the MP
/// session through two bounded queues until either side ends.
async fn run(mut socket: WebSocket, shared: Arc<Shared>, meta: Arc<Meta>)
  {
  let Some(preauth) = meta.preauth.lock().expect("preauth").take()
  else
    {
    return;
    };
  // D28 (SPEC §8.1): the first-frame wait is the MP first-line deadline,
  // shortened while the listener's pre-authentication pool is more than
  // half full (this connection's own permit is already held).
  let snapshot = shared.config.load();
  let held = meta.preauth_count.load(Ordering::Relaxed);
  let wait = Duration::from_secs(crate::limits::first_line_seconds(&snapshot, held, snapshot.limits.mp_first_line_seconds));
  drop(snapshot);
  let line_cap = usize::try_from(shared.config.load().limits.mp_line_bytes).unwrap_or(usize::MAX);
  let first = match tokio::time::timeout(wait, socket.recv()).await
    {
    Ok(Some(Ok(message))) => frame_text(message),
    _ =>
      {
      tracing::debug!(target: "v2", "apiv2 first frame timed out");
      return;
      }
    };
  let Some(first) = first
  else
    {
    return;
    };
  if first.len() > line_cap
    {
    tracing::debug!(target: "v2", "apiv2 first frame too long");
    return;
    };
  // One task used to both read the socket and write it. A full inbound queue
  // then waited on the session, and the session waited on the outbound queue:
  // the socket never closed. `try_send` closes that session when 32 frames are
  // already waiting, and the downlink send is bounded by the write timeout.
  let (in_tx, in_rx) = mpsc::channel::<String>(32);
  let (out_tx, mut out_rx) = mpsc::channel::<String>(32);
  let peer = meta.peer;
  let shared_write = shared.clone();
  let writer = tokio::spawn(async move
    {
    loop
      {
      tokio::select!
        {
        biased;
        line = out_rx.recv() =>
          {
          let Some(line) = line
          else
            {
            break;
            };
          let wait = Duration::from_secs(shared_write.config.load().limits.write_seconds);
          let send = socket.send(Message::Text(line.into()));
          match tokio::time::timeout(wait, send).await
            {
            Ok(Ok(())) =>
              {
              }
            _ =>
              {
              warn_limited("v2", &format!("write:{}", peer.ip()), "write timeout");
              break;
              }
            }
          }
        incoming = socket.recv() =>
          {
          match incoming
            {
            Some(Ok(message)) =>
              {
              let Some(text) = frame_text(message)
              else
                {
                continue;
                };
              if text.len() > line_cap
                {
                tracing::debug!(target: "v2", "apiv2 frame too long");
                break;
                }
              // SPEC §30 D3: one frame is not one line. A frame may carry
              // CR or LF, so it is split the way the TCP splitter would,
              // and each part goes to the session as its own line.
              let mut closed = false;
              for part in split_lines(&text)
                {
                if in_tx.try_send(part).is_err()
                  {
                  tracing::debug!(target: "v2", "apiv2 inbound queue full");
                  closed = true;
                  break;
                  }
                }
              if closed
                {
                break;
                }
              }
            _ => break,
            }
          }
        }
      }
    });
  session::serve_frames(shared, first, in_rx, out_tx, meta.peer, meta.tls, preauth).await;
  writer.abort();
  }

/// The text carried by a frame: text frames as-is, binary frames lossily
/// decoded (OVMS-X sends `MP-A 1` as text; `ApiV2.pm:366` accepted both).
fn frame_text(message: Message) -> Option<String>
  {
  match message
    {
    Message::Text(text) => Some(text.to_string()),
    Message::Binary(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
    _ => None,
    }
  }

/// The lines of one WebSocket frame, the way the TCP `LineBuffer` would read
/// them: split on LF, one trailing CR stripped, interior CR kept (SPEC §30
/// D3). An empty line stays an empty line, exactly as on TCP.
fn split_lines(text: &str) -> Vec<String>
  {
  text.split('\n').map(|part| part.strip_suffix('\r').unwrap_or(part).to_string()).collect()
  }
