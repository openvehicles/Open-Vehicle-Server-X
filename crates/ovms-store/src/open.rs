// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Open a pool, check the server version, and run the embedded migrations.
//! The MySQL password is read from a file and set on the connect options.
//! It is never placed in a URL.

use std::fs;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::time::Duration;

use sqlx::mysql::MySqlSslMode;
use sqlx::sqlite::
  {
  SqliteJournalMode,
  SqliteSynchronous,
  };

use crate::error::
  {
  map_db,
  StoreError,
  };
use crate::model::
  {
  Engine,
  SqlitePragmas,
  StoreInfo,
  };

/// `0` means the engine default: 8 connections for sqlite, 32 for mysql
/// (SPEC §12, §14).
pub fn pool_max(configured: u32, engine: Engine) -> u32
  {
  if configured == 0
    {
    return match engine
      {
      Engine::Sqlite => 8,
      Engine::Mysql => 32,
      };
    }
  configured
  }

#[derive(Clone)]
pub(crate) enum Db
  {
  Sqlite(sqlx::SqlitePool),
  Mysql(sqlx::MySqlPool),
  }

/// Opens a pool with the engine-default or configured size.
pub(crate) async fn connect_max(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Db, StoreInfo), StoreError>
  {
  connect_max_read_committed(engine, url, password_file, max_connections, false).await
  }

/// Round A15: the same, with the MySQL sessions on READ COMMITTED. The
/// history writers' concurrent DELETE + INSERT batches met InnoDB's
/// next-key (gap) locks on the shared `history_lookup` index — neighbours
/// of one vehicle's rows sit in the range of the next vehicle's — and
/// deadlocked by the hundreds during a full ramp; READ COMMITTED locks
/// only the matching rows, so batches of disjoint keys cannot cycle.
/// Records of one key reach one writer (the server shards by vehicle), so
/// the replace stays serialized.
pub(crate) async fn connect_max_read_committed(engine: Engine, url: &str, password_file: &str, max_connections: u32, read_committed: bool) -> Result<(Db, StoreInfo), StoreError>
  {
  connect_full(engine, url, password_file, max_connections, read_committed, sqlx_pool_acquire_default()).await
  }

/// SPEC §14, decision D32: the pool acquire timeout, `[limits]
/// db_acquire_seconds` (default 5 s; sqlx's default was 30 s, so a
/// saturated pool parked each request that long). Read once at startup,
/// with the pools; a reload that changes it is refused.
pub(crate) async fn connect_max_acquire(engine: Engine, url: &str, password_file: &str, max_connections: u32, read_committed: bool, acquire: Duration) -> Result<(Db, StoreInfo), StoreError>
  {
  connect_full(engine, url, password_file, max_connections, read_committed, acquire).await
  }

/// sqlx's own pool acquire timeout, what the pools ran on before D32.
fn sqlx_pool_acquire_default() -> Duration
  {
  Duration::from_secs(30)
  }

/// The engine dispatch every connect helper funnels into.
async fn connect_full(engine: Engine, url: &str, password_file: &str, max_connections: u32, read_committed: bool, acquire: Duration) -> Result<(Db, StoreInfo), StoreError>
  {
  match engine
    {
    Engine::Sqlite => connect_sqlite(url, max_connections, acquire).await,
    Engine::Mysql => connect_mysql(url, password_file, max_connections, read_committed, acquire).await,
    }
  }

/// Runs one body against either pool type, so a statement set is written
/// once and type-checked per engine.
macro_rules! on_pool
  {
  ($db:expr, $pool:ident, $body:block) =>
    {
    {
    #[allow(clippy::match_same_arms)]
    match $db
      {
      $crate::open::Db::Sqlite($pool) => $body,
      $crate::open::Db::Mysql($pool) => $body,
      }
    }
    };
  }
pub(crate) use on_pool;

/// The boundary between the two migration sets in a shared
/// `_sqlx_migrations` table (SPEC §10): core versions run 1 up to this,
/// history versions from 1001 up. A store's pending check reads only its
/// own range, so a shared database's history rows cannot make core
/// migrations look applied (round I-2).
pub const CORE_HISTORY_BOUNDARY: i64 = 1000;

/// Which half of `_sqlx_migrations` a pending check reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Range
  {
  Core,
  History,
  }

impl Range
  {
  /// The SQL comparison that selects this half of the shared migration table.
  fn clause(self) -> &'static str
    {
    match self
      {
      Range::Core => "<",
      Range::History => ">=",
      }
    }
  }

/// sqlx 0.8 stores every migration in `_sqlx_migrations` and has no
/// `set_table_name`. History files use versions from 1001 upward.
/// `ignore_missing` lets the other set's rows sit in a shared database.
pub(crate) async fn migrate_core(db: &Db) -> Result<(), StoreError>
  {
  match db
    {
    Db::Sqlite(pool) =>
      {
      let mut migrator = sqlx::migrate!("migrations/core/sqlite");
      migrator.set_ignore_missing(true);
      migrator.run(pool).await.map_err(|err| StoreError::Backend(err.to_string()))?;
      }
    Db::Mysql(pool) =>
      {
      let mut migrator = sqlx::migrate!("migrations/core/mysql");
      migrator.set_ignore_missing(true);
      migrator.run(pool).await.map_err(|err| StoreError::Backend(err.to_string()))?;
      }
    }
  Ok(())
  }

/// Runs the embedded history migrations (versions 1001 up), per engine.
pub(crate) async fn migrate_history(db: &Db) -> Result<(), StoreError>
  {
  match db
    {
    Db::Sqlite(pool) =>
      {
      let mut migrator = sqlx::migrate!("migrations/history/sqlite");
      migrator.set_ignore_missing(true);
      migrator.run(pool).await.map_err(|err| StoreError::Backend(err.to_string()))?;
      }
    Db::Mysql(pool) =>
      {
      let mut migrator = sqlx::migrate!("migrations/history/mysql");
      migrator.set_ignore_missing(true);
      migrator.run(pool).await.map_err(|err| StoreError::Backend(err.to_string()))?;
      }
    }
  Ok(())
  }

/// Whether the core migrations still have something to apply. A dry run of
/// `import-perl` (SPEC §18) asks this instead of running the migrations.
pub(crate) async fn core_migrations_pending(db: &Db) -> Result<bool, StoreError>
  {
  match db
    {
    Db::Sqlite(pool) =>
      {
      let migrator = sqlx::migrate!("migrations/core/sqlite");
      Ok(sqlite_applied_version(pool, Range::Core).await < core_latest(&migrator))
      }
    Db::Mysql(pool) =>
      {
      let migrator = sqlx::migrate!("migrations/core/mysql");
      Ok(mysql_applied_version(pool, Range::Core).await < core_latest(&migrator))
      }
    }
  }

/// Whether the history migrations still have something to apply. A dry run
/// of `import-perl --history` (SPEC §18) asks this instead of running them.
pub(crate) async fn history_migrations_pending(db: &Db) -> Result<bool, StoreError>
  {
  match db
    {
    Db::Sqlite(pool) =>
      {
      let migrator = sqlx::migrate!("migrations/history/sqlite");
      Ok(sqlite_applied_version(pool, Range::History).await < history_latest(&migrator))
      }
    Db::Mysql(pool) =>
      {
      let migrator = sqlx::migrate!("migrations/history/mysql");
      Ok(mysql_applied_version(pool, Range::History).await < history_latest(&migrator))
      }
    }
  }

/// The newest embedded core migration version.
fn core_latest(migrator: &sqlx::migrate::Migrator) -> i64
  {
  migrator.migrations.iter().map(|migration| migration.version).max().unwrap_or(0)
  }

/// The newest embedded history migration version.
fn history_latest(migrator: &sqlx::migrate::Migrator) -> i64
  {
  migrator.migrations.iter().map(|migration| migration.version).max().unwrap_or(0)
  }

/// The newest applied version of one range in `_sqlx_migrations`. A missing
/// table (a store that was never migrated) reads as `0`. The WHERE keeps a
/// shared database's other store out of the answer (round I-2): a history
/// row at 1001 must not make the core set look applied, and the other way
/// round.
async fn sqlite_applied_version(pool: &sqlx::SqlitePool, range: Range) -> i64
  {
  let sql = format!("SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE version {} {}", range.clause(), CORE_HISTORY_BOUNDARY);
  sqlx::query_scalar(sql.as_str()).fetch_one(pool).await.unwrap_or(0)
  }

/// The MySQL half of [`sqlite_applied_version`].
async fn mysql_applied_version(pool: &sqlx::MySqlPool, range: Range) -> i64
  {
  let sql = format!("SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE version {} {}", range.clause(), CORE_HISTORY_BOUNDARY);
  sqlx::query_scalar(sql.as_str()).fetch_one(pool).await.unwrap_or(0)
  }

/// The live SQLite pragmas, for the web console's store page; `None` on
/// MariaDB/MySQL.
pub(crate) async fn sqlite_pragmas(db: &Db) -> Result<Option<SqlitePragmas>, StoreError>
  {
  let Db::Sqlite(pool) = db
  else
    {
    return Ok(None);
    };
  let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(pool).await.map_err(map_db)?;
  let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys").fetch_one(pool).await.map_err(map_db)?;
  let busy_timeout_ms: i64 = sqlx::query_scalar("PRAGMA busy_timeout").fetch_one(pool).await.map_err(map_db)?;
  Ok(Some(SqlitePragmas
    {
    journal_mode,
    foreign_keys: foreign_keys != 0,
    busy_timeout_ms,
    }))
  }

/// Opens the SQLite pool: WAL, `foreign_keys`, a 5 s busy timeout, the
/// database file created when missing.
async fn connect_sqlite(url: &str, max_connections: u32, acquire: Duration) -> Result<(Db, StoreInfo), StoreError>
  {
  let path = sqlite_path(url)?;
  if let Some(parent) = path.parent()
    && !parent.as_os_str().is_empty()
    {
    fs::create_dir_all(parent).map_err(|err| StoreError::Backend(format!("sqlite directory: {err}")))?;
    }
  let options = sqlx::sqlite::SqliteConnectOptions::new()
    .filename(&path)
    .create_if_missing(true)
    .journal_mode(SqliteJournalMode::Wal)
    .synchronous(SqliteSynchronous::Normal)
    .foreign_keys(true)
    .busy_timeout(Duration::from_secs(5));
  let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(pool_max(max_connections, Engine::Sqlite)).acquire_timeout(acquire).connect_with(options).await.map_err(map_db)?;
  let version: String = sqlx::query_scalar("SELECT sqlite_version()").fetch_one(&pool).await.map_err(map_db)?;
  tighten_sqlite(&path);
  let db = Db::Sqlite(pool);
  Ok((db, StoreInfo
    {
    engine: "sqlite",
    version,
    database: path.display().to_string(),
    ssl_mode: String::new(),
    }))
  }

/// Restricts the database file and its WAL/SHM sidecars to the owner:
/// they hold vehicle data (SPEC §14).
fn tighten_sqlite(path: &Path)
  {
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    let _ = std::fs::set_permissions(path, mode.clone());
    let text = path.display().to_string();
    let _ = std::fs::set_permissions(format!("{text}-wal"), mode.clone());
    let _ = std::fs::set_permissions(format!("{text}-shm"), mode);
    }
  #[cfg(not(unix))]
  let _ = path;
  }

/// Opens the MySQL/MariaDB pool: the password comes from `password_file`
/// (never the URL), the SSL mode from the URL, the version is checked.
async fn connect_mysql(url: &str, password_file: &str, max_connections: u32, read_committed: bool, acquire: Duration) -> Result<(Db, StoreInfo), StoreError>
  {
  if mysql_url_has_password(url)
    {
    return Err(StoreError::Invalid("mysql url must not contain a password; use password_file".to_string()));
    }
  let database = mysql_database(url)?;
  let mut options = url.parse::<sqlx::mysql::MySqlConnectOptions>().map_err(|err| StoreError::Invalid(format!("mysql url: {err}")))?;
  let ssl_mode = mysql_ssl_mode(url);
  if ssl_mode == "required"
    {
    options = options.ssl_mode(MySqlSslMode::Required);
    }
  if !password_file.is_empty()
    {
    let password = read_password(password_file)?;
    options = options.password(&password);
    }
  let mut pool_options = sqlx::mysql::MySqlPoolOptions::new().max_connections(pool_max(max_connections, Engine::Mysql)).acquire_timeout(acquire);
  if read_committed
    {
    // The SQL syntax, not the system variable, so MySQL and MariaDB both
    // take it.
    pool_options = pool_options.after_connect(|connection, _metadata|
      Box::pin(async move
        {
        sqlx::query("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED").execute(connection).await?;
        Ok(())
        }));
    }
  let pool = pool_options.connect_with(options).await.map_err(map_db)?;
  let version: String = sqlx::query_scalar("SELECT VERSION()").fetch_one(&pool).await.map_err(map_db)?;
  accept_server_version(&version)?;
  let db = Db::Mysql(pool);
  Ok((db, StoreInfo
    {
    engine: "mysql",
    version,
    database,
    ssl_mode,
    }))
  }

/// `required` when the URL does not name a mode. A named mode is kept, including
/// a mode stronger than required.
fn mysql_ssl_mode(url: &str) -> String
  {
  for part in url.split(['?', '&'])
    {
    if let Some(value) = part.strip_prefix("ssl-mode=").or_else(|| part.strip_prefix("sslmode="))
      {
      return value.to_string();
      }
    }
  "required".to_string()
  }

/// The file path of a `sqlite:` URL; anything else is `Invalid`.
fn sqlite_path(url: &str) -> Result<PathBuf, StoreError>
  {
  let Some(path) = url.strip_prefix("sqlite:")
  else
    {
    return Err(StoreError::Invalid("sqlite url must start with sqlite:".to_string()));
    };
  if path.is_empty()
    {
    return Err(StoreError::Invalid("sqlite url is missing a path".to_string()));
    }
  Ok(PathBuf::from(path))
  }

/// The database name of a `mysql://` URL, validated to `[A-Za-z0-9_]+`
/// so the name can never carry SQL of its own.
fn mysql_database(url: &str) -> Result<String, StoreError>
  {
  let Some(rest) = url.strip_prefix("mysql://")
  else
    {
    return Err(StoreError::Invalid("mysql url must start with mysql://".to_string()));
    };
  let Some((_, path)) = rest.split_once('/')
  else
    {
    return Err(StoreError::Invalid("mysql url is missing a database name".to_string()));
    };
  let name = path.split(['?', '#']).next().unwrap_or("");
  if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
    return Err(StoreError::Invalid("mysql database name".to_string()));
    }
  Ok(name.to_string())
  }

/// Whether the URL's user info carries a password. The password never
/// goes in the URL; this only rejects one that does.
fn mysql_url_has_password(url: &str) -> bool
  {
  let Some(rest) = url.strip_prefix("mysql://")
  else
    {
    return false;
    };
  let authority = rest.split('/').next().unwrap_or("");
  let Some((userinfo, _)) = authority.split_once('@')
  else
    {
    return false;
    };
  userinfo.contains(':')
  }

/// Reads the MariaDB/MySQL password from its file, without the trailing
/// newline. Never logged.
fn read_password(path: &str) -> Result<String, StoreError>
  {
  let text = fs::read_to_string(path).map_err(|err| StoreError::Backend(format!("password file {}: {err}", Path::new(path).display())))?;
  Ok(text.trim_end_matches(['\r', '\n']).to_string())
  }

/// The server-version gate (SPEC §14): MariaDB 10.6+ or MySQL 8.0+.
pub(crate) fn accept_server_version(version: &str) -> Result<(), StoreError>
  {
  if version.to_ascii_lowercase().contains("mariadb")
    {
    let (major, minor) = mariadb_version(version).ok_or_else(|| StoreError::Version(format!("unreadable MariaDB version {version}")))?;
    if (major, minor) < (10, 6)
      {
      return Err(StoreError::Version(format!("MariaDB {version} is older than 10.6")));
      }
    return Ok(());
    }
  let (major, minor) = leading_version(version).ok_or_else(|| StoreError::Version(format!("unreadable MySQL version {version}")))?;
  if (major, minor) < (8, 0)
    {
    return Err(StoreError::Version(format!("MySQL {version} is older than 8.0")));
    }
  Ok(())
  }

/// The leading `(major, minor)` of a version string.
fn leading_version(text: &str) -> Option<(u64, u64)>
  {
  let token = text.split(|ch: char| !ch.is_ascii_digit() && ch != '.').find(|part| !part.is_empty())?;
  parse_pair(token)
  }

/// The `(major, minor)` of a MariaDB version string, which may carry the
/// MySQL version it forked from first (`5.5.5-10.6.0-MariaDB`).
fn mariadb_version(version: &str) -> Option<(u64, u64)>
  {
  let lower = version.to_ascii_lowercase();
  let head = &version[..lower.find("mariadb")?];
  let mut found = Vec::new();
  for token in head.split(|ch: char| !ch.is_ascii_digit() && ch != '.')
    {
    if token.is_empty()
      {
      continue;
      }
    if let Some(pair) = parse_pair(token)
      {
      found.push(pair);
      }
    }
  if found.first() == Some(&(5, 5)) && found.len() >= 2
    {
    return Some(found[1]);
    }
  found.last().copied()
  }

/// The `(major, minor)` of a dotted version token.
fn parse_pair(token: &str) -> Option<(u64, u64)>
  {
  let mut parts = token.split('.');
  let major = parts.next()?.parse().ok()?;
  let minor = parts.next().unwrap_or("0").parse().ok()?;
  Some((major, minor))
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    accept_server_version,
    connect_max,
    pool_max,
    };
  use crate::model::Engine;

  #[test]
  fn server_versions()
    {
    assert!(accept_server_version("8.0.36").is_ok());
    assert!(accept_server_version("8.4.0").is_ok());
    assert!(accept_server_version("10.11.6-MariaDB").is_ok());
    assert!(accept_server_version("11.4.5-MariaDB-ubu2404").is_ok());
    assert!(accept_server_version("5.5.5-10.6.0-MariaDB").is_ok());
    assert!(accept_server_version("10.5.29-MariaDB").is_err());
    assert!(accept_server_version("5.7.28").is_err());
    }

  /// SPEC §12, §14: the pool size comes from `max_connections`; 0 means the
  /// engine default (8 sqlite, 32 mysql).
  #[test]
  fn pool_size_defaults_follow_the_engine()
    {
    assert_eq!(pool_max(0, Engine::Sqlite), 8);
    assert_eq!(pool_max(0, Engine::Mysql), 32);
    assert_eq!(pool_max(3, Engine::Sqlite), 3);
    assert_eq!(pool_max(3, Engine::Mysql), 3);
    }

  /// The configured size reaches the pool that is opened.
  #[tokio::test]
  async fn pool_size_comes_from_the_config()
    {
    let dir = std::env::temp_dir().join(format!("ovms-pool-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp");
    let url = format!("sqlite:{}", dir.join("pool.db").display());
    let (db, _) = connect_max(Engine::Sqlite, &url, "", 3).await.expect("connect");
    match db
      {
      super::Db::Sqlite(pool) => assert_eq!(pool.options().get_max_connections(), 3),
      super::Db::Mysql(_) => panic!("sqlite was asked for"),
      }
    let _ = std::fs::remove_dir_all(dir);
    }
  }
