// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The app idle timeout (SPEC section 8.1, `mp_idle_app_seconds`) closes
//! an app that only receives. An app that sends the app ping `A` every
//! second stays connected; an app with pings off is closed with the idle
//! reason.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  client::login_app,
  scenario::Scenario,
  setup::setup,
  };
use std::time::Duration;

#[tokio::test]
async fn loadgen_mp_app_ping_keeps_session()
  {
  let world = World::start_with("app-ping", |config| config.limits.mp_idle_app_seconds = 3).await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "app-ping", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    duration_seconds: 8,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();

  // The normal path first: the pinging app survives 8 s under a 3 s idle
  // timeout, and each ping is answered with the ack `a`.
  let mut pinging = login_app(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("pinging app login");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
  let mut acks = 0;
  let mut next_ping = tokio::time::Instant::now();
  while tokio::time::Instant::now() < deadline
    {
    if tokio::time::Instant::now() >= next_ping
      {
      pinging.send_record(b'A', "").await.expect("ping");
      next_ping += Duration::from_secs(1);
      }
    match tokio::time::timeout(Duration::from_millis(200), pinging.next_frame()).await
      {
      Ok(Some((b'a', _payload))) => acks += 1,
      Ok(Some(_)) =>
        {
        }
      Ok(None) => panic!("the pinging app was closed"),
      Err(_) =>
        {
        }
      }
    }
  assert!(acks >= 5, "the pings were not answered with `a`: {acks} acks in 8 s");

  // Then the pings-off app: closed within 8 s, with the idle reason.
  let mut silent = login_app(&world.mp.to_string(), &vehicle.id, &vehicle.password).await.expect("silent app login");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "the silent app was not closed within 8 s");
    match tokio::time::timeout(Duration::from_millis(500), silent.next_frame()).await
      {
      Ok(Some(_)) => continue,
      Ok(None) => break,
      Err(_) => continue,
      }
    }
  let logged = world.server.lines.lock().expect("lines").clone();
  assert!(logged.iter().any(|line| line.contains("reason=idle")), "the server did not log the idle close: {logged:?}");
  drop(pinging);
  world.finish().await;
  }
