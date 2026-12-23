// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One module, one app, one real server: the app sees the module's
//! latency marker unchanged, the metric carries it, and the measured
//! module-to-app latency is sane.

mod common;

use common::World;
use ovms_loadgen::
  {
  client::
    {
    login_app,
    login_module,
    marker_of_status,
    status_payload,
    MARKER_METRIC,
    },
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

#[tokio::test]
async fn loadgen_mp_marker_round_trips()
  {
  let world = World::start("marker").await;
  let scenario_path = common::write_scenario(&world.dir, &world.dir.join("initial-admin-password"), "marker", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &common::Shape
    {
    mp_modules: 1,
    mp_apps: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  assert_eq!(vehicle.id, "load-v0000");

  // The run clock both sides share, as in `run`: milliseconds since the
  // run started.
  let run_start = Instant::now();
  let since_start = |at: Instant| at.duration_since(run_start).as_millis() as u64;

  let mut module = login_module(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("module login");
  let first_marker = since_start(Instant::now());
  module.send_record(b'S', &status_payload(first_marker)).await.expect("first burst");

  // The server stores the marker as the metric `v.b.soc`.
  let rest = Rest::new(&world.http.to_string()).expect("rest");
  let token = rest.login("admin", &creds.admin_password).await.expect("admin login");
  let path = format!("/api/v2/vehicles/{}/metrics", vehicle.id);
  let deadline = Instant::now() + Duration::from_secs(5);
  let mut stored = String::new();
  while Instant::now() < deadline
    {
    let body = rest.get(&token, &path).await.expect("metrics");
    if let Some(value) = find_metric(&body, MARKER_METRIC)
      {
      stored = value;
      break;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  assert_eq!(stored, first_marker.to_string(), "the marker is stored as {MARKER_METRIC}");

  // The app decodes the same integer out of the `S` record the server
  // forwards, unchanged.
  let mut app = login_app(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("app login");
  let mut seen = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    assert!(Instant::now() < deadline, "waiting for the app burst");
    let Some((code, payload)) = app.next_frame().await
    else
      {
      panic!("app connection closed during the burst");
      };
    if code == b'S'
      && let Some(marker) = marker_of_status(&payload)
      {
      seen.push(marker);
      }
    if code == b'T'
      {
      break;
      }
    }
  assert!(seen.contains(&first_marker), "the app did not see marker {first_marker} unchanged: {seen:?}");

  // A live update after the burst: the latency sample is the difference
  // between the shared clock and the marker the app reads back.
  let second_marker = since_start(Instant::now());
  module.send_record(b'S', &status_payload(second_marker)).await.expect("second update");
  let mut sample: Option<u64> = None;
  let deadline = Instant::now() + Duration::from_secs(5);
  while Instant::now() < deadline
    {
    let Some((code, payload)) = app.next_frame().await
    else
      {
      panic!("app connection closed after the burst");
      };
    if code != b'S'
      {
      continue;
      }
    let Some(marker) = marker_of_status(&payload)
    else
      {
      continue;
      };
    assert!(seen.contains(&second_marker) || marker == second_marker, "the marker changed on the wire: sent {second_marker}, saw {marker}");
    let now = since_start(Instant::now());
    assert!(marker <= now, "marker {marker} ahead of the clock {now}");
    sample = Some(now - marker);
    break;
    }
  let sample = sample.expect("no latency sample");
  assert!(sample < 5000, "latency sample {sample} ms is not sane");
  drop(module);
  drop(app);
  world.finish().await;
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
