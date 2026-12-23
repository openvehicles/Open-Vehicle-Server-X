// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Errors returned by the core. Store failures keep the store's display text.

use crate::limits::LiveLimit;

#[derive(Debug)]
pub enum CoreError
  {
  Invalid(String),
  NotFound,
  Disabled,
  Forbidden,
  Limit(LiveLimit),
  Store(ovms_store::StoreError),
  }

impl std::fmt::Display for CoreError
  {
  /// The text the HTTP and MP error paths print; a store failure keeps the store's text.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::Invalid(text) => write!(formatter, "{text}"),
      Self::NotFound => write!(formatter, "not found"),
      Self::Disabled => write!(formatter, "disabled"),
      Self::Forbidden => write!(formatter, "forbidden"),
      Self::Limit(limit) => write!(formatter, "limit {limit:?}"),
      Self::Store(err) => write!(formatter, "{err}"),
      }
    }
  }

impl From<ovms_store::StoreError> for CoreError
  {
  /// Map the store's `NotFound` onto the core's, so callers see one error shape.
  fn from(err: ovms_store::StoreError) -> Self
    {
    match err
      {
      ovms_store::StoreError::NotFound => Self::NotFound,
      other => Self::Store(other),
      }
    }
  }
