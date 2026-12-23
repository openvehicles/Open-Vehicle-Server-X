// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `setup` creates one v2 API key per user while logged in as that user;
//! a second `setup` creates no key and the credentials file is
//! byte-identical.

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
  };

#[tokio::test]
async fn loadgen_setup_creates_user_keys_idempotently()
  {
  let world = World::start("user-keys").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "user-keys", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 2,
    ws_subscribers: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");

  let (creds, first) = setup(&scenario, &state, None).await.expect("first setup");
  assert_eq!(first.users_created, 1, "2 vehicles at 2 per user");
  assert_eq!(first.vehicles_created, 2);
  assert_eq!(first.keys_created, 1, "one key for the one user");
  assert!(creds.users[0].key.as_ref().expect("key stored").starts_with("ovk_"), "the key is an API key");
  let file_before = std::fs::read(state.join("credentials.json")).expect("credentials");

  let (_, second) = setup(&scenario, &state, None).await.expect("second setup");
  assert_eq!(second.keys_created, 0, "the second setup created no API key");
  assert_eq!(second.users_created, 0);
  assert_eq!(second.vehicles_created, 0);

  let file_after = std::fs::read(state.join("credentials.json")).expect("credentials after");
  assert_eq!(file_after, file_before, "the credentials file is identical");

  // The key works: it authenticates a WS upgrade is proven by the WS
  // tests; here it is enough that it is stored and shaped like one.
  world.finish().await;
  }
