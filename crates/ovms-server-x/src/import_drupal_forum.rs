// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `import-drupal-forum` (SPEC §26.11). One-shot import of a Drupal 7
//! forum into the CoreStore named by `--config`. Without `--live` the
//! server is stopped: the command opens the store directly and runs its
//! migrations, reads the Drupal database with `SELECT` only, and creates
//! what is missing. With `--live` (SPEC §26.14) the server runs: the
//! command refuses a forum it does not own, re-checks for foreign content
//! before every phase, and ends by asking the running server to reload.
//! Both follow the rules of `import-perl` (SPEC §18): a second run
//! imports nothing — every entity has a natural key (`legacy_tid`,
//! `legacy_nid`, `legacy_cid`), an existing row is kept and never
//! overwritten, and each row is written on its own, so an interrupted run
//! is finished by running it again. Run it after `import-perl`.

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

use base64::Engine;
use sqlx::mysql::
  {
  MySqlPool,
  MySqlRow,
  };
use sqlx::Row;

use ovms_discuss::files::
  {
  classify,
  storage_path,
  Kind,
  UploadLimits,
  };
use ovms_store::
  {
  CoreStore,
  DiscussStore,
  NewAttachment,
  NewCategory,
  NewPost,
  NewThread,
  PostKind,
  StoreError,
  ThreadKind,
  };

use crate::config::Config;
use crate::import_perl::
  {
  connect_source,
  parse_source_url,
  read_password_file,
  Stop,
  };

/// `ovms-server-x import-drupal-forum --config <server.toml>
/// --from mysql://user@host:port/db --password-file <file> --redirects <out>
/// [--files <dir>] [--dry-run] [--live [--pid-file <file>]]`.
#[derive(Debug, Clone)]
pub struct ImportArgs
  {
  pub config: PathBuf,
  pub from: String,
  pub password_file: PathBuf,
  pub redirects: PathBuf,
  /// The Drupal public files directory (SPEC §26.11 "Drupal files").
  /// `None` leaves every file reference as written.
  pub files: Option<PathBuf>,
  pub dry_run: bool,
  /// `--live`: the server is running (SPEC §26.14). Without it the command
  /// is for a stopped server and does not check.
  pub live: bool,
  /// `--pid-file` of `--live`: the file holds the server's process id. At
  /// the end the import sends `SIGHUP` to it. `None` prints the command.
  pub pid_file: Option<PathBuf>,
  /// Test hook for the mid-run foreign-content check of `--live` (SPEC §31
  /// L18). `None` in production.
  pub live_gate: Option<std::sync::Arc<LiveGate>>,
  }

/// Test hook: the import waits at each live phase until the test says go,
/// so the test can create foreign content between the checks. Production
/// never sets the gate; then the check only runs.
#[derive(Debug, Default)]
pub struct LiveGate
  {
  /// The phase about to run: 1 threads, 2 posts.
  pub phase: std::sync::atomic::AtomicUsize,
  go: tokio::sync::Notify,
  }

impl LiveGate
  {
  /// A gate nobody has signalled; the import waits at the first `wait`.
  pub fn new() -> Self
    {
    LiveGate
      {
      phase: std::sync::atomic::AtomicUsize::new(0),
      go: tokio::sync::Notify::new(),
      }
    }

  /// Release the phase the import is waiting at.
  pub fn go(&self)
    {
    self.go.notify_one();
    }

  /// Block until `go`, recording the phase the import waits at.
  async fn wait(&self, phase: usize)
    {
    self.phase.store(phase, std::sync::atomic::Ordering::SeqCst);
    self.go.notified().await;
    }
  }

/// A body still over this after its images are taken out is imported as it
/// is and reported `body_large` (SPEC §26.11).
const BODY_LARGE: usize = 1024 * 1024;

/// One progress line per this many source rows, the same cadence as
/// `import-perl`.
const PROGRESS_EVERY: u64 = 10_000;

/// The tables and columns the import needs. Every one is checked before the
/// first write; a missing one exits 1 (SPEC §18, inherited by §26.11).
const NEEDED: &[(&str, &[&str])] = &[
  ("taxonomy_vocabulary", &["vid", "machine_name"]),
  ("taxonomy_term_data", &["tid", "vid", "name", "description", "weight"]),
  ("taxonomy_term_hierarchy", &["tid", "parent"]),
  ("variable", &["name", "value"]),
  ("users", &["uid", "name", "mail"]),
  ("node", &["nid", "vid", "type", "title", "uid", "status", "created", "changed", "comment"]),
  ("forum_index", &["nid", "tid", "sticky"]),
  ("field_data_taxonomy_forums", &["entity_type", "bundle", "deleted", "entity_id", "revision_id", "delta", "taxonomy_forums_tid"]),
  ("field_data_body", &["entity_type", "bundle", "deleted", "entity_id", "revision_id", "delta", "body_value", "body_format"]),
  ("comment", &["cid", "pid", "nid", "uid", "created", "status", "name"]),
  ("field_data_comment_body", &["entity_type", "bundle", "deleted", "entity_id", "delta", "comment_body_value", "comment_body_format"]),
  ];

/// Parse the subcommand arguments. Anything wrong here is a usage error,
/// answered with exit 2 before any connection is opened.
pub fn parse_import_args(args: &[String]) -> Result<ImportArgs, String>
  {
  let mut config = None;
  let mut from = None;
  let mut password_file = None;
  let mut redirects = None;
  let mut files = None;
  let mut dry_run = false;
  let mut live = false;
  let mut pid_file = None;
  let mut index = 0;
  while index < args.len()
    {
    let arg = args[index].as_str();
    let (name, inline) = match arg.split_once('=')
      {
      Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
      _ => (arg, None),
      };
    let takes_value = matches!(name, "--config" | "--from" | "--password-file" | "--redirects" | "--files" | "--pid-file");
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
      "--redirects" => redirects = Some(PathBuf::from(value.expect("a value"))),
      "--files" => files = Some(PathBuf::from(value.expect("a value"))),
      "--dry-run" => dry_run = true,
      "--live" => live = true,
      "--pid-file" => pid_file = Some(PathBuf::from(value.expect("a value"))),
      _ => return Err(format!("unknown argument {arg}")),
      }
    index += 1;
    }
  let config = config.ok_or("--config is required")?;
  let from = from.ok_or("--from is required")?;
  let password_file = password_file.ok_or("--password-file is required")?;
  let redirects = redirects.ok_or("--redirects is required")?;
  // The source URL is fully checked here, so a bad one is exit 2 before
  // anything is opened (SPEC §18).
  parse_source_url(&from)?;
  // `--pid-file` belongs to the live import (SPEC §26.14).
  if pid_file.is_some() && !live
    {
    return Err("--pid-file is only used with --live".to_string());
    }
  Ok(ImportArgs
    {
    config,
    from,
    password_file,
    redirects,
    files,
    dry_run,
    live,
    pid_file,
    live_gate: None,
    })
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
      eprintln!("import-drupal-forum: {err}");
      2
      }
    Err(Stop::Fail(err)) =>
      {
      eprintln!("import-drupal-forum: {err}");
      1
      }
    }
  }

/// The whole import (SPEC §26.11): parse, connect, read everything, then
/// open the stores and write categories, threads and posts, and write the
/// redirect map. `--live` refuses foreign content up front, re-checks
/// between phases, and ends with the reload signal (SPEC §26.14).
async fn import_checked(args: &ImportArgs, out: &mut dyn Write) -> Result<(), Stop>
  {
  let source = parse_source_url(&args.from).map_err(Stop::Usage)?;
  let config = Config::load(&args.config).map_err(Stop::Fail)?;
  let password = read_password_file(&args.password_file)?;
  let pool = connect_source(&source, &password).await.map_err(|err| Stop::Fail(format!("drupal db: {err}")))?;
  // Checks run before the first write (SPEC §18): the schema first, then
  // every entity row is read, and only then is the store opened.
  check_schema(&pool).await?;
  let vocabulary = read_vocabulary(&pool).await?;
  let containers = read_containers(&pool).await?;
  let terms = read_terms(&pool, vocabulary).await?;
  let parents = read_parents(&pool).await?;
  let users = read_users(&pool).await?;
  let nodes = read_nodes(&pool).await?;
  let comments = read_comments(&pool).await?;
  let files = read_node_files(&pool).await?;
  let listed = read_listed(&pool).await?;
  pool.close().await;
  let (core, discuss, unmigrated) = open_stores(&config, args.dry_run).await?;
  // `--live` only runs against a forum this import owns (SPEC §26.14).
  if args.live && discuss.live_import_foreign().await.map_err(|err| Stop::Fail(format!("store: {err}")))?
    {
    return Err(Stop::Fail("refusing --live: the forum holds threads or categories this import did not create".to_string()));
    }
  let mut state = RunState
    {
    core,
    discuss,
    dry_run: args.dry_run,
    data_dir: PathBuf::from(&config.server.data_dir),
    unmigrated,
    live: args.live,
    live_gate: args.live_gate.clone(),
    categories: Counts::default(),
    threads: Counts::default(),
    posts: Counts::default(),
    attachments: Counts::default(),
    reports: Vec::new(),
    redirects: Vec::new(),
    redirect_path: args.redirects.clone(),
    files_dir: args.files.clone(),
    file_redirects: Vec::new(),
    placed: HashMap::new(),
    threads_of: HashMap::new(),
    posts_of: HashMap::new(),
    created_threads: HashSet::new(),
    };
  // SPEC §18: the report is printed on every exit, also on exit 1. A
  // failure before the store is opened has done nothing, so it has no
  // state to report and prints only the stderr line.
  let source = Source { terms, parents, containers, nodes, comments, users, files, listed };
  let result = state.import(&source).await;
  state.write_report(out);
  // SPEC §26.14: a live import ends by asking the running server to reload,
  // so the imported categories are served without a restart. A failure
  // before the import prints only the stderr line and does not signal. The
  // report is written before the signal is sent (SPEC §31 L14).
  if result.is_ok() && args.live && !args.dry_run
    {
    signal_reload(args.pid_file.as_deref(), out);
    }
  result
  }

/// Open the stores named by `--config`. A real run migrates. A dry run
/// writes nothing (SPEC §18): it opens the real store only when the file
/// already exists, so it never creates a database just to look at it. A
/// store that does not exist yet reads as empty and reports that the
/// migrations would run.
async fn open_stores(config: &Config, dry_run: bool) -> Result<(CoreStore, DiscussStore, bool), Stop>
  {
  let (engine, url, password_file) = crate::stores::core_target(config).map_err(Stop::Fail)?;
  if !dry_run
    {
    let core = crate::stores::open_core(config).await.map_err(Stop::Fail)?;
    let (discuss, _) = DiscussStore::connect(engine, &url, &password_file).await.map_err(|err| Stop::Fail(format!("discuss: {err}")))?;
    return Ok((core, discuss, false));
    }
  let exists = store_exists(engine, &url);
  if !exists
    {
    let (core, discuss) = scratch_stores().await?;
    return Ok((core, discuss, true));
    }
  let (core, _) = CoreStore::connect_unmigrated(engine, &url, &password_file, config.core_db.max_connections).await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  let pending = core.migrations_pending().await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  if pending
    {
    let (_, discuss) = scratch_stores().await?;
    return Ok((core, discuss, true));
    }
  let (discuss, _) = DiscussStore::connect(engine, &url, &password_file).await.map_err(|err| Stop::Fail(format!("discuss: {err}")))?;
  Ok((core, discuss, false))
  }

/// Whether the configured store already exists. A SQLite URL points at a
/// file; a MySQL database always "exists" as far as this check goes, since
/// connecting to it creates nothing.
fn store_exists(engine: ovms_store::Engine, url: &str) -> bool
  {
  match engine
    {
    ovms_store::Engine::Sqlite =>
      {
      let path = url.strip_prefix("sqlite:").unwrap_or(url);
      !path.is_empty() && Path::new(path).is_file()
      }
    ovms_store::Engine::Mysql => true,
    }
  }

/// A throwaway SQLite pair for a dry run that must not touch the real
/// store. The file is unlinked at once, so the pool holds the only copy.
async fn scratch_stores() -> Result<(CoreStore, DiscussStore), Stop>
  {
  let path = std::env::temp_dir().join(format!("ovms-forum-import-dry-{}-{}.db", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
  let url = format!("sqlite:{}", path.display());
  let (core, _) = CoreStore::connect(ovms_store::Engine::Sqlite, &url, "").await.map_err(|err| Stop::Fail(format!("core_db: {err}")))?;
  let (discuss, _) = DiscussStore::connect(ovms_store::Engine::Sqlite, &url, "").await.map_err(|err| Stop::Fail(format!("discuss: {err}")))?;
  let _ = std::fs::remove_file(&path);
  Ok((core, discuss))
  }

/// The column check of [`NEEDED`] against `information_schema`.
async fn check_schema(pool: &MySqlPool) -> Result<(), Stop>
  {
  let names = NEEDED.iter().map(|(table, _)| format!("'{table}'")).collect::<Vec<_>>().join(", ");
  let rows = sqlx::query(&format!("SELECT CAST(table_name AS CHAR), CAST(column_name AS CHAR) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name IN ({names})")).fetch_all(pool).await.map_err(read_error)?;
  let mut have = HashSet::new();
  for row in &rows
    {
    let table: String = row.try_get(0).map_err(read_error)?;
    let column: String = row.try_get(1).map_err(read_error)?;
    have.insert((table.to_ascii_lowercase(), column.to_ascii_lowercase()));
    }
  for (table, columns) in NEEDED
    {
    for column in *columns
      {
      if !have.contains(&(table.to_ascii_lowercase(), column.to_ascii_lowercase()))
        {
        return Err(Stop::Fail(format!("drupal db: missing {table}.{column}")));
        }
      }
    }
  Ok(())
  }

/// The `vid` of the `forums` vocabulary (SPEC §26.11).
async fn read_vocabulary(pool: &MySqlPool) -> Result<i64, Stop>
  {
  let row = sqlx::query("SELECT vid FROM taxonomy_vocabulary WHERE machine_name = 'forums'").fetch_optional(pool).await.map_err(read_error)?;
  match row
    {
    Some(row) => column_i64(&row, "vid"),
    None => Err(Stop::Fail("drupal db: no vocabulary with machine_name 'forums'".to_string())),
    }
  }

/// The container term ids, from the `forum_containers` variable: a
/// PHP-serialised array whose values are the tids (`a:3:{i:4;s:2:"25";…}`).
/// A missing variable means there are no containers.
async fn read_containers(pool: &MySqlPool) -> Result<HashSet<i64>, Stop>
  {
  let row = sqlx::query("SELECT value FROM variable WHERE name = 'forum_containers'").fetch_optional(pool).await.map_err(read_error)?;
  let Some(row) = row
  else
    {
    return Ok(HashSet::new());
    };
  Ok(php_string_values(&column_bytes(&row, "value")?).into_iter().filter_map(|text| text.parse::<i64>().ok()).collect())
  }

struct Term
  {
  tid: i64,
  name: String,
  description: String,
  weight: i64,
  }

/// The `forums` vocabulary's terms, in Drupal weight order — the category
/// order the import keeps.
async fn read_terms(pool: &MySqlPool, vocabulary: i64) -> Result<Vec<Term>, Stop>
  {
  let rows = sqlx::query("SELECT tid, name, description, weight FROM taxonomy_term_data WHERE vid = ? ORDER BY weight, tid").bind(vocabulary).fetch_all(pool).await.map_err(read_error)?;
  progress("categories", rows.len() as u64);
  let mut terms = Vec::with_capacity(rows.len());
  for row in &rows
    {
    terms.push(Term
      {
      tid: column_i64(row, "tid")?,
      name: column_string(row, "name")?,
      description: column_string(row, "description")?,
      weight: column_i64(row, "weight")?,
      });
    }
  Ok(terms)
  }

/// `tid` to its parent tids. Parent `0` is the top.
async fn read_parents(pool: &MySqlPool) -> Result<HashMap<i64, Vec<i64>>, Stop>
  {
  let rows = sqlx::query("SELECT tid, parent FROM taxonomy_term_hierarchy").fetch_all(pool).await.map_err(read_error)?;
  let mut parents: HashMap<i64, Vec<i64>> = HashMap::new();
  for row in &rows
    {
    parents.entry(column_i64(row, "tid")?).or_default().push(column_i64(row, "parent")?);
    }
  Ok(parents)
  }

/// The Drupal users: `uid` to `(name, mail)`. The mail is what the author
/// rule of SPEC §26.11 "Authors" (§31 N3) links on.
async fn read_users(pool: &MySqlPool) -> Result<HashMap<i64, (String, String)>, Stop>
  {
  let rows = sqlx::query("SELECT uid, name, mail FROM users").fetch_all(pool).await.map_err(read_error)?;
  let mut users = HashMap::with_capacity(rows.len());
  for row in &rows
    {
    users.insert(column_i64(row, "uid")?, (column_string(row, "name")?, column_string(row, "mail")?));
    }
  Ok(users)
  }

struct Node
  {
  nid: i64,
  title: String,
  uid: i64,
  /// `1` published.
  status: i64,
  created: i64,
  /// `1` closed (read only), `2` open.
  comment: i64,
  /// The category: the node's current forum (`forum` table at the node's
  /// current `vid`).
  tid: Option<i64>,
  sticky: bool,
  /// `node.changed`, what Drupal shows as "Last post" for a topic with no
  /// imported comment (SPEC §26.11 "Last activity").
  changed: i64,
  body: String,
  format: String,
  /// The `uid` of the node's current revision, when `node_revision` has it.
  revision_uid: Option<i64>,
  }

/// Every `forum` node: its body, current forum term, sticky and closed
/// flags, and the editor of its current revision (SPEC §26.11).
async fn read_nodes(pool: &MySqlPool) -> Result<Vec<Node>, Stop>
  {
  let rows = sqlx::query("SELECT nid, vid, title, uid, status, created, changed, comment FROM node WHERE type = 'forum' ORDER BY nid").fetch_all(pool).await.map_err(read_error)?;
  progress("threads", rows.len() as u64);
  // The current forum is the `forum` row of the node's current revision.
  // `forum_index` holds the sticky flag, and it also covers a node whose
  // `forum` row is missing.
  let current = read_pairs(pool, "SELECT f.nid, f.tid FROM forum f JOIN node n ON n.nid = f.nid AND n.vid = f.vid").await?;
  let index = read_map(pool, "SELECT nid, tid, sticky FROM forum_index").await?;
  let field_tid = read_pairs(pool, "SELECT f.entity_id, f.taxonomy_forums_tid FROM field_data_taxonomy_forums f JOIN node n ON n.nid = f.entity_id AND n.vid = f.revision_id WHERE f.entity_type = 'node' AND f.bundle = 'forum' AND f.deleted = 0 AND f.delta = 0").await?;
  let bodies = read_bodies(pool).await?;
  // The editor of a node's current revision (SPEC §26.11 "Edits").
  let revision_uid = read_pairs(pool, "SELECT vid, uid FROM node_revision").await?;
  let mut nodes = Vec::with_capacity(rows.len());
  for row in &rows
    {
    let nid = column_i64(row, "nid")?;
    let tid = current.get(&nid).copied().or_else(|| index.get(&nid).map(|found| found.0)).or_else(|| field_tid.get(&nid).copied());
    let sticky = index.get(&nid).is_some_and(|found| found.1 != 0);
    let (body, format) = bodies.get(&nid).cloned().unwrap_or_default();
    nodes.push(Node
      {
      nid,
      title: column_string(row, "title")?,
      uid: column_i64(row, "uid")?,
      status: column_i64(row, "status")?,
      created: column_i64(row, "created")?,
      comment: column_i64(row, "comment")?,
      tid,
      sticky,
      changed: column_i64(row, "changed")?,
      body,
      format,
      revision_uid: revision_uid.get(&column_i64(row, "vid")?).copied(),
      });
    }
  Ok(nodes)
  }

/// The nodes Drupal lists: a node with at least one `taxonomy_index` row
/// (SPEC §26.11 "Threads"). A row for a forum other than the node's current
/// one is a "moved" shadow and does not make another thread, so only the
/// presence of a row matters.
async fn read_listed(pool: &MySqlPool) -> Result<HashSet<i64>, Stop>
  {
  let rows = sqlx::query("SELECT DISTINCT nid FROM taxonomy_index").fetch_all(pool).await.map_err(read_error)?;
  let mut listed = HashSet::with_capacity(rows.len());
  for row in &rows
    {
    listed.insert(column_at(row, 0)?);
    }
  Ok(listed)
  }

/// A three-integer-column query as `first -> (second, third)`.
async fn read_map(pool: &MySqlPool, sql: &str) -> Result<HashMap<i64, (i64, i64)>, Stop>
  {
  let rows = sqlx::query(sql).fetch_all(pool).await.map_err(read_error)?;
  let mut map = HashMap::with_capacity(rows.len());
  for row in &rows
    {
    map.insert(column_at(row, 0)?, (column_at(row, 1)?, column_at(row, 2)?));
    }
  Ok(map)
  }

/// A two-integer-column query as `first -> second`.
async fn read_pairs(pool: &MySqlPool, sql: &str) -> Result<HashMap<i64, i64>, Stop>
  {
  let rows = sqlx::query(sql).fetch_all(pool).await.map_err(read_error)?;
  let mut pairs = HashMap::with_capacity(rows.len());
  for row in &rows
    {
    pairs.insert(column_at(row, 0)?, column_at(row, 1)?);
    }
  Ok(pairs)
  }

/// The current revision's `(body_value, body_format)` per forum node.
async fn read_bodies(pool: &MySqlPool) -> Result<HashMap<i64, (String, String)>, Stop>
  {
  let rows = sqlx::query("SELECT b.entity_id, b.body_value, b.body_format FROM field_data_body b JOIN node n ON n.nid = b.entity_id AND n.vid = b.revision_id WHERE b.entity_type = 'node' AND b.bundle = 'forum' AND b.deleted = 0 AND b.delta = 0").fetch_all(pool).await.map_err(read_error)?;
  let mut bodies = HashMap::with_capacity(rows.len());
  for row in &rows
    {
    bodies.insert(column_at(row, 0)?, (column_string(row, "body_value")?, column_string(row, "body_format")?));
    }
  Ok(bodies)
  }

struct Comment
  {
  cid: i64,
  /// The comment this one replies to; `0` replies to the node.
  pid: i64,
  nid: i64,
  uid: i64,
  created: i64,
  /// `comment.changed` (SPEC §26.11 "Edits").
  changed: i64,
  /// `1` published.
  status: i64,
  /// The name typed on an anonymous comment.
  name: String,
  body: String,
  format: String,
  }

/// Every comment on a forum node, in (node, created) order, with its body
/// and format.
async fn read_comments(pool: &MySqlPool) -> Result<Vec<Comment>, Stop>
  {
  let rows = sqlx::query("SELECT c.cid, c.pid, c.nid, c.uid, c.created, c.changed, c.status, c.name, b.comment_body_value AS body, b.comment_body_format AS format FROM comment c JOIN node n ON n.nid = c.nid AND n.type = 'forum' LEFT JOIN field_data_comment_body b ON b.entity_type = 'comment' AND b.bundle = 'comment_node_forum' AND b.deleted = 0 AND b.delta = 0 AND b.entity_id = c.cid ORDER BY c.nid, c.created, c.cid").fetch_all(pool).await.map_err(read_error)?;
  progress("posts", rows.len() as u64);
  let mut comments = Vec::with_capacity(rows.len());
  for row in &rows
    {
    comments.push(Comment
      {
      cid: column_i64(row, "cid")?,
      pid: column_i64(row, "pid")?,
      nid: column_i64(row, "nid")?,
      uid: column_i64(row, "uid")?,
      created: column_i64(row, "created")?,
      changed: column_i64(row, "changed")?,
      status: column_i64(row, "status")?,
      name: column_string(row, "name")?,
      body: column_string(row, "body")?,
      format: column_string(row, "format")?,
      });
    }
  Ok(comments)
  }

/// Files attached to forum nodes, as Markdown links to the public path
/// (SPEC §26.11: the cutover copies the files, the links stay). A field is
/// a file field when its data table has a `<field>_fid` column.
async fn read_node_files(pool: &MySqlPool) -> Result<HashMap<i64, Vec<String>>, Stop>
  {
  let fields = sqlx::query("SELECT field_name FROM field_config_instance WHERE entity_type = 'node' AND bundle = 'forum' AND field_name LIKE 'field\\_%'").fetch_all(pool).await.map_err(read_error)?;
  let mut files: HashMap<i64, Vec<String>> = HashMap::new();
  for field in &fields
    {
    let name = column_string(field, "field_name")?;
    if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
      {
      continue;
      }
    let fid = format!("{name}_fid");
    let column: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = ? AND column_name = ?").bind(format!("field_data_{name}")).bind(&fid).fetch_one(pool).await.map_err(read_error)?;
    if column == 0
      {
      continue;
      }
    let rows = sqlx::query(&format!("SELECT d.entity_id AS nid, f.uri, f.filename FROM field_data_{name} d JOIN file_managed f ON f.fid = d.{fid} JOIN node n ON n.nid = d.entity_id AND n.vid = d.revision_id WHERE d.entity_type = 'node' AND d.bundle = 'forum' AND d.deleted = 0 ORDER BY d.delta")).fetch_all(pool).await.map_err(read_error)?;
    for row in &rows
      {
      let path = public_path(&column_string(row, "uri")?);
      let filename = column_string(row, "filename")?;
      // SPEC §31 L19: both go into a Markdown link, so the name is
      // escaped and the path percent-encoded; neither can close the link
      // or add Markdown of its own.
      files.entry(column_i64(row, "nid")?).or_default().push(format!("[{}]({})", escape_link_text(&filename), encode_link_url(&path)));
      }
    }
  Ok(files)
  }

/// `public://dir/file.png` is served at `/sites/default/files/dir/file.png`.
fn public_path(uri: &str) -> String
  {
  format!("/sites/default/files/{}", uri.strip_prefix("public://").unwrap_or(uri))
  }

/// The link text of a Markdown link (SPEC §31 L19): the characters
/// Markdown reads as markup in and around a link are escaped, so a Drupal
/// file name cannot close the link or start another one.
fn escape_link_text(text: &str) -> String
  {
  let mut out = String::with_capacity(text.len());
  for ch in text.chars()
    {
    if matches!(ch, '[' | ']' | '(' | ')' | '\\' | '*' | '_' | '`')
      {
      out.push('\\');
      }
    out.push(ch);
    }
  out
  }

/// The URL of a Markdown link (SPEC §31 L19): a space, a parenthesis, a
/// `%` or a control character is percent-encoded, so the URL stays one URL
/// and the link stays closed. Everything else passes as it is, so an
/// already-encoded path keeps its shape.
fn encode_link_url(url: &str) -> String
  {
  let mut out = String::with_capacity(url.len());
  for ch in url.chars()
    {
    let code = ch as u32;
    if code < 0x80 && (code <= 0x20 || code == 0x7f || matches!(code, 0x25 | 0x28 | 0x29))
      {
      out.push_str(&format!("%{code:02X}"));
      }
      else
      {
      out.push(ch);
      }
    }
  out
  }

/// One path of the Apache `txt:` redirect map (SPEC §31 L19). The map has
/// no quoting (`docs/deploy/apache.md`): a line is `key value`, split on
/// whitespace. A path is therefore written the way the browser's URI
/// carries it — a space, a control or a non-ASCII byte percent-encoded —
/// so every line stays exactly two fields.
fn encode_map_path(path: &str) -> String
  {
  let mut out = String::with_capacity(path.len());
  for ch in path.chars()
    {
    let code = ch as u32;
    if code > 0x7e
      {
      let mut buffer = [0u8; 4];
      for byte in ch.encode_utf8(&mut buffer).as_bytes()
        {
        out.push_str(&format!("%{byte:02X}"));
        }
      }
      else if code <= 0x20 || code == 0x7f
      {
      out.push_str(&format!("%{code:02X}"));
      }
      else
      {
      out.push(ch);
      }
    }
  out
  }

/// One STDERR progress line once a table's row count is known.
fn progress(what: &str, read: u64)
  {
  if read >= PROGRESS_EVERY
    {
    eprintln!("import-drupal-forum: {what}: {read} rows read");
    }
  }

#[derive(Default)]
struct Counts
  {
  created: u64,
  kept: u64,
  skipped: u64,
  }

struct ReportLine
  {
  entity: &'static str,
  name: String,
  reason: &'static str,
  }

/// One imported category: its new id and slug.
struct Placed
  {
  id: i64,
  slug: String,
  }

/// One imported thread: its new id, slug and first post.
struct PlacedThread
  {
  id: i64,
  slug: String,
  /// The node body's new post id. Read only by the redirect writer.
  #[allow(dead_code)]
  first_post: i64,
  }

/// One imported post: its new id and the author name the quote line uses.
struct PlacedPost
  {
  id: i64,
  author: String,
  }

/// Everything read from Drupal before the first write.
struct Source
  {
  terms: Vec<Term>,
  parents: HashMap<i64, Vec<i64>>,
  containers: HashSet<i64>,
  nodes: Vec<Node>,
  comments: Vec<Comment>,
  users: HashMap<i64, (String, String)>,
  files: HashMap<i64, Vec<String>>,
  /// The nodes with at least one `taxonomy_index` row (SPEC §26.11).
  listed: HashSet<i64>,
  }

struct RunState
  {
  core: CoreStore,
  discuss: DiscussStore,
  dry_run: bool,
  data_dir: PathBuf,
  /// The store has no tables yet, so every lookup reads as empty.
  unmigrated: bool,
  /// `--live`: the server runs, so the import re-checks for foreign
  /// content before every phase (SPEC §31 L18).
  live: bool,
  /// Test hook for the mid-run foreign check. `None` in production.
  live_gate: Option<std::sync::Arc<LiveGate>>,
  categories: Counts,
  threads: Counts,
  posts: Counts,
  attachments: Counts,
  reports: Vec<ReportLine>,
  /// The `RewriteMap` lines, source path then target path.
  redirects: Vec<(String, String)>,
  redirect_path: PathBuf,
  /// The Drupal public files directory (SPEC §26.11 "Drupal files").
  files_dir: Option<PathBuf>,
  /// `/sites/default/files/<path>` to the `files.get` URL, one per distinct
  /// imported path, for the `--redirects` map.
  file_redirects: Vec<(String, String)>,
  placed: HashMap<i64, Placed>,
  threads_of: HashMap<i64, PlacedThread>,
  posts_of: HashMap<i64, PlacedPost>,
  /// The nodes whose thread this run created. A kept thread is not in it,
  /// so a second run never rewrites `last_post_at`.
  created_threads: HashSet<i64>,
  }

impl RunState
  {
  /// The phases in order: existing rows loaded, categories, threads,
  /// posts, then the redirect map (SPEC §26.11). `--live` re-checks for
  /// foreign content before each phase (SPEC §31 L18).
  async fn import(&mut self, source: &Source) -> Result<(), Stop>
    {
    self.load_existing().await?;
    self.check_live(0).await?;
    self.import_categories(&source.terms, &source.parents, &source.containers).await?;
    self.check_live(1).await?;
    self.import_threads(&source.nodes, &source.users, &source.files, &source.listed).await?;
    self.check_live(2).await?;
    self.import_comments(&source.comments, &source.users, &source.nodes).await?;
    let path = self.redirect_path.clone();
    self.write_redirects(&path)
    }

  /// SPEC §31 L18: a `--live` import re-checks for foreign content before
  /// every phase (the start check ran before the store was opened) and
  /// stops with a clear error when a thread or a category this import did
  /// not create appeared meanwhile. The forum stays writable during the
  /// run, so a user thread made mid-run would otherwise be silently
  /// followed by a run that can no longer be resumed. `phase` is the test
  /// gate's phase number, `0` for the first check.
  async fn check_live(&mut self, phase: usize) -> Result<(), Stop>
    {
    if !self.live
      {
      return Ok(());
      }
    if let Some(gate) = &self.live_gate
      && phase > 0
      {
      gate.wait(phase).await;
      }
    if self.discuss.live_import_foreign().await.map_err(|err| Stop::Fail(format!("store: {err}")))?
      {
      return Err(Stop::Fail("stopping --live: the forum holds threads or categories this import did not create; nothing of the phase was written".to_string()));
      }
    Ok(())
    }

  /// The rows earlier runs wrote, by their legacy keys (`legacy_tid`,
  /// `legacy_nid`, `legacy_cid`), so a second run keeps everything (SPEC
  /// §18). An unmigrated dry-run store has none.
  async fn load_existing(&mut self) -> Result<(), Stop>
    {
    if self.unmigrated
      {
      return Ok(());
      }
    let categories = self.discuss.legacy_categories().await.map_err(|err| Stop::Fail(format!("categories: {err}")))?;
    for (tid, id, slug) in categories
      {
      self.placed.insert(tid, Placed { id, slug });
      }
    // The Forums group has no `legacy_tid` (SPEC §26.11 "Top-level forums"),
    // so a second run finds it by slug.
    let group = self.discuss.category_by_slug("forums").await.map_err(|err| Stop::Fail(format!("categories: {err}")))?;
    if let Some(group) = group
      && group.legacy_tid.is_none()
      {
      self.placed.insert(0, Placed { id: group.id, slug: group.slug });
      }
    let threads = self.discuss.legacy_threads().await.map_err(|err| Stop::Fail(format!("threads: {err}")))?;
    for (nid, id, slug, first_post) in threads
      {
      self.threads_of.insert(nid, PlacedThread { id, slug, first_post });
      }
    let posts = self.discuss.legacy_posts().await.map_err(|err| Stop::Fail(format!("posts: {err}")))?;
    for (cid, id) in posts
      {
      self.posts_of.insert(cid, PlacedPost { id, author: String::new() });
      }
    Ok(())
    }

  /// The taxonomy terms as categories (SPEC §26.11). Parents are placed
  /// before children: a term whose parent is not yet placed waits for a
  /// later pass, and the loop ends when a whole pass placed nothing.
  async fn import_categories(&mut self, terms: &[Term], parents: &HashMap<i64, Vec<i64>>, containers: &HashSet<i64>) -> Result<(), Stop>
    {
    let known: HashSet<i64> = terms.iter().map(|term| term.tid).collect();
    let mut slugs: HashSet<String> = self.placed.values().map(|placed| placed.slug.clone()).collect();
    // Drupal shows the forums that sit at the top level outside any
    // container in a group headed "Forums" (SPEC §26.11 "Top-level forums").
    // The group is a category with no Drupal term, so it is keyed by slug.
    let group = self.forums_group(terms, parents, containers, &mut slugs).await?;
    // Parents before children. A term whose parent is not yet placed waits.
    let mut pending: Vec<&Term> = terms.iter().collect();
    let mut guard = pending.len() + 1;
    while !pending.is_empty()
      {
      guard -= 1;
      let mut later = Vec::new();
      for term in &pending
        {
        let parent_tid = match parents.get(&term.tid).and_then(|list| list.iter().copied().find(|parent| *parent != 0))
          {
          Some(parent) => Some(parent),
          // A top-level forum that is not a container sits under the Forums
          // group. A container, and everything under one, is unchanged.
          None if group.is_some() && !containers.contains(&term.tid) => Some(0),
          None => None,
          };
        let waiting = parent_tid.is_some_and(|parent| known.contains(&parent) && !self.placed.contains_key(&parent));
        if waiting && guard > 0
          {
          later.push(*term);
          continue;
          }
        self.import_category(term, parent_tid.filter(|parent| self.placed.contains_key(parent)), &mut slugs, containers).await?;
        }
      if later.len() == pending.len()
        {
        for term in later
          {
          self.import_category(term, None, &mut slugs, containers).await?;
          }
        break;
        }
      pending = later;
      }
    Ok(())
    }

  /// The `Forums` group, when the vocabulary has containers and at least one
  /// top-level term is not a container (SPEC §26.11 "Top-level forums").
  /// `Some(id)` when the group exists; `None` when there is nothing to group.
  /// A second run finds the group by slug and creates nothing.
  async fn forums_group(&mut self, terms: &[Term], parents: &HashMap<i64, Vec<i64>>, containers: &HashSet<i64>, slugs: &mut HashSet<String>) -> Result<Option<i64>, Stop>
    {
    if containers.is_empty()
      {
      return Ok(None);
      }
    let top_level: Vec<&Term> = terms.iter().filter(|term|
      {
      let parent = parents.get(&term.tid).and_then(|list| list.iter().copied().find(|parent| *parent != 0));
      parent.is_none() && !containers.contains(&term.tid)
      }).collect();
    if top_level.is_empty()
      {
      return Ok(None);
      }
    if let Some(placed) = self.placed.get(&0)
      {
      self.categories.kept += 1;
      return Ok(Some(placed.id));
      }
    let position = top_level.iter().map(|term| term.weight).min().unwrap_or(0) - 1;
    let slug = unique_slug("forums", slugs);
    slugs.insert(slug.clone());
    if self.dry_run
      {
      self.placed.insert(0, Placed { id: 0, slug });
      self.categories.created += 1;
      return Ok(Some(0));
      }
    match self.discuss.add_category(&NewCategory
      {
      parent_id: None,
      slug: slug.clone(),
      title: "Forums".to_string(),
      description: String::new(),
      position,
      read_only: false,
      legacy_tid: None,
      }).await
      {
      Ok(category) =>
        {
        self.placed.insert(0, Placed { id: category.id, slug });
        self.categories.created += 1;
        Ok(Some(category.id))
        }
      // SPEC §31 L18: a conflict is an error, not `kept`; a second run
      // finds the group by slug before this write.
      Err(err) => Err(Stop::Fail(format!("category forums: {err}"))),
      }
    }

  /// One term as a category under its parent, with its redirect line. A
  /// placed term is kept and only its redirect re-emitted (SPEC §18).
  async fn import_category(&mut self, term: &Term, parent_tid: Option<i64>, slugs: &mut HashSet<String>, containers: &HashSet<i64>) -> Result<(), Stop>
    {
    let _ = containers;
    if let Some(placed) = self.placed.get(&term.tid)
      {
      // An existing row is kept and never overwritten (SPEC §18).
      self.redirects.push((format!("/forum/{}", term.tid), format!("/forum/c/{}", placed.slug)));
      self.categories.kept += 1;
      return Ok(());
      }
    let parent_id = parent_tid.and_then(|tid| self.placed.get(&tid).map(|parent| parent.id));
    let slug = unique_slug(&slug_of(&term.name, &format!("term-{}", term.tid)), slugs);
    slugs.insert(slug.clone());
    self.redirects.push((format!("/forum/{}", term.tid), format!("/forum/c/{slug}")));
    if self.dry_run
      {
      self.placed.insert(term.tid, Placed { id: 0, slug });
      self.categories.created += 1;
      return Ok(());
      }
    match self.discuss.add_category(&NewCategory
      {
      parent_id,
      slug: slug.clone(),
      title: fit(&term.name, 150, &format!("term {}", term.tid)),
      description: strip_controls(&html_to_markdown(&term.description)),
      position: term.weight,
      // A container is a category too (SPEC §26.11): it keeps its place in
      // the tree and may hold threads, which the store allows.
      read_only: false,
      legacy_tid: Some(term.tid),
      }).await
      {
      Ok(category) =>
        {
        self.placed.insert(term.tid, Placed { id: category.id, slug });
        self.categories.created += 1;
        }
      // SPEC §31 L18: a conflict is an error, not `kept`; a second run
      // keeps a category through its `legacy_tid` before this write.
      Err(err) => return Err(Stop::Fail(format!("category {}: {err}", term.tid))),
      }
    Ok(())
    }

  /// The listed forum nodes as threads (SPEC §26.11 "Threads"): the body as
  /// the first post, its images and Drupal files as attachments, edits
  /// carried, and a redirect line per node. An unpublished or unlisted
  /// node is skipped, its would-be post with it.
  async fn import_threads(&mut self, nodes: &[Node], users: &HashMap<i64, (String, String)>, files: &HashMap<i64, Vec<String>>, listed: &HashSet<i64>) -> Result<(), Stop>
    {
    for node in nodes
      {
      let label = format!("node {}", node.nid);
      if node.status == 0
        {
        self.note("threads", &label, "unpublished");
        self.threads.skipped += 1;
        self.posts.skipped += 1;
        continue;
        }
      // Drupal lists a node only when it has a `taxonomy_index` row. A
      // published forum node without one is a half-saved submission and is
      // skipped (SPEC §26.11 "Threads").
      if !listed.contains(&node.nid)
        {
        self.note("threads", &label, "not_listed");
        self.threads.skipped += 1;
        self.posts.skipped += 1;
        continue;
        }
      if let Some(thread) = self.threads_of.get(&node.nid)
        {
        self.redirects.push((format!("/node/{}", node.nid), format!("/forum/t/{}/{}", thread.id, thread.slug)));
        self.threads.kept += 1;
        self.posts.kept += 1;
        continue;
        }
      let Some(tid) = node.tid
      else
        {
        self.note("threads", &label, "unpublished");
        self.threads.skipped += 1;
        self.posts.skipped += 1;
        continue;
        };
      let Some(category) = self.placed.get(&tid).map(|placed| placed.id)
      else
        {
        // Its category was not imported, so the thread is not either.
        self.note("threads", &label, "unpublished");
        self.threads.skipped += 1;
        self.posts.skipped += 1;
        continue;
        };
      let (author_id, author_name, unmapped) = self.author(node.uid, "", users).await?;
      if unmapped
        {
        self.note("threads", &label, "author_unmapped");
        }
      let (mut body, images, dropped, large) = self.body_of(&node.body, &node.format, author_id, node.created * 1000);
      self.note_body("threads", &label, &node.body, dropped, large);
      if body.trim().is_empty()
        {
        // A post needs a body (SPEC §26.2). The empty source is reported
        // above; the placeholder keeps the thread importable.
        body = "(empty)".to_string();
        }
      if let Some(links) = files.get(&node.nid)
        {
        for link in links
          {
          body.push_str("\n\n");
          body.push_str(link);
          }
        }
      let slug = slug_of(&node.title, &format!("node-{}", node.nid));
      if self.dry_run
        {
        self.redirects.push((format!("/node/{}", node.nid), format!("/forum/t/0/{slug}")));
        self.threads_of.insert(node.nid, PlacedThread { id: 0, slug, first_post: 0 });
        self.threads.created += 1;
        self.posts.created += 1;
        self.attachments.created += images.len() as u64;
        self.count_files(&body, &format!("threads {label}"));
        continue;
        }
      let thread = match self.discuss.create_thread(&NewThread
        {
        kind: ThreadKind::Forum,
        category_id: Some(category),
        title: fit(&node.title, 150, &format!("node {}", node.nid)),
        slug: slug.clone(),
        author_id,
        author_name,
        created_at: node.created * 1000,
        pinned: node.sticky,
        // Drupal `comment` 1 is closed (read only): the thread is locked.
        locked: node.comment == 1,
        hidden: false,
        status: None,
        vehicle_key: None,
        support_access: None,
        body: body.clone(),
        // Imported posts are created reviewed (SPEC §26.7, §26.11). There
        // is no reviewer: the import reviewed them.
        reviewed: Some(0),
        legacy_nid: Some(node.nid),
        }).await
        {
        Ok(thread) => thread,
        // SPEC §31 L18: a conflict is an error, not `kept`. A second run
        // keeps a row through its `legacy_nid`, found before this write,
        // so a conflict here is a collision the operator must see.
        Err(err) => return Err(Stop::Fail(format!("thread {}: {err}", node.nid))),
        };
      let first_post = self.discuss.first_post(thread.id).await.map_err(|err| Stop::Fail(format!("thread {}: {err}", node.nid)))?;
      let body = self.attach_images(thread.id, first_post, &body, images).await?;
      let (body, files_changed) = self.attach_files(thread.id, first_post, &body, author_id, node.created * 1000, &format!("threads {label}")).await?;
      if body_changed(&body) || files_changed
        {
        self.discuss.set_post_body(first_post, &body).await.map_err(|err| Stop::Fail(format!("thread {}: {err}", node.nid)))?;
        }
      // SPEC §26.11 "Edits": a node edited more than 60 seconds after it was
      // created carries the edit. The editor is the current revision's uid.
      if node.changed > node.created + 60
        {
        let editor = match node.revision_uid
          {
          Some(uid) => self.author(uid, "", users).await?.0,
          None => None,
          };
        self.discuss.set_post_edit(first_post, node.changed * 1000, editor).await.map_err(|err| Stop::Fail(format!("thread {}: {err}", node.nid)))?;
        }
      self.redirects.push((format!("/node/{}", node.nid), format!("/forum/t/{}/{slug}", thread.id)));
      self.threads_of.insert(node.nid, PlacedThread { id: thread.id, slug, first_post });
      self.created_threads.insert(node.nid);
      self.threads.created += 1;
      self.posts.created += 1;
      }
    Ok(())
    }

  /// The comments of the imported nodes as posts (SPEC §26.11), in created
  /// order per thread: a reply to a comment other than the one just before
  /// it opens with a quote line, and "Last activity" is set at the end.
  async fn import_comments(&mut self, comments: &[Comment], users: &HashMap<i64, (String, String)>, nodes: &[Node]) -> Result<(), Stop>
    {
    let mut previous: HashMap<i64, i64> = HashMap::new();
    // The `created` of each thread's last imported comment (SPEC §26.11
    // "Last activity").
    let mut last_comment: HashMap<i64, i64> = HashMap::new();
    for comment in comments
      {
      let label = format!("comment {}", comment.cid);
      if comment.status == 0
        {
        self.note("posts", &label, "unpublished");
        self.posts.skipped += 1;
        continue;
        }
      let Some(thread) = self.threads_of.get(&comment.nid).map(|thread| (thread.id, thread.slug.clone()))
      else
        {
        // Its node was not imported, so the comment goes with it.
        self.posts.skipped += 1;
        continue;
        };
      if let Some(post) = self.posts_of.get(&comment.cid)
        {
        self.redirects.push((format!("/comment/{}", comment.cid), format!("/forum/p/{}", post.id)));
        previous.insert(comment.nid, comment.cid);
        last_comment.insert(comment.nid, comment.created);
        self.posts.kept += 1;
        continue;
        }
      let (author_id, author_name, unmapped) = self.author(comment.uid, &comment.name, users).await?;
      if unmapped
        {
        self.note("posts", &label, "author_unmapped");
        }
      let (mut body, images, dropped, large) = self.body_of(&comment.body, &comment.format, author_id, comment.created * 1000);
      self.note_body("posts", &label, &comment.body, dropped, large);
      if body.trim().is_empty()
        {
        body = "(empty)".to_string();
        }
      // A reply to a comment that is not the one just before it opens with
      // a one-line quote of that comment's author and a link to its
      // permalink (SPEC §26.11). The forum is flat, so nothing is nested.
      let replies_to = comment.pid;
      let preceded_by = previous.get(&comment.nid).copied();
      if replies_to != 0 && preceded_by != Some(replies_to)
        && let Some(quoted) = self.posts_of.get(&replies_to)
        {
        body = format!("> In reply to [{}](/forum/p/{}):\n\n{body}", quoted.author, quoted.id);
        }
      if self.dry_run
        {
        self.redirects.push((format!("/comment/{}", comment.cid), format!("/forum/t/{}/{}?post=0", thread.0, thread.1)));
        self.posts_of.insert(comment.cid, PlacedPost { id: 0, author: author_name });
        previous.insert(comment.nid, comment.cid);
        last_comment.insert(comment.nid, comment.created);
        self.posts.created += 1;
        self.attachments.created += images.len() as u64;
        self.count_files(&body, &format!("posts {label}"));
        continue;
        }
      let post = match self.discuss.add_post(&NewPost
        {
        thread_id: thread.0,
        kind: PostKind::Post,
        author_id,
        author_name: author_name.clone(),
        body: body.clone(),
        event: None,
        created_at: comment.created * 1000,
        reviewed: Some(0),
        legacy_cid: Some(comment.cid),
        }).await
        {
        Ok(post) => post,
        // SPEC §31 L18: a conflict is an error, not `kept`; a second run
        // keeps a comment through its `legacy_cid` before this write.
        Err(err) => return Err(Stop::Fail(format!("post {}: {err}", comment.cid))),
        };
      let body = self.attach_images(thread.0, post.id, &body, images).await?;
      let (body, files_changed) = self.attach_files(thread.0, post.id, &body, author_id, comment.created * 1000, &format!("posts {label}")).await?;
      if body_changed(&body) || files_changed
        {
        self.discuss.set_post_body(post.id, &body).await.map_err(|err| Stop::Fail(format!("post {}: {err}", comment.cid)))?;
        }
      // SPEC §26.11 "Edits": a comment edited more than 60 seconds after it
      // was created carries the edit. The editor is the comment's author.
      if comment.changed > comment.created + 60
        {
        self.discuss.set_post_edit(post.id, comment.changed * 1000, author_id).await.map_err(|err| Stop::Fail(format!("post {}: {err}", comment.cid)))?;
        }
      self.redirects.push((format!("/comment/{}", comment.cid), format!("/forum/p/{}", post.id)));
      self.posts_of.insert(comment.cid, PlacedPost { id: post.id, author: author_name });
      previous.insert(comment.nid, comment.cid);
      last_comment.insert(comment.nid, comment.created);
      self.posts.created += 1;
      }
    self.set_last_activity(nodes, &last_comment).await
    }

  /// What Drupal shows as "Last post" (SPEC §26.11 "Last activity"): the
  /// `created` of the thread's last imported comment, or, when no comment
  /// was imported, the node's `changed`. Only a thread this run created is
  /// set, so a second run changes nothing.
  async fn set_last_activity(&mut self, nodes: &[Node], last_comment: &HashMap<i64, i64>) -> Result<(), Stop>
    {
    if self.dry_run
      {
      return Ok(());
      }
    for node in nodes
      {
      if !self.created_threads.contains(&node.nid)
        {
        continue;
        }
      let Some(thread_id) = self.threads_of.get(&node.nid).map(|thread| thread.id)
      else
        {
        continue;
        };
      let at = last_comment.get(&node.nid).copied().unwrap_or(node.changed) * 1000;
      self.discuss.set_thread_last_post_at(thread_id, at).await.map_err(|err| Stop::Fail(format!("thread {}: {err}", node.nid)))?;
      }
    Ok(())
    }

  /// The account behind a Drupal `uid` (SPEC §26.11 "Authors", §31 N3):
  /// the Drupal `name` resolved to the account whose canonical username
  /// matches, and the account is the author only when its email equals the
  /// Drupal user's mail (case-insensitive, trimmed) and that email is
  /// verified. Otherwise the post keeps the Drupal name with no account
  /// (`author_id` NULL), reported `author_unmapped`. `uid` 0 is
  /// `Anonymous`.
  async fn author(&self, uid: i64, typed: &str, users: &HashMap<i64, (String, String)>) -> Result<(Option<i64>, String, bool), Stop>
    {
    if uid == 0
      {
      let name = if typed.is_empty() { "Anonymous" } else { typed };
      return Ok((None, fit(name, 64, "Anonymous"), false));
      }
    let Some((drupal, mail)) = users.get(&uid).map(|(name, mail)| (name.as_str(), mail.as_str()))
      else
      {
      // No Drupal user row: the name typed on the post, or Anonymous.
      let name = if typed.is_empty() { "Anonymous" } else { typed };
      return Ok((None, fit(name, 64, "Anonymous"), true));
      };
    let drupal = if drupal.is_empty() { typed } else { drupal };
    if drupal.is_empty()
      {
      return Ok((None, "Anonymous".to_string(), true));
      }
    if self.unmigrated
      {
      // A store without its tables has no accounts to match.
      return Ok((None, fit(drupal, 64, "Anonymous"), true));
      }
    match self.core.get_user_by_username(drupal).await
      {
      Ok(user) if user.email_verified
        && !mail.trim().is_empty()
        && user.email.as_deref().is_some_and(|email| email.eq_ignore_ascii_case(mail.trim())) =>
        {
        Ok((Some(user.id), fit(&user.username, 64, "Anonymous"), false))
        }
      Ok(_) => Ok((None, fit(drupal, 64, "Anonymous"), true)),
      Err(StoreError::NotFound) => Ok((None, fit(drupal, 64, "Anonymous"), true)),
      Err(err) => Err(Stop::Fail(format!("users: {err}"))),
      }
    }

  /// The Markdown of a Drupal body, its decoded images, how many images
  /// were dropped, and whether the body is still over 1 MiB.
  fn body_of(&self, body: &str, format: &str, uploader: Option<i64>, at: i64) -> (String, Vec<Image>, u64, bool)
    {
    let markdown = match format
      {
      // `plain_text` is escaped as literal Markdown text. `php_code` is
      // never run (no forum post uses it); it is text too.
      "plain_text" | "php_code" => escape_markdown(body),
      // `filtered_html`, `full_html` and `nd_ckeditor` (like `full_html`)
      // are converted with `htmd`.
      _ => html_to_markdown(body),
      };
    let (markdown, images, dropped) = extract_images(&strip_controls(&markdown), uploader, at);
    let large = markdown.len() > BODY_LARGE;
    (markdown, images, dropped, large)
    }

  /// The report lines a converted body earns: `body_empty`, one
  /// `image_dropped` per dropped image, and `body_large`.
  fn note_body(&mut self, entity: &'static str, label: &str, raw: &str, dropped: u64, large: bool)
    {
    if raw.trim().is_empty()
      {
      self.note(entity, label, "body_empty");
      }
    for _ in 0..dropped
      {
      self.note(entity, label, "image_dropped");
      }
    if large
      {
      self.note(entity, label, "body_large");
      }
    }

  /// Store one post's images and point the Markdown at the attachment rows.
  async fn attach_images(&mut self, thread_id: i64, post_id: i64, body: &str, images: Vec<Image>) -> Result<String, Stop>
    {
    let mut body = body.to_string();
    for (index, image) in images.into_iter().enumerate()
      {
      let path = storage_path(&self.data_dir, &image.sha256).map_err(|_| Stop::Fail("attachment: bad digest".to_string()))?;
      if !path.exists()
        {
        if let Some(parent) = path.parent()
          {
          std::fs::create_dir_all(parent).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
          }
        let temp = path.with_extension("part");
        std::fs::write(&temp, &image.bytes).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
        std::fs::rename(&temp, &path).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
        }
      let row = self.discuss.add_attachment(&NewAttachment
        {
        // `uploader_id` is a foreign key. An author with no account has
        // none, so the attachment records no uploader.
        uploader_id: image.uploader.filter(|id| *id > 0),
        thread_id: Some(thread_id),
        post_id: Some(post_id),
        sha256: image.sha256,
        kind: "image".to_string(),
        content_type: image.content_type,
        size: image.size,
        name: image.name.clone(),
        width: image.width,
        height: image.height,
        created_at: image.created_at,
        }).await.map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
      body = body.replace(&format!("attachment:pending:{index}"), &format!("attachment:{}", row.id));
      self.attachments.created += 1;
      }
    Ok(body)
    }

  /// Count the Drupal file references `--files` would import, for a dry run
  /// (SPEC §26.11 "Drupal files"). Nothing is written.
  fn count_files(&mut self, body: &str, where_: &str)
    {
    let Some(dir) = self.files_dir.clone()
    else
      {
      return;
      };
    for reference in file_references(body)
      {
      match resolve_file(&dir, &reference.path)
        {
        Some(_) => self.attachments.created += 1,
        None => self.note_at(where_, "file_missing"),
        }
      }
    }

  /// Store every Drupal file a post references and point the Markdown at the
  /// attachment (SPEC §26.11 "Drupal files"). An image reference becomes
  /// `![alt](attachment:{id})`; a link becomes a link to the attachment's
  /// `files.get` URL. A missing file, or an image that does not decode, stays
  /// as written and is reported `file_missing`. Without `--files` the body is
  /// unchanged.
  async fn attach_files(&mut self, thread_id: i64, post_id: i64, body: &str, uploader: Option<i64>, at: i64, where_: &str) -> Result<(String, bool), Stop>
    {
    let Some(dir) = self.files_dir.clone()
    else
      {
      return Ok((body.to_string(), false));
      };
    let mut body = body.to_string();
    let mut changed = false;
    // The same content in one post is one attachment row (SPEC §26.8
    // de-duplication is by content across posts; within a post the second
    // reference reuses the row).
    let mut stored: HashMap<String, (i64, String, bool)> = HashMap::new();
    for reference in file_references(&body)
      {
      let Some(bytes) = resolve_file(&dir, &reference.path)
      else
        {
        self.note_at(where_, "file_missing");
        continue;
        };
      let (id, name, image) = match stored.get(&reference.path)
        {
        Some(found) => found.clone(),
        None =>
          {
          let prepared = match prepare_drupal_file(&reference.name, &bytes)
            {
            Some(prepared) => prepared,
            None =>
              {
              self.note_at(where_, "file_missing");
              continue;
              }
            };
          let image = prepared.kind == Kind::Image;
          let row = self.store_attachment(thread_id, post_id, uploader, at, prepared).await?;
          stored.insert(reference.path.clone(), (row.id, row.name.clone(), image));
          self.remember_file(&reference.path, row.id, &row.name);
          self.attachments.created += 1;
          (row.id, row.name, image)
          }
        };
      let replacement = if image
        {
        format!("![{}](attachment:{id})", reference.alt)
        }
      else
        {
        format!("[{}](/files/{id}/{name})", reference.text)
        };
      if let Some(rewritten) = rewrite_reference(&body, &reference, &replacement)
        {
        body = rewritten;
        changed = true;
        }
      }
    Ok((body, changed))
    }

  /// One attachment row, stored like the embedded images: the bytes at
  /// `<data_dir>/files/<2 hex>/<sha256>`, the post's author as uploader.
  async fn store_attachment(&mut self, thread_id: i64, post_id: i64, uploader: Option<i64>, at: i64, prepared: ovms_discuss::files::Prepared) -> Result<ovms_store::Attachment, Stop>
    {
    let path = storage_path(&self.data_dir, &prepared.sha256).map_err(|_| Stop::Fail("attachment: bad digest".to_string()))?;
    if !path.exists()
      {
      if let Some(parent) = path.parent()
        {
        std::fs::create_dir_all(parent).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
        }
      let temp = path.with_extension("part");
      std::fs::write(&temp, &prepared.bytes).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
      std::fs::rename(&temp, &path).map_err(|err| Stop::Fail(format!("attachment: {err}")))?;
      }
    let kind = match prepared.kind
      {
      Kind::Image => "image",
      Kind::File => "file",
      };
    self.discuss.add_attachment(&NewAttachment
      {
      uploader_id: uploader.filter(|id| *id > 0),
      thread_id: Some(thread_id),
      post_id: Some(post_id),
      sha256: prepared.sha256,
      kind: kind.to_string(),
      content_type: prepared.content_type.to_string(),
      size: prepared.size as i64,
      name: prepared.name,
      width: prepared.width.map(i64::from),
      height: prepared.height.map(i64::from),
      created_at: at,
      }).await.map_err(|err| Stop::Fail(format!("attachment: {err}")))
    }

  /// One redirect line per distinct imported path (SPEC §26.11).
  fn remember_file(&mut self, path: &str, id: i64, name: &str)
    {
    let from = format!("/sites/default/files/{path}");
    if self.file_redirects.iter().any(|(known, _)| known == &from)
      {
      return;
      }
    self.file_redirects.push((from, format!("/files/{id}/{name}")));
    }

  /// The `--redirects` file: one sorted, de-duplicated `key value` line per
  /// redirect, the Drupal file paths included (SPEC §31 L19).
  fn write_redirects(&self, path: &Path) -> Result<(), Stop>
    {
    // A dry run writes nothing (SPEC §18), the redirect file included.
    if self.dry_run
      {
      return Ok(());
      }
    // SPEC §31 L19: the Apache `txt:` map splits a line on whitespace and
    // has no quoting, so both paths are written the way the browser's URI
    // carries them (spaces, controls and non-ASCII bytes percent-encoded)
    // and every line stays exactly `key value`.
    let mut lines: Vec<String> = self.redirects.iter().chain(self.file_redirects.iter()).map(|(from, to)| format!("{} {}", encode_map_path(from), encode_map_path(to))).collect();
    lines.sort();
    lines.dedup();
    let mut text = lines.join("\n");
    if !text.is_empty()
      {
      text.push('\n');
      }
    if let Some(parent) = path.parent()
      && !parent.as_os_str().is_empty()
      {
      std::fs::create_dir_all(parent).map_err(|err| Stop::Fail(format!("redirects: {err}")))?;
      }
    std::fs::write(path, text).map_err(|err| Stop::Fail(format!("redirects: {err}")))
    }

  /// One report line (SPEC §18).
  fn note(&mut self, entity: &'static str, name: &str, reason: &'static str)
    {
    self.reports.push(ReportLine
      {
      entity,
      name: name.to_string(),
      reason,
      });
    }
  }

/// Ask the running server to reload (SPEC §26.14). `--pid-file` names the
/// process, and the import sends `SIGHUP` to it. Without the file the
/// command is printed, so the operator can run it. A file that cannot be
/// read, does not hold a number, or holds a pid below 2 is never signalled
/// (SPEC §31 L14): the command to run is printed instead, so the `0` the
/// documented recipe writes for a stopped unit cannot signal the import's
/// own process group. The read is capped, so a FIFO or a huge file cannot
/// stall it.
fn signal_reload(pid_file: Option<&Path>, out: &mut dyn Write)
  {
  let Some(pid_file) = pid_file
    else
    {
    let _ = writeln!(out, "reload: kill -HUP <server pid>");
    return;
    };
  match read_pid(pid_file)
    {
    Some(pid) if pid > 1 =>
      {
      #[cfg(unix)]
      let sent = unsafe { libc::kill(pid, libc::SIGHUP) } == 0;
      #[cfg(not(unix))]
      let sent = false;
      if sent
        {
        let _ = writeln!(out, "reload: sent SIGHUP to {pid}");
        }
        else
        {
        // Not running (or not permitted): a warning and the command line.
        let _ = writeln!(out, "reload: no SIGHUP sent to {pid}; run: kill -HUP {pid}");
        }
      }
    _ =>
      {
      let _ = writeln!(out, "reload: the pid file does not name a server process; run: kill -HUP <server pid>");
      }
    }
  }

/// The decimal pid in the file, read with a cap of 32 bytes. `None` when
/// the file cannot be read or holds anything else.
fn read_pid(pid_file: &Path) -> Option<i32>
  {
  use std::io::Read;
  let mut file = std::fs::File::open(pid_file).ok()?;
  let mut buffer = [0u8; 32];
  let read = file.read(&mut buffer).ok()?;
  let text = std::str::from_utf8(&buffer[..read]).ok()?;
  text.trim().parse::<i32>().ok()
  }

impl RunState
  {
  /// `note` from one string, "threads node 11", so a caller can pass the
  /// report target as a single argument.
  fn note_at(&mut self, where_: &str, reason: &'static str)
    {
    let (entity, name) = where_.split_once(' ').unwrap_or((where_, ""));
    let entity = match entity
      {
      "threads" => "threads",
      "posts" => "posts",
      _ => "import",
      };
    self.note(entity, name, reason);
    }

  /// The report (SPEC §18): one line per entity with `created`, `kept` and
  /// `skipped`, then the report lines. No secret is printed.
  fn write_report(&self, out: &mut dyn Write)
    {
    if self.unmigrated
      {
      let _ = writeln!(out, "store: would migrate");
      }
    let _ = writeln!(out, "categories: created={} kept={} skipped={}", self.categories.created, self.categories.kept, self.categories.skipped);
    let _ = writeln!(out, "threads: created={} kept={} skipped={}", self.threads.created, self.threads.kept, self.threads.skipped);
    let _ = writeln!(out, "posts: created={} kept={} skipped={}", self.posts.created, self.posts.kept, self.posts.skipped);
    let _ = writeln!(out, "attachments: created={} kept={} skipped={}", self.attachments.created, self.attachments.kept, self.attachments.skipped);
    if !self.reports.is_empty()
      {
      let _ = writeln!(out, "reports:");
      for line in &self.reports
        {
        let _ = writeln!(out, "{} {} {}", line.entity, escape(&line.name), line.reason);
        }
      }
    }
  }

struct Image
  {
  uploader: Option<i64>,
  bytes: Vec<u8>,
  sha256: String,
  content_type: String,
  size: i64,
  name: String,
  width: Option<i64>,
  height: Option<i64>,
  created_at: i64,
  }

/// Pull every `data:image/...;base64,` URI out of the Markdown. Each one
/// that decodes to an allowed image becomes an attachment marker; one that
/// does not decode, or whose type is not an allowed image, is dropped. No
/// `data:` URI is left in the text (SPEC §26.11).
fn extract_images(markdown: &str, uploader: Option<i64>, at: i64) -> (String, Vec<Image>, u64)
  {
  let mut out = String::with_capacity(markdown.len());
  let mut images = Vec::new();
  let mut dropped = 0u64;
  let mut rest = markdown;
  while let Some(start) = rest.find("data:")
    {
    out.push_str(&rest[..start]);
    let after = &rest[start..];
    let end = after.find(|ch: char| ch.is_whitespace() || ch == ')').unwrap_or(after.len());
    let token = &after[..end];
    rest = &after[end..];
    match decode_image(token, uploader, at, images.len())
      {
      Some((marker, image)) =>
        {
        // `<img src="data:...">` arrives as `![alt](data:...)`: the marker
        // replaces the whole image, not only its URL, or the body would
        // hold an image inside an image.
        if out.ends_with("](") && let Some(open) = out.rfind("![") && !out[open..].contains('\n')
          {
          out.truncate(open);
          rest = rest.strip_prefix(')').unwrap_or(rest);
          }
        out.push_str(&marker);
        images.push(image);
        }
      None => dropped += 1,
      }
    }
  out.push_str(rest);
  (out, images, dropped)
  }

/// One `data:` URI as an attachment marker and its decoded image, or
/// `None` when it is not an image the section 26.8 rules accept.
fn decode_image(token: &str, uploader: Option<i64>, at: i64, index: usize) -> Option<(String, Image)>
  {
  let rest = token.strip_prefix("data:image/")?;
  let (mime, payload) = rest.split_once(";base64,")?;
  let bytes = base64::engine::general_purpose::STANDARD.decode(payload.trim()).ok()?;
  // Recognised by decoding, never by the declared type (SPEC §26.8). The
  // posting size cap does not apply to an import (SPEC §26.11).
  let prepared = classify("image.png", &bytes, &UploadLimits { max_bytes: u64::MAX }).ok()?;
  if prepared.kind != Kind::Image
    {
    return None;
    }
  let _ = mime;
  let name = match prepared.content_type
    {
    "image/jpeg" => "image.jpg".to_string(),
    "image/gif" => "image.gif".to_string(),
    "image/webp" => "image.webp".to_string(),
    _ => "image.png".to_string(),
    };
  let marker = format!("![{name}](attachment:pending:{index})");
  Some((marker, Image
    {
    uploader,
    sha256: prepared.sha256,
    content_type: prepared.content_type.to_string(),
    size: prepared.size as i64,
    width: prepared.width.map(i64::from),
    height: prepared.height.map(i64::from),
    name,
    bytes: prepared.bytes,
    created_at: at,
    }))
  }

/// Whether the body now points at attachments and needs to be written back.
fn body_changed(body: &str) -> bool
  {
  body.contains("attachment:")
  }

/// One reference to a Drupal public file in a converted body.
struct FileRef
  {
  /// The whole Markdown construct, image or link, that holds the URL.
  raw: String,
  /// The file under the Drupal files directory, percent-decoded, with a
  /// style derivative reduced to the original.
  path: String,
  /// The last component, the attachment's name.
  name: String,
  /// The link text, or the image alt.
  text: String,
  alt: String,
  }

/// Every `/sites/default/files/` reference in the Markdown (SPEC §26.11
/// "Drupal files"): relative, or absolute on `openvehicles.com` or
/// `www.openvehicles.com`, either scheme. A style derivative
/// `styles/<style>/public/<path>` means the original `<path>`; a query or
/// fragment, including `?itok=`, is dropped. A path that climbs out with
/// `..`, or is absolute, is kept in the list so it can be reported missing:
/// it is never followed.
fn file_references(markdown: &str) -> Vec<FileRef>
  {
  let mut found = Vec::new();
  let marker = "/sites/default/files/";
  let mut rest = markdown;
  while let Some(at) = rest.find(marker)
    {
    let before = &rest[..at];
    let after = &rest[at + marker.len()..];
    let url_end = after.find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | '>' | '"' | '\'')).unwrap_or(after.len());
    let raw_path = &after[..url_end];
    rest = &after[url_end..];
    let Some(path) = drupal_file_path(raw_path)
    else
      {
      continue;
      };
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let (raw, text, alt, _, head) = reference_around(before, marker, raw_path);
    // Only a relative URL, or one on this site, is a Drupal file. A copy of
    // the path on another host stays as written.
    if !own_host(&head)
      {
      continue;
      }
    found.push(FileRef { raw, path, name, text, alt });
    }
  found
  }

/// The file path a URL names: query and fragment dropped, percent-decoded,
/// a style derivative reduced to the original. `None` when the path is
/// empty.
fn drupal_file_path(raw: &str) -> Option<String>
  {
  let bare = raw.split(['?', '#']).next().unwrap_or(raw);
  let decoded = percent_decode(bare);
  let path = match decoded.split_once("/public/")
    {
    Some((head, tail)) if head.split('/').next() == Some("styles") => tail.to_string(),
    _ => decoded,
    };
  if path.is_empty() { None } else { Some(path) }
  }

/// Percent-decode, leaving a sequence that is not a hex pair as it stands.
fn percent_decode(text: &str) -> String
  {
  let bytes = text.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len()
    {
    if bytes[index] == b'%' && index + 3 <= bytes.len()
      && let Some(value) = hex_byte(&bytes[index + 1..index + 3])
      {
      out.push(value);
      index += 3;
      continue;
      }
    out.push(bytes[index]);
    index += 1;
    }
  String::from_utf8(out).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
  }

/// A two-digit hex pair as its byte value.
fn hex_byte(pair: &[u8]) -> Option<u8>
  {
  let high = hex_value(pair[0])?;
  let low = hex_value(pair[1])?;
  Some(high * 16 + low)
  }

/// One hex digit as its value.
fn hex_value(byte: u8) -> Option<u8>
  {
  match byte
    {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
    }
  }

/// Whether a URL head is one this import rewrites: nothing (a relative
/// URL), or `http(s)://openvehicles.com` / `www.openvehicles.com`.
fn own_host(head: &str) -> bool
  {
  if head.is_empty()
    {
    return true;
    }
  let Some(scheme) = head.strip_prefix("http://").or_else(|| head.strip_prefix("https://"))
  else
    {
    return false;
    };
  let host = scheme.split([':', '/']).next().unwrap_or(scheme);
  host.eq_ignore_ascii_case("openvehicles.com") || host.eq_ignore_ascii_case("www.openvehicles.com")
  }

/// The Markdown construct around a file URL: an image `![alt](url)`, a link
/// `[text](url)`, or the bare URL. The URL may be absolute, so the construct
/// starts before the marker. The last value is the URL head before the
/// marker, so the caller can check the host.
fn reference_around(before: &str, marker: &str, raw_path: &str) -> (String, String, String, bool, String)
  {
  let url_start = before.rfind("](").map(|at| at + 2).or_else(|| before.rfind('(').map(|at| at + 1)).unwrap_or(before.len());
  let head = &before[url_start..];
  let url = format!("{head}{marker}{raw_path}");
  let open = before[..url_start].rfind('[');
  let image = open.is_some_and(|at| before[..at].ends_with('!'));
  let text = open.map(|at| before[at + 1..url_start - 2].to_string()).unwrap_or_default();
  let start = open.map(|at| if image { at - 1 } else { at }).unwrap_or(url_start);
  let raw = if open.is_some()
    {
    let mut whole = before[start..].to_string();
    whole.push_str(marker);
    whole.push_str(raw_path);
    whole.push(')');
    whole
    }
  else
    {
    url
    };
  let alt = if image { text.clone() } else { String::new() };
  (raw, text, alt, image, head.to_string())
  }

/// Replace one reference with its attachment form. The first occurrence of
/// the construct, so two references to the same path are rewritten one at a
/// time.
fn rewrite_reference(body: &str, reference: &FileRef, replacement: &str) -> Option<String>
  {
  let at = body.find(&reference.raw)?;
  let mut out = String::with_capacity(body.len());
  out.push_str(&body[..at]);
  out.push_str(replacement);
  out.push_str(&body[at + reference.raw.len()..]);
  Some(out)
  }

/// `<dir>/<path>` when it is a regular file inside `dir`. `..`, an absolute
/// path, and a path that leaves `dir` are never followed (SPEC §26.11).
fn resolve_file(dir: &Path, path: &str) -> Option<Vec<u8>>
  {
  if path.starts_with('/') || path.contains('\\')
    {
    return None;
    }
  if path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
    return None;
    }
  let full = dir.join(path);
  let canonical = std::fs::canonicalize(&full).ok()?;
  let root = std::fs::canonicalize(dir).ok()?;
  if !canonical.starts_with(&root)
    {
    return None;
    }
  let meta = std::fs::metadata(&canonical).ok()?;
  if !meta.is_file()
    {
    return None;
    }
  std::fs::read(&canonical).ok()
  }

/// A Drupal file ready to store. An image is decoded with the section 26.8
/// rules (re-encoded, EXIF removed). Anything else is stored as `kind`
/// `file` whatever its extension: the import is not held to the upload allow
/// list. An image that does not decode is `None`, reported `file_missing`.
fn prepare_drupal_file(name: &str, bytes: &[u8]) -> Option<ovms_discuss::files::Prepared>
  {
  if bytes.is_empty()
    {
    return None;
    }
  match classify(name, bytes, &UploadLimits { max_bytes: u64::MAX })
    {
    Ok(prepared) => Some(prepared),
    // Not an allowed upload type. The import stores it anyway, as a file,
    // served as a download (SPEC §26.11 "Drupal files").
    Err(ovms_discuss::files::Refused::Type) => Some(ovms_discuss::files::prepare_import_file(name, bytes)),
    Err(_) => None,
    }
  }

/// HTML to Markdown with `htmd` (SPEC §26.11). A link or image to
/// `/sites/default/files/...` keeps its URL, which `htmd` copies as is.
fn html_to_markdown(html: &str) -> String
  {
  if html.is_empty()
    {
    return String::new();
    }
  htmd::HtmlToMarkdown::builder().build().convert(html).unwrap_or_else(|_| escape_markdown(html))
  }

/// `plain_text` as literal Markdown (SPEC §26.11): the characters Markdown
/// would read as markup are escaped, so the text shows as it was typed.
fn escape_markdown(text: &str) -> String
  {
  let mut out = String::with_capacity(text.len());
  for ch in text.chars()
    {
    if matches!(ch, '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.' | '!' | '|' | '>' | '~')
      {
      out.push('\\');
      }
    out.push(ch);
    }
  out
  }

/// A slug from a name: lower-cased, runs of anything else become one `-`,
/// trimmed. Empty becomes `fallback`.
fn slug_of(name: &str, fallback: &str) -> String
  {
  let mut slug = String::new();
  let mut dash = false;
  for ch in name.chars()
    {
    if ch.is_ascii_alphanumeric()
      {
      slug.push(ch.to_ascii_lowercase());
      dash = false;
      }
    else if !dash && !slug.is_empty()
      {
      slug.push('-');
      dash = true;
      }
    }
  let slug = slug.trim_end_matches('-');
  if slug.is_empty()
    {
    fallback.to_string()
    }
  else
    {
    slug.chars().take(110).collect()
    }
  }

/// `slug`, or `slug-2`, `slug-3`, … until it is new.
fn unique_slug(slug: &str, used: &HashSet<String>) -> String
  {
  if !used.contains(slug)
    {
    return slug.to_string();
    }
  let mut suffix = 2u64;
  loop
    {
    let candidate = format!("{slug}-{suffix}");
    if !used.contains(&candidate)
      {
      return candidate;
      }
    suffix += 1;
    }
  }

/// A copy trimmed to `max` characters. Empty becomes `fallback`.
/// Drupal text can hold control characters (a pasted form feed, a NUL) that
/// the store refuses; tab and the line ends stay.
fn strip_controls(value: &str) -> String
  {
  value.chars().filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t')).collect()
  }

/// [`strip_controls`] plus a trim, cut to `max` characters; empty becomes
/// `fallback`.
fn fit(value: &str, max: usize, fallback: &str) -> String
  {
  let cleaned = strip_controls(value);
  let trimmed = cleaned.trim();
  let text = if trimmed.is_empty() { fallback } else { trimmed };
  text.chars().take(max).collect()
  }

/// The string values of a PHP-serialised array (`s:<n>:"<value>";`), which
/// is all `forum_containers` carries.
fn php_string_values(serialised: &[u8]) -> Vec<String>
  {
  let text = String::from_utf8_lossy(serialised);
  let mut values = Vec::new();
  let mut rest = text.as_ref();
  while let Some(at) = rest.find("s:")
    {
    rest = &rest[at + 2..];
    let Some((length, after)) = rest.split_once(':')
    else
      {
      break;
      };
    let Ok(length) = length.parse::<usize>()
    else
      {
      continue;
      };
    let after = after.strip_prefix('"').unwrap_or(after);
    if after.len() >= length
      {
      values.push(after[..length].to_string());
      rest = &after[length..];
      }
    }
  values
  }

/// A name for the report (SPEC §18): control characters and non-printable
/// bytes as `\xNN`, so the report stays one line per report.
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

/// A source read error as exit 1; the source pool only ever runs `SELECT`.
fn read_error(err: sqlx::Error) -> Stop
  {
  Stop::Fail(format!("drupal db: {err}"))
  }

/// An integer column by name; a SQL `NULL` reads as `0`.
fn column_i64(row: &MySqlRow, name: &str) -> Result<i64, Stop>
  {
  cell_i64(row, name)
  }

/// An integer column by index; a SQL `NULL` reads as `0`.
fn column_at(row: &MySqlRow, index: usize) -> Result<i64, Stop>
  {
  cell_i64(row, index)
  }

/// A Drupal integer cell. Drupal 7 declares most of these `INT UNSIGNED`,
/// which MariaDB returns as an unsigned value, so a signed decode fails.
/// Nothing here exceeds `i64::MAX`.
fn cell_i64(row: &MySqlRow, index: impl sqlx::ColumnIndex<MySqlRow> + Copy) -> Result<i64, Stop>
  {
  if let Ok(value) = row.try_get::<Option<i64>, _>(index)
    {
    return Ok(value.unwrap_or(0));
    }
  Ok(i64::try_from(row.try_get::<Option<u64>, _>(index).map_err(read_error)?.unwrap_or(0)).unwrap_or(0))
  }

/// A text column by name; `NULL`, or a `VARBINARY` cell, as its text.
fn column_string(row: &MySqlRow, name: &str) -> Result<String, Stop>
  {
  if let Ok(value) = row.try_get::<Option<String>, _>(name)
    {
    return Ok(value.unwrap_or_default());
    }
  // A `VARBINARY` cell (the `variable` table) holds text too.
  Ok(String::from_utf8_lossy(&row.try_get::<Option<Vec<u8>>, _>(name).map_err(read_error)?.unwrap_or_default()).into_owned())
  }

/// A binary column by name; a SQL `NULL` reads as empty.
fn column_bytes(row: &MySqlRow, name: &str) -> Result<Vec<u8>, Stop>
  {
  Ok(row.try_get::<Option<Vec<u8>>, _>(name).map_err(read_error)?.unwrap_or_default())
  }

#[cfg(test)]
mod tests
  {
  #[test]
  fn control_characters_are_dropped_but_line_ends_stay()
    {
    assert_eq!(super::strip_controls("a\u{0c}b\u{0}c\n\td\r\n\u{85}e"), "abc\n\td\r\ne");
    assert_eq!(super::fit("\u{0b} Title\u{7f} ", 150, "x"), "Title");
    }

  #[test]
  fn a_data_image_becomes_one_attachment_image()
    {
    // A 1x1 PNG.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let body = format!("before\n\n![](data:image/png;base64,{png}) ![x](data:image/png;base64,{png})\n\nafter");
    let (out, images, dropped) = super::extract_images(&body, None, 0);
    assert_eq!((images.len(), dropped), (2, 0));
    assert!(!out.contains("](!["), "no image inside an image: {out}");
    assert!(out.starts_with("before\n\n![") && out.ends_with(")\n\nafter"), "{out}");
    assert_eq!(out.matches("![").count(), 2, "{out}");
    }

  /// SPEC §31 L19: a Drupal file name goes into a Markdown link escaped —
  /// the link text with `[ ] ( ) \ * _` and backticks escaped, the URL
  /// with spaces and parentheses percent-encoded — so the name cannot
  /// close the link or add Markdown of its own. A clean name passes as it
  /// is (the normal path).
  #[test]
  fn drupal_file_name_escaped_in_markdown()
    {
    // The normal path first: a clean name is unchanged.
    assert_eq!(super::escape_link_text("car.png"), "car.png");
    assert_eq!(super::encode_link_url("/sites/default/files/pics/car.png"), "/sites/default/files/pics/car.png");
    // Every markup character of the link text is escaped.
    assert_eq!(super::escape_link_text("log [1] (v2) *x_`y`\\"), "log \\[1\\] \\(v2\\) \\*x\\_\\`y\\`\\\\");
    // The URL keeps its path but cannot break out of the link.
    assert_eq!(super::encode_link_url("/files/my pic (1).png"), "/files/my%20pic%20%281%29.png");
    // The built link is one link: exactly one separator, closed at the end.
    let link = format!("[{}]({})", super::escape_link_text("a](https://evil.example)"), super::encode_link_url("/sites/default/files/x y.png"));
    assert_eq!(link.matches("](").count(), 1, "{link}");
    assert!(link.ends_with(".png)"), "{link}");
    }

  /// SPEC §31 L19: the Apache `txt:` redirect map splits a line on
  /// whitespace and has no quoting, so a path is written the way the
  /// browser's URI carries it and every line stays `key value`.
  #[test]
  fn redirect_map_path_stays_one_field()
    {
    assert_eq!(super::encode_map_path("/sites/default/files/pics/car.png"), "/sites/default/files/pics/car.png");
    assert_eq!(super::encode_map_path("/sites/default/files/my pic.png"), "/sites/default/files/my%20pic.png");
    assert_eq!(super::encode_map_path("/sites/default/files/über.png"), "/sites/default/files/%C3%BCber.png");
    assert_eq!(super::encode_map_path("/sites/default/files/a\tb.png"), "/sites/default/files/a%09b.png");
    }

  /// SPEC §26.11 "Authors" (§31 N3): a Drupal author is linked to a local
  /// account only when the username matches AND the Drupal user's mail
  /// equals the account's email (case-insensitive, trimmed) AND the
  /// account's email is verified. Otherwise the post keeps the Drupal name
  /// with no account, counted `author_unmapped`. The same rule runs in the
  /// full and the `--live` mode (one code path).
  #[tokio::test]
  async fn drupal_author_needs_email_match()
    {
    let dir = std::env::temp_dir().join(format!("ovms-dfi-author-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos()));
    std::fs::create_dir_all(&dir).expect("scratch");
    let url = format!("sqlite:{}", dir.join("ovms.db").display());
    let (core, _) = ovms_store::CoreStore::connect(ovms_store::Engine::Sqlite, &url, "").await.expect("core store");
    let (discuss, _) = ovms_store::DiscussStore::connect(ovms_store::Engine::Sqlite, &url, "").await.expect("discuss store");
    for (name, mail, verified) in
      [
      ("alice", Some("alice@example.com"), true),
      ("bob", Some("bob@other.com"), true),
      ("carol", Some("carol@example.com"), false),
      ]
      {
      core.create_user(&ovms_store::NewUser
        {
        username: name.to_string(),
        email: mail.map(str::to_string),
        email_verified: verified,
        password_hash: None,
        must_change_password: false,
        disabled: false,
        is_admin: false,
        self_registered: false,
        registration_address: None,
        created_at: 1,
        }).await.expect("user");
      }
    let state = super::RunState
      {
      core,
      discuss,
      dry_run: false,
      data_dir: dir.clone(),
      unmigrated: false,
      live: false,
      live_gate: None,
      categories: super::Counts::default(),
      threads: super::Counts::default(),
      posts: super::Counts::default(),
      attachments: super::Counts::default(),
      reports: Vec::new(),
      redirects: Vec::new(),
      redirect_path: dir.join("redirects.txt"),
      files_dir: None,
      file_redirects: Vec::new(),
      placed: std::collections::HashMap::new(),
      threads_of: std::collections::HashMap::new(),
      posts_of: std::collections::HashMap::new(),
      created_threads: std::collections::HashSet::new(),
      };
    let users: std::collections::HashMap<i64, (String, String)> =
      [
      (1_i64, ("alice".to_string(), " Alice@Example.com ".to_string())),
      (2, ("bob".to_string(), "bob@example.com".to_string())),
      (3, ("carol".to_string(), "carol@example.com".to_string())),
      (4, ("stranger".to_string(), "stranger@example.com".to_string())),
      ].into_iter().collect();
    // The normal path first: the same username and the same mail, verified,
    // is linked — the mail compared case-insensitively and trimmed.
    let alice = state.author(1, "", &users).await.expect("alice");
    assert!(alice.0.is_some() && !alice.2, "a matching account is linked: {alice:?}");
    assert_eq!(alice.1, "alice");
    // The same username, a different mail: unmapped.
    let bob = state.author(2, "", &users).await.expect("bob");
    assert!(bob.0.is_none() && bob.2, "a different mail is unmapped: {bob:?}");
    assert_eq!(bob.1, "bob");
    // The same mail, but the account's email is not verified: unmapped.
    let carol = state.author(3, "", &users).await.expect("carol");
    assert!(carol.0.is_none() && carol.2, "an unverified mail is unmapped: {carol:?}");
    assert_eq!(carol.1, "carol");
    // No account of that name: unmapped, the Drupal name kept.
    let stranger = state.author(4, "", &users).await.expect("stranger");
    assert!(stranger.0.is_none() && stranger.2, "no account is unmapped: {stranger:?}");
    assert_eq!(stranger.1, "stranger");
    // `uid` 0 is Anonymous and never counted unmapped.
    let anon = state.author(0, "", &users).await.expect("anon");
    assert_eq!(anon, (None, "Anonymous".to_string(), false));
    let _ = std::fs::remove_dir_all(&dir);
    }

  /// SPEC §31 L14 (NOT-4): a pid file that is not a positive number, or
  /// holds a pid ≤ 1, is never signalled — the `kill -HUP` command line is
  /// printed instead. The normal path first: a real child process is
  /// signalled (never the test's own pid).
  #[test]
  fn signal_reload_refuses_pid_le_1()
    {
    let dir = std::env::temp_dir().join(format!("ovms-dfi-pid-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos()));
    std::fs::create_dir_all(&dir).expect("scratch");
    // The normal path: a child process that ignores SIGHUP, signalled by
    // its pid in the file.
    let mut sleeper = std::process::Command::new("perl").arg("-e").arg("local $SIG{HUP} = 'IGNORE'; sleep 60").spawn().expect("sleeper");
    let pid_file = dir.join("server.pid");
    std::fs::write(&pid_file, sleeper.id().to_string()).expect("pid file");
    let mut out = Vec::new();
    super::signal_reload(Some(&pid_file), &mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    #[cfg(unix)]
      {
      assert!(text.contains(&format!("reload: sent SIGHUP to {}", sleeper.id())), "the child was signalled: {text}");
      }
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    // The refusals: 0 (the documented recipe's stopped unit), -1, 1 and a
    // value that is not a number. None is signalled; each prints the
    // command to run.
    for value in ["0", "-1", "1", "abc"]
      {
      std::fs::write(&pid_file, value).expect("pid file");
      let mut out = Vec::new();
      super::signal_reload(Some(&pid_file), &mut out);
      let text = String::from_utf8_lossy(&out).into_owned();
      assert!(text.contains("kill -HUP"), "{value}: the command line is printed: {text}");
      assert!(!text.contains("sent SIGHUP"), "{value}: nothing is signalled: {text}");
      }
    // A pid file that cannot be read is refused the same way.
    let mut out = Vec::new();
    super::signal_reload(Some(&dir.join("gone.pid")), &mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(text.contains("kill -HUP"), "an unreadable file prints the command: {text}");
    assert!(!text.contains("sent SIGHUP"), "{text}");
    // No pid file at all: the command line, as before.
    let mut out = Vec::new();
    super::signal_reload(None, &mut out);
    assert_eq!(String::from_utf8_lossy(&out), "reload: kill -HUP <server pid>\n");
    let _ = std::fs::remove_dir_all(&dir);
    }
  }
