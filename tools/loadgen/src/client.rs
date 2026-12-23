// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MP clients, scheme 0, real crypto — the same wire pattern as
//! `crates/ovms-server-x/tests/mp_session.rs` (`connect`, `Link`,
//! `scheme0`).
//!
//! A module logs in `MP-C 0 <client token> <digest_b64(password, token)>
//! <vehicle>`; an app logs in `MP-A 0 <client token>
//! <digest_b64(vehicle password, token)> <vehicle>` — the app
//! authenticates with the vehicle's password, exactly like the module
//! (`crates/ovms-server-x/src/session.rs`, `FirstKind::App` in `scheme0`).
//! Both read `MP-S 0 <server token> …` and then speak on the RC4 channel
//! `Channel::encrypted(password, server_token, client_token)`.

use ovms_v2::
  {
  digest_b64,
  Channel,
  };
use rand::
  {
  distributions::Alphanumeric,
  Rng,
  };
use std::
  {
  sync::atomic::
    {
    AtomicU64,
    Ordering,
    },
  time::Duration,
  };
use tokio::
  {
  io::
    {
    AsyncBufReadExt,
    AsyncWriteExt,
    BufReader,
    },
  net::
    {
    tcp::
      {
      OwnedReadHalf,
      OwnedWriteHalf,
      },
    TcpStream,
    },
  time::timeout,
  };

/// Why a login did not become a session: the first line the server sent
/// before closing, or `closed` when it sent none.
#[derive(Debug, Clone)]
pub struct Refusal
  {
  pub reason: String,
  }

pub struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Channel,
  }

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn client_token() -> String
  {
  // At least 16 characters (SPEC section 8.1). A random tail keeps a
  // reconnect out of the per-vehicle replay cache of the last 32 tokens.
  let serial = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
  let random: String = rand::thread_rng().sample_iter(Alphanumeric).take(16).map(char::from).collect();
  format!("lg{serial:06}{random}")
  }

pub fn resolve(address: &str) -> Result<std::net::SocketAddr, String>
  {
  use std::net::ToSocketAddrs;
  address.to_socket_addrs().map_err(|err| format!("resolve {address}: {err}"))?.next().ok_or_else(|| format!("resolve {address}: no address"))
  }

/// A module session (`MP-C 0`).
pub async fn login_module(address: &str, vehicle: &str, password: &str) -> Result<Link, Refusal>
  {
  login_scheme0(address, "MP-C", vehicle, password).await
  }

/// An Android/iOS-style app session (`MP-A 0`, the vehicle's password).
pub async fn login_app(address: &str, vehicle: &str, password: &str) -> Result<Link, Refusal>
  {
  login_scheme0(address, "MP-A", vehicle, password).await
  }

async fn login_scheme0(address: &str, kind: &str, vehicle: &str, password: &str) -> Result<Link, Refusal>
  {
  let refused = |reason: String| Refusal
    {
    reason,
    };
  let addr = match resolve(address)
    {
    Ok(addr) => addr,
    Err(err) => return Err(refused(err)),
    };
  let stream = match timeout(Duration::from_secs(20), TcpStream::connect(addr)).await
    {
    Ok(Ok(stream)) => stream,
    Ok(Err(err)) => return Err(refused(format!("connect: {err}"))),
    Err(_) => return Err(refused("connect timeout".to_string())),
    };
  let _ = stream.set_nodelay(true);
  let (read, mut write) = stream.into_split();
  let mut read = BufReader::new(read);
  let token = client_token();
  let digest = match digest_b64(password, &token)
    {
    Ok(digest) => digest,
    Err(err) => return Err(refused(format!("digest: {err}"))),
    };
  let first = format!("{kind} 0 {token} {digest} {vehicle}\r\n");
  if let Err(err) = write.write_all(first.as_bytes()).await
    {
    return Err(refused(format!("send: {err}")));
    }
  let mut line = Vec::new();
  let welcome = match timeout(Duration::from_secs(20), read.read_until(b'\n', &mut line)).await
    {
    Ok(Ok(n)) if n > 0 => String::from_utf8_lossy(&line).into_owned(),
    Ok(_) => return Err(refused("closed".to_string())),
    Err(_) => return Err(refused("welcome timeout".to_string())),
    };
  let mut parts = welcome.split_whitespace();
  if parts.next() != Some("MP-S") || parts.next() != Some("0")
    {
    return Err(refused(welcome.trim_end().to_string()));
    }
  let Some(server_token) = parts.next().map(str::to_string)
  else
    {
    return Err(refused(welcome.trim_end().to_string()));
    };
  let channel = match Channel::encrypted(password, &server_token, &token)
    {
    Ok(channel) => channel,
    Err(err) => return Err(refused(format!("channel: {err}"))),
    };
  Ok(Link
    {
    read,
    write,
    channel,
    })
  }

impl Link
  {
  /// Send one record, encrypted, newline included.
  pub async fn send_record(&mut self, code: u8, payload: &str) -> Result<(), String>
    {
    let bytes = self.channel.encode(code, payload.as_bytes()).map_err(|err| err.to_string())?;
    self.write.write_all(&bytes).await.map_err(|err| format!("send: {err}"))
    }

  /// Read one record, decoded. `None` on EOF or a broken frame.
  pub async fn next_frame(&mut self) -> Option<(u8, String)>
    {
    let mut line = Vec::new();
    match self.read.read_until(b'\n', &mut line).await
      {
      Ok(n) if n > 0 =>
        {
        }
      _ => return None,
      }
    let frame = self.channel.decode(&line).ok()?;
    Some((frame.code, String::from_utf8_lossy(&frame.payload).into_owned()))
    }
  }

/// The latency marker travels as `S` field 0, `v.b.soc`
/// (`crates/ovms-v2/src/metrics.rs`: `slot("v.b.soc", Shape::Text)`).
/// `Shape::Text` round-trips the integer unchanged through the server: it
/// is stored as the metric and rendered back verbatim into the `S` record
/// every app decodes. Field 1 is the units mark and must be `K`
/// (`metrics.rs`, `unpack_table`).
pub const MARKER_METRIC: &str = "v.b.soc";

pub fn status_payload(marker_ms: u64) -> String
  {
  format!("{marker_ms},K")
  }

/// Field 0 of an `S` record.
pub fn marker_of_status(payload: &str) -> Option<u64>
  {
  payload.split(',').next()?.parse().ok()
  }
