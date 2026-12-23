// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Live `/api/v2/ws` sessions. A registry change ends the subscriptions that
//! lost access without waiting for the next poll.

use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };

use std::sync::Mutex;
use tokio::sync::mpsc;

#[derive(Clone)]
pub struct WsBoard
  {
  inner: Arc<Inner>,
  }

struct Inner
  {
  next: AtomicU64,
  seats: Mutex<Vec<Seat>>,
  }

struct Seat
  {
  id: u64,
  user: String,
  /// The sign-in session the socket holds: `session:<hash hex>` for a cookie
  /// socket, `family:<sid>` for a JWT socket, `None` for an API key. The
  /// board closes one session's sockets by it (SPEC §9.2).
  key: Option<String>,
  tx: mpsc::Sender<Lost>,
  }

/// Why a subscription or the socket must end.
#[derive(Clone)]
pub enum Lost
  {
  User,
  /// One sign-in session ended (`me.sessions.delete`); the sockets holding
  /// it close with 4401 (SPEC §9.2).
  Session
    {
    key: String,
    },
  Vehicle
    {
    id: String,
    reason: &'static str,
    },
  /// The process is stopping. The socket sends a close frame and ends.
  Shutdown,
  }

impl Default for WsBoard
  {
  /// A fresh, empty board.
  fn default() -> Self
    {
    Self::new()
    }
  }

impl WsBoard
  {
  /// A new board with no seats.
  pub fn new() -> Self
    {
    Self
      {
      inner: Arc::new(Inner
        {
        next: AtomicU64::new(1),
        seats: Mutex::new(Vec::new()),
        }),
      }
    }

  /// Registers a socket's seat and returns its seat id: one user (and, when
  /// known, one sign-in session) holding one subscription channel.
  pub fn join(&self, user: String, key: Option<String>, tx: mpsc::Sender<Lost>) -> u64
    {
    let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
    self.inner.seats.lock().expect("ws board").push(Seat
      {
      id,
      user,
      key,
      tx,
      });
    id
    }

  /// Removes the seat when its socket ends. Id `0` (a seat that never
  /// joined) is ignored.
  pub fn leave(&self, id: u64)
    {
    if id == 0
      {
      return;
      }
    self.inner.seats.lock().expect("ws board").retain(|seat| seat.id != id);
    }

  /// SPEC §14, decision E2: the seats one account holds, so the upgrade can
  /// refuse a new socket the way a full server is refused.
  pub fn user_count(&self, username: &str) -> usize
    {
    self.inner.seats.lock().expect("ws board").iter().filter(|seat| seat.user.eq_ignore_ascii_case(username)).count()
    }

  /// Ends every seat of the account and returns how many sockets got the
  /// note (they close with 4401; SPEC §9.1 counts them).
  pub fn user(&self, username: &str) -> usize
    {
    self.send(username, Lost::User)
    }

  /// Closes the sockets that hold a sign-in session with 4401: the session
  /// key of a cookie row is `session:<hash hex>`, of a token family
  /// `family:<sid>` (SPEC §9.2).
  pub fn session(&self, key: &str)
    {
    let note = Lost::Session
      {
      key: key.to_string(),
      };
    let seats = self.inner.seats.lock().expect("ws board");
    for seat in seats.iter().filter(|seat| seat.key.as_deref() == Some(key))
      {
      let _ = seat.tx.try_send(note.clone());
      }
    }

  /// Tells every seat the process is stopping (SPEC §12 shutdown).
  pub fn close_all(&self)
    {
    let seats = self.inner.seats.lock().expect("ws board");
    for seat in seats.iter()
      {
      let _ = seat.tx.try_send(Lost::Shutdown);
      }
    }

  /// Notifies every seat that holds the vehicle and returns how many got
  /// the note (SPEC §9.1 counts the closed sessions).
  pub fn vehicle(&self, vehicle_id: &str, reason: &'static str) -> usize
    {
    let note = Lost::Vehicle
      {
      id: vehicle_id.to_string(),
      reason,
      };
    let seats = self.inner.seats.lock().expect("ws board");
    let mut told = 0usize;
    for seat in seats.iter()
      {
      if seat.tx.try_send(note.clone()).is_ok()
        {
        told += 1;
        }
      }
    told
    }

  /// SPEC §8.4 "Revoking": one grantee lost one vehicle. Only that grantee's
  /// seats are told, so the owner's and an admin's subscriptions stay.
  pub fn grant_ended(&self, username: &str, vehicle_id: &str)
    {
    let note = Lost::Vehicle
      {
      id: vehicle_id.to_string(),
      reason: "unavailable",
      };
    let seats = self.inner.seats.lock().expect("ws board");
    for seat in seats.iter().filter(|seat| seat.user.eq_ignore_ascii_case(username))
      {
      let _ = seat.tx.try_send(note.clone());
      }
    }

  /// Delivers `note` to every seat of the account and returns how many
  /// accepted it. The shared delivery path behind `user`.
  fn send(&self, username: &str, note: Lost) -> usize
    {
    let seats = self.inner.seats.lock().expect("ws board");
    let mut told = 0usize;
    for seat in seats.iter().filter(|seat| seat.user.eq_ignore_ascii_case(username))
      {
      if seat.tx.try_send(note.clone()).is_ok()
        {
        told += 1;
        }
      }
    told
    }
  }
