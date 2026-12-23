// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms-loadgen mariadb`: a throwaway MariaDB database for a server
//! under test. `create` connects to the target with TLS required, creates
//! `ovms_test_load_<hex>`, and writes a server config whose `[core_db]`
//! and `[history]` point at it (no password ever in the URL or printed;
//! the password travels by `password_file`, whose **absolute** path the
//! written config carries). `drop` removes a database it created.
//!
//! The target file's shape is the store tests'
//! (`crates/ovms-store/tests/suite.rs`, `MysqlTarget`): `host`, `port`,
//! `user`, `password_file`, `database`.

use serde::Deserialize;
use std::
  {
  path::
    {
    Path,
    PathBuf,
    },
  time::
    {
    SystemTime,
    UNIX_EPOCH,
    },
  };

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target
  {
  pub host: String,
  pub port: u16,
  pub user: String,
  pub password_file: String,
  #[serde(default)]
  pub database: String,
  }

pub const PREFIX: &str = "ovms_test_load_";

fn read_target(path: &Path) -> Result<Target, String>
  {
  let text = std::fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
  toml::from_str(&text).map_err(|err| format!("parse {}: {err}", path.display()))
  }

fn resolve_password_file(target_path: &Path, raw: &Path) -> PathBuf
  {
  if raw.is_absolute()
    {
    return raw.to_path_buf();
    }
  // The store tests resolve a relative password file against the
  // workspace root; the subcommand's target file usually lives in that
  // root's `config/`, so try the file's own directory, then its parent.
  let base = target_path.parent().unwrap_or(Path::new("."));
  let beside = base.join(raw);
  let above = base.parent().unwrap_or(Path::new(".")).join(raw);
  if beside.is_file()
    {
    beside
    }
  else if above.is_file()
    {
    above
    }
  else
    {
    beside
    }
  }

fn password_of(target: &Target, target_path: &Path) -> Result<String, String>
  {
  let path = resolve_password_file(target_path, Path::new(&target.password_file));
  let text = std::fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
  Ok(text.trim_end_matches(['\r', '\n']).to_string())
  }

async fn admin_pool(target: &Target, password: &str) -> Result<sqlx::MySqlPool, String>
  {
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .password(password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.map_err(|err| format!("mariadb connect {}:{}: {err}", target.host, target.port))
  }

fn new_name() -> String
  {
  let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_nanos()).unwrap_or(0);
  format!("{PREFIX}{:x}", stamp & 0xffff_ffff)
  }

/// `mariadb create`: connect, create the database, write the server
/// config. Prints only the database name.
pub async fn create(target_path: &Path, server_config_path: &Path, out_path: &Path) -> Result<String, String>
  {
  let target = read_target(target_path)?;
  let password = password_of(&target, target_path)?;
  let pool = admin_pool(&target, &password).await?;
  let name = new_name();
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(&pool).await.map_err(|err| format!("create {name}: {err}"))?;
  pool.close().await;
  let text = rewrite(std::fs::read_to_string(server_config_path).map_err(|err| format!("read {}: {err}", server_config_path.display()))?, &target, &name, target_path)?;
  if let Some(parent) = out_path.parent()
    {
    std::fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
  std::fs::write(out_path, text).map_err(|err| format!("write {}: {err}", out_path.display()))?;
  Ok(name)
  }

/// `mariadb drop`: refuses any name the generator did not create.
pub async fn drop(target_path: &Path, name: &str) -> Result<(), String>
  {
  if !name.starts_with(PREFIX)
    {
    return Err(format!("refusing to drop {name:?}: only databases starting with {PREFIX} are touched"));
    }
  if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
    return Err(format!("refusing to drop {name:?}: the name must be alphanumerics and underscores"));
    }
  let target = read_target(target_path)?;
  let password = password_of(&target, target_path)?;
  let pool = admin_pool(&target, &password).await?;
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(&pool).await.map_err(|err| format!("drop {name}: {err}"))?;
  pool.close().await;
  Ok(())
  }

/// The server config with `[core_db]` and `[history]` rewritten to the
/// throwaway database. The URL form is the store's:
/// `mysql://USER@HOST[:PORT]/DB` with no password in the URL, the
/// password by `password_file` (absolute), and `ssl-mode=required`
/// (`crates/ovms-store/src/open.rs`, `connect_mysql`).
fn rewrite(text: String, target: &Target, name: &str, target_path: &Path) -> Result<String, String>
  {
  let password_file = absolute(target_path, Path::new(&target.password_file))?;
  let url = if target.port == 3306
    {
    format!("mysql://{}@{}/{}", target.user, target.host, name)
    }
  else
    {
    format!("mysql://{}@{}:{}/{}", target.user, target.host, target.port, name)
    };
  let sections = format!(
    "[core_db]\nbackend = \"mysql\"\nurl = \"{url}?ssl-mode=required\"\npassword_file = \"{}\"\n\n[history]\nbackend = \"mysql\"\nurl = \"{url}?ssl-mode=required\"\npassword_file = \"{}\"\n",
    password_file.display(),
    password_file.display(),
    );
  Ok(strip_sections(text, &["core_db", "history"]) + &sections)
  }

/// Whether the named database exists (for tests and checks).
pub async fn exists(target_path: &Path, name: &str) -> Result<bool, String>
  {
  if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
    return Err(format!("bad database name {name:?}"));
    }
  let target = read_target(target_path)?;
  let password = password_of(&target, target_path)?;
  let pool = admin_pool(&target, &password).await?;
  let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?").bind(name).fetch_one(&pool).await.map_err(|err| format!("schemata: {err}"))?;
  pool.close().await;
  Ok(count > 0)
  }

fn absolute(target_path: &Path, password_file: &Path) -> Result<PathBuf, String>
  {
  let joined = resolve_password_file(target_path, password_file);
  std::fs::canonicalize(&joined).map_err(|err| format!("resolve {}: {err}", joined.display()))
  }


/// Drop every `section` table (header line through the next header) so a
/// fresh one can be appended; TOML forbids duplicate tables.
fn strip_sections(text: String, names: &[&str]) -> String
  {
  let mut keep = Vec::new();
  let mut skipping = false;
  for line in text.lines()
    {
  let trimmed = line.trim_start();
    if trimmed.starts_with('[')
      {
      skipping = names.iter().any(|name| trimmed.starts_with(&format!("[{name}]")));
      }
    if !skipping
      {
      keep.push(line);
      }
    }
  let mut text = keep.join("\n");
  if !text.ends_with('\n')
    {
    text.push('\n');
    }
  text
  }
