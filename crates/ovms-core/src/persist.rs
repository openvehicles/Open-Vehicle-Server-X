// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The in-memory half of the persisted vehicle state (SPEC §7.6).
//!
//! The writer task (`ovms-server-x`) renders the plain records from the
//! LiveStore at flush time; this store holds only what no render can
//! produce again: the paranoid slots (`EM`, opaque by design), the vehicle's
//! paranoid token, the latest-record time and the dirty set. Plain records
//! are never copied here — the LiveStore keeps their metrics.

use std::collections::
  {
  BTreeMap,
  HashMap,
  };
use std::sync::
  {
  atomic::
    {
    AtomicBool,
    Ordering,
    },
  Arc,
  };

use parking_lot::Mutex;
use tokio::sync::Notify;

/// One stored record of one vehicle (SPEC §7.6). For a paranoid record the
/// `msg` is the opaque payload after the inner code, never decrypted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistRecord
  {
  pub msg: String,
  /// UTC ms: the time the record was received.
  pub msg_time: i64,
  pub paranoid: bool,
  /// The paranoid token the record was encrypted with. A record whose
  /// token differs from the vehicle's current one is invalid: kept, but
  /// never replayed or served (`ApiV2.pm:1002-1005`).
  pub ptoken: String,
  }

#[derive(Default)]
struct VehiclePersist
  {
  ptoken: String,
  last_update: Option<i64>,
  /// The paranoid slots, by inner record code. A plain record of the same
  /// code replaces a paranoid one (`ApiV2.pm:1010-1014`), so the plain
  /// arrival clears the slot.
  paranoid: BTreeMap<u8, PersistRecord>,
  /// The stored token of each plain record row (SPEC §7.6): what Perl kept
  /// in `ovms_carmessages.m_ptoken` (`ApiV2.pm:1228` stores the session's
  /// token with every row). Only rows that carry one are held. The plain
  /// records themselves live in the LiveStore as metrics; this holds the
  /// one thing no render can produce again.
  plain_tokens: BTreeMap<u8, String>,
  dirty: bool,
  }

/// The dirty set and the paranoid state of every vehicle. Shared by cloning
/// the `Arc`.
#[derive(Clone, Default)]
pub struct Persist
  {
  inner: Arc<Mutex<HashMap<String, VehiclePersist>>>,
  /// Set with every wake request; the writer task clears it before it
  /// flushes, so a wake during a flush is not lost.
  wake: Arc<AtomicBool>,
  changed: Arc<Notify>,
  }

impl Persist
  {
  /// An empty store.
  pub fn new() -> Self
    {
    Self::default()
    }

  /// The vehicle's state, creating it when absent (every caller needs it).
  fn entry<'a>(inner: &'a mut HashMap<String, VehiclePersist>, vehicle: &str) -> &'a mut VehiclePersist
    {
    inner.entry(vehicle.to_string()).or_default()
    }

  /// A change for this vehicle: the vehicle joins the next flush and its
  /// latest-record time advances to `at` (SPEC §7.6, `last_update`). The
  /// writer's interval covers it; only a module drop wakes the writer at
  /// once (SPEC §7.6).
  pub fn mark_dirty(&self, vehicle: &str, at: i64)
    {
    let mut guard = self.inner.lock();
    let state = Self::entry(&mut guard, vehicle);
    state.last_update = Some(state.last_update.map_or(at, |held| held.max(at)));
    state.dirty = true;
    }

  /// `ET<token>`: store the vehicle's paranoid token. `true` when it
  /// changed, which invalidates every stored paranoid record that carries
  /// another token — they keep their own token and are filtered at replay
  /// and serving (`ApiV2.pm:1002-1005`).
  pub fn set_token(&self, vehicle: &str, token: &str) -> bool
    {
    let mut guard = self.inner.lock();
    let state = Self::entry(&mut guard, vehicle);
    let changed = state.ptoken != token;
    state.ptoken = token.to_string();
    state.dirty = true;
    changed
    }

  /// `EM<code><data>`: store the record in the slot of `<code>` with the
  /// paranoid flag and the token, replacing the plain record of that code
  /// (`ApiV2.pm:1006-1014`). The latest-record time advances.
  pub fn put_paranoid(&self, vehicle: &str, code: u8, msg: &str, token: &str, at: i64)
    {
    let mut guard = self.inner.lock();
    let state = Self::entry(&mut guard, vehicle);
    state.paranoid.insert(code, PersistRecord
      {
      msg: msg.to_string(),
      msg_time: at,
      paranoid: true,
      ptoken: token.to_string(),
      });
    state.last_update = Some(state.last_update.map_or(at, |held| held.max(at)));
    state.dirty = true;
    }

  /// A plain record of this code arrived, so the paranoid slot goes
  /// (`ApiV2.pm:1010-1014`: a later plain record replaces it). The slot is
  /// removed from the flush, whose render then covers the code again.
  pub fn clear_paranoid(&self, vehicle: &str, code: u8)
    {
    let mut guard = self.inner.lock();
    if let Some(state) = guard.get_mut(vehicle)
      {
      state.paranoid.remove(&code);
      }
    }

  /// The vehicle's paranoid token and latest-record time.
  pub fn state(&self, vehicle: &str) -> (String, Option<i64>)
    {
    let guard = self.inner.lock();
    guard.get(vehicle).map(|state| (state.ptoken.clone(), state.last_update)).unwrap_or((String::new(), None))
    }

  /// The paranoid slots of one vehicle, in code order. The replay and the
  /// serving paths filter the invalid ones (token mismatch) themselves.
  pub fn paranoid_records(&self, vehicle: &str) -> Vec<(u8, PersistRecord)>
    {
    let guard = self.inner.lock();
    guard.get(vehicle).map(|state| state.paranoid.iter().map(|(code, record)| (*code, record.clone())).collect()).unwrap_or_default()
    }

  /// The paranoid record of one code, valid only when its token still
  /// matches the vehicle's (`ApiV2.pm:1002-1005`).
  pub fn paranoid_record(&self, vehicle: &str, code: u8, ptoken: &str) -> Option<PersistRecord>
    {
    self.raw_record(vehicle, code).filter(|record| record.ptoken == ptoken)
    }

  /// The paranoid slot of one code whatever its token.
  pub fn raw_record(&self, vehicle: &str, code: u8) -> Option<PersistRecord>
    {
    let guard = self.inner.lock();
    guard.get(vehicle).and_then(|state| state.paranoid.get(&code)).cloned()
    }

  /// The vehicles with changes since the last take, clearing the flags. A
  /// failed flush re-marks through [`Self::mark_dirty`] without a time.
  pub fn take_dirty(&self) -> Vec<String>
    {
    let mut guard = self.inner.lock();
    let mut dirty = Vec::new();
    guard.retain(|vehicle, state|
      {
      if state.dirty
        {
        state.dirty = false;
        dirty.push(vehicle.clone());
        }
      true
      });
    dirty
    }

  /// A flush could not write this vehicle: it joins the next run again.
  /// The time does not move, so the failed rows keep their record times.
  pub fn remark_dirty(&self, vehicle: &str)
    {
    let mut guard = self.inner.lock();
    Self::entry(&mut guard, vehicle).dirty = true;
    }

  /// The vehicle is gone (deleted, or its owner removed): every in-memory
  /// trace goes, with the CoreStore rows the store deleted. A change of
  /// owner (SPEC §25 decision 22) does not come here: the paranoid slots,
  /// the tokens and the latest-record time stay with the vehicle.
  pub fn drop_vehicle(&self, vehicle: &str)
    {
    self.inner.lock().remove(vehicle);
    }

  /// SPEC §7.6, loading: seed one vehicle's state from the store without a
  /// dirty mark, so the first flush does not write the rows straight back.
  /// `plain_tokens` carries the stored token of each plain record row that
  /// has one (`ovms_carmessages.m_ptoken`, SPEC §8.3).
  pub fn seed(&self, vehicle: &str, ptoken: String, last_update: Option<i64>, paranoid: Vec<(u8, PersistRecord)>, plain_tokens: Vec<(u8, String)>)
    {
    let mut guard = self.inner.lock();
    let state = Self::entry(&mut guard, vehicle);
    state.ptoken = ptoken;
    state.last_update = last_update;
    state.paranoid = paranoid.into_iter().collect();
    state.plain_tokens = plain_tokens.into_iter().collect();
    }

  /// The stored token of one plain record row (SPEC §8.3, the v1
  /// `/api/protocol` `m_ptoken`): empty when the row was written by this
  /// server, which stores no token on a plain row.
  pub fn plain_token(&self, vehicle: &str, code: u8) -> String
    {
    self.inner.lock().get(vehicle).and_then(|state| state.plain_tokens.get(&code).cloned()).unwrap_or_default()
    }

  /// The flush wrote the code's plain row: the store row now holds no
  /// token, so the seeded one goes, as Perl's new row would
  /// (`ApiV2.pm:1228`).
  pub fn clear_plain_token(&self, vehicle: &str, code: u8)
    {
    if let Some(state) = self.inner.lock().get_mut(vehicle)
      {
      state.plain_tokens.remove(&code);
      }
    }

  /// The writer task flushes now. The flag keeps a wake raised while the
  /// task is not yet waiting from being lost.
  pub fn wake(&self)
    {
    self.wake.store(true, Ordering::Release);
    self.changed.notify_waiters();
    }

  /// Whether a wake was requested since the last check, and clear it.
  pub fn take_wake(&self) -> bool
    {
    self.wake.swap(false, Ordering::AcqRel)
    }

  /// Wait until a wake is requested.
  pub async fn changed(&self)
    {
    if self.take_wake()
      {
      return;
      }
    let notified = self.changed.notified();
    if self.take_wake()
      {
      return;
      }
    notified.await;
    }
  }
