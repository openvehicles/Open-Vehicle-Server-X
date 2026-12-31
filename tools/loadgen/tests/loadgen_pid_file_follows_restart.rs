// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The sampler follows a PID file that is rewritten mid-run: two live
//! segments are reported, and a PID that briefly names a dead process is
//! a counted sample error, never a panic. The sampler reads `ps`, so the
//! test is for Unix.
#![cfg(unix)]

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
use std::
  {
  process::
    {
    Child,
    Command,
    },
  time::Duration,
  };

#[tokio::test]
async fn loadgen_pid_file_follows_restart()
  {
  let world = World::start("pid-file").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "pid-file", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mp_modules: 1,
    duration_seconds: 17,
    update_interval_seconds: 5,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let state = world.dir.join("state");
  let out = world.dir.join("out");
  let (_, _) = setup(&scenario, &state, None).await.expect("setup");

  // Three PIDs: a live one, a dead one, and a live one again. The
  // sampler samples every 5 s, so the dead window is made to span a tick.
  let mut first = spawn_sleeper();
  let mut dead = Command::new("true").spawn().expect("dead child");
  // Reap, so the PID is truly gone and not a zombie `ps` still lists.
  let _ = dead.wait();
  let pid_file = world.dir.join("server.pid");
  std::fs::write(&pid_file, first.id().to_string()).expect("pid file");
  let runner = tokio::spawn(
    {
    let scenario = scenario.clone();
    let state = state.clone();
    let out = out.clone();
    let pid_file = pid_file.clone();
    async move
      {
      ovms_loadgen::run::run(&scenario, &state, &out, None, Some(pid_file)).await
      }
    });
  tokio::time::sleep(Duration::from_secs(6)).await;
  std::fs::write(&pid_file, dead.id().to_string()).expect("dead pid");
  tokio::time::sleep(Duration::from_secs(5)).await;
  let mut second = spawn_sleeper();
  std::fs::write(&pid_file, second.id().to_string()).expect("second pid");
  let report = runner.await.expect("run task").expect("run");

  assert_eq!(report.server.segments.len(), 2, "two live segments: {:?}", report.server.segments);
  assert_eq!(report.server.segments[0].pid, Some(first.id()), "the first segment is the first PID");
  assert_eq!(report.server.segments[1].pid, Some(second.id()), "the last segment is the rewritten PID");
  assert!(report.server.sample_errors.iter().any(|error| error.contains(&format!("ps -p {}", dead.id()))), "the dead PID was a sample error: {:?}", report.server.sample_errors);
  first.kill().expect("kill first");
  let _ = first.wait();
  second.kill().expect("kill second");
  let _ = second.wait();
  let _ = dead.wait();
  world.finish().await;
  }

fn spawn_sleeper() -> Child
  {
  Command::new("sleep").arg("60").spawn().expect("sleeper")
  }
