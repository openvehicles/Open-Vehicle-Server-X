// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Start a temporary server and seed the Perl demo vehicles.
//! `tools/mp-demo.sh` owns the clients. This process prints LiveStore metrics
//! after `$1/stop` appears.

use std::path::PathBuf;
use std::time::Duration;

use ovms_core::LiveWrite;
use ovms_store::
  {
  unix_ms,
  NewUser,
  NewVehicle,
  };
use ovms_server_x::
  {
  test_start,
  Config,
  };

#[tokio::main]
/// Starts a throwaway MP-only server on an ephemeral port, seeds it, then prints
/// each demo vehicle's LiveStore metrics once the stop file appears.
async fn main()
  {
  let dir = PathBuf::from(std::env::args().nth(1).expect("data dir"));
  std::fs::create_dir_all(&dir).unwrap();
  let mut config = Config::default();
  config.server.data_dir = dir.join("store").display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen.clear();
  config.mqtt.tls_listen.clear();
  config.http.listen.clear();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.hash_wait_seconds = 30;
  config.limits.login_per_minute = 1000;
  let server = test_start(config).await.expect("server");
  let port = server.bound.mp.expect("mp").port();
  seed(&server).await;
  std::fs::write(dir.join("ready"), port.to_string()).unwrap();
  let stop = dir.join("stop");
  while !stop.exists()
    {
    tokio::time::sleep(Duration::from_millis(200)).await;
    }
  for vehicle in ["TEST", "DEMO", "RALLY"]
    {
    println!("{vehicle}");
    let mut rows = Vec::new();
    for item in server.handle.kernel().live().metrics("demo", vehicle)
      {
      let LiveWrite::Metric(entry) = &item.entry
      else
        {
        continue;
        };
      let Some(path) = item.topic.split("/metric/").nth(1)
      else
        {
        continue;
        };
      rows.push(format!("  {}={}", path.replace('/', "."), entry.value));
      }
    rows.sort();
    if rows.is_empty()
      {
      println!("  (no metrics)");
      }
    for row in rows
      {
      println!("{row}");
      }
    }
  let _ = server.stop().await;
  }

/// Creates the demo user (login `demo`) and the TEST/DEMO/RALLY vehicles with
/// sealed vehicle passwords.
async fn seed(server: &ovms_server_x::Running)
  {
  let user = server.handle.kernel().registry().create_user(&NewUser
    {
    username: "demo".to_string(),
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
  server.handle.auth().set_password(&user, "demo-pass-1", None, 0).await.expect("password");
  for (vehicle, password) in [("TEST", "TESTTEST"), ("DEMO", "DEMODEMO"), ("RALLY", "RALLYRALLY")]
    {
    let (nonce, ciphertext) = server.handle.auth().seal_vehicle_password(vehicle, password).expect("seal");
    server.handle.kernel().registry().create_vehicle(&NewVehicle
      {
      vehicle_id: vehicle.to_string(),
      owner_id: user.id,
      name: None,
      password_nonce: nonce.to_vec(),
      password_ciphertext: ciphertext,
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
        phone: String::new(),
      }).await.expect("vehicle");
    }
  }
