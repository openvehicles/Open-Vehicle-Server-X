// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! CoreStore methods. SQL stays in this crate; both engines share the statements.

use crate::error::
  {
  map_db,
  StoreError,
  };
use crate::model::*;
use crate::open::
  {
  on_pool,
  sqlite_pragmas,
  Db,
  };
use crate::row::
  {
  Inserted,
  ReadRow,
  };

/// The last-admin check, the vehicle list, and the grants and access-log
/// rows of an account removal (SPEC §9.1). Written once per engine: the
/// statements are the same, and the connection type is not.
macro_rules! delete_user_rows
  {
  ($tx:expr, $id:expr) =>
    {
    async
      {
      let tx = &mut *$tx;
      let id = $id;
      sqlx::query("UPDATE users SET updated_at = updated_at WHERE is_admin <> 0 AND disabled = 0").execute(&mut *tx).await.map_err(map_db)?;
      let current = sqlx::query("SELECT username, is_admin, disabled FROM users WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(current) = current
      else
        {
        return Err(StoreError::NotFound);
        };
      let username = current.string("username").map_err(map_db)?;
      let enabled_admin = current.flag("is_admin").map_err(map_db)? && !current.flag("disabled").map_err(map_db)?;
      let admins: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM users WHERE is_admin <> 0 AND disabled = 0").fetch_one(&mut *tx).await.map_err(map_db)?;
      if enabled_admin && admins <= 1
        {
        return Err(StoreError::LastAdmin);
        }
      let vehicle_rows = sqlx::query("SELECT vehicle_id FROM vehicles WHERE owner_id = ? ORDER BY vehicle_key").bind(id).fetch_all(&mut *tx).await.map_err(map_db)?;
      let mut vehicles = Vec::new();
      for row in &vehicle_rows
        {
        vehicles.push(row.string("vehicle_id").map_err(map_db)?);
        }
      // Grants the user holds and grants on the user's vehicles die; the
      // access-log rows of the user's vehicles go with them, while the rows
      // where the user is the actor stay, kept by name. The vehicles
      // themselves are removed by the foreign-key cascade of the user
      // delete, so the vehicle-keyed deletes run first.
      sqlx::query("DELETE FROM vehicle_grants WHERE grantee_id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM vehicle_grants WHERE vehicle_key IN (SELECT vehicle_key FROM vehicles WHERE owner_id = ?)").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM vehicle_access_log WHERE vehicle_key IN (SELECT vehicle_key FROM vehicles WHERE owner_id = ?)").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("UPDATE vehicle_access_log SET actor_id = NULL WHERE actor_id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      Ok::<(String, Vec<String>), StoreError>((username, vehicles))
      }.await
    };
  }

/// Commit or roll back the SQLite transaction the account removal opened.
async fn finish_tx(conn: &mut sqlx::SqliteConnection, outcome: &Result<DeletedUser, StoreError>) -> Result<(), StoreError>
  {
  match outcome
    {
    Ok(_) =>
      {
      sqlx::query("COMMIT").execute(&mut *conn).await.map_err(map_db)?;
      }
    Err(_) =>
      {
      let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
      }
    }
  Ok(())
  }

/// The account removal on SQLite (SPEC §9.1), inside the caller's
/// transaction. `forum_posts` is the first step of "Delete as spammer"
/// (SPEC §26.7): the user's forum threads and posts are deleted instead of
/// anonymised.
async fn delete_user_sqlite(tx: &mut sqlx::SqliteConnection, id: i64, forum_posts: bool) -> Result<DeletedUser, StoreError>
  {
  let (username, vehicles) = delete_user_rows!(tx, id)?;
  let files = crate::discuss::DiscussStore::remove_user_discussion(tx, id, forum_posts).await?;
  sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
  Ok(DeletedUser { username, vehicles, files })
  }

/// The account removal on MariaDB and MySQL (SPEC §9.1).
async fn delete_user_mysql(tx: &mut sqlx::MySqlConnection, id: i64, forum_posts: bool) -> Result<DeletedUser, StoreError>
  {
  let (username, vehicles) = delete_user_rows!(tx, id)?;
  let files = crate::discuss::DiscussStore::remove_user_discussion_mysql(tx, id, forum_posts).await?;
  sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
  Ok(DeletedUser { username, vehicles, files })
  }


const USER_SELECT: &str = "SELECT id, username, email, pending_email, email_verified, email_proven, password_hash, must_change_password, disabled, is_admin, moderator, support, self_registered, registration_address, created_at, updated_at, last_login_at, session_floor FROM users";
/// The `users.list` filter, written once so the page and its count agree.
/// The alias is `u` so a join can share it; the bare `list_users` does not
/// use it.
const USER_WHERE: &str = r"(? IS NULL OR LOWER(u.username) LIKE ? ESCAPE '!' OR LOWER(COALESCE(u.email, '')) LIKE ? ESCAPE '!' OR EXISTS (SELECT 1 FROM vehicles v WHERE v.owner_id = u.id AND (LOWER(v.vehicle_id) LIKE ? ESCAPE '!' OR LOWER(COALESCE(v.name, '')) LIKE ? ESCAPE '!'))) AND (? = 0 OR u.is_admin <> 0) AND (? = 0 OR u.disabled <> 0) AND (? = 0 OR u.email IS NULL OR u.email = '')";
const VEHICLE_SELECT: &str = "SELECT id, vehicle_id, owner_id, name, password_nonce, password_ciphertext, is_public, disabled, created_at, updated_at, ptoken, last_update, phone, disconnected_at, appearance_model, appearance_paint, appearance_wheels FROM vehicles";
/// The `admin.vehicles.list` filter. `online` is the in-memory connection
/// state, passed in as the vehicle ids a module is connected to.
const VEHICLE_WHERE: &str = r"(? IS NULL OR v.owner_id = ?) AND (? IS NULL OR LOWER(v.vehicle_id) LIKE ? ESCAPE '!' OR LOWER(COALESCE(v.name, '')) LIKE ? ESCAPE '!' OR LOWER(v.phone) LIKE ? ESCAPE '!' OR LOWER(u.username) LIKE ? ESCAPE '!' OR LOWER(COALESCE(u.email, '')) LIKE ? ESCAPE '!') AND (? = 0 OR v.disabled <> 0) AND (? = 0 OR v.disabled = 0)";
const PUSH_SELECT: &str = "SELECT p.id, p.user_id, v.vehicle_id, p.app_id, p.push_type, p.key_type, p.token, p.active, p.created_at, p.updated_at, p.last_used_at, p.last_error, p.verified, p.sid, p.api_key_id, p.types, p.name, p.via, p.reminded_at FROM push_registrations p JOIN vehicles v ON v.id = p.vehicle_id";
const GRANT_SELECT: &str = "SELECT id, vehicle_key, grantee_id, perms, created_by, created_at, expires_at, revoked_at, revoked_by, ticket_id, note FROM vehicle_grants";
const SUMMARY_SELECT: &str = "SELECT id, vehicle_key, created_at, source, username, interface, output FROM vehicle_summaries";
const ACCESS_SELECT: &str = "SELECT id, vehicle_key, actor_id, actor_name, actor_kind, grant_id, kind, started_at, last_at, detail, command_id FROM vehicle_access_log";

/// The record rows one flush writes. SPEC §7.6: at most 500 rows per transaction.
pub const VEHICLE_RECORD_BATCH: usize = 500;

/// SPEC §7.6, decision E10: the vehicles one persist transaction takes
/// (`save_vehicles_records` chunks its input at this size).
pub const VEHICLE_FLUSH_BATCH: usize = 100;

/// A reuse of an already-rotated token must commit the family revoke.
/// Every other error rolls the transaction back. `appdata.rs` shares the
/// write transaction this decides for.
pub(crate) fn commits(err: &StoreError) -> bool
  {
  matches!(err, StoreError::Reused)
  }

/// SQLite takes the write lock before the first read (`BEGIN IMMEDIATE`).
/// MariaDB/MySQL starts a normal transaction; the body locks the rows it
/// counts before it decides. `Err(Reused)` commits. Every other error rolls back.
macro_rules! write_tx
  {
  ($self:expr, $tx:ident, $body:block) =>
    {
    match &$self.db
      {
      Db::Sqlite(pool) =>
        {
        let mut conn = pool.acquire().await.map_err(map_db)?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await.map_err(map_db)?;
        let outcome = async
          {
          let $tx = &mut *conn;
          $body
          }.await;
        match &outcome
          {
          Ok(_) =>
            {
            sqlx::query("COMMIT").execute(&mut *conn).await.map_err(map_db)?;
            }
          Err(err) if commits(err) =>
            {
            sqlx::query("COMMIT").execute(&mut *conn).await.map_err(map_db)?;
            }
          Err(_) =>
            {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            }
          }
        outcome
        }
      Db::Mysql(pool) =>
        {
        let mut begun = pool.begin().await.map_err(map_db)?;
        let outcome = async
          {
          let $tx = &mut *begun;
          $body
          }.await;
        match &outcome
          {
          Ok(_) => begun.commit().await.map_err(map_db)?,
          Err(err) if commits(err) => begun.commit().await.map_err(map_db)?,
          Err(_) =>
            {
            let _ = begun.rollback().await;
            }
          }
        outcome
        }
      }
    };
  }

// The app settings store of `appdata.rs` shares the write transaction.
pub(crate) use write_tx;

/// The row-lock suffix of a write transaction's first read of a
/// `vehicles` row. MariaDB starts a plain transaction, so the suffix
/// locks the vehicle's row: a record flush committing during the patch
/// waits, and the patch's later write cannot fail with `1020 Record has
/// changed since last read` — the owner move answered 503 under parallel
/// MariaDB load exactly that way (stage 7, item 14; stage 8 round x6).
/// SQLite holds the write lock from `BEGIN IMMEDIATE` and does not parse
/// `FOR UPDATE`, so its suffix is empty. Both transactions that touch the
/// row take the lock as their first statement, so they cannot deadlock
/// against each other.
fn vehicle_row_lock(db: &Db) -> &'static str
  {
  match db
    {
    Db::Sqlite(_) => "",
    Db::Mysql(_) => " FOR UPDATE",
    }
  }

#[derive(Clone)]
pub struct CoreStore
  {
  pub(crate) db: Db,
  }

impl CoreStore
  {
  /// Opens the core store with the engine-default pool size and runs the
  /// core migrations.
  pub async fn connect(engine: Engine, url: &str, password_file: &str) -> Result<(Self, StoreInfo), StoreError>
    {
    Self::connect_max(engine, url, password_file, 0).await
    }

  /// `max_connections` is the pool size; `0` means the engine default
  /// (SPEC §12, §14).
  pub async fn connect_max(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Self, StoreInfo), StoreError>
    {
    let (db, info) = crate::open::connect_max(engine, url, password_file, max_connections).await?;
    crate::open::migrate_core(&db).await?;
    Ok((Self
      {
      db,
      }, info))
    }

  /// SPEC §14, decision D32: the same, with the pool acquire timeout
  /// `[limits] db_acquire_seconds` (read once at startup, with the pools).
  pub async fn connect_max_acquire(engine: Engine, url: &str, password_file: &str, max_connections: u32, acquire_seconds: u64) -> Result<(Self, StoreInfo), StoreError>
    {
    let acquire = std::time::Duration::from_secs(acquire_seconds.max(1));
    let (db, info) = crate::open::connect_max_acquire(engine, url, password_file, max_connections, false, acquire).await?;
    crate::open::migrate_core(&db).await?;
    Ok((Self
      {
      db,
      }, info))
    }

  /// SPEC §18 `import-perl` dry run: open the store without running the
  /// migrations, because a dry run writes nothing. A pending-migration
  /// store reads as empty through [`Self::migrations_pending`].
  pub async fn connect_unmigrated(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Self, StoreInfo), StoreError>
    {
    let (db, info) = crate::open::connect_max(engine, url, password_file, max_connections).await?;
    Ok((Self
      {
      db,
      }, info))
    }

  /// Runs the core migrations now (the connect helpers do this by default).
  pub async fn migrate(&self) -> Result<(), StoreError>
    {
    crate::open::migrate_core(&self.db).await
    }

  /// Whether the core migrations still have something to apply. The dry
  /// run of `import-perl` reports "would migrate" from this without
  /// writing (SPEC §18).
  pub async fn migrations_pending(&self) -> Result<bool, StoreError>
    {
    crate::open::core_migrations_pending(&self.db).await
    }

  /// Whether the store holds sealed rows: a vehicle password or a TOTP
  /// secret. SPEC §9.2 (SC-4): a missing `data.key` with sealed rows
  /// refuses the start, because a fresh key can never open them again.
  pub async fn has_sealed_secrets(&self) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let sealed: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM vehicles WHERE length(password_ciphertext) > 0) + (SELECT COUNT(*) FROM user_totp)").fetch_one(pool).await.map_err(map_db)?;
      Ok(sealed > 0)
      })
    }

  /// Closes the connection pool.
  pub async fn close(&self)
    {
    match &self.db
      {
      Db::Sqlite(pool) => pool.close().await,
      Db::Mysql(pool) => pool.close().await,
      }
    }

  /// A [`DiscussStore`] over this store's pool, so the discussion pages and
  /// the core read one database (SPEC §26.2). The handle is cloned; closing
  /// one does not close the other until both are dropped.
  pub fn discuss(&self) -> crate::DiscussStore
    {
    crate::DiscussStore::from_db(self.db.clone())
    }

  /// The live SQLite pragmas for the web console's store page; `None` on
  /// MariaDB/MySQL.
  pub async fn sqlite_pragmas(&self) -> Result<Option<SqlitePragmas>, StoreError>
    {
    sqlite_pragmas(&self.db).await
    }

  /// Stage 5 SEC0-6 tests: re-point one push registration at another vehicle.
  /// `upsert_push` always stores under the vehicle's current owner, so a test
  /// that needs a row belonging to someone else has no other way to make one.
  pub async fn repoint_push(&self, id: i64, vehicle_id: &str) -> Result<(), StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE push_registrations SET vehicle_id = (SELECT id FROM vehicles WHERE vehicle_key = ?) WHERE id = ?")
        .bind(&key)
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(())
      })
    }

  /// Stage 5 SEC0-6 tests: give one push registration to another user, so a
  /// test can hold a row of the new owner before an owner change.
  #[doc(hidden)]
  pub async fn set_push_user(&self, id: i64, user_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE push_registrations SET user_id = ? WHERE id = ?")
        .bind(user_id)
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(())
      })
    }

  /// The import of a Perl export writes `active = 0` (SPEC §18); a test
  /// that needs an inactive registration has no other way to make one.
  #[doc(hidden)]
  pub async fn set_push_active(&self, id: i64, active: bool) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE push_registrations SET active = ? WHERE id = ?")
        .bind(bit(active))
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(())
      })
    }

  /// Creates an account (SPEC §9.1): the username and email rules are
  /// checked here, and the email is stored lower-cased.
  pub async fn create_user(&self, user: &NewUser) -> Result<User, StoreError>
    {
    email_ok(&user.email)?;
    // SPEC §9.1: the Drupal 7 rule, checked when the account is created; a
    // name that was created is never checked again.
    if !username_ok(&user.username)
      {
      return Err(StoreError::Invalid("username must match the username rule of section 9.1".to_string()));
      }
    let key = username_key(&user.username);
    // The email is stored lower-cased; the unique index on the stored bytes
    // makes uniqueness case-insensitive (owner 2026-12-14).
    let email = user.email.as_deref().map(str::to_ascii_lowercase);
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO users (username, username_key, email, email_verified, email_proven, password_hash, must_change_password, disabled, is_admin, self_registered, registration_address, created_at, updated_at, last_login_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(&user.username)
        .bind(&key)
        .bind(&email)
        .bind(bit(user.email_verified))
        // SPEC §9.1/§9.2 (SB-6): what proves the address. An admin-set or
        // imported verified address is proven; a self-registered one
        // (`auth.register`, an OIDC first sign-in) is not — with
        // `email_verification = off` its `email_verified` is a claim, not
        // a proof.
        .bind(bit(user.email_verified && !user.self_registered))
        .bind(&user.password_hash)
        .bind(bit(user.must_change_password))
        .bind(bit(user.disabled))
        .bind(bit(user.is_admin))
        .bind(bit(user.self_registered))
        // SPEC §9.1: the source address of a self-registration. Every other
        // creator passes `None`, and the daily sweeper clears it after 90
        // days.
        .bind(&user.registration_address)
        .bind(user.created_at)
        .bind(user.created_at)
        .bind(None::<i64>)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.get_user(id).await
    }

  /// One account by its row id.
  pub async fn get_user(&self, id: i64) -> Result<User, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => user_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// One account by its username, matched without regard to case and
  /// without re-validating the name.
  pub async fn get_user_by_username(&self, username: &str) -> Result<User, StoreError>
    {
    // SPEC §9.1: a name that was created is never checked again; the lookup
    // keys the Unicode lower-cased name without validating.
    let key = username_key(username);
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{USER_SELECT} WHERE username_key = ?")).bind(&key).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => user_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// The email is stored lower-cased, so the lookup lower-cases its input
  /// (owner 2026-12-14: unique without regard to case).
  pub async fn get_user_by_email(&self, email: &str) -> Result<User, StoreError>
    {
    let email = email.to_ascii_lowercase();
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{USER_SELECT} WHERE email = ?")).bind(&email).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => user_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// The number of vehicles each user owns, for the `vehicle_count` member
  /// of `users.list` (owner, 2026-12-20). Users with none are absent. The
  /// count covers only the users named, so a page does not scan the whole
  /// `vehicles` table (review RC-14).
  pub async fn vehicle_counts(&self, owner_ids: &[i64]) -> Result<std::collections::HashMap<i64, i64>, StoreError>
    {
    if owner_ids.is_empty()
      {
      return Ok(std::collections::HashMap::new());
      }
    let marks = vec!["?"; owner_ids.len()].join(", ");
    let sql = format!("SELECT owner_id, CAST(COUNT(*) AS SIGNED) FROM vehicles WHERE owner_id IN ({marks}) GROUP BY owner_id");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query_as(&sql);
      for id in owner_ids
        {
        query = query.bind(id);
        }
      let rows: Vec<(i64, i64)> = query.fetch_all(pool).await.map_err(map_db)?;
      Ok(rows.into_iter().collect())
      })
    }

  /// Every account, ordered by username key (the unpaginated list; the
  /// admin page uses `search_users`).
  pub async fn list_users(&self) -> Result<Vec<User>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{USER_SELECT} ORDER BY username_key")).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| user_from(row).map_err(map_db)).collect()
      })
    }

  /// One page of `users.list` (SPEC §8.4, owner 2026-12-19): `q`, `filter`,
  /// `sort` and `order` run in the database, on both engines. `total` counts
  /// every matching row, independent of the page.
  pub async fn search_users(&self, query: &UserQuery) -> Result<UserPage, StoreError>
    {
    let like = query.q.as_deref().map(like_of);
    let (order, dir) = user_order(query.sort, query.order);
    let page_sql = format!(
      "SELECT u.id, u.username, u.email, u.pending_email, u.email_verified, u.email_proven, u.password_hash, u.must_change_password, u.disabled, u.is_admin, u.moderator, u.support, u.self_registered, u.registration_address, u.created_at, u.updated_at, u.last_login_at, u.session_floor FROM users u WHERE {USER_WHERE} ORDER BY {order} {dir}, u.username_key ASC LIMIT ? OFFSET ?",
    );
    let count_sql = format!("SELECT CAST(COUNT(*) AS SIGNED) FROM users u WHERE {USER_WHERE}");
    on_pool!(&self.db, pool,
      {
      let total: i64 = user_count(pool, &count_sql, query, like.as_deref()).await?;
      let rows = user_rows(pool, &page_sql, query, like.as_deref()).await?;
      let items = rows.iter().map(|row| user_from(row).map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
      Ok(UserPage { items, total })
      })
    }

  /// Patches an account's editable fields and returns the stored row. The
  /// last-enabled-admin rule is re-checked inside the transaction.
  pub async fn update_user(&self, id: i64, patch: &UserUpdate) -> Result<User, StoreError>
    {
    email_ok(&patch.email)?;
    // Stored lower-cased, like `create_user` (owner 2026-12-14).
    let email = patch.email.as_deref().map(str::to_ascii_lowercase);
    write_tx!(self, tx,
      {
      sqlx::query("UPDATE users SET updated_at = updated_at WHERE is_admin <> 0 AND disabled = 0").execute(&mut *tx).await.map_err(map_db)?;
      let current = sqlx::query("SELECT is_admin, disabled FROM users WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(current) = current
      else
        {
        return Err(StoreError::NotFound);
        };
      let was = current.flag("is_admin").map_err(map_db)? && !current.flag("disabled").map_err(map_db)?;
      let stays = patch.is_admin && !patch.disabled;
      let admins: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM users WHERE is_admin <> 0 AND disabled = 0").fetch_one(&mut *tx).await.map_err(map_db)?;
      if was && !stays && admins <= 1
        {
        return Err(StoreError::LastAdmin);
        }
      sqlx::query("UPDATE users SET email = ?, email_verified = ?, email_proven = COALESCE(?, email_proven), password_hash = ?, must_change_password = ?, disabled = ?, is_admin = ?, updated_at = ?, last_login_at = ? WHERE id = ?")
        .bind(&email)
        .bind(bit(patch.email_verified))
        .bind(patch.email_proven.map(bit))
        .bind(&patch.password_hash)
        .bind(bit(patch.must_change_password))
        .bind(bit(patch.disabled))
        .bind(bit(patch.is_admin))
        .bind(patch.updated_at)
        .bind(patch.last_login_at)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      let user = user_from(&row).map_err(map_db)?;
      Ok(user)
      })
    }

  /// Stage 5 / SPEC §9.1 "Account flags": set `moderator` and `support` on
  /// one account. Only an admin changes them (`users.create`, `user.update`),
  /// which the caller enforces; the store writes both flags as given and
  /// touches no other column, so a plain `update_user` never moves them.
  pub async fn set_user_flags(&self, id: i64, moderator: bool, support: bool, updated_at: i64) -> Result<User, StoreError>
    {
    write_tx!(self, tx,
      {
      let written = sqlx::query("UPDATE users SET moderator = ?, support = ?, updated_at = ? WHERE id = ?")
        .bind(bit(moderator))
        .bind(bit(support))
        .bind(updated_at)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      if written.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      user_from(&row).map_err(map_db)
      })
    }

  /// Review 2, R2-6 / SPEC §9.1 "Replacing a `$S$` hash": the replacement
  /// is a compare-and-set on the password-hash column only. The write lands
  /// only while the stored hash still equals `expected_old` — the `$S$`
  /// value the check verified — so a concurrent disable, demotion or
  /// password change is never overwritten. `Ok(None)` says the row did not
  /// match and nothing was written. The whole row comes back either way, so
  /// the caller refreshes its cache from the store, never from a stale
  /// in-memory copy. The same statement serves both engines.
  pub async fn replace_password_hash(&self, id: i64, expected_old: &str, password_hash: &str, now: i64) -> Result<Option<User>, StoreError>
    {
    write_tx!(self, tx,
      {
      let written = sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ? AND password_hash = ?")
        .bind(password_hash)
        .bind(now)
        .bind(id)
        .bind(expected_old)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      if written.rows_affected() == 0
        {
        return Ok(None);
        }
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      let user = user_from(&row).map_err(map_db)?;
      Ok(Some(user))
      })
    }

  /// Round s3h / SPEC §9.1 "Email change": park a requested address until
  /// its confirmation link is used by `auth.verifyEmail`. The live `email`
  /// stays in place and verified until then. Stored lower-cased, like every
  /// other address; an invalid address answers `Invalid`.
  pub async fn set_pending_email(&self, id: i64, email: &str, now: i64) -> Result<User, StoreError>
    {
    let value = Some(email.to_string());
    email_ok(&value)?;
    let email = email.to_ascii_lowercase();
    write_tx!(self, tx,
      {
      sqlx::query("UPDATE users SET pending_email = ?, updated_at = ? WHERE id = ?").bind(&email).bind(now).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      user_from(&row).map_err(map_db)
      })
    }

  /// Round s3h / SPEC §9.1 "Email change": apply a confirmed change — the
  /// pending address becomes the account's email, verified, and the pending
  /// value clears. `Ok(None)` when nothing was pending (a valid token with
  /// no change left to apply). A pending address another account has taken
  /// in the meantime answers `Conflict`, like any unique clash.
  pub async fn apply_pending_email(&self, id: i64, now: i64) -> Result<Option<User>, StoreError>
    {
    write_tx!(self, tx,
      {
      let row = sqlx::query("SELECT pending_email FROM users WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
        else
        {
        return Err(StoreError::NotFound);
        };
      let pending = row.opt_string("pending_email").map_err(map_db)?;
      let Some(pending) = pending
        else
        {
        return Ok(None);
        };
      sqlx::query("UPDATE users SET email = ?, email_verified = 1, email_proven = 1, pending_email = NULL, updated_at = ? WHERE id = ?")
        .bind(&pending)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      Ok(Some(user_from(&row).map_err(map_db)?))
      })
    }


  /// Deleting a user cascades to vehicles, push registrations, sessions,
  /// refresh tokens, API keys, identities, passkeys, TOTP and email tokens.
  /// `command_audit` is kept until the 90-day sweep. The last enabled admin
  /// cannot be deleted (SPEC section 9.1).
  pub async fn delete_user(&self, id: i64) -> Result<DeletedUser, StoreError>
    {
    self.delete_user_as(id, false).await
    }

  /// "Delete as spammer" (SPEC §26.7): the user's forum threads and posts
  /// are deleted first, then the account through the normal removal. The
  /// caller checks who may do it.
  pub async fn delete_user_as_spammer(&self, id: i64) -> Result<DeletedUser, StoreError>
    {
    self.delete_user_as(id, true).await
    }

  /// The shared tail of `delete_user` and `delete_user_as_spammer`: the
  /// SQLite path or the MariaDB/MySQL one, chosen by the pool type.
  async fn delete_user_as(&self, id: i64, forum_posts: bool) -> Result<DeletedUser, StoreError>
    {
    // The discussion cascade takes the connection by its concrete type, so
    // the body is written once per engine (SPEC §9.1, both engines). The
    // statements are the same.
    match &self.db
      {
      Db::Sqlite(pool) =>
        {
        let mut conn = pool.acquire().await.map_err(map_db)?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await.map_err(map_db)?;
        let outcome = delete_user_sqlite(&mut conn, id, forum_posts).await;
        finish_tx(&mut conn, &outcome).await?;
        outcome
        }
      Db::Mysql(pool) =>
        {
        let mut begun = pool.begin().await.map_err(map_db)?;
        let outcome = delete_user_mysql(&mut begun, id, forum_posts).await;
        match &outcome
          {
          Ok(_) => begun.commit().await.map_err(map_db)?,
          Err(_) =>
            {
            let _ = begun.rollback().await;
            }
          }
        outcome
        }
      }
    }

  /// Adds a vehicle with its RC4 password pair; the id is validated and
  /// stored lower-cased as the key (SPEC §7.5, §9.1).
  pub async fn create_vehicle(&self, vehicle: &NewVehicle) -> Result<Vehicle, StoreError>
    {
    let key = canonical("vehicle", &vehicle.vehicle_id)?;
    name_ok(&vehicle.name)?;
    let nonce = nonce_bytes(&vehicle.password_nonce)?;
    let secret = ciphertext(&vehicle.password_ciphertext)?;
    phone_ok(&vehicle.phone).then_some(()).ok_or_else(|| StoreError::Invalid("phone".to_string()))?;
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO vehicles (vehicle_id, vehicle_key, owner_id, name, password_nonce, password_ciphertext, is_public, disabled, created_at, updated_at, ptoken, last_update, phone, disconnected_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '', NULL, ?, NULL)")
        .bind(&vehicle.vehicle_id)
        .bind(&key)
        .bind(vehicle.owner_id)
        .bind(&vehicle.name)
        .bind(nonce)
        .bind(secret)
        .bind(bit(vehicle.is_public))
        .bind(bit(vehicle.disabled))
        .bind(vehicle.created_at)
        .bind(vehicle.created_at)
        .bind(&vehicle.phone)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.vehicle_by_row(id).await
    }

  /// One vehicle by its id, matched without regard to case.
  pub async fn get_vehicle(&self, vehicle_id: &str) -> Result<Vehicle, StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{VEHICLE_SELECT} WHERE vehicle_key = ?")).bind(&key).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => vehicle_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// The current name of each vehicle, keyed by the canonical id (SPEC
  /// §26.13: a ticket list shows the name next to the id). A key with no
  /// vehicle is absent. One query for the whole page.
  pub async fn vehicle_names(&self, keys: &[String]) -> Result<std::collections::HashMap<String, Option<String>>, StoreError>
    {
    let mut out = std::collections::HashMap::new();
    if keys.is_empty()
      {
      return Ok(out);
      }
    let marks = vec!["?"; keys.len()].join(", ");
    let sql = format!("SELECT vehicle_key, name FROM vehicles WHERE vehicle_key IN ({marks})");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql);
      for key in keys
        {
        query = query.bind(key);
        }
      let rows = query.fetch_all(pool).await.map_err(map_db)?;
      for row in &rows
        {
        out.insert(row.string("vehicle_key").map_err(map_db)?, row.opt_string("name").map_err(map_db)?);
        }
      Ok(out)
      })
    }

  /// Every vehicle, ordered by vehicle key.
  pub async fn list_vehicles(&self) -> Result<Vec<Vehicle>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{VEHICLE_SELECT} ORDER BY vehicle_key")).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| vehicle_from(row).map_err(map_db)).collect()
      })
    }

  /// Every vehicle one account owns, ordered by vehicle key.
  pub async fn list_vehicles_by_owner(&self, owner_id: i64) -> Result<Vec<Vehicle>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{VEHICLE_SELECT} WHERE owner_id = ? ORDER BY vehicle_key")).bind(owner_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| vehicle_from(row).map_err(map_db)).collect()
      })
    }

  /// One page of `admin.vehicles.list` (SPEC §8.4, owner 2026-12-19). `q`,
  /// `username`, `status`, `sort` and `order` run in the database. `online`
  /// is the server's in-memory connection state, so the caller passes the
  /// vehicle ids a module is connected to; `online` keeps those, `offline`
  /// drops them. `total` counts every matching row.
  pub async fn search_vehicles(&self, query: &VehicleQuery) -> Result<VehiclePage, StoreError>
    {
    let like = query.q.as_deref().map(like_of);
    let (order, dir) = vehicle_order(query.sort, query.order);
    let (online_sql, online) = online_clause(&query.online, query.status);
    let page_sql = format!(
      "SELECT v.id, v.vehicle_id, v.owner_id, v.name, v.password_nonce, v.password_ciphertext, v.is_public, v.disabled, v.created_at, v.updated_at, v.ptoken, v.last_update, v.phone, v.disconnected_at, v.appearance_model, v.appearance_paint, v.appearance_wheels FROM vehicles v JOIN users u ON u.id = v.owner_id WHERE {VEHICLE_WHERE}{online_sql} ORDER BY {order} {dir}, v.vehicle_key ASC LIMIT ? OFFSET ?",
    );
    let count_sql = format!("SELECT CAST(COUNT(*) AS SIGNED) FROM vehicles v JOIN users u ON u.id = v.owner_id WHERE {VEHICLE_WHERE}{online_sql}");
    on_pool!(&self.db, pool,
      {
      let total: i64 = vehicle_count(pool, &count_sql, query, like.as_deref(), &online).await?;
      let rows = vehicle_rows(pool, &page_sql, query, like.as_deref(), &online).await?;
      let mut items = Vec::with_capacity(rows.len());
      for row in &rows
        {
        items.push(vehicle_from(row).map_err(map_db)?);
        }
      Ok(VehiclePage { items, total })
      })
    }

  /// Modern keys and legacy v1 tokens of one user, together. The API key
  /// limit counts both (SPEC §14, owner 2026-12-19).
  pub async fn count_api_keys(&self, user_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM api_keys WHERE user_id = ?").bind(user_id).fetch_one(pool).await.map_err(map_db)
      })
    }

  /// Patches a vehicle's editable fields (owner, name, password pair,
  /// public, disabled, phone, appearance) and returns the stored row. The write takes
  /// the vehicle's row lock first (see `vehicle_row_lock`).
  pub async fn update_vehicle(&self, vehicle_id: &str, patch: &VehicleUpdate) -> Result<Vehicle, StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    name_ok(&patch.name)?;
    let nonce = nonce_bytes(&patch.password_nonce)?;
    let secret = ciphertext(&patch.password_ciphertext)?;
    phone_ok(&patch.phone).then_some(()).ok_or_else(|| StoreError::Invalid("phone".to_string()))?;
    if let Some(member) = patch.appearance.invalid()
      {
      return Err(StoreError::Invalid(format!("appearance {member}")));
      }
    write_tx!(self, tx,
      {
      let previous: Option<i64> = sqlx::query_scalar(&format!("SELECT owner_id FROM vehicles WHERE vehicle_key = ?{}", vehicle_row_lock(&self.db))).bind(&key).fetch_optional(&mut *tx).await.map_err(map_db)?;
      if previous.is_none()
        {
        return Err(StoreError::NotFound);
        };
      // SPEC §25 decision 22: a change of owner keeps the car. The
      // `vehicle_records` rows, `ptoken`, `last_update` and
      // `disconnected_at` stay; only the owner and the patch members are
      // written, moved owner or not (SPEC §7.1, §7.6, §9.1).
      let result = sqlx::query("UPDATE vehicles SET owner_id = ?, name = ?, password_nonce = ?, password_ciphertext = ?, is_public = ?, disabled = ?, updated_at = ?, phone = ?, appearance_model = ?, appearance_paint = ?, appearance_wheels = ? WHERE vehicle_key = ?")
        .bind(patch.owner_id)
        .bind(&patch.name)
        .bind(nonce)
        .bind(secret)
        .bind(bit(patch.is_public))
        .bind(bit(patch.disabled))
        .bind(patch.updated_at)
        .bind(&patch.phone)
        .bind(&patch.appearance.model)
        .bind(&patch.appearance.paint)
        .bind(&patch.appearance.wheels)
        .bind(&key)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      // Stage 5 SEC0-6: an owner change deletes the push registrations that
      // are not the new owner's, in the same transaction. The old owner's
      // phones and mail targets are the old owner's, not the car's; the new
      // owner's registrations stay. A patch that does not move the owner
      // deletes nothing.
      if previous != Some(patch.owner_id)
        {
        sqlx::query("DELETE FROM push_registrations WHERE vehicle_id = (SELECT id FROM vehicles WHERE vehicle_key = ?) AND user_id != ?")
          .bind(&key)
          .bind(patch.owner_id)
          .execute(&mut *tx)
          .await
          .map_err(map_db)?;
        // SPEC §9.1 "Changing the owner" (SEC0-6): every active grant on the
        // vehicle is revoked in the same operation, because the new owner did
        // not give them. The access-log rows are the caller's.
        sqlx::query("UPDATE vehicle_grants SET revoked_at = ?, revoked_by = NULL WHERE vehicle_key = ? AND revoked_at IS NULL")
          .bind(patch.updated_at)
          .bind(&key)
          .execute(&mut *tx)
          .await
          .map_err(map_db)?;
        }
      let row = sqlx::query(&format!("{VEHICLE_SELECT} WHERE vehicle_key = ?")).bind(&key).fetch_one(&mut *tx).await.map_err(map_db)?;
      vehicle_from(&row).map_err(map_db)
      })
    }

  /// Deleting a vehicle takes its grants and its access-log rows with it, in
  /// the same transaction (SPEC §9.1, §8.4 "Access log" retention: rows of a
  /// deleted vehicle are deleted with it).
  pub async fn delete_vehicle(&self, vehicle_id: &str) -> Result<(), StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    write_tx!(self, tx,
      {
      sqlx::query("DELETE FROM vehicle_grants WHERE vehicle_key = ?").bind(&key).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM vehicle_access_log WHERE vehicle_key = ?").bind(&key).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM vehicle_summaries WHERE vehicle_key = ?").bind(&key).execute(&mut *tx).await.map_err(map_db)?;
      let result = sqlx::query("DELETE FROM vehicles WHERE vehicle_key = ?").bind(&key).execute(&mut *tx).await.map_err(map_db)?;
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

  /// SPEC §8.4 "One per person": create a grant and revoke the earlier
  /// active grant of the same vehicle and grantee in the same transaction,
  /// with `revoked_by` naming this grant's creator. The caller supplies the
  /// UUID v7 `id`, the validated `perms` (`read` or `read,command`) and the
  /// duration limits; the store bounds the note and validates the shapes.
  pub async fn create_grant(&self, grant: &NewGrant) -> Result<Grant, StoreError>
    {
    let key = canonical("vehicle", &grant.vehicle_key)?;
    bounded("grant id", &grant.id, 36, false)?;
    grant_perms_ok(&grant.perms)?;
    if let Some(note) = &grant.note
      {
      bounded("grant note", note, 200, true)?;
      }
    if grant.expires_at <= grant.created_at
      {
      return Err(StoreError::Invalid("grant expiry".to_string()));
      }
    write_tx!(self, tx,
      {
      sqlx::query("UPDATE vehicle_grants SET revoked_at = ?, revoked_by = ? WHERE vehicle_key = ? AND grantee_id = ? AND revoked_at IS NULL")
        .bind(grant.created_at)
        .bind(grant.created_by)
        .bind(&key)
        .bind(grant.grantee_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      sqlx::query("INSERT INTO vehicle_grants (id, vehicle_key, grantee_id, perms, created_by, created_at, expires_at, revoked_at, revoked_by, ticket_id, note) VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?)")
        .bind(&grant.id)
        .bind(&key)
        .bind(grant.grantee_id)
        .bind(&grant.perms)
        .bind(grant.created_by)
        .bind(grant.created_at)
        .bind(grant.expires_at)
        .bind(grant.ticket_id)
        .bind(&grant.note)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let row = sqlx::query(&format!("{GRANT_SELECT} WHERE id = ?")).bind(&grant.id).fetch_one(&mut *tx).await.map_err(map_db)?;
      grant_from(&row).map_err(map_db)
      })
    }

  /// End a grant now. `by` is the revoking user (the owner, the admin or the
  /// grantee giving it up); the expiry sweeper passes `None`. Revoking an
  /// already-ended grant answers the stored row and changes nothing.
  pub async fn revoke_grant(&self, id: &str, by: Option<i64>, at: i64) -> Result<Grant, StoreError>
    {
    bounded("grant id", id, 36, false)?;
    write_tx!(self, tx,
      {
      let row = sqlx::query(&format!("{GRANT_SELECT} WHERE id = ?")).bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let grant = grant_from(&row).map_err(map_db)?;
      if grant.revoked_at.is_some()
        {
        return Ok(grant);
        }
      sqlx::query("UPDATE vehicle_grants SET revoked_at = ?, revoked_by = ? WHERE id = ? AND revoked_at IS NULL")
        .bind(at)
        .bind(by)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let row = sqlx::query(&format!("{GRANT_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      grant_from(&row).map_err(map_db)
      })
    }

  /// The active grants of one vehicle: not yet revoked, whether by a person
  /// or by the expiry sweeper. A grant past `expires_at` that the sweeper
  /// has not reached still reads as active.
  pub async fn active_grants_for_vehicle(&self, vehicle_key: &str) -> Result<Vec<Grant>, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{GRANT_SELECT} WHERE vehicle_key = ? AND revoked_at IS NULL ORDER BY created_at, id")).bind(&key).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| grant_from(row).map_err(map_db)).collect()
      })
    }

  /// The active grants one user holds as grantee.
  pub async fn active_grants_for_grantee(&self, grantee_id: i64) -> Result<Vec<Grant>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{GRANT_SELECT} WHERE grantee_id = ? AND revoked_at IS NULL ORDER BY created_at, id")).bind(grantee_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| grant_from(row).map_err(map_db)).collect()
      })
    }

  /// Every active grant of one vehicle plus the grants that ended since
  /// `since_ms` — the list `vehicle.grants.list` shows (SPEC §8.4: active
  /// grants, and those ended in the last 7 days).
  pub async fn grants_for_vehicle_since(&self, vehicle_key: &str, since_ms: i64) -> Result<Vec<Grant>, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{GRANT_SELECT} WHERE vehicle_key = ? AND (revoked_at IS NULL OR revoked_at >= ?) ORDER BY created_at, id")).bind(&key).bind(since_ms).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| grant_from(row).map_err(map_db)).collect()
      })
    }

  /// Every grant made from one support ticket, active or ended (SPEC §26.5:
  /// the grants of a ticket follow its assignee, and the ticket page reads
  /// the access log of those grants).
  pub async fn grants_for_ticket(&self, ticket_id: i64) -> Result<Vec<Grant>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{GRANT_SELECT} WHERE ticket_id = ? ORDER BY created_at, id")).bind(ticket_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| grant_from(row).map_err(map_db)).collect()
      })
    }

  /// Every active grant, for the registry cache load at start (SPEC §8.4
  /// "Registry": active grants are held in the registry and checked there).
  pub async fn active_grants(&self) -> Result<Vec<Grant>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{GRANT_SELECT} WHERE revoked_at IS NULL ORDER BY vehicle_key, created_at, id")).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| grant_from(row).map_err(map_db)).collect()
      })
    }

  /// The expiry sweeper: end every grant past `expires_at` that no one has
  /// revoked, setting `revoked_at = expires_at` and `revoked_by` NULL, and
  /// return the rows so the caller can write the `grant.expired` access-log
  /// rows (SPEC §8.4).
  pub async fn expire_grants(&self, now: i64) -> Result<Vec<Grant>, StoreError>
    {
    write_tx!(self, tx,
      {
      let due = sqlx::query(&format!("{GRANT_SELECT} WHERE revoked_at IS NULL AND expires_at <= ? ORDER BY expires_at, id")).bind(now).fetch_all(&mut *tx).await.map_err(map_db)?;
      let mut ended = Vec::new();
      for row in &due
        {
        let grant = grant_from(row).map_err(map_db)?;
        let written = sqlx::query("UPDATE vehicle_grants SET revoked_at = expires_at, revoked_by = NULL WHERE id = ? AND revoked_at IS NULL")
          .bind(&grant.id)
          .execute(&mut *tx)
          .await
          .map_err(map_db)?;
        if written.rows_affected() == 1
          {
          ended.push(Grant
            {
            revoked_at: Some(grant.expires_at),
            revoked_by: None,
            ..grant
            });
          }
        }
      Ok(ended)
      })
    }

  /// The number of active grants on one vehicle, for the
  /// `grants_per_vehicle` limit (SPEC §8.4, default 10).
  pub async fn count_active_grants(&self, vehicle_key: &str) -> Result<i64, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM vehicle_grants WHERE vehicle_key = ? AND revoked_at IS NULL").bind(&key).fetch_one(pool).await.map_err(map_db)?;
      Ok(count)
      })
    }

  /// D21 (SPEC §8.4, stage 8): the grant mails already sent to the grantee
  /// on the UTC day `day` (the day number, UTC milliseconds / 86 400 000).
  /// A row of another day, or no row, reads 0: only a mail that is sent
  /// counts.
  pub async fn grant_mail_count(&self, grantee_id: i64, day: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let sent: Option<i64> = sqlx::query_scalar("SELECT sent FROM grant_mail_days WHERE grantee_id = ? AND day = ?").bind(grantee_id).bind(day).fetch_optional(pool).await.map_err(map_db)?;
      Ok(sent.unwrap_or(0))
      })
    }

  /// D21 (SPEC §8.4, stage 8): one grant mail was sent to the grantee. A new
  /// UTC day starts a new count, and the rows of past days go, so the table
  /// stays at one row per grantee.
  pub async fn note_grant_mail(&self, grantee_id: i64, day: i64) -> Result<(), StoreError>
    {
    let upsert = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO grant_mail_days (grantee_id, day, sent) VALUES (?, ?, 1) ON CONFLICT (grantee_id, day) DO UPDATE SET sent = sent + 1",
      Db::Mysql(_) => "INSERT INTO grant_mail_days (grantee_id, day, sent) VALUES (?, ?, 1) ON DUPLICATE KEY UPDATE sent = sent + 1",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(upsert).bind(grantee_id).bind(day).execute(pool).await.map_err(map_db)?;
      sqlx::query("DELETE FROM grant_mail_days WHERE day < ?").bind(day).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Store one module summary and keep the newest `keep` of the vehicle,
  /// deleting the oldest beyond that in the same transaction (SPEC §8.6).
  /// `keep` of 0 is treated as 1. An empty output is refused. The stored row
  /// is returned.
  pub async fn insert_summary(&self, summary: &NewModuleSummary, keep: i64) -> Result<ModuleSummary, StoreError>
    {
    let key = canonical("vehicle", &summary.vehicle_key)?;
    if !matches!(summary.source.as_str(), "mp" | "mqtt" | "upload")
      {
      return Err(StoreError::Invalid("summary source".to_string()));
      }
    if let Some(username) = &summary.username
      {
      bounded("summary username", username, 64, true)?;
      }
    if let Some(interface) = &summary.interface
      {
      bounded("summary interface", interface, 16, true)?;
      }
    if summary.output.is_empty() || summary.output.len() > 65_000
      {
      return Err(StoreError::Invalid("summary output".to_string()));
      }
    let keep = keep.max(1);
    write_tx!(self, tx,
      {
      let result = sqlx::query("INSERT INTO vehicle_summaries (vehicle_key, created_at, source, username, interface, output) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&key)
        .bind(summary.created_at)
        .bind(&summary.source)
        .bind(&summary.username)
        .bind(&summary.interface)
        .bind(&summary.output)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let id = result.inserted()?;
      // The rows past the newest `keep`, oldest id first. Deleting them in
      // the same transaction is what makes the limit hold. The offset is a
      // bound parameter: a literal offset left the statement waiting for a
      // bind it never got.
      let stale: Vec<i64> = sqlx::query_scalar("SELECT id FROM vehicle_summaries WHERE vehicle_key = ? ORDER BY id DESC LIMIT 1000000 OFFSET ?")
        .bind(&key)
        .bind(keep)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db)?;
      let stale = stale.into_iter();
      for stale_id in stale
        {
        sqlx::query("DELETE FROM vehicle_summaries WHERE id = ?").bind(stale_id).execute(&mut *tx).await.map_err(map_db)?;
        }
      let row = sqlx::query(&format!("{SUMMARY_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      summary_from(&row).map_err(map_db)
      })
    }

  /// The stored summaries of one vehicle, newest first (SPEC §8.6).
  pub async fn list_summaries(&self, vehicle_key: &str) -> Result<Vec<ModuleSummary>, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{SUMMARY_SELECT} WHERE vehicle_key = ? ORDER BY id DESC")).bind(&key).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| summary_from(row).map_err(map_db)).collect()
      })
    }

  /// One stored summary. `None` when the id is unknown or belongs to
  /// another vehicle.
  pub async fn get_summary(&self, vehicle_key: &str, id: i64) -> Result<Option<ModuleSummary>, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{SUMMARY_SELECT} WHERE id = ? AND vehicle_key = ?")).bind(id).bind(&key).fetch_optional(pool).await.map_err(map_db)?;
      row.as_ref().map(|row| summary_from(row).map_err(map_db)).transpose()
      })
    }

  /// Delete one stored summary. `NotFound` when the id is unknown or
  /// belongs to another vehicle.
  pub async fn delete_summary(&self, vehicle_key: &str, id: i64) -> Result<(), StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM vehicle_summaries WHERE id = ? AND vehicle_key = ?").bind(id).bind(&key).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Write one `vehicle_access_log` row (SPEC §8.4 "Access log"). The row's
  /// `id` is ignored; the generated row id is returned.
  pub async fn insert_access(&self, row: &AccessLogRow) -> Result<i64, StoreError>
    {
    let key = canonical("vehicle", &row.vehicle_key)?;
    bounded("actor name", &row.actor_name, 64, false)?;
    if !matches!(row.actor_kind.as_str(), "grant" | "admin")
      {
      return Err(StoreError::Invalid("actor kind".to_string()));
      }
    bounded("access kind", &row.kind, 16, false)?;
    bounded("access detail", &row.detail, 512, true)?;
    if let Some(grant_id) = &row.grant_id
      {
      bounded("grant id", grant_id, 36, false)?;
      }
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO vehicle_access_log (vehicle_key, actor_id, actor_name, actor_kind, grant_id, kind, started_at, last_at, detail, command_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(&key)
        .bind(row.actor_id)
        .bind(&row.actor_name)
        .bind(&row.actor_kind)
        .bind(&row.grant_id)
        .bind(&row.kind)
        .bind(row.started_at)
        .bind(row.last_at)
        .bind(&row.detail)
        .bind(&row.command_id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(result.inserted()?)
      })
    }

  /// SPEC §8.4 "One `view` row per access period": coalesce the row's
  /// `last_at` and `detail` in place, at most once a minute.
  pub async fn touch_access(&self, id: i64, last_at: i64, detail: &str) -> Result<(), StoreError>
    {
    bounded("access detail", detail, 512, true)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE vehicle_access_log SET last_at = ?, detail = ? WHERE id = ?").bind(last_at).bind(detail).bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// One vehicle's access log, newest `last_at` first, with `last_at >= from`
  /// and keyset paging: `cursor` is the `(last_at, id)` of the newest row
  /// already returned. `limit` of `0` means no limit.
  pub async fn list_access(&self, vehicle_key: &str, from: i64, cursor: Option<AccessCursor>, limit: i64) -> Result<Vec<AccessLogRow>, StoreError>
    {
    let key = canonical("vehicle", vehicle_key)?;
    let mut sql = format!("{ACCESS_SELECT} WHERE vehicle_key = ? AND last_at >= ?");
    if cursor.is_some()
      {
      sql.push_str(" AND (last_at < ? OR (last_at = ? AND id < ?))");
      }
    sql.push_str(" ORDER BY last_at DESC, id DESC");
    if limit > 0
      {
      sql.push_str(" LIMIT ?");
      }
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql).bind(&key).bind(from);
      if let Some(cursor) = cursor
        {
        query = query.bind(cursor.last_at).bind(cursor.last_at).bind(cursor.id);
        }
      if limit > 0
        {
        query = query.bind(limit);
        }
      let rows = query.fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| access_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §10 "Retention": `vehicle_access_log` keeps 90 days, like
  /// `command_audit`. The daily sweep calls this.
  pub async fn delete_access_before(&self, ms: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM vehicle_access_log WHERE last_at < ?").bind(ms).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// SPEC §7.6: upsert one flush's `vehicle_records` rows for a vehicle, in
  /// transactions of at most [`VEHICLE_RECORD_BATCH`] rows, and refresh the
  /// vehicle's `last_update`, `ptoken` and `disconnected_at` in the same
  /// transaction. A `None` `last_update` leaves the stored time (a vehicle
  /// with no record yet). `disconnected_at` is written as given: `None`
  /// says the module is connected again (SPEC §7.6, decision 19). The
  /// record text is bounded by the history `data` cap (SPEC §10).
  pub async fn save_vehicle_records(&self, vehicle_id: &str, records: &[NewVehicleRecord], last_update: Option<i64>, ptoken: &str, disconnected_at: Option<i64>) -> Result<(), StoreError>
    {
    if records.len() > VEHICLE_RECORD_BATCH
      {
      return Err(StoreError::Invalid("vehicle record batch".to_string()));
      }
    for record in records
      {
      if !record.code.is_ascii_alphanumeric()
        {
        return Err(StoreError::Invalid("vehicle record code".to_string()));
        }
      if record.msg.len() > 65_535
        {
        return Err(StoreError::Invalid("vehicle record msg".to_string()));
        }
      if record.ptoken.len() > 255
        {
        return Err(StoreError::Invalid("vehicle record ptoken".to_string()));
        }
      }
    let key = canonical("vehicle", vehicle_id)?;
    write_tx!(self, tx,
      {
      // The vehicle's row lock first (see `vehicle_row_lock`): the
      // statements below read the row through subqueries and then write
      // it, so a concurrent patch committing in between would fail this
      // transaction with `1020 Record has changed since last read`.
      // A vehicle deleted mid-session leaves nothing to write, as before.
      let lock = format!("SELECT id FROM vehicles WHERE vehicle_key = ?{}", vehicle_row_lock(&self.db));
      if sqlx::query(&lock).bind(&key).fetch_optional(&mut *tx).await.map_err(map_db)?.is_none()
        {
        return Ok(());
        }
      for record in records
        {
        let code = record.code.to_string();
        // The update-then-insert pair stands in for the upsert, which the
        // two engines spell differently (`ON CONFLICT` / `ON DUPLICATE
        // KEY`, as `upsert_push` does).
        let updated = sqlx::query("UPDATE vehicle_records SET msg = ?, msg_time = ?, paranoid = ?, ptoken = ? WHERE vehicle_id = (SELECT id FROM vehicles WHERE vehicle_key = ?) AND code = ?")
          .bind(&record.msg)
          .bind(record.msg_time)
          .bind(bit(record.paranoid))
          .bind(&record.ptoken)
          .bind(&key)
          .bind(&code)
          .execute(&mut *tx)
          .await
          .map_err(map_db)?;
        if updated.rows_affected() == 0
          {
          sqlx::query("INSERT INTO vehicle_records (vehicle_id, code, msg, msg_time, paranoid, ptoken) SELECT id, ?, ?, ?, ?, ? FROM vehicles WHERE vehicle_key = ?")
            .bind(&code)
            .bind(&record.msg)
            .bind(record.msg_time)
            .bind(bit(record.paranoid))
            .bind(&record.ptoken)
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(map_db)?;
          }
        }
      sqlx::query("UPDATE vehicles SET last_update = COALESCE(?, last_update), ptoken = ?, disconnected_at = ? WHERE vehicle_key = ?")
        .bind(last_update)
        .bind(ptoken)
        .bind(disconnected_at)
        .bind(&key)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §7.6, decision E10: up to [`VEHICLE_FLUSH_BATCH`] vehicles in one
  /// transaction. Each vehicle carries what [`Self::save_vehicle_records`]
  /// writes for it: the upserted `vehicle_records` rows and the vehicle's
  /// `last_update`, `ptoken` and `disconnected_at` refresh. After a restart
  /// the persist writer hands about 100 vehicles at once, so a mass
  /// reconnect costs one transaction per 100 vehicles instead of one per
  /// vehicle. Every vehicle of a chunk is row-locked up front, in one
  /// statement ordered by `vehicle_key`, before the transaction's read
  /// snapshot opens (see the comment in the flush loop). Returns the
  /// number of transactions it began.
  pub async fn save_vehicles_records(&self, vehicles: &[VehicleFlush]) -> Result<usize, StoreError>
    {
    for vehicle in vehicles
      {
      if vehicle.records.len() > VEHICLE_RECORD_BATCH
        {
        return Err(StoreError::Invalid("vehicle record batch".to_string()));
        }
      for record in &vehicle.records
        {
        if !record.code.is_ascii_alphanumeric()
          {
          return Err(StoreError::Invalid("vehicle record code".to_string()));
          }
        if record.msg.len() > 65_535
          {
          return Err(StoreError::Invalid("vehicle record msg".to_string()));
          }
        if record.ptoken.len() > 255
          {
          return Err(StoreError::Invalid("vehicle record ptoken".to_string()));
          }
        }
      }
    let mut transactions = 0usize;
    for chunk in vehicles.chunks(VEHICLE_FLUSH_BATCH)
      {
      write_tx!(self, tx,
        {
        // Every vehicle of a chunk is locked up front, before the
        // transaction's read snapshot opens on the first vehicle's data
        // (the old per-vehicle statement only ever locked vehicle 1 before
        // the snapshot, letting an owner patch commit for a later-chunk
        // vehicle in between — the 1020 class x6 closed for the
        // single-vehicle path). The locks are taken one row at a time with
        // the same statement as `save_vehicle_records`, in SORTED
        // `vehicle_key` order: every transaction in the system acquires
        // vehicle rows in this one global order, so a concurrent owner
        // patch (one row) or a second chunk can wait but never cycle —
        // the multi-row `IN (...) FOR UPDATE` variant this replaces
        // deadlocked deterministically against the single-row patch on
        // MariaDB 13.1 (test update_vehicle_survives_a_concurrent_chunk_flush,
        // round 1, InnoDB 1213; the ordered index scan did not keep the
        // lock order). A vehicle deleted mid-flush is simply not locked
        // and its payload is skipped, as before.
        let mut keys: Vec<String> = chunk.iter().map(|vehicle| canonical("vehicle", &vehicle.vehicle_id)).collect::<Result<Vec<_>, _>>()?;
        keys.sort();
        keys.dedup();
        let mut locked: std::collections::HashSet<String> = std::collections::HashSet::new();
        for key in &keys
          {
          let lock = format!("SELECT id FROM vehicles WHERE vehicle_key = ?{}", vehicle_row_lock(&self.db));
          if sqlx::query(&lock).bind(key).fetch_optional(&mut *tx).await.map_err(map_db)?.is_some()
            {
            locked.insert(key.clone());
            }
          }
        for vehicle in chunk
          {
          let key = canonical("vehicle", &vehicle.vehicle_id)?;
          if !locked.contains(&key)
            {
            continue;
            }
          for record in &vehicle.records
            {
            let code = record.code.to_string();
            // The update-then-insert pair stands in for the upsert, which
            // the two engines spell differently (`ON CONFLICT` /
            // `ON DUPLICATE KEY`, as `upsert_push` does).
            let updated = sqlx::query("UPDATE vehicle_records SET msg = ?, msg_time = ?, paranoid = ?, ptoken = ? WHERE vehicle_id = (SELECT id FROM vehicles WHERE vehicle_key = ?) AND code = ?")
              .bind(&record.msg)
              .bind(record.msg_time)
              .bind(bit(record.paranoid))
              .bind(&record.ptoken)
              .bind(&key)
              .bind(&code)
              .execute(&mut *tx)
              .await
              .map_err(map_db)?;
            if updated.rows_affected() == 0
              {
              sqlx::query("INSERT INTO vehicle_records (vehicle_id, code, msg, msg_time, paranoid, ptoken) SELECT id, ?, ?, ?, ?, ? FROM vehicles WHERE vehicle_key = ?")
                .bind(&code)
                .bind(&record.msg)
                .bind(record.msg_time)
                .bind(bit(record.paranoid))
                .bind(&record.ptoken)
                .bind(&key)
                .execute(&mut *tx)
                .await
                .map_err(map_db)?;
              }
            }
          sqlx::query("UPDATE vehicles SET last_update = COALESCE(?, last_update), ptoken = ?, disconnected_at = ? WHERE vehicle_key = ?")
            .bind(vehicle.last_update)
            .bind(&vehicle.ptoken)
            .bind(vehicle.disconnected_at)
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(map_db)?;
          }
        Ok(())
        })?;
      transactions += 1;
      }
    Ok(transactions)
    }

  /// SPEC §7.6: one record row of one vehicle goes — the code's metrics
  /// were deleted, so a restart must not resurrect the record.
  pub async fn delete_vehicle_record(&self, vehicle_id: &str, code: char) -> Result<(), StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(&self.db, pool,
      {
      sqlx::query("DELETE FROM vehicle_records WHERE vehicle_id = (SELECT id FROM vehicles WHERE vehicle_key = ?) AND code = ?")
        .bind(&key)
        .bind(code.to_string())
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §7.6: every persisted record, joined with its vehicle. Called at
  /// start, before any listener opens.
  pub async fn load_vehicle_records(&self) -> Result<Vec<VehicleRecordRow>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT v.vehicle_id AS record_vehicle, v.vehicle_key AS record_key, v.ptoken AS vehicle_ptoken, v.last_update AS vehicle_last_update, v.disconnected_at AS vehicle_disconnected_at, r.code AS record_code, r.msg, r.msg_time, r.paranoid, r.ptoken AS record_ptoken FROM vehicle_records r JOIN vehicles v ON v.id = r.vehicle_id ORDER BY v.vehicle_key, r.code")
        .fetch_all(pool)
        .await
        .map_err(map_db)?;
      rows.iter().map(vehicle_record_from).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)
      })
    }

  /// Inserts one cookie-session row.
  pub async fn create_session(&self, session: &NewSession) -> Result<Session, StoreError>
    {
    let hash = hash_bytes(&session.token_hash)?;
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO sessions (user_id, token_hash, created_at, expires_at, last_used_at, auth_time, client_address, user_agent) VALUES (?, ?, ?, ?, ?, ?, ?, ?)").bind(session.user_id).bind(hash).bind(session.created_at).bind(session.expires_at).bind(session.created_at).bind(session.auth_time).bind(&session.client_address).bind(&session.user_agent).execute(pool).await.map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.session_by_row(id).await
    }

  /// One cookie session by its token hash.
  pub async fn get_session(&self, token_hash: &[u8]) -> Result<Session, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, created_at, expires_at, last_used_at, auth_time, client_address, user_agent FROM sessions WHERE token_hash = ?").bind(hash).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => session_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// Slides a session's `last_used_at` and expiry forward and returns the
  /// stored row.
  pub async fn touch_session(&self, token_hash: &[u8], last_used_at: i64, expires_at: i64) -> Result<Session, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE sessions SET last_used_at = ?, expires_at = ? WHERE token_hash = ?").bind(last_used_at).bind(expires_at).bind(hash).execute(pool).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let row = sqlx::query("SELECT id, user_id, created_at, expires_at, last_used_at, auth_time, client_address, user_agent FROM sessions WHERE token_hash = ?").bind(hash).fetch_one(pool).await.map_err(map_db)?;
      session_from(&row).map_err(map_db)
      })
    }

  /// SPEC §9.2: `auth.reauth` on a cookie session sets `auth_time` to now.
  /// Unix seconds; the sliding expiry never touches it.
  pub async fn set_session_auth_time(&self, token_hash: &[u8], auth_time: i64) -> Result<(), StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE sessions SET auth_time = ? WHERE token_hash = ?").bind(auth_time).bind(hash).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Removes one cookie-session row; `NotFound` when it is already gone.
  pub async fn delete_session(&self, token_hash: &[u8]) -> Result<(), StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM sessions WHERE token_hash = ?").bind(hash).execute(pool).await.map_err(map_db)?;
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

  /// Removes every cookie session of one account (sign-out everywhere);
  /// returns how many went.
  pub async fn delete_user_sessions(&self, user_id: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// SPEC §9.2: the caller's sign-in sessions for `me.sessions.list` — one
  /// row per cookie session, one row per refresh-token family (the live,
  /// unrevoked newest token of the family; a family's `created_at` is its
  /// first row, the sign-in). The `id` is opaque and `close_key` is the
  /// credential the WebSocket board closes the session's sockets by.
  pub async fn list_sessions_for_user(&self, user_id: i64) -> Result<Vec<UserSession>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let cookies = sqlx::query("SELECT id, token_hash, created_at, last_used_at, client_address, user_agent FROM sessions WHERE user_id = ?").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      let mut rows: Vec<UserSession> = cookies.iter().map(|row|
        {
        let hash = hex_of(&row.bytes("token_hash")?);
        Ok(UserSession
          {
          // The row id is never the public id: SQLite reassigns the ids of
          // deleted rows, so a stale `c_5` from an old listing could name
          // the caller's current session (the owner's 2026-12-17 bug). The
          // id is the token's hash, which is unique for the row's life.
          id: format!("c_{hash}"),
          close_key: format!("session:{hash}"),
          token: false,
          created_at: row.i64("created_at")?,
          last_used_at: row.i64("last_used_at")?,
          client_address: row.opt_string("client_address")?.unwrap_or_default(),
          user_agent: row.opt_string("user_agent")?.unwrap_or_default(),
          })
        }).collect::<Result<Vec<UserSession>, sqlx::Error>>().map_err(map_db)?;
      let family_rows = sqlx::query("SELECT r.family_id, r.client_address, r.user_agent, COALESCE(r.last_used_at, r.created_at) AS last_used_at, (SELECT MIN(f.created_at) FROM refresh_tokens f WHERE f.family_id = r.family_id) AS created_at FROM refresh_tokens r WHERE r.user_id = ? AND r.revoked = 0 AND r.rotated_at IS NULL").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      let mut families: Vec<UserSession> = family_rows.iter().map(|row|
        {
        Ok(UserSession
          {
          id: format!("t_{}", row.string("family_id")?),
          close_key: format!("family:{}", row.string("family_id")?),
          token: true,
          created_at: row.i64("created_at")?,
          last_used_at: row.i64("last_used_at")?,
          client_address: row.opt_string("client_address")?.unwrap_or_default(),
          user_agent: row.opt_string("user_agent")?.unwrap_or_default(),
          })
        }).collect::<Result<Vec<UserSession>, sqlx::Error>>().map_err(map_db)?;
      rows.append(&mut families);
      Ok(rows)
      })
    }

  /// SPEC §9.2: `me.sessions.delete` on a cookie session. The `user_id` in
  /// the predicate keeps another user's id a `NotFound`. The id is the
  /// token's hash hex (the public id of the listing), never the SQLite row
  /// id, which a re-created row can reuse.
  pub async fn delete_session_hash(&self, user_id: i64, token_hash: &[u8]) -> Result<(), StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM sessions WHERE token_hash = ? AND user_id = ?").bind(hash).bind(user_id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §9.2: `me.sessions.delete` on a token session deletes the whole
  /// family. The `user_id` in the predicate keeps another user's id a
  /// `NotFound`.
  pub async fn delete_refresh_family(&self, user_id: i64, family_id: &str) -> Result<(), StoreError>
    {
    bounded("family", family_id, 64, false)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM refresh_tokens WHERE family_id = ? AND user_id = ?").bind(family_id).bind(user_id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §9.2 (D16): persist the session floor. `verify_jwt` refuses an
  /// access token whose `iat` is before it, and the value survives a restart
  /// because the registry loads it from this column. Never lowers the floor.
  pub async fn set_session_floor(&self, id: i64, floor_ms: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE users SET session_floor = ? WHERE id = ? AND session_floor < ?").bind(floor_ms).bind(id).bind(floor_ms).execute(pool).await.map_err(map_db)?;
      let _ = result.rows_affected();
      Ok(())
      })
    }

  /// Starts a refresh-token family with its first token (SPEC §9.2).
  pub async fn create_refresh(&self, token: &NewRefresh) -> Result<(), StoreError>
    {
    let hash = hash_bytes(&token.token_hash)?;
    bounded("family", &token.family_id, 64, false)?;
    on_pool!(&self.db, pool,
      {
      // `last_used_at` starts at creation: the family's first rotation.
      sqlx::query("INSERT INTO refresh_tokens (user_id, family_id, token_hash, created_at, expires_at, rotated_at, revoked, auth_time, client_address, user_agent, last_used_at) VALUES (?, ?, ?, ?, ?, NULL, 0, ?, ?, ?, ?)").bind(token.user_id).bind(&token.family_id).bind(hash).bind(token.created_at).bind(token.expires_at).bind(token.auth_time).bind(&token.client_address).bind(&token.user_agent).bind(token.created_at).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Presents a refresh token. A rotated or revoked token revokes the whole
  /// family and returns [`StoreError::Reused`]. A current token is marked
  /// rotated and `next_hash` is inserted in the same family. The new row
  /// copies `auth_time`, `client_address` and `user_agent` from the row it
  /// replaces, so the family keeps them (SPEC §10); `last_used_at` is the
  /// rotation time.
  pub async fn rotate_refresh(&self, token_hash: &[u8], now: i64, next_hash: &[u8], next_expires_at: i64) -> Result<RotatedRefresh, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    let next = hash_bytes(next_hash)?;
    write_tx!(self, tx,
      {
      sqlx::query("UPDATE refresh_tokens SET rotated_at = rotated_at WHERE token_hash = ?").bind(hash).execute(&mut *tx).await.map_err(map_db)?;
      let row = sqlx::query("SELECT id, user_id, family_id, expires_at, rotated_at, revoked, auth_time, client_address, user_agent FROM refresh_tokens WHERE token_hash = ?").bind(hash).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let id = row.i64("id").map_err(map_db)?;
      let user_id = row.i64("user_id").map_err(map_db)?;
      let family_id = row.string("family_id").map_err(map_db)?;
      let expires_at = row.i64("expires_at").map_err(map_db)?;
      let rotated = row.opt_i64("rotated_at").map_err(map_db)?;
      let revoked = row.flag("revoked").map_err(map_db)?;
      let auth_time = row.opt_i64("auth_time").map_err(map_db)?;
      let client_address = row.opt_string("client_address").map_err(map_db)?.unwrap_or_default();
      let user_agent = row.opt_string("user_agent").map_err(map_db)?.unwrap_or_default();
      if revoked || rotated.is_some()
        {
        sqlx::query("UPDATE refresh_tokens SET revoked = 1 WHERE family_id = ?").bind(&family_id).execute(&mut *tx).await.map_err(map_db)?;
        return Err(StoreError::Reused);
        }
      if expires_at <= now
        {
        return Err(StoreError::Expired);
        }
      let marked = sqlx::query("UPDATE refresh_tokens SET rotated_at = ? WHERE id = ? AND rotated_at IS NULL AND revoked = 0").bind(now).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      if marked.rows_affected() == 0
        {
        sqlx::query("UPDATE refresh_tokens SET revoked = 1 WHERE family_id = ?").bind(&family_id).execute(&mut *tx).await.map_err(map_db)?;
        return Err(StoreError::Reused);
        }
      sqlx::query("INSERT INTO refresh_tokens (user_id, family_id, token_hash, created_at, expires_at, rotated_at, revoked, auth_time, client_address, user_agent, last_used_at) VALUES (?, ?, ?, ?, ?, NULL, 0, ?, ?, ?, ?)").bind(user_id).bind(&family_id).bind(next).bind(now).bind(next_expires_at).bind(auth_time).bind(&client_address).bind(&user_agent).bind(now).execute(&mut *tx).await.map_err(map_db)?;
      Ok(RotatedRefresh
        {
        user_id,
        family_id,
        auth_time,
        client_address,
        user_agent,
        last_used_at: now,
        })
      })
    }

  /// SPEC §9.2: `auth.reauth` on a token session sets `auth_time` to now on
  /// the family, so the next `auth.refresh` keeps it. Unix seconds.
  pub async fn set_refresh_family_auth_time(&self, family_id: &str, auth_time: i64) -> Result<(), StoreError>
    {
    bounded("family", family_id, 64, false)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE refresh_tokens SET auth_time = ? WHERE family_id = ?").bind(auth_time).bind(family_id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Marks every token of a refresh family revoked: the sign-out of a
  /// token session, or the registry's reaction to a reused token.
  pub async fn revoke_refresh_family(&self, family_id: &str) -> Result<(), StoreError>
    {
    bounded("family", family_id, 64, false)?;
    on_pool!(&self.db, pool,
      {
      let found: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM refresh_tokens WHERE family_id = ?").bind(family_id).fetch_one(pool).await.map_err(map_db)?;
      if found == 0
        {
        return Err(StoreError::NotFound);
        }
      sqlx::query("UPDATE refresh_tokens SET revoked = 1 WHERE family_id = ?").bind(family_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Stores one API key (modern or legacy v1); the caller has already
  /// hashed the secret.
  pub async fn create_api_key(&self, key: &NewApiKey) -> Result<ApiKey, StoreError>
    {
    bounded("api key id", &key.id, 64, false)?;
    bounded("api key name", &key.name, 64, false)?;
    let hash = hash_bytes(&key.secret_hash)?;
    let permissions = encode_permissions(&key.permissions)?;
    on_pool!(&self.db, pool,
      {
      sqlx::query("INSERT INTO api_keys (id, user_id, name, key_format, secret_hash, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)").bind(&key.id).bind(key.user_id).bind(&key.name).bind(key.format.as_str()).bind(hash).bind(&permissions).bind(key.expires_at).bind(key.created_at).bind(&key.legacy_permit).bind(&key.legacy_purpose).bind(&key.legacy_tail).execute(pool).await.map_err(map_db)?;
      let row = sqlx::query("SELECT id, user_id, name, key_format, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail FROM api_keys WHERE id = ?").bind(&key.id).fetch_one(pool).await.map_err(map_db)?;
      api_key_from(&row).map_err(map_db)
      })
    }

  /// One API key by its public id.
  pub async fn get_api_key(&self, id: &str) -> Result<ApiKey, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, name, key_format, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail FROM api_keys WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => api_key_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// One API key by its secret hash, the lookup the bearer authentication
  /// runs against a presented key.
  pub async fn get_api_key_by_hash(&self, secret_hash: &[u8]) -> Result<ApiKey, StoreError>
    {
    let hash = hash_bytes(secret_hash)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, name, key_format, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail FROM api_keys WHERE secret_hash = ?").bind(hash).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => api_key_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// Every API key of one account, modern and legacy v1 together.
  pub async fn list_api_keys(&self, user_id: i64) -> Result<Vec<ApiKey>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, user_id, name, key_format, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail FROM api_keys WHERE user_id = ? ORDER BY id").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| api_key_from(row).map_err(map_db)).collect()
      })
    }

  /// Patches an API key's name, permissions and expiry.
  pub async fn update_api_key(&self, id: &str, patch: &ApiKeyUpdate) -> Result<ApiKey, StoreError>
    {
    bounded("api key name", &patch.name, 64, false)?;
    let permissions = encode_permissions(&patch.permissions)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE api_keys SET name = ?, permissions = ?, expires_at = ? WHERE id = ?").bind(&patch.name).bind(&permissions).bind(patch.expires_at).bind(id).execute(pool).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let row = sqlx::query("SELECT id, user_id, name, key_format, permissions, expires_at, created_at, last_used_at, legacy_permit, legacy_purpose, legacy_tail FROM api_keys WHERE id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      api_key_from(&row).map_err(map_db)
      })
    }

  /// Stamps `last_used_at` on an API key after a successful authentication.
  pub async fn touch_api_key(&self, id: &str, last_used_at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE api_keys SET last_used_at = ? WHERE id = ?").bind(last_used_at).bind(id).execute(pool).await.map_err(map_db)?;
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

  /// Removes one API key; `NotFound` when it is already gone.
  /// SPEC §33.1: the phone registrations that carry this `api_key_id` go
  /// with it. The daily sweep deletes expired keys and their registrations
  /// in the same transaction.
  pub async fn delete_api_key(&self, id: &str) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("DELETE FROM push_registrations WHERE api_key_id = ?").bind(id).execute(pool).await.map_err(map_db)?;
      let result = sqlx::query("DELETE FROM api_keys WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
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

  /// Inserts or re-points one push registration, stored under the
  /// vehicle's current owner (SPEC §25).
  pub async fn upsert_push(&self, push: &NewPush) -> Result<PushRegistration, StoreError>
    {
    let vehicle_key = canonical("vehicle", &push.vehicle_id)?;
    bounded("app id", &push.app_id, 128, true)?;
    bounded("push type", &push.push_type, 16, false)?;
    bounded("key type", &push.key_type, 16, false)?;
    bounded("push token", &push.token, 512, false)?;
    if let Some(sid) = &push.sid
      {
      bounded("push sid", sid, 64, false)?;
      }
    if let Some(api_key_id) = &push.api_key_id
      {
      bounded("push api key", api_key_id, 64, false)?;
      }
    if let Some(types) = &push.types
      {
      bounded("push types", types, 32, false)?;
      }
    if let Some(name) = &push.name
      {
      bounded("push name", name, 64, true)?;
      }
    if let Some(via) = &push.via
      {
      bounded("push via", via, 16, false)?;
      }
    on_pool!(&self.db, pool,
      {
      let vehicle = sqlx::query("SELECT id, owner_id FROM vehicles WHERE vehicle_key = ?").bind(&vehicle_key).fetch_optional(pool).await.map_err(map_db)?;
      let Some(vehicle) = vehicle
      else
        {
        return Err(StoreError::NotFound);
        };
      let vehicle_row = vehicle.i64("id").map_err(map_db)?;
      let user_id = vehicle.i64("owner_id").map_err(map_db)?;
      // SPEC §33.1: a repeat call replaces the token, the name and the
      // types. MP `p` and MQTT write the HTTP fields as null.
      // SPEC §33.13: an upsert is a renewal, and clears the reminder.
      let updated = sqlx::query("UPDATE push_registrations SET push_type = ?, key_type = ?, token = ?, active = 1, updated_at = ?, verified = ?, sid = ?, api_key_id = ?, types = ?, name = ?, via = ?, reminded_at = NULL WHERE user_id = ? AND vehicle_id = ? AND app_id = ?").bind(&push.push_type).bind(&push.key_type).bind(&push.token).bind(push.at).bind(bit(push.verified)).bind(&push.sid).bind(&push.api_key_id).bind(&push.types).bind(&push.name).bind(&push.via).bind(user_id).bind(vehicle_row).bind(&push.app_id).execute(pool).await.map_err(map_db)?;
      if updated.rows_affected() == 0
        {
        let inserted = sqlx::query("INSERT INTO push_registrations (user_id, vehicle_id, app_id, push_type, key_type, token, active, created_at, updated_at, verified, sid, api_key_id, types, name, via, reminded_at) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, NULL)").bind(user_id).bind(vehicle_row).bind(&push.app_id).bind(&push.push_type).bind(&push.key_type).bind(&push.token).bind(push.at).bind(push.at).bind(bit(push.verified)).bind(&push.sid).bind(&push.api_key_id).bind(&push.types).bind(&push.name).bind(&push.via).execute(pool).await;
        if let Err(err) = inserted
          {
          let err = map_db(err);
          if err != StoreError::Conflict
            {
            return Err(err);
            }
          sqlx::query("UPDATE push_registrations SET push_type = ?, key_type = ?, token = ?, active = 1, updated_at = ?, verified = ?, sid = ?, api_key_id = ?, types = ?, name = ?, via = ?, reminded_at = NULL WHERE user_id = ? AND vehicle_id = ? AND app_id = ?").bind(&push.push_type).bind(&push.key_type).bind(&push.token).bind(push.at).bind(bit(push.verified)).bind(&push.sid).bind(&push.api_key_id).bind(&push.types).bind(&push.name).bind(&push.via).bind(user_id).bind(vehicle_row).bind(&push.app_id).execute(pool).await.map_err(map_db)?;
          }
        }
      // The end of the session can delete the row before it is read again.
      let row = sqlx::query(&format!("{PUSH_SELECT} WHERE p.user_id = ? AND p.vehicle_id = ? AND p.app_id = ?")).bind(user_id).bind(vehicle_row).bind(&push.app_id).fetch_optional(pool).await.map_err(map_db)?;
      let row = row.ok_or(StoreError::NotFound)?;
      push_from(&row).map_err(map_db)
      })
    }

  /// The push registrations of one vehicle.
  pub async fn list_push(&self, vehicle_id: &str) -> Result<Vec<PushRegistration>, StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{PUSH_SELECT} WHERE v.vehicle_key = ? ORDER BY p.id")).bind(&key).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| push_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §33.12: every active registration on an enabled vehicle with an
  /// enabled owner, in one query — the pool a broadcast reaches. Mail
  /// targets and other channels come along; the caller filters by type.
  pub async fn broadcast_registrations(&self) -> Result<Vec<PushRegistration>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{PUSH_SELECT} JOIN users u ON u.id = v.owner_id WHERE p.active = 1 AND v.disabled = 0 AND u.disabled = 0 ORDER BY p.id")).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| push_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §33.13: the unused-registration removal, with all of its
  /// conditions in the `DELETE` itself, so a registration renewed after
  /// the job read the store escapes it. Only the four app channels are
  /// touched (mail targets are never removed), and only the channels the
  /// caller names as configured. When reminders are on, a row goes only
  /// once its reminder is at least the gap old — or when it is inactive,
  /// which has no usable token and never gets a reminder; with reminders
  /// off the age alone decides. Returns the rows deleted.
  pub async fn remove_unused_pushes(&self, configured: &[&str], unused_before: i64, reminded_before: Option<i64>) -> Result<u64, StoreError>
    {
    if configured.is_empty()
      {
      return Ok(0);
      }
    let channels = configured.iter().map(|channel| format!("'{channel}'")).collect::<Vec<_>>().join(", ");
    let sql = match reminded_before
      {
      Some(_) => format!("DELETE FROM push_registrations WHERE LOWER(push_type) IN ({channels}) AND updated_at <= ? AND (active = 0 OR (reminded_at IS NOT NULL AND reminded_at <= ?))"),
      None => format!("DELETE FROM push_registrations WHERE LOWER(push_type) IN ({channels}) AND updated_at <= ?"),
      };
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql).bind(unused_before);
      if let Some(before) = reminded_before
        {
        query = query.bind(before);
        }
      Ok(query.execute(pool).await.map_err(map_db)?.rows_affected())
      })
    }

  /// SPEC §33.13: the reminder candidates — every active registration of
  /// the four app channels whose car and owner are not disabled, with the name of its car for the text. The
  /// job applies the decision to these; the store states no age here.
  pub async fn unused_reminder_candidates(&self) -> Result<Vec<UnusedRegistration>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT p.id, p.user_id, v.vehicle_id, v.name AS vehicle_name, p.app_id, p.push_type, p.key_type, p.token, p.active, p.created_at, p.updated_at, p.last_used_at, p.last_error, p.verified, p.sid, p.api_key_id, p.types, p.name, p.via, p.reminded_at FROM push_registrations p JOIN vehicles v ON v.id = p.vehicle_id JOIN users u ON u.id = v.owner_id WHERE p.active = 1 AND v.disabled = 0 AND u.disabled = 0 AND LOWER(p.push_type) IN ('apns', 'fcm', 'gcm', 'expo') ORDER BY p.id").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| unused_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §33.13: set `reminded_at` on the rows a reminder named, only
  /// where `updated_at` has not changed since the job read them, so that
  /// a renewal at the same moment wins. Each pair is (id, updated_at).
  /// Returns the rows marked.
  pub async fn set_push_reminded(&self, rows: &[(i64, i64)], at: i64) -> Result<u64, StoreError>
    {
    let mut marked = 0_u64;
    for (id, updated_at) in rows
      {
      marked += on_pool!(&self.db, pool,
        {
        let result = sqlx::query("UPDATE push_registrations SET reminded_at = ? WHERE id = ? AND updated_at = ?").bind(at).bind(id).bind(updated_at).execute(pool).await.map_err(map_db)?;
        Ok(result.rows_affected())
        })?;
      }
    Ok(marked)
    }

  /// SPEC §25 decision 21: mark one email target verified. The row must
  /// exist — a token whose target was deleted in the meantime is invalid.
  pub async fn verify_push(&self, id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE push_registrations SET verified = 1 WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// One push registration by its row id, for the email-target confirmation.
  pub async fn get_push(&self, id: i64) -> Result<PushRegistration, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{PUSH_SELECT} WHERE p.id = ?")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => push_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// SPEC §11 (decision 19): the batched write of the delivery attempts.
  /// Every row carries the attempt's time; `last_error` is `None` after a
  /// success. Rows that vanished (a concurrent delete or a permanent
  /// failure) are skipped.
  pub async fn save_push_usage(&self, rows: &[PushUsage]) -> Result<(), StoreError>
    {
    for row in rows
      {
      let error = row.last_error.as_deref().map(|text| limit_chars(text, 200));
      on_pool!(&self.db, pool,
        {
        sqlx::query("UPDATE push_registrations SET last_used_at = ?, last_error = ? WHERE id = ?").bind(row.last_used_at).bind(&error).bind(row.id).execute(pool).await.map_err(map_db)?;
        Ok(())
        })?;
      }
    Ok(())
    }

  /// Removes one push registration; `NotFound` when it is already gone.
  pub async fn delete_push(&self, id: i64) -> Result<(), StoreError>
    {
    self.delete_push_row(id, None).await
    }

  /// Removes a registration only while it still has `token`: a provider
  /// called that token dead, and the phone can have a new one by now
  /// (SPEC §33.2). `NotFound` when the row is gone or has another token.
  pub async fn delete_push_token(&self, id: i64, token: &str) -> Result<(), StoreError>
    {
    self.delete_push_row(id, Some(token)).await
    }

  async fn delete_push_row(&self, id: i64, token: Option<&str>) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM push_registrations WHERE id = ? AND (? IS NULL OR token = ?)").bind(id).bind(token).bind(token).execute(pool).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        Err(StoreError::NotFound)
        }
      else
        {
        // SPEC §25 decision 21: deleting a target deletes its confirmation
        // token, so a link that outlived the row cannot verify anything.
        sqlx::query("DELETE FROM email_tokens WHERE target_id = ?").bind(id).execute(pool).await.map_err(map_db)?;
        Ok(())
        }
      })
    }

  /// SPEC §33.1: delete the phone registrations of one refresh family.
  /// Rows with a null `sid` (MP, MQTT, mail, import) stay.
  pub async fn delete_push_by_sid(&self, sid: &str) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM push_registrations WHERE sid = ?").bind(sid).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// SPEC §33.1: delete every phone registration of `user_id` whose `sid`
  /// is not null. A password change or reset uses this.
  pub async fn delete_push_with_sid(&self, user_id: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM push_registrations WHERE user_id = ? AND sid IS NOT NULL").bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// SPEC §33.1: `me.sessions.deleteOthers` deletes every row of the user
  /// whose `sid` is not null and is not `keep`. `keep` is the current
  /// token family's `sid`, or `None` for a cookie caller.
  pub async fn delete_push_sids_except(&self, user_id: i64, keep: Option<&str>) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = match keep
        {
        Some(sid) => sqlx::query("DELETE FROM push_registrations WHERE user_id = ? AND sid IS NOT NULL AND sid <> ?").bind(user_id).bind(sid).execute(pool).await.map_err(map_db)?,
        None => sqlx::query("DELETE FROM push_registrations WHERE user_id = ? AND sid IS NOT NULL").bind(user_id).execute(pool).await.map_err(map_db)?,
        };
      Ok(result.rows_affected())
      })
    }

  /// Writes one `command_audit` row (SPEC §8.4) and returns the stored
  /// record.
  pub async fn append_audit(&self, audit: &NewAudit) -> Result<AuditRecord, StoreError>
    {
    let key = canonical("vehicle", &audit.vehicle_id)?;
    // SPEC §9.1: a name that was created is never checked again, so the
    // audit stores the username as it is and validates nothing.
    bounded("interface", &audit.interface, 32, false)?;
    let text = limit_chars(&audit.text, AUDIT_TEXT_CHARS);
    let params = audit.params.as_ref().map(|value| limit_chars(value, AUDIT_TEXT_CHARS));
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO command_audit (created_at, vehicle_id, vehicle_key, username, interface, text, code, params, result, output, command_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)").bind(audit.created_at).bind(&audit.vehicle_id).bind(&key).bind(&audit.username).bind(&audit.interface).bind(&text).bind(audit.code).bind(&params).bind(audit.result).bind(&audit.output).bind(&audit.command_id).execute(pool).await.map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.audit_by_row(id).await
    }

  /// Fills in an audit row's output and result once the command completes.
  pub async fn set_audit_output(&self, id: i64, output: &str, result: Option<i64>) -> Result<(), StoreError>
    {
    let output = limit_chars(output, AUDIT_TEXT_CHARS);
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE command_audit SET output = ?, result = ? WHERE id = ?").bind(&output).bind(result).bind(id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The audit rows of one vehicle, newest first.
  pub async fn list_audit(&self, vehicle_id: &str) -> Result<Vec<AuditRecord>, StoreError>
    {
    self.list_audit_since(vehicle_id, None).await
    }

  /// SPEC §7.5, §30 D2: the owner-facing read. `since` is the current
  /// vehicle row's `created_at`; rows created before it belong to an
  /// earlier owner of the same vehicle id and are not returned. `None`
  /// keeps every row, which is what the admin audit reads.
  pub async fn list_audit_since(&self, vehicle_id: &str, since: Option<i64>) -> Result<Vec<AuditRecord>, StoreError>
    {
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(&self.db, pool,
      {
      let rows = match since
        {
        Some(since) => sqlx::query("SELECT id, created_at, vehicle_id, username, interface, text, code, params, result, output, command_id FROM command_audit WHERE vehicle_key = ? AND created_at >= ? ORDER BY created_at, id").bind(&key).bind(since).fetch_all(pool).await.map_err(map_db)?,
        None => sqlx::query("SELECT id, created_at, vehicle_id, username, interface, text, code, params, result, output, command_id FROM command_audit WHERE vehicle_key = ? ORDER BY created_at, id").bind(&key).fetch_all(pool).await.map_err(map_db)?,
        };
      rows.iter().map(|row| audit_from(row).map_err(map_db)).collect()
      })
    }

  /// One audit row by its command UUID.
  pub async fn audit_by_command(&self, command_id: &str) -> Result<Option<AuditRecord>, StoreError>
    {
    self.audit_by_command_since(command_id, None).await
    }

  /// As [`Self::audit_by_command`], with the D2 floor: a row created before
  /// `since` answers `None`, so a reused vehicle id cannot fetch the earlier
  /// owner's command by its UUID.
  pub async fn audit_by_command_since(&self, command_id: &str, since: Option<i64>) -> Result<Option<AuditRecord>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, created_at, vehicle_id, username, interface, text, code, params, result, output, command_id FROM command_audit WHERE command_id = ? ORDER BY id DESC LIMIT 1").bind(command_id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) =>
          {
          let record = audit_from(&row).map_err(map_db)?;
          if since.is_some_and(|since| record.created_at < since)
            {
            Ok(None)
            }
          else
            {
            Ok(Some(record))
            }
          }
        None => Ok(None),
        }
      })
    }

  /// SPEC §9.1 / review S11: issue a token and invalidate the older
  /// outstanding tokens of the same user and purpose in the same store
  /// call — a leaked older link can never outlive the fresh one.
  pub async fn create_email_token(&self, token: &NewEmailToken) -> Result<EmailToken, StoreError>
    {
    let hash = hash_bytes(&token.token_hash)?;
    let purpose = token.purpose.as_str().to_string();
    write_tx!(self, tx,
      {
      // Review S11: the outstanding tokens of the same user and purpose
      // die with the fresh link — but only their own scope. A `push_target`
      // token names one registration, so a sibling target's pending link
      // survives (SPEC §25 decision 21: the resend invalidates the earlier
      // token of that target, not of every target).
      if token.target_id.is_none()
        {
        sqlx::query("DELETE FROM email_tokens WHERE user_id = ? AND purpose = ? AND used_at IS NULL AND target_id IS NULL").bind(token.user_id).bind(&purpose).execute(&mut *tx).await.map_err(map_db)?;
        }
      else
        {
        sqlx::query("DELETE FROM email_tokens WHERE user_id = ? AND purpose = ? AND used_at IS NULL AND target_id = ?").bind(token.user_id).bind(&purpose).bind(token.target_id).execute(&mut *tx).await.map_err(map_db)?;
        }
      let result = sqlx::query("INSERT INTO email_tokens (user_id, purpose, target_id, token_hash, created_at, expires_at, used_at) VALUES (?, ?, ?, ?, ?, ?, NULL)").bind(token.user_id).bind(&purpose).bind(token.target_id).bind(hash).bind(token.created_at).bind(token.expires_at).execute(&mut *tx).await.map_err(map_db)?;
      let id = result.inserted()?;
      let row = sqlx::query("SELECT id, user_id, purpose, target_id, created_at, expires_at, used_at FROM email_tokens WHERE id = ?").bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      email_from(&row).map_err(map_db)
      })
    }

  /// Spends one email token: checks expiry, marks it used in the same
  /// statement, and returns it. A spent or unknown token is `NotFound`
  /// (SPEC §9.1).
  pub async fn take_email_token(&self, token_hash: &[u8], now: i64) -> Result<EmailToken, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let mut tx = pool.begin().await.map_err(map_db)?;
      let row = sqlx::query("SELECT id, user_id, purpose, target_id, created_at, expires_at, used_at FROM email_tokens WHERE token_hash = ?").bind(hash).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let token = email_from(&row).map_err(map_db)?;
      if token.used_at.is_some()
        {
        return Err(StoreError::Used);
        }
      if token.expires_at <= now
        {
        return Err(StoreError::Expired);
        }
      sqlx::query("UPDATE email_tokens SET used_at = ? WHERE id = ? AND used_at IS NULL").bind(now).bind(token.id).execute(&mut *tx).await.map_err(map_db)?;
      tx.commit().await.map_err(map_db)?;
      Ok(EmailToken
        {
        used_at: Some(now),
        ..token
        })
      })
    }

  /// Review S2: `take_email_token` without the spend — the same NotFound,
  /// Used and Expired checks, read-only. The password-reset handler peeks
  /// before it validates the new password, so a policy failure leaves the
  /// link usable.
  pub async fn peek_email_token(&self, token_hash: &[u8], now: i64) -> Result<EmailToken, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, purpose, target_id, created_at, expires_at, used_at FROM email_tokens WHERE token_hash = ?").bind(hash).fetch_optional(pool).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let token = email_from(&row).map_err(map_db)?;
      if token.used_at.is_some()
        {
        return Err(StoreError::Used);
        }
      if token.expires_at <= now
        {
        return Err(StoreError::Expired);
        }
      Ok(token)
      })
    }

  /// Review S2 / SPEC §9.1: spend a password-reset token and write the new
  /// hash in one transaction. The link is consumed only together with the
  /// write: a rejected password never leaves a spent link behind, and a
  /// written password never leaves its link live. `must_change_password`
  /// is cleared exactly as the plain `set_password` path clears it.
  pub async fn set_password_with_token(&self, id: i64, password_hash: &str, token_hash: &[u8], now: i64) -> Result<User, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    write_tx!(self, tx,
      {
      let row = sqlx::query("SELECT id, user_id, purpose, target_id, created_at, expires_at, used_at FROM email_tokens WHERE token_hash = ?").bind(hash).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let token = email_from(&row).map_err(map_db)?;
      if token.used_at.is_some()
        {
        return Err(StoreError::Used);
        }
      if token.expires_at <= now
        {
        return Err(StoreError::Expired);
        }
      let spent = sqlx::query("UPDATE email_tokens SET used_at = ? WHERE id = ? AND used_at IS NULL").bind(now).bind(token.id).execute(&mut *tx).await.map_err(map_db)?;
      if spent.rows_affected() == 0
        {
        return Err(StoreError::Used);
        }
      // Review S11: every other outstanding reset token of this user dies
      // with the link spent here, in the same transaction — a leaked older
      // mail can never set the password a second time.
      sqlx::query("DELETE FROM email_tokens WHERE user_id = ? AND purpose = ? AND used_at IS NULL").bind(token.user_id).bind(EmailPurpose::PasswordReset.as_str()).execute(&mut *tx).await.map_err(map_db)?;
      // Review S6/S8: the reset link proved control of the mailbox, so a
      // successful confirm marks the account's email verified — and proven
      // (SPEC §9.1/§9.2, SB-6): the mail reached the address.
      sqlx::query("UPDATE users SET password_hash = ?, must_change_password = 0, email_verified = 1, email_proven = 1, updated_at = ? WHERE id = ?").bind(password_hash).bind(now).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      let row = sqlx::query(&format!("{USER_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      let user = user_from(&row).map_err(map_db)?;
      Ok(user)
      })
    }

  /// Links one OIDC provider identity to an account (SPEC §9.2).
  pub async fn create_identity(&self, identity: &NewIdentity) -> Result<Identity, StoreError>
    {
    bounded("provider", &identity.provider, 64, false)?;
    bounded("subject", &identity.subject, 255, false)?;
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO user_identities (user_id, provider, subject, created_at) VALUES (?, ?, ?, ?)").bind(identity.user_id).bind(&identity.provider).bind(&identity.subject).bind(identity.created_at).execute(pool).await.map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.identity_by_row(id).await
    }

  /// The provider identities linked to one account.
  pub async fn list_identities(&self, user_id: i64) -> Result<Vec<Identity>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, user_id, provider, subject, created_at FROM user_identities WHERE user_id = ? ORDER BY id").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| identity_from(row).map_err(map_db)).collect()
      })
    }

  /// Unlinks one provider identity; `NotFound` when it is already gone.
  pub async fn delete_identity(&self, id: i64) -> Result<(), StoreError>
    {
    deleted(on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM user_identities WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })?)
    }

  /// The identity a provider's `sub` names, for the OIDC callback (SPEC
  /// §9.2): `NotFound` when the subject has never linked.
  pub async fn get_identity(&self, provider: &str, subject: &str) -> Result<Identity, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, provider, subject, created_at FROM user_identities WHERE provider = ? AND subject = ?").bind(provider).bind(subject).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => identity_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// One identity by its row id, for `me.identities.delete`.
  pub async fn get_identity_by_id(&self, id: i64) -> Result<Identity, StoreError>
    {
    self.identity_by_row(id).await
    }

  /// Stores one enrolled passkey credential (SPEC §9.2).
  pub async fn create_passkey(&self, passkey: &NewPasskey) -> Result<Passkey, StoreError>
    {
    bounded("passkey id", &passkey.id, 512, false)?;
    bounded("passkey name", &passkey.name, 64, true)?;
    if passkey.credential.is_empty()
      {
      return Err(StoreError::Invalid("passkey credential is empty".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      sqlx::query("INSERT INTO user_passkeys (id, user_id, name, credential, counter, created_at, last_used_at) VALUES (?, ?, ?, ?, ?, ?, NULL)").bind(&passkey.id).bind(passkey.user_id).bind(&passkey.name).bind(&passkey.credential).bind(passkey.counter).bind(passkey.created_at).execute(pool).await.map_err(map_db)?;
      let row = sqlx::query("SELECT id, user_id, name, credential, counter, created_at, last_used_at FROM user_passkeys WHERE id = ?").bind(&passkey.id).fetch_one(pool).await.map_err(map_db)?;
      passkey_from(&row).map_err(map_db)
      })
    }

  /// The passkeys enrolled on one account.
  pub async fn list_passkeys(&self, user_id: i64) -> Result<Vec<Passkey>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, user_id, name, credential, counter, created_at, last_used_at FROM user_passkeys WHERE user_id = ? ORDER BY id").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| passkey_from(row).map_err(map_db)).collect()
      })
    }

  /// One passkey row by its id. The id is the credential id, base64url.
  pub async fn get_passkey(&self, id: &str) -> Result<Passkey, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, name, credential, counter, created_at, last_used_at FROM user_passkeys WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => passkey_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// Record a successful sign-in: the updated credential (the serialised
  /// `webauthn-rs` credential, with its counter ratcheted), the counter
  /// column, and the last-used time, in one write.
  pub async fn touch_passkey(&self, id: &str, last_used_at: i64, counter: i64, credential: &[u8]) -> Result<(), StoreError>
    {
    if credential.is_empty()
      {
      return Err(StoreError::Invalid("passkey credential is empty".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE user_passkeys SET credential = ?, counter = ?, last_used_at = ? WHERE id = ?").bind(credential).bind(counter).bind(last_used_at).bind(id).execute(pool).await.map_err(map_db)?;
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

  /// The WebAuthn user handle of an account (migration 0003), or `None`
  /// before the first passkey enrolment. Raw bytes; never logged.
  pub async fn get_webauthn_handle(&self, user_id: i64) -> Result<Option<Vec<u8>>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT webauthn_user_handle FROM users WHERE id = ?").bind(user_id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => Ok(row.opt_bytes("webauthn_user_handle").map_err(map_db)?),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// Store the WebAuthn user handle, but only while it is still `NULL`, so
  /// two concurrent first enrolments cannot overwrite each other. `false`
  /// means another enrolment won the race; the caller re-reads.
  pub async fn set_webauthn_handle_if_absent(&self, user_id: i64, handle: &[u8]) -> Result<bool, StoreError>
    {
    if handle.is_empty()
      {
      return Err(StoreError::Invalid("webauthn user handle is empty".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE users SET webauthn_user_handle = ? WHERE id = ? AND webauthn_user_handle IS NULL").bind(handle).bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected() > 0)
      })
    }

  /// Removes one passkey credential; `NotFound` when it is already gone.
  pub async fn delete_passkey(&self, id: &str) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM user_passkeys WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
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

  /// Writes a TOTP secret that is not enabled yet: the enrolment row the
  /// confirmation step turns on (SPEC §9.2).
  pub async fn upsert_totp(&self, totp: &Totp) -> Result<(), StoreError>
    {
    let nonce = nonce_bytes(&totp.secret_nonce)?;
    let secret = ciphertext(&totp.secret_ciphertext)?;
    if totp.recovery_hashes.len() > 256
      {
      return Err(StoreError::Invalid("recovery hashes".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      let mut tx = pool.begin().await.map_err(map_db)?;
      sqlx::query("DELETE FROM user_totp WHERE user_id = ?").bind(totp.user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("INSERT INTO user_totp (user_id, secret_nonce, secret_ciphertext, enabled, enabled_at, last_step, recovery_hashes, recovery_used) VALUES (?, ?, ?, ?, ?, ?, ?, ?)").bind(totp.user_id).bind(nonce).bind(secret).bind(bit(totp.enabled)).bind(totp.enabled_at).bind(totp.last_step).bind(&totp.recovery_hashes).bind(totp.recovery_used).execute(&mut *tx).await.map_err(map_db)?;
      tx.commit().await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Review S14: enable TOTP atomically — one conditional UPDATE, `WHERE
  /// enabled = 0`, so two concurrent confirms cannot both succeed; the
  /// enrolment step is stored as `last_step`, so the enrolment code cannot
  /// sign in afterwards. The secret columns are written from the row the
  /// confirm verified, so the enabled secret is exactly the verified one.
  /// True when this call won the row.
  pub async fn enable_totp(&self, user_id: i64, enabled_at: i64, last_step: i64, recovery_hashes: &[u8], secret_nonce: &[u8], secret_ciphertext: &[u8]) -> Result<bool, StoreError>
    {
    let nonce = nonce_bytes(secret_nonce)?;
    let secret = ciphertext(secret_ciphertext)?;
    if recovery_hashes.len() > 256
      {
      return Err(StoreError::Invalid("recovery hashes".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE user_totp SET enabled = 1, enabled_at = ?, last_step = ?, recovery_hashes = ?, recovery_used = 0, secret_nonce = ?, secret_ciphertext = ? WHERE user_id = ? AND enabled = 0").bind(enabled_at).bind(last_step).bind(recovery_hashes).bind(nonce).bind(secret).bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected() == 1)
      })
    }

  /// One account's TOTP enrolment, sealed secret included; `NotFound`
  /// before any enrolment.
  pub async fn get_totp(&self, user_id: i64) -> Result<Totp, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT user_id, secret_nonce, secret_ciphertext, enabled, enabled_at, last_step, recovery_hashes, recovery_used FROM user_totp WHERE user_id = ?").bind(user_id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => totp_from(&row).map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// Removes an account's TOTP enrolment; `NotFound` when there is none.
  pub async fn delete_totp(&self, user_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM user_totp WHERE user_id = ?").bind(user_id).execute(pool).await.map_err(map_db)?;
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

  /// SPEC §9.2 (decision 19): the batched write of the sign-in times. The
  /// registry keeps the latest time per account; one flush writes them all.
  /// The key is the store's `username_key` (Unicode lower-cased).
  pub async fn save_last_logins(&self, rows: &[(String, i64)]) -> Result<(), StoreError>
    {
    for (key, at) in rows
      {
      on_pool!(&self.db, pool,
        {
        sqlx::query("UPDATE users SET last_login_at = ? WHERE username_key = ?").bind(at).bind(key).execute(pool).await.map_err(map_db)?;
        Ok(())
        })?;
      }
    Ok(())
  }

  /// SPEC §9.2: claim a TOTP step for `user_id`, atomically. True when the
  /// step is newer than the last accepted one, so the code is accepted once;
  /// false on a replay, or when the row is gone. Both engines report the
  /// changed row, and the new value always differs, so `rows_affected` is
  /// the claim.
  pub async fn accept_totp_step(&self, user_id: i64, step: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE user_totp SET last_step = ? WHERE user_id = ? AND (last_step IS NULL OR last_step < ?)").bind(step).bind(user_id).bind(step).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected() == 1)
      })
    }

  /// Mark the recovery-code slots in `mask` used, atomically. True when
  /// every slot in `mask` was unused, so the code is spent once; false when
  /// any slot was already used, or the row is gone.
  pub async fn claim_recovery(&self, user_id: i64, mask: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE user_totp SET recovery_used = recovery_used | ? WHERE user_id = ? AND (recovery_used & ?) = 0").bind(mask).bind(user_id).bind(mask).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected() == 1)
      })
    }

  /// The family id one refresh token belongs to, for the reuse check.
  pub async fn refresh_family(&self, token_hash: &[u8]) -> Result<String, StoreError>
    {
    let hash = hash_bytes(token_hash)?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT family_id FROM refresh_tokens WHERE token_hash = ?").bind(hash).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => row.string("family_id").map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// The refresh families of one account, for sign-out everywhere.
  pub async fn list_user_families(&self, user_id: i64) -> Result<Vec<String>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT DISTINCT family_id FROM refresh_tokens WHERE user_id = ?").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      let mut names = Vec::new();
      for row in &rows
        {
        names.push(row.string("family_id").map_err(map_db)?);
        }
      Ok(names)
      })
    }

  /// The token hashes of one account's live cookie sessions, so the caller
  /// can close their sockets.
  pub async fn list_session_hashes(&self, user_id: i64) -> Result<Vec<Vec<u8>>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT token_hash FROM sessions WHERE user_id = ?").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      let mut hashes = Vec::new();
      for row in &rows
        {
        hashes.push(row.bytes("token_hash").map_err(map_db)?);
        }
      Ok(hashes)
      })
    }

  /// SPEC §9.2 (D16): a password change revokes every cookie session except
  /// the caller's own. `keep` is that session's token hash, or `None` when
  /// the caller holds no cookie. Returns the hashes it deleted, so the caller
  /// can close their live sockets.
  pub async fn delete_sessions_except(&self, user_id: i64, keep: Option<&[u8]>) -> Result<Vec<Vec<u8>>, StoreError>
    {
    let keep_hash = keep.map(hash_bytes).transpose()?;
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT token_hash FROM sessions WHERE user_id = ?").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      let mut dropped = Vec::new();
      for row in &rows
        {
        let hash = row.bytes("token_hash").map_err(map_db)?;
        if keep_hash.is_some_and(|kept| kept == hash.as_slice())
          {
          continue;
          }
        dropped.push(hash);
        }
      for hash in &dropped
        {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ? AND user_id = ?").bind(hash.as_slice()).bind(user_id).execute(pool).await.map_err(map_db)?;
        }
      Ok(dropped)
      })
    }

  /// The secret hash of one API key, for checking a presented secret.
  pub async fn api_key_secret_hash(&self, id: &str) -> Result<Vec<u8>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT secret_hash FROM api_keys WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => row.bytes("secret_hash").map_err(map_db),
        None => Err(StoreError::NotFound),
        }
      })
    }

  /// The refresh-token families marked revoked, loaded into the registry
  /// cache at startup.
  pub async fn list_revoked_families(&self) -> Result<Vec<String>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT DISTINCT family_id FROM refresh_tokens WHERE revoked != 0").fetch_all(pool).await.map_err(map_db)?;
      let mut names = Vec::new();
      for row in &rows
        {
        names.push(row.string("family_id").map_err(map_db)?);
        }
      Ok(names)
      })
    }

  /// Deletes expired sessions, refresh tokens, email tokens and API keys, and
  /// command-audit rows older than 90 days. Review S2 / SPEC §9.1: accounts
  /// due for the 7-day purge are **listed, not deleted** here. The caller
  /// removes each one through `Registry::delete_user`, so the cache, the
  /// hubs and the live state die with the row. A raw delete left all three
  /// holding the purged user.
  ///
  /// The list is the predicate itself: self-registered, not an admin, an
  /// email present, still unverified, and older than
  /// `UNVERIFIED_ACCOUNT_TTL_MS`. `now` is UTC epoch milliseconds. The caller
  /// decides whether the live verification mode allows the purge (review 4,
  /// F3); this list only says who is due.
  ///
  /// SPEC §9.1: a registration address older than 90 days is set to NULL in
  /// the same sweep. The count is how many rows that cleared.
  pub async fn sweep(&self, now: i64) -> Result<SweepCounts, StoreError>
    {
    let audit_before = now.saturating_sub(AUDIT_RETENTION_MS);
    let unverified_before = now.saturating_sub(UNVERIFIED_ACCOUNT_TTL_MS);
    let address_before = now.saturating_sub(REGISTRATION_ADDRESS_TTL_MS);
    on_pool!(&self.db, pool,
      {
      let command_audit = sqlx::query("DELETE FROM command_audit WHERE created_at < ?").bind(audit_before).execute(pool).await.map_err(map_db)?.rows_affected();
      // SPEC §9.1: the registration address goes 90 days after the account
      // was created. A row already NULL is not counted.
      let registration_addresses = sqlx::query("UPDATE users SET registration_address = NULL WHERE registration_address IS NOT NULL AND created_at < ?").bind(address_before).execute(pool).await.map_err(map_db)?.rows_affected();
      // SPEC §10 "Retention": the access log keeps the same 90 days as the
      // audit, measured on `last_at`.
      let access_log = sqlx::query("DELETE FROM vehicle_access_log WHERE last_at < ?").bind(audit_before).execute(pool).await.map_err(map_db)?.rows_affected();
      let sessions = sqlx::query("DELETE FROM sessions WHERE expires_at <= ?").bind(now).execute(pool).await.map_err(map_db)?.rows_affected();
      let refresh_tokens = sqlx::query("DELETE FROM refresh_tokens WHERE expires_at <= ?").bind(now).execute(pool).await.map_err(map_db)?.rows_affected();
      let email_tokens = sqlx::query("DELETE FROM email_tokens WHERE expires_at <= ?").bind(now).execute(pool).await.map_err(map_db)?.rows_affected();
      // SPEC §33.1: the registrations that carry an expired key's
      // `api_key_id` go in the same transaction as the keys, as
      // `me.keys.delete` deletes them with the key.
      let api_keys = write_tx!(self, tx,
        {
        let expired: Vec<String> = sqlx::query("SELECT id FROM api_keys WHERE expires_at IS NOT NULL AND expires_at <= ?").bind(now).fetch_all(&mut *tx).await.map_err(map_db)?.iter().filter_map(|row| row.string("id").ok()).collect();
        let mut removed = 0_u64;
        for id in &expired
          {
          sqlx::query("DELETE FROM push_registrations WHERE api_key_id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
          removed += sqlx::query("DELETE FROM api_keys WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?.rows_affected();
          }
        Ok(removed)
        })?;
      // SPEC §25 decision 21: an unverified email target older than 7 days
      // goes, with its confirmation token.
      let target_before = now.saturating_sub(UNVERIFIED_ACCOUNT_TTL_MS);
      let stale_targets: Vec<i64> = sqlx::query("SELECT id FROM push_registrations WHERE verified = 0 AND push_type = 'mail' AND created_at < ?").bind(target_before).fetch_all(pool).await.map_err(map_db)?.iter().filter_map(|row| row.i64("id").ok()).collect();
      let mut push_targets = 0_u64;
      for id in stale_targets
        {
        push_targets += sqlx::query("DELETE FROM push_registrations WHERE id = ? AND verified = 0").bind(id).execute(pool).await.map_err(map_db)?.rows_affected();
        sqlx::query("DELETE FROM email_tokens WHERE target_id = ?").bind(id).execute(pool).await.map_err(map_db)?;
        }
      let due = sqlx::query("SELECT u.id, u.username, (SELECT COUNT(*) FROM vehicles v WHERE v.owner_id = u.id) AS vehicles FROM users u WHERE u.self_registered <> 0 AND u.is_admin = 0 AND u.email IS NOT NULL AND u.email_verified = 0 AND u.created_at < ?").bind(unverified_before).fetch_all(pool).await.map_err(map_db)?;
      let mut unverified_user_ids = Vec::new();
      let mut unverified_usernames = Vec::new();
      let mut unverified_owns_vehicle = Vec::new();
      for row in &due
        {
        unverified_user_ids.push(row.i64("id").map_err(map_db)?);
        unverified_usernames.push(row.string("username").map_err(map_db)?);
        unverified_owns_vehicle.push(row.i64("vehicles").map_err(map_db)? > 0);
        }
      Ok(SweepCounts
        {
        command_audit,
        registration_addresses,
        access_log,
        sessions,
        refresh_tokens,
        email_tokens,
        api_keys,
        unverified_user_ids,
        unverified_usernames,
        unverified_owns_vehicle,
        push_targets,
        })
      })
    }

  /// Re-reads one vehicle by row id, the tail of a write.
  async fn vehicle_by_row(&self, id: i64) -> Result<Vehicle, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{VEHICLE_SELECT} WHERE id = ?")).bind(id).fetch_one(pool).await.map_err(map_db)?;
      vehicle_from(&row).map_err(map_db)
      })
    }

  /// Re-reads one cookie session by row id, the tail of a write.
  async fn session_by_row(&self, id: i64) -> Result<Session, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, created_at, expires_at, last_used_at, auth_time, client_address, user_agent FROM sessions WHERE id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      session_from(&row).map_err(map_db)
      })
    }

  /// Re-reads one audit row by id, the tail of an insert.
  async fn audit_by_row(&self, id: i64) -> Result<AuditRecord, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, created_at, vehicle_id, username, interface, text, code, params, result, output, command_id FROM command_audit WHERE id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      audit_from(&row).map_err(map_db)
      })
    }

  /// Re-reads one identity row by id, the tail of an insert.
  async fn identity_by_row(&self, id: i64) -> Result<Identity, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, user_id, provider, subject, created_at FROM user_identities WHERE id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      identity_from(&row).map_err(map_db)
      })
    }
  }

/// Maps a `rows_affected` of 0 to `NotFound`, the convention of the
/// single-row deletes.
fn deleted(rows: u64) -> Result<(), StoreError>
  {
  if rows == 0
    {
    Err(StoreError::NotFound)
    }
  else
    {
    Ok(())
    }
  }

/// Lower-case hex of a byte string (token and hash ids).
fn hex_of(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// The vehicle-name bound check: optional, at most 64 characters.
fn name_ok(name: &Option<String>) -> Result<(), StoreError>
  {
  if let Some(name) = name
    {
    bounded("vehicle name", name, 64, false)?;
    }
  Ok(())
  }

/// Reads a `users` row into a [`User`].
fn user_from(row: &impl ReadRow) -> Result<User, sqlx::Error>
  {
  Ok(User
    {
    id: row.i64("id")?,
    username: row.string("username")?,
    email: row.opt_string("email")?,
    pending_email: row.opt_string("pending_email")?,
    email_verified: row.flag("email_verified")?,
    email_proven: row.flag("email_proven")?,
    password_hash: row.opt_string("password_hash")?,
    must_change_password: row.flag("must_change_password")?,
    disabled: row.flag("disabled")?,
    is_admin: row.flag("is_admin")?,
    moderator: row.flag("moderator")?,
    support: row.flag("support")?,
    self_registered: row.flag("self_registered")?,
    registration_address: row.opt_string("registration_address")?,
    created_at: row.i64("created_at")?,
    updated_at: row.i64("updated_at")?,
    last_login_at: row.opt_i64("last_login_at")?,
    session_floor: row.i64("session_floor")?,
    })
  }

/// Reads a `vehicles` row into a [`Vehicle`].
fn vehicle_from(row: &impl ReadRow) -> Result<Vehicle, sqlx::Error>
  {
  Ok(Vehicle
    {
    id: row.i64("id")?,
    vehicle_id: row.string("vehicle_id")?,
    owner_id: row.i64("owner_id")?,
    name: row.opt_string("name")?,
    password_nonce: row.bytes("password_nonce")?,
    password_ciphertext: row.bytes("password_ciphertext")?,
    is_public: row.flag("is_public")?,
    disabled: row.flag("disabled")?,
    created_at: row.i64("created_at")?,
    updated_at: row.i64("updated_at")?,
    ptoken: row.opt_string("ptoken")?.unwrap_or_default(),
    last_update: row.opt_i64("last_update")?,
    phone: row.opt_string("phone")?.unwrap_or_default(),
    disconnected_at: row.opt_i64("disconnected_at")?,
    appearance: Appearance
      {
      model: row.opt_string("appearance_model")?,
      paint: row.opt_string("appearance_paint")?,
      wheels: row.opt_string("appearance_wheels")?,
      },
    })
  }

/// `q` as a `LIKE` pattern: the wildcards the caller typed are literal, and
/// the match is a substring. Both engines take `ESCAPE '!'`.
fn like_of(text: &str) -> String
  {
  let mut out = String::from("%");
  for ch in text.chars()
    {
    if ch == '!' || ch == '%' || ch == '_'
      {
      out.push('!');
      }
    out.push(ch);
    }
  out.push('%');
  out
  }

/// The sort column and direction of `users.list`. Only these columns are
/// reachable: the caller's text never reaches the SQL. Ties break on
/// `username_key`, which the caller appends.
fn user_order(sort: UserSort, order: ListOrder) -> (&'static str, &'static str)
  {
  let column = match sort
    {
    UserSort::Username => "u.username_key",
    UserSort::Email => "LOWER(COALESCE(u.email, ''))",
    UserSort::Created => "u.created_at",
    // A user who never signed in sorts as the oldest (SPEC §8.4).
    UserSort::LastLogin => "COALESCE(u.last_login_at, 0)",
    };
  (column, order.sql())
  }

/// The sort column and direction of `admin.vehicles.list`. `last_seen` is the
/// last module contact (`last_update`); a vehicle that never connected sorts
/// as the oldest. Ties break on `vehicle_key`, which the caller appends.
fn vehicle_order(sort: VehicleSort, order: ListOrder) -> (&'static str, &'static str)
  {
  let column = match sort
    {
    VehicleSort::Id => "v.vehicle_key",
    VehicleSort::Name => "LOWER(COALESCE(v.name, ''))",
    VehicleSort::Owner => "LOWER(u.username)",
    VehicleSort::LastSeen => "COALESCE(v.last_update, 0)",
    };
  (column, order.sql())
  }

/// The binds of `USER_WHERE`, in the order the SQL names them, then the page.
async fn user_rows<E>(pool: &sqlx::Pool<E>, sql: &str, filter: &UserQuery, like: Option<&str>) -> Result<Vec<E::Row>, StoreError>
where
  E: AdminList,
  {
  E::user_rows(pool, sql, filter, like).await
  }

/// The matching-row count of a `users.list` page.
async fn user_count<E>(pool: &sqlx::Pool<E>, sql: &str, filter: &UserQuery, like: Option<&str>) -> Result<i64, StoreError>
where
  E: AdminList,
  {
  E::user_count(pool, sql, filter, like).await
  }

/// The page rows of an `admin.vehicles.list` query.
async fn vehicle_rows<E>(pool: &sqlx::Pool<E>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> Result<Vec<E::Row>, StoreError>
where
  E: AdminList,
  {
  E::vehicle_rows(pool, sql, filter, like, online).await
  }

/// The matching-row count of an `admin.vehicles.list` query.
async fn vehicle_count<E>(pool: &sqlx::Pool<E>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> Result<i64, StoreError>
where
  E: AdminList,
  {
  E::vehicle_count(pool, sql, filter, like, online).await
  }

/// The two engines bind the same values. The statements are built once; only
/// the argument type differs, so each engine has its own impl.
trait AdminList: sqlx::Database
  {
  /// The page rows of `users.list` for this engine.
  fn user_rows(pool: &sqlx::Pool<Self>, sql: &str, filter: &UserQuery, like: Option<&str>) -> impl std::future::Future<Output = Result<Vec<Self::Row>, StoreError>> + Send;
  /// The matching-row count of `users.list` for this engine.
  fn user_count(pool: &sqlx::Pool<Self>, sql: &str, filter: &UserQuery, like: Option<&str>) -> impl std::future::Future<Output = Result<i64, StoreError>> + Send;
  /// The page rows of `admin.vehicles.list` for this engine.
  fn vehicle_rows(pool: &sqlx::Pool<Self>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> impl std::future::Future<Output = Result<Vec<Self::Row>, StoreError>> + Send;
  /// The matching-row count of `admin.vehicles.list` for this engine.
  fn vehicle_count(pool: &sqlx::Pool<Self>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> impl std::future::Future<Output = Result<i64, StoreError>> + Send;
  }

macro_rules! admin_list
  {
  ($db:ty) =>
    {
    impl AdminList for $db
      {
      async fn user_rows(pool: &sqlx::Pool<Self>, sql: &str, filter: &UserQuery, like: Option<&str>) -> Result<Vec<Self::Row>, StoreError>
        {
        user_bound(sqlx::query(sql), filter, like).bind(filter.limit).bind(filter.offset).fetch_all(pool).await.map_err(map_db)
        }
      async fn user_count(pool: &sqlx::Pool<Self>, sql: &str, filter: &UserQuery, like: Option<&str>) -> Result<i64, StoreError>
        {
        user_bound(sqlx::query_scalar(sql), filter, like).fetch_one(pool).await.map_err(map_db)
        }
      async fn vehicle_rows(pool: &sqlx::Pool<Self>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> Result<Vec<Self::Row>, StoreError>
        {
        let mut query = vehicle_bound(sqlx::query(sql), filter, like);
        for id in online
          {
          query = query.bind(id);
          }
        query.bind(filter.limit).bind(filter.offset).fetch_all(pool).await.map_err(map_db)
        }
      async fn vehicle_count(pool: &sqlx::Pool<Self>, sql: &str, filter: &VehicleQuery, like: Option<&str>, online: &[String]) -> Result<i64, StoreError>
        {
        let mut query = vehicle_bound(sqlx::query_scalar(sql), filter, like);
        for id in online
          {
          query = query.bind(id);
          }
        query.fetch_one(pool).await.map_err(map_db)
        }
      }
    };
  }
admin_list!(sqlx::Sqlite);
admin_list!(sqlx::MySql);

/// Binds the `USER_WHERE` values in the order the SQL names them: five
/// `q` slots, then one flag per filter class.
fn user_bound<'a, Q: UserBound<'a>>(mut query: Q, filter: &'a UserQuery, like: Option<&'a str>) -> Q
  {
  // Five binds for the `q` pattern (the NULL test and the four LIKEs), then
  // one flag per filter class.
  for _ in 0..5
    {
    query = query.str(like);
    }
  query = query.num(i64::from(filter.filter == UserFilter::Admin));
  query = query.num(i64::from(filter.filter == UserFilter::Disabled));
  query.num(i64::from(filter.filter == UserFilter::NoEmail))
  }

/// Binds the `VEHICLE_WHERE` values: the owner pair, six `q` slots, then
/// the status flags.
fn vehicle_bound<'a, Q: UserBound<'a>>(mut query: Q, filter: &'a VehicleQuery, like: Option<&'a str>) -> Q
  {
  query = query.str(filter.owner_id.and(Some("1")));
  query = query.num(filter.owner_id.unwrap_or(0));
  for _ in 0..6
    {
    query = query.str(like);
    }
  query = query.num(i64::from(filter.status == VehicleStatus::Disabled));
  query.num(i64::from(filter.status == VehicleStatus::Offline))
  }

trait UserBound<'a>
  {
  /// Binds an optional string parameter.
  fn str(self, value: Option<&'a str>) -> Self;
  /// Binds an integer parameter.
  fn num(self, value: i64) -> Self;
  }

macro_rules! user_bound_for
  {
  ($ty:ty) =>
    {
    impl<'a> UserBound<'a> for $ty
      {
      fn str(self, value: Option<&'a str>) -> Self
        {
        self.bind(value)
        }
      fn num(self, value: i64) -> Self
        {
        self.bind(value)
        }
      }
    };
  }
user_bound_for!(sqlx::query::Query<'a, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'a>>);
user_bound_for!(sqlx::query::Query<'a, sqlx::MySql, sqlx::mysql::MySqlArguments>);
user_bound_for!(sqlx::query::QueryScalar<'a, sqlx::Sqlite, i64, sqlx::sqlite::SqliteArguments<'a>>);
user_bound_for!(sqlx::query::QueryScalar<'a, sqlx::MySql, i64, sqlx::mysql::MySqlArguments>);

/// The online-id clause appended to `VEHICLE_WHERE`, and the ids it binds.
/// `online` keeps those ids; `offline` drops them. A status that does not
/// care adds nothing. An empty set still binds one value, so the `IN` list
/// is never empty.
fn online_clause(ids: &Option<Vec<String>>, status: VehicleStatus) -> (String, Vec<String>)
  {
  let Some(ids) = ids
  else
    {
    return (String::new(), Vec::new());
    };
  let bound = if ids.is_empty()
    {
    vec![String::new()]
    }
  else
    {
    ids.clone()
    };
  let marks = vec!["?"; bound.len()].join(", ");
  // `online` keeps the connected ids; `offline` drops them (SPEC §8.4).
  let word = if status == VehicleStatus::Offline { "NOT IN" } else { "IN" };
  (format!(" AND v.vehicle_id {word} ({marks})"), bound)
  }

/// Reads a joined `vehicle_records` row into a [`VehicleRecordRow`].
fn vehicle_record_from(row: &impl ReadRow) -> Result<VehicleRecordRow, sqlx::Error>
  {
  let code = row.string("record_code")?;
  Ok(VehicleRecordRow
    {
    vehicle_id: row.string("record_vehicle")?,
    vehicle_key: row.string("record_key")?,
    code: code.chars().next().unwrap_or('?'),
    msg: row.string("msg")?,
    msg_time: row.i64("msg_time")?,
    paranoid: row.flag("paranoid")?,
    ptoken: row.string("record_ptoken")?,
    vehicle_ptoken: row.opt_string("vehicle_ptoken")?.unwrap_or_default(),
    vehicle_last_update: row.opt_i64("vehicle_last_update")?,
    vehicle_disconnected_at: row.opt_i64("vehicle_disconnected_at")?,
    })
  }

/// Reads a `sessions` row into a [`Session`].
fn session_from(row: &impl ReadRow) -> Result<Session, sqlx::Error>
  {
  Ok(Session
    {
    id: row.i64("id")?,
    user_id: row.i64("user_id")?,
    created_at: row.i64("created_at")?,
    expires_at: row.i64("expires_at")?,
    last_used_at: row.i64("last_used_at")?,
    auth_time: row.opt_i64("auth_time")?,
    client_address: row.opt_string("client_address")?.unwrap_or_default(),
    user_agent: row.opt_string("user_agent")?.unwrap_or_default(),
    })
  }

/// Reads an `api_keys` row into an [`ApiKey`].
fn api_key_from(row: &impl ReadRow) -> Result<ApiKey, sqlx::Error>
  {
  let format = row.string("key_format")?;
  let permissions = row.string("permissions")?;
  Ok(ApiKey
    {
    id: row.string("id")?,
    user_id: row.i64("user_id")?,
    name: row.string("name")?,
    format: KeyFormat::parse(&format).map_err(|err| sqlx::Error::Decode(Box::new(err)))?,
    permissions: decode_permissions(&permissions),
    expires_at: row.opt_i64("expires_at")?,
    created_at: row.i64("created_at")?,
    last_used_at: row.opt_i64("last_used_at")?,
    legacy_permit: row.opt_string("legacy_permit")?,
    legacy_purpose: row.opt_string("legacy_purpose")?,
    legacy_tail: row.opt_string("legacy_tail")?,
    })
  }

/// Reads a `push_registrations` row into a [`PushRegistration`].
fn push_from(row: &impl ReadRow) -> Result<PushRegistration, sqlx::Error>
  {
  Ok(PushRegistration
    {
    id: row.i64("id")?,
    user_id: row.i64("user_id")?,
    vehicle_id: row.string("vehicle_id")?,
    app_id: row.string("app_id")?,
    push_type: row.string("push_type")?,
    key_type: row.string("key_type")?,
    token: row.string("token")?,
    active: row.flag("active")?,
    created_at: row.i64("created_at")?,
    updated_at: row.i64("updated_at")?,
    last_used_at: row.opt_i64("last_used_at")?,
    last_error: row.opt_string("last_error")?,
    verified: row.flag("verified")?,
    sid: row.opt_string("sid")?,
    api_key_id: row.opt_string("api_key_id")?,
    types: row.opt_string("types")?,
    name: row.opt_string("name")?,
    via: row.opt_string("via")?,
    reminded_at: row.opt_i64("reminded_at")?,
    })
  }

/// Reads one reminder-candidate row into an [`UnusedRegistration`].
fn unused_from(row: &impl ReadRow) -> Result<UnusedRegistration, sqlx::Error>
  {
  Ok(UnusedRegistration
    {
    registration: push_from(row)?,
    vehicle_name: row.opt_string("vehicle_name")?,
    })
  }

/// Reads a `command_audit` row into an [`AuditRecord`].
fn audit_from(row: &impl ReadRow) -> Result<AuditRecord, sqlx::Error>
  {
  Ok(AuditRecord
    {
    id: row.i64("id")?,
    created_at: row.i64("created_at")?,
    vehicle_id: row.string("vehicle_id")?,
    username: row.opt_string("username")?,
    interface: row.string("interface")?,
    text: row.string("text")?,
    code: row.opt_i64("code")?,
    params: row.opt_string("params")?,
    result: row.opt_i64("result")?,
    output: row.opt_string("output")?,
    command_id: row.opt_string("command_id")?,
    })
  }

/// Stage 5 / SPEC §8.4: the grant `perms` values. A grant gives read, with
/// or without the command right; anything else is refused.
fn grant_perms_ok(perms: &str) -> Result<(), StoreError>
  {
  if matches!(perms, "read" | "read,command")
    {
    Ok(())
    }
  else
    {
    Err(StoreError::Invalid("grant perms".to_string()))
    }
  }

/// Reads a `vehicle_grants` row into a [`Grant`].
fn grant_from(row: &impl ReadRow) -> Result<Grant, sqlx::Error>
  {
  Ok(Grant
    {
    id: row.string("id")?,
    vehicle_key: row.string("vehicle_key")?,
    grantee_id: row.i64("grantee_id")?,
    perms: row.string("perms")?,
    created_by: row.opt_i64("created_by")?,
    created_at: row.i64("created_at")?,
    expires_at: row.i64("expires_at")?,
    revoked_at: row.opt_i64("revoked_at")?,
    revoked_by: row.opt_i64("revoked_by")?,
    ticket_id: row.opt_i64("ticket_id")?,
    note: row.opt_string("note")?,
    })
  }

/// Reads a `vehicle_summaries` row into a [`ModuleSummary`].
fn summary_from(row: &impl ReadRow) -> Result<ModuleSummary, sqlx::Error>
  {
  Ok(ModuleSummary
    {
    id: row.i64("id")?,
    vehicle_key: row.string("vehicle_key")?,
    created_at: row.i64("created_at")?,
    source: row.string("source")?,
    username: row.opt_string("username")?,
    interface: row.opt_string("interface")?,
    output: row.string("output")?,
    })
  }

/// Reads a `vehicle_access_log` row into an [`AccessLogRow`].
fn access_from(row: &impl ReadRow) -> Result<AccessLogRow, sqlx::Error>
  {
  Ok(AccessLogRow
    {
    id: row.i64("id")?,
    vehicle_key: row.string("vehicle_key")?,
    actor_id: row.opt_i64("actor_id")?,
    actor_name: row.string("actor_name")?,
    actor_kind: row.string("actor_kind")?,
    grant_id: row.opt_string("grant_id")?,
    kind: row.string("kind")?,
    started_at: row.i64("started_at")?,
    last_at: row.i64("last_at")?,
    detail: row.opt_string("detail")?.unwrap_or_default(),
    command_id: row.opt_string("command_id")?,
    })
  }

/// Reads an `email_tokens` row into an [`EmailToken`].
fn email_from(row: &impl ReadRow) -> Result<EmailToken, sqlx::Error>
  {
  let purpose = row.string("purpose")?;
  Ok(EmailToken
    {
    id: row.i64("id")?,
    user_id: row.i64("user_id")?,
    purpose: EmailPurpose::parse(&purpose).map_err(|err| sqlx::Error::Decode(Box::new(err)))?,
    target_id: row.opt_i64("target_id")?,
    created_at: row.i64("created_at")?,
    expires_at: row.i64("expires_at")?,
    used_at: row.opt_i64("used_at")?,
    })
  }

/// Reads a `user_identities` row into an [`Identity`].
fn identity_from(row: &impl ReadRow) -> Result<Identity, sqlx::Error>
  {
  Ok(Identity
    {
    id: row.i64("id")?,
    user_id: row.i64("user_id")?,
    provider: row.string("provider")?,
    subject: row.string("subject")?,
    created_at: row.i64("created_at")?,
    })
  }

/// Reads a `user_passkeys` row into a [`Passkey`].
fn passkey_from(row: &impl ReadRow) -> Result<Passkey, sqlx::Error>
  {
  Ok(Passkey
    {
    id: row.string("id")?,
    user_id: row.i64("user_id")?,
    name: row.string("name")?,
    credential: row.bytes("credential")?,
    counter: row.i64("counter")?,
    created_at: row.i64("created_at")?,
    last_used_at: row.opt_i64("last_used_at")?,
    })
  }

/// Reads a `user_totp` row into a [`Totp`].
fn totp_from(row: &impl ReadRow) -> Result<Totp, sqlx::Error>
  {
  Ok(Totp
    {
    user_id: row.i64("user_id")?,
    secret_nonce: row.bytes("secret_nonce")?,
    secret_ciphertext: row.bytes("secret_ciphertext")?,
    enabled: row.flag("enabled")?,
    enabled_at: row.opt_i64("enabled_at")?,
    last_step: row.opt_i64("last_step")?,
    recovery_hashes: row.bytes("recovery_hashes")?,
    recovery_used: row.i64("recovery_used")?,
    })
  }
