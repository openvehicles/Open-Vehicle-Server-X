// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The MP module's `H` history records land in the store and are readable
//! through the v2 history API — normal path first (no records before).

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
use ovms_server_x::HistoryBackend;

const HISTORY_TYPE: &str = "*-LOG-LoadTest";

#[tokio::test]
async fn loadgen_history_records_stored()
  {
  let world = World::start_with("history", |config| config.history.backend = HistoryBackend::Sqlite).await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "history", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    duration_seconds: 4,
    update_interval_seconds: 1,
    history_interval_seconds: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let rest = Rest::new(&world.http.to_string()).expect("rest");
  let token = rest.login("admin", &creds.admin_password).await.expect("admin login");
  let path = format!("/api/v2/vehicles/{}/history?type={HISTORY_TYPE}", vehicle.id);

  // The normal path first: no records of this type before the module ran.
  let before = rest.get(&token, &path).await.expect("history before");
  assert_eq!(before.get("items").and_then(serde_json::Value::as_array).map(Vec::len), Some(0), "{before}");

  let report = ovms_loadgen::run::run(&scenario, &state, &world.dir.join("out"), None, None).await.expect("run");
  let mp = report.kinds.iter().find(|kind| kind.kind == "mp_modules").expect("mp kind");
  assert!(mp.snapshot.history_sent >= 3, "the module sent its history: {}", mp.snapshot.history_sent);

  // The records are readable through the v2 history API.
  let after = rest.get(&token, &path).await.expect("history after");
  let items = after.get("items").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
  assert!(items.len() >= 3, "the records are stored: {after}");
  for item in &items
    {
    assert_eq!(item.get("type").and_then(serde_json::Value::as_str), Some(HISTORY_TYPE), "{item}");
    assert_eq!(item.get("vehicle").and_then(serde_json::Value::as_str), Some(vehicle.id.as_str()), "{item}");
    let data = item.get("data").and_then(serde_json::Value::as_str).expect("data");
    assert!(data.parse::<u64>().is_ok(), "the data is the marker integer: {data}");
    }
  world.finish().await;
  }
