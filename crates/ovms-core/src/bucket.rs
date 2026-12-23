// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §8.1, decision D25: the inbound token bucket, one per MP session and
//! one per MQTT client. It refills at `[limits] messages_per_second` and
//! `[limits] bytes_per_second` and holds one second of each. A line the
//! bucket cannot pay for is refused; the caller stops reading that socket
//! until the bucket can pay again (backpressure, not a drop), and the
//! session stays open.

use std::time::Duration;

use tokio::time::Instant;

/// The inbound rate, read live from the config on each line.
#[derive(Clone, Copy, Debug)]
pub struct InboundRate
  {
  /// Messages per second. `0` means no message cap.
  pub messages_per_second: u32,
  /// Bytes per second. `0` means no byte cap.
  pub bytes_per_second: u32,
  }

impl InboundRate
  {
  /// SPEC §8.1, §14: 50 messages a second and 64 KiB a second.
  pub const fn spec() -> Self
    {
    Self
      {
      messages_per_second: 50,
      bytes_per_second: 65_536,
      }
    }

  /// Whether either cap is set.
  pub fn limited(self) -> bool
    {
    self.messages_per_second > 0 || self.bytes_per_second > 0
    }
  }

/// One session's inbound budget. Created full, so a session that stays
/// under the rate never waits. The token state is interior-mutable: the
/// session loop holds the session through a shared reference while it
/// waits, and the session moves between threads, so the spend cannot take
/// `&mut self`.
pub struct TokenBucket
  {
  state: std::sync::Mutex<State>,
  }

#[derive(Clone, Copy)]
struct State
  {
  messages: f64,
  bytes: f64,
  at: Instant,
  }

impl TokenBucket
  {
  /// A full bucket at `now`.
  pub fn new(rate: InboundRate, now: Instant) -> Self
    {
    Self
      {
      state: std::sync::Mutex::new(State
        {
        messages: f64::from(rate.messages_per_second),
        bytes: f64::from(rate.bytes_per_second),
        at: now,
        }),
      }
    }

  /// Whether the bucket can pay for a line of `line_bytes` at `now`.
  /// `true` spends the tokens; `false` spends nothing, so the caller waits
  /// and asks again.
  ///
  /// A line bigger than one second's budget can never be paid by a refill,
  /// which would stall the session for ever. Such a line is admitted once
  /// the bucket is full, and the spend floors the balance at 0 (owner,
  /// 2026-12-22): the next line waits for the bucket to refill from empty,
  /// never for an overspend debt to flow back. The bucket still meters the
  /// bytes at the configured rate.
  pub fn take(&self, rate: InboundRate, line_bytes: usize, now: Instant) -> bool
    {
    let mut state = self.lock();
    self.refill(&mut state, rate, now);
    let bytes = line_bytes as f64;
    let needs_message = rate.messages_per_second > 0;
    let needs_bytes = rate.bytes_per_second > 0;
    let messages_full = !needs_message || state.messages >= f64::from(rate.messages_per_second);
    let bytes_full = !needs_bytes || state.bytes >= f64::from(rate.bytes_per_second);
    if needs_message && state.messages < 1.0 && !messages_full
      {
      return false;
      }
    if needs_bytes && state.bytes < bytes && !bytes_full
      {
      return false;
      }
    if needs_message
      {
      // The balance floors at 0: an oversized line spends the full bucket,
      // not more, so the next line starts from an empty bucket, not a debt.
      state.messages = (state.messages - 1.0).max(0.0);
      }
    if needs_bytes
      {
      state.bytes = (state.bytes - bytes).max(0.0);
      }
    true
    }

  /// How long until the bucket can pay for a line of `line_bytes`, or
  /// `None` when it can pay now or no cap applies. The caller waits this
  /// long and then asks again, so a rate change in between is honoured.
  /// The refill happens here too: a caller that only asks (the MP session
  /// admits a line before it reads it) must see the balance move, or it
  /// would wait for ever on a stale balance.
  pub fn wait_for(&self, rate: InboundRate, line_bytes: usize, now: Instant) -> Option<Duration>
    {
    let mut state = self.lock();
    self.refill(&mut state, rate, now);
    let mut wait = 0.0_f64;
    if rate.messages_per_second > 0 && state.messages < 1.0
      {
      wait = wait.max((1.0 - state.messages) / f64::from(rate.messages_per_second));
      }
    let bytes = line_bytes as f64;
    if rate.bytes_per_second > 0 && state.bytes < bytes
      {
      wait = wait.max((bytes - state.bytes) / f64::from(rate.bytes_per_second));
      }
    if wait <= 0.0
      {
      None
      }
    else
      {
      Some(Duration::from_secs_f64(wait))
      }
    }

  /// Take the state lock, recovering a poisoned one.
  fn lock(&self) -> std::sync::MutexGuard<'_, State>
    {
    self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

  /// Add the tokens accrued since the last call, capped at one second of each.
  fn refill(&self, state: &mut State, rate: InboundRate, now: Instant)
    {
    let elapsed = now.saturating_duration_since(state.at).as_secs_f64();
    if rate.messages_per_second > 0
      {
      state.messages = (state.messages + elapsed * f64::from(rate.messages_per_second)).min(f64::from(rate.messages_per_second));
      }
    if rate.bytes_per_second > 0
      {
      state.bytes = (state.bytes + elapsed * f64::from(rate.bytes_per_second)).min(f64::from(rate.bytes_per_second));
      }
    state.at = now;
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The test rate: ten messages and one hundred bytes a second.
  fn rate() -> InboundRate
    {
    InboundRate
      {
      messages_per_second: 10,
      bytes_per_second: 100,
      }
    }

  #[test]
  fn a_full_bucket_pays_then_refuses()
    {
    let now = Instant::now();
    let bucket = TokenBucket::new(rate(), now);
    // The normal path: ten lines of ten bytes are all taken.
    for _ in 0..10
      {
      assert!(bucket.take(rate(), 10, now), "a full bucket pays");
      }
    // The eleventh line waits; nothing is spent on the refusal.
    assert!(!bucket.take(rate(), 10, now), "an empty bucket refuses");
    assert!(bucket.wait_for(rate(), 10, now).is_some(), "the caller is told how long to wait");
    }

  /// Stage 8 (owner 2026-12-22): the oversized-line admit floors the bucket
  /// balance at 0. The normal path first: a full bucket pays a small line.
  /// Then a line bigger than one second's budget is admitted once the bucket
  /// is full, and the balance floors at 0 instead of going into debt: the
  /// next normal line waits only for its own bytes to refill, and is then
  /// accepted.
  #[test]
  fn oversized_line_admitted_balance_floored_at_zero()
    {
    let now = Instant::now();
    let bucket = TokenBucket::new(rate(), now);
    // The normal path: a full bucket pays a small line.
    assert!(bucket.take(rate(), 10, now), "a full bucket pays a small line");
    // A second later the bucket is full again, and the oversized line is
    // admitted once.
    let full = now + Duration::from_secs(1);
    assert!(bucket.take(rate(), 1_000, full), "an oversized line is admitted when the bucket is full");
    // The balance floors at 0: the next line waits only for its own ten
    // bytes (100 ms at 100 bytes/s), not for the 900-byte overspend too.
    assert!(!bucket.take(rate(), 10, full), "an empty bucket refuses");
    let wait = bucket.wait_for(rate(), 10, full).expect("the caller is told how long to wait");
    assert!(wait <= Duration::from_millis(120), "the balance floors at 0, no overspend debt: {wait:?}");
    // The next normal line is accepted once its own bytes have refilled.
    let later = full + Duration::from_millis(150);
    assert!(bucket.take(rate(), 10, later), "the next normal line is accepted from the refilled balance");
    }

  #[test]
  fn the_bucket_refills_over_time()
    {
    let now = Instant::now();
    let bucket = TokenBucket::new(rate(), now);
    for _ in 0..10
      {
      assert!(bucket.take(rate(), 10, now));
      }
    // Half a second later five messages and fifty bytes have returned.
    let later = now + Duration::from_millis(500);
    assert!(bucket.take(rate(), 10, later), "the refill pays again");
    }

  #[test]
  fn a_zero_rate_is_no_cap()
    {
    let open = InboundRate
      {
      messages_per_second: 0,
      bytes_per_second: 0,
      };
    let now = Instant::now();
    let bucket = TokenBucket::new(open, now);
    for _ in 0..1_000
      {
      assert!(bucket.take(open, 1_000_000, now), "no cap never refuses");
      }
    assert!(bucket.wait_for(open, 1, now).is_none());
    }
  }
