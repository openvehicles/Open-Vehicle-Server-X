// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One MP module, one WS v2 subscriber: the subscriber receives the
//! snapshot (no latency sample) and then a live `v.b.soc` change carrying
//! the marker — one sample, in range.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  client::
    {
    login_module,
    status_payload,
    },
  scenario::Scenario,
  setup::setup,
  ws_client::
    {
    marker_of_update,
    open_subscriber,
    },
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
async fn loadgen_ws_subscriber_marker()
  {
  let world = World::start("ws-marker").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "ws-marker", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    ws_subscribers: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();
  let key = account.key.as_ref().expect("the setup created the user's API key");

  let run_start = Instant::now();
  let since_start = |at: Instant| at.duration_since(run_start).as_millis() as u64;

  let mut module = login_module(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("module login");
  let first_marker = since_start(Instant::now());
  module.send_record(b'S', &status_payload(first_marker)).await.expect("first burst");

  // The subscriber opens after the first update: the snapshot carries
  // `v.b.soc` and must not record a sample.
  let (mut subscriber, snapshot) = open_subscriber(&world.http.to_string(), key, &vehicle.id).await.expect("subscriber");
  let snapshot_value = snapshot_value(&snapshot, "v.b.soc");
  assert_eq!(snapshot_value.as_deref(), Some(first_marker.to_string().as_str()), "the snapshot carries the marker: {snapshot}");

  // A live update after the snapshot: exactly one sample, in range.
  let second_marker = since_start(Instant::now());
  module.send_record(b'S', &status_payload(second_marker)).await.expect("second update");
  let deadline = Instant::now() + Duration::from_secs(5);
  let mut samples: Vec<u64> = Vec::new();
  while Instant::now() < deadline
    {
    let Some(params) = subscriber.next_update(Duration::from_secs(2)).await.expect("next update")
    else
      {
      continue;
      };
    if let Some(version) = params.get("version").and_then(serde_json::Value::as_u64)
      {
      subscriber.ack(version).await.expect("ack");
      }
    if let Some(marker) = marker_of_update(&params)
      {
      let now = since_start(Instant::now());
      assert!(marker <= now, "marker {marker} ahead of the clock {now}");
      samples.push(now - marker);
      break;
      }
    }
  assert_eq!(samples.len(), 1, "the snapshot produced no sample; the live update produced one: {samples:?}");
  assert!(samples[0] < 5000, "latency sample {} ms is not sane", samples[0]);
  drop(module);
  drop(subscriber);
  world.finish().await;
  }

fn snapshot_value(snapshot: &serde_json::Value, name: &str) -> Option<String>
  {
  snapshot.get("items")?.as_array()?.iter().find_map(|item|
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
