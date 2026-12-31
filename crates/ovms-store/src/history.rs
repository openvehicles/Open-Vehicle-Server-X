// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HistoryStore. `none` accepts writes and returns no rows (SPEC section 7.5).

use crate::error::
  {
  map_db,
  StoreError,
  };
use crate::model::*;
use crate::open::
  {
  on_pool,
  Db,
  };
use crate::row::
  {
  Inserted,
  ReadRow,
  };

use std::collections::HashMap;
use std::time::Duration;

/// D30 (SPEC §7.5): what one expiry sweep did — the rows deleted and the
/// batch statements it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpirySweep
  {
  pub rows: u64,
  pub batches: u64,
  }

/// SPEC §7.5, §14: the row-cap sweep deletes at most this many rows per
/// statement, so one sweep never holds a long transaction.
pub const HISTORY_CAP_BATCH: u64 = 500;

/// Round A15: the rows one multi-row INSERT carries and the reads one
/// chunk SELECT covers. The writer batch is 50 rows; the utilisation flush
/// chunks its adds at this size (8,000 bound parameters stay far under the
/// 65,535 of MySQL and the 32,766 of SQLite).
const WRITE_CHUNK: usize = 1000;

/// Whether a store error is an InnoDB deadlock (MySQL error 1213, SQLSTATE
/// 40001): the one store failure the history write paths retry once.
pub fn is_deadlock(err: &StoreError) -> bool
  {
  match err
    {
    StoreError::Backend(text) => text.contains("1213") && text.contains("40001"),
    _ => false,
    }
  }

/// The jitter before the one deadlock retry: 50-200 ms from the clock's
/// sub-second nanos, so two retried writers do not meet again at once.
async fn deadlock_jitter()
  {
  let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.subsec_nanos()).unwrap_or(0);
  tokio::time::sleep(std::time::Duration::from_millis(50 + u64::from(nanos % 150))).await;
  }

/// One write with a single retry on deadlock (round A15). Two writers that
/// lock the same rows in the same order cannot deadlock, so one retry is
/// enough for the stragglers. The write is a closure that builds its
/// future fresh per attempt, and the future must be `Send`: the write
/// paths run inside spawned tasks.
async fn once_on_deadlock<F, Fut, T>(mut write: F) -> Result<T, StoreError>
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = Result<T, StoreError>> + Send,
  {
  match write().await
    {
    Err(err) if is_deadlock(&err) =>
      {
      deadlock_jitter().await;
      write().await
      }
    other => other,
    }
  }

/// The SQL of one multi-row INSERT of `rows` rows into `history_records`.
/// `subtype` is the SPEC §33.7 column; the utilisation writes bind null.
fn insert_rows_sql(rows: usize) -> String
  {
  let mut sql = String::from("INSERT INTO history_records (vehicle_id, vehicle_key, record_type, record_number, timestamp, lifetime, expires_at, data, subtype) VALUES ");
  for index in 0..rows
    {
    if index > 0
      {
      sql.push_str(", ");
      }
    sql.push_str("(?, ?, ?, ?, ?, ?, ?, ?, ?)");
    }
  sql
  }

/// One write chunk of an `append_batch`: a DELETE per distinct natural key,
/// then one multi-row INSERT, all in one transaction. The rows arrive
/// sorted by key, so two concurrent writers lock the index in the same
/// order; that removes the InnoDB deadlocks the per-row upserts met (round
/// A15). A deadlock is retried once.
async fn insert_chunk(db: &Db, chunk: &[(String, &NewHistory)]) -> Result<u64, StoreError>
  {
  if chunk.is_empty()
    {
    return Ok(0);
    }
  once_on_deadlock(|| insert_chunk_tx(db, chunk)).await
  }

/// The transaction [`insert_chunk`] runs: the per-key DELETEs, then the
/// multi-row INSERT, committed.
async fn insert_chunk_tx(db: &Db, chunk: &[(String, &NewHistory)]) -> Result<u64, StoreError>
  {
  on_pool!(db, pool,
    {
    let mut tx = pool.begin().await.map_err(map_db)?;
    let mut last_key = "";
    let mut last_type = "";
    let mut last_number = 0i64;
    let mut last_stamp = 0i64;
    for (key, record) in chunk
      {
      if key.as_str() == last_key && record.record_type == last_type && record.record_number == last_number && record.timestamp == last_stamp
        {
        continue;
        }
      last_key = key.as_str();
      last_type = &record.record_type;
      last_number = record.record_number;
      last_stamp = record.timestamp;
      sqlx::query("DELETE FROM history_records WHERE vehicle_key = ? AND record_type = ? AND record_number = ? AND timestamp = ?").bind(key).bind(&record.record_type).bind(record.record_number).bind(record.timestamp).execute(&mut *tx).await.map_err(map_db)?;
      }
    let sql = insert_rows_sql(chunk.len());
    let mut insert = sqlx::query(&sql);
    for (key, record) in chunk
      {
      insert = insert.bind(&record.vehicle_id).bind(key).bind(&record.record_type).bind(record.record_number).bind(record.timestamp).bind(record.lifetime).bind(record.expires_at).bind(&record.data).bind(&record.subtype);
      }
    let result = insert.execute(&mut *tx).await.map_err(map_db)?;
    tx.commit().await.map_err(map_db)?;
    Ok(result.rows_affected())
    })
  }

/// One add chunk of an `add_data_batch`: the current values read in one
/// SELECT outside the transaction (a SQLite transaction that reads first
/// and writes second cannot upgrade its lock), then a DELETE per key plus
/// one multi-row INSERT inside the transaction, keys in sorted order. The
/// INSERT carries every row the SELECT found for the chunk's keys — the
/// numbers the batch does not touch ride along unchanged — so the per-key
/// DELETE cannot drop a sibling row. A deadlock is retried once.
async fn add_chunk(db: &Db, chunk: &[(String, AddData)]) -> Result<(), StoreError>
  {
  if chunk.is_empty()
    {
    return Ok(());
    }
  let stamp = chunk[0].1.timestamp;
  let record_type = chunk[0].1.record_type.as_str();
  // The chunk's distinct keys, in sort order.
  let mut keys: Vec<&str> = Vec::new();
  let mut last = "";
  for (key, _) in chunk
    {
    if key.as_str() != last
      {
      last = key.as_str();
      keys.push(key.as_str());
      }
    }
  let select = format!("SELECT vehicle_id, vehicle_key, record_number, data, lifetime, expires_at FROM history_records WHERE vehicle_key IN ({}) AND record_type = ? AND timestamp = ?", vec!["?"; keys.len()].join(", "));
  // What the keys hold today: per key, its rows as they stand.
  let mut existing: HashMap<String, Vec<Held>> = on_pool!(db, pool,
    {
    let mut query = sqlx::query(&select);
    for key in &keys
      {
      query = query.bind(key);
      }
    query = query.bind(record_type).bind(stamp);
    let rows = query.fetch_all(pool).await.map_err(map_db)?;
    let mut held: HashMap<String, Vec<Held>> = HashMap::new();
    for row in rows.iter()
      {
      let key = row.string("vehicle_key").map_err(map_db)?;
      held.entry(key).or_default().push(Held
        {
        number: row.i64("record_number").map_err(map_db)?,
        vehicle_id: row.string("vehicle_id").map_err(map_db)?,
        data: row.string("data").map_err(map_db)?,
        lifetime: row.i64("lifetime").map_err(map_db)?,
        expires_at: row.i64("expires_at").map_err(map_db)?,
        });
      }
    Ok(held)
    })?;
  // The write set: per key, the rows it keeps — the batch's numbers with
  // their add summed in (a value that is not a number counts as 0, as
  // MySQL's coercion of a non-numeric `h_data` does, SPEC §7.5), the
  // others as they stand.
  let mut written: Vec<ToWrite> = Vec::new();
  for key in keys.iter().copied()
    {
    let mut rows: std::collections::BTreeMap<i64, Held> = existing.remove(key).unwrap_or_default().into_iter().map(|held| (held.number, held)).collect();
    for (_, row) in chunk.iter().filter(|(row_key, _)| row_key.as_str() == key)
      {
      let current = rows.get(&row.record_number).map_or(0, |held| held.data.trim().parse::<i64>().unwrap_or(0));
      rows.insert(row.record_number, Held
        {
        number: row.record_number,
        vehicle_id: row.vehicle_id.clone(),
        data: current.saturating_add(row.addend).to_string(),
        lifetime: row.expires_at.saturating_sub(row.timestamp),
        expires_at: row.expires_at,
        });
      }
    for (_, held) in rows
      {
      written.push(ToWrite
        {
        key: key.to_string(),
        vehicle_id: held.vehicle_id,
        number: held.number,
        timestamp: stamp,
        lifetime: held.lifetime,
        expires_at: held.expires_at,
        data: held.data,
        });
      }
    }
  once_on_deadlock(|| add_chunk_tx(db, &written, record_type, stamp)).await
  }

/// One row a chunk's keys already hold, as the read saw it (round A15).
struct Held
  {
  number: i64,
  vehicle_id: String,
  data: String,
  lifetime: i64,
  expires_at: i64,
  }

/// One row a chunk writes (round A15).
struct ToWrite
  {
  key: String,
  vehicle_id: String,
  number: i64,
  timestamp: i64,
  lifetime: i64,
  expires_at: i64,
  data: String,
  }

/// The transaction of one add chunk: a DELETE per key, then one multi-row
/// INSERT of the write set (round A15).
async fn add_chunk_tx(db: &Db, written: &[ToWrite], record_type: &str, stamp: i64) -> Result<(), StoreError>
  {
  on_pool!(db, pool,
    {
    let mut tx = pool.begin().await.map_err(map_db)?;
    let mut last = "";
    for row in written
      {
      if row.key.as_str() == last
        {
        continue;
        }
      last = row.key.as_str();
      sqlx::query("DELETE FROM history_records WHERE vehicle_key = ? AND record_type = ? AND timestamp = ?").bind(&row.key).bind(record_type).bind(stamp).execute(&mut *tx).await.map_err(map_db)?;
      }
    let sql = insert_rows_sql(written.len());
    let mut insert = sqlx::query(&sql);
    for row in written
      {
      insert = insert.bind(&row.vehicle_id).bind(&row.key).bind(record_type).bind(row.number).bind(row.timestamp).bind(row.lifetime).bind(row.expires_at).bind(&row.data).bind(Option::<String>::None);
      }
    insert.execute(&mut *tx).await.map_err(map_db)?;
    tx.commit().await.map_err(map_db)?;
    Ok(())
    })
  }

/// One history row upsert body: DELETE the key's rows, then INSERT. The
/// table has no unique key on (vehicle, type, number, timestamp), so the
/// replace is the delete plus the insert inside the caller's transaction;
/// it returns the new row id. The `on_pool!` arms type-check the body per
/// engine, so the macro is expanded once per engine, like [`on_pool`].
macro_rules! replace_or_insert
  {
  ($tx:expr, $key:expr, $record:expr) =>
    {
    {
    sqlx::query("DELETE FROM history_records WHERE vehicle_key = ? AND record_type = ? AND record_number = ? AND timestamp = ?").bind($key).bind(&$record.record_type).bind($record.record_number).bind($record.timestamp).execute(&mut *$tx).await.map_err(map_db)?;
    let result = sqlx::query("INSERT INTO history_records (vehicle_id, vehicle_key, record_type, record_number, timestamp, lifetime, expires_at, data, subtype) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)").bind(&$record.vehicle_id).bind($key).bind(&$record.record_type).bind($record.record_number).bind($record.timestamp).bind($record.lifetime).bind($record.expires_at).bind(&$record.data).bind(&$record.subtype).execute(&mut *$tx).await.map_err(map_db)?;
    result.inserted()?
    }
    };
  }
#[derive(Clone)]
pub struct HistoryStore
  {
  db: Option<Db>,
  }

impl HistoryStore
  {
  /// A store with no backend: reads answer empty, writes do nothing
  /// (SPEC §7.5 `history = "none"`).
  pub fn none() -> Self
    {
    Self
      {
      db: None,
      }
    }

  /// A history backend is configured. `none` answers reads from memory
  /// (SPEC §26.14) and writes nothing.
  pub fn enabled(&self) -> bool
    {
    self.db.is_some()
    }

  /// Opens the history store with the engine-default pool size and runs
  /// its migrations.
  pub async fn connect(engine: Engine, url: &str, password_file: &str) -> Result<(Self, StoreInfo), StoreError>
    {
    Self::connect_max(engine, url, password_file, 0).await
    }

  /// `max_connections` is the pool size; `0` means the engine default
  /// (SPEC §12, §14). The MySQL sessions run on READ COMMITTED (round A15).
  pub async fn connect_max(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Self, StoreInfo), StoreError>
    {
    let (db, info) = crate::open::connect_max_read_committed(engine, url, password_file, max_connections, true).await?;
    crate::open::migrate_history(&db).await?;
    Ok((Self
      {
      db: Some(db),
      }, info))
    }

  /// SPEC §14, decision D32: the same, with the pool acquire timeout
  /// `[limits] db_acquire_seconds` (read once at startup, with the pools).
  pub async fn connect_max_acquire(engine: Engine, url: &str, password_file: &str, max_connections: u32, acquire_seconds: u64) -> Result<(Self, StoreInfo), StoreError>
    {
    let acquire = std::time::Duration::from_secs(acquire_seconds.max(1));
    let (db, info) = crate::open::connect_max_acquire(engine, url, password_file, max_connections, true, acquire).await?;
    crate::open::migrate_history(&db).await?;
    Ok((Self
      {
      db: Some(db),
      }, info))
    }

  /// A dry run of `import-perl` (SPEC §18) connects without running the
  /// migrations and asks through [`Self::migrations_pending`] what it would
  /// run; a store that reads unmigrated reads as empty.
  pub async fn connect_unmigrated(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Self, StoreInfo), StoreError>
    {
    let (db, info) = crate::open::connect_max(engine, url, password_file, max_connections).await?;
    Ok((Self
      {
      db: Some(db),
      }, info))
    }

  /// Whether the history migrations still have something to apply.
  pub async fn migrations_pending(&self) -> Result<bool, StoreError>
    {
    match &self.db
      {
      None => Ok(false),
      Some(db) => crate::open::history_migrations_pending(db).await,
      }
    }

  /// Runs the history migrations now (the connect helpers do this by
  /// default); a `none` store has nothing to run.
  pub async fn migrate(&self) -> Result<(), StoreError>
    {
    match &self.db
      {
      Some(db) => crate::open::migrate_history(db).await,
      None => Ok(()),
      }
    }

  /// Closes the connection pool; a `none` store has none.
  pub async fn close(&self)
    {
    match &self.db
      {
      Some(crate::open::Db::Sqlite(pool)) => pool.close().await,
      Some(crate::open::Db::Mysql(pool)) => pool.close().await,
      None => {}
      }
    }

  /// SPEC §7.5: a second write with the same key (vehicle, record type,
  /// record number, timestamp) replaces `data` and the expiry, as Perl's
  /// `DbSaveHistorical` upsert does (`DbDBI.pm:404-419`,
  /// `ON DUPLICATE KEY UPDATE`). The table has no unique key on these four
  /// columns, so the replace is a DELETE of the key's rows followed by the
  /// INSERT, in one transaction.
  pub async fn append(&self, record: &NewHistory) -> Result<Option<HistoryRecord>, StoreError>
    {
    let Some(db) = &self.db
      else
      {
      return Ok(None);
      };
    Self::validate_new(record)?;
    let key = canonical("vehicle", &record.vehicle_id)?;
    let id = on_pool!(db, pool,
      {
      let mut tx = pool.begin().await.map_err(map_db)?;
      let id = replace_or_insert!(tx, &key, record);
      tx.commit().await.map_err(map_db)?;
      Ok(id)
      })?;
    self.by_row(id).await.map(Some)
    }

  /// The checks a history record must pass before a row is stored. The
  /// write queue runs them at enqueue, so one bad record cannot fail a
  /// whole writer batch (SPEC §7.5).
  pub fn validate_new(record: &NewHistory) -> Result<(), StoreError>
    {
    if record.data.len() > 65_535
      {
      return Err(StoreError::Invalid("history data".to_string()));
      }
    canonical("vehicle", &record.vehicle_id)?;
    bounded("record type", &record.record_type, 64, false)?;
    if record.record_type.contains(',')
      {
      return Err(StoreError::Invalid("record type".to_string()));
      }
    Ok(())
    }

  /// SPEC §7.5: the writer task inserts up to 50 rows in one transaction.
  /// Each row replaces the row of its key, like [`Self::append`]. The rows
  /// are written sorted by the natural key, one DELETE per key and one
  /// multi-row INSERT per chunk (round A15), so concurrent writers lock in
  /// one order and a batch costs a handful of round trips, not two
  /// statements per row. Records that share a key merge, the later one
  /// winning, as a row-at-a-time upsert would leave it. The count of
  /// stored rows comes back; the caller does not read them.
  pub async fn append_batch(&self, records: &[NewHistory]) -> Result<u64, StoreError>
    {
    let Some(db) = &self.db
      else
      {
      return Ok(0);
      };
    for record in records
      {
      Self::validate_new(record)?;
      }
    // One row per natural key, the later record of a run winning (SPEC
    // §7.5: a second write with the same key replaces `data` and the
    // expiry). The stable sort keeps each run in arrival order.
    let mut keyed: Vec<(String, &NewHistory)> = Vec::with_capacity(records.len());
    for record in records
      {
      keyed.push((canonical("vehicle", &record.vehicle_id)?, record));
      }
    keyed.sort_by(|(key_a, record_a), (key_b, record_b)|
      (key_a, &record_a.record_type, record_a.record_number, record_a.timestamp).cmp(&(key_b, &record_b.record_type, record_b.record_number, record_b.timestamp)));
    keyed.dedup_by(|later, earlier|
      {
      let same = earlier.0 == later.0 && earlier.1.record_type == later.1.record_type && earlier.1.record_number == later.1.record_number && earlier.1.timestamp == later.1.timestamp;
      if same
        {
        earlier.1 = later.1;
        }
      same
      });
    let mut stored = 0u64;
    for chunk in keyed.chunks(WRITE_CHUNK)
      {
      stored += insert_chunk(db, chunk).await?;
      }
    Ok(stored)
    }

  /// SPEC §7.5: the `*-OVM-Utilisation` flush adds to the day's row
  /// instead of replacing it, as Perl's `DbSaveHistoricalNumeric` upsert
  /// does (`DbDBI.pm:395-402`, `h_data = h_data + ?`). `data` is TEXT on
  /// both engines, so the current value is read, summed here in the
  /// integer domain and rewritten; a value that is not a number counts as
  /// 0, which is what MySQL's coercion of a non-numeric `h_data` does.
  pub async fn add_data(&self, vehicle_id: &str, record_type: &str, record_number: i64, timestamp: i64, expires_at: i64, addend: i64) -> Result<(), StoreError>
    {
    self.add_data_batch(&[AddData
      {
      vehicle_id: vehicle_id.to_string(),
      record_type: record_type.to_string(),
      record_number,
      timestamp,
      expires_at,
      addend,
      }]).await
    }

  /// Round A15: a whole flush's adds in batched writes. The rows are
  /// sorted by (timestamp, type, key, number), grouped per timestamp and
  /// type, and each group is written in chunks of [`WRITE_CHUNK`] rows:
  /// one SELECT of the current values, then one transaction of a DELETE
  /// per key plus one multi-row INSERT. A minute that made 24,000
  /// single-row read-modify-write transactions (one pool connection busy
  /// all minute, deadlocks against the record writer) becomes a few dozen
  /// short ones, with the same per-day sums as the row-at-a-time path.
  pub async fn add_data_batch(&self, rows: &[AddData]) -> Result<(), StoreError>
    {
    let Some(db) = &self.db
      else
      {
      return Ok(());
      };
    for row in rows
      {
      bounded("record type", &row.record_type, 64, false)?;
      if row.record_type.contains(',')
        {
        return Err(StoreError::Invalid("record type".to_string()));
        }
      }
    // One row per natural key, the addends of a run summed: two adds of
    // one key are one add of the sum, as Perl's minute of counters is
    // (`DbDBI.pm:110-137`). The stable sort keeps each run in arrival
    // order.
    let mut keyed: Vec<(String, AddData)> = Vec::with_capacity(rows.len());
    for row in rows
      {
      keyed.push((canonical("vehicle", &row.vehicle_id)?, row.clone()));
      }
    keyed.sort_by(|(key_a, row_a), (key_b, row_b)|
      (row_a.timestamp, &row_a.record_type, key_a, row_a.record_number).cmp(&(row_b.timestamp, &row_b.record_type, key_b, row_b.record_number)));
    keyed.dedup_by(|later, earlier|
      {
      let same = earlier.0 == later.0 && earlier.1.record_type == later.1.record_type && earlier.1.record_number == later.1.record_number && earlier.1.timestamp == later.1.timestamp;
      if same
        {
        earlier.1.vehicle_id = later.1.vehicle_id.clone();
        earlier.1.expires_at = later.1.expires_at;
        earlier.1.addend = earlier.1.addend.saturating_add(later.1.addend);
        }
      same
      });
    // The rows of one timestamp and type share the SELECT and the DELETEs.
    // A chunk takes whole keys: a key split across two chunks would see
    // the later chunk's per-key DELETE erase the earlier chunk's inserts.
    // The BTreeMap order is the (timestamp, type, key, number) order.
    let mut start = 0usize;
    while start < keyed.len()
      {
      let stamp = keyed[start].1.timestamp;
      let kind = keyed[start].1.record_type.as_str();
      let mut end = start + 1;
      while end < keyed.len() && keyed[end].1.timestamp == stamp && keyed[end].1.record_type == kind
        {
        end += 1;
        }
      let mut chunk_start = start;
      while chunk_start < end
        {
        let mut chunk_end = chunk_start;
        while chunk_end < end
          {
          // The next key's rows (they are consecutive in the sort order).
          let key = keyed[chunk_end].0.as_str();
          let mut key_end = chunk_end;
          while key_end < end && keyed[key_end].0.as_str() == key
            {
            key_end += 1;
            }
          // A chunk closes before it grows past WRITE_CHUNK rows; one
          // key alone is always taken, whatever its size.
          if chunk_end > chunk_start && key_end - chunk_start > WRITE_CHUNK
            {
            break;
            }
          chunk_end = key_end;
          }
        add_chunk(db, &keyed[chunk_start..chunk_end]).await?;
        chunk_start = chunk_end;
        }
      start = end;
      }
    Ok(())
    }

  /// The vehicle's history, oldest first, up to the filter's limit.
  pub async fn query(&self, filter: &HistoryFilter) -> Result<Vec<HistoryRecord>, StoreError>
    {
    self.query_ordered(filter, false).await
    }

  /// The newest `limit` rows, oldest of that window first.
  pub async fn query_newest(&self, filter: &HistoryFilter) -> Result<Vec<HistoryRecord>, StoreError>
    {
    let mut rows = self.query_ordered(filter, true).await?;
    rows.reverse();
    Ok(rows)
    }

  /// Newest first, paged: `after` is the last row of the previous page.
  pub async fn query_newest_first(&self, filter: &HistoryFilter) -> Result<Vec<HistoryRecord>, StoreError>
    {
    self.query_ordered(filter, true).await
    }

  /// One direction of the history read: the filters, the keyset cursor and
  /// the order are built here, so both orderings run the same binds.
  async fn query_ordered(&self, filter: &HistoryFilter, newest: bool) -> Result<Vec<HistoryRecord>, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(Vec::new());
      };
    let key = canonical("vehicle", &filter.vehicle_id)?;
    let limit = filter.limit.clamp(1, HISTORY_QUERY_LIMIT);
    let mut sql = String::from("SELECT id, vehicle_id, record_type, record_number, timestamp, lifetime, expires_at, data, subtype FROM history_records WHERE vehicle_key = ? AND expires_at > ?");
    if filter.record_type.is_some()
      {
      sql.push_str(" AND record_type = ?");
      }
    if filter.from.is_some()
      {
      sql.push_str(" AND timestamp >= ?");
      }
    if filter.to.is_some()
      {
      sql.push_str(" AND timestamp <= ?");
      }
    if filter.after.is_some()
      {
      // Newest first walks the keyset downwards: `after` is then the last row
      // of the previous page and the next page holds the rows below it.
      if newest
        {
        sql.push_str(" AND (timestamp < ? OR (timestamp = ? AND (record_number < ? OR (record_number = ? AND id < ?))))");
        }
      else
        {
        sql.push_str(" AND (timestamp > ? OR (timestamp = ? AND (record_number > ? OR (record_number = ? AND id > ?))))");
        }
      }
    // SPEC §26.14: the notification list filters. `LOWER` is the
    // case-insensitive match both engines share; the escape makes `%` and
    // `_` in the caller's text literal. The letter is a prefix match on the
    // stored `<letter>,` shape, which needs no escape.
    let data_pattern = filter.data_contains.as_deref().map(like_contains);
    if data_pattern.is_some()
      {
      sql.push_str(" AND LOWER(data) LIKE ? ESCAPE '!'");
      }
    let letter_prefix = filter.data_letter.map(|letter| format!("{letter},%"));
    if letter_prefix.is_some()
      {
      sql.push_str(" AND data LIKE ? ESCAPE '!'");
      }
    // SPEC §7.5, §30 D2, §31 L13: the owner-facing floor. A row written
    // before the current vehicle row's `created_at` belongs to an earlier
    // owner of the same vehicle id.
    if filter.since.is_some()
      {
      sql.push_str(" AND timestamp >= ?");
      }
    if newest
      {
      sql.push_str(" ORDER BY timestamp DESC, record_number DESC, id DESC LIMIT ?");
      }
    else
      {
      sql.push_str(" ORDER BY timestamp ASC, record_number ASC, id ASC LIMIT ?");
      }
    on_pool!(db, pool,
      {
      let mut query = sqlx::query(&sql).bind(&key).bind(filter.now);
      if let Some(record_type) = &filter.record_type
        {
        query = query.bind(record_type);
        }
      if let Some(from) = filter.from
        {
        query = query.bind(from);
        }
      if let Some(to) = filter.to
        {
        query = query.bind(to);
        }
      if let Some((timestamp, record_number, id)) = filter.after
        {
        query = query.bind(timestamp).bind(timestamp).bind(record_number).bind(record_number).bind(id);
        }
      if let Some(pattern) = &data_pattern
        {
        query = query.bind(pattern);
        }
      if let Some(prefix) = &letter_prefix
        {
        query = query.bind(prefix);
        }
      if let Some(since) = filter.since
        {
        query = query.bind(since);
        }
      let rows = query.bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| history_from(row).map_err(map_db)).collect()
      })
    }

  /// One summary row per record type: count, oldest and newest timestamp.
  pub async fn summary(&self, vehicle_id: &str, now: i64) -> Result<Vec<HistoryTypeSummary>, StoreError>
    {
    self.summary_since(vehicle_id, now, None).await
    }

  /// As [`Self::summary`], with the D2 floor (SPEC §7.5, §31 L13): `since`
  /// is the current vehicle row's `created_at`, and rows written before it
  /// are not counted. `None` keeps every row.
  pub async fn summary_since(&self, vehicle_id: &str, now: i64, since: Option<i64>) -> Result<Vec<HistoryTypeSummary>, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(Vec::new());
      };
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(db, pool,
      {
      let rows = match since
        {
        Some(since) => sqlx::query("SELECT record_type, CAST(COUNT(*) AS SIGNED) AS count, MIN(timestamp) AS oldest, MAX(timestamp) AS newest FROM history_records WHERE vehicle_key = ? AND expires_at > ? AND timestamp >= ? GROUP BY record_type ORDER BY record_type").bind(&key).bind(now).bind(since).fetch_all(pool).await.map_err(map_db)?,
        None => sqlx::query("SELECT record_type, CAST(COUNT(*) AS SIGNED) AS count, MIN(timestamp) AS oldest, MAX(timestamp) AS newest FROM history_records WHERE vehicle_key = ? AND expires_at > ? GROUP BY record_type ORDER BY record_type").bind(&key).bind(now).fetch_all(pool).await.map_err(map_db)?,
        };
      rows.iter().map(|row| Ok(HistoryTypeSummary
        {
        record_type: row.string("record_type").map_err(map_db)?,
        count: row.i64("count").map_err(map_db)?,
        oldest: row.i64("oldest").map_err(map_db)?,
        newest: row.i64("newest").map_err(map_db)?,
        })).collect()
      })
    }

  /// Deletes every expired row in one statement (the unbatched form
  /// `delete_expired_batch` falls back to); returns the count.
  pub async fn delete_expired(&self, now: i64) -> Result<u64, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(0);
      };
    on_pool!(db, pool,
      {
      let result = sqlx::query("DELETE FROM history_records WHERE expires_at <= ?").bind(now).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// D30 (SPEC §7.5): one bounded batch of the hourly expiry sweep, so one
  /// statement never holds a long write transaction. SQLite takes the
  /// rowids first (its DELETE has no LIMIT); MySQL/MariaDB spells the
  /// limit on the DELETE. Returns the rows this batch deleted.
  pub async fn delete_expired_batch(&self, now: i64, batch: u64) -> Result<u64, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(0);
      };
    if batch == 0
      {
      return self.delete_expired(now).await;
      }
    let limit = i64::try_from(batch).unwrap_or(i64::MAX);
    on_pool!(db, pool,
      {
      let result = match db
        {
        Db::Sqlite(_) =>
          {
          let sql = "DELETE FROM history_records WHERE rowid IN (SELECT rowid FROM history_records WHERE expires_at <= ? LIMIT ?)";
          sqlx::query(sql).bind(now).bind(limit).execute(pool).await.map_err(map_db)?
          }
        Db::Mysql(_) =>
          {
          let sql = "DELETE FROM history_records WHERE expires_at <= ? LIMIT ?";
          sqlx::query(sql).bind(now).bind(limit).execute(pool).await.map_err(map_db)?
          }
        };
      Ok(result.rows_affected())
      })
    }

  /// D30 (SPEC §7.5): the whole expiry sweep in batches of `batch_rows`
  /// with `pause_ms` between two batches that had to keep going. Returns
  /// the rows deleted and the number of batch statements run, so the
  /// tests can prove the sweep never ran as one unbatched DELETE.
  pub async fn delete_expired_in_batches(&self, now: i64, batch_rows: u64, pause_ms: u64) -> Result<ExpirySweep, StoreError>
    {
    let pause = Duration::from_millis(pause_ms.min(60_000));
    let mut rows = 0u64;
    let mut batches = 0u64;
    loop
      {
      let deleted = self.delete_expired_batch(now, batch_rows).await?;
      rows += deleted;
      batches += 1;
      let batch = batch_rows.max(1);
      if deleted < batch
        {
        return Ok(ExpirySweep
          {
          rows,
          batches,
          });
        }
      if pause > Duration::ZERO
        {
        tokio::time::sleep(pause).await;
        }
      }
    }

  /// SPEC §7.5, §14: keep at most `cap` rows per vehicle, the oldest deleted
  /// first (by `timestamp`, then `id`). `0` means no cap. The sweep runs
  /// bounded batches of at most `batch` rows per statement, so one sweep
  /// never holds a long transaction. Returns the rows deleted.
  pub async fn cap_rows(&self, cap: u64, batch: u64) -> Result<u64, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(0);
      };
    if cap == 0 || batch == 0
      {
      return Ok(0);
      }
    let cap = i64::try_from(cap).unwrap_or(i64::MAX);
    let batch = i64::try_from(batch).unwrap_or(i64::MAX);
    let mut deleted = 0u64;
    // Review SCL-03: the sweep never runs one full-table GROUP BY. The
    // pages walk `history_lookup` (vehicle_key first) through a cursor, so
    // one statement counts the rows of at most 64 vehicles and the next
    // page starts after the last key seen.
    let mut cursor = String::new();
    loop
      {
      // The vehicles of one page in key order, with their row counts.
      let over: Vec<(String, i64)> = on_pool!(db, pool,
        {
        let rows = sqlx::query("SELECT vehicle_key, CAST(COUNT(*) AS SIGNED) AS extra FROM history_records WHERE vehicle_key > ? GROUP BY vehicle_key HAVING extra > ? ORDER BY vehicle_key LIMIT 64").bind(&cursor).bind(cap).fetch_all(pool).await.map_err(map_db)?;
        rows.iter().map(|row| Ok::<(String, i64), StoreError>((row.string("vehicle_key").map_err(map_db)?, row.i64("extra").map_err(map_db)?))).collect::<Result<Vec<_>, StoreError>>()
        })?;
      if over.is_empty()
        {
        return Ok(deleted);
        }
      cursor = over.last().expect("checked non-empty").0.clone();
      let mut progressed = false;
      for (key, extra) in over
        {
        let mut extra = extra - cap;
        while extra > 0
          {
          let take = extra.min(batch);
          let ids: Vec<i64> = on_pool!(db, pool,
            {
            let rows = sqlx::query("SELECT id FROM history_records WHERE vehicle_key = ? ORDER BY timestamp ASC, id ASC LIMIT ?").bind(&key).bind(take).fetch_all(pool).await.map_err(map_db)?;
            rows.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, StoreError>>()
            })?;
          if ids.is_empty()
            {
            break;
            }
          let list = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
          let sql = format!("DELETE FROM history_records WHERE id IN ({list})");
          let removed = on_pool!(db, pool,
            {
            let result = sqlx::query(&sql).execute(pool).await.map_err(map_db)?;
            Ok(result.rows_affected())
            })?;
          deleted += removed;
          extra -= ids.len() as i64;
          progressed = true;
          }
        }
      if !progressed
        {
        return Ok(deleted);
        }
      }
    }

  /// Removes every history row of one vehicle; returns the count.
  pub async fn delete_vehicle(&self, vehicle_id: &str) -> Result<u64, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Ok(0);
      };
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(db, pool,
      {
      let result = sqlx::query("DELETE FROM history_records WHERE vehicle_key = ?").bind(&key).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// The row with the natural key (vehicle, `record_type`, `record_number`,
  /// `timestamp`), or `None`. `import-perl` (SPEC §18) asks it before each
  /// history insert; the table has no unique key on these columns.
  pub async fn find_key(&self, vehicle_id: &str, record_type: &str, record_number: i64, timestamp: i64) -> Result<Option<HistoryRecord>, StoreError>
    {
    let Some(db) = &self.db
      else
      {
      return Ok(None);
      };
    let key = canonical("vehicle", vehicle_id)?;
    on_pool!(db, pool,
      {
      let row = sqlx::query("SELECT id, vehicle_id, record_type, record_number, timestamp, lifetime, expires_at, data, subtype FROM history_records WHERE vehicle_key = ? AND record_type = ? AND record_number = ? AND timestamp = ? LIMIT 1").bind(&key).bind(record_type).bind(record_number).bind(timestamp).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => history_from(&row).map(Some).map_err(map_db),
        None => Ok(None),
        }
      })
    }

  /// Re-reads one history row by id (the tail of an insert); `NotFound`
  /// on a `none` store.
  async fn by_row(&self, id: i64) -> Result<HistoryRecord, StoreError>
    {
    let Some(db) = &self.db
    else
      {
      return Err(StoreError::NotFound);
      };
    on_pool!(db, pool,
      {
      let row = sqlx::query("SELECT id, vehicle_id, record_type, record_number, timestamp, lifetime, expires_at, data, subtype FROM history_records WHERE id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      history_from(&row).map_err(map_db)
      })
    }
  }

/// `text` as a case-insensitive `LIKE` substring (SPEC §26.14). `%`, `_`
/// and the escape character are literal, and both engines take
/// `ESCAPE '!'`.
fn like_contains(text: &str) -> String
  {
  let mut out = String::from("%");
  for ch in text.to_lowercase().chars()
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

/// Reads a `history_records` row into a [`HistoryRecord`].
fn history_from(row: &impl ReadRow) -> Result<HistoryRecord, sqlx::Error>
  {
  Ok(HistoryRecord
    {
    id: row.i64("id")?,
    vehicle_id: row.string("vehicle_id")?,
    record_type: row.string("record_type")?,
    record_number: row.i64("record_number")?,
    timestamp: row.i64("timestamp")?,
    lifetime: row.i64("lifetime")?,
    expires_at: row.i64("expires_at")?,
    data: row.string("data")?,
    subtype: row.opt_string("subtype")?,
    })
  }
#[cfg(test)]
mod tests
  {
  use super::*;

  use std::sync::Arc;

  /// Round A15: the retry fires exactly on an InnoDB deadlock (1213,
  /// 40001), once, and never on another backend failure.
  #[tokio::test]
  async fn a_deadlock_is_retried_once_and_nothing_else_is()
    {
    assert!(is_deadlock(&StoreError::Backend("error returned from database: 1213 (40001): Deadlock found when trying to get lock; try restarting transaction".to_string())));
    assert!(!is_deadlock(&StoreError::Backend("1205 (HY000): Lock wait timeout exceeded".to_string())));
    assert!(!is_deadlock(&StoreError::NotFound));
    let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = attempts.clone();
    let written = once_on_deadlock(move ||
      {
      let counter = counter.clone();
      async move
        {
        let attempt = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if attempt == 1
          {
          return Err(StoreError::Backend("error returned from database: 1213 (40001): Deadlock found when trying to get lock; try restarting transaction".to_string()));
          }
        Ok(7u32)
        }
      }).await;
    assert!(matches!(written, Ok(7)), "{written:?}");
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2, "one retry");
    let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = attempts.clone();
    let refused = once_on_deadlock(move ||
      {
      let counter = counter.clone();
      async move
        {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err::<u32, _>(StoreError::Backend("1205 (HY000): Lock wait timeout exceeded".to_string()))
        }
      }).await;
    assert!(refused.is_err());
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1, "no retry for another failure");
    }
  }
