// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Login throttle. A device that is slowed hears `Unavailable`, never "bad credentials".
//!
//! SPEC §9.2: the failed-login throttle is keyed by (account, source address)
//! only. Account keys are the ASCII-lowercase form, cut at 64 characters, so
//! `Admin` and `admin` share one bucket. A username is prefixed `u:` and a
//! vehicle id `v:`, so user `bob` and vehicle `BOB` do not share a failure
//! counter. There is no account-wide map: failures for `alice` from one
//! address never slow a login for `alice` from another address, and never
//! touch `bob`. A success clears only that (account, source) pair. Callers
//! still reject an illegal name before `check`, so a rejected name never
//! becomes a key.
//!
//! IPv6 addresses are keyed by the /64 prefix (the last 64 bits zeroed). IPv4-mapped
//! IPv6 is keyed as the embedded IPv4. This prefix is an invented detail: SPEC §14
//! says per-IP and does not name a prefix. A string that is not an address is cut
//! at 64 characters.
//!
//! A full map drops expired rows, then the oldest remaining row. It does not wipe
//! the map. `set_limits` swaps the quota and leaves the rows in place.
//!
//! The per-IP window is one bucket. An interactive check spends a place.
//! A device check does not: only `fail` with `device` spends one, so a
//! successful module or MQTT login never consumes the limit.

use std::collections::
  {
  BTreeMap,
  VecDeque,
  };
use std::net::
  {
  IpAddr,
  Ipv6Addr,
  };
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use hashlink::LinkedHashMap;
use parking_lot::Mutex;

use crate::error::AuthError;

const MAP_CAP: usize = 65_536;
/// SPEC §9.2: the back-off of a blocked (account, source) pair is
/// 1, 2, … up to 15 min.
const BACKOFF_CAP: u64 = 900;

/// E9 (SPEC §14, review SCL-09/SCL-10): a bounded LRU map whose entries
/// expire. At its cap it first drops the expired entries and only then the
/// least recently used one, in amortized constant time: the expired rows
/// leave through an expiry-ordered bucket index, never through a scan of
/// the whole map, so a flood of new keys costs the map no more than its own
/// insert. An entry that has not expired is never dropped while an expired
/// one exists — `admit` flushes the expired rows first.
///
/// The instant is `std::time::Instant`; callers on tokio's (mockable) clock
/// pass `tokio_instant.into_std()`, which keeps every comparison on one
/// timeline.
pub struct ExpiryLru<K, V>
  {
  map: LinkedHashMap<K, Slot<V>>,
  buckets: BTreeMap<u64, Vec<K>>,
  base: Option<std::time::Instant>,
  }

struct Slot<V>
  {
  value: V,
  expires_at: std::time::Instant,
  bucket: u64,
  }

impl<K: Clone + Eq + std::hash::Hash, V> ExpiryLru<K, V>
  {
  /// An empty map; `base` is set by the first `put`.
  pub fn new() -> Self
    {
    Self
      {
      map: LinkedHashMap::new(),
      buckets: BTreeMap::new(),
      base: None,
      }
    }

  /// How many entries are held, expired ones included.
  pub fn len(&self) -> usize
    {
    self.map.len()
    }

  /// Whether the map holds no entry.
  pub fn is_empty(&self) -> bool
    {
    self.map.is_empty()
    }

  /// Whether the key is present, expired or not (no clock is touched).
  pub fn contains_key(&self, key: &K) -> bool
    {
    self.map.contains_key(key)
    }

  /// The second-bucket an expiry falls into, counted from the map's first
  /// use. Entries never expire before that use, so the duration is positive.
  fn bucket_of(&self, expires_at: std::time::Instant) -> u64
    {
    let base = self.base.expect("base set by put, refresh and admit");
    expires_at.saturating_duration_since(base).as_secs() + 1
    }

  /// Insert a new entry, or replace and re-order an existing one.
  pub fn put(&mut self, key: K, value: V, now: std::time::Instant, expires_at: std::time::Instant)
    {
    if self.base.is_none()
      {
      self.base = Some(now);
      }
    let bucket = self.bucket_of(expires_at);
    match self.map.remove(&key)
      {
      Some(mut slot) =>
        {
        let old_bucket = slot.bucket;
        slot.value = value;
        slot.expires_at = expires_at;
        slot.bucket = bucket;
        self.map.insert(key.clone(), slot);
        if old_bucket != bucket
          {
          self.buckets.entry(bucket).or_default().push(key);
          }
        }
      None =>
        {
        self.map.insert(key.clone(), Slot
          {
          value,
          expires_at,
          bucket,
          });
        self.buckets.entry(bucket).or_default().push(key);
        }
      }
    }

  /// Re-order and re-expire an existing entry after a use: to the back of
  /// the LRU, and into the bucket its new expiry falls into.
  pub fn refresh(&mut self, key: &K, now: std::time::Instant, expires_at: std::time::Instant)
    {
    if self.base.is_none()
      {
      self.base = Some(now);
      }
    let bucket = self.bucket_of(expires_at);
    let Some(mut slot) = self.map.remove(key)
    else
      {
      return;
      };
    let old_bucket = slot.bucket;
    slot.expires_at = expires_at;
    slot.bucket = bucket;
    self.map.insert(key.clone(), slot);
    if old_bucket != bucket
      {
      self.buckets.entry(bucket).or_default().push(key.clone());
      }
    }

  /// Drop the entry when its expiry has passed (the read paths call this
  /// first, so a dead row is never returned).
  fn drop_if_expired(&mut self, key: &K, now: std::time::Instant)
    {
    let dead = self.map.get(key).is_some_and(|slot| now >= slot.expires_at);
    if dead
      {
      self.map.remove(key);
      }
    }

  /// Read an entry, dropping it on sight when its expiry has passed.
  pub fn get(&mut self, key: &K, now: std::time::Instant) -> Option<&V>
    {
    self.drop_if_expired(key, now);
    self.map.get(key).map(|slot| &slot.value)
    }

  /// Read an entry for mutation, dropping it on sight when its expiry has
  /// passed.
  pub fn get_mut(&mut self, key: &K, now: std::time::Instant) -> Option<&mut V>
    {
    self.drop_if_expired(key, now);
    self.map.get_mut(key).map(|slot| &mut slot.value)
    }

  /// Remove one entry whatever its expiry; the bucket copy is left to the
  /// sweep to skip.
  pub fn remove(&mut self, key: &K) -> Option<V>
    {
    self.map.remove(key).map(|slot| slot.value)
    }

  /// Remove every expired entry and return it. The buckets are ordered by
  /// expiry, so this never walks the live rows.
  pub fn expire(&mut self, now: std::time::Instant) -> Vec<(K, V)>
    {
    let mut gone = Vec::new();
    let Some(base) = self.base
    else
      {
      return gone;
      };
    let upto = now.saturating_duration_since(base).as_secs();
    while let Some((&first, _)) = self.buckets.first_key_value()
      {
      if first > upto
        {
        break;
        }
      let Some(keys) = self.buckets.remove(&first)
      else
        {
        break;
        };
      for key in keys
        {
        // A key touched again lives in a later bucket now; the slot's own
        // bucket says whether this row is the one that expired here.
        if self.map.get(&key).is_some_and(|slot| slot.bucket == first)
          && let Some(slot) = self.map.remove(&key)
          {
          gone.push((key, slot.value));
          }
        }
      }
    gone
    }

  /// Make room for a new key at the cap: the expired rows leave first, and
  /// only then the least recently used one. Never drops an unexpired entry
  /// while an expired one exists.
  pub fn admit(&mut self, key: &K, cap: usize, now: std::time::Instant) -> Vec<(K, V)>
    {
    if self.map.len() < cap || self.map.contains_key(key)
      {
      return Vec::new();
      }
    let mut evicted = self.expire(now);
    while self.map.len() >= cap
      {
      let Some((key, slot)) = self.map.pop_front()
      else
        {
        break;
        };
      evicted.push((key, slot.value));
      }
    evicted
    }
  }

impl<K: Clone + Eq + std::hash::Hash, V> Default for ExpiryLru<K, V>
  {
  /// An empty map.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// Which name a counter belongs to. Usernames and vehicle ids are separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameKind
  {
  User,
  Vehicle,
  }

#[derive(Debug, Clone)]
pub struct LoginLimits
  {
  pub failures_per_minute: u32,
  pub per_ip_per_minute: u32,
  /// SPEC §9.2, §30 D26: device logins (MP-C, MQTT module logins) per source
  /// address per minute, in their own bucket. A device check reads this, never
  /// the interactive one. `0` refuses every device login.
  pub device_per_minute: u32,
  /// SPEC §9.2, §30 D26: minutes without a failure after which a (account,
  /// source) failure streak resets. `0` means the streak never decays.
  pub streak_reset_minutes: u32,
  }

/// SPEC §9.2, §30 D26: the device-login bucket and the streak decay, at the
/// SPEC defaults, so a `LoginLimits` literal that names only the two older
/// fields keeps working.
impl Default for LoginLimits
  {
  /// The budgets in the impl note above.
  fn default() -> Self
    {
    Self
      {
      failures_per_minute: 5,
      per_ip_per_minute: 10,
      device_per_minute: 60,
      streak_reset_minutes: 15,
      }
    }
  }

struct Failures
  {
  hits: VecDeque<tokio::time::Instant>,
  blocked_until: Option<tokio::time::Instant>,
  streak: u32,
  touched: tokio::time::Instant,
  /// SPEC §9.2, §30 D26: the instant of the last failure. The streak resets
  /// when the next failure arrives more than `streak_reset_minutes` after it.
  /// `None` until the first failure.
  last_failure: Option<tokio::time::Instant>,
  }

struct IpSlot
  {
  hits: VecDeque<tokio::time::Instant>,
  touched: tokio::time::Instant,
  }

#[derive(Clone)]
pub struct Throttle
  {
  inner: Arc<Inner>,
  }

struct Inner
  {
  limits: ArcSwap<LoginLimits>,
  ips: Mutex<ExpiryLru<String, IpSlot>>,
  /// SPEC §9.2, §30 D26: the device-login bucket, separate from `ips`. An
  /// interactive check never reads it and a device check never reads `ips`,
  /// so the two budgets cannot block each other.
  devices: Mutex<ExpiryLru<String, IpSlot>>,
  pairs: Mutex<ExpiryLru<(String, String), Failures>>,
  }

impl Throttle
  {
  /// A throttle with the given limits and empty maps.
  pub fn new(limits: LoginLimits) -> Self
    {
    Self
      {
      inner: Arc::new(Inner
        {
        limits: ArcSwap::from_pointee(limits),
        ips: Mutex::new(ExpiryLru::new()),
        devices: Mutex::new(ExpiryLru::new()),
        pairs: Mutex::new(ExpiryLru::new()),
        }),
      }
    }

  /// Apply new limits on reload; the rows stay in place.
  pub fn set_limits(&self, limits: LoginLimits)
    {
    self.inner.limits.store(Arc::new(limits));
    }

  /// `device` is an MP or MQTT login. Those never come back as `RateLimited`.
  /// `kind` selects the user or vehicle counter. A username stays `User` even
  /// when the interface is MP or MQTT.
  pub(crate) fn check(&self, account: &str, ip: &str, device: bool, kind: NameKind) -> Result<(), AuthError>
    {
    let (account, ip) = keys(account, ip, kind);
    let limits = self.inner.limits.load();
    // SPEC §9.2, §30 D26: a device login reads its own per-address bucket and
    // never the interactive one, so interactive traffic cannot starve a
    // module behind the same address.
    let (bucket, per_minute, charge) = if device
      {
      (&self.inner.devices, limits.device_per_minute, false)
      }
    else
      {
      (&self.inner.ips, limits.per_ip_per_minute, true)
      };
    if let Some(after) = self.ip_block(bucket, &ip, per_minute, charge)
      {
      return deny(device, after);
      }
    let now = tokio::time::Instant::now();
    if let Some(after) = blocked(&mut self.inner.pairs.lock(), &(account.clone(), ip.clone()), now)
      {
      return deny(device, after);
      }
    Ok(())
    }

  /// `device` spends one place in the per-IP window. Interactive failures were
  /// already spent by `check`.
  pub(crate) fn fail(&self, account: &str, ip: &str, device: bool, kind: NameKind)
    {
    let (account, ip) = keys(account, ip, kind);
    let limits = self.inner.limits.load();
    let now = tokio::time::Instant::now();
    note(&mut self.inner.pairs.lock(), (account.clone(), ip.clone()), now, limits.failures_per_minute, limits.streak_reset_minutes);
    if device
      {
      let _ = self.ip_block(&self.inner.devices, &ip, limits.device_per_minute, true);
      }
    }

  /// The v1 password check (SPEC §8.3, §9.2, §30 D26): the same interactive
  /// budgets, but the check spends no place in the per-IP bucket — a
  /// successful v1 password check is not charged, as on MQTT and MP. A
  /// failure charges the bucket in [`Throttle::fail_uncharged`].
  pub(crate) fn check_uncharged(&self, account: &str, ip: &str, kind: NameKind) -> Result<(), AuthError>
    {
    let (account, ip) = keys(account, ip, kind);
    let limits = self.inner.limits.load();
    if let Some(after) = self.ip_block(&self.inner.ips, &ip, limits.per_ip_per_minute, false)
      {
      return deny(false, after);
      }
    let now = tokio::time::Instant::now();
    if let Some(after) = blocked(&mut self.inner.pairs.lock(), &(account.clone(), ip.clone()), now)
      {
      return deny(false, after);
      }
    Ok(())
    }

  /// A failed v1 password check: the streak note plus the per-IP place
  /// [`Throttle::check_uncharged`] did not spend.
  pub(crate) fn fail_uncharged(&self, account: &str, ip: &str, kind: NameKind)
    {
    let (account, ip) = keys(account, ip, kind);
    let limits = self.inner.limits.load();
    let now = tokio::time::Instant::now();
    note(&mut self.inner.pairs.lock(), (account.clone(), ip.clone()), now, limits.failures_per_minute, limits.streak_reset_minutes);
    let _ = self.ip_block(&self.inner.ips, &ip, limits.per_ip_per_minute, true);
    }

  /// SPEC §14, §33.3: spend one place in the interactive per-address login
  /// bucket. `auth.app.token` has no account, so only the address counts.
  pub(crate) fn charge_ip(&self, ip: &str) -> Result<(), AuthError>
    {
    let ip = ip_key(ip);
    let limits = self.inner.limits.load();
    if let Some(after) = self.ip_block(&self.inner.ips, &ip, limits.per_ip_per_minute, true)
      {
      return deny(false, after);
      }
    Ok(())
    }

  /// Clear the (account, source) pair after a successful login, so one
  /// failure never outlives the success that followed it.
  pub(crate) fn success(&self, account: &str, ip: &str, kind: NameKind)
    {
    let (account, ip) = keys(account, ip, kind);
    self.inner.pairs.lock().remove(&(account.clone(), ip));
    }

  /// The per-address sliding window of one bucket. `charge` spends a place;
  /// a full bucket answers the wait until the oldest place frees.
  fn ip_block(&self, bucket: &Mutex<ExpiryLru<String, IpSlot>>, ip: &str, per_minute: u32, charge: bool) -> Option<Duration>
    {
    if per_minute == 0
      {
      return Some(Duration::from_secs(60));
      }
    let now = tokio::time::Instant::now();
    let now_std = now.into_std();
    let window = Duration::from_secs(60);
    let mut ips = bucket.lock();
    ips.admit(&ip.to_string(), MAP_CAP, now_std);
    let expires_at = now_std + window;
    let slot = match ips.get_mut(&ip.to_string(), now_std)
      {
      Some(slot) => slot,
      None =>
        {
        ips.put(ip.to_string(), IpSlot
          {
          hits: VecDeque::new(),
          touched: now,
          }, now_std, expires_at);
        ips.get_mut(&ip.to_string(), now_std).expect("the entry was just inserted")
        }
      };
    while slot.hits.front().is_some_and(|at| now.saturating_duration_since(*at) >= window)
      {
      slot.hits.pop_front();
      }
    slot.touched = now;
    if slot.hits.len() as u32 >= per_minute
      {
      let oldest = slot.hits.front().copied().unwrap_or(now);
      let wait = window.saturating_sub(now.saturating_duration_since(oldest)).max(Duration::from_millis(1));
      return Some(wait);
      }
    if charge
      {
      slot.hits.push_back(now);
      ips.refresh(&ip.to_string(), now_std, expires_at);
      }
    None
    }
  }

/// The canonical key pair: the account's bucket key and the address key.
fn keys(account: &str, ip: &str, kind: NameKind) -> (String, String)
  {
  (account_key(account, kind), ip_key(ip))
  }

/// The account part of a throttle key: lower-cased, cut at 64 characters,
/// prefixed by its kind (SPEC §9.2).
fn account_key(account: &str, kind: NameKind) -> String
  {
  let name: String = account.to_ascii_lowercase().chars().take(64).collect();
  match kind
    {
    NameKind::User => format!("u:{name}"),
    NameKind::Vehicle => format!("v:{name}"),
    }
  }

/// The canonical form of an address key: IPv6 by its /64 prefix, IPv4-mapped
/// IPv6 as the embedded IPv4, anything that is not an address cut at 64
/// characters. The registration gate keys on this too (review S9), so every
/// per-address budget counts the same owner the same way.
pub fn ip_key(ip: &str) -> String
  {
  match ip.parse::<IpAddr>()
    {
    Ok(addr) => address_prefix(addr).to_string(),
    Err(_) => ip.chars().take(64).collect(),
    }
  }

/// The /64 prefix of an IPv6 address, the embedded IPv4 of a mapped one,
/// the address itself for IPv4.
fn address_prefix(ip: IpAddr) -> IpAddr
  {
  match ip
    {
    IpAddr::V4(addr) => IpAddr::V4(addr),
    IpAddr::V6(addr) =>
      {
      if let Some(mapped) = addr.to_ipv4_mapped()
        {
        return IpAddr::V4(mapped);
        }
      let mut octets = addr.octets();
      octets[8..].fill(0);
      IpAddr::V6(Ipv6Addr::from(octets))
      }
    }
  }

/// The per-address denial: devices hear `Unavailable`, interactive callers
/// `RateLimited` with a wait of at least one second.
fn deny(device: bool, after: Duration) -> Result<(), AuthError>
  {
  if device
    {
    Err(AuthError::Unavailable)
    }
  else
    {
    Err(AuthError::RateLimited
      {
      retry_after: after.max(Duration::from_secs(1)),
      })
    }
  }

/// The wait left on a blocked (account, source) pair, or `None` when it
/// may proceed.
fn blocked(map: &mut ExpiryLru<(String, String), Failures>, key: &(String, String), now: tokio::time::Instant) -> Option<Duration>
  {
  let until = map.get(key, now.into_std()).and_then(|item| item.blocked_until)?;
  let left = until.saturating_duration_since(now);
  if left.is_zero()
    {
    None
    }
  else
    {
    Some(left)
    }
  }

/// E9 (SPEC §14): the (account, source) pair's expiry is the later of its
/// back-off's end and its sliding window's end, so a pair never leaves the
/// map while it can still block.
fn failures_expiry(item: &Failures, now: tokio::time::Instant) -> std::time::Instant
  {
  let window_end = now.into_std() + failures_window();
  item.blocked_until.map_or(window_end, |until| until.into_std().max(window_end))
  }

/// Record one failure for a (account, source) pair: the sliding window, the
/// streak decay (SPEC §9.2, §30 D26) and the exponential back-off.
fn note(map: &mut ExpiryLru<(String, String), Failures>, key: (String, String), now: tokio::time::Instant, limit: u32, streak_reset_minutes: u32)
  {
  let now_std = now.into_std();
  map.admit(&key, MAP_CAP, now_std);
  let entry = match map.get_mut(&key, now_std)
    {
    Some(entry) => entry,
    None =>
      {
      map.put(key.clone(), Failures
        {
        hits: VecDeque::new(),
        blocked_until: None,
        streak: 0,
        touched: now,
        last_failure: None,
        }, now_std, now_std + failures_window());
      map.get_mut(&key, now_std).expect("the entry was just inserted")
      }
    };
  entry.touched = now;
  // SPEC §9.2, §30 D26: the streak decays. A quiet period with no failure
  // resets it, so one old burst does not keep doubling the back-off forever.
  // `0` means the streak never decays.
  if streak_reset_minutes > 0
    && entry.last_failure.is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(u64::from(streak_reset_minutes) * 60))
    {
    entry.streak = 0;
    }
  entry.last_failure = Some(now);
  entry.hits.push_back(now);
  let window = Duration::from_secs(60);
  while entry.hits.front().is_some_and(|at| now.saturating_duration_since(*at) >= window)
    {
    entry.hits.pop_front();
    }
  if entry.hits.len() as u32 >= limit.max(1)
    {
    entry.streak = entry.streak.saturating_add(1);
    // SPEC §9.2: exponential back-off, 1, 2, … up to 30 s.
    let delay = Duration::from_secs(1u64.checked_shl(entry.streak.min(16)).unwrap_or(BACKOFF_CAP).min(BACKOFF_CAP));
    entry.blocked_until = Some(now + delay);
    entry.hits.clear();
    }
  let expires_at = failures_expiry(entry, now);
  map.refresh(&key, now_std, expires_at);
  }

/// The sliding window of a (account, source) pair: 60 s.
fn failures_window() -> Duration
  {
  Duration::from_secs(60)
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    address_prefix,
    NameKind,
    Throttle,
    LoginLimits,
    MAP_CAP,
    };
  use crate::error::AuthError;
  use std::net::IpAddr;
  use std::time::Duration;

  /// The login limits a throttle test tunes: the given failure budgets,
  /// the standard streak decay.
  fn limits(failures: u32, per_ip: u32) -> LoginLimits
    {
    LoginLimits
      {
      failures_per_minute: failures,
      per_ip_per_minute: per_ip,
      device_per_minute: per_ip,
      streak_reset_minutes: 15,
      }
    }

  #[test]
  fn ipv6_login_key_is_a_64()
    {
    let left: IpAddr = "2001:db8:1:2::1".parse().unwrap();
    let right: IpAddr = "2001:db8:1:2::ffff".parse().unwrap();
    let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
    assert_eq!(address_prefix(left), address_prefix(right));
    assert_ne!(address_prefix(left), address_prefix(other));
    let mapped: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
    assert_eq!(address_prefix(mapped), "192.0.2.1".parse::<IpAddr>().unwrap());
    }

  #[test]
  fn full_map_drops_the_oldest_pair()
    {
    let throttle = Throttle::new(limits(1, 1_000_000));
    let mut names = Vec::new();
    for index in 0..MAP_CAP
      {
      let name = format!("acct{index}");
      throttle.fail(&name, "10.0.0.1", false, NameKind::User);
      names.push(name);
      }
    throttle.fail("newest", "10.0.0.1", false, NameKind::User);
    // The oldest (account, source) pair was evicted: it no longer blocks.
    let oldest = throttle.check(&names[0], "10.0.0.1", true, NameKind::User);
    assert!(oldest.is_ok(), "oldest pair was kept: {oldest:?}");
    // The newest pairs are still in the map and still block their own pair.
    let kept = throttle.check(&names[names.len() - 1], "10.0.0.1", true, NameKind::User);
    assert!(matches!(kept, Err(AuthError::Unavailable)), "{kept:?}");
    let added = throttle.check("newest", "10.0.0.1", true, NameKind::User);
    assert!(matches!(added, Err(AuthError::Unavailable)), "{added:?}");
    // The same account from another address is not blocked: there is no
    // account-wide map (SPEC §9.2).
    let elsewhere = throttle.check(&names[names.len() - 1], "10.9.0.2", true, NameKind::User);
    assert!(elsewhere.is_ok(), "{elsewhere:?}");
    }

  /// E9 (SPEC §14, review SCL-09): at the cap the expired rows leave first,
  /// and the unexpired back-offs are kept. The normal path runs first: a
  /// fresh throttle admits, and one failure blocks its own pair.
  #[tokio::test(start_paused = true)]
  async fn throttle_evicts_expired_first()
    {
    let throttle = Throttle::new(limits(1, 1_000_000));
    assert!(throttle.check("fresh", "10.0.0.1", true, NameKind::User).is_ok(), "a fresh throttle admits");
    throttle.fail("blocked", "10.0.0.1", false, NameKind::User);
    assert!(matches!(throttle.check("blocked", "10.0.0.1", true, NameKind::User), Err(AuthError::Unavailable)));
    // Half the map: pairs whose back-off (2 s) and window have both passed
    // after the wait below.
    let mut early = Vec::new();
    for index in 0..(MAP_CAP / 2)
      {
      let name = format!("early{index}");
      throttle.fail(&name, "10.0.0.1", false, NameKind::User);
      early.push(name);
      }
    tokio::time::advance(Duration::from_secs(61)).await;
    // The other half, blocked now and still inside the window when the new
    // keys arrive.
    let mut late = Vec::new();
    for index in 0..(MAP_CAP / 2)
      {
      let name = format!("late{index}");
      throttle.fail(&name, "10.0.0.1", false, NameKind::User);
      late.push(name);
      }
    // New keys at the cap: the expired rows leave first.
    for index in 0..64
      {
      throttle.fail(&format!("new{index}"), "10.0.0.1", false, NameKind::User);
      }
    // The unexpired blocks are kept.
    for name in late.iter().step_by(1024)
      {
      let check = throttle.check(name, "10.0.0.1", true, NameKind::User);
      assert!(matches!(check, Err(AuthError::Unavailable)), "{name}: {check:?}");
      }
    // The expired back-offs are gone: the pairs no longer block.
    for name in early.iter().step_by(1024)
      {
      let check = throttle.check(name, "10.0.0.1", true, NameKind::User);
      assert!(check.is_ok(), "{name}: {check:?}");
      }
    // And the new keys are in the map, blocked on their own pair.
    let added = throttle.check("new0", "10.0.0.1", true, NameKind::User);
    assert!(matches!(added, Err(AuthError::Unavailable)), "{added:?}");
    }

  #[test]
  fn set_limits_keeps_the_ip_bucket()
    {
    let throttle = Throttle::new(limits(100, 1));
    assert!(throttle.check("alpha", "10.8.0.1", false, NameKind::User).is_ok());
    throttle.set_limits(limits(100, 1));
    let err = throttle.check("beta", "10.8.0.1", false, NameKind::User).expect_err("still spent");
    assert!(matches!(err, AuthError::RateLimited { .. }));
    }

  #[test]
  fn device_success_does_not_spend_the_ip_limit()
    {
    let throttle = Throttle::new(limits(100, 2));
    for _ in 0..20
      {
      assert!(throttle.check("DEMO", "10.1.0.1", true, NameKind::Vehicle).is_ok());
      throttle.success("DEMO", "10.1.0.1", NameKind::Vehicle);
      }
    throttle.fail("DEMO", "10.1.0.1", true, NameKind::Vehicle);
    assert!(throttle.check("OTHER", "10.1.0.1", true, NameKind::Vehicle).is_ok());
    throttle.fail("OTHER", "10.1.0.1", true, NameKind::Vehicle);
    let err = throttle.check("DEMO", "10.1.0.1", true, NameKind::Vehicle).expect_err("ip limit");
    assert!(matches!(err, AuthError::Unavailable));
    }

  /// SPEC §9.2, §30 D26: the device bucket is its own. A full interactive
  /// bucket never blocks a device login from the same address, and a full
  /// device bucket never blocks an interactive one.
  #[test]
  fn device_login_not_blocked_by_interactive_bucket()
    {
    let throttle = Throttle::new(limits(100, 1));
    // The normal path first: both logins from a fresh address work.
    assert!(throttle.check("vera", "10.2.0.1", false, NameKind::User).is_ok());
    assert!(throttle.check("DEMO", "10.2.0.1", true, NameKind::Vehicle).is_ok());
    // The interactive check spends the interactive bucket (1/minute): the
    // next interactive login from the address is refused…
    let interactive = throttle.check("wren", "10.2.0.1", false, NameKind::User).expect_err("interactive bucket full");
    assert!(matches!(interactive, AuthError::RateLimited { .. }));
    // …while the device bucket is its own: the module behind the same
    // address still gets in.
    assert!(throttle.check("OTHER", "10.2.0.1", true, NameKind::Vehicle).is_ok());
    // The reverse, from a fresh address: a device failure trips the device
    // bucket, and the interactive bucket beside it stays open.
    throttle.fail("MODULE", "10.3.0.1", true, NameKind::Vehicle);
    let device = throttle.check("MODULE2", "10.3.0.1", true, NameKind::Vehicle).expect_err("device bucket full");
    assert!(matches!(device, AuthError::Unavailable));
    assert!(throttle.check("wren", "10.3.0.1", false, NameKind::User).is_ok());
    }

  /// SPEC §9.2, §30 D26: after `login_streak_reset_minutes` with no failure
  /// the (account, source) streak starts over, so one old burst does not
  /// keep doubling the back-off.
  #[tokio::test(start_paused = true)]
  async fn streak_decays()
    {
    let throttle = Throttle::new(limits(2, 1_000_000));
    let backoff = |throttle: &Throttle| match throttle.check("vera", "10.4.0.1", false, NameKind::User)
      {
      Err(AuthError::RateLimited { retry_after }) => Some(retry_after),
      _ => None,
      };
    // The normal path: two failures within the window double the back-off…
    throttle.fail("vera", "10.4.0.1", false, NameKind::User);
    throttle.fail("vera", "10.4.0.1", false, NameKind::User);
    let first = backoff(&throttle).expect("the pair is slowed");
    // …and a quiet 15 minutes reset the streak: the next burst starts over,
    // so the back-off is the same, not doubled again.
    tokio::time::advance(Duration::from_secs(u64::from(limits(2, 1).streak_reset_minutes) * 60)).await;
    throttle.fail("vera", "10.4.0.1", false, NameKind::User);
    throttle.fail("vera", "10.4.0.1", false, NameKind::User);
    let second = backoff(&throttle).expect("slowed again");
    assert_eq!(first, second, "the streak decayed: the back-off did not grow ({first:?} then {second:?})");
    }
  }
