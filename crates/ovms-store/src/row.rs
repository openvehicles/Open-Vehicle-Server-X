// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Named-column reads that work for both engines. Flags are integers, not a bool
//! column, so SQLite INTEGER and MySQL BIGINT both decode as `i64`.

use sqlx::Row;

use crate::error::StoreError;

/// The generated row id of an INSERT, spelled per engine.
pub(crate) trait Inserted
  {
  /// The generated row id of the INSERT this result came from.
  fn inserted(&self) -> Result<i64, StoreError>;
  }

impl Inserted for sqlx::sqlite::SqliteQueryResult
  {
  /// SQLite: the `last_insert_rowid`.
  fn inserted(&self) -> Result<i64, StoreError>
    {
    Ok(self.last_insert_rowid())
    }
  }

impl Inserted for sqlx::mysql::MySqlQueryResult
  {
  /// MySQL: the `last_insert_id`, which arrives as `u64`.
  fn inserted(&self) -> Result<i64, StoreError>
    {
    i64::try_from(self.last_insert_id()).map_err(|_| StoreError::Backend("insert id".to_string()))
    }
  }

/// Named-column reads of one row, spelled per engine: MySQL hands
/// `utf8mb4_bin` columns over as bytes, SQLite as text.
pub(crate) trait ReadRow
  {
  /// The named column as `i64`.
  fn i64(&self, name: &str) -> Result<i64, sqlx::Error>;
  /// The named column as `i64`, `None` when the column is NULL.
  fn opt_i64(&self, name: &str) -> Result<Option<i64>, sqlx::Error>;
  /// The named column as text.
  fn string(&self, name: &str) -> Result<String, sqlx::Error>;
  /// The named column as text, `None` when the column is NULL.
  fn opt_string(&self, name: &str) -> Result<Option<String>, sqlx::Error>;
  /// The named column as bytes.
  fn bytes(&self, name: &str) -> Result<Vec<u8>, sqlx::Error>;
  /// The named column as bytes, `None` when the column is NULL.
  fn opt_bytes(&self, name: &str) -> Result<Option<Vec<u8>>, sqlx::Error>;
  /// An integer column read as a bool (0 is false): the flags are
  /// integers, not a bool column, so both engines decode the same way.
  fn flag(&self, name: &str) -> Result<bool, sqlx::Error>
    {
    Ok(self.i64(name)? != 0)
    }
  }

impl ReadRow for sqlx::sqlite::SqliteRow
  {
  /// The named column as `i64`.
  fn i64(&self, name: &str) -> Result<i64, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as `i64`, `None` when the column is NULL.
  fn opt_i64(&self, name: &str) -> Result<Option<i64>, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as text.
  fn string(&self, name: &str) -> Result<String, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as text, `None` when the column is NULL.
  fn opt_string(&self, name: &str) -> Result<Option<String>, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as bytes.
  fn bytes(&self, name: &str) -> Result<Vec<u8>, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as bytes, `None` when the column is NULL.
  fn opt_bytes(&self, name: &str) -> Result<Option<Vec<u8>>, sqlx::Error>
    {
    self.try_get(name)
    }
  }

impl ReadRow for sqlx::mysql::MySqlRow
  {
  /// The named column as `i64`.
  fn i64(&self, name: &str) -> Result<i64, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as `i64`, `None` when the column is NULL.
  fn opt_i64(&self, name: &str) -> Result<Option<i64>, sqlx::Error>
    {
    self.try_get(name)
    }
  /// `utf8mb4_bin` columns arrive as VARBINARY. Decode them as UTF-8.
  fn string(&self, name: &str) -> Result<String, sqlx::Error>
    {
    utf8(self.try_get(name)?)
    }
  /// The named column as text, `None` when the column is NULL.
  fn opt_string(&self, name: &str) -> Result<Option<String>, sqlx::Error>
    {
    self.try_get::<Option<Vec<u8>>, _>(name)?.map(utf8).transpose()
    }
  /// The named column as bytes.
  fn bytes(&self, name: &str) -> Result<Vec<u8>, sqlx::Error>
    {
    self.try_get(name)
    }
  /// The named column as bytes, `None` when the column is NULL.
  fn opt_bytes(&self, name: &str) -> Result<Option<Vec<u8>>, sqlx::Error>
    {
    self.try_get(name)
    }
  }

/// Decodes `utf8mb4_bin` bytes, which arrive as VARBINARY, as UTF-8.
fn utf8(bytes: Vec<u8>) -> Result<String, sqlx::Error>
  {
  String::from_utf8(bytes).map_err(|err| sqlx::Error::Decode(Box::new(err)))
  }
