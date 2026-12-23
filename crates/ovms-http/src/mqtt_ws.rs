// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `GET /mqtt` on the HTTP listeners. SPEC §5 and §8.2.
//!
//! axum completes the RFC 6455 upgrade. This module turns binary frames into
//! the byte stream `Broker::serve` already passes to `Dispatcher`. rmqtt's
//! `ws` feature stays off. The pipe is `tokio::io::duplex`: each binary
//! payload is appended on the read side, and each write is one binary frame.
//! A packet may span frames, and one frame may hold several packets.

use std::future::Future;
use std::io;
use std::net::
  {
  IpAddr,
  SocketAddr,
  };
use std::pin::Pin;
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
use std::task::
  {
  Context,
  Poll,
  };

use axum::body::Bytes;
use axum::extract::ws::
  {
  CloseFrame,
  Message,
  Utf8Bytes,
  WebSocket,
  WebSocketUpgrade,
  };
use axum::extract::FromRequestParts;
use axum::response::Response;
use http::
  {
  header,
  HeaderMap,
  };
use ovms_auth::origin_matches;
use tokio::io::
  {
  AsyncRead,
  AsyncReadExt,
  AsyncWrite,
  AsyncWriteExt,
  ReadBuf,
  };
use crate::problem::
  {
  forbidden,
  unavailable,
  validation,
  };
use crate::router::
  {
  problem_response,
  ClientIp,
  ConnParts,
  HttpSettings,
  };
use crate::serve::PreauthGate;
use crate::state::HttpServices;

/// SPEC §14 packet maximum.
const MAX_PACKET: usize = 256 * 1024;
/// Room past that maximum so a full packet is not cut by a short header.
const FRAMING_SLACK: usize = 64;
/// A binary payload above this is closed with 1009.
pub const MAX_MESSAGE: usize = MAX_PACKET + FRAMING_SLACK;
/// Large enough to receive one byte over the cap and answer 1009 ourselves.
const ACCEPT_MESSAGE: usize = MAX_MESSAGE + 64 * 1024;

const SUBPROTOCOL: &str = "mqtt";

/// Why the broker did not take the socket.
#[derive(Clone, Copy)]
pub enum MqttAdmit
  {
  Full,
  Down,
  }

type Session = Pin<Box<dyn Future<Output = ()> + Send>>;

pub struct MqttReady
  {
  pub run: Box<dyn FnOnce(SharedIo, String) -> Session + Send>,
  }

type Hook = Arc<dyn Fn(SocketAddr, SocketAddr, bool, Option<Box<dyn FnOnce() + Send>>) -> Result<MqttReady, MqttAdmit> + Send + Sync>;

/// Installed by the process once the broker exists. Clones share the slot.
#[derive(Clone)]
pub struct MqttHand
  {
  inner: Arc<Mutex<Option<Hook>>>,
  }

impl MqttHand
  {
  /// A hand with nothing installed; `admit` answers `Down` until `install`.
  pub fn new() -> Self
    {
    Self
      {
      inner: Arc::new(Mutex::new(None)),
      }
    }

  /// Installs the broker's accept hook (once, at server start); a later
  /// call replaces the previous one.
  pub fn install<F>(&self, hook: F)
  where
    F: Fn(SocketAddr, SocketAddr, bool, Option<Box<dyn FnOnce() + Send>>) -> Result<MqttReady, MqttAdmit> + Send + Sync + 'static,
    {
    *self.inner.lock().expect("mqtt hand") = Some(Arc::new(hook));
    }

  /// Asks the hook to take the connection; `Full` at the broker's limit,
  /// `Down` when no broker is installed.
  fn admit(&self, local: SocketAddr, remote: SocketAddr, tls: bool, release: Option<Box<dyn FnOnce() + Send>>) -> Result<MqttReady, MqttAdmit>
    {
    let hook = self.inner.lock().expect("mqtt hand").clone();
    let Some(hook) = hook
    else
      {
      return Err(MqttAdmit::Down);
      };
    hook(local, remote, tls, release)
    }
  }

impl Default for MqttHand
  {
  /// A hand with nothing installed.
  fn default() -> Self
    {
    Self::new()
    }
  }

trait ByteIo: AsyncRead + AsyncWrite + Send {}

impl<T> ByteIo for T where T: AsyncRead + AsyncWrite + Send {}

/// One `AsyncRead` + `AsyncWrite` the broker can own.
pub struct SharedIo
  {
  inner: Pin<Box<dyn ByteIo>>,
  }

impl SharedIo
  {
  /// Boxes any async read+write the broker can own.
  fn new<T>(io: T) -> Self
  where
    T: AsyncRead + AsyncWrite + Send + 'static,
    {
    Self
      {
      inner: Box::pin(io),
      }
    }
  }

impl AsyncRead for SharedIo
  {
  /// Reads the bytes the pump wrote into the duplex.
  fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>>
    {
    self.get_mut().inner.as_mut().poll_read(cx, buf)
    }
  }

impl AsyncWrite for SharedIo
  {
  /// Writes the broker's bytes for the pump to frame.
  fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>
    {
    self.get_mut().inner.as_mut().poll_write(cx, buf)
    }

  /// Flushes the duplex write side.
  fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    self.get_mut().inner.as_mut().poll_flush(cx)
    }

  /// Shuts the duplex write side down, ending the broker's stream.
  fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    self.get_mut().inner.as_mut().poll_shutdown(cx)
    }
  }

struct WsHold
  {
  count: Arc<AtomicUsize>,
  held: bool,
  }

impl WsHold
  {
  /// Takes one slot of the connection limit; `held` is false when the
  /// limit was already full (the slot is given straight back).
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

impl Drop for WsHold
  {
  /// Gives the connection slot back when the upgrade did not hold it.
  fn drop(&mut self)
    {
    if self.held
      {
      self.count.fetch_sub(1, Ordering::Relaxed);
      }
    }
  }

/// The `GET /mqtt` upgrade (SPEC §5, §8.2): version and subprotocol checks,
/// the Origin check, the MQTT connection limit, then the axum upgrade. The
/// upgraded socket is pumped onto a duplex pair the broker owns as one
/// plain byte stream.
pub(crate) async fn upgrade(settings: Arc<dyn HttpSettings>, services: HttpServices, tls: bool, mut request: axum::extract::Request) -> Response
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
  if !offers_mqtt(&headers)
    {
    return problem_response(validation("", "The subprotocol mqtt is required."), None);
    }
  let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost");
  let scheme = if tls { "https" } else { "http" };
  if let Some(origin) = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok())
    && !origin_matches(origin, &snap.public_url, scheme, host)
    {
    return problem_response(forbidden("forbidden", "The Origin header does not match this server."), None);
    }
  let hold = WsHold::enter(&services.mqtt, snap.mqtt_connections);
  if !hold.held
    {
    return problem_response(unavailable("The MQTT connection limit was reached."), None);
    }
  let parts = request.extensions().get::<Arc<ConnParts>>().cloned();
  let Some(parts) = parts
  else
    {
    return problem_response(unavailable("MQTT is not available."), None);
    };
  let ip = request.extensions().get::<ClientIp>().map(|item| item.0).unwrap_or_else(|| parts.peer.ip());
  let remote = client_addr(&parts, ip);
  let proto = if tls { "mqtt-wss" } else { "mqtt-ws" };
  let conn = format!("#{}@{remote}/{proto}", parts.id);
  let preauth = request.extensions_mut().remove::<PreauthGate>();
  let release = preauth.map(|gate| Box::new(move || gate.release()) as Box<dyn FnOnce() + Send>);
  let ready = match services.mqtt_hand.admit(parts.local, remote, tls, release)
    {
    Ok(ready) => ready,
    Err(MqttAdmit::Full) => return problem_response(unavailable("The MQTT connection limit was reached."), None),
    Err(MqttAdmit::Down) => return problem_response(unavailable("MQTT is not available."), None),
    };
  let (mut http_parts, body) = request.into_parts();
  let upgraded = match WebSocketUpgrade::from_request_parts(&mut http_parts, &()).await
    {
    Ok(upgraded) => upgraded,
    Err(_rejection) => return problem_response(validation("", "The WebSocket upgrade headers are not valid."), None),
    };
  let _ = body;
  let mut response = upgraded
    .protocols([SUBPROTOCOL])
    .max_message_size(ACCEPT_MESSAGE)
    .max_frame_size(ACCEPT_MESSAGE)
    .on_upgrade(move |socket| async move
      {
      let _hold = hold;
      let (mqtt_read, pump_write) = tokio::io::duplex(MAX_MESSAGE);
      let (pump_read, mqtt_write) = tokio::io::duplex(MAX_MESSAGE);
      let io = SharedIo::new(tokio::io::join(mqtt_read, mqtt_write));
      tokio::spawn(pump(socket, pump_read, pump_write));
      (ready.run)(io, conn).await;
      });
  if response.headers().get(header::SEC_WEBSOCKET_PROTOCOL).is_none()
    {
    response.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, header::HeaderValue::from_static(SUBPROTOCOL));
    }
  response
  }

/// The remote socket address: the forwarded client IP with the direct
/// peer's port, or the peer itself when nothing was forwarded.
fn client_addr(parts: &ConnParts, ip: IpAddr) -> SocketAddr
  {
  if ip == parts.peer.ip()
    {
    parts.peer
    }
  else
    {
    SocketAddr::new(ip, parts.peer.port())
    }
  }

/// The `Sec-WebSocket-Version` the client asked for.
fn version_header(headers: &HeaderMap) -> Option<&str>
  {
  headers.get(header::SEC_WEBSOCKET_VERSION).and_then(|value| value.to_str().ok())
  }

/// Whether any offered subprotocol is `mqtt`.
fn offers_mqtt(headers: &HeaderMap) -> bool
  {
  headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter().filter_map(|value| value.to_str().ok()).flat_map(|value| value.split(',')).any(|item| item.trim() == SUBPROTOCOL)
  }

/// A close frame with the code and an empty reason.
fn close_frame(code: u16) -> Message
  {
  Message::Close(Some(CloseFrame
    {
    code,
    reason: Utf8Bytes::from_static(""),
    }))
  }

/// Whether the axum error says the WebSocket message was over the cap.
fn too_long(err: &impl ToString) -> bool
  {
  err.to_string().to_ascii_lowercase().contains("message too long")
  }

/// Moves bytes both ways between the WebSocket and the duplex pair until
/// either side ends: binary payloads in, binary frames out; text frames
/// close with 1003, oversized ones with 1009.
async fn pump<R, W>(mut socket: WebSocket, mut from_mqtt: R, mut to_mqtt: W)
where
  R: AsyncRead + Unpin,
  W: AsyncWrite + Unpin,
  {
  let mut buf = vec![0u8; 16 * 1024];
  loop
    {
    tokio::select!
      {
      msg = socket.recv() =>
        {
        match msg
          {
          Some(Ok(Message::Binary(bytes))) =>
            {
            if bytes.len() > MAX_MESSAGE
              {
              let _ = socket.send(close_frame(1009)).await;
              break;
              }
            if to_mqtt.write_all(&bytes).await.is_err()
              {
              break;
              }
            }
          Some(Ok(Message::Text(_))) =>
            {
            let _ = socket.send(close_frame(1003)).await;
            break;
            }
          Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) =>
            {
            }
          Some(Err(err)) if too_long(&err) =>
            {
            let _ = socket.send(close_frame(1009)).await;
            break;
            }
          _ => break,
          }
        }
      read = from_mqtt.read(&mut buf) =>
        {
        match read
          {
          Ok(0) | Err(_) =>
            {
            let _ = socket.send(close_frame(1000)).await;
            break;
            }
          Ok(n) =>
            {
            if socket.send(Message::Binary(Bytes::copy_from_slice(&buf[..n]))).await.is_err()
              {
              break;
              }
            }
          }
        }
      }
    }
  }
