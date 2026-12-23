// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `setup` twice against one server: the second creates nothing, the
//! server lists are unchanged, and the credentials file is identical.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  rest::Rest,
  scenario::Scenario,
  setup::setup,
  };
use std::path::PathBuf;

#[tokio::test]
async fn loadgen_setup_is_idempotent()
  {
  let world = World::start("setup-idem").await;
  let initial = world.initial_admin_password();
  let data_dir: PathBuf = world.dir.clone();
  let scenario_path = write_scenario(&data_dir, &data_dir.join("initial-admin-password"), "setup-idem", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 6,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = data_dir.join("state");

  let (creds, first) = setup(&scenario, &state, None).await.expect("first setup");
  assert_eq!(first.users_created, 3, "3 users for 6 vehicles at 2 each");
  assert_eq!(first.vehicles_created, 6);
  assert_eq!(creds.users.len(), 3);
  assert_eq!(creds.vehicles.len(), 6);
  let file_before = std::fs::read(state.join("credentials.json")).expect("credentials");

  let rest = Rest::new(&world.http.to_string()).expect("rest");
  let token = rest.login("admin", &creds.admin_password).await.expect("admin login");
  let load_users = |names: &[String]| names.iter().filter(|name| name.starts_with("load-")).count();
  let users_before = rest.list_users(&token).await.expect("users");
  let vehicles_before = rest.list_vehicles(&token).await.expect("vehicles");
  assert_eq!(load_users(&users_before), 3);
  assert_eq!(vehicles_before.len(), 6);
  assert!(initial != creds.admin_password, "the forced change happened");

  let (_, second) = setup(&scenario, &state, None).await.expect("second setup");
  assert_eq!(second.users_created, 0, "the second setup created no user");
  assert_eq!(second.vehicles_created, 0, "the second setup created no vehicle");
  assert_eq!(second.users_kept, 3);
  assert_eq!(second.vehicles_kept, 6);

  let users_after = rest.list_users(&token).await.expect("users after");
  let vehicles_after = rest.list_vehicles(&token).await.expect("vehicles after");
  assert_eq!(load_users(&users_after), load_users(&users_before));
  assert_eq!(vehicles_after, vehicles_before);

  let file_after = std::fs::read(state.join("credentials.json")).expect("credentials after");
  assert_eq!(file_after, file_before, "the credentials file is identical");

  world.finish().await;
  }
