// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A v1 poller presents itself as a distinct client through
//! `X-Forwarded-For`: with the address in `trusted_proxies` the server's
//! log line for the login carries `@198.18.`, without it the same request
//! logs `@127.0.0.1:`. Both ways the poller gets its 200.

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
  v1_client::
    {
    forwarded_for,
    login,
    },
  };

#[tokio::test]
async fn loadgen_v1_poller_forwarded_client()
  {
  // With the trusted proxy, the forwarded address is the client.
  let world = World::start_with("v1-forwarded", |config| config.server.trusted_proxies = vec!["127.0.0.1/32".to_string()]).await;
  let (status, peer) = login_and_poll(&world, "v1-forwarded").await;
  let logged = world.server.lines.lock().expect("lines").clone();
  let login_lines: Vec<&String> = logged.iter().filter(|line| line.contains("/api/cookie")).collect();
  assert!(!login_lines.is_empty(), "the login was not logged: {logged:?}");
  assert!(login_lines.iter().any(|line| line.contains(&format!("@{peer}"))), "the login line does not carry the forwarded client: {login_lines:?}");
  assert_eq!(status, 200, "the poller got its status");
  world.finish().await;

  // Without the trusted proxy the same request stays 127.0.0.1.
  let direct = World::start("v1-direct").await;
  let (status, _peer) = login_and_poll(&direct, "v1-direct").await;
  let logged = direct.server.lines.lock().expect("lines").clone();
  let login_lines: Vec<&String> = logged.iter().filter(|line| line.contains("/api/cookie")).collect();
  assert!(!login_lines.is_empty(), "the login was not logged: {logged:?}");
  assert!(login_lines.iter().all(|line| !line.contains("@198.18.")), "the server trusted the header anyway: {login_lines:?}");
  assert!(login_lines.iter().any(|line| line.contains("@127.0.0.1:")), "the login line does not name the real peer: {login_lines:?}");
  assert_eq!(status, 200);
  direct.finish().await;
  }

async fn login_and_poll(world: &World, name: &str) -> (u16, String)
  {
  let scenario_path = write_scenario(&world.dir, &world.password_file(), name, &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    v1_pollers: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();
  let peer = forwarded_for(7);
  let poller = login(&world.http.to_string(), &account.username, &account.password, &peer).await.expect("v1 login");
  let (status, _ms) = poller.poll_status(&world.http.to_string(), &vehicle.id).await.expect("status");
  (status, peer)
  }
