// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms-loadgen mariadb create`/`drop` against the local MariaDB target.
//! Skips with a printed reason when `config/local-mariadb.toml` is
//! absent, the way `crates/ovms-store/tests/suite.rs` skips.

mod common;

use ovms_loadgen::mariadb;
use ovms_server_x::Config;
use std::
  {
  path::
    {
    Path,
    PathBuf,
    },
  };

#[tokio::test]
async fn loadgen_mariadb_create_drop()
  {
  let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
  let target = workspace.join("config/local-mariadb.toml");
  if !target.is_file()
    {
    eprintln!("ovms-loadgen: MariaDB test skipped (no config/local-mariadb.toml)");
    return;
    }

  // `drop` refuses a name the generator did not create.
  assert!(mariadb::drop(&target, "ovms_dev").await.is_err(), "drop must refuse foreign names");

  // Create: the database exists and the written server config parses.
  let server_config = workspace.join("tools/loadgen/server-load.toml");
  let out = common::scratch("mariadb-config").join("server-mariadb.toml");
  let name = mariadb::create(&target, &server_config, &out).await.expect("create");
  assert!(name.starts_with("ovms_test_load_"), "{name}");
  assert!(mariadb::exists(&target, &name).await.expect("exists"), "the database is there");

  // The written config is a server config; on it, `server.get` answers.
  let text = std::fs::read_to_string(&out).expect("written config");
  let mut config = Config::parse_with(&text, false).expect("the written config parses (the way the server loads it)");
  assert!(config.core_db.url.contains(&name), "the core db points at the throwaway database: {}", config.core_db.url);
  assert!(config.core_db.url.contains("ssl-mode=required"), "{}", config.core_db.url);
  assert!(Path::new(&config.core_db.password_file).is_absolute(), "the password file path is absolute: {}", config.core_db.password_file);
  // The written config keeps `data_dir = "./data"` relative; point it at
  // the scratch tree so nothing lands in the package directory.
  config.server.data_dir = out.parent().expect("out parent").join("data").display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.http.listen = "127.0.0.1:0".to_string();
  config.history.url = config.core_db.url.clone();
  let server = ovms_server_x::test_start(config).await.expect("the server starts on the MariaDB config");

  // First boot on a fresh database: the bootstrap login flow, as setup
  // does it; then `server.get` answers.
  let rest = ovms_loadgen::rest::Rest::new(&server.bound.http.expect("http").to_string()).expect("rest");
  let initial = std::fs::read_to_string(Path::new(&server.handle.config().server.data_dir).join("initial-admin-password")).expect("initial password").trim().to_string();
  let first = rest.login("admin", &initial).await.expect("initial login");
  rest.set_own_password(&first, &initial, "loadgen-mariadb-pass-1").await.expect("password change");
  let token = rest.login("admin", "loadgen-mariadb-pass-1").await.expect("relogin");
  let answer = rest.get(&token, "/api/v2/server").await.expect("server.get");
  assert!(answer.get("version").is_some(), "server.get answers: {answer}");
  assert_eq!(server.stop().await, 0);

  // Drop: the database is gone.
  mariadb::drop(&target, &name).await.expect("drop");
  assert!(!mariadb::exists(&target, &name).await.expect("gone"), "the database is gone");
  let _ = std::fs::remove_file(&out);
  }
