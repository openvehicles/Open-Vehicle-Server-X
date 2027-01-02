// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Integration tests for `import-perl` (SPEC §18). The source is a real
//! MariaDB loaded with the Perl schema fixture; the target CoreStore is
//! SQLite in a scratch directory. Without a MariaDB target the tests skip,
//! like the `ovms-store` suite; with `OVMS_TEST_MYSQL_REQUIRED=1` a missing
//! target is a failure. Each test creates a throwaway `ovms_test_<random>`
//! database and drops it. Passwords never appear in a report (they are
//! asserted absent in `import_report_never_prints_secrets`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };

use ovms_core::Interface;
use ovms_server_x::import_perl::
  {
  parse_import_args,
  ImportArgs,
  };
use ovms_server_x::
  {
  test_start,
  Config,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryFilter,
  HistoryStore,
  KeyFormat,
  };

/// The Perl `$S$` vector from `AuthDrupal.pm`, whose password is
/// `test-secret-1`.
const DRUPAL: &str = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";
const PERL_PASSWORD: &str = "test-secret-1";
const TOKEN_1: &str = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const TOKEN_2: &str = "ffff0000111122223333444455556666777788889999aaaabbbbccccddddeeee";
const TOKEN_DUP: &str = "cafecafecafecafecafecafecafecafecafecafecafecafecafecafecafecafe";
/// Years ahead: a record that has expired is not imported, so a date of today
/// would fail these tests a year later. TIMESTAMP columns end in 2038.
const CHANGED: &str = "2035-01-02 03:04:05";
/// `2035-01-02 03:04:05` UTC in epoch milliseconds.
const CHANGED_MS: i64 = 2_051_319_845_000;
/// `2036-01-02 03:04:05` UTC, exactly 365 days after `CHANGED`.
const H_EXPIRES: &str = "2036-01-02 03:04:05";
/// `H_EXPIRES` in epoch milliseconds; the lifetime `H_EXPIRES - CHANGED` is
/// 31,536,000 seconds.
const H_EXPIRES_MS: i64 = 2_082_855_845_000;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh scratch directory under the system temp dir, named with `label`.
fn scratch(label: &str) -> PathBuf
  {
  let dir = std::env::temp_dir().join(format!("ovms-import-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// The config the importer reads from `--config`: a data directory with
/// every default. The SQLite CoreStore lands in it. With `history` set,
/// `[history] backend = "sqlite"` lands `history.db` in the same directory
/// and clamps lifetimes to `max_lifetime_days`.
fn config_toml(dir: &Path) -> PathBuf
  {
  let path = dir.join("import.toml");
  // Forward slashes keep the TOML string valid on every platform.
  let data_dir = dir.display().to_string().replace('\\', "/");
  std::fs::write(&path, format!("[server]\ndata_dir = \"{data_dir}\"\n")).expect("config toml");
  path
  }

fn config_toml_with_history(dir: &Path, max_lifetime_days: u32) -> PathBuf
  {
  let path = dir.join("import.toml");
  let data_dir = dir.display().to_string().replace('\\', "/");
  std::fs::write(&path, format!("[server]\ndata_dir = \"{data_dir}\"\n\n[history]\nbackend = \"sqlite\"\nmax_lifetime_days = {max_lifetime_days}\n")).expect("config toml");
  path
  }

/// Like `config_toml`, with a `[history] backend = "sqlite"` whose store
/// file cannot be opened. sqlx creates missing parent directories for
/// SQLite, so the block is a regular file where the history database's
/// parent directory would be; the import writes every core row first and
/// then fails to open the history store — a real mid-run failure for the
/// report-on-exit-1 test.
fn config_toml_broken_history(dir: &Path) -> PathBuf
  {
  std::fs::write(dir.join("blocked.db"), b"not a directory").expect("block file");
  let path = dir.join("import.toml");
  let data_dir = dir.display().to_string().replace('\\', "/");
  std::fs::write(&path, format!("[server]\ndata_dir = \"{data_dir}\"\n\n[history]\nbackend = \"sqlite\"\nurl = \"sqlite:{data_dir}/blocked.db/history.db\"\n")).expect("config toml");
  path
  }

/// The config for a started server on the same data directory.
fn server_config(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config
  }

/// Runs the importer and returns its exit code and report text.
async fn run_import(args: &ImportArgs) -> (u8, String)
  {
  let mut out = Vec::new();
  let code = ovms_server_x::import_perl::run(args, &mut out).await;
  (code, String::from_utf8(out).expect("report is utf8"))
  }

/// The `ImportArgs` for one real run against `target`'s `database`.
fn args_for(config_path: &Path, target: &MysqlTarget, database: &str, dry_run: bool) -> ImportArgs
  {
  ImportArgs
    {
    config: config_path.to_path_buf(),
    from: mysql_url(target, database),
    password_file: PathBuf::from(&target.password_file),
    dry_run,
    history: false,
    history_only: false,
    batch_pause_ms: 0,
    history_page_size: 0,
    batch_pauses: None,
    }
  }

/// The parsed report: per-entity counters, the history line, the skip list
/// and the dry-run markers.
struct Report
  {
  counts: HashMap<String, (u64, u64, u64)>,
  /// The `history` line's `key=value` pairs, present only with `--history`.
  history: Option<HashMap<String, u64>>,
  /// The dry-run `history: would migrate` line.
  history_would_migrate: bool,
  skips: Vec<String>,
  would_migrate: bool,
  }

/// Parses the importer's report text; a line the parser does not recognise
/// is a panic, so an unexpected report fails the test loudly.
fn report(text: &str) -> Report
  {
  let mut counts = HashMap::new();
  let mut history = None;
  let mut history_would_migrate = false;
  let mut skips = Vec::new();
  let mut would_migrate = false;
  let mut in_skips = false;
  for line in text.lines()
    {
    if line.is_empty()
      {
      continue;
      }
    if line == "skips:"
      {
      in_skips = true;
      continue;
      }
    if in_skips
      {
      skips.push(line.to_string());
      continue;
      }
    if line == "store: would migrate"
      {
      would_migrate = true;
      continue;
      }
    if line == "history: would migrate"
      {
      history_would_migrate = true;
      continue;
      }
    let Some((entity, rest)) = line.split_once(": ") else
      {
      panic!("unexpected report line: {line}");
      };
    if entity == "history"
      {
      let pairs = rest.split(' ').map(|pair|
        {
        let (name, value) = pair.split_once('=').expect("count");
        (name.to_string(), value.parse::<u64>().expect("number"))
        }).collect();
      history = Some(pairs);
      continue;
      }
    let mut values = rest.split(' ').map(|part| part.split_once('=').expect("count").1.parse::<u64>().expect("number"));
    counts.insert(entity.to_string(), (values.next().expect("created"), values.next().expect("kept"), values.next().expect("skipped")));
    }
  Report
    {
    counts,
    history,
    history_would_migrate,
    skips,
    would_migrate,
    }
  }

/// The `(created, kept, skipped)` counters of one entity.
fn counts(report: &Report, entity: &str) -> (u64, u64, u64)
  {
  report.counts[entity]
  }

/// One `key=value` pair of the report's `history` line.
fn history_count(report: &Report, name: &str) -> u64
  {
  report.history.as_ref().expect("a history line")[name]
  }

/// The skip lines of one entity and reason; the reason may carry a
/// parenthesised detail.
fn skip_lines(report: &Report, entity: &str, reason: &str) -> Vec<String>
  {
  report.skips.iter().filter(|line|
    {
    let mut parts = line.splitn(3, ' ');
    let (Some(name_entity), Some(_name), Some(tail)) = (parts.next(), parts.next(), parts.next())
      else
      {
      return false;
      };
    name_entity == entity && (tail == reason || tail.starts_with(&format!("{reason} (")))
    }).cloned().collect()
  }

/// Asserts the skip list is exactly `expected`, in order.
fn assert_skips(report: &Report, expected: &[&str])
  {
  let actual: Vec<&str> = report.skips.iter().map(String::as_str).collect();
  assert_eq!(actual, expected, "the skip list");
  }

/// The normal-path seed: 3 owners, 4 cars, 2 tokens, 2 notifies.
fn normal_seed() -> Vec<String>
  {
  vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  owner(3, "carol", "", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(1, "VEH2", "Alice two", "secret2", "CAR", 0),
  car(2, "VEH3", "Bob one", "pw-three", "CAR", 0),
  car(3, "VEH4", "Carol one", "pw-four", "CAR", 0),
  token(1, TOKEN_1, "app1", "purpose1", "*"),
  token(2, TOKEN_2, "app2", "", "mqtt"),
  notify(1, "VEH1", "com.example.app", "apns", "token", "PUSHVAL-1", 1),
  notify(2, "VEH3", "com.example.other", "fcm", "token", "PUSHVAL-2", 1),
  ]
  }

/// An `ovms_owners` row.
fn owner(owner: i64, name: &str, mail: &str, pass: &str, status: i64, deleted: i64) -> String
  {
  format!("INSERT INTO ovms_owners (owner, name, mail, pass, status, deleted, changed) VALUES ({owner}, '{name}', '{mail}', '{pass}', {status}, {deleted}, '{CHANGED}')")
  }

/// An `ovms_cars` row.
fn car(owner: i64, vehicleid: &str, vehiclename: &str, carpass: &str, v_type: &str, deleted: i64) -> String
  {
  format!("INSERT INTO ovms_cars (vehicleid, vehiclename, owner, carpass, v_type, deleted, changed) VALUES ('{vehicleid}', '{vehiclename}', {owner}, '{carpass}', '{v_type}', {deleted}, '{CHANGED}')")
  }

/// An `ovms_apitokens` row.
fn token(owner: i64, token: &str, application: &str, purpose: &str, permit: &str) -> String
  {
  format!("INSERT INTO ovms_apitokens (owner, token, application, purpose, permit, created) VALUES ({owner}, '{token}', '{application}', '{purpose}', '{permit}', '{CHANGED}')")
  }

/// An `ovms_notifies` row.
fn notify(owner: i64, vehicleid: &str, appid: &str, pushtype: &str, pushkeytype: &str, pushkeyvalue: &str, active: i64) -> String
  {
  format!("INSERT INTO ovms_notifies (owner, vehicleid, appid, pushtype, pushkeytype, pushkeyvalue, lastupdated, active) VALUES ({owner}, '{vehicleid}', '{appid}', '{pushtype}', '{pushkeytype}', '{pushkeyvalue}', '{CHANGED}', {active})")
  }

/// An `ovms_historicalmessages` row.
fn hmsg(owner: i64, vehicleid: &str, record_type: &str, record_number: i64, data: &str, timestamp: &str, expires: &str) -> String
  {
  format!("INSERT INTO ovms_historicalmessages (owner, vehicleid, h_timestamp, h_recordtype, h_recordnumber, h_data, h_expires) VALUES ({owner}, '{vehicleid}', '{timestamp}', '{record_type}', {record_number}, '{data}', '{expires}')")
  }

/// A car row with the two columns the later rounds import: the SIM number
/// (`telephone`, SPEC §18) and the paranoid token (`v_ptoken`, §7.6).
fn car_full(owner: i64, vehicleid: &str, vehiclename: &str, carpass: &str, telephone: &str, v_ptoken: &str) -> String
  {
  format!("INSERT INTO ovms_cars (vehicleid, vehiclename, owner, carpass, telephone, v_ptoken, v_type, deleted, changed) VALUES ('{vehicleid}', '{vehiclename}', {owner}, '{carpass}', '{telephone}', '{v_ptoken}', 'CAR', 0, '{CHANGED}')")
  }

#[allow(clippy::too_many_arguments)]
fn carmessage(owner: i64, vehicleid: &str, code: &str, valid: i64, msgtime: &str, paranoid: i64, ptoken: &str, msg: &str) -> String
  {
  format!("INSERT INTO ovms_carmessages (owner, vehicleid, m_code, m_valid, m_msgtime, m_paranoid, m_ptoken, m_msg) VALUES ({owner}, '{vehicleid}', '{code}', {valid}, '{msgtime}', {paranoid}, '{ptoken}', '{msg}')")
  }

/// A seeded throwaway source database. The database lives until `drop_db`.
/// The MariaDB gate rides along, so the tests share the server politely.
struct Source
  {
  gate: tokio::sync::MutexGuard<'static, ()>,
  target: MysqlTarget,
  name: String,
  admin: sqlx::MySqlPool,
  }

impl Source
  {
  async fn drop_db(self)
    {
    drop(self.gate);
    drop_db(&self.admin, &self.name).await;
    }
  }

/// Like `setup_source`, with no history config; returns `None` when MariaDB
/// is not configured (the test skips).
async fn setup_source(label: &str, seed: &[String]) -> Option<(Source, ImportArgs)>
  {
  setup_source_config(label, seed, None).await
  }

/// Like `setup_source`, with a `[history] backend = "sqlite"` config whose
/// lifetime clamp is `max_lifetime_days`.
async fn setup_history_source(label: &str, seed: &[String], max_lifetime_days: u32) -> Option<(Source, ImportArgs)>
  {
  setup_source_config(label, seed, Some(max_lifetime_days)).await
  }

/// The shared source setup: MariaDB gate, throwaway database, schema, seed
/// rows, scratch dir and config. Returns `None` when MariaDB is not
/// configured (the test skips).
async fn setup_source_config(label: &str, seed: &[String], max_lifetime_days: Option<u32>) -> Option<(Source, ImportArgs)>
  {
  let target = mysql_target()?;
  let gate = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name(label);
  create_db(&admin, &name).await;
  let pool = db_pool(&target, &name).await;
  load_schema(&pool).await;
  for statement in seed
    {
    sqlx::query(statement).execute(&pool).await.expect("seed row");
    }
  pool.close().await;
  let dir = scratch(label);
  let config_path = match max_lifetime_days
    {
    Some(days) => config_toml_with_history(&dir, days),
    None => config_toml(&dir),
    };
  let args = args_for(&config_path, &target, &name, false);
  Some((Source
    {
    gate,
    target,
    name,
    admin,
    }, args))
  }

/// A pool on a named throwaway database.
async fn db_pool(target: &MysqlTarget, name: &str) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(name)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// The five Perl tables, from the checked-in fixture.
async fn load_schema(pool: &sqlx::MySqlPool)
  {
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/perl_schema.sql");
  let text = std::fs::read_to_string(&path).expect("perl schema fixture");
  let mut statement = String::new();
  for line in text.lines()
    {
    if line.trim_start().starts_with("--")
      {
      continue;
      }
    statement.push_str(line);
    statement.push('\n');
    if line.trim_end().ends_with(';')
      {
      sqlx::query(statement.trim_end_matches(';').trim()).execute(pool).await.expect("fixture statement");
      statement.clear();
      }
    }
  assert!(statement.trim().is_empty(), "the fixture ends on a statement boundary");
  }

/// The core store an import wrote in `dir`.
async fn open_store(dir: &Path) -> CoreStore
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core store").0
  }

/// The history store the import wrote, next to the CoreStore.
async fn open_history(dir: &Path) -> HistoryStore
  {
  let url = format!("sqlite:{}", dir.join("history.db").display());
  HistoryStore::connect(Engine::Sqlite, &url, "").await.expect("history store").0
  }

/// The stored rows of a vehicle, newest filter disabled: `now = 0` keeps
/// expired rows visible, so the count is the row count.
async fn history_rows(store: &HistoryStore, vehicle_id: &str) -> Vec<ovms_store::HistoryRecord>
  {
  store.query(&HistoryFilter
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: None,
    from: None,
    to: None,
    now: 0,
    limit: 1000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history rows")
  }

/// SPEC §18, normal path: the counts, a `$S$` sign-in that rehashes to
/// Argon2id, a module that authenticates with its 6-character `carpass`,
/// and a legacy token that works as an API key with the mapped permissions.
#[tokio::test]
async fn import_users_vehicles_tokens_push()
  {
  let Some((source, args)) = setup_source("normal", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the run finished: {text}");
  let report = report(&text);
  assert_eq!(counts(&report, "users"), (3, 0, 0));
  assert_eq!(counts(&report, "vehicles"), (4, 0, 0));
  assert_eq!(counts(&report, "tokens"), (2, 0, 0));
  assert_eq!(counts(&report, "push"), (2, 0, 0));
  assert!(report.skips.is_empty(), "no skips: {:?}", report.skips);
  assert!(!report.would_migrate, "a real run says nothing about migrations");

  // Row facts: `changed` is `created_at`, `email_verified` is true, carol
  // has no address, nobody is an admin.
  let store = open_store(&dir).await;
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert_eq!(alice.created_at, CHANGED_MS, "`changed` is `created_at`");
  assert!(alice.email_verified);
  assert!(!alice.is_admin);
  assert_eq!(alice.password_hash.as_deref(), Some(DRUPAL));
  let carol = store.get_user_by_username("carol").await.expect("carol");
  assert_eq!(carol.email, None);
  drop(store);

  // A `$S$` user signs in with its Perl password, and the stored hash is
  // Argon2id after the first success (SPEC §9.1).
  let server = test_start(server_config(&dir)).await.expect("server starts on the imported store");
  let auth = server.handle.auth();
  auth.authenticate_account("alice", PERL_PASSWORD, "127.0.0.1", Interface::HttpV2).await.expect("the Perl password signs in");
  drop(auth);
  server.stop().await;
  let store = open_store(&dir).await;
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert!(alice.password_hash.as_deref().is_some_and(|hash| hash.starts_with("$argon2id$")), "the hash was replaced by Argon2id");

  // An imported module authenticates with its 6-character `carpass` (SPEC
  // §25.7: any length is kept).
  let server = test_start(server_config(&dir)).await.expect("server");
  let auth = server.handle.auth();
  auth.authenticate_vehicle("VEH1", "abc123", "127.0.0.1").await.expect("the module signs in with its Perl carpass");
  // A legacy token works as an API key with the mapped permissions (§9.2).
  let caller = auth.authenticate_api_key(TOKEN_1).await.expect("the legacy token authenticates");
  assert!(caller.permissions.contains(&"read".to_string()) && caller.permissions.contains(&"v2".to_string()), "`*` maps to the permission set: {:?}", caller.permissions);
  let caller = auth.authenticate_api_key(TOKEN_2).await.expect("the second token authenticates");
  assert_eq!(caller.permissions, vec!["mqtt".to_string()], "`mqtt` maps to mqtt");
  drop(auth);
  server.stop().await;
  // The stored key keeps the full `*` mapping; the caller's `admin` is
  // clamped to admin users by the authentication path (`caller_key`).
  let store = open_store(&dir).await;
  let key = store.get_api_key_by_hash(&ovms_auth::sha256(TOKEN_1.as_bytes())).await.expect("the token row");
  assert_eq!(key.format, KeyFormat::Legacy);
  assert!(key.permissions.iter().any(|item| item == "admin"), "`*` maps to all: {:?}", key.permissions);
  assert_eq!(key.legacy_permit.as_deref(), Some("*"));
  assert_eq!(key.legacy_purpose.as_deref(), Some("purpose1"));
  assert_eq!(key.legacy_tail.as_deref(), Some("a1b2"));
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: a second run imports nothing and changes nothing.
#[tokio::test]
async fn import_is_idempotent()
  {
  let Some((source, args)) = setup_source("idem", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (first_code, first_text) = run_import(&args).await;
  assert_eq!(first_code, 0, "{first_text}");
  let (second_code, second_text) = run_import(&args).await;
  assert_eq!(second_code, 0, "{second_text}");
  let second = report(&second_text);
  assert_eq!(counts(&second, "users"), (0, 3, 0), "everything kept");
  assert_eq!(counts(&second, "vehicles"), (0, 4, 0));
  assert_eq!(counts(&second, "tokens"), (0, 2, 0));
  assert_eq!(counts(&second, "push"), (0, 2, 0));
  assert!(second.skips.is_empty(), "no skips on the second run: {:?}", second.skips);

  // Nothing changed: one row's columns and the row counts are the same.
  let store = open_store(&dir).await;
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert_eq!(alice.password_hash.as_deref(), Some(DRUPAL), "the hash was not overwritten");
  assert_eq!(alice.created_at, CHANGED_MS);
  let vehicle = store.get_vehicle("VEH1").await.expect("vehicle");
  assert_eq!(vehicle.created_at, CHANGED_MS);
  let users = store.list_users().await.expect("users");
  assert_eq!(users.len(), 3);
  let owner_id = alice.id;
  let keys = store.list_api_keys(owner_id).await.expect("keys");
  assert_eq!(keys.len(), 1, "no second token row");
  assert_eq!(keys[0].legacy_permit.as_deref(), Some("*"));
  let pushes = store.list_push("VEH1").await.expect("push");
  assert_eq!(pushes.len(), 1);
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: every skip keeps its reason, and the rows a reason still
/// creates are created the way the reason says.
#[tokio::test]
async fn import_skips_with_reasons()
  {
  let argon2id_hash = "$argon2id$v=19$m=19456,t=2,p=1$dnNhbHRzYWx0c2FsdA$Zm9vYmFyYmF6cXV1eHNoYWhhaGFoYWhhZm9vZm9vZm9v";
  let seed = vec![
  owner(1, "gone", "gone@example.com", DRUPAL, 1, 1),
  owner(2, "bad name!", "bad@example.com", DRUPAL, 1, 0),
  owner(3, "md5guy", "md5@example.com", "not-a-hash-at-all", 1, 0),
  owner(4, "argonguy", "argon@example.com", argon2id_hash, 1, 0),
  owner(5, "shared1", "shared@example.com", DRUPAL, 1, 0),
  owner(6, "shared2", "shared@example.com", DRUPAL, 1, 0),
  owner(7, "sleepy", "sleepy@example.com", DRUPAL, 0, 0),
  car(5, "EMP", "Empty", "", "CAR", 0),
  car(5, "TRK", "Truck", "truck-pass", "TRUCK", 0),
  car(5, "bad id!", "Bad", "bad-pass", "CAR", 0),
  car(999, "ORPH", "Orphan", "orphan-pass", "CAR", 0),
  car(3, "OK1", "Fine", "ok-pass-1", "CAR", 0),
  car(7, "OK2", "Also fine", "ok-pass-2", "CAR", 0),
  token(999, TOKEN_1, "orphan", "purpose", "auth"),
  token(5, TOKEN_DUP, "first-app", "purpose", "v2"),
  token(6, TOKEN_DUP, "second-app", "purpose", "v2"),
  notify(5, "OK1", "com.example.a", "apns", "token", "PUSHVAL-A", 1),
  notify(5, "NOSUCH", "com.example.b", "apns", "token", "PUSHVAL-B", 1),
  ];
  let Some((source, args)) = setup_source("skips", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "skips are not errors: {text}");
  let report = report(&text);
  // `deleted` and the bad username are skipped; `status=0` and the two
  // unsupported hashes still create their users (5 created, 2 skipped).
  assert_eq!(counts(&report, "users"), (5, 0, 2), "{text}");
  assert_eq!(counts(&report, "vehicles"), (2, 0, 4), "{text}");
  assert_eq!(counts(&report, "tokens"), (1, 0, 2), "{text}");
  // `OK1` belongs to `md5guy` (owner 3), so `shared1`'s registration is
  // `owner_skipped`; a registration is never imported under another user.
  assert_eq!(counts(&report, "push"), (0, 0, 2), "{text}");
  assert_skips(&report, &[
    "users gone deleted",
    "users bad name! invalid_username",
    "users md5guy hash_unsupported",
    "users argonguy hash_unsupported",
    "users shared2 email_taken",
    "vehicles bad id! invalid_vehicle_id",
    "vehicles EMP password_empty",
    "vehicles TRK server_vehicle",
    "vehicles ORPH owner_skipped",
    "tokens shared2 token_owner_differs",
    "tokens 999 owner_skipped",
    "push NOSUCH vehicle_missing",
    "push OK1 owner_skipped",
    ]);

  // The rows a reason still creates look the way the reason says.
  let store = open_store(&dir).await;
  assert!(store.get_user_by_username("gone").await.is_err(), "a deleted owner imports nothing");
  let md5guy = store.get_user_by_username("md5guy").await.expect("md5guy");
  assert_eq!(md5guy.password_hash, None, "an unsupported hash leaves no password");
  let argonguy = store.get_user_by_username("argonguy").await.expect("argonguy");
  assert_eq!(argonguy.password_hash, None, "an Argon2id hash is also unsupported on import");
  let sleepy = store.get_user_by_username("sleepy").await.expect("sleepy");
  assert!(sleepy.disabled, "`status=0` creates a disabled user");
  assert_eq!(sleepy.password_hash.as_deref(), Some(DRUPAL), "a disabled user keeps its hash");
  let shared1 = store.get_user_by_username("shared1").await.expect("shared1");
  assert_eq!(shared1.email.as_deref(), Some("shared@example.com"));
  let shared2 = store.get_user_by_username("shared2").await.expect("shared2");
  assert_eq!(shared2.email, None, "a taken address is left empty");
  assert!(store.get_vehicle("EMP").await.is_err(), "an empty carpass is skipped");
  assert!(store.get_vehicle("OK1").await.is_ok(), "the fine cars import");
  assert!(store.get_vehicle("OK2").await.is_ok(), "a disabled owner still owns vehicles");
  assert!(store.get_vehicle("TRK").await.is_err());
  assert!(store.get_vehicle("ORPH").await.is_err());
  assert!(store.list_push("OK1").await.expect("pushes").is_empty(), "the other owner's registration did not land");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: a vehicle id that two Perl owners share is kept for the first
/// and reported for the rest, naming both owners.
#[tokio::test]
async fn import_duplicate_vehicle_id_keeps_first_names_both()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "DUP", "First", "dup-pass-1", "CAR", 0),
  car(2, "DUP", "Second", "dup-pass-2", "CAR", 0),
  ];
  let Some((source, args)) = setup_source("dup", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "vehicles"), (1, 0, 1), "{text}");
  let taken = skip_lines(&report, "vehicles", "vehicle_id_taken");
  assert_eq!(taken.len(), 1);
  assert!(taken[0].contains("kept owner alice"), "the kept owner is named: {}", taken[0]);
  assert!(taken[0].contains("skipped owner bob"), "the skipped owner is named: {}", taken[0]);
  let store = open_store(&dir).await;
  let vehicle = store.get_vehicle("DUP").await.expect("the first owner's vehicle");
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert_eq!(vehicle.owner_id, alice.id, "the first owner keeps the vehicle");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: a dry run reads both databases, writes nothing, and prints the
/// same counts. It runs no migrations and reports the store as "would
/// migrate" while they are pending.
#[tokio::test]
async fn import_dry_run_writes_nothing()
  {
  let Some((source, args)) = setup_source("dry", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dry = ImportArgs
    {
    dry_run: true,
    ..args.clone()
    };
  let (code, first_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{first_text}");
  let first = report(&first_text);
  assert!(first.would_migrate, "an unmigrated store would migrate");
  assert_eq!(counts(&first, "users"), (3, 0, 0));
  assert_eq!(counts(&first, "vehicles"), (4, 0, 0));
  assert_eq!(counts(&first, "tokens"), (2, 0, 0));
  assert_eq!(counts(&first, "push"), (2, 0, 0));
  // Nothing was written: the same dry run answers the same counts again.
  let (code, second_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{second_text}");
  assert_eq!(report(&second_text).counts, first.counts, "the second dry run sees the same empty store");
  // The real run then creates exactly what the dry run counted.
  let (code, real_text) = run_import(&args).await;
  assert_eq!(code, 0, "{real_text}");
  let real = report(&real_text);
  assert_eq!(real.counts, first.counts, "the dry run printed the real counts");
  assert!(!real.would_migrate);
  // A dry run on the migrated store keeps everything and asks for no
  // migration.
  let (code, kept_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{kept_text}");
  let kept = report(&kept_text);
  assert!(!kept.would_migrate, "the migrations are current");
  assert_eq!(counts(&kept, "users"), (0, 3, 0));
  assert_eq!(counts(&kept, "vehicles"), (0, 4, 0));
  assert_eq!(counts(&kept, "tokens"), (0, 2, 0));
  assert_eq!(counts(&kept, "push"), (0, 2, 0));
  source.drop_db().await;
  }

/// SPEC §18: a `--from` URL with a password, or an ssl-mode weaker than
/// REQUIRED, is a usage error (exit 2) before anything is opened.
#[tokio::test]
async fn import_refuses_password_in_url_and_weak_ssl()
  {
  let flag = |url: &str| vec!["--config".to_string(), "unused.toml".to_string(), "--from".to_string(), url.to_string(), "--password-file".to_string(), "unused".to_string()];
  assert!(parse_import_args(&flag("mysql://user:pw@host:3306/db")).is_err(), "a password in the URL is refused");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?ssl-mode=DISABLED")).is_err(), "ssl-mode disabled is weaker than required");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?ssl-mode=PREFERRED")).is_err(), "ssl-mode preferred is weaker than required");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?ssl-mode=REQUIRED")).is_ok(), "required is accepted");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?sslmode=VERIFY_CA")).is_ok(), "a stronger mode is honoured");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?ssl-mode=VERIFY_IDENTITY")).is_ok(), "the strongest mode is honoured");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?ssl-mode=NONSENSE")).is_err(), "an unknown mode is refused");
  assert!(parse_import_args(&flag("mysql://user@host:3306/db?token=x")).is_err(), "an unknown URL parameter is refused");
  assert!(parse_import_args(&["--config".to_string(), "unused.toml".to_string()]).is_err(), "the required flags are checked");
  // Nothing was opened: the usage check runs before the config is even
  // read, so a run with a refused URL answers exit 2 with no store and no
  // connection.
  let args = ImportArgs
    {
    config: PathBuf::from("no-such-config.toml"),
    from: "mysql://user:pw@host:3306/db".to_string(),
    password_file: PathBuf::from("no-such-password-file"),
    dry_run: false,
    history: false,
    history_only: false,
    batch_pause_ms: 0,
    history_page_size: 0,
    batch_pauses: None,
    };
  let mut out = Vec::new();
  let code = ovms_server_x::import_perl::run(&args, &mut out).await;
  assert_eq!(code, 2, "the refused URL is a usage error");
  assert!(out.is_empty(), "nothing was read or opened: {}", String::from_utf8_lossy(&out));
  }

/// SPEC §18: a missing table or column exits 1 before any write.
#[tokio::test]
async fn import_missing_column_exits_1_before_writing()
  {
  let Some((source, args)) = setup_source("missing", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  {
  let pool = db_pool(&source.target, &source.name).await;
  sqlx::query("ALTER TABLE ovms_owners DROP COLUMN mail").execute(&pool).await.expect("drop column");
  pool.close().await;
  }
  let (code, _text) = run_import(&args).await;
  assert_eq!(code, 1, "a missing column is an error");
  // The check ran before the first write: the store was never even opened.
  assert!(!dir.join("ovms.db").exists(), "no store was opened");
  source.drop_db().await;
  }

/// SPEC §18: the report never prints a password, hash, token or secret.
#[tokio::test]
async fn import_report_never_prints_secrets()
  {
  let Some((source, args)) = setup_source("secrets", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let (_code, text) = run_import(&args).await;
  for secret in [PERL_PASSWORD, DRUPAL, "abc123", "secret2", "pw-three", "pw-four", TOKEN_1, TOKEN_2, "PUSHVAL-1", "PUSHVAL-2", "$argon2", "$S$"]
    {
    assert!(!text.contains(secret), "the report must not print {secret:?}: {text}");
    }
  source.drop_db().await;
  }

/// Round I-2, normal path (SPEC §18): with `--history`, rows for two
/// imported vehicles land with the right columns; one row is spot-checked
/// field by field, `expires_at` and `lifetime` included.
#[tokio::test]
async fn import_history_rows()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(2, "VEH3", "Bob one", "pw-three", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  hmsg(2, "VEH3", "D", 7, "data-two", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_history_source("hrows", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let (code, text) = run_import(&history_args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "users"), (2, 0, 0), "{text}");
  assert_eq!(counts(&report, "vehicles"), (2, 0, 0), "{text}");
  assert_eq!(history_count(&report, "imported"), 2, "{text}");
  assert_eq!(history_count(&report, "skipped_expired"), 0, "{text}");
  assert_eq!(history_count(&report, "skipped_existing"), 0, "{text}");
  assert_eq!(history_count(&report, "skipped_unknown_vehicle"), 0, "{text}");
  assert!(report.skips.is_empty(), "no skips: {:?}", report.skips);

  // Field by field: the Perl datetimes are UTC epoch milliseconds, the
  // lifetime is the datetime difference in seconds (the MP `H` unit).
  let history = open_history(&dir).await;
  let rows = history_rows(&history, "VEH1").await;
  assert_eq!(rows.len(), 1, "{:?}", rows);
  let row = &rows[0];
  assert_eq!(row.vehicle_id, "VEH1");
  assert_eq!(row.record_type, "D");
  assert_eq!(row.record_number, 5);
  assert_eq!(row.timestamp, CHANGED_MS);
  assert_eq!(row.lifetime, 31_536_000);
  assert_eq!(row.expires_at, H_EXPIRES_MS);
  assert_eq!(row.data, "data-one");
  assert_eq!(history_rows(&history, "VEH3").await.len(), 1);
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18: a second run imports nothing; every row answers
/// `skipped_existing` and the row count does not change.
#[tokio::test]
async fn import_history_is_idempotent()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 6, "data-two", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_history_source("hidem", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let (first_code, first_text) = run_import(&history_args).await;
  assert_eq!(first_code, 0, "{first_text}");
  assert_eq!(history_count(&report(&first_text), "imported"), 2, "{first_text}");
  let (second_code, second_text) = run_import(&history_args).await;
  assert_eq!(second_code, 0, "{second_text}");
  let second = report(&second_text);
  assert_eq!(history_count(&second, "imported"), 0, "{second_text}");
  assert_eq!(history_count(&second, "skipped_existing"), 2, "{second_text}");
  assert_eq!(history_count(&second, "skipped_expired"), 0, "{second_text}");
  let history = open_history(&dir).await;
  assert_eq!(history_rows(&history, "VEH1").await.len(), 2, "the row count did not change");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18: an expired row, a row for an unknown vehicle, a row for the
/// second owner of a duplicate vehicle id and a 5-year lifetime under
/// `max_lifetime_days = 365` are all skipped or clamped the way SPEC says.
#[tokio::test]
async fn import_history_skips_expired_unknown_and_clamps()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(2, "VEH2", "Bob one", "pw-two", "CAR", 0),
  car(1, "DUP", "First", "dup-pass-1", "CAR", 0),
  car(2, "DUP", "Second", "dup-pass-2", "CAR", 0),
  // Already expired: skipped.
  hmsg(1, "VEH1", "D", 1, "old", "2020-01-01 00:00:00", "2021-01-01 00:00:00"),
  // No such vehicle in the new store: skipped.
  hmsg(1, "VEHX", "D", 2, "x", CHANGED, H_EXPIRES),
  // The second owner of a duplicate vehicle id: the vehicle is kept for
  // alice, so bob's row is skipped.
  hmsg(2, "DUP", "D", 3, "dup", CHANGED, H_EXPIRES),
  // A 5-year lifetime clamps to 365 days; the row stays live and stores the
  // clamped lifetime.
  hmsg(2, "VEH2", "D", 4, "clamp", "2026-06-01 00:00:00", "2037-06-01 00:00:00"),
  // The same 5-year lifetime on a 2-year-old row: the clamped expiry is
  // already past, so the row is skipped.
  hmsg(2, "VEH2", "D", 5, "clamp-old", "2024-06-01 00:00:00", "2029-06-01 00:00:00"),
  ];
  let Some((source, args)) = setup_history_source("hclamp", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let (code, text) = run_import(&history_args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(history_count(&report, "imported"), 1, "{text}");
  assert_eq!(history_count(&report, "skipped_expired"), 2, "{text}");
  assert_eq!(history_count(&report, "skipped_existing"), 0, "{text}");
  assert_eq!(history_count(&report, "skipped_unknown_vehicle"), 2, "{text}");

  // The clamped row: `lifetime` is the clamp, 365 days, and `expires_at` is
  // `timestamp` plus the clamped lifetime.
  let history = open_history(&dir).await;
  let rows = history_rows(&history, "VEH2").await;
  assert_eq!(rows.len(), 1, "{:?}", rows);
  assert_eq!(rows[0].record_number, 4);
  assert_eq!(rows[0].lifetime, 31_536_000, "the lifetime is clamped to 365 days");
  assert_eq!(rows[0].timestamp, 1_780_272_000_000, "2026-06-01 00:00:00 UTC");
  assert_eq!(rows[0].expires_at, 1_811_808_000_000, "the clamped expiry, not the Perl one");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18: the table is read in bounded pages. With a page size of 2
/// (test hook), 5 rows make 2.5 pages; every row lands once.
#[tokio::test]
async fn import_history_paged()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 1, "one", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 2, "two", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 3, "three", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 4, "four", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 5, "five", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_history_source("hpage", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    history_page_size: 2,
    ..args.clone()
    };
  let (code, text) = run_import(&history_args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(history_count(&report, "imported"), 5, "{text}");
  assert_eq!(history_count(&report, "skipped_existing"), 0, "{text}");
  let history = open_history(&dir).await;
  let rows = history_rows(&history, "VEH1").await;
  assert_eq!(rows.len(), 5, "every row landed once: {:?}", rows.iter().map(|row| row.record_number).collect::<Vec<_>>());
  let mut numbers: Vec<i64> = rows.iter().map(|row| row.record_number).collect();
  numbers.sort_unstable();
  assert_eq!(numbers, vec![1, 2, 3, 4, 5], "no row twice");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18: without `--history` the history table is not read at all, not
/// even its column check — the table may even be missing.
#[tokio::test]
async fn import_without_history_flag_reads_no_history()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_source("nohistory", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  {
  let pool = db_pool(&source.target, &source.name).await;
  sqlx::query("DROP TABLE ovms_historicalmessages").execute(&pool).await.expect("drop table");
  pool.close().await;
  }
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert!(report.history.is_none(), "no history line without --history: {text}");
  assert_eq!(counts(&report, "users"), (1, 0, 0), "{text}");
  assert_eq!(counts(&report, "vehicles"), (1, 0, 0), "{text}");
  source.drop_db().await;
  }

/// SPEC §18: `--history` with `[history] backend = "none"` (the default
/// when the config is silent) is a usage error, and nothing is written.
#[tokio::test]
async fn import_history_backend_none_refused()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_source("hnone", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let mut out = Vec::new();
  let code = ovms_server_x::import_perl::run(&history_args, &mut out).await;
  assert_eq!(code, 2, "backend none is a usage error");
  assert!(out.is_empty(), "nothing is written and nothing reported: {}", String::from_utf8_lossy(&out));
  // Nothing was opened: the only file in the data directory is the config
  // the caller wrote.
  let mut files: Vec<String> = std::fs::read_dir(&dir).expect("data dir").filter_map(|entry| entry.ok().map(|entry| entry.file_name().to_string_lossy().into_owned())).collect();
  files.sort_unstable();
  assert_eq!(files, vec!["import.toml"], "no store was opened");
  source.drop_db().await;
  }

/// SPEC §18: a dry run with `--history` counts without writing; the real
/// run then creates exactly what the dry run counted.
#[tokio::test]
async fn import_history_dry_run_writes_nothing()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "D", 6, "data-two", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_history_source("hdry", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let dry = ImportArgs
    {
    dry_run: true,
    ..history_args.clone()
    };
  let (code, first_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{first_text}");
  let first = report(&first_text);
  assert!(first.would_migrate && first.history_would_migrate, "an unmigrated store would migrate: {first_text}");
  assert_eq!(history_count(&first, "imported"), 2, "{first_text}");
  // Nothing was written: the same dry run answers the same counts again.
  let (code, second_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{second_text}");
  assert_eq!(report(&second_text).history, first.history, "the second dry run sees the same empty store");
  // The real run then imports exactly what the dry run counted.
  let (code, real_text) = run_import(&history_args).await;
  assert_eq!(code, 0, "{real_text}");
  let real = report(&real_text);
  assert_eq!(real.history, first.history, "the dry run printed the real counts");
  // A dry run on the migrated store finds every row already there.
  let (code, kept_text) = run_import(&dry).await;
  assert_eq!(code, 0, "{kept_text}");
  let kept = report(&kept_text);
  assert!(!kept.history_would_migrate, "the migrations are current");
  assert_eq!(history_count(&kept, "imported"), 0, "{kept_text}");
  assert_eq!(history_count(&kept, "skipped_existing"), 2, "{kept_text}");
  let history = open_history(&dir).await;
  assert_eq!(history_rows(&history, "VEH1").await.len(), 2, "still exactly the imported rows");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18 (orchestrator decision, round I-2): an email address the store
/// rejects does not abort the run; the user is created with no email and
/// reported `email_invalid`.
#[tokio::test]
async fn import_invalid_email_imports_user_without_email()
  {
  // A control character is an address the store rejects (`email_ok`).
  let seed = vec![
  format!("INSERT INTO ovms_owners (owner, name, mail, pass, status, deleted, changed) VALUES (1, 'baddir', 'bad\u{1}@example.com', '{DRUPAL}', 1, 0, '{CHANGED}')"),
  ];
  let Some((source, args)) = setup_source("hbadmail", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the run finished: {text}");
  let report = report(&text);
  assert_eq!(counts(&report, "users"), (1, 0, 0), "{text}");
  assert!(report.skips.iter().any(|line| line == "users baddir email_invalid"), "{text}");
  let store = open_store(&dir).await;
  let baddir = store.get_user_by_username("baddir").await.expect("the user exists");
  assert_eq!(baddir.email, None, "the rejected address is left empty");
  assert_eq!(baddir.password_hash.as_deref(), Some(DRUPAL), "the rest of the row is imported");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18 (orchestrator decision, round I-2): a push registration whose
/// Perl `owner` is not the owner whose vehicle was kept is skipped as
/// `owner_skipped`; it is never imported under another user.
#[tokio::test]
async fn import_push_for_other_owner_is_skipped()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "DUP", "First", "dup-pass-1", "CAR", 0),
  car(2, "DUP", "Second", "dup-pass-2", "CAR", 0),
  notify(1, "DUP", "com.alice", "apns", "token", "PUSHVAL-A", 1),
  notify(2, "DUP", "com.bob", "fcm", "token", "PUSHVAL-B", 1),
  ];
  let Some((source, args)) = setup_source("hpushowner", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "push"), (1, 0, 1), "{text}");
  assert!(report.skips.iter().any(|line| line == "push DUP owner_skipped"), "{text}");
  let store = open_store(&dir).await;
  let pushes = store.list_push("DUP").await.expect("pushes");
  assert_eq!(pushes.len(), 1, "only the kept owner's registration landed");
  assert_eq!(pushes[0].app_id, "com.alice");
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert_eq!(pushes[0].user_id, alice.id, "the registration belongs to the vehicle's owner");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: one bad row never stops the run. The normal path first: the
/// good rows land. An empty push token, an empty push type and a control
/// character in a vehicle name are each skipped as `invalid_row` with the
/// name of the field, the run exits 0, and a re-run is idempotent and
/// still exits 0.
#[tokio::test]
async fn import_bad_rows_are_skipped_not_fatal()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(1, "CTL", "Bad\u{1}name", "ctl-pass", "CAR", 0),
  notify(1, "VEH1", "com.good", "apns", "token", "PUSHVAL-1", 1),
  notify(1, "VEH1", "com.badtoken", "apns", "token", "", 1),
  notify(1, "VEH1", "com.badtype", "", "token", "PUSHVAL-2", 1),
  ];
  let Some((source, args)) = setup_source("badrows", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let skips = &[
    "vehicles CTL invalid_row (vehicle name)",
    "push VEH1 invalid_row (push token)",
    "push VEH1 invalid_row (push type)",
    ];
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "one bad row never stops the run: {text}");
  let first = report(&text);
  assert_eq!(counts(&first, "users"), (2, 0, 0), "{text}");
  assert_eq!(counts(&first, "vehicles"), (1, 0, 1), "{text}");
  assert_eq!(counts(&first, "push"), (1, 0, 2), "{text}");
  assert_skips(&first, skips);
  // The good rows landed; the refused ones did not.
  let store = open_store(&dir).await;
  assert!(store.get_vehicle("VEH1").await.is_ok(), "the good car imported");
  assert!(store.get_vehicle("CTL").await.is_err(), "the refused car did not land");
  let pushes = store.list_push("VEH1").await.expect("pushes");
  assert_eq!(pushes.len(), 1, "only the good registration landed: {:?}", pushes.iter().map(|row| row.app_id.clone()).collect::<Vec<_>>());
  assert_eq!(pushes[0].token, "PUSHVAL-1");
  drop(store);
  // A re-run is idempotent and still exits 0: the bad rows are attempted
  // again, refused again, and reported again.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the re-run also finishes: {text}");
  let second = report(&text);
  assert_eq!(counts(&second, "users"), (0, 2, 0), "{text}");
  assert_eq!(counts(&second, "vehicles"), (0, 1, 1), "{text}");
  assert_eq!(counts(&second, "push"), (0, 1, 2), "{text}");
  assert_skips(&second, skips);
  source.drop_db().await;
  }

/// SPEC §18, SEC0-4: an `ovms_carmessages` row whose vehicle id the server
/// refuses (`a b`, legal in Perl) is skipped with `invalid_vehicle_id`; the
/// run exits 0 and the good rows are imported. One bad row never stops the
/// run.
#[tokio::test]
async fn import_skips_carmessage_with_invalid_vehicle_id()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(2, "VEH3", "Bob one", "pw-three", "CAR", 0),
  carmessage(1, "VEH1", "S", 1, CHANGED, 0, "", "1,silly,0"),
  // The bad row: whitespace in the vehicle id.
  carmessage(2, "a b", "S", 1, CHANGED, 0, "", "0"),
  carmessage(2, "VEH3", "D", 1, CHANGED, 0, "", "enc"),
  ];
  let Some((source, args)) = setup_source("badcarmsg", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "one bad row never stops the run: {text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "records"), (2, 0, 1), "{text}");
  assert!(parsed.skips.iter().any(|line| line == "records a b invalid_vehicle_id"), "{text}");
  // The other rows are imported.
  let store = open_store(&dir).await;
  let rows = store.load_vehicle_records().await.expect("records");
  let mut codes = rows.iter().map(|row| (row.vehicle_id.clone(), row.code)).collect::<Vec<_>>();
  codes.sort();
  assert_eq!(codes, vec![("VEH1".to_string(), 'S'), ("VEH3".to_string(), 'D')], "the good rows imported: {codes:?}");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18, SEC0-4: the same rule for `ovms_notifies`: a push
/// registration whose vehicle id the server refuses is skipped with
/// `invalid_vehicle_id`; the run exits 0 and the other registrations land.
#[tokio::test]
async fn import_skips_notify_with_invalid_vehicle_id()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(2, "VEH3", "Bob one", "pw-three", "CAR", 0),
  notify(1, "VEH1", "com.example.app", "apns", "token", "PUSHVAL-1", 1),
  // The bad row: whitespace in the vehicle id.
  notify(2, "a b", "com.example.bad", "fcm", "token", "PUSHVAL-BAD", 1),
  notify(2, "VEH3", "com.example.other", "fcm", "token", "PUSHVAL-2", 1),
  ];
  let Some((source, args)) = setup_source("badnotify", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "one bad row never stops the run: {text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "push"), (2, 0, 1), "{text}");
  assert!(parsed.skips.iter().any(|line| line == "push a b invalid_vehicle_id"), "{text}");
  // The other registrations are imported.
  let store = open_store(&dir).await;
  let pushes = store.list_push("VEH3").await.expect("pushes");
  assert_eq!(pushes.len(), 1);
  assert_eq!(pushes[0].app_id, "com.example.other");
  assert_eq!(store.list_push("VEH1").await.expect("pushes").len(), 1);
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: a row with `active = 0` is skipped and reported `inactive`;
/// it is never imported as active.
#[tokio::test]
async fn import_inactive_push_skipped()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  notify(1, "VEH1", "com.active", "apns", "token", "PUSHVAL-A", 1),
  notify(1, "VEH1", "com.off", "fcm", "token", "PUSHVAL-B", 0),
  ];
  let Some((source, args)) = setup_source("inactive", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "push"), (1, 0, 1), "{text}");
  assert_skips(&report, &["push VEH1 inactive"]);
  let store = open_store(&dir).await;
  let pushes = store.list_push("VEH1").await.expect("pushes");
  assert_eq!(pushes.len(), 1, "only the active registration landed");
  assert_eq!(pushes[0].app_id, "com.active");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18: Perl names in the report are escaped — control characters and
/// non-printable bytes as `\xNN`, one line per skip.
#[tokio::test]
async fn import_report_escapes_names()
  {
  let seed = vec![
  // The normal path first: a clean owner and car import.
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "esc\u{1b}[31mred\nx", "esc@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  car(2, "ESC\u{1b}[31mid", "Name", "esc-pass", "CAR", 0),
  ];
  let Some((source, args)) = setup_source("escape", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "users"), (1, 0, 1), "{text}");
  assert_eq!(counts(&report, "vehicles"), (1, 0, 1), "{text}");
  // ESC is `\x1B` (uppercase), the newline is `\x0A`, and each skip stays
  // one line.
  assert_skips(&report, &[
    "users esc\\x1B[31mred\\x0Ax invalid_username",
    "vehicles ESC\\x1B[31mid invalid_vehicle_id",
    ]);
  assert!(!text.contains('\u{1b}'), "no raw escape byte in the report: {text:?}");
  source.drop_db().await;
  }

/// SPEC §9.2 maps the permit words. A word the mapping does not know is
/// dropped: the key is still imported (with the permissions of the known
/// words — none, for the single free-text word Perl keeps) and reported
/// once with reason `permit_unknown` and the word escaped.
#[tokio::test]
async fn import_unknown_permit_reported()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  token(1, TOKEN_1, "app1", "purpose1", "none"),
  token(1, TOKEN_2, "app2", "", "mqtt"),
  ];
  let Some((source, args)) = setup_source("permit", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let first = report(&text);
  assert_eq!(counts(&first, "tokens"), (2, 0, 0), "{text}");
  assert_skips(&first, &["tokens alice permit_unknown (permit none)"]);
  // The unknown word's key is imported with no permissions; the known
  // word's key keeps its mapping.
  let store = open_store(&dir).await;
  let alice = store.get_user_by_username("alice").await.expect("alice");
  let keys = store.list_api_keys(alice.id).await.expect("keys");
  assert_eq!(keys.len(), 2);
  let unknown = keys.iter().find(|key| key.legacy_permit.as_deref() == Some("none")).expect("the unknown key");
  assert!(unknown.permissions.is_empty(), "the unknown word grants nothing: {:?}", unknown.permissions);
  let known = keys.iter().find(|key| key.legacy_permit.as_deref() == Some("mqtt")).expect("the known key");
  assert_eq!(known.permissions, vec!["mqtt".to_string()]);
  drop(store);
  // A re-run keeps both keys and still reports the unknown word, so a key
  // with no permissions stays visible in the report.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let second = report(&text);
  assert_eq!(counts(&second, "tokens"), (0, 2, 0), "{text}");
  assert_skips(&second, &["tokens alice permit_unknown (permit none)"]);
  source.drop_db().await;
  }

/// SPEC §18: the report is printed on every exit, also on exit 1. A store
/// that cannot open mid-run (here: the history store, after every core row
/// has landed) exits 1 and the partial report is on STDOUT.
#[tokio::test]
async fn import_report_printed_on_exit_1()
  {
  let Some((source, args)) = setup_source("exit1", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  config_toml_broken_history(args.config.parent().expect("config dir"));
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let (code, text) = run_import(&history_args).await;
  assert_eq!(code, 1, "a store that cannot open is an error: {text}");
  // The partial report is on STDOUT: everything done before the failure.
  let report = report(&text);
  assert_eq!(counts(&report, "users"), (3, 0, 0), "{text}");
  assert_eq!(counts(&report, "vehicles"), (4, 0, 0), "{text}");
  assert_eq!(counts(&report, "tokens"), (2, 0, 0), "{text}");
  assert_eq!(counts(&report, "push"), (2, 0, 0), "{text}");
  assert!(report.history.is_none(), "the history store never opened: {text}");
  // The rows the report names are really there.
  let store = open_store(args.config.parent().expect("config dir")).await;
  assert!(store.get_user_by_username("alice").await.is_ok(), "the core rows landed before the failure");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §9.1 and §18 (reversed 2026-12-17, gaps G-USERNAME, G-NAME, G10):
/// a username Drupal 7 accepts is imported as it is (`AuthDrupal.pm:61-90`
/// looked the owner up by name as typed), a vehicle id Perl accepted
/// (`openvehicles.module:111-117`) is imported as it is, `telephone`
/// becomes `phone` when it fits the §9.1 rule, and `ovms_carmessages`
/// lands in `vehicle_records` with the vehicle's `v_ptoken` and the newest
/// `m_msgtime` as `last_update`.
#[tokio::test]
async fn import_drupal_names_and_carmessages_and_phone()
  {
  let seed = vec![
  owner(1, "john smith", "john@example.com", DRUPAL, 1, 0),
  owner(2, "a@b.c", "", DRUPAL, 1, 0),
  owner(3, "o''neil", "", DRUPAL, 1, 0),
  owner(4, "x+y", "", DRUPAL, 1, 0),
  owner(5, "bad/name", "", DRUPAL, 1, 0),
  owner(6, "", "", DRUPAL, 1, 0),
  car_full(1, "car@1", "Smith one", "pw-one", "+49 (0)30 12", ""),
  car_full(1, "x:y", "", "pw-two", "call me maybe?", ""),
  car_full(2, "a''b", "", "pw-three", "", ""),
  car_full(4, "Ä-öl", "", "pw-four", "", ""),
  car_full(3, "PTOK", "", "pw-five", "", "paranoid-token-1"),
  car(2, "car@1", "second", "pw-dup", "CAR", 0),
  car(1, "with space", "", "pw", "CAR", 0),
  car(1, "a,b", "", "pw", "CAR", 0),
  car(1, "a/b", "", "pw", "CAR", 0),
  car(1, "a+b", "", "pw", "CAR", 0),
  car(1, "*", "", "pw", "CAR", 0),
  carmessage(1, "car@1", "S", 1, CHANGED, 0, "", "1,silly,0"),
  carmessage(1, "car@1", "D", 1, CHANGED, 1, "paranoid-token-1", "enc"),
  carmessage(3, "PTOK", "S", 1, CHANGED, 0, "", "0"),
  carmessage(1, "car@1", "g", 1, CHANGED, 0, "", "grp"),
  carmessage(1, "car@1", "W", 0, CHANGED, 0, "", "stale"),
  carmessage(9, "NOVEH", "S", 1, CHANGED, 0, "", "0"),
  carmessage(2, "car@1", "L", 1, CHANGED, 0, "", "0"),
  ];
  let Some((source, args)) = setup_source("drupal_names", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the run finished: {text}");
  let report = report(&text);
  // The four Drupal names are users; the name Drupal itself refuses (a
  // `/`, an empty name) is `invalid_username`.
  assert_eq!(counts(&report, "users"), (4, 0, 2), "{text}");
  // `car@1` is kept by owner 1; the second owner's row is `vehicle_id_taken`.
  assert_eq!(counts(&report, "vehicles"), (5, 0, 6), "{text}");
  // The three rows of the kept owners are records; the rest are skipped.
  assert_eq!(counts(&report, "records"), (3, 0, 4), "{text}");
  // The skip lines, per entity and reason (the vehicleid ordering is the
  // MariaDB collation's, so the counts are asserted, not the order).
  assert_eq!(skip_lines(&report, "users", "invalid_username").len(), 2, "users: {text}");
  // `skip_lines` splits on the first spaces, so a name with a space is
// counted directly from the list.
let invalid_ids = skip_lines(&report, "vehicles", "invalid_vehicle_id");
  assert_eq!(invalid_ids.len(), 4, "{invalid_ids:?}: {text}");
  assert!(report.skips.iter().any(|line| line == "vehicles with space invalid_vehicle_id"), "{text}");
  assert_eq!(skip_lines(&report, "vehicles", "vehicle_id_taken").len(), 1, "taken: {text}");
  assert_eq!(skip_lines(&report, "vehicles", "phone_invalid").len(), 1, "phone: {text}");
  assert_eq!(skip_lines(&report, "records", "owner_skipped").len(), 1, "owner: {text}");
  assert_eq!(skip_lines(&report, "records", "inactive").len(), 1, "inactive: {text}");
  assert_eq!(skip_lines(&report, "records", "invalid_row").len(), 1, "row: {text}");
  assert_eq!(skip_lines(&report, "records", "vehicle_missing").len(), 1, "miss: {text}");
  // The name with a space is reported escaped on one line.
  assert!(report.skips.iter().any(|line| line.starts_with("users bad/name invalid_username")), "{text}");

  // The row facts in the store.
  let store = open_store(&dir).await;
  let smith = store.get_user_by_username("john smith").await.expect("john smith");
  assert_eq!(smith.username, "john smith");
  let plus = store.get_user_by_username("x+y").await.expect("x+y");
  assert_eq!(plus.username, "x+y");
  let at = store.get_user_by_username("a@b.c").await.expect("a@b.c");
  assert_eq!(at.username, "a@b.c");
  // The vehicle ids as Perl accepted them.
  let car_at = store.get_vehicle("car@1").await.expect("car@1");
  assert_eq!(car_at.phone, "+49 (0)30 12");
  let colon = store.get_vehicle("x:y").await.expect("x:y");
  assert_eq!(colon.phone, "", "a phone the rule refuses imports as none");
  let ptok = store.get_vehicle("PTOK").await.expect("PTOK");
  assert_eq!(ptok.ptoken, "paranoid-token-1", "`v_ptoken` is the vehicle's `ptoken`");
  assert_eq!(ptok.last_update, Some(CHANGED_MS), "`last_update` is the newest `m_msgtime`");
  let records = store.load_vehicle_records().await.expect("records");
  let mut codes = records.iter().filter(|row| row.vehicle_id.eq_ignore_ascii_case("car@1")).map(|row| (row.code, row.paranoid, row.ptoken.clone(), row.msg.clone())).collect::<Vec<_>>();
  codes.sort();
  assert_eq!(codes, vec![('D', true, "paranoid-token-1".to_string(), "enc".to_string()), ('S', false, String::new(), "1,silly,0".to_string())]);
  let ptok_rows = records.iter().filter(|row| row.vehicle_key == "ptok").count();
  assert_eq!(ptok_rows, 1, "PTOK carries its own S row");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §18 and §7.6 (reversed 2026-12-17, gap G-PERSIST; the leftover of
/// round a11): `ovms_carmessages` is imported into `vehicle_records`, the
/// loader unpacks them at the next start, and the v1 `/api/protocol` plain
/// row carries the token the row was stored with
/// (`ovms_carmessages.m_ptoken`, printed as stored at
/// `ApiHttpCore.pm:369-371`), not an empty one.
#[tokio::test]
async fn import_carmessages_and_ptoken()
  {
  let seed = vec![
  owner(1, "driver", "driver@example.com", DRUPAL, 1, 0),
  car_full(1, "VEH1", "One", "car-pass-1", "", "paranoid-token-1"),
  carmessage(1, "VEH1", "S", 1, CHANGED, 0, "stored-plain-token", "1,silly,0"),
  carmessage(1, "VEH1", "D", 1, CHANGED, 1, "paranoid-token-1", "enc"),
  ];
  let Some((source, args)) = setup_source("ptoken", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the run finished: {text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "records"), (2, 0, 0), "{text}");

  // The stored rows: both records, with their own flags and tokens.
  let store = open_store(&dir).await;
  let rows = store.load_vehicle_records().await.expect("rows");
  let mut codes = rows.iter().map(|row| (row.code, row.paranoid, row.ptoken.clone(), row.msg.clone())).collect::<Vec<_>>();
  codes.sort();
  assert_eq!(codes, vec![('D', true, "paranoid-token-1".to_string(), "enc".to_string()), ('S', false, "stored-plain-token".to_string(), "1,silly,0".to_string())]);
  let vehicle = store.get_vehicle("VEH1").await.expect("vehicle");
  assert_eq!(vehicle.ptoken, "paranoid-token-1");
  assert_eq!(vehicle.last_update, Some(CHANGED_MS));
  drop(store);

  // A second run keeps the rows (the natural key) and imports nothing.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the second run finished: {text}");
  let again = report(&text);
  assert_eq!(counts(&again, "records"), (0, 2, 0), "{text}");
  assert_eq!(counts(&again, "vehicles"), (0, 1, 0), "{text}");

  // At the next start the loader unpacks the rows, and the v1 protocol
  // answer carries the stored `m_ptoken` of each row.
  let server = test_start(server_config(&dir)).await.expect("server starts on the imported store");
  let http = server.bound.http.expect("http");
  let login = http_call(http, "GET /api/cookie?username=driver&password=test-secret-1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await;
  assert!(login.starts_with("HTTP/1.1 200"), "{login}");
  let cookie = cookie_of(&login);
  let body = http_call(http, &format!("GET /api/protocol/VEH1 HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")).await;
  assert!(body.starts_with("HTTP/1.1 200"), "{body}");
  let rows = serde_json::from_str::<serde_json::Value>(body_of_text(&body)).expect("protocol rows");
  let row_of = |code: &str| rows.as_array().expect("array").iter().find(|row| row["m_code"] == *code).unwrap_or_else(|| panic!("no {code} row: {rows}"));
  let s = row_of("S");
  assert_eq!(s["m_paranoid"], 0, "{s}");
  assert_eq!(s["m_ptoken"], "stored-plain-token", "the stored token of the row, not an empty one");
  // `m_msg` of a plain row is the record rendered from the loaded metrics
  // (SPEC §7.6); the token is the stored column this round restores.
  let d = row_of("D");
  assert_eq!(d["m_paranoid"], 1, "{d}");
  assert_eq!(d["m_ptoken"], "paranoid-token-1");
  assert_eq!(d["m_msg"], "enc");
  assert_eq!(server.stop().await, 0);
  source.drop_db().await;
  }

/// Owner decision 2026-12-18, normal path: a Perl vehicle id stored with a
/// trailing space (`ABC123 `, matched by the module's `ABC123` through
/// MariaDB's PAD SPACE comparison) is imported under the trimmed id and
/// reported `vehicle_id_trimmed` with the old id quoted and the new id.
#[tokio::test]
async fn import_trims_trailing_space_vehicle_id()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "ABC123 ", "Spacey", "space-pass", "CAR", 0),
  ];
  let Some((source, args)) = setup_source("trim", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "vehicles"), (1, 0, 0), "{text}");
  assert_skips(&parsed, &["vehicles \"ABC123 \" vehicle_id_trimmed (-> ABC123)"]);
  // The vehicle is stored under the trimmed id, not the whitespace one.
  let store = open_store(&dir).await;
  let vehicle = store.get_vehicle("ABC123").await.expect("the trimmed id");
  assert_eq!(vehicle.vehicle_id, "ABC123");
  assert!(store.get_vehicle("ABC123 ").await.is_err(), "no row under the whitespace id");
  drop(store);
  source.drop_db().await;
  }

/// Owner decision 2026-12-18: the push registrations, the records and the
/// state of a vehicle imported under a trimmed id join it the way Perl
/// compared ids, with the surrounding whitespace removed, so the trimmed
/// vehicle keeps its push registrations and records.
#[tokio::test]
async fn import_trimmed_vehicle_keeps_push_and_records()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car_full(1, "ABC123 ", "Spacey", "space-pass", "+49 30 12", "ptoken-1"),
  carmessage(1, "ABC123 ", "S", 1, CHANGED, 0, "", "1,silly,0"),
  carmessage(1, "ABC123 ", "D", 1, CHANGED, 1, "ptoken-1", "enc"),
  notify(1, "ABC123 ", "com.example.app", "apns", "token", "PUSHVAL-1", 1),
  ];
  let Some((source, args)) = setup_source("trimjoin", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "vehicles"), (1, 0, 0), "{text}");
  assert_eq!(counts(&parsed, "records"), (2, 0, 0), "{text}");
  assert_eq!(counts(&parsed, "push"), (1, 0, 0), "{text}");
  // Everything landed under the trimmed id: the records with the newest
  // `m_msgtime` as the vehicle's `last_update`, the paranoid token from
  // `v_ptoken`, and the registration.
  let store = open_store(&dir).await;
  let vehicle = store.get_vehicle("ABC123").await.expect("the trimmed vehicle");
  assert_eq!(vehicle.ptoken, "ptoken-1");
  assert_eq!(vehicle.last_update, Some(CHANGED_MS));
  let rows = store.load_vehicle_records().await.expect("records");
  assert_eq!(rows.len(), 2, "{rows:?}");
  assert!(rows.iter().all(|row| row.vehicle_id == "ABC123"), "the records joined the trimmed vehicle: {:?}", rows.iter().map(|row| row.vehicle_id.clone()).collect::<Vec<_>>());
  let pushes = store.list_push("ABC123").await.expect("pushes");
  assert_eq!(pushes.len(), 1, "the registration followed the trimmed vehicle");
  assert_eq!(pushes[0].app_id, "com.example.app");
  drop(store);
  source.drop_db().await;
  }

/// Owner decision 2026-12-18: a trimmed id that another Perl vehicle
/// already has is a collision. The clean row is imported (the normal path
/// first); the whitespace row is skipped as `vehicle_id_collision`, with
/// both ids named, and stays skipped on a re-run.
#[tokio::test]
async fn import_trim_collision_skipped_and_reported()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "ABC123", "Clean", "clean-pass", "CAR", 0),
  car(2, "ABC123 ", "Spacey", "space-pass", "CAR", 0),
  ];
  let Some((source, args)) = setup_source("trimcoll", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let parsed = report(&text);
  assert_eq!(counts(&parsed, "vehicles"), (1, 0, 1), "{text}");
  assert_skips(&parsed, &["vehicles \"ABC123 \" vehicle_id_collision (collides with ABC123)"]);
  // The clean row's owner keeps the id.
  let store = open_store(&dir).await;
  let vehicle = store.get_vehicle("ABC123").await.expect("vehicle");
  let alice = store.get_user_by_username("alice").await.expect("alice");
  assert_eq!(vehicle.owner_id, alice.id);
  drop(store);
  // A re-run keeps the clean row and still skips the whitespace one.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let second = report(&text);
  assert_eq!(counts(&second, "vehicles"), (0, 1, 1), "{text}");
  assert_skips(&second, &["vehicles \"ABC123 \" vehicle_id_collision (collides with ABC123)"]);
  source.drop_db().await;
  }

/// Owner decision 2026-12-18: the import is idempotent. A second run finds
/// the trimmed vehicle and reports it `kept`, records and registration
/// included.
#[tokio::test]
async fn import_trim_second_run_kept()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car_full(1, "ABC123 ", "Spacey", "space-pass", "", "ptoken-1"),
  carmessage(1, "ABC123 ", "S", 1, CHANGED, 0, "", "1,silly,0"),
  notify(1, "ABC123 ", "com.example.app", "apns", "token", "PUSHVAL-1", 1),
  ];
  let Some((source, args)) = setup_source("trimkept", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let (first_code, first_text) = run_import(&args).await;
  assert_eq!(first_code, 0, "{first_text}");
  let first = report(&first_text);
  assert_eq!(counts(&first, "vehicles"), (1, 0, 0), "{first_text}");
  assert_eq!(counts(&first, "records"), (1, 0, 0), "{first_text}");
  assert_eq!(counts(&first, "push"), (1, 0, 0), "{first_text}");
  let (second_code, second_text) = run_import(&args).await;
  assert_eq!(second_code, 0, "{second_text}");
  let second = report(&second_text);
  assert_eq!(counts(&second, "vehicles"), (0, 1, 0), "{second_text}");
  assert_eq!(counts(&second, "records"), (0, 1, 0), "{second_text}");
  assert_eq!(counts(&second, "push"), (0, 1, 0), "{second_text}");
  // The trim is still visible in the report while the Perl row carries the
  // whitespace.
  assert!(second.skips.iter().any(|line| line == "vehicles \"ABC123 \" vehicle_id_trimmed (-> ABC123)"), "{second_text}");
  // Nothing changed in the store.
  let store = open_store(&dir).await;
  assert!(store.get_vehicle("ABC123").await.is_ok(), "the trimmed vehicle is still there");
  assert_eq!(store.load_vehicle_records().await.expect("records").len(), 1, "still exactly one record row");
  assert_eq!(store.list_push("ABC123").await.expect("pushes").len(), 1, "still exactly one registration");
  drop(store);
  source.drop_db().await;
  }

/// A process-wide lock, so the fixture tests share the MariaDB server
/// politely.
fn mysql_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

/// Whether a missing MariaDB target is a failure instead of a skip.
fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1")
  || std::env::var("OVMS_REQUIRE_MYSQL").ok().as_deref() == Some("1")
  }

/// The MariaDB the fixtures load into, from the environment or
/// `config/local-mariadb.toml`.
struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// The MariaDB target, or `None` when it is not configured (the tests skip).
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = workspace_root().join("config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// The workspace root, from the crate's manifest dir.
fn workspace_root() -> PathBuf
  {
  PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
  }

/// A password file path, resolved against the workspace root when relative.
fn resolve_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute()
    {
    path.display().to_string()
    }
    else
    {
    workspace_root().join(path).display().to_string()
    }
  }

/// Splits an `OVMS_TEST_MYSQL_URL` into its target parts; a password in the
/// URL answers `None`, so the run refuses it.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  if user.contains(':')
    {
    return None;
    }
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

/// The `--from` URL for a database, with the user percent-encoded.
fn mysql_url(target: &MysqlTarget, database: &str) -> String
  {
  format!("mysql://{}@{}:{}/{}", encode(&target.user), target.host, target.port, database)
  }

/// Percent-encodes everything outside the unreserved characters.
fn encode(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
      {
      out.push(char::from(byte));
      }
      else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// A pool on the target's admin database, for creating and dropping
/// throwaway databases.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(&target.database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// A unique throwaway database name.
fn db_name(label: &str) -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis();
  format!("ovms_test_{label}_{stamp:x}_{}", std::process::id())
  }

/// Creates a throwaway database; the name is checked so nothing escapes the
/// fixture.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

/// Drops a throwaway database.
async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }

/// One raw HTTP/1.1 request against a listening server, the way
/// `vehicle_password.rs` drives the v2 REST surface.
async fn http_call(addr: SocketAddr, request: &str) -> String
  {
  let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut buf = Vec::new();
  stream.read_to_end(&mut buf).await.expect("read");
  String::from_utf8_lossy(&buf).into_owned()
  }

/// The value of the first response header named `name`, or `""`.
fn header_of(response: &str, name: &str) -> String
  {
  for line in response.split("\r\n")
    {
    if let Some((header, value)) = line.split_once(':')
      && header.eq_ignore_ascii_case(name)
      {
      return value.trim().to_string();
      }
    }
  String::new()
  }

/// The first `Set-Cookie` value up to its first `;`.
fn cookie_of(response: &str) -> String
  {
  header_of(response, "Set-Cookie").split(';').next().unwrap_or_default().to_string()
  }

/// The body of a raw HTTP/1.1 response, after the blank line.
fn body_of_text(response: &str) -> &str
  {
  response.split_once("\r\n\r\n").map(|(_, body)| body).unwrap_or("")
  }

/// SPEC §26.14: `--history-only` writes history rows and nothing else, and a
/// second run inserts no row. The source is a throwaway MariaDB; the target
/// is a SQLite store the test creates first, as a live server would have.
#[tokio::test]
async fn history_only_import_is_idempotent()
  {
  let seed = vec![
    owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
    car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
    hmsg(1, "VEH1", "S", 1, "12.5,80", "2026-01-02 03:04:05", "2036-12-31 00:00:00"),
    hmsg(1, "VEH1", "S", 2, "13.0,70", "2026-01-02 03:05:05", "2036-12-31 00:00:00"),
    ];
  let Some((source, mut args)) = setup_history_source("honly_idem", &seed, 3650).await
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  seed_live_store(&dir, "alice", "VEH1").await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "imported"), 2, "{text}");
  let history = open_history(&dir).await;
  assert_eq!(history_rows(&history, "VEH1").await.len(), 2, "both rows are stored");
  // A second run finds both natural keys and inserts nothing.
  let (again, again_text) = run_import(&args).await;
  assert_eq!(again, 0, "{again_text}");
  let again_summary = report(&again_text);
  assert_eq!(history_count(&again_summary, "imported"), 0, "a second run inserts no row: {again_text}");
  assert_eq!(history_count(&again_summary, "skipped_existing"), 2, "{again_text}");
  assert_eq!(history_rows(&history, "VEH1").await.len(), 2, "the rows are unchanged");
  source.drop_db().await;
  }

/// SPEC §26.14: `--history-only` never writes the core store. Every core
/// table is counted before and after, and the counts are equal. The normal
/// path runs first: the history row is stored.
#[tokio::test]
async fn history_only_import_leaves_core_store_unchanged()
  {
  let seed = vec![
    owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
    car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
    hmsg(1, "VEH1", "S", 1, "12.5,80", "2026-01-02 03:04:05", "2036-12-31 00:00:00"),
    ];
  let Some((source, mut args)) = setup_history_source("honly_core", &seed, 3650).await
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  seed_live_store(&dir, "alice", "VEH1").await;
  let before = core_row_counts(&dir).await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  assert_eq!(history_count(&report(&text), "imported"), 1, "the normal path stored the row: {text}");
  let after = core_row_counts(&dir).await;
  assert_eq!(before, after, "no core table changed: before {before:?}, after {after:?}");
  source.drop_db().await;
  }

/// SPEC §18, §26.14: a history row whose vehicle is not in the store is
/// counted and skipped, and the rows of a known vehicle are still imported.
#[tokio::test]
async fn history_only_import_skips_unknown_vehicles()
  {
  let seed = vec![
    owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
    car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
    car(1, "VEH9", "Unknown", "abc123", "CAR", 0),
    hmsg(1, "VEH1", "S", 1, "12.5,80", "2026-01-02 03:04:05", "2036-12-31 00:00:00"),
    hmsg(1, "VEH9", "S", 1, "9.0,40", "2026-01-02 03:04:05", "2036-12-31 00:00:00"),
    ];
  let Some((source, mut args)) = setup_history_source("honly_skip", &seed, 3650).await
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  seed_live_store(&dir, "alice", "VEH1").await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "imported"), 1, "the known vehicle's row is stored: {text}");
  assert_eq!(history_count(&summary, "skipped_unknown_vehicle"), 1, "the unknown vehicle is counted: {text}");
  let history = open_history(&dir).await;
  assert_eq!(history_rows(&history, "VEH1").await.len(), 1);
  assert!(history_rows(&history, "VEH9").await.is_empty(), "no row for the unknown vehicle");
  source.drop_db().await;
  }

/// The data directory of an import, from the config file it reads.
fn source_dir(args: &ImportArgs) -> PathBuf
  {
  let text = std::fs::read_to_string(&args.config).expect("config");
  let value: toml::Value = toml::from_str(&text).expect("toml");
  PathBuf::from(value["server"]["data_dir"].as_str().expect("data_dir"))
  }

/// A live server's store: one user and one vehicle, created before the
/// import runs. `--history-only` matches history rows against this store.
async fn seed_live_store(dir: &Path, username: &str, vehicle_id: &str)
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core store").0;
  let user = match core.create_user(&ovms_store::NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: 1,
    }).await
    {
    Ok(user) => user,
    // A second vehicle for the same user reuses the account.
    Err(ovms_store::StoreError::Conflict) => core.get_user_by_username(username).await.expect("user"),
    Err(err) => panic!("user: {err:?}"),
    };
  core.create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: vehicle_id.to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: vec![0; ovms_store::NONCE_LEN],
    password_ciphertext: vec![1],
    is_public: false,
    disabled: false,
    created_at: 1,
    phone: String::new(),
    }).await.expect("vehicle");
  core.close().await;
  }

/// The row count of every table in the core store, keyed by table name.
async fn core_row_counts(dir: &Path) -> std::collections::BTreeMap<String, i64>
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let pool = sqlx::sqlite::SqlitePool::connect(&url).await.expect("core db");
  let tables = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").fetch_all(&pool).await.expect("tables");
  let mut counts = std::collections::BTreeMap::new();
  for table in tables
    {
    let name: String = sqlx::Row::try_get(&table, 0).expect("name");
    assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'), "{name}");
    let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {name}")).fetch_one(&pool).await.expect("count");
    counts.insert(name, count);
    }
  pool.close().await;
  counts
  }

/// SPEC §31 N2 B: the `created_at` of an imported vehicle is the earlier of
/// the Perl car row's `changed` and the vehicle's oldest Perl history
/// timestamp. A vehicle whose history is all newer keeps `changed`, and a
/// vehicle with no history keeps `changed`. A second run does not move it.
#[tokio::test]
async fn imported_vehicle_created_at_is_oldest_history()
  {
  /// `2025-06-01 00:00:00` UTC, the oldest history row of VEH1.
  const OLDEST: i64 = 1_748_736_000_000;
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Old history", "pw-one", "CAR", 0),
  car(1, "VEH2", "Newer history", "pw-two", "CAR", 0),
  car(1, "VEH3", "No history", "pw-three", "CAR", 0),
  hmsg(1, "VEH1", "D", 1, "old", "2025-06-01 00:00:00", "2026-06-01 00:00:00"),
  hmsg(1, "VEH1", "D", 2, "newer", "2025-12-01 00:00:00", "2026-12-01 00:00:00"),
  hmsg(1, "VEH2", "D", 1, "new", "2035-06-01 00:00:00", "2036-06-01 00:00:00"),
  ];
  let Some((source, args)) = setup_source("floor", &seed).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  // No `--history`: the full run reads the oldest timestamp all the same
  // (SPEC §18, N2 B), and it sets `created_at` without writing any row.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(counts(&report, "vehicles"), (3, 0, 0), "{text}");
  assert!(report.history.is_none(), "no history line without --history: {text}");
  let store = open_store(&dir).await;
  let veh1 = store.get_vehicle("VEH1").await.expect("VEH1");
  assert_eq!(veh1.created_at, OLDEST, "the oldest history row is the floor");
  let veh2 = store.get_vehicle("VEH2").await.expect("VEH2");
  assert_eq!(veh2.created_at, CHANGED_MS, "history newer than `changed` keeps `changed`");
  let veh3 = store.get_vehicle("VEH3").await.expect("VEH3");
  assert_eq!(veh3.created_at, CHANGED_MS, "no history keeps `changed`");
  drop(store);
  // A second run keeps the rows, so `created_at` does not move.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let store = open_store(&dir).await;
  assert_eq!(store.get_vehicle("VEH1").await.expect("VEH1").created_at, OLDEST, "a second run does not move `created_at`");
  drop(store);
  source.drop_db().await;
  }

/// SPEC §31 N2 B: `--history-only` accepts a row only when its timestamp is
/// at or after the store vehicle's `created_at`. A vehicle registered after
/// the cutover takes none of its old rows (counted `skipped_before_vehicle`
/// and listed `before_vehicle`); a vehicle an earlier full run imported
/// (its floor is its oldest row) takes all of them.
#[tokio::test]
async fn history_only_skips_rows_before_vehicle_created()
  {
  /// `2026-03-01 00:00:00` UTC, the `created_at` of the re-registered vehicle.
  const REREGISTERED: i64 = 1_772_323_200_000;
  /// `2025-01-01 00:00:00` UTC, the floor of the imported vehicle.
  const IMPORTED: i64 = 1_735_689_600_000;
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Re-registered", "pw-one", "CAR", 0),
  car(1, "VEH2", "Imported", "pw-two", "CAR", 0),
  hmsg(1, "VEH1", "S", 1, "old", "2025-01-01 00:00:00", "2036-01-01 00:00:00"),
  hmsg(1, "VEH1", "S", 2, "new", "2026-06-01 00:00:00", "2036-06-01 00:00:00"),
  hmsg(1, "VEH2", "S", 1, "two", "2025-02-01 00:00:00", "2036-02-01 00:00:00"),
  ];
  let Some((source, mut args)) = setup_history_source("hfloor", &seed, 3650).await
    else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  // The live store: VEH1 registered again after the cutover (a newer
  // `created_at`), VEH2 imported with its floor at its oldest row.
  seed_live_store_at(&dir, "alice", "VEH1", REREGISTERED).await;
  seed_live_store_at(&dir, "alice", "VEH2", IMPORTED).await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "imported"), 2, "VEH1's newer row and all of VEH2: {text}");
  assert_eq!(history_count(&summary, "skipped_before_vehicle"), 1, "{text}");
  assert_eq!(history_count(&summary, "skipped_unknown_vehicle"), 0, "{text}");
  assert!(summary.skips.iter().any(|line| line == "history VEH1 before_vehicle"), "{text}");
  let history = open_history(&dir).await;
  let veh1 = history_rows(&history, "VEH1").await;
  assert_eq!(veh1.len(), 1, "only the row at or after `created_at` landed");
  assert_eq!(veh1[0].record_number, 2, "the older row was refused");
  assert_eq!(history_rows(&history, "VEH2").await.len(), 1, "an imported vehicle takes all of its rows");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §31 N2 B (NOT-1): `--history-only` compares the Perl owner of a row
/// with the store owner, as the full run does. A row whose Perl owner is
/// not the owner of the vehicle in the store, and a row whose vehicle has
/// no `ovms_cars` winner (here: a deleted Perl car whose id was
/// re-registered), is an unknown vehicle — the old owner's history is
/// never grafted onto another user's vehicle.
#[tokio::test]
async fn history_only_skips_rows_of_another_owner()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  owner(2, "bob", "bob@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "pw-one", "CAR", 0),
  car(2, "VEHD", "Bob gone", "pw-two", "CAR", 1),
  hmsg(2, "VEH1", "S", 1, "bobs", "2025-01-01 00:00:00", "2036-01-01 00:00:00"),
  hmsg(2, "VEHD", "S", 1, "old", "2025-01-01 00:00:00", "2036-01-01 00:00:00"),
  ];
  let Some((source, mut args)) = setup_history_source("howner", &seed, 3650).await
    else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  // The live store: alice owns both ids now; VEHD was re-registered.
  seed_live_store(&dir, "alice", "VEH1").await;
  seed_live_store(&dir, "alice", "VEHD").await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "imported"), 0, "no row is grafted onto alice: {text}");
  assert_eq!(history_count(&summary, "skipped_unknown_vehicle"), 2, "bob's row and the deleted car's row: {text}");
  assert_eq!(history_count(&summary, "skipped_before_vehicle"), 0, "{text}");
  let history = open_history(&dir).await;
  assert!(history_rows(&history, "VEH1").await.is_empty(), "no row for alice's vehicle");
  assert!(history_rows(&history, "VEHD").await.is_empty(), "a deleted Perl car keeps none of its rows");
  drop(history);
  source.drop_db().await;
  }

/// A live server's store: one user and one vehicle created at `created_at`,
/// as `--history-only` finds it.
async fn seed_live_store_at(dir: &Path, username: &str, vehicle_id: &str, created_at: i64)
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core store").0;
  let user = match core.create_user(&ovms_store::NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: 1,
    }).await
    {
    Ok(user) => user,
    // A second vehicle for the same user reuses the account.
    Err(ovms_store::StoreError::Conflict) => core.get_user_by_username(username).await.expect("user"),
    Err(err) => panic!("user: {err:?}"),
    };
  core.create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: vehicle_id.to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: vec![0; ovms_store::NONCE_LEN],
    password_ciphertext: vec![1],
    is_public: false,
    disabled: false,
    created_at,
    phone: String::new(),
    }).await.expect("vehicle");
  core.close().await;
  }

/// SPEC §18, §33.6: Perl history rows of type `L` are skipped and counted
/// as `skipped_location`. A `D` row of the same vehicle is imported, which
/// is the normal path.
#[tokio::test]
async fn import_skips_location_records()
  {
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  hmsg(1, "VEH1", "D", 5, "data-one", CHANGED, H_EXPIRES),
  hmsg(1, "VEH1", "L", 0, "1.2,3.4", CHANGED, H_EXPIRES),
  ];
  let Some((source, args)) = setup_history_source("hloc", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let dir = args.config.parent().expect("config dir").to_path_buf();
  let history_args = ImportArgs
    {
    history: true,
    ..args.clone()
    };
  let (code, text) = run_import(&history_args).await;
  assert_eq!(code, 0, "{text}");
  let report = report(&text);
  assert_eq!(history_count(&report, "imported"), 1, "{text}");
  assert_eq!(history_count(&report, "skipped_location"), 1, "{text}");
  assert!(!text.contains("history VEH1 location"), "the rows are counted, not listed: {text}");
  let history = open_history(&dir).await;
  let rows = history_rows(&history, "VEH1").await;
  assert_eq!(rows.len(), 1, "{:?}", rows);
  assert_eq!(rows[0].record_type, "D");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §26.14: `--history-only` skips the traffic counters of the current
/// UTC day, which the running server writes under the same key, and counts
/// them as `skipped_utilisation`. Another type of the same midnight and the
/// counters of an earlier day are imported. A full run (the server is
/// stopped) takes today's counters too.
#[tokio::test]
async fn history_only_skips_todays_utilisation()
  {
  const KIND: &str = "*-OVM-Utilisation";
  // The source database fills in the dates, so the test holds on any day.
  let at = |record_type: &str, number: i64, data: &str, day: &str|
    hmsg(1, "VEH1", record_type, number, data, "DAY", "EXPIRES").replace("'DAY'", day).replace("'EXPIRES'", "UTC_DATE() + INTERVAL 30 DAY");
  let seed = vec![
  owner(1, "alice", "alice@example.com", DRUPAL, 1, 0),
  car(1, "VEH1", "Alice one", "abc123", "CAR", 0),
  at(KIND, 0, "5000", "UTC_DATE()"),
  at(KIND, 1, "6000", "UTC_DATE()"),
  at(KIND, 2, "7000", "UTC_DATE() - INTERVAL 1 DAY"),
  at("S", 3, "midnight", "UTC_DATE()"),
  ];
  let Some((source, mut args)) = setup_history_source("hutil", &seed, 365).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  args.history_only = true;
  args.batch_pause_ms = 0;
  let dir = source_dir(&args);
  seed_live_store(&dir, "alice", "VEH1").await;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "skipped_utilisation"), 2, "today's two counters: {text}");
  assert_eq!(history_count(&summary, "imported"), 2, "yesterday's counter and the S row: {text}");
  assert!(summary.skips.is_empty(), "the rows are counted, not listed: {text}");
  let history = open_history(&dir).await;
  let mut stored: Vec<String> = history_rows(&history, "VEH1").await.into_iter().map(|row| row.data).collect();
  stored.sort();
  assert_eq!(stored, ["7000", "midnight"]);
  args.history_only = false;
  args.history = true;
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(history_count(&summary, "skipped_utilisation"), 0, "{text}");
  assert_eq!(history_count(&summary, "imported"), 2, "a full run takes today's counters: {text}");
  drop(history);
  source.drop_db().await;
  }

/// SPEC §18: a dry run on a migrated store that holds no users yet counts
/// what the real run creates. It stopped at the first vehicle before, because
/// the vehicle's owner was not in the store.
#[tokio::test]
async fn import_dry_run_on_a_migrated_empty_store()
  {
  let Some((source, args)) = setup_source("drymig", &normal_seed()).await
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("import-perl: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let core = open_store(&source_dir(&args)).await;
  core.close().await;
  let dry = ImportArgs
    {
    dry_run: true,
    ..args.clone()
    };
  let (code, text) = run_import(&dry).await;
  assert_eq!(code, 0, "{text}");
  let first = report(&text);
  assert!(!first.would_migrate, "the store is migrated: {text}");
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  assert_eq!(report(&text).counts, first.counts, "the dry run printed the real counts");
  source.drop_db().await;
  }
