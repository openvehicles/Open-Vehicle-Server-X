// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Builds `web/dist` when the UI sources are newer than the embed.
//! `OVMS_SKIP_WEB_BUILD=1` leaves a placeholder page instead of running npm.

use std::path::
  {
  Path,
  PathBuf,
  };
use std::process::Command;
use std::time::SystemTime;

/// The cargo build script: registers the `web/` rerun rules and, unless
/// `OVMS_SKIP_WEB_BUILD=1`, runs `npm ci` + `npm run build` when `dist` is
/// stale, so `rust-embed` picks up a fresh UI bundle.
fn main()
  {
  let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest"));
  let web = manifest.join("../../web");
  // The UI imports the standard-metric names file from outside `web/`
  // (docs/api/metrics.json, SPEC §33.10); a regeneration must rebuild it.
  let metric_names = manifest.join("../../docs/api/metrics.json");
  println!("cargo:rerun-if-changed={}", metric_names.display());
  println!("cargo:rerun-if-env-changed=OVMS_SKIP_WEB_BUILD");
  for relative in
    [
    "src",
    "public",
    "index.html",
    "package.json",
    "package-lock.json",
    "vite.config.ts",
    "vitest.config.ts",
    "tsconfig.json",
    "tsconfig.app.json",
    "tsconfig.node.json",
    "components.json",
    ]
    {
    println!("cargo:rerun-if-changed={}", web.join(relative).display());
    }
  let dist = web.join("dist");
  let index = dist.join("index.html");
  if std::env::var("OVMS_SKIP_WEB_BUILD").ok().as_deref() == Some("1")
    {
    if !index.exists()
      {
      std::fs::create_dir_all(&dist).expect("dist");
      std::fs::write(&index, "<!doctype html><title>OVMS</title><p>UI build skipped.</p>\n").expect("placeholder");
      }
    return;
    }
  // A placeholder left by an earlier OVMS_SKIP_WEB_BUILD=1 build is never
  // shipped: it is newer than the sources, so the age test alone keeps it.
  let placeholder = std::fs::read_to_string(&index).map(|text| text.contains("UI build skipped.")).unwrap_or(false);
  println!("cargo:rerun-if-changed={}", index.display());
  if placeholder || stale(&web, &index) || stale_file(&metric_names, &index)
    {
    let install = Command::new("npm").arg("ci").current_dir(&web).status().expect("npm ci");
    if !install.success()
      {
      panic!("npm ci failed");
      }
    let build = Command::new("npm").args(["run", "build"]).current_dir(&web).status().expect("npm run build");
    if !build.success()
      {
      panic!("npm run build failed");
      }
    }
  }

/// Whether any UI source or config file is newer than the built `index.html`
/// (or the build is missing entirely).
fn stale(web: &Path, index: &Path) -> bool
  {
  let Ok(built) = mtime(index)
  else
    {
    return true;
    };
  let mut pending = vec![web.join("src"), web.join("public"), web.join("index.html")];
  for name in ["package.json", "package-lock.json", "vite.config.ts", "tsconfig.json", "tsconfig.app.json", "tsconfig.node.json", "components.json"]
    {
    pending.push(web.join(name));
    }
  while let Some(path) = pending.pop()
    {
    if path.is_dir()
      {
      if let Ok(entries) = std::fs::read_dir(&path)
        {
        for entry in entries.flatten()
          {
          pending.push(entry.path());
          }
        }
      continue;
      }
    if mtime(&path).is_ok_and(|when| when > built)
      {
      return true;
      }
    }
  false
  }

/// Whether one file outside the UI tree is newer than the built
/// `index.html`; a missing build is stale too.
fn stale_file(path: &Path, index: &Path) -> bool
  {
  let Ok(built) = mtime(index)
  else
    {
    return true;
    };
  mtime(path).is_ok_and(|when| when > built)
  }

/// The file's last modification time.
fn mtime(path: &Path) -> Result<SystemTime, std::io::Error>
  {
  std::fs::metadata(path)?.modified()
  }
