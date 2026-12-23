// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The `full` payload profile against a real server (R1-7): the MP
//! module sends `S D L F W Y` at login, the MQTT module publishes its
//! 120 retained metrics, and the latency marker still lands as `v.b.soc`
//! for both.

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
use std::
  {
  time::
    {
    Duration,
    Instant,
    },
  };

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_profile_marker_still_lands_in_v_b_soc()
  {
  let world = World::start("full-profile").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "full-profile", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    mqtt_modules: 1,
    duration_seconds: 4,
    update_interval_seconds: 1,
    payload_profile: "full",
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let out = world.dir.join("out");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  assert_eq!(creds.vehicles.len(), 2, "one MP vehicle, one MQTT vehicle");
  let report = ovms_loadgen::run::run(&scenario, &state, &out, None, None).await.expect("run");
  for name in ["mp_modules", "mqtt_modules"]
    {
    let row = report.kinds.iter().find(|kind| kind.kind == name).expect("kind row");
    assert_eq!(row.snapshot.established, 1, "{name} established once");
    assert_eq!(row.snapshot.refusals, 0, "{name} refused: {:?}", row.snapshot.refusal_reasons);
    assert_eq!(row.snapshot.disconnects, 0, "{name} lost its session: {:?}", row.snapshot.disconnect_reasons);
    }

  // The marker landed as `v.b.soc` for both vehicles, and the full
  // profile's extra data is stored: the `D` record's cabin temperature
  // for the MP vehicle, the loadgen metrics for the MQTT one.
  let rest = Rest::new(&world.http.to_string()).expect("rest");
  let token = rest.login("admin", &creds.admin_password).await.expect("admin login");
  let mp_vehicle = &creds.vehicles[0];
  let mqtt_vehicle = &creds.vehicles[1];
  let marker = wait_metric(&rest, &token, &format!("/api/v2/vehicles/{}/metrics", mp_vehicle.id), "v.b.soc").await.expect("v.b.soc for the MP vehicle");
  assert!(marker.parse::<u64>().is_ok(), "the marker is an integer: {marker}");
  wait_metric(&rest, &token, &format!("/api/v2/vehicles/{}/metrics", mp_vehicle.id), "v.e.cabintemp").await.expect("the D record's cabin temperature");
  let marker = wait_metric(&rest, &token, &format!("/api/v2/vehicles/{}/metrics", mqtt_vehicle.id), "v.b.soc").await.expect("v.b.soc for the MQTT vehicle");
  assert!(marker.parse::<u64>().is_ok(), "the marker is an integer: {marker}");
  wait_metric(&rest, &token, &format!("/api/v2/vehicles/{}/metrics", mqtt_vehicle.id), "v.e.loadgen.m001").await.expect("the MQTT module's 120 retained metrics");
  world.finish().await;
  }

/// Poll the REST metrics until `name` appears; its value on success.
async fn wait_metric(rest: &Rest, token: &str, path: &str, name: &str) -> Option<String>
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let body = rest.get(token, path).await.expect("metrics");
    if let Some(value) = find_metric(&body, name)
      {
      return Some(value);
      }
    if Instant::now() >= deadline
      {
      return None;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

fn find_metric(body: &serde_json::Value, name: &str) -> Option<String>
  {
  body.get("items")?.as_array()?.iter().find_map(|item|
    {
    if item.get("name").and_then(serde_json::Value::as_str) == Some(name)
      {
      item.get("value").and_then(serde_json::Value::as_str).map(str::to_string)
      }
    else
      {
      None
      }
    })
  }
