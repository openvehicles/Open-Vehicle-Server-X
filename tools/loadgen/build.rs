// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Captures the git describe at build time, so a report written by a
//! binary run from anywhere still names the revision it was built from.

fn main()
  {
  let describe = std::process::Command::new("git")
    .args(["describe", "--always", "--dirty"])
    .output()
    .ok()
    .filter(|output| output.status.success())
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    .filter(|text| !text.is_empty())
    .unwrap_or_else(|| "unknown".to_string());
  println!("cargo:rustc-env=OVMS_LOADGEN_VERSION={describe}");
  // A new commit or a dirty tree changes the stamp.
  println!("cargo:rerun-if-changed=../../.git/HEAD");
  println!("cargo:rerun-if-changed=build.rs");
  }
