// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Key files and the one-time initial admin password. Mode 0600 on Unix.

use std::io::Write;
use std::path::Path;

use crate::error::AuthError;

/// Read a 32-byte key file. Any other size is refused, so a truncated or
/// wrong file cannot become a working key.
pub fn read_key(path: &Path) -> Result<[u8; 32], AuthError>
  {
  let bytes = std::fs::read(path).map_err(|err| AuthError::Invalid(format!("{}: {err}", path.display())))?;
  if bytes.len() != 32
    {
    return Err(AuthError::Invalid(format!("{}: key must be 32 bytes", path.display())));
    }
  let mut key = [0u8; 32];
  key.copy_from_slice(&bytes);
  Ok(key)
  }

/// Read the key file, or generate and write a fresh one (mode 0600) when
/// it does not exist (SPEC §9.1).
pub fn ensure_key(path: &Path) -> Result<[u8; 32], AuthError>
  {
  if path.exists()
    {
    return read_key(path);
    }
  if let Some(parent) = path.parent()
    {
    std::fs::create_dir_all(parent).map_err(|err| AuthError::Invalid(err.to_string()))?;
    }
  let key = crate::secret::random_bytes(32);
  write_new(path, &key)?;
  let mut out = [0u8; 32];
  out.copy_from_slice(&key);
  Ok(out)
  }

/// Writes the password after the admin user row exists.
///
/// A file left behind when the user row was missing is replaced. The database
/// is empty of users at the only call site, so the file cannot belong to a
/// live account.
pub fn write_initial_password(path: &Path, password: &str) -> Result<(), AuthError>
  {
  if path.exists()
    {
    std::fs::remove_file(path).map_err(|err| AuthError::Invalid(format!("{}: {err}", path.display())))?;
    }
  let mut bytes = password.as_bytes().to_vec();
  bytes.push(b'\n');
  write_new(path, &bytes)?;
  tracing::info!(target: "auth", "initial admin password written to {}", path.display());
  Ok(())
  }

/// Create the file exclusively (no follow-and-truncate of an existing
/// path), mode 0600 on Unix, and write the bytes.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), AuthError>
  {
  let mut options = std::fs::OpenOptions::new();
  options.write(true).create_new(true);
  #[cfg(unix)]
  {
  use std::os::unix::fs::OpenOptionsExt;
  options.mode(0o600);
  }
  let mut file = options.open(path).map_err(|err| AuthError::Invalid(format!("{}: {err}", path.display())))?;
  file.write_all(bytes).map_err(|err| AuthError::Invalid(err.to_string()))?;
  Ok(())
  }
