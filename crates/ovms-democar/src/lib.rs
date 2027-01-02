// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-process demo car. SPEC §16.
//!
//! The wire source is `demo` (`Source::Democar`). The contract lists that
//! string in the metric `source` description. The Rust variant name is
//! `Democar`. Presence is `mp` with no peer: SPEC §7.2 and the connection
//! object only have `none`, `mp`, and `mqtt`.

mod drive;
mod report;
mod route;
mod settings;
mod shell;
mod sim;
mod weather;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::
  {
  Arc,
  Mutex,
  };

pub use drive::
  {
  start,
  Demo,
  Options,
  };

/// Where the ambient temperature comes from. Tests pass [`Ambient::Fixed`] or
/// [`Ambient::Script`] so the Observatory is never contacted.
#[derive(Clone)]
pub enum Ambient
  {
  Observatory,
  Fixed(i32),
  Script(Arc<tokio::sync::Mutex<VecDeque<Result<i32, String>>>>),
  }

static TEST_AMBIENT: Mutex<Option<i32>> = Mutex::new(None);

/// Integration tests set this before the server starts. `None` uses the Observatory.
pub fn set_test_ambient(temp: Option<i32>)
  {
  *TEST_AMBIENT.lock().expect("ambient") = temp;
  }

/// The ambient override installed by [`set_test_ambient`], if any.
pub fn test_ambient() -> Option<i32>
  {
  *TEST_AMBIENT.lock().expect("ambient")
  }
