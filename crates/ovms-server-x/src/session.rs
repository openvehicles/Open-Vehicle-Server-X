// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One MP session: scheme `0x30`, `MP-A 1`, module uplink, app and batch clients.
//!
//! The socket write path uses [`ovms_v2::write_all_timeout`]. `/apiv2` feeds the same
//! loop one plaintext line per WebSocket frame.

use std::cell::Cell;
use std::collections::
  {
  HashMap,
  HashSet,
  VecDeque,
  };
use std::net::SocketAddr;
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ovms_auth::AuthError;
use ovms_core::
  {
  escape_peer_text,
  group_id_ok,
  username_ok,
  vehicle_id_ok,
  metric_name_to_path,
  metric_path_to_name,
  mp_result_line,
  redact_command_params,
  redact_command_text,
  AccessMode,
  Change,
  CommandBody,
  CommandReply as CoreReply,
  CommandRequest,
  CommandState,
  Interface,
  LiveItem,
  LiveWrite,
  ModuleUplink,
  NotifyKind,
  Outbound,
  PeerRole,
  Principal,
  Recv,
  SessionWatch,
  Source,
  SubmitResult,
  TokenBucket,
  UplinkKind,
  };
use ovms_store::
  {
  unix_ms,
  HistoryFilter,
  NewAudit,
  NewHistory,
  NewPush,
  };
use ovms_v2::
  {
  classify,
  codes_for_metric,
  code_stored,
  ct_eq,
  free_text_ok,
  format_app_welcome,
  group_count_ok,
  group_message_ok,
  history_day,
  history_since,
  history_stamp,
  history_window,
  login_order,
  notify_type,
  parse,
  parse_app_login,
  parse_scheme0,
  render_metrics_in,
  server_hello,
  unpack,
  verify_client,
  write_all_timeout,
  Channel,
  ClientTokens,
  CommandReply as V2Reply,
  FirstKind,
  HistoryRecord,
  LineBuffer,
  Message,
  PushRegistration,
  Unit,
  V2Error,
  };
use tokio::io::
  {
  AsyncRead,
  AsyncReadExt,
  AsyncWrite,
  };
use tokio::sync::
  {
  mpsc,
  watch,
  };
use tokio::time::
  {
  sleep_until,
  Instant,
  };

use crate::log::warn_limited;
use crate::server::Shared;

/// Output rows for `c31`. The prototype capped the summary at 1000 rows
/// per command; `C32` has its own, larger cap below.
const HISTORY_OUT_CAP: usize = 1000;

/// SPEC §7.4: `C32` returns every matching row up to 10,000 (section 25
/// decision 18). Perl had no cap (`DbDBI.pm:337-344`); 10,000 is the query
/// limit of `/api/historical`.
const C32_OUT_CAP: usize = 10_000;

/// Test hook (SPEC §30 E4): when set, the next received line panics, so a
/// test can prove the drop guard releases the seat, the module slot, the
/// uplink and the app peers.
#[cfg(test)]
pub(crate) static PANIC_ON_LINE: AtomicBool = AtomicBool::new(false);


/// One day's `C30` utilisation rows, with the newest timestamp used for day ordering.
struct DayBucket
  {
  newest: i64,
  parts: Vec<(i64, String)>,
  }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role
  {
  Module,
  App,
  Batch,
  }

enum Down
  {
  Command(Outbound),
  Forward
    {
    code: u8,
    payload: String,
    },
  Out
    {
    code: u8,
    payload: String,
    },
  Peers(u64),
  }

struct Seat
  {
  username: String,
  vehicle: String,
  role: Role,
  /// `apikey:<id>` when the session authenticated with an API key, so a key
  /// revocation can close just that session.
  credential: Option<String>,
  cancel: watch::Sender<bool>,
  down: mpsc::Sender<Down>,
  }

struct DirInner
  {
  next: AtomicU64,
  seats: std::sync::Mutex<HashMap<u64, Seat>>,
  /// SPEC §30 E5: the seats indexed by vehicle id (lower-cased), so the
  /// per-message fan-out (`tell_clients`) touches only that vehicle's
  /// seats, not every seat. The locks are always taken `seats` first,
  /// then `by_vehicle`.
  by_vehicle: std::sync::Mutex<HashMap<String, HashSet<u64>>>,
  modules: std::sync::Mutex<HashMap<String, u64>>,
  tokens: std::sync::Mutex<ClientTokens>,
  failed: std::sync::Mutex<HashMap<String, bool>>,
  replies: std::sync::Mutex<HashMap<uuid::Uuid, mpsc::Sender<String>>>,
  }

/// SPEC §30 E5: a poisoned `std::sync::Mutex` no longer takes every session
/// down; the guard is recovered and the map used as it was.
fn seat_lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T>
  {
  mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }

/// MP sessions and the replay-token window. The core calls this on regenerate, disable, and delete.
#[derive(Clone)]
pub(crate) struct Directory
  {
  inner: Arc<DirInner>,
  }

impl Directory
  {
  /// A fresh, empty session directory.
  pub(crate) fn new() -> Self
    {
    Self
      {
      inner: Arc::new(DirInner
        {
        next: AtomicU64::new(1),
        seats: std::sync::Mutex::new(HashMap::new()),
        by_vehicle: std::sync::Mutex::new(HashMap::new()),
        modules: std::sync::Mutex::new(HashMap::new()),
        tokens: std::sync::Mutex::new(ClientTokens::new()),
        failed: std::sync::Mutex::new(HashMap::new()),
        replies: std::sync::Mutex::new(HashMap::new()),
        }),
      }
    }

  /// Registers a seat and indexes it under the vehicle for the fan-out.
  fn insert(&self, id: u64, seat: Seat)
    {
    let mut seats = seat_lock(&self.inner.seats);
    let mut index = seat_lock(&self.inner.by_vehicle);
    index.entry(seat.vehicle.to_ascii_lowercase()).or_default().insert(id);
    seats.insert(id, seat);
    }

  /// SPEC §14, decision E2: how many seats one account holds. A device
  /// (module) seat does not count toward the owner's app cap.
  fn account_seats(&self, username: &str, role: Role) -> usize
    {
    let seats = seat_lock(&self.inner.seats);
    seats.values().filter(|seat| seat.role == role && seat.username.eq_ignore_ascii_case(username)).count()
    }

  /// Drops a seat and its vehicle index entry.
  fn remove(&self, id: u64)
    {
    let mut seats = seat_lock(&self.inner.seats);
    let mut index = seat_lock(&self.inner.by_vehicle);
    if let Some(seat) = seats.remove(&id)
      {
      let key = seat.vehicle.to_ascii_lowercase();
      if let Some(bucket) = index.get_mut(&key)
        {
        bucket.remove(&id);
        if bucket.is_empty()
          {
          index.remove(&key);
          }
        }
      }
    }

  /// Makes this session the vehicle's module; a replaced module session is cancelled.
  fn claim_module(&self, vehicle: &str, id: u64)
    {
    let old = seat_lock(&self.inner.modules).insert(vehicle.to_string(), id);
    if let Some(old) = old
      && old != id
      {
      self.cancel_id(old);
      tracing::warn!(target: "v2", "replaced module session for {vehicle}");
      }
    }

  /// Removes the vehicle's module seat when it is this session's; true when it was.
  fn release_module(&self, vehicle: &str, id: u64) -> bool
    {
    let mut modules = seat_lock(&self.inner.modules);
    if modules.get(vehicle) == Some(&id)
      {
      modules.remove(vehicle);
      true
      }
    else
      {
      false
      }
    }

  /// Stage 8 (SPEC §7.6): the shutdown close of the module sessions. Every
  /// module seat is cancelled through the same `cancel` the disconnect
  /// cascades use (`close_user`, `close_vehicle`), so each session ends
  /// through its normal cleanup, which settles the vehicle's pending
  /// records into the dirty set for the final flush. Returns how many
  /// module seats were open.
  pub(crate) fn close_modules(&self) -> usize
    {
    let ids: Vec<u64> = seat_lock(&self.inner.modules).values().copied().collect();
    for id in &ids
      {
      self.cancel_id(*id);
      }
    ids.len()
    }

  /// How many module seats are still open. The shutdown close waits for
  /// this to reach zero, so every session's cleanup has run before the
  /// final flush takes the dirty set.
  pub(crate) fn module_count(&self) -> usize
    {
    seat_lock(&self.inner.modules).len()
    }

  /// Queues one message on a seat's downlink, with a rate-limited WARN when the channel is full.
  fn tell(&self, id: u64, down: Down)
    {
    let seats = seat_lock(&self.inner.seats);
    if let Some(seat) = seats.get(&id)
      && seat.down.try_send(down).is_err()
      {
      warn_limited("v2", &format!("downlink:{id}"), "downlink full");
      }
    }

  /// Queues one message on the vehicle's module seat, if it has one.
  fn tell_module(&self, vehicle: &str, down: Down)
    {
    let id = seat_lock(&self.inner.modules).get(vehicle).copied();
    if let Some(id) = id
      {
      self.tell(id, down);
      }
    }

  /// Delivers an MP `c` line to the reply channel of an in-flight command, if any.
  pub(crate) fn send_reply(&self, id: uuid::Uuid, payload: String)
    {
    let replies = seat_lock(&self.inner.replies);
    if let Some(tx) = replies.get(&id)
      && tx.try_send(payload).is_err()
      {
      warn_limited("v2", &format!("reply:{id}"), "reply channel full");
      }
    }

  /// SPEC §7.4 (`ApiV2.pm:1130-1134`): a `c` line with no command waiting
  /// is relayed to every app and batch session of the vehicle. The module
  /// never receives it. SPEC §30 E5: the vehicle index makes this touch
  /// only the seats of that vehicle, not every seat.
  fn tell_clients(&self, vehicle: &str, code: u8, payload: &str)
    {
    let seats = seat_lock(&self.inner.seats);
    let index = seat_lock(&self.inner.by_vehicle);
    let Some(bucket) = index.get(&vehicle.to_ascii_lowercase())
    else
      {
      return;
      };
    for id in bucket
      {
      let Some(seat) = seats.get(id)
      else
        {
        continue;
        };
      if seat.role == Role::Module
        {
        continue;
        }
      if seat.down.try_send(Down::Out
        {
        code,
        payload: payload.to_string(),
        }).is_err()
        {
        warn_limited("v2", &format!("downlink:{id}"), "downlink full");
        }
      }
    }

  /// Registers the reply channel for an in-flight command id.
  fn track_reply(&self, id: uuid::Uuid, tx: mpsc::Sender<String>)
    {
    seat_lock(&self.inner.replies).insert(id, tx);
    }

  /// Forgets a command's reply channel once the command is settled.
  fn clear_reply(&self, id: uuid::Uuid)
    {
    seat_lock(&self.inner.replies).remove(&id);
    }

  /// Cancels one seat by id; the session ends through its normal cleanup.
  fn cancel_id(&self, id: u64)
    {
    let seats = seat_lock(&self.inner.seats);
    if let Some(seat) = seats.get(&id)
      {
      let _ = seat.cancel.send(true);
      }
    }

  /// Cancels the seats of one vehicle and returns how many ended
  /// (SPEC §9.1 counts the sessions the account removal closes).
  fn cancel_vehicle(&self, vehicle: &str) -> usize
    {
    let seats = seat_lock(&self.inner.seats);
    let index = seat_lock(&self.inner.by_vehicle);
    let mut closed = 0usize;
    if let Some(bucket) = index.get(&vehicle.to_ascii_lowercase())
      {
      for id in bucket
        {
        if let Some(seat) = seats.get(id)
          {
          let _ = seat.cancel.send(true);
          closed += 1;
          }
        }
      }
    closed
    }

  /// SPEC §25 decision 22: the vehicle's owner changed. The module's seat
  /// and the old owner's app and batch seats of the vehicle end; a seat of
  /// another principal (an admin) stays. Returns how many got the cancel.
  fn cancel_vehicle_owner(&self, vehicle: &str, old_owner: &str) -> usize
    {
    let seats = seat_lock(&self.inner.seats);
    let index = seat_lock(&self.inner.by_vehicle);
    let mut closed = 0usize;
    if let Some(bucket) = index.get(&vehicle.to_ascii_lowercase())
      {
      for id in bucket
        {
        let Some(seat) = seats.get(id)
        else
          {
          continue;
          };
        if seat.role == Role::Module || seat.username.eq_ignore_ascii_case(old_owner)
          {
          let _ = seat.cancel.send(true);
          closed += 1;
          }
        }
      }
    closed
    }

  /// Cancels the seats of one account and returns how many ended
  /// (SPEC §9.1 counts the sessions the account removal closes). Rare
  /// enough (an account removal) to walk every seat.
  fn cancel_user(&self, username: &str) -> usize
    {
    let seats = seat_lock(&self.inner.seats);
    let mut closed = 0usize;
    for seat in seats.values()
      {
      if seat.username.eq_ignore_ascii_case(username)
        {
        let _ = seat.cancel.send(true);
        closed += 1;
        }
      }
    closed
    }

  /// Cancels every seat that logged in with the given API key or session credential.
  fn cancel_credential(&self, credential_id: &str)
    {
    let seats = seat_lock(&self.inner.seats);
    for seat in seats.values()
      {
      if seat.credential.as_deref() == Some(credential_id)
        {
        let _ = seat.cancel.send(true);
        }
      }
    }
  }

impl SessionWatch for Directory
  {
  /// Cancels every seat of one account (the core's account-removal cascade).
  fn close_user(&self, username: &str) -> usize
    {
    self.cancel_user(username)
    }

  /// Cancels every seat of one vehicle (the core's vehicle-removal cascade).
  fn close_vehicle(&self, vehicle_id: &str) -> usize
    {
    self.cancel_vehicle(vehicle_id)
    }

  /// SPEC §25 decision 22: the owner changed, so the module session and the
  /// old owner's app and batch sessions of the vehicle end.
  fn moved_vehicle(&self, vehicle_id: &str, old_owner: &str) -> usize
    {
    self.cancel_vehicle_owner(vehicle_id, old_owner)
    }

  /// Cancels every seat holding the revoked credential (API key or session).
  fn close_credential(&self, credential_id: &str)
    {
    self.cancel_credential(credential_id);
    }
  }

struct LinkOut
  {
  tx: mpsc::Sender<Down>,
  }

impl ModuleUplink for LinkOut
  {
  /// Feeds a core command to the module session's downlink as a `C` line.
  fn deliver(&self, command: &Outbound)
    {
    if self.tx.try_send(Down::Command(command.clone())).is_err()
      {
      warn_limited("v2", "downlink:command", "downlink full");
      }
    }
  }

enum Pipe<IO>
  {
  Sock
    {
    io: IO,
    buf: LineBuffer,
    pending: VecDeque<Vec<u8>>,
    },
  Frames
    {
    incoming: mpsc::Receiver<String>,
    outgoing: mpsc::Sender<String>,
    },
  }

impl<IO> Pipe<IO>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  /// Reads the next MP line: one WebSocket frame, or one socket line with the rest buffered.
  async fn read_line(&mut self) -> std::io::Result<Option<Vec<u8>>>
    {
    match self
      {
      Self::Frames
        {
        incoming,
        ..
        } =>
        {
        Ok(incoming.recv().await.map(|line| line.into_bytes()))
        }
      Self::Sock
        {
        io,
        buf,
        pending,
        } =>
        {
        if let Some(line) = pending.pop_front()
          {
          return Ok(Some(line));
          }
        let mut tmp = [0u8; 1024];
        loop
          {
          let n = io.read(&mut tmp).await?;
          if n == 0
            {
            return Ok(None);
            }
          let lines = buf.push(&tmp[..n]).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "line too long"))?;
          if lines.is_empty()
            {
            continue;
            }
          let mut lines = lines.into_iter();
          let first = lines.next().unwrap_or_default();
          pending.extend(lines);
          return Ok(Some(first));
          }
        }
      }
    }

  /// Writes bytes on the write timeout: to the socket, or as one trimmed WebSocket text frame.
  async fn write_all(&mut self, bytes: &[u8], wait: Duration) -> std::io::Result<()>
    {
    match self
      {
      Self::Sock
        {
        io,
        ..
        } => write_all_timeout(io, bytes, wait).await,
      Self::Frames
        {
        outgoing,
        ..
        } =>
        {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end_matches(['\r', '\n']).to_string();
        match tokio::time::timeout(wait, outgoing.send(text)).await
          {
          Ok(Ok(())) => Ok(()),
          Ok(Err(_)) => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "websocket closed")),
          Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "write timeout")),
          }
        }
      }
    }
  }

/// Serves one MP client on a raw TCP stream, feeding the already-read first line into [`drive`].
pub(crate) async fn serve<IO>(shared: Arc<Shared>, io: IO, first: String, peer: SocketAddr, tls: bool, preauth: crate::limits::SourcePermit)
where
  IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
  {
  let max = usize::try_from(shared.config.load().limits.mp_line_bytes).unwrap_or(usize::MAX);
  let pipe = Pipe::Sock
    {
    io,
    buf: LineBuffer::with_max(max),
    pending: VecDeque::new(),
    };
  drive(shared, pipe, first, peer, tls, false, preauth).await;
  }

/// Serves one MP session from `/apiv2` WebSocket frames: one plaintext line per frame in and out.
pub(crate) async fn serve_frames(shared: Arc<Shared>, first: String, incoming: mpsc::Receiver<String>, outgoing: mpsc::Sender<String>, peer: SocketAddr, tls: bool, preauth: crate::limits::SourcePermit)
  {
  let pipe = Pipe::<tokio::io::Empty>::Frames
    {
    incoming,
    outgoing,
    };
  drive(shared, pipe, first, peer, tls, true, preauth).await;
  }

/// The session state machine: authentication, seat registration, then a select loop over inbound lines, hub events, downlink messages, idle, and shutdown.
async fn drive<IO>(shared: Arc<Shared>, mut pipe: Pipe<IO>, first: String, peer: SocketAddr, tls: bool, ws: bool, preauth: crate::limits::SourcePermit)
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let _preauth = preauth;
  let kind = classify(&first);
  if kind == FirstKind::Unsupported || kind == FirstKind::WebSocket
    {
    tracing::info!(target: "v2", "unsupported first line");
    return;
    }
  let authed = match kind
    {
    FirstKind::Module | FirstKind::App | FirstKind::Batch => scheme0(&shared, &mut pipe, &first, peer).await,
    FirstKind::AppPlain => app_plain(&shared, &mut pipe, &first, peer, tls, if ws { Interface::MpWs } else { Interface::Mp }).await,
    FirstKind::Unsupported | FirstKind::WebSocket => return,
    };
  drop(_preauth);
  let Some(live) = authed
  else
    {
    return;
    };
  let started = Instant::now();
  let id = shared.sessions.inner.next.fetch_add(1, Ordering::Relaxed);
  // SPEC §30 E4: from here to the end of the session, every exit — a panic
  // on any session path included — runs the cleanup through the guard's
  // `Drop`. The normal path sets the reason just before the guard drops, so
  // the log line and its ordering stay as they were.
  let mut guard = Guard
    {
    shared: &shared,
    id,
    live,
    started,
    reason: Cell::new(""),
    };
  let reason =
    {
    let live = &mut guard.live;
    // Test hook (R2-3): park here so a test can run a removal between the
    // registry reads of the login and the seat insert below.
    if shared.seat_hold.held.load(Ordering::Acquire)
      {
      let released = shared.seat_hold.release.notified();
      if shared.seat_hold.held.load(Ordering::Acquire)
        {
        tracing::debug!(target: "v2", "seat hold");
        released.await;
        }
      }
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let (down_tx, mut down_rx) = mpsc::channel(128);
    // SPEC §14, E2: the per-account cap, checked at the seat insert. A device
    // (module) seat is per vehicle and does not count toward the owner's app
    // cap. Over the cap the new connection is refused the way a full server
    // is: the session ends before the seat is written, and the existing ones
    // stay. The public demo car is exempt: all its viewers sign in as DEMO
    // and so hold seats of the one demo owner (SPEC §16).
    let (cap, demo) =
      {
      let config = shared.config.load();
      (config.limits.connections_per_account, config.democar.enabled && live.vehicle.eq_ignore_ascii_case(ovms_core::DEMO_VEHICLE))
      };
    if cap > 0 && !demo && live.role != Role::Module && shared.sessions.account_seats(&live.username, live.role) >= usize::try_from(cap).unwrap_or(usize::MAX)
      {
      tracing::info!(target: "v2", "connection refused: the account holds its cap");
      guard.reason.set("cap");
      // The same one-line answer the login throttle gives a tripped budget
      // (SPEC §30 D26): the app retries instead of treating a silent close
      // as a failed login.
      if let Err(err) = write_checked(&shared, &mut pipe, peer, b"MP-S 1 busy\r\n").await
        {
        tracing::debug!(target: "v2", "busy: {err}");
        }
      return;
      }
    live.down = Some(down_tx.clone());
    shared.sessions.insert(id, Seat
      {
      username: live.username.clone(),
      vehicle: live.vehicle.clone(),
      role: live.role,
      credential: live.credential.clone(),
      cancel: cancel_tx,
      down: down_tx.clone(),
      });
    // R2-3: the registry reads of the login and this insert are not one step
    // with the removal cascade. If the user or the vehicle is gone now,
    // `close_user` in the cascade has already run and will never visit this
    // seat, so cancel it here (SPEC §9.1 step 4).
    if !shared.kernel.registry().session_alive(&live.username, &live.vehicle)
      {
      shared.sessions.remove(id);
      tracing::info!(target: "v2", "seat cancelled: the account or vehicle went away during login");
      guard.reason.set("cancelled");
      return;
      }
    if live.role == Role::Module
      {
      shared.sessions.claim_module(&live.vehicle, id);
      shared.kernel.attach_uplink(&live.vehicle, UplinkKind::Mp, Some(peer.to_string()), unix_ms(), Arc::new(LinkOut
        {
        tx: down_tx.clone(),
        }));
      live.attached = true;
      let count = shared.kernel.app_peer_count(&live.username, &live.vehicle);
      live.last_peers = Some(count);
      let _ = emit(&shared, &mut pipe, &mut *live, peer, b'Z', &count.to_string()).await;
      }
    let mut sub = Some(shared.kernel.subscribe(&live.username, &live.vehicle));
    if live.role != Role::Module
      {
      live.peer_id = shared.kernel.add_peer(&live.username, &live.vehicle, live.interface, if live.role == Role::Batch { PeerRole::Batch } else { PeerRole::App }, &peer.to_string(), unix_ms());
      let count = shared.kernel.app_peer_count(&live.username, &live.vehicle);
      shared.sessions.tell_module(&live.vehicle, Down::Peers(count));
      let map = sub.as_ref().map(|item| items_to_map(item.snapshot())).unwrap_or_default();
      if let Err(err) = login_burst(&shared, &mut pipe, &mut *live, peer, &map).await
        {
        tracing::debug!(target: "v2", "login burst: {err}");
        guard.reason.set("write");
        return;
        }
      }
    let mut shutdown = shared.shutdown_tx.subscribe();
    let mut idle_at = Instant::now() + idle_for(&shared, live.role);
    let mut coalesce: Option<Instant> = None;
    let mut dirty: HashSet<u8> = HashSet::new();
    live.session = id;
    'drive: loop
      {
      let idle_wait = sleep_until(idle_at);
      let coalesce_wait = async
        {
        if let Some(at) = coalesce
          {
          sleep_until(at).await;
          }
        else
          {
          std::future::pending::<()>().await;
          }
        };
      let hub = async
        {
        match sub.as_mut()
          {
          Some(sub) => sub.recv().await,
          None => std::future::pending().await,
          }
        };
      // SPEC §8.1, D25: the inbound line waits on the token bucket before it
      // is read, so a session over its rate stops being read (backpressure)
      // and the session stays open.
      let inbound = async
        {
        let rate = inbound_rate(&shared);
        while let Some(wait) = live.inbound.wait_for(rate, 1, Instant::now())
          {
          tokio::time::sleep(wait).await;
          }
        pipe.read_line().await
        };
      tokio::select!
        {
        biased;
        changed = cancel_rx.changed() =>
          {
          if changed.is_err() || *cancel_rx.borrow()
            {
            break 'drive "closed";
            }
          }
        changed = shutdown.changed() =>
          {
          if changed.is_ok() && *shutdown.borrow()
            {
            break 'drive "shutdown";
            }
          }
        _ = idle_wait =>
          {
          break 'drive "idle";
          }
        _ = coalesce_wait =>
          {
          if let Err(err) = flush_records(&shared, &mut pipe, &mut *live, peer, &dirty).await
            {
            tracing::debug!(target: "v2", "record flush: {err}");
            break 'drive "write";
            }
          dirty.clear();
          coalesce = None;
          }
        down = down_rx.recv() =>
          {
          let Some(down) = down
          else
            {
            break 'drive "closed";
            };
          if let Err(err) = apply_down(&shared, &mut pipe, &mut *live, peer, down).await
            {
            tracing::debug!(target: "v2", "downlink: {err}");
            break 'drive "write";
            }
          }
        line = inbound =>
          {
          match line
            {
            Ok(None) =>
              {
              break 'drive "eof";
              }
            Err(err) =>
              {
              tracing::debug!(target: "v2", "read: {err}");
              break 'drive "read";
              }
            Ok(Some(line)) =>
              {
              idle_at = Instant::now() + idle_for(&shared, live.role);
              // SPEC §8.1, D25: the line pays the bucket. It was admitted
              // above, so this spends the tokens; a rate that dropped since
              // then waits here instead of being processed over budget.
              let rate = inbound_rate(&shared);
              while !live.inbound.take(rate, line.len() + 2, Instant::now())
                {
                if let Some(wait) = live.inbound.wait_for(rate, line.len() + 2, Instant::now())
                  {
                  tokio::time::sleep(wait).await;
                  }
                }
              // SPEC §7.5: every line the server receives counts, the wire
              // line plus its CRLF, as Perl's reader does (ApiV2.pm:422).
              count_link(&shared, live.role, &live.vehicle, line.len() + 2, 0);
              if let Err(err) = on_line(&shared, &mut pipe, &mut *live, peer, &line).await
                {
                tracing::warn!(target: "v2", "line: {err}");
                break 'drive "protocol";
                }
              }
            }
          }
        event = hub =>
          {
          if let Err(err) = on_hub(&shared, &mut pipe, &mut *live, peer, event, &mut dirty, &mut coalesce).await
            {
            if err.to_string() == "hub closed"
              {
              tracing::info!(target: "v2", "hub closed");
              break 'drive "hub closed";
              }
            tracing::debug!(target: "v2", "hub: {err}");
            break 'drive "write";
            }
          }
        }
      }
    };
  guard.reason.set(reason);
  }

/// SPEC §30 E4: the session cleanup in a `Drop` guard, so a panic on any
/// session path — `on_line`, `module_message`, a metric renderer — still
/// releases the seat, the module slot, the uplink (online state) and the
/// app-peer count. A panic leaves `reason` empty; the normal path sets it
/// before the guard drops.
struct Guard<'a>
  {
  shared: &'a Shared,
  id: u64,
  live: Live,
  started: Instant,
  reason: Cell<&'static str>,
  }

impl Drop for Guard<'_>
  {
  /// Runs the session cleanup (`finish`) on every exit path, a panic included.
  fn drop(&mut self)
    {
    finish(self.shared, self.id, &self.live, self.started, self.reason.get());
    }
  }

struct Live
  {
  role: Role,
  username: String,
  vehicle: String,
  interface: Interface,
  principal: Principal,
  channel: Channel,
  attached: bool,
  peer_id: u64,
  groups: Vec<String>,
  down: Option<mpsc::Sender<Down>>,
  session: u64,
  last_peers: Option<u64>,
  /// `apikey:<id>` when the login used an API key. A password login has none.
  credential: Option<String>,
  /// SPEC §8.1: the paranoid token this module session set with `ET`. It
  /// marks every `EM` record the session sends, and is empty until it does.
  ptoken: String,
  /// SPEC §30 E3: the `p` push registrations this session made in the last
  /// minute, against `[limits] push_registrations_per_minute`.
  push_at: VecDeque<Instant>,
  /// SPEC §8.1, decision D25: the inbound token bucket. A line the bucket
  /// cannot pay for waits here until it can, so a flooding session stops
  /// being read and the others are unaffected.
  inbound: TokenBucket,
  }

/// The session cleanup: releases the module slot and uplink, removes the app peer, leaves groups, drops the seat, and logs the end and its duration.
fn finish(shared: &Shared, id: u64, live: &Live, started: Instant, reason: &str)
  {
  if live.attached && shared.sessions.release_module(&live.vehicle, id)
    {
    shared.kernel.detach_uplink(&live.vehicle, UplinkKind::Mp);
    shared.kernel.forget_vehicle_groups(&live.vehicle);
    }
  if live.peer_id != 0
    {
    shared.kernel.remove_peer(&live.username, &live.vehicle, live.peer_id);
    let count = shared.kernel.app_peer_count(&live.username, &live.vehicle);
    shared.sessions.tell_module(&live.vehicle, Down::Peers(count));
    }
  for group in &live.groups
    {
    shared.kernel.unsubscribe_group(group, &id.to_string());
    }
  shared.sessions.remove(id);
  let seconds = started.elapsed().as_secs();
  tracing::info!(target: "v2", "session ended reason={reason} duration={seconds}s");
  }

/// The idle timeout for the session's role, from the live limits config.
fn idle_for(shared: &Shared, role: Role) -> Duration
  {
  let limits = &shared.config.load().limits;
  let seconds = match role
    {
    Role::Module => limits.mp_idle_module_seconds,
    Role::App => limits.mp_idle_app_seconds,
    Role::Batch => limits.mp_idle_batch_seconds,
    };
  Duration::from_secs(seconds)
  }

/// SPEC §8.1, decision D25: the inbound rate, read live so a reload applies
/// to the next line. A value over `u32` saturates at the cap.
fn inbound_rate(shared: &Shared) -> ovms_core::InboundRate
  {
  let limits = &shared.config.load().limits;
  ovms_core::InboundRate
    {
    messages_per_second: u32::try_from(limits.messages_per_second).unwrap_or(u32::MAX),
    bytes_per_second: u32::try_from(limits.bytes_per_second).unwrap_or(u32::MAX),
    }
  }

/// The per-write timeout, from the live limits config.
fn write_wait(shared: &Shared) -> Duration
  {
  Duration::from_secs(shared.config.load().limits.write_seconds)
  }

/// Encodes and writes one MP line (`code` plus payload), counting its wire bytes for the vehicle's utilisation.
async fn emit<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, code: u8, payload: &str) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let bytes = match live.channel.encode(code, payload.as_bytes())
    {
    Ok(bytes) => bytes,
    // SPEC §30 D3: the plaintext encoder refused a payload with CR or LF.
    // One rate-limited WARN, that one line is dropped, and the session
    // stays up — no relay path splits a line in another user's stream.
    Err(V2Error::Crlf) =>
      {
      warn_limited("v2", "crlf", "refused to send a payload with CR or LF");
      return Ok(());
      }
    Err(err) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string())),
    };
  // SPEC §7.5: every line the server sends counts for the vehicle's
  // utilisation, wire bytes plus the CRLF, as Perl's transmit does
  // (ApiV2.pm:861,915).
  count_link(shared, live.role, &live.vehicle, 0, bytes.len() + 2);
  write_checked(shared, pipe, peer, &bytes).await
  }

/// SPEC §7.5: count one MP line's wire bytes for the vehicle's
/// utilisation counters. `rx` is what the server received from the client,
/// `tx` what it sent to it. Client type `C` is the module, `A` an app; a
/// batch client is not counted (Perl `DbDBI.pm:117-131` flushes only `C`
/// and `A`).
fn count_link(shared: &Shared, role: Role, vehicle: &str, rx: usize, tx: usize)
  {
  let kind = match role
    {
    Role::Module => ovms_core::ClientKind::Car,
    Role::App => ovms_core::ClientKind::App,
    Role::Batch => return,
    };
  shared.kernel.utilise(vehicle, kind, u64::try_from(rx).unwrap_or(u64::MAX), u64::try_from(tx).unwrap_or(u64::MAX));
  }

/// Writes bytes with the configured write timeout; a timeout becomes a rate-limited WARN and ends the session.
async fn write_checked<IO>(shared: &Shared, pipe: &mut Pipe<IO>, peer: SocketAddr, bytes: &[u8]) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  match pipe.write_all(bytes, write_wait(shared)).await
    {
    Err(err) if err.kind() == std::io::ErrorKind::TimedOut =>
      {
      warn_limited("v2", &format!("write:{}", peer.ip()), "write timeout");
      Err(err)
      }
    other => other,
    }
  }

/// Authenticates a scheme `0x30` client (module, app, or batch): device check, disabled checks, digest verify, replay-token window, and the `MP-S 0` welcome. Returns the live session state, or `None` when the login failed.
async fn scheme0<IO>(shared: &Shared, pipe: &mut Pipe<IO>, first: &str, peer: SocketAddr) -> Option<Live>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let hello = match parse_scheme0(first)
    {
    Ok(hello) => hello,
    Err(_) =>
      {
      tracing::warn!(target: "v2", "authentication failed");
      return None;
      }
    };
  let role = match hello.kind
    {
    FirstKind::Module => Role::Module,
    FirstKind::App => Role::App,
    FirstKind::Batch => Role::Batch,
    _ => return None,
    };
  if !vehicle_id_ok(&hello.vehicle_id)
    {
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    }
  tracing::Span::current().record("vehicle", hello.vehicle_id.as_str());
  tracing::Span::current().record("authenticated", false);
  let ip = peer.ip().to_string();
  if let Err(err) = shared.auth.device_check(&hello.vehicle_id, &ip)
    {
    quiet_auth(&err);
    // SPEC §30 D26: when the throttle answers "server unavailable" (a login
    // budget or back-off is in force), the server sends one plaintext line
    // and closes, so the module firmware logs "Invalid server message" and
    // retries in 60 s instead of counting a silent close as its third wrong
    // password and stopping for good. A wrong-credential refusal below
    // keeps the silent close (`ApiV2.pm:460-470`).
    if matches!(err, AuthError::Unavailable)
      && let Err(err) = write_checked(shared, pipe, peer, b"MP-S 1 busy\r\n").await
      {
      tracing::debug!(target: "v2", "busy: {err}");
      }
    return None;
    }
  let Some(cached) = shared.kernel.registry().vehicle(&hello.vehicle_id)
  else
    {
    shared.auth.device_fail(&hello.vehicle_id, &ip);
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    };
  let owner_disabled = shared.kernel.registry().user(&cached.owner_username).is_some_and(|user| user.disabled);
  if cached.disabled || owner_disabled
    {
    tracing::warn!(target: "v2", "disabled");
    return None;
    }
  // The password of the demo car is public (SPEC §16), so no module may be
  // it, also while the demo car is switched off.
  if role == Role::Module && cached.vehicle_id.eq_ignore_ascii_case(ovms_core::DEMO_VEHICLE)
    {
    let config = shared.config.load();
    if config.democar.enabled || cached.owner_username.eq_ignore_ascii_case(config.democar.owner.trim())
      {
      tracing::warn!(target: "v2", "module login refused: the demo car owns DEMO");
      return None;
      }
    }
  let secret = match shared.auth.vehicle_secret(&cached.vehicle_id).await
    {
    Ok(Some(secret)) => secret,
    Ok(None) =>
      {
      shared.auth.device_fail(&cached.vehicle_id, &ip);
      tracing::warn!(target: "v2", "authentication failed");
      return None;
      }
    Err(err) =>
      {
      quiet_auth(&err);
      return None;
      }
    };
  if let Err(err) = verify_client(&secret, &hello.token, &hello.digest)
    {
    shared.auth.device_fail(&cached.vehicle_id, &ip);
    if role == Role::Module && matches!(err, ovms_v2::V2Error::BadDigest | ovms_v2::V2Error::ShortToken)
      {
      auth_alert(shared, &cached.vehicle_id, &ip, false);
      }
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    }
  if shared.sessions.inner.tokens.lock().expect("tokens").observe(&cached.vehicle_id, &hello.token, unix_ms()).is_err()
    {
    tracing::warn!(target: "v2", "replayed client token");
    return None;
    }
  shared.auth.device_ok(&cached.vehicle_id, &ip);
  if role == Role::Module
    {
    auth_alert(shared, &cached.vehicle_id, &ip, true);
    }
  let hello = match server_hello(&secret, &hello.token, None)
    {
    Ok(hello) => hello,
    Err(_) =>
      {
      tracing::warn!(target: "v2", "authentication failed");
      return None;
      }
    };
  let line = format!("{}\r\n", hello.welcome);
  if let Err(err) = write_checked(shared, pipe, peer, line.as_bytes()).await
    {
    tracing::debug!(target: "v2", "welcome: {err}");
    return None;
    }
  // SPEC §7.5: the login line and the welcome line count for the module's
  // utilisation, as Perl's welcome_30 does (ApiV2.pm:550).
  count_link(shared, role, &cached.vehicle_id, first.len() + 2, hello.welcome.len() + 2);
  let channel = match Channel::from_key(&hello.key)
    {
    Ok(channel) => channel,
    Err(_) => return None,
    };
  let vehicle_id = cached.vehicle_id.clone();
  let owner = cached.owner_username.clone();
  tracing::Span::current().record("vehicle", vehicle_id.as_str());
  tracing::Span::current().record("user", owner.as_str());
  tracing::Span::current().record("authenticated", true);
  tracing::info!(target: "v2", "session authenticated");
  Some(Live
    {
    role,
    username: owner,
    vehicle: vehicle_id.clone(),
    interface: Interface::Mp,
    principal: Principal::Vehicle
      {
      vehicle_id,
      },
    channel,
    attached: false,
    peer_id: 0,
    groups: Vec::new(),
    down: None,
    session: 0,
    last_peers: None,
    credential: None,
    ptoken: String::new(),
    push_at: VecDeque::new(),
    inbound: TokenBucket::new(ovms_core::InboundRate::spec(), Instant::now()),
    })
  }

/// Authenticates an `MP-A 1` app login (password or session cookie), selects the vehicle from the owner's fleet, and sends the app welcome. Returns the live session state, or `None` when the login failed.
async fn app_plain<IO>(shared: &Shared, pipe: &mut Pipe<IO>, first: &str, peer: SocketAddr, tls: bool, interface: Interface) -> Option<Live>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  if !tls && !shared.config.load().v2.allow_password_on_plaintext
    {
    tracing::warn!(target: "v2", "plaintext password refused");
    return None;
    }
  let login = match parse_app_login(first)
    {
    Ok(login) => login,
    Err(_) =>
      {
      tracing::warn!(target: "v2", "authentication failed");
      return None;
      }
    };
  if !username_ok(&login.username) || (login.vehicle != "*" && !vehicle_id_ok(&login.vehicle))
    {
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    }
  // SPEC §14, E2: the per-account cap, checked before the welcome so a
  // connection over the cap is never told it logged in. A device (module)
  // seat is per vehicle and does not count toward the owner's app cap. Over
  // the cap the new connection gets the one-line busy answer the login
  // throttle gives a tripped budget (SPEC §30 D26) and ends; the existing
  // connections stay.
  let cap = shared.config.load().limits.connections_per_account;
  if cap > 0 && shared.sessions.account_seats(&login.username, Role::App) >= usize::try_from(cap).unwrap_or(usize::MAX)
    {
    tracing::info!(target: "v2", "connection refused: the account holds its cap");
    if let Err(err) = write_checked(shared, pipe, peer, b"MP-S 1 busy\r\n").await
      {
      tracing::debug!(target: "v2", "busy: {err}");
      }
    return None;
    }
  tracing::Span::current().record("vehicle", login.vehicle.as_str());
  tracing::Span::current().record("user", login.username.as_str());
  tracing::Span::current().record("authenticated", false);
  let caller = if let Some(cookie) = login.secret.strip_prefix("cookie:")
    {
    match shared.auth.session_open(cookie, ovms_store::unix_ms()).await
      {
      Ok(caller) if caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case(&login.username)) => caller,
      Ok(_) =>
        {
        tracing::warn!(target: "v2", "authentication failed");
        return None;
        }
      Err(err) =>
        {
        quiet_auth(&err);
        return None;
        }
      }
    }
  else
    {
    match shared.auth.authenticate_account(&login.username, &login.secret, &peer.ip().to_string(), interface).await
      {
      Ok(caller) => caller,
      Err(err) =>
        {
        quiet_auth(&err);
        return None;
        }
      }
    };
  let username = caller.principal.username().unwrap_or(&login.username).to_string();
  let Some(user) = shared.kernel.registry().user(&username)
  else
    {
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    };
  if user.disabled
    {
    tracing::warn!(target: "v2", "disabled");
    return None;
    }
  let vehicles = match shared.core.list_vehicles_by_owner(user.id).await
    {
    Ok(rows) => rows,
    Err(err) =>
      {
      tracing::warn!(target: "v2", "vehicle list: {err}");
      return None;
      }
    };
  let mut ids: Vec<String> = vehicles.iter().filter(|row| !row.disabled).map(|row| row.vehicle_id.clone()).collect();
  ids.sort();
  let selected = if login.vehicle == "*"
    {
    ids.first().cloned()
    }
  else
    {
    ids.iter().find(|id| id.eq_ignore_ascii_case(&login.vehicle)).cloned()
    };
  let Some(vehicle) = selected
  else
    {
    tracing::warn!(target: "v2", "authentication failed");
    return None;
    };
  // SPEC §9.2 (decision 19 G5): the module's password sign-in counts.
  shared.kernel.registry().note_login(&user.username);
  let welcome = format_app_welcome(&user.username, &vehicle, &ids);
  let line = format!("{welcome}\r\n");
  if let Err(err) = write_checked(shared, pipe, peer, line.as_bytes()).await
    {
    tracing::debug!(target: "v2", "welcome: {err}");
    return None;
    }
  // SPEC §7.5: the login line and the welcome line count for the app's
  // utilisation, as Perl's `MP-A 1` login does (ApiV2.pm:640).
  count_link(shared, Role::App, &vehicle, first.len() + 2, welcome.len() + 2);
  tracing::Span::current().record("vehicle", vehicle.as_str());
  tracing::Span::current().record("user", user.username.as_str());
  tracing::Span::current().record("authenticated", true);
  tracing::info!(target: "v2", "session authenticated");
  Some(Live
    {
    role: Role::App,
    username: user.username,
    vehicle,
    interface,
    credential: match &caller.principal
      {
      Principal::ApiKey { id, .. } => Some(format!("apikey:{id}")),
      Principal::User { .. } if login.secret.starts_with("cookie:") => Some(caller.credential_id.clone()),
      _ => None,
      },
    principal: caller.principal,
    channel: Channel::plain(),
    attached: false,
    peer_id: 0,
    groups: Vec::new(),
    down: None,
    session: 0,
    last_peers: None,
    ptoken: String::new(),
    push_at: VecDeque::new(),
    inbound: TokenBucket::new(ovms_core::InboundRate::spec(), Instant::now()),
    })
  }

/// Logs an auth failure, telling "server unavailable" (throttle, back-off) from a plain refusal.
fn quiet_auth(err: &AuthError)
  {
  match err
    {
    AuthError::Unavailable | AuthError::RateLimited { .. } => tracing::warn!(target: "v2", "server unavailable"),
    _ => tracing::warn!(target: "v2", "authentication failed"),
    }
  }

/// Sends the owner's vehicle-authentication notify: one alert on the first failure for a vehicle, one success note when the failures end.
fn auth_alert(shared: &Shared, vehicle: &str, ip: &str, success: bool)
  {
  let mut failed = shared.sessions.inner.failed.lock().expect("auth alerts");
  if success
    {
    if failed.remove(vehicle).is_some()
      {
      drop(failed);
      // SPEC §8.1 (ApiV2.pm:490-497): the alert ends with the module's
      // address, so the owner can tell a stale module from an attacker.
      let _ = shared.kernel.notify(vehicle, NotifyKind::Alert, "", &format!("Vehicle authentication successful ({ip})"), unix_ms(), Source::Server);
      }
    }
  else if !failed.contains_key(vehicle)
    {
    failed.insert(vehicle.to_string(), true);
    drop(failed);
    // SPEC §8.1 (ApiV2.pm:481-489): `Vehicle authentication failed (<host>)`.
    let _ = shared.kernel.notify(vehicle, NotifyKind::Alert, "", &format!("Vehicle authentication failed ({ip})"), unix_ms(), Source::Server);
    }
  }

/// Sends the post-welcome login burst: presence `Z`, then the stored records in login order (paranoid ones as `EM` behind one `ET`), closing with the `T` seconds line.
async fn login_burst<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, map: &HashMap<String, String>) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let online = shared.kernel.hubs().active(&live.username, &live.vehicle) != UplinkKind::None;
  let flag = if online { "1" } else { "0" };
  emit(shared, pipe, live, peer, b'Z', flag).await?;
  // SPEC §8.1 (`ApiV2.pm:675-698`): the records in the order `F`, `S`,
  // then the other codes ascending. A stored paranoid record is sent as
  // `EM<code><data>` in the slot of its code, with `ET<ptoken>` once before
  // the first of them; a plain record of the same code would have replaced
  // the slot, so the slot wins where both exist.
  let mut plain: std::collections::HashMap<u8, String> = login_records(map).into_iter().collect();
  let mut paranoid: HashMap<u8, ovms_core::PersistRecord> = shared.kernel.paranoid_records(&live.vehicle).into_iter().collect();
  let token = shared.kernel.paranoid_token(&live.vehicle);
  let mut codes: Vec<u8> = plain.keys().copied().chain(paranoid.keys().copied()).collect();
  codes.sort_unstable();
  codes.dedup();
  let mut sent_token = false;
  for code in login_order(&codes)
    {
    if let Some(record) = paranoid.remove(&code)
      {
      if record.ptoken != token
        {
        // An invalid paranoid record (a token the vehicle has replaced) is
        // kept, but never replayed (`ApiV2.pm:1002-1005`).
        continue;
        }
      if !sent_token
        {
        sent_token = true;
        emit(shared, pipe, live, peer, b'E', &format!("T{token}")).await?;
        }
      emit(shared, pipe, live, peer, b'E', &format!("M{}{}", code as char, record.msg)).await?;
      continue;
      }
    if let Some(body) = plain.remove(&code)
      {
      emit(shared, pipe, live, peer, code, &body).await?;
      }
    }
  let seconds = shared.kernel.seconds_since_update(&live.vehicle).unwrap_or(0);
  emit(shared, pipe, live, peer, b'T', &seconds.to_string()).await
  }

/// Flattens live items into a `v2 record name -> value` map for the renderers.
fn items_to_map(items: &[LiveItem]) -> HashMap<String, String>
  {
  let mut map = HashMap::new();
  for item in items
    {
    let LiveWrite::Metric(entry) = &item.entry
    else
      {
      continue;
      };
    let Some(path) = item.topic.split("/metric/").nth(1)
    else
      {
      continue;
      };
    let Some(name) = metric_path_to_name(path)
    else
      {
      continue;
      };
    map.insert(name, entry.value.clone());
    }
  map
  }

/// Test helper: whether any metric name in the map belongs to the record `code`.
#[cfg(test)]
fn sent_record(map: &HashMap<String, String>, code: u8) -> bool
  {
  let label = code as char;
  let exact = format!("v2.{label}");
  let prefix = format!("v2.{label}.");
  map.keys().any(|name| name == &exact || name.starts_with(&prefix))
  }

/// The single record code a metric name belongs to, or none when the name sits in several tables.
fn exclusive_code(name: &str) -> Option<u8>
  {
  let codes = codes_for_metric(name);
  if codes.len() == 1
    {
    Some(codes[0])
    }
  else
    {
    None
    }
  }

/// Renders the stored metrics into the record bodies a login burst sends, in login order, in the vehicle's units.
fn login_records(map: &HashMap<String, String>) -> Vec<(u8, String)>
  {
  // SPEC §7.1: the records render in the module's own units, the flag of
  // its latest `S` record (`K` until an `S` has arrived).
  let unit = Unit::parse(map.get("v2.S.1").map(String::as_str).unwrap_or("K"));
  let mut codes = Vec::new();
  for name in map.keys()
    {
    if let Some(code) = exclusive_code(name)
      && !codes.contains(&code)
      {
      codes.push(code);
      }
    }
  login_order(&codes).into_iter().map(|code| (code, render_metrics_in(code, |name| map.get(name).cloned(), unit))).collect()
  }

/// Sends the dirty record codes from the live store as fresh MP lines, in login order, followed by `f<version>` and `T0`.
async fn flush_records<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, dirty: &HashSet<u8>) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  if dirty.is_empty()
    {
    return Ok(());
    }
  // SPEC §7.1: the records are rendered in the module's own units, the
  // flag of its latest `S` record (`v2.S.1`).
  let unit = stored_units_of(&shared.kernel, &live.username, &live.vehicle);
  let order = login_order(&dirty.iter().copied().collect::<Vec<_>>());
  let mut saw_f = false;
  for code in order
    {
    if code == b'F'
      {
      saw_f = true;
      }
    let body = render_metrics_in(code, |name| metric_value(shared, &live.username, &live.vehicle, name), unit);
    emit(shared, pipe, live, peer, code, &body).await?;
    }
  if saw_f
    {
    emit(shared, pipe, live, peer, b'f', &crate::VERSION).await?;
    }
  emit(shared, pipe, live, peer, b'T', "0").await
  }

/// Handles one message from a seat's downlink: peer-count `Z` for the module, a core command as `C`, or a forwarded/outbound line.
async fn apply_down<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, down: Down) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  match down
    {
    Down::Peers(count) if live.role == Role::Module =>
      {
      if live.last_peers == Some(count)
        {
        return Ok(());
        }
      live.last_peers = Some(count);
      emit(shared, pipe, live, peer, b'Z', &count.to_string()).await
      }
    Down::Peers(_) => Ok(()),
    Down::Command(command) =>
      {
      let payload = command_payload(&command.body);
      log_command(&command.body);
      emit(shared, pipe, live, peer, b'C', &payload).await
      }
    Down::Forward
      {
      code,
      payload,
      } => emit(shared, pipe, live, peer, code, &payload).await,
    Down::Out
      {
      code,
      payload,
      } => emit(shared, pipe, live, peer, code, &payload).await,
    }
  }

/// Formats a command body as the wire `C` payload: `7,<text>` or `<code>[,<params>]`.
fn command_payload(body: &CommandBody) -> String
  {
  match body
    {
    CommandBody::Text(text) => format!("7,{text}"),
    CommandBody::Code
      {
      code,
      params,
      } if params.is_empty() => code.to_string(),
    CommandBody::Code
      {
      code,
      params,
      } => format!("{code},{params}"),
    }
  }

/// Logs a command line with its parameters redacted.
fn log_command(body: &CommandBody)
  {
  match body
    {
    CommandBody::Text(text) =>
      {
      let text = escape_peer_text(&redact_command_text(text));
      tracing::info!(target: "v2", "command C7,{text}");
      }
    CommandBody::Code
      {
      code,
      params,
      } =>
      {
      let params = escape_peer_text(&redact_command_params(*code, params));
      tracing::info!(target: "v2", "command C{code},{params}");
      }
    }
  }

/// Handles one hub event: a resync replays the login records plus presence and kept notifications; metric changes mark dirty codes for the coalesced flush; notifications and presence go out at once.
async fn on_hub<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, event: Recv, dirty: &mut HashSet<u8>, coalesce: &mut Option<Instant>) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let event = match event
    {
    Recv::Event(event) => event,
    Recv::Resync(resync) =>
      {
      let map = items_to_map(&resync.items);
      for (code, body) in login_records(&map)
        {
        emit(shared, pipe, live, peer, code, &body).await?;
        }
      // SPEC §30 E6: after a broadcast lag the resync carries, beside the
      // metrics, the presence at the resync and the notifications the hub
      // kept through the gap. A module session gets neither.
      if live.role != Role::Module
        {
        let flag = if resync.uplink == UplinkKind::None { "0" } else { "1" };
        emit(shared, pipe, live, peer, b'Z', flag).await?;
        for note in &resync.notes
          {
          let mark = match note.kind
            {
            NotifyKind::Info => "I",
            NotifyKind::Error => "E",
            NotifyKind::Alert => "A",
            };
          emit(shared, pipe, live, peer, b'P', &format!("{mark}{}", note.text)).await?;
          }
        }
      let seconds = shared.kernel.seconds_since_update(&live.vehicle).unwrap_or(0);
      emit(shared, pipe, live, peer, b'T', &seconds.to_string()).await?;
      dirty.clear();
      *coalesce = None;
      return Ok(());
      }
    Recv::Closed => return Err(std::io::Error::new(std::io::ErrorKind::ConnectionAborted, "hub closed")),
    };
  if live.role == Role::Module
    {
    if let ovms_core::Event::Peers = event
      {
      let count = shared.kernel.app_peer_count(&live.username, &live.vehicle);
      if live.last_peers == Some(count)
        {
        return Ok(());
        }
      live.last_peers = Some(count);
      return emit(shared, pipe, live, peer, b'Z', &count.to_string()).await;
      }
    return Ok(());
    }
  match event
    {
    ovms_core::Event::Metrics
      {
      set,
      del,
      ..
      } =>
      {
      let mut touch = |name: &str|
        {
        let codes = codes_for_metric(name);
        if codes.len() == 1
          {
          dirty.insert(codes[0]);
          return;
          }
        for code in codes
          {
          if record_present(shared, &live.username, &live.vehicle, code)
            {
            dirty.insert(code);
            }
          }
        };
      for view in set
        {
        if let Some(name) = metric_path_to_name(&view.path)
          {
          touch(&name);
          }
        }
      for path in del
        {
        if let Some(name) = metric_path_to_name(&path)
          {
          touch(&name);
          }
        }
      if !dirty.is_empty() && coalesce.is_none()
        {
        *coalesce = Some(Instant::now() + Duration::from_millis(250));
        }
      Ok(())
      }
    ovms_core::Event::Notification
      {
      note,
      ..
      } =>
      {
      let mark = match note.kind
        {
        NotifyKind::Info => "I",
        NotifyKind::Error => "E",
        NotifyKind::Alert => "A",
        };
      emit(shared, pipe, live, peer, b'P', &format!("{mark}{}", note.text)).await
      }
    ovms_core::Event::Presence(presence) =>
      {
      let flag = if presence.uplink == UplinkKind::None { "0" } else { "1" };
      emit(shared, pipe, live, peer, b'Z', flag).await
      }
    // The commit wake of the history writer: no MP wire effect (the `P`
    // line went out with the delivery event; SPEC §7.5, §26.14).
    ovms_core::Event::Group(_) | ovms_core::Event::CommandResult(_) | ovms_core::Event::Peers | ovms_core::Event::History => Ok(()),
    }
  }

/// Checks the vehicle and owner are still live, decodes and parses one inbound line, and routes it to the module or client handler.
async fn on_line<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, line: &[u8]) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  // Test hook (SPEC §30 E4): a panic on the session path must still run the
  // cleanup guard's `Drop`.
  #[cfg(test)]
  if PANIC_ON_LINE.load(Ordering::Relaxed)
    {
    panic!("test hook: session panic");
    }
  let vehicle = shared.kernel.registry().vehicle(&live.vehicle);
  let user = shared.kernel.registry().user(&live.username);
  let vehicle_disabled = vehicle.as_ref().is_none_or(|row| row.disabled);
  let owner_disabled = user.as_ref().is_some_and(|row| row.disabled);
  if vehicle_disabled || user.is_none() || owner_disabled
    {
    tracing::warn!(target: "v2", "disabled");
    return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "disabled"));
    }
  let frame = live.channel.decode(line).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()))?;
  let payload = String::from_utf8_lossy(&frame.payload).into_owned();
  let shown = if matches!(frame.code, b'p' | b'E')
    {
    code_label(frame.code)
    }
  else
    {
    escape_peer_text(&format!("{}{payload}", code_label(frame.code)))
    };
  tracing::trace!(target: "v2", "frame {shown}");
  let message = parse(frame.code, &payload);
  if matches!(message, Message::Dropped { .. }) && !frame.code.is_ascii_alphanumeric()
    {
    // SPEC §7.1: an MP record whose code is not `[A-Za-z0-9]` is dropped
    // and counted in `records_dropped`, whatever the session kind.
    shared.kernel.note_record_dropped();
    }
  if live.role == Role::Module
    {
    module_message(shared, pipe, live, peer, frame.code, &payload, message).await
    }
  else
    {
    client_message(shared, pipe, live, peer, frame.code, &payload, message).await
    }
  }

/// Handles one decoded message from the module: record storage, notifications, history, groups, paranoid `E`, command results.
async fn module_message<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, code: u8, payload: &str, message: Message) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  match message
    {
    Message::Record
      {
      code,
      body,
      } =>
      {
      store_record(shared, live, code, &body);
      queue_log_record(shared, live, code, &body);
      }
    Message::Opaque
      {
      code,
      body,
      } if code_stored(code) =>
      {
      store_raw(shared, live, code, &body);
      queue_log_record(shared, live, code, &body);
      }
    Message::Notify
      {
      kind,
      text,
      } =>
      {
      // SPEC §30 D3: the text of a `P` notification a module sends holds no
      // control character. A refused text is dropped with one rate-limited
      // WARN; the module session stays up.
      if !free_text_ok(&text)
        {
        warn_limited("v2", "notify-text", "notification text refused");
        }
      else if let Some(name) = notify_type(kind)
        && let Some(kind) = kind_of(name)
        {
        let _ = shared.kernel.notify(&live.vehicle, kind, "", &text, unix_ms(), Source::Mp);
        }
      }
    Message::History(record) =>
      {
      let _ = store_history(shared, live, &record, false).await;
      }
    Message::HistoryAck
      {
      ack,
      record,
      } =>
      {
      let Some(record) = record
      else
        {
        tracing::debug!(target: "v2", "dropped history ack");
        return Ok(());
        };
      match store_history(shared, live, &record, true).await
        {
        Ok(()) => emit(shared, pipe, live, peer, b'h', &ack).await?,
        Err(err) => tracing::warn!(target: "v2", "history: {err}"),
        }
      }
    Message::Group
      {
      group,
      message,
      } => publish_group(shared, live, &group, &message),
    Message::Ping
      {
      ..
      } =>
      {
      emit(shared, pipe, live, peer, b'a', "").await?;
      }
    Message::Paranoid
      {
      ..
      } => handle_paranoid(shared, live, payload).await?,
    Message::Result(reply) => deliver_result(shared, live, payload, &reply).await,
    Message::Dropped
      {
      ..
      } => tracing::debug!(target: "v2", "dropped message {}", code_label(code)),
    _ =>
      {
      if code_stored(code)
        {
        store_raw(shared, live, code, payload);
        queue_log_record(shared, live, code, payload);
        }
      else
        {
        tracing::debug!(target: "v2", "dropped message {}", code_label(code));
        }
      }
    }
  Ok(())
  }

/// SPEC §8.1 (Perl parity, `ApiV2.pm:984-1016`): the paranoid `E` line.
/// `ET<token>` sets the session's token, relays at once to every app and
/// batch session, and stores the vehicle's token when it changed, which
/// invalidates the stored paranoid records that carry another one.
/// `EM<code><data>` stores the record in the slot of `<code>` — opaque, the
/// server never decrypts — relays it as received, and follows with
/// `f<version>` for `F` and `T0`, as a plain record does. The token is
/// never written to a log.
async fn handle_paranoid(shared: &Shared, live: &mut Live, body: &str) -> std::io::Result<()>
  {
  let Some(mark) = body.chars().next()
  else
    {
    tracing::warn!(target: "v2", "paranoid record dropped: no message type");
    return Ok(());
    };
  let rest = &body[mark.len_utf8()..];
  match mark
    {
    'T' =>
      {
      if rest.len() < 2 || rest.len() > 255
        {
        tracing::warn!(target: "v2", "paranoid record dropped: token out of range");
        return Ok(());
        }
      live.ptoken = rest.to_string();
      shared.sessions.tell_clients(&live.vehicle, b'E', body);
      shared.kernel.set_paranoid_token(&live.vehicle, rest);
      tracing::info!(target: "v2", "paranoid token set for {}", live.vehicle);
      Ok(())
      }
    'M' =>
      {
      let Some(inner) = rest.chars().next()
      else
        {
        tracing::warn!(target: "v2", "paranoid record dropped: no code");
        return Ok(());
        };
      let code = u8::try_from(inner as u32).unwrap_or(0);
      if !code_stored(code)
        {
        // SPEC §7.1, §8.1: a server-owned code or a character outside
        // `[A-Za-z0-9]` is dropped and counted.
        shared.kernel.note_record_dropped();
        tracing::warn!(target: "v2", "paranoid record dropped: code {}", code_label(code));
        return Ok(());
        }
      let data = &rest[inner.len_utf8()..];
      if data.is_empty()
        {
        tracing::warn!(target: "v2", "paranoid record dropped: no data");
        return Ok(());
        }
      shared.kernel.put_paranoid(&live.vehicle, code, data, &live.ptoken);
      shared.sessions.tell_clients(&live.vehicle, b'E', body);
      if code == b'F'
        {
        shared.sessions.tell_clients(&live.vehicle, b'f', &crate::VERSION);
        }
      shared.sessions.tell_clients(&live.vehicle, b'T', "0");
      Ok(())
      }
    _ =>
      {
      tracing::warn!(target: "v2", "paranoid record dropped: unknown message type");
      Ok(())
      }
    }
  }

/// Routes a module command result to the waiting reply channel, or — when no command is pending — to every app and batch session as an unsolicited `c` line.
async fn deliver_result(shared: &Shared, live: &Live, payload: &str, reply: &V2Reply)
  {
  let result = u8::try_from(reply.result).unwrap_or(1);
  if let Some(id) = shared.kernel.commands().mp_head_match(&live.vehicle, reply.code)
    {
    shared.sessions.send_reply(id, payload.to_string());
    }
  else if shared.kernel.command_head(&live.vehicle).is_none()
    {
    // SPEC §7.4 (ApiV2.pm:1130-1134): the command queue is empty, so the
    // line is unsolicited - the second `c41` (the USSD text), a late `c8`
    // (script), or a reply that arrives after the 30 s timeout. It goes to
    // every app and batch session of the vehicle, and no command record is
    // made.
    shared.sessions.tell_clients(&live.vehicle, b'c', payload);
    return;
    }
  let fate = shared.kernel.command_reply(&live.vehicle, CoreReply
    {
    id: None,
    code: reply.code,
    result,
    output: reply.output.clone(),
    line: reply.line,
    }).await;
  if !matches!(fate, Ok(ovms_core::ReplyFate::Held { .. } | ovms_core::ReplyFate::Done(_)))
    {
    tracing::debug!(target: "v2", "command reply dropped");
    return;
    }
  tracing::info!(target: "v2", "command result {} {result}", reply.code);
  }

/// Stores a plain module record, first clearing any stored paranoid record of the same code.
fn store_record(shared: &Shared, live: &Live, code: u8, body: &str)
  {
  // SPEC §8.1: a later plain record of the code replaces a stored paranoid
  // one and clears the flag (`ApiV2.pm:1010-1014`).
  shared.kernel.clear_paranoid(&live.vehicle, code);
  store_metrics(&shared.kernel, &live.username, &live.vehicle, code, body);
  }

/// SPEC §7.5 (`ApiV2.pm:1229-1231`): with `history.log_records_seconds`
/// above 0, every stored module record is also a history row - type = the
/// record code, number 0, the raw payload as the module sent it, expiry
/// now + the configured seconds. This is the per-message log
/// (`log.history` in Perl) that `C32,<code>` reads; the covered codes are
/// the stored ones, never `g H h P p E c C A a`. The row goes through the
/// same bounded `H` queue.
fn queue_log_record(shared: &Shared, live: &Live, code: u8, body: &str)
  {
  // SPEC §7.5, §33.6: the message log writes no `L` row, so the server
  // keeps no location history. The last known position still updates
  // through `store_record`.
  if code == b'L'
    {
    return;
    }
  let seconds = i64::try_from(shared.config.load().history.log_records_seconds).unwrap_or(0);
  if seconds == 0
    {
    return;
    }
  // SPEC §7.5: the timestamp has whole-second resolution, as every history
  // row has, so two records of one code in the same second upsert.
  let now = unix_ms();
  let stamp = now - now.rem_euclid(1000);
  let record = NewHistory
    {
    vehicle_id: live.vehicle.clone(),
    record_type: (code as char).to_string(),
    record_number: 0,
    timestamp: stamp,
    lifetime: seconds,
    expires_at: stamp.saturating_add(seconds.saturating_mul(1000)),
    data: body.to_string(),
    // SPEC §33.7: only the notification log writes a subtype.
    subtype: None,
    };
  if let Err(err) = shared.kernel.queue_history(&record)
    {
    tracing::debug!(target: "v2", "log history: {err}");
    }
  }

/// Unpacks a record body into metrics and applies each one to the live store.
fn store_metrics(kernel: &ovms_core::Core, username: &str, vehicle: &str, code: u8, body: &str)
  {
  let units = stored_units_of(kernel, username, vehicle);
  let unpacked = unpack(code, body, units);
  if unpacked.dropped
    {
    tracing::debug!(target: "v2", "dropped record {}", code as char);
    return;
    }
  let at = unix_ms();
  for (name, value) in unpacked.metrics
    {
    if name.is_empty()
      {
      continue;
      }
    let Some(path) = metric_name_to_path(&name)
    else
      {
      continue;
      };
    if let Err(err) = kernel.apply(Change::Metric
      {
      username: username.to_string(),
      vehicle: vehicle.to_string(),
      path,
      value,
      source: Source::Mp,
      updated: at,
      })
      {
      tracing::warn!(target: "v2", "metric: {err}");
      }
    }
  }

/// The vehicle's unit flag from the stored `S` metric (`M` miles, otherwise km).
fn stored_units_of(kernel: &ovms_core::Core, username: &str, vehicle: &str) -> Unit
  {
  let Some(path) = metric_name_to_path("v2.S.1")
  else
    {
    return Unit::Km;
    };
  match kernel.live().metric(username, vehicle, &path).as_ref().map(|entry| entry.value.as_str())
    {
    Some("M") => Unit::Miles,
    _ => Unit::Km,
    }
  }

/// One live metric value by v2 record name, for the record renderers.
fn metric_value(shared: &Shared, username: &str, vehicle: &str, name: &str) -> Option<String>
  {
  let path = metric_name_to_path(name)?;
  shared.kernel.live().metric(username, vehicle, &path).map(|entry| entry.value)
  }

/// A record the module or the demo car actually has. A name that sits in two
/// tables (GPS speed is in `L` and `D`) does not by itself create the other one,
/// which is how an unsent `D` used to go out as zeros. Scans names only.
fn record_present(shared: &Shared, username: &str, vehicle: &str, code: u8) -> bool
  {
  let label = code as char;
  let exact = format!("v2.{label}");
  let prefix = format!("v2.{label}.");
  shared.kernel.live().any_metric_name(username, vehicle, |name| name == exact || name.starts_with(&prefix) || exclusive_code(name) == Some(code))
  }

/// Stores an opaque record body as the single `v2.<code>` metric, without unpacking.
fn store_raw(shared: &Shared, live: &Live, code: u8, body: &str)
  {
  if !code_stored(code)
    {
    tracing::debug!(target: "v2", "dropped message {}", code as char);
    return;
    }
  // SPEC §8.1: a later plain record of the code replaces a stored paranoid
  // one and clears the flag (`ApiV2.pm:1010-1014`).
  shared.kernel.clear_paranoid(&live.vehicle, code);
  let name = format!("v2.{}", code as char);
  let Some(path) = metric_name_to_path(&name)
  else
    {
    return;
    };
  let _ = shared.kernel.apply(Change::Metric
    {
    username: live.username.clone(),
    vehicle: live.vehicle.clone(),
    path,
    value: body.to_string(),
    source: Source::Mp,
    updated: unix_ms(),
    });
  }

/// Writes a module history record, inline for an acknowledged `h`, queued for an unacknowledged `H`.
async fn store_history(shared: &Shared, live: &Live, record: &HistoryRecord, acknowledged: bool) -> Result<(), ovms_core::CoreError>
  {
  let now = unix_ms();
  // SPEC §7.5, §14: the lifetime from the module is clamped to
  // `history.max_lifetime_days` days, read at use time so a reload applies
  // without a restart.
  let mut record = record.clone();
  record.lifetime = shared.kernel.clamp_history_lifetime(record.lifetime);
  let (timestamp, expires_at) = history_window(now, &record, acknowledged);
  let record = NewHistory
    {
    vehicle_id: live.vehicle.clone(),
    record_type: record.record_type.clone(),
    record_number: record.record_number,
    timestamp,
    lifetime: record.lifetime,
    expires_at,
    data: record.data.clone(),
    // SPEC §33.7: only the notification log writes a subtype.
    subtype: None,
    };
  // SPEC §7.5: an acknowledged `h` record is written inline, before the ack;
  // an unacknowledged `H` record joins the bounded write queue, so the
  // module's read loop never waits for the store.
  if acknowledged
    {
    shared.kernel.record_history(&record).await?;
    }
  else
    {
    shared.kernel.queue_history(&record)?;
    }
  Ok(())
  }

/// Publishes a module's group message and fans it out to the member sessions as `g` lines.
fn publish_group(shared: &Shared, live: &Live, group: &str, message: &str)
  {
  if !group_message_ok(message)
    {
    // SPEC §30 D3: a refused group message is dropped with one
    // rate-limited WARN; the module session stays up.
    warn_limited("v2", "group-message", "group message refused");
    return;
    }
  match shared.kernel.publish_group(&live.vehicle, group, message, unix_ms())
    {
    Ok(members) =>
      {
      let payload = format!("{},{group},{message}", live.vehicle);
      let seats = seat_lock(&shared.sessions.inner.seats);
      for member in members
        {
        if let Ok(id) = member.parse::<u64>()
          && let Some(seat) = seats.get(&id)
          && seat.down.try_send(Down::Out
            {
            code: b'g',
            payload: payload.clone(),
            }).is_err()
          {
          warn_limited("v2", &format!("downlink:{id}"), "downlink full");
          }
        }
      }
    Err(err) => tracing::warn!(target: "v2", "group message refused: {err}"),
    }
  }

/// Maps a notify type name to the core notify kind.
fn kind_of(name: &str) -> Option<NotifyKind>
  {
  match name
    {
    "info" => Some(NotifyKind::Info),
    "error" => Some(NotifyKind::Error),
    "alert" => Some(NotifyKind::Alert),
    _ => None,
    }
  }

/// Handles one decoded message from an app or batch session: pings, notifications, commands, push registrations, group subscribe, opaque record forwards.
async fn client_message<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, code: u8, _payload: &str, message: Message) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  match message
    {
    Message::Ping
      {
      ..
      } => emit(shared, pipe, live, peer, b'a', "").await?,
    Message::PingAck
      {
      ..
      } =>
      {
      }
    Message::Notify
      {
      kind,
      text,
      } =>
      {
      // SPEC §16: anybody can sign in as DEMO, so its apps send no
      // notifications: the text would go to every phone that registered.
      if live.vehicle.eq_ignore_ascii_case(ovms_core::DEMO_VEHICLE)
        {
        tracing::debug!(target: "v2", "notification from an app of the demo car dropped");
        }
      else if let Some(name) = notify_type(kind)
        && let Some(kind) = kind_of(name)
        {
        let _ = shared.kernel.notify(&live.vehicle, kind, "", &text, unix_ms(), Source::Mp);
        }
      }
    Message::Command
      {
      code,
      params,
      } => command_from_client(shared, pipe, live, peer, code, &params).await?,
    Message::Push(push) =>
      {
      // SPEC §30 E3: at most `[limits] push_registrations_per_minute` `p`
      // lines per session per minute; a registration over the limit is
      // dropped with one rate-limited WARN. The limit is read live from
      // the config on each use; `0` means no limit.
      if push_registration_allowed(live, shared.config.load().limits.push_registrations_per_minute)
        {
        if live.peer_id != 0
          {
          shared.kernel.name_peer(&live.username, &live.vehicle, live.peer_id, &push_client_name(push.push_type()));
          }
        let _ = store_push(shared, live, push).await;
        }
      else
        {
        warn_limited("v2", "push-registration", "push registration rate limited");
        }
      }
    Message::Subscribe
      {
      group,
      } => replay_group(shared, pipe, live, peer, &group).await?,
    Message::Dropped
      {
      ..
      } => tracing::debug!(target: "v2", "dropped message {}", code_label(code)),
    Message::Opaque
      {
      code,
      body,
      } if live.role == Role::App && code_stored(code) =>
      {
      if shared.kernel.registry().access(&live.principal, &live.vehicle, AccessMode::Command).is_ok()
        {
        shared.sessions.tell_module(&live.vehicle, Down::Forward
          {
          code,
          payload: body,
          });
        }
      else
        {
        tracing::debug!(target: "v2", "forward refused");
        }
      }
    Message::Paranoid
      {
      ..
      } => tracing::debug!(target: "v2", "discarded paranoid message"),
    _ => tracing::debug!(target: "v2", "dropped message {}", code_label(code)),
    }
  Ok(())
  }

/// SPEC §30 E3: the sliding one-minute window of `p` push registrations a
/// session may make. Records this attempt when it is allowed.
fn push_registration_allowed(live: &mut Live, limit: u64) -> bool
  {
  if limit == 0
    {
    return true;
    }
  let now = Instant::now();
  let window = Duration::from_secs(60);
  while live.push_at.front().is_some_and(|at| now.saturating_duration_since(*at) >= window)
    {
    live.push_at.pop_front();
    }
  if live.push_at.len() as u64 >= limit
    {
    return false;
    }
  live.push_at.push_back(now);
  true
  }

/// The client name of an MP app that registers for push: its login line names
/// no client, the push type tells the platform (owner, 2026-12-19).
fn push_client_name(push_type: &str) -> String
  {
  match push_type.to_ascii_lowercase().as_str()
    {
    "apns" => "iOS app (apns)".to_string(),
    "fcm" | "gcm" | "c2dm" => format!("Android app ({})", push_type.to_ascii_lowercase()),
    other => format!("App ({other})"),
    }
  }

/// Submits an app command to the core: `30`-`32` are served locally; a queued command streams its `c` lines back through a per-command reply task.
async fn command_from_client<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, code: u32, params: &str) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  if !shared.kernel.commands().demo_source(&live.vehicle, &crate::limits::address_prefix(peer.ip()).to_string())
    {
    return emit(shared, pipe, live, peer, b'c', &format!("{code},1,Too many commands. Wait a minute.")).await;
    }
  log_command(&CommandBody::Code
    {
    code,
    params: params.to_string(),
    });
  if matches!(code, 30..=32)
    {
    return server_command(shared, pipe, live, peer, code, params).await;
    }
  let (result, ticket) = match shared.kernel.submit_command(CommandRequest
    {
    username: live.username.clone(),
    vehicle_id: live.vehicle.clone(),
    principal: live.principal.clone(),
    interface: live.interface,
    body: CommandBody::Code
      {
      code,
      params: params.to_string(),
      },
    }).await
    {
    Ok(pair) => pair,
    Err(err) =>
      {
      tracing::warn!(target: "v2", "command: {err}");
      return emit(shared, pipe, live, peer, b'c', &format!("{code},1")).await;
      }
    };
  match result
    {
    SubmitResult::Queued(command_id) =>
      {
      let Some(ticket) = ticket
      else
        {
        return Ok(());
        };
      let (tx, mut rx) = mpsc::channel(128);
      shared.sessions.track_reply(command_id, tx);
      let down = live.down.clone();
      let sessions = shared.sessions.clone();
      tokio::spawn(async move
        {
        let mut done = ticket.done;
        let mut forwarded = false;
        loop
          {
          tokio::select!
            {
            line = rx.recv() =>
              {
              let Some(line) = line
              else
                {
                break;
                };
              forwarded = true;
              if let Some(down) = &down
                {
                let _ = down.send(Down::Out
                  {
                  code: b'c',
                  payload: line,
                  }).await;
                }
              }
            result = &mut done =>
              {
              while let Ok(line) = rx.try_recv()
                {
                forwarded = true;
                if let Some(down) = &down
                  {
                  let _ = down.send(Down::Out
                    {
                    code: b'c',
                    payload: line,
                    }).await;
                  }
                }
              if let Ok(done) = result
                && !forwarded
                && let Some(down) = &down
                {
                // The output of a list (codes 1 and 3) has one line for each
                // `c` line, with its number and count.
                let list = matches!(code, 1 | 3) && done.output.starts_with("0,");
                let payloads = if done.state == CommandState::Expired
                  {
                  vec![format!("{code},1,expired")]
                  }
                else if list
                  {
                  done.output.lines().map(|line| format!("{code},0,{line}")).collect()
                  }
                else
                  {
                  vec![mp_result_line(code, done.result.unwrap_or(1), &done.output)]
                  };
                for payload in payloads
                  {
                  let _ = down.send(Down::Out
                    {
                    code: b'c',
                    payload,
                    }).await;
                  }
                }
              break;
              }
            }
          }
        sessions.clear_reply(command_id);
        });
      Ok(())
      }
    SubmitResult::Answered(done) =>
      {
      let payload = mp_result_line(code, done.result.unwrap_or(1), &done.output);
      emit(shared, pipe, live, peer, b'c', &payload).await
      }
    SubmitResult::RateLimited if live.vehicle.eq_ignore_ascii_case(ovms_core::DEMO_VEHICLE) =>
      {
      emit(shared, pipe, live, peer, b'c', &format!("{code},1,The demo car is very busy. Wait a minute.")).await
      }
    SubmitResult::Offline | SubmitResult::QueueFull | SubmitResult::Rejected | SubmitResult::RateLimited =>
      {
      emit(shared, pipe, live, peer, b'c', &format!("{code},1")).await
      }
    }
  }

/// Handles a `g` subscribe: joins the app to the group (capped) and replays the group's retained messages.
async fn replay_group<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, group: &str) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  if !group_id_ok(group)
    {
    tracing::debug!(target: "v2", "dropped group id");
    return Ok(());
    }
  if live.role == Role::App && !live.groups.iter().any(|item| item == group)
    {
    if !group_count_ok(live.groups.len() + 1)
      {
      tracing::warn!(target: "v2", "group subscription cap");
      }
    else
      {
      live.groups.push(group.to_string());
      if let Err(err) = shared.kernel.subscribe_group(group, &live.session.to_string())
        {
        tracing::warn!(target: "v2", "group subscribe: {err}");
        }
      }
    }
  for last in shared.kernel.group_messages(group)
    {
    let payload = format!("{},{group},{}", last.vehicle_id, last.text);
    emit(shared, pipe, live, peer, b'g', &payload).await?;
    }
  Ok(())
  }

/// A printable log label for a record code: the character, or `0xNN` when it is not alphanumeric.
fn code_label(code: u8) -> String
  {
  if code.is_ascii_alphanumeric()
    {
    (code as char).to_string()
    }
  else
    {
    format!("0x{code:02X}")
    }
  }

/// Whether the principal may run the MP history commands: users and vehicles yes, API keys need a `read` or `admin` permission.
fn history_allowed(principal: &Principal) -> bool
  {
  match principal
    {
    Principal::User { .. } => true,
    Principal::ApiKey
      {
      permissions,
      ..
      } => permissions.iter().any(|item| item == "read" || item == "admin"),
    Principal::Vehicle { .. } => true,
    }
  }

/// Serves the server-side history commands `C30`/`C31`/`C32`, gated on read access and the command budget, and audits the call.
async fn server_command<IO>(shared: &Shared, pipe: &mut Pipe<IO>, live: &mut Live, peer: SocketAddr, code: u32, params: &str) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin,
  {
  let allowed = history_allowed(&live.principal)
    && shared.kernel.registry().access(&live.principal, &live.vehicle, AccessMode::Read).is_ok()
    && shared.kernel.commands().charge(&live.vehicle, &live.principal.rate_key());
  let lines = if allowed
    {
    match code
      {
      30 => command_30(shared, live).await,
      31 => command_31(shared, live, params).await,
      _ => command_32(shared, live, params).await,
      }
    }
  else
    {
    tracing::debug!(target: "v2", "history command refused");
    vec![format!("{code},1")]
    };
  let result = if lines.first().is_some_and(|line| line.starts_with(&format!("{code},1"))) { 1 } else { 0 };
  let _ = shared.kernel.commands().record(&NewAudit
    {
    created_at: unix_ms(),
    vehicle_id: live.vehicle.clone(),
    username: Some(live.username.clone()).filter(|name| !name.is_empty()),
    interface: live.interface.as_str().to_string(),
    text: format!("C{code},{}", redact_command_params(code, params)),
    code: Some(i64::from(code)),
    params: Some(redact_command_params(code, params)),
    result: Some(result),
    output: lines.first().cloned(),
    command_id: None,
    }).await;
  for line in lines
    {
    emit(shared, pipe, live, peer, b'c', &line).await?;
    }
  Ok(())
  }

/// `C30`: the GPRS utilisation history, grouped by day, newest day first, up to 90 groups.
async fn command_30(shared: &Shared, live: &Live) -> Vec<String>
  {
  let now = unix_ms();
  let rows = shared.kernel.history().query_newest(&HistoryFilter
    {
    vehicle_id: live.vehicle.clone(),
    record_type: Some("*-OVM-Utilisation".to_string()),
    from: None,
    to: None,
    now,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    // SPEC §7.5, §30 D2: the MP history starts at the current vehicle row's
    // `created_at`.
    since: vehicle_created_at(shared, &live.vehicle),
    }).await.unwrap_or_default();
  let mut days: HashMap<String, DayBucket> = HashMap::new();
  for row in rows
    {
    let day = history_day(row.timestamp);
    let entry = days.entry(day).or_insert_with(|| DayBucket
      {
      newest: row.timestamp,
      parts: Vec::new(),
      });
    entry.newest = entry.newest.max(row.timestamp);
    entry.parts.push((row.record_number, row.data));
    }
  let mut groups: Vec<(String, DayBucket)> = days.into_iter().collect();
  groups.sort_by(|left, right| right.1.newest.cmp(&left.1.newest).then(left.0.cmp(&right.0)));
  groups.truncate(90);
  if groups.is_empty()
    {
    return vec!["30,1,No GPRS utilisation data available".to_string()];
    }
  let total = groups.len();
  groups.into_iter().enumerate().map(|(index, (day, mut bucket))|
    {
    bucket.parts.sort_by_key(|(number, _)| *number);
    let data = bucket.parts.into_iter().map(|(_, data)| data).collect::<Vec<_>>().join(",");
    format!("30,0,{},{total},{day},{data}", index + 1)
    }).collect()
  }

/// `C31`: a per-record-type summary (distinct numbers, count, size, first/last stamps) of the history since a stamp, capped at `HISTORY_OUT_CAP` rows.
async fn command_31(shared: &Shared, live: &Live, since_text: &str) -> Vec<String>
  {
  let Some(since) = history_since(since_text)
  else
    {
    return vec!["31,1,No historical data available".to_string()];
    };
  let rows = history_after(shared, live, None, &since).await;
  if rows.is_empty()
    {
    return vec!["31,1,No historical data available".to_string()];
    }
  let mut types: HashMap<String, (HashSet<i64>, u64, u64, String, String)> = HashMap::new();
  for row in rows
    {
    let stamp = history_stamp(row.timestamp);
    let size = (row.record_type.len() + row.data.len() + row.vehicle_id.len() + 20) as u64;
    let entry = types.entry(row.record_type.clone()).or_insert_with(|| (HashSet::new(), 0, 0, stamp.clone(), stamp.clone()));
    entry.0.insert(row.record_number);
    entry.1 += 1;
    entry.2 += size;
    if stamp < entry.3
      {
      entry.3 = stamp.clone();
      }
    if stamp > entry.4
      {
      entry.4 = stamp;
      }
    }
  let mut rows: Vec<_> = types.into_iter().collect();
  rows.sort_by(|left, right| left.0.cmp(&right.0));
  rows.truncate(HISTORY_OUT_CAP);
  let total = rows.len();
  rows.into_iter().enumerate().map(|(index, (kind, (distinct, count, size, first, last)))|
    {
    format!("31,0,{},{total},{kind},{},{count},{size},{first},{last}", index + 1, distinct.len())
    }).collect()
  }

/// `C32`: the raw history rows of one record type since a stamp, capped at `C32_OUT_CAP`.
async fn command_32(shared: &Shared, live: &Live, params: &str) -> Vec<String>
  {
  let mut parts = params.splitn(2, ',');
  let record_type = parts.next().unwrap_or("").trim().to_string();
  let since_text = parts.next().unwrap_or("");
  let Some(since) = history_since(since_text)
  else
    {
    return vec!["32,1,No historical data available".to_string()];
    };
  if record_type.is_empty()
    {
    return vec!["32,1,No historical data available".to_string()];
    }
  let mut rows = history_after(shared, live, Some(record_type), &since).await;
  rows.sort_by(|left, right| left.timestamp.cmp(&right.timestamp).then(left.record_number.cmp(&right.record_number)));
  if rows.len() > C32_OUT_CAP
    {
    let skip = rows.len() - C32_OUT_CAP;
    rows.drain(0..skip);
    }
  if rows.is_empty()
    {
    return vec!["32,1,No historical data available".to_string()];
    }
  let total = rows.len();
  rows.into_iter().enumerate().map(|(index, row)| format!("32,0,{},{total},{},{},{},{}", index + 1, row.record_type, history_stamp(row.timestamp), row.record_number, row.data)).collect()
  }

/// The history rows since a stamp, read from the D2 floor; the caller sorts and caps them.
async fn history_after(shared: &Shared, live: &Live, record_type: Option<String>, since: &str) -> Vec<ovms_store::HistoryRecord>
  {
  let now = unix_ms();
  let rows = shared.kernel.history().query_newest(&HistoryFilter
    {
    vehicle_id: live.vehicle.clone(),
    record_type,
    from: None,
    to: None,
    now,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    // SPEC §7.5, §30 D2: the MP history starts at the current vehicle row's
    // `created_at`.
    since: vehicle_created_at(shared, &live.vehicle),
    }).await.unwrap_or_default();
  rows.into_iter().filter(|row| history_stamp(row.timestamp).as_str() > since).collect()
  }

/// The current vehicle row's `created_at`, the D2 floor (SPEC §7.5). A
/// vehicle the cache no longer holds has no floor: the read is already
/// refused elsewhere, and inventing one here would hide rows the caller
/// can still reach.
fn vehicle_created_at(shared: &Shared, vehicle_id: &str) -> Option<i64>
  {
  shared.kernel.registry().vehicle(vehicle_id).map(|row| row.created_at)
  }

/// Validates and stores a `p` push registration; keyed registrations re-check the vehicle and its password.
async fn store_push(shared: &Shared, live: &Live, push: PushRegistration) -> Result<(), AuthError>
  {
  let vehicle = push.vehicle_id().unwrap_or(&live.vehicle).to_string();
  if let PushRegistration::Keyed
    {
    vehicle_id,
    vehicle_password,
    ..
    } = &push
    {
    let Some(cached) = shared.kernel.registry().vehicle(vehicle_id)
    else
      {
      tracing::warn!(target: "v2", "push registration rejected");
      return Ok(());
      };
    if !cached.owner_username.eq_ignore_ascii_case(&live.username)
      {
      tracing::warn!(target: "v2", "push registration rejected");
      return Ok(());
      }
    let secret = shared.auth.vehicle_secret(&vehicle).await?;
    let Some(secret) = secret
    else
      {
      return Ok(());
      };
    if !ct_eq(secret.as_bytes(), vehicle_password.as_bytes())
      {
      tracing::warn!(target: "v2", "push registration rejected");
      return Ok(());
      }
    }
  shared.kernel.registry().save_push(&NewPush
    {
    vehicle_id: vehicle.clone(),
    app_id: push.app_id().to_string(),
    push_type: push.push_type().to_string(),
    key_type: push.key_type().to_string(),
    token: push.token().to_string(),
    at: unix_ms(),
    // Stage 5 SEC0-2: a mail registration waits for its confirmation link,
    // exactly as `vehicle.push.create` does. Every other type carries none.
    verified: !push.push_type().eq_ignore_ascii_case("mail"),
    // SPEC §33.1: MP `p` registration of the same app_id clears the HTTP
    // fields (`sid`, `api_key_id`, `types`, `name`, `via`).
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await.map_err(|err|
      {
      match err
        {
        ovms_core::CoreError::Store(err) => AuthError::Store(err),
        other => AuthError::Invalid(other.to_string()),
        }
      })?;
  // The same confirmation mail as the REST path, with the same per-user
  // budget. Over the budget the registration is kept and no mail goes out.
  if push.push_type().eq_ignore_ascii_case("mail")
    {
    confirm_mail_push(shared, &live.username, &vehicle, push.app_id()).await;
    }
  Ok(())
  }

/// Stage 5 SEC0-2: the confirmation mail of an MP `p` mail registration.
/// It is the same mail `vehicle.push.create` sends. A missing `public_url`,
/// a spent budget or a refused send keeps the registration unverified and
/// logs one line; the `p` command itself has no answer for it.
async fn confirm_mail_push(shared: &Shared, owner: &str, vehicle_id: &str, app_id: &str)
  {
  let config = shared.config.load();
  let Some(saved) = shared.kernel.registry().list_push(vehicle_id).await.ok().and_then(|rows| rows.into_iter().find(|row| row.app_id == app_id))
  else
    {
    return;
    };
  if let Err(err) = ovms_push::send_confirmation(&shared.auth, &shared.core, &shared.mail, &shared.push_confirm, &ovms_push::ui_base(&config.http.public_url, &config.http.ui_path), &config.server.public_name, owner, vehicle_id, &saved, &saved.token).await
    {
    match err
      {
      ovms_push::ConfirmError::RateLimited { .. } => tracing::warn!(target: "v2", "push confirmation rate limited for vehicle {vehicle_id}"),
      other => tracing::warn!(target: "v2", "push confirmation not sent for vehicle {vehicle_id}: {other}"),
      }
    }
  }

#[cfg(test)]
mod records
  {
  use super::
    {
    sent_record,
    login_records,
    };
  use std::collections::HashMap;

  #[test]
  fn no_synthesized_d_when_the_module_never_sent_d()
    {
    let mut map = HashMap::new();
    map.insert("v2.S.0".to_string(), "1".to_string());
    map.insert("v2.L.0".to_string(), "1".to_string());
    map.insert("v.p.speed".to_string(), "55".to_string());
    let codes: Vec<u8> = login_records(&map).into_iter().map(|(code, _)| code).collect();
    assert!(codes.contains(&b'S'), "{codes:?}");
    assert!(codes.contains(&b'L'), "{codes:?}");
    assert!(!codes.contains(&b'D'), "{codes:?}");
    assert!(!sent_record(&map, b'D'));
    }
  }

#[cfg(test)]
mod push_client
  {
  #[test]
  fn push_type_names_the_platform()
    {
    assert_eq!(super::push_client_name("apns"), "iOS app (apns)");
    assert_eq!(super::push_client_name("FCM"), "Android app (fcm)");
    assert_eq!(super::push_client_name("gcm"), "Android app (gcm)");
    assert_eq!(super::push_client_name("mail"), "App (mail)");
    }
  }

#[cfg(test)]
mod copy_cost
  {
  use std::time::Duration;

  use ovms_core::
    {
    Change,
    Core,
    CoreLimits,
    Source,
    };
  use ovms_store::
    {
    CoreStore,
    Engine,
    HistoryStore,
    NewUser,
    NewVehicle,
    };

  use super::store_metrics;

  /// Test helper: a temporary SQLite-backed core with default-ish limits.
  async fn kernel() -> Core
    {
    let dir = std::env::temp_dir().join(format!("ovms-s-copy-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos()));
    std::fs::create_dir_all(&dir).expect("temp");
    let url = format!("sqlite:{}", dir.join("core.db").display());
    let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
    let limits = CoreLimits
      {
      metrics_per_vehicle: 4_096,
      command_timeout: Duration::from_secs(30),
      ..CoreLimits::default()
      };
    Core::open(store, HistoryStore::none(), limits).await.expect("core")
    }

  /// Test helper: a `LOAD` vehicle owned by user `load`, seeded with `count` metrics; returns (username, vehicle id).
  async fn seed(core: &Core, count: usize) -> (String, String)
    {
    let owner = core.registry().create_user(&NewUser
      {
      username: "load".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: 1_700_000_000_000,
      }).await.expect("user");
    core.registry().create_vehicle(&NewVehicle
      {
      vehicle_id: "LOAD".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: vec![7; 24],
      password_ciphertext: vec![1, 2, 3],
      is_public: false,
      disabled: false,
      created_at: 1_700_000_000_000,
        phone: String::new(),
      }).await.expect("vehicle");
    let cached = core.registry().vehicle("LOAD").expect("cache");
    for index in 0..count
      {
      core.apply(Change::Metric
        {
        username: cached.owner_username.clone(),
        vehicle: cached.vehicle_id.clone(),
        path: format!("n/{index}"),
        value: "0".to_string(),
        source: Source::Server,
        updated: 1_700_000_000_000,
        }).expect("seed");
      }
    (cached.owner_username, cached.vehicle_id)
    }

  /// Test helper: the (writes, copied entries) delta that storing one `S` record costs.
  fn cost(core: &Core, username: &str, vehicle: &str) -> (u64, u64)
    {
    let live = core.live();
    let writes = live.writes();
    let copied = live.copied_entries();
    let payload = std::iter::repeat_n("1", 42).collect::<Vec<_>>().join(",");
    store_metrics(core, username, vehicle, b'S', &payload);
    (live.writes() - writes, live.copied_entries() - copied)
    }

  #[tokio::test]
  async fn mp_record_unpack_does_not_copy_metric_set()
    {
    let small = kernel().await;
    let (user, vehicle) = seed(&small, 10).await;
    let (writes_small, copied_small) = cost(&small, &user, &vehicle);
    let large = kernel().await;
    let (user, vehicle) = seed(&large, 2_000).await;
    let (writes_large, copied_large) = cost(&large, &user, &vehicle);
    assert_eq!(writes_small, writes_large);
    assert!((30..=60).contains(&writes_small), "writes {writes_small}");
    assert_eq!(copied_small, copied_large);
    assert!(copied_small <= 1, "copied {copied_small}");
    assert!(copied_large < 2_000, "copied {copied_large}");
    }
  }

#[cfg(test)]
mod panic_hook
  {
  use super::*;
  use crate::Config;
  use ovms_store::
    {
    NewUser,
    NewVehicle,
    };
  use tokio::io::
    {
    AsyncBufReadExt,
    AsyncWriteExt,
    BufReader,
    };
  use tokio::net::TcpStream;

  const VEHICLE_PW: &str = "panpass12";

  /// SPEC §30 E4: a panic on any session path still releases the seat, the
  /// module slot and the uplink (online state), through the guard's `Drop`.
  /// The normal path first: a live module session holds the uplink, then
  /// the panic, then the guard runs.
  #[tokio::test]
  async fn session_panic_releases_seat()
    {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!("ovms-panic-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen = "127.0.0.1:0".to_string();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen.clear();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    let server = crate::test_start(config).await.expect("start");
    let addr = server.bound.mp.expect("mp");
    let vehicle = "PANIC";
    let auth = server.handle.auth();
    let kernel = server.handle.kernel();
    let user = kernel.registry().create_user(&NewUser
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
    let (nonce, ciphertext) = auth.seal_vehicle_password(vehicle, VEHICLE_PW).expect("seal");
    kernel.registry().create_vehicle(&NewVehicle
      {
      vehicle_id: vehicle.to_string(),
      owner_id: user.id,
      name: None,
      password_nonce: nonce.to_vec(),
      password_ciphertext: ciphertext,
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
      phone: String::new(),
      }).await.expect("vehicle");
    // Normal path first: the module logs in and holds the uplink.
    let stream = TcpStream::connect(addr).await.expect("connect");
    stream.set_nodelay(true).unwrap();
    let (read, mut write) = stream.into_split();
    let token = "t0001abcdefghijklmnop";
    let digest = ovms_v2::digest_b64(VEHICLE_PW, token).expect("digest");
    write.write_all(format!("MP-C 0 {token} {digest} {vehicle}\r\n").as_bytes()).await.unwrap();
    let mut reader = BufReader::new(read);
    let mut welcome = String::new();
    reader.read_line(&mut welcome).await.unwrap();
    assert!(welcome.starts_with("MP-S 0 "), "{welcome}");
    // The panic: the next line kills the session task ...
    PANIC_ON_LINE.store(true, Ordering::Relaxed);
    write.write_all(b"A\r\n").await.unwrap();
    // ... and the drop guard still runs the session cleanup.
    let mut ended = false;
    for _ in 0..40
      {
      if server.lines.lock().expect("lines").iter().any(|line| line.contains("session ended"))
        {
        ended = true;
        break;
        }
      tokio::time::sleep(std::time::Duration::from_millis(50)).await;
      }
    PANIC_ON_LINE.store(false, Ordering::Relaxed);
    assert!(ended, "the drop guard ran the session cleanup");
    // The uplink (online state) and the module slot are released.
    assert_eq!(kernel.hubs().presence("driver", vehicle).uplink, UplinkKind::None);
    // A fresh module login for the vehicle succeeds.
    let stream = TcpStream::connect(addr).await.expect("reconnect");
    stream.set_nodelay(true).unwrap();
    let (read, mut write) = stream.into_split();
    let digest = ovms_v2::digest_b64(VEHICLE_PW, "t0002abcdefghijklmnop").expect("digest");
    write.write_all(format!("MP-C 0 t0002abcdefghijklmnop {digest} {vehicle}\r\n").as_bytes()).await.unwrap();
    let mut reader = BufReader::new(read);
    let mut again = String::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), reader.read_line(&mut again)).await.unwrap();
    assert!(again.starts_with("MP-S 0 "), "{again}");
    let _ = server.stop().await;
    let _ = std::fs::remove_dir_all(dir);
    }
  }
