// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The v1 cookie expires after the server's `http.v1_session_seconds` and
//! use does not extend it (SPEC section 8.3). A poller configured with
//! the matching `v1_session_seconds` re-logs in before every expiry: no
//! 401, no `authentication failed` in the server log. A poller configured
//! with a stale lifetime sends the expired cookie once, gets 401, re-logs
//! in, and the retried poll is 200.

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
use std::time::Duration;

#[tokio::test]
async fn loadgen_v1_poller_relogs_before_expiry()
  {
  let world = World::start_with("v1-relogin", |config| config.http.v1_session_seconds = 4).await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "v1-relogin", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    v1_pollers: 1,
    duration_seconds: 12,
    update_interval_seconds: 5,
    v1_poll_seconds: 1,
    v1_session_seconds: 4,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let out = world.dir.join("out");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");
  let report = ovms_loadgen::run::run(&scenario, &state, &out, None, None).await.expect("run");

  // Every poll 200, no 401 anywhere, so no relogin after a 401 was
  // needed, and the server never logged an authentication failure.
  let v1 = report.kinds.iter().find(|kind| kind.kind == "v1_pollers").expect("v1 kind");
  assert_eq!(v1.snapshot.http_status.iter().map(|row| row.status).collect::<Vec<_>>(), vec![200], "every poll must be 200: {:?}", v1.snapshot.http_status);
  assert_eq!(v1.snapshot.relogins_after_401, 0, "a fresh relogin-before-expiry poller never retries after a 401");
  assert_eq!(v1.snapshot.disconnects, 0);
  let logged = world.server.lines.lock().expect("lines").clone();
  assert!(!logged.iter().any(|line| line.contains("authentication failed")), "the server logged an authentication failure: {logged:?}");

  // A poller that believes the cookie lives 300 s holds it past the
  // server's 4 s: the next poll answers 401, the poller logs in again and
  // the retry is 200 — counted, not an error.
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();
  let mut stale = login(&world.http.to_string(), &account.username, &account.password, &forwarded_for(99)).await.expect("stale login");
  tokio::time::sleep(Duration::from_secs(5)).await;
  let answer = stale.poll_status_fresh(&vehicle.id, 300).await.expect("relogged poll");
  assert!(answer.relogged, "the stale cookie must have been detected and re-logged");
  assert_eq!(answer.status, 200, "the retried poll must be 200");
  world.finish().await;
  }
