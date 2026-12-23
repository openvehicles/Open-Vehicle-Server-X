// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A refused MP login is counted under refusals with the server's reason,
//! and is not counted as established — after the normal path has run.

mod common;

use common::World;
use ovms_loadgen::
  {
  client::login_module,
  scenario::Scenario,
  setup::setup,
  stats::
    {
    Clock,
    KindStats,
    },
  };

#[tokio::test]
async fn loadgen_counts_a_refused_login()
  {
  let world = World::start("refusal").await;
  let scenario_path = common::write_scenario(&world.dir, &world.dir.join("initial-admin-password"), "refusal", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &common::Shape
    {
    mp_modules: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();

  let stats = KindStats::default();
  let clock = Clock::start();

  // The normal path first: the right password logs in and counts.
  let link = login_module(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("normal login");
  stats.record_established(1);
  drop(link);

  // Then a wrong password: the server refuses it. The refusal carries
  // what the server sent before the close (here: nothing, `closed`).
  let refusal = match login_module(&world.mp.to_string(), &vehicle.id, "definitely-not-the-password").await
    {
    Ok(_) => panic!("the wrong password logged in"),
    Err(refusal) => refusal,
    };
  stats.record_refusal(&refusal.reason);
  let _ = clock.now_ms();

  let snapshot = stats.snapshot();
  assert_eq!(snapshot.established, 1, "the refused login must not count as established");
  assert_eq!(snapshot.refusals, 1);
  assert_eq!(snapshot.refusal_reasons.len(), 1);
  assert!(!snapshot.refusal_reasons[0].is_empty(), "the refusal carries the server's reason");
  assert_eq!(snapshot.disconnects, 0, "a refused login is not a disconnect");
  assert!(snapshot.connect_ms.p99.is_some(), "the normal path recorded a connect time");

  world.finish().await;
  }
