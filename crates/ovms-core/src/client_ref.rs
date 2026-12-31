// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Safe command retry references (SPEC §33.4).
//!
//! A `client_ref` of `vehicle.commands.create` is held for the key (user,
//! vehicle, reference); the user of an API key is its owner. A repeat with
//! an equal body answers with the first command and sends nothing; a repeat
//! with a different body is a conflict. The map lives in memory only: a
//! restart loses every reference. Expired entries leave on the holder's
//! next insert, and all users are swept at most once a minute. One user
//! holds at most the configured number of live references; a new reference
//! over the cap is refused, and a held reference is never dropped.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::
  {
  Duration,
  Instant,
  };

use parking_lot::Mutex;
use sha2::
  {
  Digest,
  Sha256,
  };
use tokio::sync::
  {
  Mutex as AsyncMutex,
  OwnedMutexGuard,
  };

use crate::command::CommandBody;

/// The whole-user sweep runs at most once in this interval (SPEC §33.4);
/// an insert only cleans the inserting user's own entries.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// The key of one reference: the caller's user (an API key's owner), the
/// vehicle, and the reference. The user and the vehicle are lower cased, so
/// two spellings of one name never share a reference (SPEC §33.4).
type RefKey = (String, String, uuid::Uuid);

/// The state of one reference. `body_hash` is the SHA-256 of the canonical
/// body, so no PIN or other secret parameter stays in memory (SPEC §33.4).
/// `id` is `None` from the reservation until the first command is accepted;
/// while it is `None`, the holder of the entry's guard is submitting, and
/// every other request with the same reference waits for it.
struct State
  {
  body_hash: [u8; 32],
  /// When the reservation was made, and then when the first command was
  /// accepted: the time the retention runs from (SPEC §33.4).
  at: Instant,
  id: Option<uuid::Uuid>,
  }

struct Entry
  {
  state: Mutex<State>,
  /// Held from the reservation until the first command is confirmed or
  /// released, so two requests with the same key send one command. The
  /// arc is what an owned guard is built from.
  in_flight: Arc<AsyncMutex<()>>,
  }

/// The live references of one user (SPEC §33.4: held per user).
#[derive(Default)]
struct UserRefs
  {
  entries: HashMap<RefKey, Arc<Entry>>,
  }

/// The reference map of the command router. Bounded: an insert cleans its
/// user's expired entries, all users are swept at most once a minute, and
/// one user holds at most the configured number of live references.
#[derive(Default)]
struct Map
  {
  users: HashMap<String, UserRefs>,
  swept: Option<Instant>,
  }

/// The outcome of a reservation (SPEC §33.4).
pub enum Reserve
  {
  /// The caller holds the reservation. It must [`ClientRefs::confirm`] it
  /// when the command is accepted, or [`ClientRefs::release`] it when the
  /// command is refused, so the retry is a first request.
  First(Reservation),
  /// An equal body is already held; the answer is the first command.
  Repeat(uuid::Uuid),
  /// The reference is held with a different body.
  Conflict,
  /// The user is at the per-user cap: a NEW reference is refused with
  /// `429` `rate_limited`, and nothing is sent. The value is the time
  /// until the user's oldest reference expires, in seconds (SPEC §33.4).
  Limited(u64),
  }

/// The in-flight reservation of one reference. Holding it keeps every other
/// request with the same reference waiting.
pub struct Reservation
  {
  key: RefKey,
  entry: Arc<Entry>,
  _guard: OwnedMutexGuard<()>,
  }

/// The reference map of the command router (SPEC §33.4).
#[derive(Default)]
pub struct ClientRefs
  {
  map: Mutex<Map>,
  }

impl ClientRefs
  {
  /// Reserve `client_ref` for (user, vehicle) with `body`. `minutes` is the
  /// live `[limits] command_ref_minutes` and `per_user` the live
  /// `[limits] command_refs_per_user`; the caller never calls this with
  /// `minutes` of `0`, where the member is accepted and ignored, and a
  /// `per_user` of `0` means no cap (SPEC §33.4).
  pub async fn reserve(&self, user: &str, vehicle: &str, client_ref: uuid::Uuid, body: &CommandBody, minutes: u64, per_user: u64) -> Reserve
    {
    self.reserve_at(user, vehicle, client_ref, body, minutes, per_user, Instant::now()).await
    }

  /// As [`Self::reserve`], at the time given. The split keeps the expiry
  /// rule testable without waiting out the window.
  #[allow(clippy::too_many_arguments)]
  async fn reserve_at(&self, user: &str, vehicle: &str, client_ref: uuid::Uuid, body: &CommandBody, minutes: u64, per_user: u64, now: Instant) -> Reserve
    {
    let key = key_of(user, vehicle, client_ref);
    let keep = Duration::from_secs(minutes.saturating_mul(60));
    let hash = body_hash(body);
    loop
      {
      let existing =
        {
        let map = self.map.lock();
        map.users.get(&key.0).and_then(|user| user.entries.get(&key)).cloned()
        };
      let Some(entry) = existing
        else
          {
          // The reservation is taken before the command is sent: the guard
          // is locked before the entry enters the map, so a second request
          // with the same key waits instead of sending (SPEC §33.4).
          let entry = Arc::new(Entry
            {
            state: Mutex::new(State
              {
              body_hash: hash,
              at: now,
              id: None,
              }),
            in_flight: Arc::new(AsyncMutex::new(())),
            });
          let guard = entry.in_flight.clone().lock_owned().await;
          let placed =
            {
            let mut map = self.map.lock();
            if map.users.get(&key.0).and_then(|user| user.entries.get(&key)).is_some()
              {
              None
              }
            else
              {
              // SPEC §33.4: the whole map is swept at most once a minute,
              // the inserting user's entries on every insert, and a NEW
              // reference over the per-user cap is refused; a held
              // reference is never dropped. A short state lock, never
              // held past the map.
              self.sweep_all(&mut map, keep, now);
              let user = map.users.entry(key.0.clone()).or_default();
              user.entries.retain(|_, entry| now.duration_since(entry.state.lock().at) < keep);
              if per_user > 0 && user.entries.len() >= per_user as usize
                {
                let oldest = user
                  .entries
                  .values()
                  .map(|entry| entry.state.lock().at + keep)
                  .min()
                  .map(|expires| (expires.saturating_duration_since(now).as_secs_f64().ceil() as u64).max(1));
                return Reserve::Limited(oldest.unwrap_or(1));
                }
              user.entries.insert(key.clone(), entry.clone());
              Some(Reserve::First(Reservation
                {
                key: key.clone(),
                entry: entry.clone(),
                _guard: guard,
                }))
              }
            };
          match placed
            {
            Some(reserve) => return reserve,
            None => continue,
            }
          };
      // An expired reference is gone, whatever its state (SPEC §33.4). A
      // confirmed one answers at once; the body never changes, so a
      // different body is a conflict without waiting.
      let expired =
        {
        let state = entry.state.lock();
        now.duration_since(state.at) >= keep
        };
      if expired
        {
        self.drop_entry(&key, &entry);
        continue;
        }
      let settled =
        {
        let state = entry.state.lock();
        match state.id
          {
          Some(id) =>
            {
            if state.body_hash == hash
              {
              Some(Reserve::Repeat(id))
              }
            else
              {
              Some(Reserve::Conflict)
              }
            }
          None => None,
          }
        };
      if let Some(answer) = settled
        {
        return answer;
        }
      // The reference is still in flight: wait for the holder to confirm or
      // release, then decide again against the settled state.
      let guard = entry.in_flight.clone().lock_owned().await;
      if entry.state.lock().id.is_some()
        {
        drop(guard);
        continue;
        }
      // The holder went away without confirming: the reservation is ours.
      // An entry the sweep removed while we waited is put back, unless
      // another reservation took the key, which we then join instead. Lock
      // order: the map, then a state. Never the map while a state is held.
      let taken =
        {
        let mut map = self.map.lock();
        match map.users.get(&key.0).and_then(|user| user.entries.get(&key))
          {
          Some(held) if Arc::ptr_eq(held, &entry) => false,
          Some(_) => true,
          None =>
            {
            map.users.entry(key.0.clone()).or_default().entries.insert(key.clone(), entry.clone());
            false
            }
          }
        };
      if taken
        {
        drop(guard);
        continue;
        }
        {
        let mut state = entry.state.lock();
        state.body_hash = hash;
        state.at = now;
        }
      return Reserve::First(Reservation
        {
        key,
        entry,
        _guard: guard,
        });
      }
    }

  /// The first command was accepted: the reference answers repeats with `id`
  /// from now on, and the retention time restarts (SPEC §33.4).
  pub fn confirm(&self, reservation: Reservation, id: uuid::Uuid)
    {
    let mut state = reservation.entry.state.lock();
    state.id = Some(id);
    state.at = Instant::now();
    }

  /// The command was refused or the request ended: the reference is free,
  /// and the retry is a first request (SPEC §33.4).
  pub fn release(&self, reservation: Reservation)
    {
    self.drop_entry(&reservation.key, &reservation.entry);
    }

  /// Removes the entry, unless a newer reservation holds the key.
  fn drop_entry(&self, key: &RefKey, entry: &Arc<Entry>)
    {
    let mut map = self.map.lock();
    if map.users.get(&key.0).and_then(|user| user.entries.get(key)).is_some_and(|held| Arc::ptr_eq(held, entry))
      {
      map.users.get_mut(&key.0).expect("user").entries.remove(key);
      }
    }

  /// Drops every user's expired references, at most once a minute
  /// (SPEC §33.4). Called with the map lock held; the state locks are
  /// taken only for the instant of one read.
  fn sweep_all(&self, map: &mut Map, keep: Duration, now: Instant)
    {
    if map.swept.is_some_and(|at| now.duration_since(at) < SWEEP_EVERY)
      {
      return;
      }
    for user in map.users.values_mut()
      {
      user.entries.retain(|_, entry| now.duration_since(entry.state.lock().at) < keep);
      }
    map.users.retain(|_, user| !user.entries.is_empty());
    map.swept = Some(now);
    }
  }

/// The SHA-256 of the canonical body, as the entry keeps it: no PIN or
/// other secret parameter stays in memory (SPEC §33.4). The parsed body is
/// canonical already (an absent `params` equals an empty one), so a tag and
/// the raw fields are enough.
fn body_hash(body: &CommandBody) -> [u8; 32]
  {
  let mut bytes = Vec::new();
  match body
    {
    CommandBody::Text(text) =>
      {
      bytes.push(0);
      bytes.extend_from_slice(text.as_bytes());
      }
    CommandBody::Code
      {
      code,
      params,
      } =>
      {
      bytes.push(1);
      bytes.extend_from_slice(&code.to_le_bytes());
      bytes.extend_from_slice(params.as_bytes());
      }
    }
  Sha256::digest(&bytes).into()
  }

/// The map key of one reference, in lower case (SPEC §33.4).
fn key_of(user: &str, vehicle: &str, client_ref: uuid::Uuid) -> RefKey
  {
  (user.to_ascii_lowercase(), vehicle.to_ascii_lowercase(), client_ref)
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    ClientRefs,
    Reserve,
    };
  use crate::command::CommandBody;
  use std::time::
    {
    Duration,
    Instant,
    };

  /// The text body of a test command.
  fn body(text: &str) -> CommandBody
    {
    CommandBody::Text(text.to_string())
    }

  /// SPEC §33.4: the reference is kept for `command_ref_minutes` from the
  /// first accepted command, and an expired reference is a first request.
  #[tokio::test]
  async fn client_ref_expires()
    {
    let refs = ClientRefs::default();
    let reference = uuid::Uuid::from_u128(1);
    let now = Instant::now();
    let Reserve::First(one) = refs.reserve_at("app", "DEMO", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("the first reservation");
        };
    refs.confirm(one, uuid::Uuid::now_v7());
    let Reserve::Repeat(id) = refs.reserve_at("app", "DEMO", reference, &body("stat"), 10, 0, now + Duration::from_secs(9 * 60)).await
      else
        {
        panic!("inside the window the repeat answers");
        };
    let Reserve::First(_) = refs.reserve_at("app", "DEMO", reference, &body("stat"), 10, 0, now + Duration::from_secs(10 * 60) + Duration::from_millis(1)).await
      else
        {
        panic!("after the window the retry is a first request");
        };
    let _ = id;
    }

  /// SPEC §33.4: one user holds at most the configured live references; a
  /// new reference over the cap is refused with the time until the oldest
  /// expires, a repeat of a held reference still answers, and another
  /// user's references are untouched. `0` is no cap.
  #[tokio::test]
  async fn client_ref_cap_per_user()
    {
    let refs = ClientRefs::default();
    let now = Instant::now();
    for index in 0..2_u128
      {
      let Reserve::First(one) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(index), &body("stat"), 10, 2, now).await
        else
          {
          panic!("reservation {index}");
          };
      refs.confirm(one, uuid::Uuid::now_v7());
      }
    // At the cap: a new reference is refused, a held one still answers.
    let Reserve::Limited(retry) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(2), &body("stat"), 10, 2, now).await
      else
        {
        panic!("the reference over the cap is refused");
        };
    // `confirm` restarts the time a moment after `now`, and the answer
    // rounds up.
    assert!((600..=602).contains(&retry), "the retry names the oldest expiry: {retry}");
    let Reserve::Repeat(_) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(0), &body("stat"), 10, 2, now).await
      else
        {
        panic!("a repeat of a held reference still answers");
        };
    // A refused reference was never held: the next insert is refused again.
    let Reserve::Limited(_) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(3), &body("stat"), 10, 2, now).await
      else
        {
        panic!("the cap still holds");
        };
    // Another user has its own cap.
    let Reserve::First(_) = refs.reserve_at("other", "DEMO", uuid::Uuid::from_u128(0), &body("stat"), 10, 2, now).await
      else
        {
        panic!("another user does not share the cap");
        };
    // `0` is no cap.
    for index in 0..5_u128
      {
      let Reserve::First(_) = refs.reserve_at("capless", "DEMO", uuid::Uuid::from_u128(index), &body("stat"), 10, 0, now).await
        else
          {
          panic!("no cap reserves {index}");
          };
      }
    }

  /// SPEC §33.4: the insert cleans the user's own expired entries, so a
  /// user at the cap makes room when its references expire; the whole-map
  /// sweep runs at most once a minute.
  #[tokio::test]
  async fn client_ref_expired_entries_free_the_cap()
    {
    let refs = ClientRefs::default();
    let now = Instant::now();
    for index in 0..2_u128
      {
      let Reserve::First(one) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(index), &body("stat"), 10, 2, now).await
        else
          {
          panic!("reservation {index}");
          };
      refs.confirm(one, uuid::Uuid::now_v7());
      }
    let later = now + Duration::from_secs(10 * 60) + Duration::from_millis(1);
    // The insert first cleans the user's expired entries, so the same
    // reference fits again without a drop of a live one.
    let Reserve::First(_) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(0), &body("stat"), 10, 2, later).await
      else
        {
        panic!("the expired entries made room");
        };
    }

  /// SPEC §33.4: a different body is a conflict; a refused command releases
  /// the reservation, and the retry is a first request.
  #[tokio::test]
  async fn client_ref_conflict_then_release()
    {
    let refs = ClientRefs::default();
    let reference = uuid::Uuid::from_u128(2);
    let now = Instant::now();
    let Reserve::First(one) = refs.reserve_at("app", "DEMO", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("the first reservation");
        };
    refs.confirm(one, uuid::Uuid::now_v7());
    let Reserve::Repeat(_) = refs.reserve_at("app", "DEMO", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("the equal body repeats");
        };
    let Reserve::Conflict = refs.reserve_at("app", "DEMO", reference, &body("lock 1234"), 10, 0, now).await
      else
        {
        panic!("the different body conflicts");
        };
    let Reserve::First(two) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(3), &body("stat"), 10, 0, now).await
      else
        {
        panic!("the second reservation");
        };
    refs.release(two);
    let Reserve::First(_) = refs.reserve_at("app", "DEMO", uuid::Uuid::from_u128(3), &body("lock 1234"), 10, 0, now).await
      else
        {
        panic!("the released reference is a first request again");
        };
    }

  /// SPEC §33.4: the entry keeps only the SHA-256 of the body, so two
  /// spellings that the parser folds together repeat, and no command text
  /// stays in the map.
  #[tokio::test]
  async fn client_ref_body_hash_is_of_the_canonical_body()
    {
    let refs = ClientRefs::default();
    let reference = uuid::Uuid::from_u128(6);
    let now = Instant::now();
    let Reserve::First(one) = refs.reserve_at("app", "DEMO", reference, &CommandBody::Code
      {
      code: 20,
      params: "secret-pin".to_string(),
      }, 10, 0, now).await
      else
        {
        panic!("the first reservation");
        };
    refs.confirm(one, uuid::Uuid::now_v7());
    // The same code and parameter repeat, whatever the original form was.
    let Reserve::Repeat(_) = refs.reserve_at("app", "DEMO", reference, &CommandBody::Code
      {
      code: 20,
      params: "secret-pin".to_string(),
      }, 10, 0, now).await
      else
        {
        panic!("the equal body repeats");
        };
    let Reserve::Conflict = refs.reserve_at("app", "DEMO", reference, &CommandBody::Code
      {
      code: 20,
      params: "another-pin".to_string(),
      }, 10, 0, now).await
      else
        {
        panic!("a different parameter conflicts");
        };
    }

  /// SPEC §33.4: the key is (user, vehicle, reference), and the names
  /// compare in lower case.
  #[tokio::test]
  async fn client_ref_key_is_user_vehicle_and_reference()
    {
    let refs = ClientRefs::default();
    let reference = uuid::Uuid::from_u128(4);
    let now = Instant::now();
    let Reserve::First(one) = refs.reserve_at("App", "DEMO", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("the first reservation");
        };
    refs.confirm(one, uuid::Uuid::now_v7());
    let Reserve::First(_) = refs.reserve_at("reader", "DEMO", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("another user does not share the reference");
        };
    let Reserve::First(_) = refs.reserve_at("app", "FLOW", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("another vehicle does not share the reference");
        };
    let Reserve::Repeat(_) = refs.reserve_at("APP", "demo", reference, &body("stat"), 10, 0, now).await
      else
        {
        panic!("the names compare in lower case");
        };
    }

  /// SPEC §33.4: a holder that goes away without an answer leaves the
  /// reference free, for one of the waiting requests only.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn client_ref_dropped_holder_frees_the_reference_once()
    {
    let refs = std::sync::Arc::new(ClientRefs::default());
    let reference = uuid::Uuid::from_u128(5);
    let Reserve::First(holder) = refs.reserve("app", "DEMO", reference, &body("stat"), 10, 0).await
      else
        {
        panic!("the first reservation");
        };
    let mut waiting = Vec::new();
    for _ in 0..20
      {
      let refs = refs.clone();
      waiting.push(tokio::spawn(async move
        {
        match refs.reserve("app", "DEMO", reference, &body("stat"), 10, 0).await
          {
          Reserve::First(mine) =>
            {
            refs.confirm(mine, uuid::Uuid::from_u128(99));
            1
            }
          Reserve::Repeat(id) =>
            {
            assert_eq!(id, uuid::Uuid::from_u128(99));
            0
            }
          Reserve::Conflict => panic!("equal bodies never conflict"),
          Reserve::Limited(_) => panic!("no cap here"),
          }
        }));
      }
    // Inserts of other references run beside the waiters.
    for index in 100..400u128
      {
      let _ = refs.reserve("app", "DEMO", uuid::Uuid::from_u128(index), &body("stat"), 10, 0).await;
      }
    drop(holder);
    let mut first = 0;
    for task in waiting
      {
      first += tokio::time::timeout(Duration::from_secs(10), task).await.expect("no deadlock").expect("task");
      }
    assert_eq!(first, 1, "one waiter takes the reference over");
    }
  }
