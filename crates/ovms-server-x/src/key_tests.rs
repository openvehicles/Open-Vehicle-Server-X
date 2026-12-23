// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §9.2 (SC-4): a missing `data.key`. On an empty store the server
//! generates one; on a store that holds sealed rows — a vehicle password,
//! a TOTP secret — it refuses to start with one ERROR naming the file,
//! because a fresh key can never open those rows again.

use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  };

use ovms_store::
  {
  unix_ms,
  NewVehicle,
  };

use crate::
  {
  test_start,
  Config,
  };

/// A fresh per-test data directory, unique per call within one test run.
fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-data-key-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// A config with every listener cleared: these tests only exercise startup
/// against the store directory, no server is contacted.
fn base(dir: &Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen.clear();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config
  }

/// The normal path first: a first start on an empty store generates the
/// key, once.
#[tokio::test]
async fn missing_data_key_on_empty_store_generates_one()
  {
  let dir = scratch("empty");
  let config = base(&dir);
  let key = dir.join("data.key");
  assert!(!key.exists(), "nothing generated the key before the start");
  let server = test_start(config).await.expect("start");
  assert!(key.exists(), "the empty store's start generated the key");
  assert_eq!(server.stop().await, 0);
  let generated = std::fs::read(&key).expect("key bytes");
  // A second start on the same store keeps the existing key.
  let server = test_start(base(&dir)).await.expect("start");
  assert_eq!(server.stop().await, 0);
  let kept = std::fs::read(&key).expect("key bytes");
  assert_eq!(generated, kept, "the start keeps the existing key");
  let _ = std::fs::remove_dir_all(&dir);
  }

/// A store that holds sealed rows — here a vehicle password — refuses to
/// start without its `data.key`: one error, naming the file. A new key is
/// never written over the loss.
#[tokio::test]
async fn missing_data_key_with_sealed_rows_refuses_start()
  {
  let dir = scratch("sealed");
  let server = test_start(base(&dir)).await.expect("start");
  // A vehicle seals its module password under the data key.
  server
    .handle
    .kernel()
    .registry()
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "CAR1".to_string(),
      owner_id: 1,
      name: None,
      password_nonce: vec![7; 24],
      password_ciphertext: vec![1, 2, 3, 4, 5],
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
        phone: String::new(),
      })
    .await
    .expect("vehicle");
  assert_eq!(server.stop().await, 0);
  let key = dir.join("data.key");
  assert!(key.exists());
  std::fs::remove_file(&key).expect("remove");
  let err = match test_start(base(&dir)).await
    {
    Err(err) => err,
    Ok(started) => panic!("the start was not refused: {:?}", started.bound),
    };
  assert!(err.contains("data.key"), "the error names the file: {err}");
  assert!(err.contains("sealed"), "the error says what was lost: {err}");
  assert!(!key.exists(), "no new key was written over the loss: {err}");
  let _ = std::fs::remove_dir_all(&dir);
  }
