// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The shutdown settle against the real server, driven directly (no signal):
//! the final flush waits for a periodic flush in progress (stage 7
//! `persist_lock`), and the module sessions close before it (stage 8).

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
use std::time::Duration;

use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  NewUser,
  NewVehicle,
  };
use tokio::time::
  {
  timeout,
  Instant,
  };

use ovms_server_x::
  {
  test_start,
  Config,
  };

/// A fresh scratch directory for one test.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-server-{label}-{}-{}", std::process::id(), n));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A server with only the MP listener (the store is driven directly); no
/// limits keys are needed.
fn config(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config
  }

/// Creates the driver user and the vehicle record; returns the username.
async fn provision(server: &ovms_server_x::Running, vehicle: &str) -> String
  {
  let kernel = server.handle.kernel();
  let user = kernel.registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  kernel.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: vehicle.to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: vec![7; 24],
    password_ciphertext: vec![1, 2, 3],
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  user.username
  }

/// The vehicle record rows, read through a second, short-lived store
/// connection on the same database.
async fn read_rows(url: &str) -> Vec<ovms_store::VehicleRecordRow>
  {
  let (store, _) = CoreStore::connect(Engine::Sqlite, url, "").await.expect("side read");
  let rows = store.load_vehicle_records().await.expect("rows");
  store.close().await;
  rows
  }

/// Stage 7 `7d3cf62`, stage 8 (SPEC §7.6): the shutdown flush waits for a
/// periodic flush in progress. A holder parks on `persist_lock` — what the
/// periodic writer holds for each flush — before the settle runs: the flush
/// cannot start (its record is not in the store) until the holder lets the
/// lock go, and then the record is written. Without the wait the flush
/// would run at once, beside the flush in progress. The normal path first:
/// with no flush in progress the settle writes the record straight away.
#[tokio::test]
async fn shutdown_flush_still_waits_for_periodic_flush()
  {
  let dir = scratch("flush-lock");
  let mut cfg = config(&dir);
  // The interval is an hour, so only the shutdown flush can write the row.
  cfg.metrics.persist_interval_seconds = 3600;
  let server = test_start(cfg).await.expect("start");
  let username = provision(&server, "DEMO").await;
  let url = format!("sqlite:{}/ovms.db", dir.display());
  let kernel = server.handle.kernel();
  // The normal path first: with no flush in progress, the settle writes
  // the record at once.
  kernel.put_paranoid("DEMO", b'S', "first-value", "token-1");
  server.handle.shutdown_settle().await;
  let rows = read_rows(&url).await;
  assert!(rows.iter().any(|row| row.code == 'S' && row.msg == "first-value"), "{rows:?}");
  // A periodic flush in progress: the holder is on the lock. The record
  // the next flush will carry arrives now.
  server.handle.hold_persist_flush();
  let deadline = Instant::now() + Duration::from_secs(2);
  while !server.handle.persist_flush_held()
    {
    assert!(Instant::now() < deadline, "the holder did not take the lock");
    tokio::time::sleep(Duration::from_millis(10)).await;
    }
  kernel.put_paranoid("DEMO", b'S', "held-value", "token-1");
  // The settle waits: the record is not in the store while the flush in
  // progress holds the lock.
  let handle = server.handle.clone();
  let settle = tokio::spawn(async move
    {
    handle.shutdown_settle().await;
    });
  tokio::time::sleep(Duration::from_millis(300)).await;
  let rows = read_rows(&url).await;
  assert!(!rows.iter().any(|row| row.msg == "held-value"), "the flush did not wait for the flush in progress: {rows:?}");
  // The flush in progress ends; the shutdown flush follows it and the
  // record is written.
  server.handle.release_persist_flush();
  timeout(Duration::from_secs(5), settle).await.expect("settle").expect("settle task");
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = read_rows(&url).await;
    if rows.iter().any(|row| row.code == 'S' && row.msg == "held-value")
      {
      break;
      }
    assert!(Instant::now() < deadline, "the record was not written after the flush in progress ended: {rows:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let _ = username;
  assert_eq!(server.stop().await, 0);
  let _ = std::fs::remove_dir_all(dir);
  }
