// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `import-perl` (SPEC §18). One-shot import of a Perl server v3 database
//! into the CoreStore named by `--config`. In the full mode the server is
//! stopped: the command opens the store directly and runs its migrations,
//! reads the Perl database with `SELECT` only, and creates what is missing.
//! With `--history-only` (SPEC §26.14) the server runs: the command writes
//! history rows only, in bounded batches, and opens the core store
//! read-only. A second run imports nothing: every entity has a natural key,
//! an existing row is kept and never overwritten, and each row is written
//! on its own, so an interrupted run is finished by running it again.
//!
//! This round imports users, vehicles, API tokens, push registrations and
//! the last known records (`ovms_carmessages` into `vehicle_records`,
//! SPEC §7.6).
//! History (`--history`) imports `ovms_historicalmessages` in bounded pages
//! keyed on the Perl primary key (SPEC §18).

use std::collections::
  {
  HashMap,
  HashSet,
  };
use std::io::Write;
use std::path::
  {
  Path,
  PathBuf,
  };

use sqlx::mysql::
  {
  MySqlConnectOptions,
  MySqlPool,
  MySqlPoolOptions,
  MySqlSslMode,
  };
use sqlx::Row;

use ovms_auth::
  {
  drupal_hash_ok,
  ensure_key,
  legacy_permissions,
  random_bytes,
  sha256,
  vehicle_aad,
  DataKey,
  };
use ovms_core::
  {
  DEMO_VEHICLE,
  clamp_history_lifetime_days,
  username_ok,
  utilisation_window,
  vehicle_id_ok,
  UTILISATION_TYPE,
  };
use ovms_store::
  {
  CoreStore,
  HistoryStore,
  KeyFormat,
  NewApiKey,
  NewHistory,
  NewPush,
  NewUser,
  NewVehicle,
  NewVehicleRecord,
  StoreError,
  unix_ms,
  };

use crate::config::
  {
  Config,
  HistoryBackend,
  };

/// `ovms-server-x import-perl --config <server.toml> --from mysql://user@host:port/db
/// --password-file <file> [--dry-run] [--history | --history-only [--batch-pause-ms <n>]]`.
#[derive(Debug, Clone)]
pub struct ImportArgs
  {
  pub config: PathBuf,
  pub from: String,
  pub password_file: PathBuf,
  pub dry_run: bool,
  /// `--history`: import history after the core entities. The server is
  /// stopped (SPEC §18).
  pub history: bool,
  /// `--history-only`: import only the Perl history rows, while the server
  /// runs (SPEC §18, §26.14). Never writes the core store.
  pub history_only: bool,
  /// `--batch-pause-ms` of `--history-only` (default 50). The pause between
  /// write batches of at most 1000 rows.
  pub batch_pause_ms: u64,
  /// Test hook: the history page size, `0` for the default. No command-line
  /// flag sets it.
  pub history_page_size: usize,
  /// Test hook: how many write batches `--history-only` has paused after.
  /// `None` in production.
  pub batch_pauses: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
  }

/// The `--from` URL after the checks SPEC puts before anything opens.
#[derive(Debug, Clone)]
pub struct SourceUrl
  {
  pub user: Option<String>,
  pub host: String,
  pub port: u16,
  pub database: String,
  /// `None` means the default, `REQUIRED`.
  pub ssl_mode: Option<MySqlSslMode>,
  }

pub enum Stop
  {
  /// Exit 2: a usage error.
  Usage(String),
  /// Exit 1: a connection, schema or store error.
  Fail(String),
  }

impl std::fmt::Debug for Stop
  {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Stop::Usage(message) => write!(f, "usage: {message}"),
      Stop::Fail(message) => write!(f, "fail: {message}"),
      }
    }
  }

/// The tables and columns the import needs. Every one is checked before the
/// first write; a missing one exits 1. `ovms_historicalmessages` joins the
/// list only with `--history`; without the flag the table is not read at
/// all, not even its column check (SPEC §18).
const NEEDED: &[(&str, &[&str])] = &[
  ("ovms_owners", &["owner", "name", "mail", "pass", "status", "deleted", "changed"]),
  ("ovms_cars", &["owner", "vehicleid", "vehiclename", "carpass", "deleted", "v_type", "v_ptoken", "telephone"]),
  ("ovms_carmessages", &["owner", "vehicleid", "m_code", "m_valid", "m_msgtime", "m_paranoid", "m_ptoken", "m_msg"]),
  ("ovms_apitokens", &["owner", "token", "application", "purpose", "permit", "created"]),
  ("ovms_notifies", &["owner", "vehicleid", "appid", "pushtype", "pushkeytype", "pushkeyvalue", "lastupdated", "active"]),
  ];

const HISTORY_NEEDED: (&str, &[&str]) = ("ovms_historicalmessages", &["owner", "vehicleid", "h_timestamp", "h_recordtype", "h_recordnumber", "h_data", "h_expires"]);

/// Parse the subcommand arguments. Anything wrong here is a usage error,
/// answered with exit 2 before any connection is opened.
pub fn parse_import_args(args: &[String]) -> Result<ImportArgs, String>
  {
  let mut config = None;
  let mut from = None;
  let mut password_file = None;
  let mut dry_run = false;
  let mut history = false;
  let mut history_only = false;
  let mut batch_pause_ms = None;
  let mut index = 0;
  while index < args.len()
    {
    let arg = args[index].as_str();
    let (name, inline) = match arg.split_once('=')
      {
      Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
      _ => (arg, None),
      };
    let takes_value = matches!(name, "--config" | "--from" | "--password-file" | "--batch-pause-ms");
    let value = match inline
      {
      Some(value) =>
        {
        if !takes_value
          {
          return Err(format!("{name} takes no value"));
          }
        Some(value)
        }
      None if takes_value =>
        {
        index += 1;
        Some(args.get(index).ok_or_else(|| format!("{name} needs a value"))?.clone())
        }
      None => None,
      };
    match name
      {
      "--config" => config = Some(PathBuf::from(value.expect("a value"))),
      "--from" => from = Some(value.expect("a value")),
      "--password-file" => password_file = Some(PathBuf::from(value.expect("a value"))),
      "--dry-run" => dry_run = true,
      "--history" => history = true,
      "--history-only" => history_only = true,
      "--batch-pause-ms" => batch_pause_ms = Some(value.expect("a value")),
      _ => return Err(format!("unknown argument {arg}")),
      }
    index += 1;
    }
  let config = config.ok_or("--config is required")?;
  let from = from.ok_or("--from is required")?;
  let password_file = password_file.ok_or("--password-file is required")?;
  // The source URL is fully checked here, so a bad one is exit 2 before
  // anything is opened (SPEC §18).
  parse_source_url(&from)?;
  // SPEC §18: `--history` and `--history-only` together are a usage error,
  // answered before anything is opened.
  if history && history_only
    {
    return Err("--history and --history-only cannot be used together".to_string());
    }
  // `--batch-pause-ms` belongs to the live history import (SPEC §26.14).
  if batch_pause_ms.is_some() && !history_only
    {
    return Err("--batch-pause-ms is only used with --history-only".to_string());
    }
  let batch_pause_ms = match batch_pause_ms
    {
    Some(text) => text.parse::<u64>().map_err(|_| "--batch-pause-ms needs a number of milliseconds".to_string())?,
    None => HISTORY_BATCH_PAUSE_MS,
    };
  Ok(ImportArgs
    {
    config,
    from,
    password_file,
    dry_run,
    history,
    history_only,
    batch_pause_ms,
    history_page_size: 0,
    batch_pauses: None,
    })
  }

/// SPEC §18: `--from` carries no password (one comes from `--password-file`);
/// TLS is on, `ssl-mode=REQUIRED`; a stronger mode is honoured, a weaker one
/// refused.
pub fn parse_source_url(url: &str) -> Result<SourceUrl, String>
  {
  let rest = url.strip_prefix("mysql://").ok_or("--from must be a mysql:// URL")?;
  let (authority, path) = rest.split_once('/').ok_or("--from is missing the database name")?;
  let (database, query) = match path.split_once('?')
    {
    Some((database, query)) => (database, Some(query)),
    None => (path, None),
    };
  if database.is_empty() || !database.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
    return Err("--from database name is invalid".to_string());
    }
  let mut ssl_mode = None;
  if let Some(query) = query
    {
    for part in query.split('&')
      {
      let Some((name, value)) = part.split_once('=') else
        {
        return Err(format!("--from: malformed URL parameter {part}"));
        };
      if !name.eq_ignore_ascii_case("ssl-mode") && !name.eq_ignore_ascii_case("sslmode")
        {
        return Err(format!("--from: unknown URL parameter {name}"));
        }
      if ssl_mode.is_some()
        {
        return Err("--from: ssl-mode given twice".to_string());
        }
      ssl_mode = Some(ssl_mode_value(value)?);
      }
    }
  let (user, hostport) = match authority.rsplit_once('@')
    {
    Some((user, hostport)) =>
      {
      if user.is_empty()
        {
        return Err("--from: empty user".to_string());
        }
      if user.contains(':')
        {
        return Err("--from must not carry a password; use --password-file".to_string());
        }
      (Some(user.to_string()), hostport)
      }
    None => (None, authority),
    };
  let (host, port) = if let Some(rest) = hostport.strip_prefix('[')
    {
    let (host, port) = rest.split_once("]:").ok_or("--from: unterminated IPv6 host")?;
    (host.to_string(), Some(port.to_string()))
    }
    else
    {
    match hostport.rsplit_once(':')
      {
      Some((host, port)) => (host.to_string(), Some(port.to_string())),
      None => (hostport.to_string(), None),
      }
    };
  if host.is_empty()
    {
    return Err("--from is missing the host".to_string());
    }
  let port = match port
    {
    Some(port) => port.parse::<u16>().map_err(|_| "--from: bad port".to_string())?,
    None => 3306,
    };
  Ok(SourceUrl
    {
    user,
    host,
    port,
    database: database.to_string(),
    ssl_mode,
    })
  }

/// The `ssl-mode` URL parameter as a `MySqlSslMode`: a mode weaker than
/// `required` is refused (SPEC §18).
fn ssl_mode_value(value: &str) -> Result<MySqlSslMode, String>
  {
  match value.to_ascii_lowercase().as_str()
    {
    "disabled" | "preferred" => Err(format!("--from: ssl-mode {value} is weaker than required")),
    "required" => Ok(MySqlSslMode::Required),
    "verify_ca" => Ok(MySqlSslMode::VerifyCa),
    "verify_identity" => Ok(MySqlSslMode::VerifyIdentity),
    _ => Err(format!("--from: unknown ssl-mode {value}")),
    }
  }

/// Run the command. The return value is the process exit code: `0` when the
/// run finished (even with skips), `1` on an error, `2` for a usage error.
/// The report goes to `out`; errors go to stderr.
pub async fn run(args: &ImportArgs, out: &mut dyn Write) -> u8
  {
  match import_checked(args, out).await
    {
    Ok(()) => 0,
    Err(Stop::Usage(err)) =>
      {
      eprintln!("import-perl: {err}");
      2
      }
    Err(Stop::Fail(err)) =>
      {
      eprintln!("import-perl: {err}");
      1
      }
    }
  }

/// The whole import (SPEC §18): parse, connect, read everything, then open
/// the store and write. `--history-only` takes the live path; the full run
/// writes the core entities and, with `--history`, the history.
async fn import_checked(args: &ImportArgs, out: &mut dyn Write) -> Result<(), Stop>
  {
  let source = parse_source_url(&args.from).map_err(Stop::Usage)?;
  let config = Config::load(&args.config).map_err(Stop::Fail)?;
  // SPEC §18, §26.14: either history flag with `[history] backend = "none"`
  // is a usage error with a clear message, and nothing is written. The
  // default when the config is silent on `[history]` is `none`.
  if (args.history || args.history_only) && config.history.backend == HistoryBackend::None
    {
    let flag = if args.history_only { "--history-only" } else { "--history" };
    return Err(Stop::Usage(format!("{flag} needs a history store: [history] backend = \"none\" keeps no history; set backend = \"sqlite\" or \"mysql\"")));
    }
  let password = read_password_file(&args.password_file)?;
  let pool = connect_source(&source, &password).await.map_err(|err| Stop::Fail(format!("perl db: {err}")))?;
  if args.history_only
    {
    // SPEC §26.14: history rows only. The core tables are not read and the
    // core store is opened read-only, so a live server's rows are never
    // written by this run. The first-owner rule still reads `ovms_cars`.
    let result = import_history_only(args, &config, &pool, out).await;
    pool.close().await;
    return result;
    }
  // Checks run before the first write (SPEC §18): the schema first, then
  // every entity row is read, and only then is the store opened and
  // written. The history table is checked here too; its rows are paged
  // during the write phase, one page at a time.
  check_schema(&pool, args.history).await?;
  let owners = read_owners(&pool).await?;
  let cars = read_cars(&pool).await?;
  let messages = read_carmessages(&pool).await?;
  let tokens = read_apitokens(&pool).await?;
  let notifies = read_notifies(&pool).await?;
  // SPEC §31 N2 B: every full run reads the oldest Perl history timestamp
  // of each vehicle (one `GROUP BY` over the whole table) to set the
  // imported vehicle's `created_at` to the earlier of that and the car
  // row's `changed`, so the `created_at` floor of §7.5 never hides
  // imported history. A table that is missing or unreadable keeps
  // `created_at` at `changed`: one WARN with the reason, and the run
  // continues.
  let history_floor = match read_history_floors(&pool).await
    {
    Ok(floors) => floors,
    Err(err) =>
      {
      eprintln!("import-perl: WARN: the created_at floor is skipped, ovms_historicalmessages unreadable: {err}");
      HashMap::new()
      }
    };
  let (core, would_migrate) = open_store(&config, args.dry_run).await?;
  // A dry run writes nothing, so it seals no passwords and touches no key
  // file. Sealing happens only on the real write path.
  let data_key = if args.dry_run
    {
    None
    }
    else
    {
    let key = ensure_key(&config.data_key_path()).map_err(|err| Stop::Fail(format!("auth data key: {err}")))?;
    Some(DataKey::new(key))
    };
  let mut state = RunState
    {
    core,
    history_store: None,
    history_empty: false,
    history_would_migrate: false,
    data_key,
    dry_run: args.dry_run,
    store_empty: would_migrate,
    would_migrate,
    users: Counts::default(),
    vehicles: Counts::default(),
    tokens: Counts::default(),
    push: Counts::default(),
    records: Counts::default(),
    history: HistoryCounts::default(),
    max_lifetime_days: config.history.max_lifetime_days,
    history_page_size: args.history_page_size,
    history_only: false,
    batch_pause_ms: 0,
    batch_pauses: None,
    skips: Vec::new(),
    owner_names: HashMap::new(),
    names_seen: HashSet::new(),
    vehicles_seen: HashMap::new(),
    push_seen: HashMap::new(),
    records_existing: HashSet::new(),
    records_seen: HashSet::new(),
    records_loaded: false,
    car_winners: HashMap::new(),
    history_floor,
    vehicle_created: HashMap::new(),
    };
  // SPEC §18: the report is printed on every exit, also on exit 1, so the
  // operator sees what was done so far. The phases run to the first error,
  // the source pool is closed either way, and the report goes out before
  // the error is returned. A failure before the store is opened (the
  // connection, the schema check, the reads) has done nothing, so it has
  // no state to report and prints only the stderr line.
  let result = async
    {
    state.import_users(&owners).await?;
    state.import_vehicles(&cars).await?;
    state.import_tokens(&tokens).await?;
    state.import_push(&notifies).await?;
    state.import_records(&messages).await?;
    if args.history
      {
      // SPEC §18: the HistoryStore named in `--config` opens here,
      // migrations included. A dry run connects without them and reports
      // what it would run; it reads an unmigrated store as empty.
      let history = if args.dry_run
        {
        let (engine, url) = crate::stores::history_target(&config).map_err(Stop::Fail)?;
        let (store, _) = HistoryStore::connect_unmigrated(engine, &url, &config.history.password_file, config.history.max_connections).await.map_err(|err| Stop::Fail(format!("history: {err}")))?;
        state.history_would_migrate = store.migrations_pending().await.map_err(|err| Stop::Fail(format!("history: {err}")))?;
        state.history_empty = state.history_would_migrate;
        store
        }
        else
        {
        crate::stores::open_history(&config).await.map_err(Stop::Fail)?
        };
      state.history_store = Some(history);
      state.import_history(&pool).await?;
      }
    Ok(())
    }
    .await;
  pool.close().await;
  state.report(out);
  result
  }

/// `--history-only` (SPEC §18, §26.14). History rows only, safe while the
/// server runs: the core store is opened without a migration and is only
/// read, for the vehicle mapping an earlier full run imported. Writes go
/// to the history store, in batches of at most 1000 with a pause between
/// them. A failure before the first write prints one line and no report.
async fn import_history_only(args: &ImportArgs, config: &Config, pool: &MySqlPool, out: &mut dyn Write) -> Result<(), Stop>
  {
  check_schema_tables(pool, &[HISTORY_NEEDED, ("ovms_cars", &["owner", "vehicleid", "deleted", "v_type"]), ("ovms_owners", &["owner", "name", "deleted"])]).await?;
  let cars = read_cars_for_history(pool).await?;
  let (engine, url, password_file) = crate::stores::core_target(config).map_err(Stop::Fail)?;
  // No migration: a live server already migrated, and this run must not
  // write the core store (SPEC §26.14).
  let (core, _) = CoreStore::connect_unmigrated(engine, &url, &password_file, config.core_db.max_connections).await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  let mut state = RunState
    {
    core,
    history_store: None,
    history_empty: false,
    history_would_migrate: false,
    data_key: None,
    dry_run: args.dry_run,
    store_empty: false,
    would_migrate: false,
    users: Counts::default(),
    vehicles: Counts::default(),
    tokens: Counts::default(),
    push: Counts::default(),
    records: Counts::default(),
    history: HistoryCounts::default(),
    max_lifetime_days: config.history.max_lifetime_days,
    history_page_size: args.history_page_size,
    history_only: true,
    batch_pause_ms: args.batch_pause_ms,
    batch_pauses: args.batch_pauses.clone(),
    skips: Vec::new(),
    owner_names: HashMap::new(),
    names_seen: HashSet::new(),
    vehicles_seen: HashMap::new(),
    push_seen: HashMap::new(),
    records_existing: HashSet::new(),
    records_seen: HashSet::new(),
    records_loaded: false,
    car_winners: HashMap::new(),
    history_floor: HashMap::new(),
    vehicle_created: HashMap::new(),
    };
  // The first-owner rule of the full run (SPEC §18): the lowest Perl
  // `owner` of a vehicle id wins, and only that owner's history rows are
  // imported. Reading `ovms_cars` here is what makes a live run agree with
  // the full run; the vehicle itself is never written.
  state.note_car_winners(&cars);
  // NOT-1 (SPEC §31 N2 B): the Perl owner of a row is read from
  // `ovms_owners` and compared with the store owner, as the full run
  // compares them. An owner the full run skipped (deleted, an invalid or
  // taken name) has no name here, so its rows are unknown vehicles.
  state.owner_names = read_owner_names(pool).await?;
  let result = async
    {
    let history = if args.dry_run
      {
      let (engine, url) = crate::stores::history_target(config).map_err(Stop::Fail)?;
      let (store, _) = HistoryStore::connect_unmigrated(engine, &url, &config.history.password_file, config.history.max_connections).await.map_err(|err| Stop::Fail(format!("history: {err}")))?;
      state.history_would_migrate = store.migrations_pending().await.map_err(|err| Stop::Fail(format!("history: {err}")))?;
      state.history_empty = state.history_would_migrate;
      store
      }
      else
      {
      crate::stores::open_history(config).await.map_err(Stop::Fail)?
      };
    state.history_store = Some(history);
    state.import_history(pool).await?;
    Ok(())
    }
    .await;
  state.report(out);
  result
  }

/// Open the CoreStore named by `--config`. A real run opens the server's
/// own path, migrations included (`stores::open_core`). A dry run writes
/// nothing (SPEC §18), so it connects without the migrations and reports
/// whether they would run.
async fn open_store(config: &Config, dry_run: bool) -> Result<(CoreStore, bool), Stop>
  {
  let (engine, url, password_file) = crate::stores::core_target(config).map_err(Stop::Fail)?;
  if !dry_run
    {
    let core = crate::stores::open_core(config).await.map_err(Stop::Fail)?;
    return Ok((core, false));
    }
  let (core, _) = CoreStore::connect_unmigrated(engine, &url, &password_file, config.core_db.max_connections).await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  let pending = core.migrations_pending().await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  Ok((core, pending))
  }

/// The source MySQL password from `--password-file`, without the trailing
/// line ends.
pub fn read_password_file(path: &Path) -> Result<String, Stop>
  {
  let text = std::fs::read_to_string(path).map_err(|err| Stop::Fail(format!("password file {}: {err}", path.display())))?;
  Ok(text.trim_end_matches(['\r', '\n']).to_string())
  }

/// The source connection: the URL carries no password, TLS is at least
/// `REQUIRED`, and only `SELECT` ever runs on this pool.
pub async fn connect_source(source: &SourceUrl, password: &str) -> Result<MySqlPool, String>
  {
  let mut options = MySqlConnectOptions::new()
    .host(&source.host)
    .port(source.port)
    .database(&source.database)
    .password(password)
    .ssl_mode(source.ssl_mode.unwrap_or(MySqlSslMode::Required));
  if let Some(user) = &source.user
    {
    options = options.username(user);
    }
  MySqlPoolOptions::new().max_connections(2).connect_with(options).await.map_err(|err| err.to_string())
  }

/// The schema check of the full run: [`NEEDED`], plus the history table
/// when `--history` was given.
async fn check_schema(pool: &MySqlPool, history: bool) -> Result<(), Stop>
  {
  let mut needed: Vec<(&str, &[&str])> = NEEDED.to_vec();
  if history
    {
    needed.push(HISTORY_NEEDED);
    }
  check_schema_tables(pool, &needed).await
  }

/// The column check of [`check_schema`], for a caller that names its own
/// tables. `--history-only` checks the history table and `ovms_cars` and
/// nothing else (SPEC §26.14).
async fn check_schema_tables(pool: &MySqlPool, needed: &[(&str, &[&str])]) -> Result<(), Stop>
  {
  let names = needed.iter().map(|(table, _)| format!("'{table}'")).collect::<Vec<_>>().join(", ");
  let rows = sqlx::query(&format!("SELECT CAST(table_name AS CHAR), CAST(column_name AS CHAR) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name IN ({names})")).fetch_all(pool).await.map_err(read_error)?;
  let mut have = HashSet::new();
  for row in rows
    {
    let table: String = row.try_get(0).map_err(read_error)?;
    let column: String = row.try_get(1).map_err(read_error)?;
    have.insert((table.to_ascii_lowercase(), column.to_ascii_lowercase()));
    }
  for (table, columns) in needed
    {
    for column in *columns
      {
      if !have.contains(&((*table).to_ascii_lowercase(), (*column).to_ascii_lowercase()))
        {
        return Err(Stop::Fail(format!("perl db: missing {table}.{column}")));
        }
      }
    }
  Ok(())
  }

/// One `ovms_owners` row. Datetimes arrive cast to text, so a Perl zero
/// date reaches the parser instead of the decoder.
struct PerlOwner
  {
  owner: i64,
  name: String,
  mail: String,
  pass: String,
  status: i64,
  deleted: i64,
  changed: String,
  }

struct PerlCar
  {
  owner: i64,
  vehicleid: String,
  vehiclename: String,
  carpass: String,
  deleted: i64,
  v_type: String,
  changed: String,
  /// SPEC §18: the module's SIM number, `ovms_cars.telephone`. A value that
  /// breaks the §9.1 phone rule skips the row as `phone_invalid`.
  telephone: String,
  /// SPEC §18: the vehicle's paranoid token, `ovms_cars.v_ptoken`; it
  /// becomes the vehicle's `ptoken` (§7.6).
  v_ptoken: String,
  }

/// One `ovms_carmessages` row (SPEC §18): the last record of one code that
/// the Perl server kept for one (owner, vehicle). It becomes a
/// `vehicle_records` row (§7.6), so the loader unpacks it at the next start.
struct PerlCarMessage
  {
  owner: i64,
  vehicleid: String,
  m_code: String,
  m_valid: i64,
  m_msgtime: String,
  m_paranoid: i64,
  m_ptoken: String,
  m_msg: String,
  }

struct PerlToken
  {
  owner: i64,
  token: String,
  application: String,
  purpose: String,
  permit: String,
  created: String,
  }

struct PerlNotify
  {
  owner: i64,
  vehicleid: String,
  appid: String,
  pushtype: String,
  pushkeytype: String,
  pushkeyvalue: String,
  lastupdated: String,
  /// `active = 0` is a registration the Perl server had switched off; it
  /// is skipped as `inactive` (SPEC §18).
  active: i64,
  }

/// All `ovms_owners` rows, in Perl `owner` order.
async fn read_owners(pool: &MySqlPool) -> Result<Vec<PerlOwner>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, name, mail, pass, CAST(status AS SIGNED) AS status, CAST(deleted AS SIGNED) AS deleted, CAST(changed AS CHAR) AS changed FROM ovms_owners ORDER BY owner").fetch_all(pool).await.map_err(read_error)?;
  let mut owners = Vec::with_capacity(rows.len());
  for row in rows
    {
    owners.push(PerlOwner
      {
      owner: column_i64(&row, "owner")?,
      name: column_string(&row, "name")?,
      mail: column_string(&row, "mail")?,
      pass: column_string(&row, "pass")?,
      status: column_i64(&row, "status")?,
      deleted: column_i64(&row, "deleted")?,
      changed: column_string(&row, "changed")?,
      });
    }
  Ok(owners)
  }

/// All `ovms_cars` rows, in (owner, vehicle id) order.
async fn read_cars(pool: &MySqlPool) -> Result<Vec<PerlCar>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, vehicleid, vehiclename, carpass, CAST(deleted AS SIGNED) AS deleted, v_type, CAST(changed AS CHAR) AS changed, telephone, v_ptoken FROM ovms_cars ORDER BY owner, vehicleid").fetch_all(pool).await.map_err(read_error)?;
  let mut cars = Vec::with_capacity(rows.len());
  for row in rows
    {
    cars.push(PerlCar
      {
      owner: column_i64(&row, "owner")?,
      vehicleid: column_string(&row, "vehicleid")?,
      vehiclename: column_string(&row, "vehiclename")?,
      carpass: column_string(&row, "carpass")?,
      deleted: column_i64(&row, "deleted")?,
      v_type: column_string(&row, "v_type")?,
      changed: column_string(&row, "changed")?,
      telephone: column_string(&row, "telephone")?,
      v_ptoken: column_string(&row, "v_ptoken")?,
      });
    }
  Ok(cars)
  }

/// The `ovms_cars` columns `--history-only` needs for the first-owner rule
/// (SPEC §18, §26.14): the owner, the vehicle id, and the two flags that
/// drop a row from the rule. The full run reads the rest through
/// [`read_cars`]; a live history import must not ask for columns it does
/// not use.
async fn read_cars_for_history(pool: &MySqlPool) -> Result<Vec<PerlCar>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, vehicleid, CAST(deleted AS SIGNED) AS deleted, v_type FROM ovms_cars ORDER BY owner, vehicleid").fetch_all(pool).await.map_err(read_error)?;
  let mut cars = Vec::with_capacity(rows.len());
  for row in rows
    {
    cars.push(PerlCar
      {
      owner: column_i64(&row, "owner")?,
      vehicleid: column_string(&row, "vehicleid")?,
      vehiclename: String::new(),
      carpass: String::new(),
      deleted: column_i64(&row, "deleted")?,
      v_type: column_string(&row, "v_type")?,
      changed: String::new(),
      telephone: String::new(),
      v_ptoken: String::new(),
      });
    }
  Ok(cars)
  }

/// All `ovms_carmessages` rows — the last record the Perl server kept per
/// (owner, vehicle, code) — in primary-key order.
async fn read_carmessages(pool: &MySqlPool) -> Result<Vec<PerlCarMessage>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, vehicleid, m_code, CAST(m_valid AS SIGNED) AS m_valid, CAST(m_msgtime AS CHAR) AS m_msgtime, CAST(m_paranoid AS SIGNED) AS m_paranoid, m_ptoken, m_msg FROM ovms_carmessages ORDER BY owner, vehicleid, m_code").fetch_all(pool).await.map_err(read_error)?;
  let mut messages = Vec::with_capacity(rows.len());
  for row in rows
    {
    messages.push(PerlCarMessage
      {
      owner: column_i64(&row, "owner")?,
      vehicleid: column_string(&row, "vehicleid")?,
      m_code: column_string(&row, "m_code")?,
      m_valid: column_i64(&row, "m_valid")?,
      m_msgtime: column_string(&row, "m_msgtime")?,
      m_paranoid: column_i64(&row, "m_paranoid")?,
      m_ptoken: column_string(&row, "m_ptoken")?,
      m_msg: column_string(&row, "m_msg")?,
      });
    }
  Ok(messages)
  }

/// All `ovms_apitokens` rows, in (owner, token) order.
async fn read_apitokens(pool: &MySqlPool) -> Result<Vec<PerlToken>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, token, application, purpose, permit, CAST(created AS CHAR) AS created FROM ovms_apitokens ORDER BY owner, token").fetch_all(pool).await.map_err(read_error)?;
  let mut tokens = Vec::with_capacity(rows.len());
  for row in rows
    {
    tokens.push(PerlToken
      {
      owner: column_i64(&row, "owner")?,
      token: column_string(&row, "token")?,
      application: column_string(&row, "application")?,
      purpose: column_string(&row, "purpose")?,
      permit: column_string(&row, "permit")?,
      created: column_string(&row, "created")?,
      });
    }
  Ok(tokens)
  }

/// All `ovms_notifies` rows, in (vehicle, app) order.
async fn read_notifies(pool: &MySqlPool) -> Result<Vec<PerlNotify>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, vehicleid, appid, pushtype, pushkeytype, pushkeyvalue, CAST(lastupdated AS CHAR) AS lastupdated, CAST(active AS SIGNED) AS active FROM ovms_notifies ORDER BY vehicleid, appid").fetch_all(pool).await.map_err(read_error)?;
  let mut notifies = Vec::with_capacity(rows.len());
  for row in rows
    {
    notifies.push(PerlNotify
      {
      owner: column_i64(&row, "owner")?,
      vehicleid: column_string(&row, "vehicleid")?,
      appid: column_string(&row, "appid")?,
      pushtype: column_string(&row, "pushtype")?,
      pushkeytype: column_string(&row, "pushkeytype")?,
      pushkeyvalue: column_string(&row, "pushkeyvalue")?,
      lastupdated: column_string(&row, "lastupdated")?,
      active: column_i64(&row, "active")?,
      });
    }
  Ok(notifies)
  }

/// A source read error as exit 1; the source pool only ever runs `SELECT`.
fn read_error(err: sqlx::Error) -> Stop
  {
  Stop::Fail(format!("perl db: {err}"))
  }

/// SPEC §31 N2 B: the oldest `h_timestamp` of each vehicle id in
/// `ovms_historicalmessages`, one grouped query over the whole table, read
/// once per full run. Zero and unreadable timestamps are ignored (the
/// `WHERE` keeps the Perl zero date out; a value `perl_ms` cannot read is
/// dropped here). `--history-only` does not call this: it never writes a
/// vehicle.
async fn read_history_floors(pool: &MySqlPool) -> Result<HashMap<String, i64>, sqlx::Error>
  {
  let rows = sqlx::query("SELECT vehicleid, MIN(CAST(h_timestamp AS CHAR)) AS oldest FROM ovms_historicalmessages WHERE h_timestamp > '1000-01-01 00:00:00' GROUP BY vehicleid").fetch_all(pool).await?;
  let mut floors = HashMap::with_capacity(rows.len());
  for row in rows
    {
    let vehicleid: String = row.try_get(0)?;
    let oldest: String = row.try_get(1)?;
    let oldest = perl_ms(&oldest);
    if oldest > 0
      {
      floors.insert(vehicleid, oldest);
      }
    }
  Ok(floors)
  }

/// The Perl owner names `--history-only` needs for the owner check of
/// NOT-1 (SPEC §31 N2 B): the owner of a history row must be the owner
/// whose vehicle the full run kept, compared the way the full run compares
/// them. Only owners the full run would have mapped take part: not
/// `deleted`, a name the §9.1 rule accepts, and the first of a name two
/// Perl accounts share. One read-only query.
async fn read_owner_names(pool: &MySqlPool) -> Result<HashMap<i64, String>, Stop>
  {
  let rows = sqlx::query("SELECT CAST(owner AS SIGNED) AS owner, name FROM ovms_owners WHERE CAST(deleted AS SIGNED) = 0 ORDER BY owner").fetch_all(pool).await.map_err(read_error)?;
  let mut names = HashMap::with_capacity(rows.len());
  let mut seen = HashSet::new();
  for row in rows
    {
    let owner = column_i64(&row, "owner")?;
    let name = column_string(&row, "name")?;
    if !username_ok(&name)
      {
      continue;
      }
    if !seen.insert(name.to_ascii_lowercase())
      {
      continue;
      }
    names.insert(owner, name);
    }
  Ok(names)
  }

/// A store error about one row's own data (SPEC §18): the validation kind
/// is mapped by variant, never by matching the message. `Invalid` is a row
/// the store refuses for that row's data and becomes an `invalid_row` skip;
/// every other kind (`Backend`, `Constraint`, `NotFound`, and the rest) is
/// about the run, not the row, and stops it with exit 1.
fn row_refused(err: &StoreError) -> Option<String>
  {
  match err
    {
    StoreError::Invalid(message) => Some(field_name(message)),
    _ => None,
    }
  }

/// The field name of a store validation message for the report: the
/// message is `{field} length` or `{field} must match …`, so the field is
/// the text before that suffix. The value itself is never part of the
/// message, so this cannot leak one (SPEC §18).
fn field_name(message: &str) -> String
  {
  let field = match message.split_once(" must match ")
    {
    Some((field, _)) => field,
    None => message,
    };
  field.strip_suffix(" length").unwrap_or(field).to_string()
  }

/// A Perl name for the report (SPEC §18): control characters and
/// non-printable bytes as `\xNN`, so the report stays one line per skip
/// and cannot inject terminal escapes. ASCII printables pass through;
/// every other byte, including the bytes of a multi-byte character, is
/// escaped with an uppercase hexadecimal value.
fn escape(name: &str) -> String
  {
  let mut out = String::with_capacity(name.len());
  for byte in name.bytes()
    {
    if (0x20..=0x7e).contains(&byte)
      {
      out.push(byte as char);
      }
      else
      {
      out.push_str(&format!("\\x{byte:02X}"));
      }
    }
  out
  }

/// An integer column; a SQL `NULL` reads as `0`.
fn column_i64(row: &sqlx::mysql::MySqlRow, name: &str) -> Result<i64, Stop>
  {
  Ok(row.try_get::<Option<i64>, _>(name).map_err(read_error)?.unwrap_or(0))
  }

/// A text column; a SQL `NULL` reads as empty.
fn column_string(row: &sqlx::mysql::MySqlRow, name: &str) -> Result<String, Stop>
  {
  Ok(row.try_get::<Option<String>, _>(name).map_err(read_error)?.unwrap_or_default())
  }

/// A Perl `YYYY-MM-DD HH:MM:SS` UTC datetime as epoch milliseconds. The
/// Perl server writes UTC (the dump sets `TIME_ZONE='+00:00'`); anything
/// unreadable, including the Perl zero date, becomes the epoch.
fn perl_ms(text: &str) -> i64
  {
  let bytes = text.as_bytes();
  if bytes.len() != 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b' ' || bytes[13] != b':' || bytes[16] != b':'
    {
    return 0;
    }
  let number = |range: std::ops::Range<usize>| -> Option<i64> { std::str::from_utf8(&bytes[range]).ok()?.parse().ok() };
  let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
    (
    number(0..4),
    number(5..7),
    number(8..10),
    number(11..13),
    number(14..16),
    number(17..19),
    )
    else
    {
    return 0;
    };
  if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59
    {
    return 0;
    }
  (days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000
  }

/// Days from 1970-01-01 for a proleptic Gregorian date (Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64
  {
  let shifted = year - i64::from(month <= 2);
  let era = if shifted >= 0 { shifted } else { shifted - 399 } / 400;
  let year_of_era = shifted - era * 400;
  let month_of_year = month + if month > 2 { -3 } else { 9 };
  let day_of_year = (153 * month_of_year + 2) / 5 + day - 1;
  let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
  era * 146_097 + day_of_era - 719_468
  }

/// One `ovms_historicalmessages` row. Datetimes arrive cast to text, so a
/// Perl zero date reaches the parser instead of the decoder.
struct PerlHistory
  {
  owner: i64,
  vehicleid: String,
  h_timestamp: String,
  h_recordtype: String,
  h_recordnumber: i64,
  h_data: String,
  h_expires: String,
  }

/// The history page size: rows read per `SELECT` (SPEC §18: the table can
/// hold millions of rows, so no read is unbounded).
const HISTORY_PAGE: usize = 5_000;

/// `--history-only` writes at most this many rows, then pauses (SPEC §26.14).
const HISTORY_WRITE_BATCH: usize = 1_000;

/// The default pause between `--history-only` write batches, in milliseconds.
const HISTORY_BATCH_PAUSE_MS: u64 = 50;

/// Progress goes to STDERR every this many rows read (SPEC §18).
const HISTORY_PROGRESS: u64 = 100_000;

/// The keyset cursor for the next history page: the Perl primary key of the
/// last row read, `(owner, vehicleid, h_recordtype, h_recordnumber,
/// h_timestamp)`.
struct HistoryCursor
  {
  owner: i64,
  vehicleid: String,
  record_type: String,
  record_number: i64,
  timestamp: String,
  }

/// One bounded page of `ovms_historicalmessages`, in Perl primary-key
/// order. The first page has no cursor and reads from the top; every later
/// page continues strictly after the last row of the previous one, so no
/// row is read twice and none is skipped.
async fn read_history_page(pool: &MySqlPool, page: usize, cursor: Option<&HistoryCursor>) -> Result<Vec<PerlHistory>, Stop>
  {
  let sql = match cursor
    {
    None => "SELECT CAST(owner AS SIGNED) AS owner, vehicleid, CAST(h_timestamp AS CHAR) AS h_timestamp, h_recordtype, CAST(h_recordnumber AS SIGNED) AS h_recordnumber, h_data, CAST(h_expires AS CHAR) AS h_expires FROM ovms_historicalmessages ORDER BY owner, vehicleid, h_recordtype, h_recordnumber, h_timestamp LIMIT ?",
    // The cursor is spelled out as disjoint key ranges, not as the row
    // comparison `(owner, …, h_timestamp) > (?, …, ?)`: MariaDB plans the
    // row comparison as a scan of the whole primary key from the start, so
    // every page cost more than the one before (about 1 s per page half way
    // through a 3-million-row table). The ranges below select the same rows
    // and are a range read on PRIMARY (15 ms per page there).
    Some(_) => "SELECT CAST(owner AS SIGNED) AS owner, vehicleid, CAST(h_timestamp AS CHAR) AS h_timestamp, h_recordtype, CAST(h_recordnumber AS SIGNED) AS h_recordnumber, h_data, CAST(h_expires AS CHAR) AS h_expires FROM ovms_historicalmessages \
      WHERE owner > ? \
      OR (owner = ? AND vehicleid > ?) \
      OR (owner = ? AND vehicleid = ? AND h_recordtype > ?) \
      OR (owner = ? AND vehicleid = ? AND h_recordtype = ? AND h_recordnumber > ?) \
      OR (owner = ? AND vehicleid = ? AND h_recordtype = ? AND h_recordnumber = ? AND h_timestamp > ?) \
      ORDER BY owner, vehicleid, h_recordtype, h_recordnumber, h_timestamp LIMIT ?",
    };
  let mut query = sqlx::query(sql);
  if let Some(cursor) = cursor
    {
    query = query
      .bind(cursor.owner)
      .bind(cursor.owner).bind(&cursor.vehicleid)
      .bind(cursor.owner).bind(&cursor.vehicleid).bind(&cursor.record_type)
      .bind(cursor.owner).bind(&cursor.vehicleid).bind(&cursor.record_type).bind(cursor.record_number)
      .bind(cursor.owner).bind(&cursor.vehicleid).bind(&cursor.record_type).bind(cursor.record_number).bind(&cursor.timestamp);
    }
  let rows = query.bind(i64::try_from(page).unwrap_or(i64::MAX)).fetch_all(pool).await.map_err(read_error)?;
  let mut page_rows = Vec::with_capacity(rows.len());
  for row in rows
    {
    page_rows.push(PerlHistory
      {
      owner: column_i64(&row, "owner")?,
      vehicleid: column_string(&row, "vehicleid")?,
      h_timestamp: column_string(&row, "h_timestamp")?,
      h_recordtype: column_string(&row, "h_recordtype")?,
      h_recordnumber: column_i64(&row, "h_recordnumber")?,
      h_data: column_string(&row, "h_data")?,
      h_expires: column_string(&row, "h_expires")?,
      });
    }
  Ok(page_rows)
  }

#[derive(Default)]
struct Counts
  {
  created: u64,
  kept: u64,
  skipped: u64,
  }

/// The `history` report line (SPEC §18): `imported`, `skipped_expired`,
/// `skipped_existing`, `skipped_unknown_vehicle` and, since SEC0-4,
/// `skipped_invalid_vehicle`, and since §31 N2 B `skipped_before_vehicle`.
#[derive(Default)]
struct HistoryCounts
  {
  imported: u64,
  skipped_expired: u64,
  skipped_existing: u64,
  skipped_unknown_vehicle: u64,
  skipped_invalid_vehicle: u64,
  skipped_before_vehicle: u64,
  skipped_location: u64,
  skipped_utilisation: u64,
  }

struct Skip
  {
  entity: &'static str,
  name: String,
  reason: &'static str,
  note: Option<String>,
  }

/// The one import pass. Every lookup honours the natural key, so a second
/// run keeps everything; every write is a single row on its own.
struct RunState
  {
  core: CoreStore,
  /// Open only when `--history` ran (SPEC §18).
  history_store: Option<HistoryStore>,
  /// A dry run against a history store that still needs migrations reads an
  /// empty store without touching it.
  history_empty: bool,
  history_would_migrate: bool,
  data_key: Option<DataKey>,
  dry_run: bool,
  /// A dry run against a store that still needs migrations reads an empty
  /// store without touching it.
  store_empty: bool,
  would_migrate: bool,
  users: Counts,
  vehicles: Counts,
  tokens: Counts,
  push: Counts,
  records: Counts,
  history: HistoryCounts,
  /// `history.max_lifetime_days` (§7.5), read once for the run.
  max_lifetime_days: u32,
  /// The history page size, `0` for the default (test hook).
  history_page_size: usize,
  /// `--history-only`: write batches of at most 1000 and pause between them.
  history_only: bool,
  batch_pause_ms: u64,
  batch_pauses: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
  skips: Vec<Skip>,
  /// Perl numeric owner -> username in the new store, for the owners that
  /// were imported or already there.
  owner_names: HashMap<i64, String>,
  /// Canonical usernames seen this run, so a second Perl account with the
  /// same name is `username_taken` on every run.
  names_seen: HashSet<String>,
  /// Canonical vehicle id -> the owner name that kept it, this run or in
  /// the store.
  vehicles_seen: HashMap<String, String>,
  /// Canonical vehicle id -> the app ids already registered for it, in the
  /// store or this run.
  push_seen: HashMap<String, HashSet<String>>,
  /// The `(vehicle key, code)` rows the store already holds, read once when
  /// the records phase first needs them (SPEC §18: a natural key, so an
  /// existing row is kept and never overwritten).
  records_existing: HashSet<(String, char)>,
  /// The `(vehicle key, code)` rows written this run, so a Perl duplicate
  /// (the same vehicle under two owners) is `kept`, not written twice.
  records_seen: HashSet<(String, char)>,
  /// Whether `records_existing` has been read this run.
  records_loaded: bool,
  /// Canonical vehicle id -> the lowest Perl `owner` of a kept `ovms_cars`
  /// row. `--history-only` fills this so a later owner's history row is
  /// skipped; a full run leaves it empty and uses `owner_names` instead.
  car_winners: HashMap<String, i64>,
  /// Raw Perl vehicle id -> the oldest `h_timestamp` of that id in
  /// `ovms_historicalmessages`, in epoch milliseconds (SPEC §31 N2 B). A
  /// full run fills this; the created_at of an imported vehicle is the
  /// earlier of the car row's `changed` and this value. Empty when the
  /// table was missing or unreadable (one WARN, the run continues).
  history_floor: HashMap<String, i64>,
  /// Canonical vehicle id -> the store vehicle's `created_at`, read once
  /// per vehicle. `--history-only` uses it for the N2 B row floor.
  vehicle_created: HashMap<String, i64>,
  }

impl RunState
  {
  /// The username a Perl numeric owner maps to, or `None` when that owner
  /// was skipped or is unknown. The user may exist only in this run (a dry
  /// run on an unmigrated store), so the store is consulted separately.
  fn owner_name(&self, owner: i64) -> Option<String>
    {
    self.owner_names.get(&owner).cloned()
    }

  /// The store id of a user this run imported or kept. A dry run writes no
  /// user, so one it would create has no id, in a store without tables and in
  /// a migrated one alike; nothing is written there, so `0` is never used.
  async fn store_user_id(&self, username: &str) -> Result<i64, Stop>
    {
    if self.store_empty
      {
      return Ok(0);
      }
    match self.core.get_user_by_username(username).await
      {
      Ok(user) => Ok(user.id),
      Err(StoreError::NotFound) if self.dry_run => Ok(0),
      Err(StoreError::NotFound) => Err(Stop::Fail(format!("users: {username} vanished mid-import"))),
      Err(err) => Err(Stop::Fail(format!("users: {err}"))),
      }
    }

  /// The store user with a username, or `None`. A dry run without tables
  /// reads no store, so nothing exists yet.
  async fn user_by_name(&self, username: &str) -> Result<Option<ovms_store::User>, Stop>
    {
    if self.store_empty
      {
      return Ok(None);
      }
    match self.core.get_user_by_username(username).await
      {
      Ok(user) => Ok(Some(user)),
      Err(StoreError::NotFound) => Ok(None),
      Err(err) => Err(Stop::Fail(format!("users: {err}"))),
      }
    }

  /// The store vehicle with an id, or `None`. A dry run without tables
  /// reads no store.
  async fn vehicle_by_id(&self, vehicle_id: &str) -> Result<Option<ovms_store::Vehicle>, Stop>
    {
    if self.store_empty
      {
      return Ok(None);
      }
    match self.core.get_vehicle(vehicle_id).await
      {
      Ok(vehicle) => Ok(Some(vehicle)),
      // SEC0-4: an id `canonical` refuses (whitespace, `,`, `/`, `+`, `#`,
      // …) is "not found" for the phases, never a run failure; the phase's
      // own `vehicle_id_ok` check has already reported such a row as
      // `invalid_vehicle_id`.
      Err(StoreError::NotFound) | Err(StoreError::Invalid(_)) => Ok(None),
      Err(err) => Err(Stop::Fail(format!("vehicles: {err}"))),
      }
    }

  /// Users (SPEC §18, `ovms_owners` row). The natural key is the canonical
  /// username. `deleted=1` is skipped; `status=0` creates a disabled user;
  /// `mail` is lower-cased, empty is none, a taken address is left empty;
  /// `pass` is stored as `password_hash` through the `users.create` rule
  /// (§9.1): only a Drupal `$S$` hash, anything else creates the user with
  /// no password and is reported `hash_unsupported`. Not admin,
  /// `email_verified` true, `changed` is `created_at`.
  async fn import_users(&mut self, owners: &[PerlOwner]) -> Result<(), Stop>
    {
    for owner in owners
      {
      if owner.deleted != 0
        {
        self.skip("users", &owner.name, "deleted");
        self.users.skipped += 1;
        continue;
        }
      if !username_ok(&owner.name)
        {
        self.skip("users", &owner.name, "invalid_username");
        self.users.skipped += 1;
        continue;
        }
      let key = owner.name.to_ascii_lowercase();
      if self.names_seen.contains(&key)
        {
        self.skip("users", &owner.name, "username_taken");
        self.users.skipped += 1;
        continue;
        }
      match self.user_by_name(&owner.name).await?
        {
        // An existing row is kept and never overwritten (SPEC §18).
        Some(existing) =>
          {
          self.names_seen.insert(key);
          self.owner_names.insert(owner.owner, existing.username);
          self.users.kept += 1;
          }
        None =>
          {
          let mail = owner.mail.trim();
          let mut email = None;
          if !mail.is_empty()
            {
            let lower = mail.to_ascii_lowercase();
            if self.lookup_email(&lower).await?
              {
              self.skip("users", &owner.name, "email_taken");
              }
            else
              {
              email = Some(lower);
              }
            }
          let password_hash = match drupal_hash_ok(&owner.pass)
            {
            true => Some(owner.pass.clone()),
            false =>
              {
              self.skip("users", &owner.name, "hash_unsupported");
              None
              },
            };
          let created = NewUser
            {
            username: owner.name.clone(),
            email,
            email_verified: true,
            password_hash,
            must_change_password: false,
            disabled: owner.status == 0,
            is_admin: false,
            self_registered: false,
            registration_address: None,
            created_at: perl_ms(&owner.changed),
            };
          // A dry run writes nothing (SPEC §18); the row counts as created.
          if self.dry_run
            {
            self.names_seen.insert(key);
            self.owner_names.insert(owner.owner, owner.name.clone());
            self.users.created += 1;
            continue;
            }
          match self.core.create_user(&created).await
            {
            Ok(user) =>
              {
              self.names_seen.insert(key);
              self.owner_names.insert(owner.owner, user.username);
              self.users.created += 1;
              }
            Err(StoreError::Conflict) =>
              {
              self.skip("users", &owner.name, "username_taken");
              self.users.skipped += 1;
              }
            // SPEC §18: an address the store rejects does not stop the run;
            // the user is created with no email and reported `email_invalid`.
            // The username was already checked, so an `Invalid` here is the
            // address; the retry keeps everything else.
            Err(StoreError::Invalid(_)) if created.email.is_some() =>
              {
              let without_email = NewUser
                {
                email: None,
                ..created.clone()
                };
              match self.core.create_user(&without_email).await
                {
                Ok(user) =>
                  {
                  self.skip("users", &owner.name, "email_invalid");
                  self.names_seen.insert(key);
                  self.owner_names.insert(owner.owner, user.username);
                  self.users.created += 1;
                  }
                // One bad row never stops the run (SPEC §18); the
                // username was already checked, so a second `Invalid`
                // is not reachable, but a refused row is skipped, not
                // fatal, either way.
                Err(err) =>
                  {
                  match row_refused(&err)
                    {
                    Some(field) =>
                      {
                      self.skip_with_note("users", &owner.name, "invalid_row", field);
                      self.users.skipped += 1;
                      }
                    None => return Err(Stop::Fail(format!("users: {err}"))),
                    }
                  }
                }
              }
            Err(err) =>
              {
              match row_refused(&err)
                {
                // One bad row never stops the run (SPEC §18): the row
                // is skipped with the field the store named, and a
                // re-run finishes it.
                Some(field) =>
                  {
                  self.skip_with_note("users", &owner.name, "invalid_row", field);
                  self.users.skipped += 1;
                  }
                None => return Err(Stop::Fail(format!("users: {err}"))),
                }
              }
            }
          }
        }
      }
    Ok(())
    }

  /// Whether an address is already used by another user. False when the dry
  /// run has no tables to read: the store looks empty, so no address is
  /// taken yet.
  async fn lookup_email(&self, email: &str) -> Result<bool, Stop>
    {
    if self.store_empty
      {
      return Ok(false);
      }
    match self.core.get_user_by_email(email).await
      {
      Ok(_) => Ok(true),
      Err(StoreError::NotFound) => Ok(false),
      Err(err) => Err(Stop::Fail(format!("users: {err}"))),
      }
    }

  /// Vehicles (SPEC §18, `ovms_cars` row). The natural key is the canonical
  /// vehicle id. The owner is found by `owner` to the imported or existing
  /// name; `carpass` becomes the vehicle password, sealed (§9.2) and kept
  /// at any length; only an empty `carpass` is skipped. `deleted=1`,
  /// `v_type` other than `CAR`, a bad id, the server's own vehicle id and a
  /// skipped owner are skipped. `limits.vehicles_per_user` is not applied.
  /// An id that only fails the rule because of leading or trailing
  /// whitespace is imported under the trimmed id and reported
  /// `vehicle_id_trimmed`; a trimmed id another Perl vehicle already has is
  /// `vehicle_id_collision` (owner decision, 2026-12-18).
  async fn import_vehicles(&mut self, cars: &[PerlCar]) -> Result<(), Stop>
    {
    for car in cars
      {
      if car.deleted != 0
        {
        self.skip("vehicles", &car.vehicleid, "deleted");
        self.vehicles.skipped += 1;
        continue;
        }
      // Owner decision 2026-12-18: MariaDB compares with PAD SPACE, so the
      // Perl server matched the module's clean id to a row stored with
      // leading or trailing whitespace. A row that only fails the §9.1
      // rule because of that whitespace is imported under the trimmed id;
      // a row the rule refuses for any other reason is skipped as before.
      let Some(vehicle_id) = stored_vehicle_id(&car.vehicleid)
        else
        {
        self.skip("vehicles", &car.vehicleid, "invalid_vehicle_id");
        self.vehicles.skipped += 1;
        continue;
        };
      let was_trimmed = vehicle_id != car.vehicleid;
      let Some(owner_name) = self.owner_name(car.owner)
        else
        {
        self.skip("vehicles", &car.vehicleid, "owner_skipped");
        self.vehicles.skipped += 1;
        continue;
        };
      // A `v_type` other than `CAR` is not a vehicle the server tracks
      // (the Perl server keeps its own registrations as `SERVER` rows,
      // `ApiV2.pm:501`), and the server's own demo id is reserved.
      if car.v_type != "CAR" || vehicle_id.eq_ignore_ascii_case(DEMO_VEHICLE)
        {
        self.skip("vehicles", &car.vehicleid, "server_vehicle");
        self.vehicles.skipped += 1;
        continue;
        }
      let key = vehicle_id.to_ascii_lowercase();
      if self.vehicles_seen.contains_key(&key)
        {
        if was_trimmed
          {
          // The trimmed id is another Perl vehicle's id: the whitespace
          // row is skipped and both ids are named, the old one quoted so
          // its whitespace is visible.
          self.skip_with_note("vehicles", &quoted(&car.vehicleid), "vehicle_id_collision", format!("collides with {vehicle_id}"));
          self.vehicles.skipped += 1;
          }
          else
          {
          let kept_owner = self.vehicles_seen[&key].clone();
          self.taken(&car.vehicleid, &kept_owner, &owner_name);
          }
        continue;
        }
      match self.vehicle_by_id(&vehicle_id).await?
        {
        Some(existing) =>
          {
          // The row exists in the store. It is kept; when the Perl owner is
          // not the store owner the conflict is still reported, naming both.
          let store_owner = match self.core.get_user(existing.owner_id).await
            {
            Ok(user) => user.username,
            Err(err) => return Err(Stop::Fail(format!("vehicles: {err}"))),
            };
          if store_owner.eq_ignore_ascii_case(&owner_name)
            {
            self.vehicles.kept += 1;
            }
            else
            {
            self.taken(&car.vehicleid, &store_owner, &owner_name);
            }
          if was_trimmed
            {
            self.trimmed(&car.vehicleid, &vehicle_id);
            }
          self.vehicles_seen.insert(key, store_owner);
          }
        None =>
          {
          if car.carpass.is_empty()
            {
            self.skip("vehicles", &car.vehicleid, "password_empty");
            self.vehicles.skipped += 1;
            continue;
            }
          // `limits.vehicles_per_user` is not applied (SPEC §18).
          if self.dry_run
            {
            self.vehicles.created += 1;
            self.vehicles_seen.insert(key, owner_name);
            if was_trimmed
              {
              self.trimmed(&car.vehicleid, &vehicle_id);
              }
            }
            else
            {
            let owner_id = self.store_user_id(&owner_name).await?;
            if self.create_vehicle(car, &vehicle_id, owner_id).await?
              {
              self.vehicles.created += 1;
              // Only a row that landed owns its id: a refused row is
              // reported and its push rows find no vehicle.
              self.vehicles_seen.insert(key, owner_name);
              if was_trimmed
                {
                self.trimmed(&car.vehicleid, &vehicle_id);
                }
              }
            }
          }
        }
      }
    Ok(())
    }

  /// SPEC §18: a vehicle id that two Perl owners share is kept for the
  /// first and reported for the rest, naming both owners.
  fn taken(&mut self, vehicle_id: &str, kept: &str, skipped: &str)
    {
    self.skip_with_note("vehicles", vehicle_id, "vehicle_id_taken", format!("kept owner {kept}, skipped owner {skipped}"));
    self.vehicles.skipped += 1;
    }

  /// The `vehicle_id_trimmed` report line (owner decision, 2026-12-18):
  /// the Perl id as stored, quoted so the whitespace is visible, and the
  /// id the vehicle is stored under.
  fn trimmed(&mut self, old: &str, vehicle_id: &str)
    {
    self.skip_with_note("vehicles", &quoted(old), "vehicle_id_trimmed", format!("-> {vehicle_id}"));
    }

  /// One row, one write: seal `carpass` as the vehicle password (§9.2) and
  /// insert. Only the real write path calls this. `vehicle_id` is the id
  /// the row is stored under (the trimmed id, when the Perl id carried
  /// surrounding whitespace). Returns whether the row was created; a row
  /// the store refuses for its own data is reported `invalid_row` and not
  /// created, without stopping the run (SPEC §18).
  async fn create_vehicle(&mut self, car: &PerlCar, vehicle_id: &str, owner_id: i64) -> Result<bool, Stop>
    {
    // SPEC §18: `telephone` becomes `phone` when it fits the rule of §9.1;
    // otherwise the vehicle is imported with no phone and the report says
    // `phone_invalid`.
    let phone = if ovms_store::phone_ok(&car.telephone)
      {
      car.telephone.clone()
      }
    else
      {
      let note = format!("telephone is {} characters", car.telephone.chars().count());
      self.skip_with_note("vehicles", &car.vehicleid, "phone_invalid", note);
      String::new()
      };
    let data_key = self.data_key.as_ref().expect("the data key exists outside a dry run");
    let (nonce, ciphertext) = match data_key.seal(&vehicle_aad(vehicle_id), car.carpass.as_bytes())
      {
      Ok(sealed) => sealed,
      Err(err) => return Err(Stop::Fail(format!("vehicles: {err}"))),
      };
    let created = NewVehicle
      {
      vehicle_id: vehicle_id.to_string(),
      owner_id,
      name: if car.vehiclename.is_empty() { None } else { Some(car.vehiclename.clone()) },
      password_nonce: nonce.to_vec(),
      password_ciphertext: ciphertext,
      is_public: false,
      disabled: false,
      created_at: self.vehicle_created_at_floor(car),
      phone,
      };
    match self.core.create_vehicle(&created).await
      {
      Ok(_) =>
        {
        // SPEC §18: `v_ptoken` becomes the vehicle's `ptoken` (§7.6). An
        // empty token leaves the row's own empty one.
        if !car.v_ptoken.is_empty()
          {
          self.core.save_vehicle_records(vehicle_id, &[], None, &car.v_ptoken, None).await.map_err(|err| Stop::Fail(format!("vehicles: {err}")))?;
          }
        Ok(true)
        }
      Err(err) =>
        {
        match row_refused(&err)
          {
          Some(field) =>
            {
            self.skip_with_note("vehicles", &car.vehicleid, "invalid_row", field);
            self.vehicles.skipped += 1;
            Ok(false)
            }
          None => Err(Stop::Fail(format!("vehicles: {err}"))),
          }
        }
      }
    }

  /// API tokens (SPEC §18, `ovms_apitokens` row). The natural key is the
  /// SHA-256 of `token`; only the hash is stored. `permit` words map to
  /// permissions (§9.2) and are kept as `legacy_permit`; `purpose` is
  /// `legacy_purpose`; the last 4 characters are `legacy_tail`;
  /// `application` is the name.
  async fn import_tokens(&mut self, tokens: &[PerlToken]) -> Result<(), Stop>
    {
    for token in tokens
      {
      let Some(user_name) = self.owner_name(token.owner)
        else
        {
        self.skip("tokens", &token.owner.to_string(), "owner_skipped");
        self.tokens.skipped += 1;
        continue;
        };
      let user_id = self.store_user_id(&user_name).await?;
      let hash = sha256(token.token.as_bytes());
      // The permit word maps once (§9.2). Perl keeps one free-text word; a
      // word the mapping does not know is dropped: the key is imported with
      // no permissions from it and reported `permit_unknown` with the word
      // escaped, once per token. The word itself is still kept as
      // `legacy_permit`, and a key with no permissions is visible in the
      // report through this line on every run.
      let mapped = match legacy_permissions(&token.permit)
        {
        Some(mapped) => mapped,
        None =>
          {
          self.skip_with_note("tokens", &user_name, "permit_unknown", format!("permit {}", token.permit));
          Vec::new()
          },
        };
      match self.key_by_hash(&hash).await?
        {
        Some(existing) =>
          {
          if existing.user_id == user_id
            {
            self.tokens.kept += 1;
            }
            else
            {
            self.skip("tokens", &user_name, "token_owner_differs");
            self.tokens.skipped += 1;
            }
          }
        None =>
          {
          let created = NewApiKey
            {
            id: key_id(),
            user_id,
            // `ApiHttpCore.pm:185-187`: an empty application is
            // `notspecified`, the same default the v1 route applies.
            name: if token.application.is_empty() { "notspecified".to_string() } else { token.application.clone() },
            format: KeyFormat::Legacy,
            secret_hash: hash.to_vec(),
            permissions: mapped,
            expires_at: None,
            created_at: perl_ms(&token.created),
            legacy_permit: Some(token.permit.clone()),
            legacy_purpose: Some(token.purpose.clone()),
            legacy_tail: Some(tail(&token.token)),
            };
          // A dry run writes nothing (SPEC §18); the row counts as created.
          if self.dry_run
            {
            self.tokens.created += 1;
            continue;
            }
          match self.core.create_api_key(&created).await
            {
            Ok(_) => self.tokens.created += 1,
            // One bad row never stops the run (SPEC §18): the row is
            // skipped with the field the store named.
            Err(err) =>
              {
              match row_refused(&err)
                {
                Some(field) =>
                  {
                  self.skip_with_note("tokens", &user_name, "invalid_row", field);
                  self.tokens.skipped += 1;
                  }
                None => return Err(Stop::Fail(format!("tokens: {err}"))),
                }
              }
            }
          }
        }
      }
    Ok(())
    }

  /// The stored API key with a secret hash, or `None`. A dry run without
  /// tables reads no store.
  async fn key_by_hash(&self, hash: &[u8; 32]) -> Result<Option<ovms_store::ApiKey>, Stop>
    {
    if self.store_empty
      {
      return Ok(None);
      }
    match self.core.get_api_key_by_hash(hash).await
      {
      Ok(key) => Ok(Some(key)),
      Err(StoreError::NotFound) => Ok(None),
      Err(err) => Err(Stop::Fail(format!("tokens: {err}"))),
      }
    }

  /// Push registrations (SPEC §18, `ovms_notifies` row). The natural key is
  /// (user, vehicle, `appid`); the user is the vehicle's owner in the store,
  /// and the vehicle must exist or be imported. A row whose Perl `owner` is
  /// not the owner of the kept vehicle (for example the second owner of a
  /// duplicate vehicle id) is skipped as `owner_skipped`; a push
  /// registration is never imported under another user.
  async fn import_push(&mut self, notifies: &[PerlNotify]) -> Result<(), Stop>
    {
    for notify in notifies
      {
      // SEC0-4, with the PAD SPACE trim of the owner decision 2026-12-18:
      // the row joins its vehicle the way Perl compared ids, with the
      // surrounding whitespace removed, so the trimmed vehicle keeps its
      // registrations; a row the rule refuses for any other reason is
      // skipped and one bad row never stops the run (SPEC §18).
      let Some(vehicle_id) = stored_vehicle_id(&notify.vehicleid)
        else
        {
        self.skip("push", &notify.vehicleid, "invalid_vehicle_id");
        self.push.skipped += 1;
        continue;
        };
      // A registration the Perl server had switched off is never imported
      // as active (SPEC §18); the row's own property is checked first.
      if notify.active == 0
        {
        self.skip("push", &notify.vehicleid, "inactive");
        self.push.skipped += 1;
        continue;
        }
      let key = vehicle_id.to_ascii_lowercase();
      // The vehicle must exist or have been imported this run, and its
      // owner is the user the registration belongs to: the store owner, or
      // the Perl owner that kept the vehicle this run.
      let kept_owner = match self.vehicle_by_id(&vehicle_id).await?
        {
        Some(vehicle) =>
          {
          let owner = match self.core.get_user(vehicle.owner_id).await
            {
            Ok(user) => user.username,
            Err(err) => return Err(Stop::Fail(format!("push: {err}"))),
            };
          Some(owner)
          }
        None => self.vehicles_seen.get(&key).cloned(),
        };
      let Some(kept_owner) = kept_owner
        else
        {
        self.skip("push", &notify.vehicleid, "vehicle_missing");
        self.push.skipped += 1;
        continue;
        };
      // The registration is never imported under another user (SPEC §18).
      let Some(registration_owner) = self.owner_name(notify.owner)
        else
        {
        self.skip("push", &notify.vehicleid, "owner_skipped");
        self.push.skipped += 1;
        continue;
        };
      if !registration_owner.eq_ignore_ascii_case(&kept_owner)
        {
        self.skip("push", &notify.vehicleid, "owner_skipped");
        self.push.skipped += 1;
        continue;
        }
      // The app ids the store already holds for this vehicle, read once.
      // A row that is already there is kept, never overwritten, so the
      // import never lets the store's upsert touch an existing row.
      let seen = if self.push_seen.contains_key(&key)
        {
        self.push_seen.get_mut(&key).expect("checked")
        }
        else
        {
        let apps = self.store_push_apps(&vehicle_id).await?;
        self.push_seen.entry(key).or_insert(apps)
        };
      if seen.contains(&notify.appid)
        {
        self.push.kept += 1;
        continue;
        }
      if self.dry_run
        {
        seen.insert(notify.appid.clone());
        self.push.created += 1;
        continue;
        }
      let created = NewPush
        {
        vehicle_id,
        app_id: notify.appid.clone(),
        push_type: notify.pushtype.clone(),
        key_type: notify.pushkeytype.clone(),
        token: notify.pushkeyvalue.clone(),
        at: perl_ms(&notify.lastupdated),
        // SPEC §25 decision 21: the import brings Perl's email targets in
        // as verified — they were in use at cut-over.
        verified: true,
        sid: None,
        api_key_id: None,
        types: None,
        name: None,
        via: None,
        };
      match self.core.upsert_push(&created).await
        {
        Ok(_) =>
          {
          seen.insert(notify.appid.clone());
          self.push.created += 1;
          }
        // One bad row never stops the run (SPEC §18): the row is skipped
        // with the field the store named, and the app id is not marked
        // seen, so a re-run offers the row again.
        Err(err) =>
          {
          match row_refused(&err)
            {
            Some(field) =>
              {
              self.skip_with_note("push", &notify.vehicleid, "invalid_row", field);
              self.push.skipped += 1;
              }
            None => return Err(Stop::Fail(format!("push: {err}"))),
            }
          }
        }
      }
    Ok(())
    }

  /// The app ids the store already registers for a vehicle. An empty set
  /// when the dry run has no tables to read.
  async fn store_push_apps(&self, vehicle_id: &str) -> Result<HashSet<String>, Stop>
    {
    if self.store_empty
      {
      return Ok(HashSet::new());
      }
    match self.core.list_push(vehicle_id).await
      {
      Ok(rows) => Ok(rows.into_iter().map(|row| row.app_id).collect()),
      Err(err) => Err(Stop::Fail(format!("push: {err}"))),
      }
    }

  /// The records (SPEC §18, `ovms_carmessages` row; §7.6). The natural key
  /// is (vehicle, `m_code`); an existing row is kept and never overwritten.
  /// A row with `m_valid=0` is skipped as `inactive`; a code the server
  /// never stores is `invalid_row`; a vehicle that is not in the store
  /// under the Perl owner that kept it is `vehicle_missing` or
  /// `owner_skipped`. The vehicle's `last_update` becomes the newest
  /// `m_msgtime` and its `ptoken` stays what the store holds.
  async fn import_records(&mut self, messages: &[PerlCarMessage]) -> Result<(), Stop>
    {
    // The rows the store already holds, read once. A dry run without
    // tables has none.
    if !self.records_loaded && !self.store_empty
      {
      for row in self.core.load_vehicle_records().await.map_err(|err| Stop::Fail(format!("records: {err}")))?
        {
        self.records_existing.insert((row.vehicle_key.clone(), row.code));
        }
      }
    self.records_loaded = true;
    // Per vehicle: the rows to write, and the newest `m_msgtime` over all
    // of the vehicle's Perl rows, kept or written.
    let mut writes: HashMap<String, (Vec<NewVehicleRecord>, Option<i64>)> = HashMap::new();
    for row in messages
      {
      // SEC0-4, with the PAD SPACE trim of the owner decision 2026-12-18:
      // the row joins its vehicle the way Perl compared ids, with the
      // surrounding whitespace removed, so the trimmed vehicle keeps its
      // records; a row the rule refuses for any other reason is skipped
      // and one bad row never stops the run (SPEC §18).
      let Some(vehicle_id) = stored_vehicle_id(&row.vehicleid)
        else
        {
        self.skip("records", &row.vehicleid, "invalid_vehicle_id");
        self.records.skipped += 1;
        continue;
        };
      let key = vehicle_id.to_ascii_lowercase();
      // The vehicle must be in the store under the Perl owner that won it,
      // the same rule the push registrations follow: the store owner, or
      // the Perl owner that kept the vehicle this run.
      let kept_owner = match self.vehicle_by_id(&vehicle_id).await?
        {
        Some(vehicle) =>
          {
          let owner = match self.core.get_user(vehicle.owner_id).await
            {
            Ok(user) => user.username,
            Err(err) => return Err(Stop::Fail(format!("records: {err}"))),
            };
          Some(owner)
          }
        None => self.vehicles_seen.get(&key).cloned(),
        };
      let Some(kept_owner) = kept_owner
        else
        {
        self.skip("records", &row.vehicleid, "vehicle_missing");
        self.records.skipped += 1;
        continue;
        };
      let Some(row_owner) = self.owner_name(row.owner)
        else
        {
        self.skip("records", &row.vehicleid, "owner_skipped");
        self.records.skipped += 1;
        continue;
        };
      if !row_owner.eq_ignore_ascii_case(&kept_owner)
        {
        self.skip("records", &row.vehicleid, "owner_skipped");
        self.records.skipped += 1;
        continue;
        }
      if row.m_valid == 0
        {
        // A row the Perl server had invalidated is never imported (§18).
        self.skip("records", &row.vehicleid, "inactive");
        self.records.skipped += 1;
        continue;
        }
      // §7.1 stores the codes `[A-Za-z0-9]` except the server-owned ones;
      // a row for any other code is skipped (§18).
      let code = match record_code(&row.m_code)
        {
        Some(code) => code,
        None =>
          {
          self.skip_with_note("records", &row.vehicleid, "invalid_row", format!("code {}", escape(&row.m_code)));
          self.records.skipped += 1;
          continue;
          }
        };
      if row.m_msg.len() > 65_535 || row.m_ptoken.len() > 255
        {
        self.skip_with_note("records", &row.vehicleid, "invalid_row", format!("code {code} length"));
        self.records.skipped += 1;
        continue;
        }
      if self.records_existing.contains(&(key.clone(), code)) || self.records_seen.contains(&(key.clone(), code))
        {
        self.records.kept += 1;
        continue;
        }
      let msg_time = perl_ms(&row.m_msgtime);
      let entry = writes.entry(vehicle_id.clone()).or_insert_with(|| (Vec::new(), Some(msg_time)));
      entry.0.push(NewVehicleRecord
        {
        code,
        msg: row.m_msg.clone(),
        msg_time,
        paranoid: row.m_paranoid != 0,
        ptoken: row.m_ptoken.clone(),
        });
      entry.1 = Some(entry.1.map_or(msg_time, |held| held.max(msg_time)));
      self.records_seen.insert((key, code));
      self.records.created += 1;
      }
    if self.dry_run
      {
      return Ok(());
      }
    for (vehicle_id, (records, newest)) in writes
      {
      // The vehicle's `last_update` never moves back: the store may already
      // hold a newer one from a server that ran after an earlier import.
      let stored = self.vehicle_by_id(&vehicle_id).await?;
      let last_update = match (stored.as_ref().and_then(|vehicle| vehicle.last_update), newest)
        {
        (Some(stored), Some(newest)) => Some(stored.max(newest)),
        (stored, newest) => stored.or(newest),
        };
      // The vehicle's `ptoken` stays what the store holds: a vehicle
      // created this run already carries its Perl `v_ptoken`, a kept
      // vehicle keeps its own row (§18: never overwritten).
      let ptoken = stored.as_ref().map(|vehicle| vehicle.ptoken.clone()).unwrap_or_default();
      self.core.save_vehicle_records(&vehicle_id, &records, last_update, &ptoken, last_update).await.map_err(|err| Stop::Fail(format!("records: {err}")))?;
      }
    Ok(())
    }

  /// The history store opened by `--history` or `--history-only`.
  fn history_store(&self) -> &HistoryStore
    {
    self.history_store.as_ref().expect("--history opened the history store")
    }

  /// Write one page of history rows. A full run writes the page in one
  /// transaction. `--history-only` splits it into batches of at most 1000
  /// and pauses between them (SPEC §26.14); a dry run writes nothing.
  async fn write_history_batches(&self, batch: &[NewHistory]) -> Result<(), Stop>
    {
    if self.dry_run || batch.is_empty()
      {
      return Ok(());
      }
    let size = if self.history_only { HISTORY_WRITE_BATCH } else { batch.len() };
    // A page boundary does not end the pause between consecutive writes.
    let mut written = self.history.imported > 0;
    for chunk in batch.chunks(size.max(1))
      {
      if written && self.history_only && self.batch_pause_ms > 0
        {
        tokio::time::sleep(std::time::Duration::from_millis(self.batch_pause_ms)).await;
        if let Some(pauses) = &self.batch_pauses
          {
          pauses.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
          }
        }
      self.history_store().append_batch(chunk).await.map_err(|err| Stop::Fail(format!("history: {err}")))?;
      written = true;
      }
    Ok(())
    }

  /// The first-owner rule of the full run (SPEC §18), from `ovms_cars`
  /// alone: the lowest Perl `owner` of a vehicle id wins. `--history-only`
  /// records that winner so a history row of a later owner of the same id
  /// is counted `skipped_unknown_vehicle`, as the full run would skip it.
  /// The name is filled in from the store when the row is read; the vehicle
  /// is never written.
  fn note_car_winners(&mut self, cars: &[PerlCar])
    {
    let mut best: HashMap<String, i64> = HashMap::new();
    for car in cars
      {
      if car.deleted != 0 || car.v_type != "CAR"
        {
        continue;
        }
      let Some(vehicle_id) = stored_vehicle_id(&car.vehicleid)
      else
        {
        continue;
        };
      let key = vehicle_id.to_ascii_lowercase();
      match best.get(&key)
        {
        Some(owner) if *owner <= car.owner => {}
        _ =>
          {
          best.insert(key, car.owner);
          }
        }
      }
    self.car_winners = best;
    }

  /// History (`--history`, SPEC §18). `ovms_historicalmessages` is read in
  /// bounded pages keyed on the Perl primary key; each page is processed
  /// row by row and written in one transaction. Rows already past their
  /// (clamped) expiry, rows for vehicles that are not in the store under
  /// the Perl owner that won them, and rows whose natural key is already
  /// stored are skipped and counted; nothing else is ever overwritten.
  async fn import_history(&mut self, pool: &MySqlPool) -> Result<(), Stop>
    {
    let page = if self.history_page_size == 0
      {
      HISTORY_PAGE
      }
      else
      {
      self.history_page_size
      };
    // One clock for the whole run: a row that expires mid-run is expired.
    let now = unix_ms();
    let mut cursor: Option<HistoryCursor> = None;
    let mut read = 0u64;
    loop
      {
      let rows = read_history_page(pool, page, cursor.as_ref()).await?;
      if rows.is_empty()
        {
        break;
        }
      read += rows.len() as u64;
      if read / HISTORY_PROGRESS > (read - rows.len() as u64) / HISTORY_PROGRESS
        {
        eprintln!("import-perl: history: {read} rows read");
        }
      let mut batch: Vec<NewHistory> = Vec::with_capacity(rows.len());
      for row in &rows
        {
        if let Some(record) = self.history_row(row, now).await?
          {
          batch.push(record);
          }
        }
      // A full run writes one transaction per page (the server is stopped).
      // `--history-only` writes batches of at most 1000 and pauses between
      // them, so a live server's writers are not held behind one long
      // transaction (SPEC §26.14). A dry run writes nothing.
      self.write_history_batches(&batch).await?;
      self.history.imported += batch.len() as u64;
      if rows.len() < page
        {
        break;
        }
      let last = rows.last().expect("rows");
      cursor = Some(HistoryCursor
        {
        owner: last.owner,
        vehicleid: last.vehicleid.clone(),
        record_type: last.h_recordtype.clone(),
        record_number: last.h_recordnumber,
        timestamp: last.h_timestamp.clone(),
        });
      }
    Ok(())
    }

  /// One history row (SPEC §18): the vehicle must be in the store under the
  /// Perl owner that won it; the lifetime is clamped first (§7.5) and the
  /// expiry is re-checked after the clamp; a row whose natural key
  /// (vehicle, record type, record number, timestamp) is already stored is
  /// kept untouched. `Ok(None)` means the row was counted, not imported.
  async fn history_row(&mut self, row: &PerlHistory, now: i64) -> Result<Option<NewHistory>, Stop>
    {
    // SEC0-4, with the PAD SPACE trim of the owner decision 2026-12-18:
    // the row joins its vehicle the way Perl compared ids, with the
    // surrounding whitespace removed; a row the rule refuses for any other
    // reason is counted, not fatal. (The paging cursor keeps the raw Perl
    // id, the primary key the table is ordered by.)
    let Some(vehicle_id) = stored_vehicle_id(&row.vehicleid)
      else
      {
      self.history.skipped_invalid_vehicle += 1;
      return Ok(None);
      };
    let kept_owner = self.history_vehicle_owner(&vehicle_id, row.owner).await?;
    let row_owner = self.owner_name(row.owner);
    // The row is known when the store owner of its vehicle is the Perl
    // owner the full run kept (SPEC §18). `--history-only` reads
    // `ovms_owners` for the names, so a row whose owner is not the store
    // owner is refused here as in the full run (SPEC §31 N2 B, NOT-1).
    let known = match (&kept_owner, &row_owner)
      {
      (Some(kept), Some(owner)) => kept.eq_ignore_ascii_case(owner),
      _ => false,
      };
    if !known
      {
      self.history.skipped_unknown_vehicle += 1;
      return Ok(None);
      }
    // SPEC §18, §33.6: a Perl history row of type `L` is skipped; the
    // server keeps no location history. Only counted: a live database has
    // very many of them, so the skip list would grow without bound.
    if row.h_recordtype == "L"
      {
      self.history.skipped_location += 1;
      return Ok(None);
      }
    let timestamp = perl_ms(&row.h_timestamp);
    // SPEC §26.14: the running server adds to the traffic counters of the
    // current UTC day under the same key as Perl's row (midnight), so
    // `--history-only` leaves that day's counters to it. Only counted, like
    // the location rows.
    if self.history_only && row.h_recordtype == UTILISATION_TYPE && timestamp >= utilisation_window(now).0
      {
      self.history.skipped_utilisation += 1;
      return Ok(None);
      }
    // §31 N2 B: `--history-only` accepts a row only when its timestamp is
    // at or after the store vehicle's `created_at`. A vehicle an earlier
    // full run imported has its oldest Perl row as the floor, so all of
    // its rows pass; a vehicle registered after the cutover takes none.
    if self.history_only && timestamp < self.vehicle_created_at(&vehicle_id).await?
      {
      self.history.skipped_before_vehicle += 1;
      self.skip("history", &vehicle_id, "before_vehicle");
      return Ok(None);
      }
    // The new `lifetime` column is in seconds (the MP `H` path clamps and
    // stores seconds; `expires_at` is epoch milliseconds), so the lifetime
    // is the datetime difference in seconds.
    let lifetime = clamp_history_lifetime_days(self.max_lifetime_days, (perl_ms(&row.h_expires) - timestamp) / 1000);
    let expires_at = timestamp.saturating_add(lifetime.saturating_mul(1000));
    if expires_at <= now
      {
      self.history.skipped_expired += 1;
      return Ok(None);
      }
    if self.history_exists(&vehicle_id, &row.h_recordtype, row.h_recordnumber, timestamp).await?
      {
      self.history.skipped_existing += 1;
      return Ok(None);
      }
    Ok(Some(NewHistory
      {
      vehicle_id,
      record_type: row.h_recordtype.clone(),
      record_number: row.h_recordnumber,
      timestamp,
      lifetime,
      expires_at,
      data: row.h_data.clone(),
      // SPEC §33.7: an imported Perl row has no subtype.
      subtype: None,
      }))
    }

  /// The owner name of the vehicle's Perl winner: the owner this run kept
  /// it for, or, for a vehicle already in the store from an earlier run
  /// that this run's `ovms_cars` no longer carries, the store owner. `None`
  /// when the vehicle is not in the new store at all. `--history-only`
  /// reads no imported owners, so the name is the store owner's, and a row
  /// is refused unless its vehicle id has a `ovms_cars` winner whose Perl
  /// `owner` is the row's own (SPEC §31 N2 B, NOT-1): a deleted or
  /// non-`CAR` Perl car, or one whose id was re-registered by another
  /// owner, keeps none of its old rows.
  async fn history_vehicle_owner(&self, vehicleid: &str, perl_owner: i64) -> Result<Option<String>, Stop>
    {
    let key = vehicleid.to_ascii_lowercase();
    if self.history_only
      {
      match self.car_winners.get(&key)
        {
        Some(winner) if *winner == perl_owner => {}
        _ => return Ok(None),
        }
      }
    else if let Some(winner) = self.car_winners.get(&key)
      && *winner != perl_owner
      {
      return Ok(None);
      }
    if let Some(owner) = self.vehicles_seen.get(&key)
      {
      return Ok(Some(owner.clone()));
      }
    if self.store_empty
      {
      return Ok(None);
      }
    match self.vehicle_by_id(vehicleid).await?
      {
      Some(vehicle) =>
        {
        match self.core.get_user(vehicle.owner_id).await
          {
          Ok(user) => Ok(Some(user.username)),
          Err(err) => Err(Stop::Fail(format!("history: {err}"))),
          }
        }
      None => Ok(None),
      }
    }

  /// The `created_at` of the store vehicle, read once per vehicle (SPEC
  /// §31 N2 B: `--history-only` accepts a row only at or after it). A
  /// vehicle the store does not hold has none; the row is refused before
  /// this is consulted.
  async fn vehicle_created_at(&mut self, vehicle_id: &str) -> Result<i64, Stop>
    {
    let key = vehicle_id.to_ascii_lowercase();
    if let Some(at) = self.vehicle_created.get(&key)
      {
      return Ok(*at);
      }
    let at = match self.vehicle_by_id(vehicle_id).await?
      {
      Some(vehicle) => vehicle.created_at,
      None => 0,
      };
    self.vehicle_created.insert(key, at);
    Ok(at)
    }

  /// The `created_at` an imported vehicle gets (SPEC §31 N2 B): the
  /// earlier of the car row's `changed` and the vehicle's oldest Perl
  /// history timestamp. A vehicle with no history, and one whose oldest
  /// timestamp is unreadable, keeps `changed`.
  fn vehicle_created_at_floor(&self, car: &PerlCar) -> i64
    {
    let changed = perl_ms(&car.changed);
    let floor = self.history_floor.get(&car.vehicleid).copied().or_else(||
      {
      stored_vehicle_id(&car.vehicleid).and_then(|trimmed| self.history_floor.get(&trimmed).copied())
      });
    match floor
      {
      Some(oldest) if oldest > 0 => changed.min(oldest),
      _ => changed,
      }
    }

  /// Whether the natural key is already stored (SPEC §18: the table has no
  /// unique key on the four columns, so the importer looks the row up
  /// before each insert). A full run is safe because the server is stopped;
  /// `--history-only` because it skips the one record type whose key the
  /// running server shares (§26.14). An unmigrated dry-run store has no
  /// rows to find.
  async fn history_exists(&self, vehicle_id: &str, record_type: &str, record_number: i64, timestamp: i64) -> Result<bool, Stop>
    {
    if self.history_empty
      {
      return Ok(false);
      }
    match self.history_store().find_key(vehicle_id, record_type, record_number, timestamp).await
      {
      Ok(found) => Ok(found.is_some()),
      Err(err) => Err(Stop::Fail(format!("history: {err}"))),
      }
    }

  /// One skip line for the report (SPEC §18).
  fn skip(&mut self, entity: &'static str, name: &str, reason: &'static str)
    {
    self.skips.push(Skip
      {
      entity,
      name: name.to_string(),
      reason,
      note: None,
      });
    }

  /// One skip line with a note: the field the store named, or the detail
  /// the reason needs (a collision partner, a trimmed id).
  fn skip_with_note(&mut self, entity: &'static str, name: &str, reason: &'static str, note: String)
    {
    self.skips.push(Skip
      {
      entity,
      name: name.to_string(),
      reason,
      note: Some(note),
      });
    }

  /// The report (SPEC §18): one line per entity with `created`, `kept` and
  /// `skipped`, with `--history` a `history` line, then the skips and
  /// conflicts. No password, hash, token or secret is ever printed. The
  /// history counters carry their own reasons, so history adds no skip
  /// lines.
  fn report(&self, out: &mut dyn Write)
    {
    if self.dry_run && self.would_migrate
      {
      let _ = writeln!(out, "store: would migrate");
      }
    if self.dry_run && self.history_would_migrate
      {
      let _ = writeln!(out, "history: would migrate");
      }
    if self.history_only
      {
      // SPEC §26.14: a history-only run prints the history line and the
      // skip list for history rows, not the core entities it never wrote.
      if self.history_store.is_some()
        {
        let _ = writeln!(out, "history: imported={} skipped_expired={} skipped_existing={} skipped_unknown_vehicle={} skipped_invalid_vehicle={} skipped_before_vehicle={} skipped_location={} skipped_utilisation={}", self.history.imported, self.history.skipped_expired, self.history.skipped_existing, self.history.skipped_unknown_vehicle, self.history.skipped_invalid_vehicle, self.history.skipped_before_vehicle, self.history.skipped_location, self.history.skipped_utilisation);
        }
      }
    else
      {
      let _ = writeln!(out, "users: created={} kept={} skipped={}", self.users.created, self.users.kept, self.users.skipped);
      let _ = writeln!(out, "vehicles: created={} kept={} skipped={}", self.vehicles.created, self.vehicles.kept, self.vehicles.skipped);
      let _ = writeln!(out, "tokens: created={} kept={} skipped={}", self.tokens.created, self.tokens.kept, self.tokens.skipped);
      let _ = writeln!(out, "push: created={} kept={} skipped={}", self.push.created, self.push.kept, self.push.skipped);
      let _ = writeln!(out, "records: created={} kept={} skipped={}", self.records.created, self.records.kept, self.records.skipped);
      if self.history_store.is_some()
        {
        let _ = writeln!(out, "history: imported={} skipped_expired={} skipped_existing={} skipped_unknown_vehicle={} skipped_invalid_vehicle={} skipped_before_vehicle={} skipped_location={} skipped_utilisation={}", self.history.imported, self.history.skipped_expired, self.history.skipped_existing, self.history.skipped_unknown_vehicle, self.history.skipped_invalid_vehicle, self.history.skipped_before_vehicle, self.history.skipped_location, self.history.skipped_utilisation);
        }
      }
    if !self.skips.is_empty()
      {
      let _ = writeln!(out, "skips:");
      for skip in &self.skips
        {
        // The names are Perl text; escaped, the report stays one line per
        // skip and cannot inject terminal escapes (SPEC §18).
        match &skip.note
          {
          Some(note) => writeln!(out, "{} {} {} ({})", skip.entity, escape(&skip.name), skip.reason, escape(note)),
          None => writeln!(out, "{} {} {}", skip.entity, escape(&skip.name), skip.reason),
          }
          .unwrap_or(());
        }
      }
    }
  }

/// The last 4 characters of a legacy token, for the masked list (§8.3).
fn tail(token: &str) -> String
  {
  token.chars().rev().take(4).collect::<String>().chars().rev().collect()
  }

/// The id a Perl row is stored or joined under (owner decision,
/// 2026-12-18): MariaDB compares with PAD SPACE, so the Perl server
/// matched the module's clean id to rows stored with leading or trailing
/// whitespace (`ABC123 `). A row that only fails the vehicle id rule of
/// §9.1 because of that surrounding whitespace is trimmed; a row the rule
/// refuses for any other reason has no id (`None`) and is skipped or
/// counted as before (SEC0-4).
fn stored_vehicle_id(raw: &str) -> Option<String>
  {
  if vehicle_id_ok(raw)
    {
    return Some(raw.to_string());
    }
  let trimmed = raw.trim();
  vehicle_id_ok(trimmed).then(|| trimmed.to_string())
  }

/// A Perl vehicle id quoted for the report (owner decision, 2026-12-18):
/// the surrounding whitespace the id was stored with must be visible in
/// the report line.
fn quoted(name: &str) -> String
  {
  format!("\"{name}\"")
  }

/// The record code of an `ovms_carmessages` row (SPEC §7.1, §18): one ASCII
/// alphanumeric character that is not one of the server-owned codes the
/// server never stores (`A a C c E f G g H h P p T Z`). `None` is a row the
/// section 7.1 rules drop, reported `invalid_row` (SPEC §18).
fn record_code(code: &str) -> Option<char>
  {
  let mut chars = code.chars();
  let code = chars.next()?;
  if chars.next().is_some() || !code.is_ascii_alphanumeric() || matches!(code, 'A' | 'a' | 'C' | 'c' | 'E' | 'f' | 'G' | 'g' | 'H' | 'h' | 'P' | 'p' | 'T' | 'Z')
    {
    return None;
    }
  Some(code)
  }

/// The id of a stored API key, as `token_id` builds it for the v1 route.
fn key_id() -> String
  {
  let bytes = sha256(&random_bytes(16));
  let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
  hex[..16].to_string()
  }

#[tokio::test]
async fn history_only_pauses_between_nonempty_pages()
  {
  use std::sync::Arc;
  use std::sync::atomic::
    {
    AtomicU64,
    Ordering,
    };
  use ovms_store::Engine;

  let dir = std::env::temp_dir().join(format!("ovms-history-pages-{}-{}", std::process::id(), ovms_store::unix_ms()));
  std::fs::create_dir(&dir).expect("temp directory");
  let core = CoreStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("core.db").display()), "").await.expect("core").0;
  let history = HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("history.db").display()), "").await.expect("history").0;
  let pauses = Arc::new(AtomicU64::new(0));
  let mut state = RunState
    {
    core,
    history_store: Some(history),
    history_empty: false,
    history_would_migrate: false,
    data_key: None,
    dry_run: false,
    store_empty: false,
    would_migrate: false,
    users: Counts::default(),
    vehicles: Counts::default(),
    tokens: Counts::default(),
    push: Counts::default(),
    records: Counts::default(),
    history: HistoryCounts::default(),
    max_lifetime_days: 30,
    history_page_size: 2,
    history_only: true,
    batch_pause_ms: 1,
    batch_pauses: Some(pauses.clone()),
    skips: Vec::new(),
    owner_names: HashMap::new(),
    names_seen: HashSet::new(),
    vehicles_seen: HashMap::new(),
    push_seen: HashMap::new(),
    records_existing: HashSet::new(),
    records_seen: HashSet::new(),
    records_loaded: false,
    car_winners: HashMap::new(),
    history_floor: HashMap::new(),
    vehicle_created: HashMap::new(),
    };
  let mut row = NewHistory
    {
    vehicle_id: "CAR1".to_string(),
    record_type: "S".to_string(),
    record_number: 1,
    timestamp: 1000,
    lifetime: 60,
    expires_at: 61000,
    data: "test".to_string(),
    subtype: None,
    };
  state.write_history_batches(std::slice::from_ref(&row)).await.expect("write page");
  state.history.imported += 1;
  state.write_history_batches(&[]).await.expect("write page");
  assert_eq!(pauses.load(Ordering::Relaxed), 0);
  row.record_number = 2;
  state.write_history_batches(std::slice::from_ref(&row)).await.expect("write page");
  assert_eq!(pauses.load(Ordering::Relaxed), 1);
  state.history_store().close().await;
  state.core.close().await;
  // Windows can still hold the SQLite files for a moment after the close.
  let _ = std::fs::remove_dir_all(dir);
  }
