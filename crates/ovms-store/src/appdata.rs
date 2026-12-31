// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The app settings store (SPEC §33.9): `user_appdata` rows of
//! `me.appdata.get|set|delete`. The store never reads the content; it
//! bounds the serialised size and the documents per user.

use crate::core::
  {
  commits,
  CoreStore,
  write_tx,
  };
use crate::error::
  {
  map_db,
  StoreError,
  };
use crate::model::
  {
  appdata_key_ok,
  AppData,
  NewAppData,
  };
use crate::open::
  {
  on_pool,
  Db,
  };
use crate::row::ReadRow;

impl CoreStore
  {
  /// One document of a user. An unknown key is `NotFound` (SPEC §33.9).
  pub async fn get_appdata(&self, user_id: i64, key: &str) -> Result<AppData, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT `key`, version, data, updated_at FROM user_appdata WHERE user_id = ? AND `key` = ?")
        .bind(user_id)
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      appdata_from(&row)
      })
    }

  /// Creates or replaces one document (SPEC §33.9). The compare and the
  /// write are one transaction; a `replaced_version` that is not the
  /// stored one answers `StaleVersion` and changes nothing — that
  /// includes `0` for a document that exists and a version above `0`
  /// for one that does not. A create over `[limits] appdata_keys`
  /// answers `LimitReached`; the count and the insert share the
  /// transaction, and a write of an existing document is never refused
  /// for the count. Data over `[limits] appdata_bytes` answers
  /// `TooLarge` before the transaction opens.
  pub async fn set_appdata(&self, write: &NewAppData) -> Result<AppData, StoreError>
    {
    if !appdata_key_ok(&write.key)
      {
      return Err(StoreError::Invalid("appdata key".to_string()));
      }
    if write.max_bytes < 1 || write.max_keys < 1
      {
      return Err(StoreError::Invalid("appdata limit".to_string()));
      }
    if write.data.len() as i64 > write.max_bytes
      {
      return Err(StoreError::TooLarge);
      }
    write_tx!(self, tx,
      {
      // MariaDB starts a plain transaction, so the user's row is locked
      // first: the concurrent writers of one user serialise, and the
      // count and the insert of a create cannot race. SQLite took the
      // write lock at `BEGIN IMMEDIATE` (see `vehicle_row_lock`).
      let locked: Option<i64> = sqlx::query_scalar(&format!("SELECT id FROM users WHERE id = ?{}", user_row_lock(&self.db)))
        .bind(write.user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db)?;
      if locked.is_none()
        {
        // The user is gone; the insert would fail its foreign key.
        return Err(StoreError::Constraint);
        }
      let stored: Option<i64> = sqlx::query_scalar("SELECT version FROM user_appdata WHERE user_id = ? AND `key` = ?")
        .bind(write.user_id)
        .bind(&write.key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db)?;
      match stored
        {
        None if write.replaced_version == 0 =>
          {
          let held: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM user_appdata WHERE user_id = ?")
            .bind(write.user_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_db)?;
          if held >= write.max_keys
            {
            return Err(StoreError::LimitReached);
            }
          sqlx::query("INSERT INTO user_appdata (user_id, `key`, version, data, updated_at) VALUES (?, ?, 1, ?, ?)")
            .bind(write.user_id)
            .bind(&write.key)
            .bind(&write.data)
            .bind(write.now)
            .execute(&mut *tx)
            .await
            .map_err(map_db)?;
          }
        Some(version) if version == write.replaced_version =>
          {
          sqlx::query("UPDATE user_appdata SET version = version + 1, data = ?, updated_at = ? WHERE user_id = ? AND `key` = ?")
            .bind(&write.data)
            .bind(write.now)
            .bind(write.user_id)
            .bind(&write.key)
            .execute(&mut *tx)
            .await
            .map_err(map_db)?;
          }
        _ => return Err(StoreError::StaleVersion),
        }
      let row = sqlx::query("SELECT `key`, version, data, updated_at FROM user_appdata WHERE user_id = ? AND `key` = ?")
        .bind(write.user_id)
        .bind(&write.key)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db)?;
      appdata_from(&row)
      })
    }

  /// Deletes one document of a user. An unknown key is `NotFound`
  /// (SPEC §33.9). The rows of a deleted user are gone with the user,
  /// through the foreign key's cascade.
  pub async fn delete_appdata(&self, user_id: i64, key: &str) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      let result = sqlx::query("DELETE FROM user_appdata WHERE user_id = ? AND `key` = ?")
        .bind(user_id)
        .bind(key)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      if result.rows_affected() == 0
        {
        Err(StoreError::NotFound)
        }
      else
        {
        Ok(())
        }
      })
    }
  }

/// The row-lock suffix of a set transaction's first read. MariaDB needs
/// the user's row locked so the writers of one user serialise; SQLite
/// took the whole write lock at `BEGIN IMMEDIATE` and does not parse
/// `FOR UPDATE`.
fn user_row_lock(db: &Db) -> &'static str
  {
  match db
    {
    Db::Sqlite(_) => "",
    Db::Mysql(_) => " FOR UPDATE",
    }
  }

/// One `user_appdata` row out of either engine's row type.
fn appdata_from<Row: ReadRow>(row: &Row) -> Result<AppData, StoreError>
  {
  Ok(AppData
    {
    key: row.string("key").map_err(map_db)?,
    version: row.i64("version").map_err(map_db)?,
    data: row.string("data").map_err(map_db)?,
    updated_at: row.i64("updated_at").map_err(map_db)?,
    })
  }
