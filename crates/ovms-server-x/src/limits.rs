// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Per-listener, per-address, and pre-authentication caps.
//!
//! Per-address maps drop an entry when its count reaches 0. The keyed rate
//! limiter is pruned with `retain_recent`.
//!
//! IPv6 is keyed by the /64 prefix (the last 64 bits zeroed). IPv4-mapped
//! IPv6 is keyed as the embedded IPv4. This prefix is an invented detail:
//! SPEC §14 says per-address and does not name a prefix. An address in
//! `trusted_proxies` or `exempt_cidrs` is not counted; HTTP applies the cap
//! to the client address after `X-Forwarded-For` via `rebind`.

use std::collections::HashMap;
use std::net::
  {
  IpAddr,
  Ipv6Addr,
  };
use std::num::NonZeroU32;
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

use arc_swap::ArcSwap;
use governor::
  {
  Quota,
  RateLimiter,
  };
use ovms_http::
  {
  ClientSlot,
  Rebind,
  };

use crate::config::Config;

type Keyed = RateLimiter<IpAddr, governor::state::keyed::DefaultKeyedStateStore<IpAddr>, governor::clock::DefaultClock>;

/// The per-address caps for one listener family: a keyed rate limiter
/// (SPEC §14 per-address per-second) and a concurrent-connection count,
/// both keyed by [`address_prefix`], both hot-reloaded from the live
/// config. Addresses in `trusted_proxies` or `exempt_cidrs` pass unmetered.
#[derive(Clone)]
pub struct AddressBook
  {
  config: Arc<ArcSwap<Config>>,
  counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
  rate: Arc<Mutex<RateState>>,
  }

/// The rate limiter and its configured rate, rebuilt when a reload
/// changes `per_address_per_second`; `checks` counts prunes.
struct RateState
  {
  per_second: u64,
  limiter: Option<Keyed>,
  checks: u64,
  }

/// One connection's held per-address slot: the keyed address while it is
/// counted, `None` while the address is unmetered (exempt/trusted).
pub struct AddrSlot
  {
  ip: Mutex<Option<IpAddr>>,
  book: AddressBook,
  }

/// Why an address was refused: the rate cap or the concurrent-connection cap.
pub enum AddressRefuse
  {
  Rate,
  Concurrent,
  }

impl AddressBook
  {
  /// Build the book from the current config snapshot.
  pub fn new(config: Arc<ArcSwap<Config>>) -> Self
    {
    let per_second = config.load().limits.per_address_per_second;
    Self
      {
      config,
      counts: Arc::new(Mutex::new(HashMap::new())),
      rate: Arc::new(Mutex::new(RateState
        {
        per_second,
        limiter: limiter_for(per_second),
        checks: 0,
        })),
      }
    }

  /// Acquire this address's slot: unmetered for exempt/trusted addresses,
  /// otherwise rate-checked and counted; `Err` says which cap refused.
  pub fn try_acquire(&self, ip: IpAddr) -> Result<AddrSlot, AddressRefuse>
    {
    if self.is_uncapped(ip)
      {
      return Ok(self.unmetered());
      }
    self.admit(ip)
    }

  /// A slot that holds no key: exempt and trusted addresses are not counted.
  fn unmetered(&self) -> AddrSlot
    {
    AddrSlot
      {
      ip: Mutex::new(None),
      book: self.clone(),
      }
    }

  /// Count a metered address in: rate cap first, then the concurrent cap.
  fn admit(&self, ip: IpAddr) -> Result<AddrSlot, AddressRefuse>
    {
    let key = address_prefix(ip);
    if !self.allow_rate(key)
      {
      return Err(AddressRefuse::Rate);
      }
    if !self.hold_key(key)
      {
      return Err(AddressRefuse::Concurrent);
      }
    Ok(AddrSlot
      {
      ip: Mutex::new(Some(key)),
      book: self.clone(),
      })
    }

  /// The address is in `exempt_cidrs` (SPEC §14: not counted).
  fn is_exempt(&self, ip: IpAddr) -> bool
    {
    self.config.load().exempt().iter().any(|cidr| cidr.contains(ip))
    }

  /// The address is in `trusted_proxies` (its own connections not counted;
  /// client addresses arrive via `rebind`, SPEC §14).
  fn is_trusted(&self, ip: IpAddr) -> bool
    {
    self.config.load().trusted().iter().any(|cidr| cidr.contains(ip))
    }

  fn is_uncapped(&self, ip: IpAddr) -> bool
    {
    self.is_exempt(ip) || self.is_trusted(ip)
    }

  /// One rate-limiter check for the key; every 32nd check also prunes
  /// expired states so the limiter map cannot grow without bound. The
  /// rate is re-read from the config on each call (hot reload, SPEC §14).
  fn allow_rate(&self, ip: IpAddr) -> bool
    {
    let mut rate = self.rate.lock().expect("address rate");
    let wanted = self.config.load().limits.per_address_per_second;
    if rate.per_second != wanted
      {
      rate.per_second = wanted;
      rate.limiter = limiter_for(wanted);
      }
    rate.checks = rate.checks.wrapping_add(1);
    let prune = rate.checks.is_multiple_of(32);
    let allowed = match &rate.limiter
      {
      None => false,
      Some(limiter) => limiter.check_key(&ip).is_ok(),
      };
    if prune
      && let Some(limiter) = &rate.limiter
      {
      limiter.retain_recent();
      }
    allowed
    }

  /// Drop one held slot for the key; the map entry goes when it reaches 0.
  fn release(&self, ip: IpAddr)
    {
    let mut counts = self.counts.lock().expect("address counts");
    let Some(count) = counts.get_mut(&ip)
    else
      {
      return;
      };
    *count = count.saturating_sub(1);
    if *count == 0
      {
      counts.remove(&ip);
      }
    }

  /// Take one of the key's concurrent-connection slots under
  /// `limits.per_address_connections`, re-read live (SPEC §14).
  fn hold_key(&self, key: IpAddr) -> bool
    {
    let limit = self.config.load().limits.per_address_connections as usize;
    let mut counts = self.counts.lock().expect("address counts");
    let count = counts.get(&key).copied().unwrap_or(0);
    if count >= limit
      {
      return false;
      }
    counts.insert(key, count + 1);
    true
    }
  }

/// IPv6 /64, or the embedded IPv4 when the address is IPv4-mapped.
/// Invented: SPEC §14 does not name a prefix.
pub(crate) fn address_prefix(ip: IpAddr) -> IpAddr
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

impl AddrSlot
  {
  /// Share the slot with the accepted connection's task.
  pub fn into_arc(self) -> Arc<AddrSlot>
    {
    Arc::new(self)
    }
  }

impl ClientSlot for AddrSlot
  {
  /// Re-key the slot to the client address behind a trusted proxy
  /// (SPEC §14 via `rebind`): move or release the count, re-checking both
  /// caps for the new address.
  fn rebind(&self, to: IpAddr) -> Rebind
    {
    let mut current = self.ip.lock().expect("address slot");
    if self.book.is_uncapped(to)
      {
      if let Some(from) = current.take()
        {
        self.book.release(from);
        }
      return Rebind::Ok;
      }
    let key = address_prefix(to);
    if *current == Some(key)
      {
      return Rebind::Ok;
      }
    if !self.book.allow_rate(key)
      {
      return Rebind::RateLimited;
      }
    if !self.book.hold_key(key)
      {
      return Rebind::Full;
      }
    if let Some(from) = current.replace(key)
      {
      self.book.release(from);
      }
    Rebind::Ok
    }
  }

impl Drop for AddrSlot
  {
  /// Free the held per-address count when the connection ends.
  fn drop(&mut self)
    {
    if let Some(ip) = self.ip.lock().expect("address slot").take()
      {
      self.book.release(ip);
      }
    }
  }

/// The keyed rate limiter for one `per_second` setting, or `None` when
/// the configured rate is 0 (every address refused).
fn limiter_for(per_second: u64) -> Option<Keyed>
  {
  let per_second = u32::try_from(per_second).unwrap_or(u32::MAX);
  let per_second = NonZeroU32::new(per_second)?;
  Some(RateLimiter::keyed(Quota::per_second(per_second)))
  }

/// A per-listener connection permit: an atomic count under a limit,
/// released on drop or explicitly.
pub struct Permit
  {
  count: Arc<AtomicUsize>,
  held: bool,
  }

impl Permit
  {
  /// Take one slot of the listener's count, or `None` at the limit. The
  /// compare-exchange loop is the lock-free admission; limits are read
  /// per call, so a reload applies to the next connection.
  pub fn try_acquire(count: &Arc<AtomicUsize>, limit: usize) -> Option<Self>
    {
    let mut current = count.load(Ordering::Acquire);
    loop
      {
      if current >= limit
        {
        return None;
        }
      match count.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
        Ok(_) =>
          {
          return Some(Self
            {
            count: count.clone(),
            held: true,
            });
          }
        Err(value) => current = value,
        }
      }
    }

  /// Give the slot back before drop, if still held.
  pub fn release(&mut self)
    {
    if self.held
      {
      self.count.fetch_sub(1, Ordering::AcqRel);
      self.held = false;
      }
    }
  }

impl Drop for Permit
  {
  /// Release the slot when the permit is dropped.
  fn drop(&mut self)
    {
    self.release();
    }
  }

/// A fresh zeroed counter for a listener's concurrent-connection permit.
pub fn counter() -> Arc<AtomicUsize>
  {
  Arc::new(AtomicUsize::new(0))
  }

/// D28 (SPEC §8.1, §14): the first-line or first-packet deadline of a
/// listener, in seconds. While the listener's pre-authentication pool is
/// more than half full (`held` permits taken of
/// `[limits] pre_auth_per_listener`), the deadline is
/// `[limits] mp_first_line_seconds_busy`; otherwise it is the listener's
/// own wait (`normal`). It applies to the MP first line, the `/apiv2`
/// first frame, the MQTT CONNECT wait, and the HTTP header wait. The busy
/// value never lengthens a listener's own wait: a busier pool waits for
/// less, not more, so an operator who set a short `normal` keeps it.
pub(crate) fn first_line_seconds(config: &Config, held: usize, normal: u64) -> u64
  {
  let held = u64::try_from(held).unwrap_or(u64::MAX);
  if held.saturating_mul(2) > config.limits.pre_auth_per_listener
    {
    config.limits.mp_first_line_seconds_busy.max(1).min(normal.max(1))
    }
  else
    {
    normal.max(1)
    }
  }

/// Why a pre-authentication connection was refused.
pub enum PreauthRefuse
  {
  /// The per-listener cap (`limits.pre_auth_per_listener`).
  Listener,
  /// The per-source cap (`limits.pre_auth_per_source`, SPEC §14 SA-3).
  Source,
  }

/// SPEC §14 (SA-3): pre-authentication connections per source address,
/// IPv4 /32 and IPv6 /64, next to the per-listener cap. A connection over
/// the cap is closed at once, and the slot is freed when the connection
/// stops being pre-authentication — the same moment the per-listener
/// permit is freed. A source in `trusted_proxies` or `exempt_cidrs` is not
/// counted, like the per-address caps: a trusted proxy's own address must
/// not carry every client behind it.
#[derive(Clone)]
pub struct SourceBook
  {
  config: Arc<ArcSwap<Config>>,
  counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
  }

/// One held pre-authentication slot: the per-listener permit plus the
/// per-source slot. Both are freed together.
pub struct SourcePermit
  {
  listener: Permit,
  source: Mutex<Option<IpAddr>>,
  book: SourceBook,
  }

impl SourceBook
  {
  /// Build the book over the shared config snapshot.
  pub fn new(config: Arc<ArcSwap<Config>>) -> Self
    {
    Self
      {
      config,
      counts: Arc::new(Mutex::new(HashMap::new())),
      }
    }

  /// Exempt or trusted addresses are not counted, like the per-address caps.
  fn is_uncapped(&self, ip: IpAddr) -> bool
    {
    let snapshot = self.config.load();
    snapshot.exempt().iter().any(|cidr| cidr.contains(ip)) || snapshot.trusted().iter().any(|cidr| cidr.contains(ip))
    }

  /// Acquire the per-listener permit and the per-source slot, or say which
  /// cap refused. Both limits are read at acquire, so a reload applies to
  /// the next connection (SPEC §14: the key is hot-reloadable).
  pub fn try_acquire(&self, listener: &Arc<AtomicUsize>, listener_limit: usize, source_limit: usize, ip: IpAddr) -> Result<SourcePermit, PreauthRefuse>
    {
    let Some(permit) = Permit::try_acquire(listener, listener_limit)
    else
      {
      return Err(PreauthRefuse::Listener);
      };
    let uncapped = self.is_uncapped(ip);
    let granted = if uncapped
      {
      None
      }
    else
      {
      let key = address_prefix(ip);
      if self.hold(key, source_limit)
        {
        Some(key)
        }
      else
        {
        None
        }
      };
    if granted.is_none() && !uncapped
      {
      // The per-source cap refused; give the listener permit back.
      drop(permit);
      return Err(PreauthRefuse::Source);
      }
    Ok(SourcePermit
      {
      listener: permit,
      source: Mutex::new(granted),
      book: self.clone(),
      })
    }

  /// Take one of the key's pre-authentication slots under
  /// `limits.pre_auth_per_source` (SPEC §14 SA-3).
  fn hold(&self, key: IpAddr, limit: usize) -> bool
    {
    let mut counts = self.counts.lock().expect("pre-auth source counts");
    let count = counts.get(&key).copied().unwrap_or(0);
    if count >= limit
      {
      return false;
      }
    counts.insert(key, count + 1);
    true
    }

  /// Drop one held pre-authentication slot for the key; the map entry
  /// goes when it reaches 0.
  fn release(&self, key: IpAddr)
    {
    let mut counts = self.counts.lock().expect("pre-auth source counts");
    let Some(count) = counts.get_mut(&key)
    else
      {
      return;
      };
    *count = count.saturating_sub(1);
    if *count == 0
      {
      counts.remove(&key);
      }
    }
  }

impl SourcePermit
  {
  /// Free the listener permit and the source slot together — the moment
  /// the connection stops being pre-authentication (SPEC §14 SA-3).
  pub fn release(&mut self)
    {
    self.listener.release();
    if let Some(key) = self.source.lock().expect("pre-auth source slot").take()
      {
      self.book.release(key);
      }
    }
  }

impl Drop for SourcePermit
  {
  /// Free both slots when the permit is dropped.
  fn drop(&mut self)
    {
    self.release();
    }
  }
