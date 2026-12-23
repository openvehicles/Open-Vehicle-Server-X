// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The MP link utilisation counters (SPEC §7.5).
//!
//! Perl counts, per connection, every line it receives and sends
//! (`ApiV2.pm:422,550,640,861,915`: the wire line plus its CRLF) into
//! `DbUtilisation` (`DbDBI.pm:198-209`), keyed by vehicle id and client
//! type. Once a minute `_db_housekeep` (`DbDBI.pm:94-137`) adds each
//! counter with a non-zero total to four `*-OVM-Utilisation` rows of the
//! current UTC day: record 0 = bytes the module received, 1 = bytes the
//! module sent, 2 = bytes apps received, 3 = bytes apps sent. A batch
//! client is never flushed (its client type is neither `C` nor `A`).

use std::collections::HashMap;

use parking_lot::Mutex;

/// The history record type of the utilisation rows.
pub const UTILISATION_TYPE: &str = "*-OVM-Utilisation";

/// The client type of a counted MP line. `C` is the module, `A` an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientKind
  {
  Car,
  App,
  }

/// One counter set per process, keyed by (vehicle, client kind). The values
/// are the server's own view: `rx` counts the bytes the server received
/// from the client, `tx` the bytes it sent to it.
#[derive(Default)]
pub struct Utilisation
  {
  counters: Mutex<HashMap<(String, ClientKind), (u64, u64)>>,
  }

impl Utilisation
  {
  /// No counters.
  pub fn new() -> Self
    {
    Self
      {
      counters: Mutex::new(HashMap::new()),
      }
    }

  /// Count one line's bytes. A line of a batch client is not counted at
  /// all; the caller skips it.
  pub fn count(&self, vehicle: &str, kind: ClientKind, rx: u64, tx: u64)
    {
    if rx == 0 && tx == 0
      {
      return;
      }
    let mut counters = self.counters.lock();
    let entry = counters.entry((vehicle.to_string(), kind)).or_insert((0, 0));
    entry.0 = entry.0.saturating_add(rx);
    entry.1 = entry.1.saturating_add(tx);
    }

  /// The counters with a non-zero total, cleared. Perl resets
  /// `%utilisations` after the flush (`DbDBI.pm:136`).
  pub fn drain(&self) -> Vec<(String, ClientKind, u64, u64)>
    {
    let counters = std::mem::take(&mut *self.counters.lock());
    counters.into_iter()
      .filter(|(_, (rx, tx))| rx + tx > 0)
      .map(|((vehicle, kind), (rx, tx))| (vehicle, kind, rx, tx))
      .collect()
    }
  }

/// Days a `*-OVM-Utilisation` row is kept (SPEC section 7.5, owner
/// 2026-12-17). Perl expired it at the next UTC midnight
/// (`DbDBI.pm:133-136`), so `C30` only ever showed today.
pub const UTILISATION_KEEP_DAYS: i64 = 90;

/// The `*-OVM-Utilisation` row key: the current UTC day at `00:00:00`
/// (as Perl), and the expiry `UTILISATION_KEEP_DAYS` days after it. Both in
/// milliseconds since the epoch, like every history row.
pub fn utilisation_window(now_ms: i64) -> (i64, i64)
  {
  let day = now_ms.div_euclid(86_400_000) * 86_400_000;
  (day, day + UTILISATION_KEEP_DAYS * 86_400_000)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn counters_accumulate_and_drain_once()
    {
    let counters = Utilisation::new();
    counters.count("DEMO", ClientKind::Car, 10, 20);
    counters.count("DEMO", ClientKind::Car, 5, 0);
    counters.count("DEMO", ClientKind::App, 0, 7);
    counters.count("DEMO", ClientKind::App, 0, 0);
    let rows = counters.drain();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.contains(&("DEMO".to_string(), ClientKind::Car, 15, 20)), "{rows:?}");
    assert!(rows.contains(&("DEMO".to_string(), ClientKind::App, 0, 7)), "{rows:?}");
    assert!(counters.drain().is_empty(), "a drain clears");
    }

  /// `DbDBI.pm:133-136`: the row is the UTC day at midnight. It is kept 90
  /// days (owner 2026-12-17), not until the next midnight as in Perl.
  #[test]
  fn window_is_the_utc_day_kept_90_days()
    {
    let (day, expires) = utilisation_window(86_400_000 + 123_456);
    assert_eq!(day, 86_400_000);
    assert_eq!(expires, 91 * 86_400_000);
    }
  }
