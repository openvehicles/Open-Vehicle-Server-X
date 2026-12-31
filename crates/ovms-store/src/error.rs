// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Store failures. Display text never includes a database password.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError
  {
  NotFound,
  Conflict,
  Constraint,
  LastAdmin,
  Expired,
  Reused,
  Used,
  /// SPEC §33.9: the stored version of an app settings document is not
  /// the version the write replaces. Nothing changed.
  StaleVersion,
  /// SPEC §33.9: a create would pass `[limits] appdata_keys`.
  LimitReached,
  /// SPEC §33.9: the serialised data is over `[limits] appdata_bytes`.
  TooLarge,
  Invalid(String),
  Version(String),
  Backend(String),
  }

impl fmt::Display for StoreError
  {
  /// The messages the API error mapping reads; none names a password.
  fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result
    {
    match self
      {
      Self::NotFound => write!(out, "not found"),
      Self::Conflict => write!(out, "already exists"),
      Self::Constraint => write!(out, "constraint failed"),
      Self::LastAdmin => write!(out, "the last enabled admin cannot be removed"),
      Self::Expired => write!(out, "expired"),
      Self::Reused => write!(out, "refresh token reused"),
      Self::Used => write!(out, "token already used"),
      Self::StaleVersion => write!(out, "the stored version is not the one replaced"),
      Self::LimitReached => write!(out, "the document limit is reached"),
      Self::TooLarge => write!(out, "the data is over the size limit"),
      Self::Invalid(msg) | Self::Version(msg) | Self::Backend(msg) => write!(out, "{msg}"),
      }
    }
  }

impl std::error::Error for StoreError {}

/// Maps a driver error to its store class: a unique violation is a
/// `Conflict`, a foreign-key violation a `Constraint`, anything else a
/// `Backend` message.
pub(crate) fn map_db(err: sqlx::Error) -> StoreError
  {
  match &err
    {
    sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Conflict,
    sqlx::Error::Database(db) if db.is_foreign_key_violation() => StoreError::Constraint,
    _ => StoreError::Backend(err.to_string()),
    }
  }
