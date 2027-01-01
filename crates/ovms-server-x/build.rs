// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Cargo build script: stamps the server version (`OVMS_SERVER_VERSION`,
//! SPEC §18) from git metadata and teaches cargo when a rebuild must rerun.

use std::path::PathBuf;
use std::process::Command;

/// The cargo entry point: stamp the version and register the rerun triggers.
fn main()
  {
  let version = server_version();
  println!("cargo:rustc-env=OVMS_SERVER_VERSION={version}");
  println!("cargo:rerun-if-changed=build.rs");
  println!("cargo:rerun-if-changed=Cargo.toml");
  watch_git();
  }

/// A tree copied without `.git` (a deploy by rsync) can pass the commit's
/// date and describe in `OVMS_GIT_DATE` (YYYYMMDD) and `OVMS_GIT_DESCRIBE`.
/// With neither git nor those, the date is the build date (SPEC §18).
fn server_version() -> String
  {
  println!("cargo:rerun-if-env-changed=OVMS_GIT_DATE");
  println!("cargo:rerun-if-env-changed=OVMS_GIT_DESCRIBE");
  let given = |name: &str| std::env::var(name).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty() && !text.chars().any(|ch| ch.is_control() || ch.is_whitespace()));
  let date = given("OVMS_GIT_DATE").or_else(head_yyyymmdd).unwrap_or_else(build_yyyymmdd);
  let describe = given("OVMS_GIT_DESCRIBE").or_else(git_describe).unwrap_or_else(|| "unknown".to_string());
  format!("5.0.{date}-{describe}")
  }

/// Today's UTC date, the fallback when neither git nor `OVMS_GIT_DATE` is
/// available (SPEC §18: `5.0.<build date>-unknown`).
fn build_yyyymmdd() -> String
  {
  let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_secs() as i64).unwrap_or(0);
  let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
  format!("{year:04}{month:02}{day:02}")
  }

/// The UTC commit date of `HEAD` (SPEC §18: the date part of the version is
/// the commit day, not the build day), or `None` without a usable git tree.
fn head_yyyymmdd() -> Option<String>
  {
  let output = Command::new("git")
    .args(["show", "-s", "--format=%ct", "HEAD"])
    .current_dir(repo_root()?)
    .output()
    .ok()?;
  if !output.status.success()
    {
    return None;
    }
  let text = String::from_utf8(output.stdout).ok()?;
  let secs: i64 = text.trim().parse().ok()?;
  if secs < 0
    {
    return None;
    }
  let days = secs.div_euclid(86_400);
  let (year, month, day) = civil_from_days(days);
  Some(format!("{year:04}{month:02}{day:02}"))
  }

/// `git describe` for the describe part of the version (SPEC §18), or `None`
/// without a usable git tree. `--tags`, because the checkout of a tag on a
/// GitHub runner makes a lightweight tag of an annotated one.
fn git_describe() -> Option<String>
  {
  let output = Command::new("git")
    .args(["describe", "--tags", "--match", "v[0-9]*", "--always", "--dirty"])
    .current_dir(repo_root()?)
    .output()
    .ok()?;
  if !output.status.success()
    {
    return None;
    }
  let text = String::from_utf8(output.stdout).ok()?;
  let text = text.trim();
  if text.is_empty() || text.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
    return None;
    }
  Some(text.to_string())
  }

/// The workspace root, derived from `CARGO_MANIFEST_DIR` — the directory
/// git commands run in and `.git` is looked up under.
fn repo_root() -> Option<PathBuf>
  {
  let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").ok()?);
  Some(manifest.join("../.."))
  }

/// Register `.git` (file or directory) as a rerun trigger so the stamped
/// version changes when `HEAD` moves — including the worktree case where
/// `.git` is a file pointing at the real git dir.
fn watch_git()
  {
  let Some(root) = repo_root()
  else
    {
    return;
    };
  let git = root.join(".git");
  if git.is_file()
    {
    println!("cargo:rerun-if-changed={}", git.display());
    let Ok(text) = std::fs::read_to_string(&git)
    else
      {
      return;
      };
    let Some(dir) = text.trim().strip_prefix("gitdir:")
    else
      {
      return;
      };
    let dir = PathBuf::from(dir.trim());
    let dir = if dir.is_absolute() { dir } else { root.join(dir) };
    watch_head(&dir);
    return;
    }
  if git.is_dir()
    {
    watch_head(&git);
    }
  }

/// Rerun the build script when `HEAD`, the index, or the branch ref a
/// symbolic `HEAD` points at changes.
fn watch_head(git: &std::path::Path)
  {
  let head = git.join("HEAD");
  println!("cargo:rerun-if-changed={}", head.display());
  println!("cargo:rerun-if-changed={}", git.join("index").display());
  // A new tag changes the version without moving `HEAD`.
  let tags = git.join("refs/tags");
  if tags.is_dir()
    {
    println!("cargo:rerun-if-changed={}", tags.display());
    }
  let Ok(text) = std::fs::read_to_string(&head)
  else
    {
    return;
    };
  if let Some(name) = text.trim().strip_prefix("ref: ")
    {
    println!("cargo:rerun-if-changed={}", git.join(name).display());
    }
  }

/// Days since the Unix epoch to a `(year, month, day)` civil UTC date,
/// using Howard Hinnant's `civil_from_days` algorithm (no chrono dep).
fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = if z >= 0
    {
    z
    }
  else
    {
    z - 146_096
    }
    / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
  let mut year = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10
    {
    mp + 3
    }
  else
    {
    mp - 9
    };
  if month <= 2
    {
    year += 1;
    }
  (year, month as u32, day as u32)
  }
