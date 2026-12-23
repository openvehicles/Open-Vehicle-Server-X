// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A WS v2 subscriber with a good key subscribes (the normal path); a
//! socket that presents a bad key at the upgrade is refused with `401`
//! and counted as a refusal, not established.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  scenario::Scenario,
  setup::setup,
  stats::
    {
    KindStats,
    },
  ws_client::open_subscriber,
  };

#[tokio::test]
async fn loadgen_ws_bad_key_refused()
  {
  let world = World::start("ws-bad-key").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "ws-bad-key", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    ws_subscribers: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();
  let good_key = account.key.as_ref().expect("the setup created the user's API key");

  let stats = KindStats::default();

  // The normal path first: the good key subscribes and counts.
  let (_subscriber, _snapshot) = open_subscriber(&world.http.to_string(), good_key, &vehicle.id).await.expect("good key subscribes");
  stats.record_established(1);

  // Then the bad key: the upgrade is refused with 401 before any JSON-RPC
  // traffic, and the refusal carries that status.
  let refusal = match open_subscriber(&world.http.to_string(), "ovk_0_bogusbogusbogus", &vehicle.id).await
    {
    Ok(_) => panic!("a bad key subscribed"),
    Err(refusal) => refusal,
    };
  stats.record_refusal(&refusal.reason);

  let snapshot = stats.snapshot();
  assert_eq!(snapshot.established, 1, "the refused socket must not count as established");
  assert_eq!(snapshot.refusals, 1);
  assert_eq!(snapshot.refusal_reasons, vec!["401".to_string()], "the refusal reason is the upgrade status");
  assert_eq!(snapshot.disconnects, 0);
  world.finish().await;
  }
