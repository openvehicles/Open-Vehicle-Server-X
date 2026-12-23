// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Acceptance 3, in miniature: with reconnect on, every client
//! re-establishes after the server is stopped and restarted on the same
//! ports and data dir; one storm is detected with a time-to-100 %, and
//! nothing is refused as an authentication error.

mod common;

use common::
  {
  Shape,
  write_scenario,
  };
use ovms_loadgen::
  {
  scenario::Scenario,
  setup::setup,
  };
use ovms_server_x::
  {
  Config,
  test_start,
  };
use std::time::Duration;

fn config(dir: &std::path::Path, ports: &[u16]) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = format!("127.0.0.1:{}", ports[0]);
  config.v2.tls_listen.clear();
  config.mqtt.listen = format!("127.0.0.1:{}", ports[1]);
  config.mqtt.tls_listen.clear();
  config.http.listen = format!("127.0.0.1:{}", ports[2]);
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.mp_connections = 2000;
  config.limits.mqtt_connections = 2000;
  config.limits.http_connections = 2000;
  config.limits.ws_connections = 2000;
  config.limits.per_address_connections = 2000;
  config.limits.per_address_per_second = 5000;
  config.limits.pre_auth_per_listener = 2000;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.exempt_cidrs = vec!["127.0.0.0/8".to_string()];
  config
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loadgen_reconnects_after_server_restart()
  {
  let ports = common::pick_free_ports(3);
  let dir = common::scratch("restart");
  let server_a = test_start(config(&dir, &ports)).await.expect("first server");
  let mp = format!("127.0.0.1:{}", ports[0]);
  let mqtt = format!("127.0.0.1:{}", ports[1]);
  let http = format!("127.0.0.1:{}", ports[2]);
  let scenario_path = write_scenario(&dir, &dir.join("initial-admin-password"), "restart", &mp, &mqtt, &http, &Shape
    {
    mp_modules: 3,
    mqtt_modules: 3,
    mp_apps: 1,
    ws_subscribers: 1,
    duration_seconds: 20,
    update_interval_seconds: 5,
    reconnect: true,
    reconnect_first_max_seconds: 2,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = dir.join("state");
  let out = dir.join("out");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  assert_eq!(creds.vehicles.len(), 6, "3 MP + 3 MQTT vehicles");

  // The run goes on while the server is swapped underneath it.
  let runner = tokio::spawn(
    {
    let scenario = scenario.clone();
    let state = state.clone();
    let out = out.clone();
    async move
      {
      ovms_loadgen::run::run(&scenario, &state, &out, None, None).await
      }
    });
  tokio::time::sleep(Duration::from_secs(4)).await;
  let stopped = server_a.stop().await;
  assert_eq!(stopped, 0);
  let server_b = test_start(config(&dir, &ports)).await.expect("restarted server");
  let report = runner.await.expect("run task").expect("run");

  // One storm, everything back, nothing refused as an authentication
  // error.
  assert!(report.storm.detected, "the restart was not seen as a storm: {:?}", report.storm);
  assert!(report.storm.another_at_ms.is_none(), "more than one storm: {:?}", report.storm);
  assert_eq!(report.storm.pre_total, 8, "the pre-storm count is the 8 established sessions");
  let t100 = report.storm.t100_ms.expect("time to 100 %");
  let start = report.storm.start_ms.expect("storm start");
  assert!(t100 - start <= 30_000, "re-establishing took {} ms", t100 - start);
  let total_auth: u64 = report.kinds.iter().map(|kind| kind.snapshot.auth_refused).sum();
  assert_eq!(total_auth, 0, "an authentication refusal to a device: {total_auth}");
  let total_reconnects: u64 = report.kinds.iter().map(|kind| kind.snapshot.reconnects).sum();
  assert!(total_reconnects >= 8, "every client must re-establish: {total_reconnects}");
  assert!(report.kinds.iter().all(|kind| kind.snapshot.refused_mp_closed + kind.snapshot.refused_unavailable < u64::MAX), "counters present");
  let acceptance = ovms_loadgen::report::acceptance(&report);
  assert!(acceptance.contains("PASS"), "{acceptance}");

  assert_eq!(server_b.stop().await, 0);
  let _ = std::fs::remove_dir_all(&dir);
  }
