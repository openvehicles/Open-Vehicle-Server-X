// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! After a tiny real run, neither output file contains any password from
//! the credentials file.

mod common;

use common::World;
use ovms_loadgen::
  {
  scenario::Scenario,
  setup::setup,
  };

#[tokio::test]
async fn loadgen_summary_has_no_credentials()
  {
  let world = World::start("no-credentials").await;
  let scenario_path = common::write_scenario(&world.dir, &world.dir.join("initial-admin-password"), "no-credentials", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &common::Shape
    {
    mp_modules: 1,
    mp_apps: 1,
    duration_seconds: 3,
    update_interval_seconds: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let out = world.dir.join("out");
  let (creds, _) = setup(&scenario, &state, None).await.expect("setup");

  // The load generator process itself stands in for the server pid, so
  // the sampler exercises real `ps`/`lsof` calls.
  let report = ovms_loadgen::run::run(&scenario, &state, &out, Some(std::process::id()), None).await.expect("run");

  let json_path = out.join(format!("{}-{}.json", scenario.name, report.started_at));
  let md_path = out.join(format!("{}-{}.md", scenario.name, report.started_at));
  let json = std::fs::read_to_string(&json_path).expect("json output");
  let md = std::fs::read_to_string(&md_path).expect("md output");

  let mut secrets = vec![creds.admin_password.clone()];
  secrets.extend(creds.users.iter().map(|user| user.password.clone()));
  secrets.extend(creds.vehicles.iter().map(|vehicle| vehicle.password.clone()));
  if let Some(key) = &creds.api_key
    {
    secrets.push(key.clone());
    }
  assert!(!secrets.is_empty(), "the credentials file had no secrets to check");
  for secret in &secrets
    {
    assert!(!json.contains(secret.as_str()), "the JSON output contains a credential");
    assert!(!md.contains(secret.as_str()), "the markdown output contains a credential");
    }
  assert!(report.kinds.iter().any(|kind| kind.snapshot.established >= 1), "the run established at least one client");

  // Keep the outputs for the assertion above; clean the scratch tree.
  let _ = std::fs::remove_dir_all(&out);
  world.finish().await;
  }
