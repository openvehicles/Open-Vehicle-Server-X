// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Successful device credential checks, kept for 10 minutes.

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::time::Duration;

use parking_lot::Mutex;

use crate::secret::sha256;

const TTL: Duration = Duration::from_secs(10 * 60);
const CAP: usize = 10_000;

pub struct DeviceCache
  {
  salt: [u8; 32],
  inner: Mutex<Store>,
  }

struct Store
  {
  /// Insertion order. A refresh pushes a new copy with a newer generation
  /// and leaves the old copy in place, where the eviction skips it, so a
  /// put is O(1) instead of a `retain` over up to 10,000 entries
  /// (review 1, R1-11).
  order: VecDeque<((String, [u8; 32]), u64)>,
  hits: HashMap<(String, [u8; 32]), (tokio::time::Instant, u64)>,
  generation: u64,
  #[cfg(test)]
  steps: u64,
  }

impl DeviceCache
  {
  /// A fresh cache. The salt is drawn once per process, so the hashed keys
  /// in memory are not predictable across restarts.
  pub fn new() -> Self
    {
    let mut salt = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut salt);
    Self
      {
      salt,
      inner: Mutex::new(Store
        {
        order: VecDeque::new(),
        hits: HashMap::new(),
        generation: 0,
        #[cfg(test)]
        steps: 0,
        }),
      }
    }

  /// Whether a successful check for this (principal, secret) is still
  /// within the TTL; an expired entry is dropped on sight.
  pub fn get(&self, principal: &str, secret: &str) -> bool
    {
    let key = self.key(principal, secret);
    let mut guard = self.inner.lock();
    let Some((until, _)) = guard.hits.get(&key).copied()
    else
      {
      return false;
      };
    if tokio::time::Instant::now() >= until
      {
      guard.hits.remove(&key);
      return false;
      }
    true
    }

  /// Record a successful check, refreshing any earlier entry of the same
  /// key (review 1, R1-11).
  pub fn put(&self, principal: &str, secret: &str)
    {
    let key = self.key(principal, secret);
    let mut guard = self.inner.lock();
    guard.generation = guard.generation.wrapping_add(1);
    let generation = guard.generation;
    guard.hits.insert(key.clone(), (tokio::time::Instant::now() + TTL, generation));
    guard.order.push_back((key, generation));
    // Evict from the oldest end. A popped copy whose generation no longer
    // matches is a stale leftover of a refresh; it is dropped without
    // touching its live row. Each order entry is popped at most once, so
    // the loop is O(1) amortized per put (review 1, R1-11).
    while guard.hits.len() > CAP || guard.order.len() > 2 * CAP
      {
      let Some((front, front_generation)) = guard.order.pop_front()
      else
        {
        break;
        };
      #[cfg(test)]
        {
        guard.steps += 1;
        }
      if guard.hits.get(&front).is_some_and(|(_, generation)| *generation == front_generation)
        {
        guard.hits.remove(&front);
        }
      }
    }

  /// Drop every entry of one principal: a credential change must not leave
  /// a warm answer behind.
  pub fn invalidate(&self, principal: &str)
    {
    let mut guard = self.inner.lock();
    guard.hits.retain(|(name, _), _| name != principal);
    // The order entries of the removed rows are stale now; the eviction
    // skips them, so no scan of `order` is needed here.
    }

  /// The cache key: the principal name plus the salted SHA-256 of the
  /// secret, so the secret is never stored in the clear.
  fn key(&self, principal: &str, secret: &str) -> (String, [u8; 32])
    {
    let mut mixed = Vec::with_capacity(self.salt.len() + secret.len());
    mixed.extend_from_slice(&self.salt);
    mixed.extend_from_slice(secret.as_bytes());
    (principal.to_string(), sha256(&mixed))
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The refresh path: a second put of the same key keeps the entry alive
  /// and moves its slot to the newest end, without any full scan.
  #[test]
  fn device_cache_put_refreshes_without_a_scan()
    {
    let cache = DeviceCache::new();
    cache.put("user:a", "one");
    cache.put("user:a", "one");
    assert!(cache.get("user:a", "one"), "the refresh kept the entry");
    }

  /// Over the cap the oldest live row is evicted, not the refreshed one.
  #[test]
  fn device_cache_evicts_the_oldest_live_row()
    {
    let cache = DeviceCache::new();
    cache.put("user:a", "oldest");
    for index in 0..CAP
      {
      cache.put(&format!("user:f{index}"), "fill");
      }
    assert!(!cache.get("user:a", "oldest"), "the oldest live row was evicted");
    assert!(cache.get("user:f0", "fill"));
    // A refresh protects its row while older live rows exist: CAP-1 more
    // puts evict everything older, and the refreshed row is now the oldest
    // live one, so the next put evicts it.
    cache.put("user:f0", "fill");
    for index in 0..CAP - 1
      {
      cache.put(&format!("user:g{index}"), "fill");
      }
    assert!(cache.get("user:f0", "fill"), "the refreshed row survived");
    assert!(!cache.get("user:f1", "fill"), "its neighbour was evicted instead");
    cache.put("user:g-last", "fill");
    assert!(!cache.get("user:f0", "fill"), "the refreshed row is the oldest live one now");
    }

  /// The eviction loop is O(1) amortized per put: after the cap is reached,
  /// each further put steps through the order a bounded number of times,
  /// not once per stored entry (review 1, R1-11).
  #[test]
  fn device_cache_put_is_constant_time()
    {
    let cache = DeviceCache::new();
    for index in 0..CAP
      {
      cache.put(&format!("user:a{index}"), "fill");
      }
    let warm =
      {
      let store = cache.inner.lock();
      store.steps
      };
    assert_eq!(warm, 0, "no eviction happened before the cap");
    let extra = 2_000;
    for index in 0..extra
      {
      cache.put(&format!("user:b{index}"), "fill");
      cache.put(&format!("user:a{index}"), "fill");
      }
    let steps =
      {
      let store = cache.inner.lock();
      store.steps - warm
      };
    // Each put pushes one order entry and the loop pops at most that many
    // over the whole run: 2 per put would still be constant per put, while
    // the old `retain` was 10,000 compares per put.
    assert!(steps <= 4 * 2 * extra, "eviction steps {steps} for {} puts", 2 * extra);
    }

  /// An invalidate leaves no live row behind, and the stale order copies it
  /// leaves are skipped by the eviction, not scanned.
  #[test]
  fn device_cache_invalidate_removes_the_user()
    {
    let cache = DeviceCache::new();
    cache.put("user:a", "one");
    cache.invalidate("user:a");
    assert!(!cache.get("user:a", "one"), "the invalidated row is gone");
    cache.put("user:b", "two");
    assert!(cache.get("user:b", "two"));
    }
  }
