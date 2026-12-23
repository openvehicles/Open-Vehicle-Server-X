// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The development sink. Each message becomes one `<timestamp>-<n>.eml`
//! file (the full MIME message, as the SMTP relay would send it) in the
//! sink directory. Tests and development only; it never leaves the machine.
//!
//! Review S19: the sink holds live verification and reset links, so the
//! directory is created 0700 and each file 0600 (owner only), and a name
//! collision takes a new name instead of overwriting a live link.

use std::fs::OpenOptions;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use crate::MailError;

/// A sink name collision takes the next sequence number; this many tries
/// bounds the loop (a reload restarts the sequence at 0).
const SINK_NAME_RETRIES: u32 = 1024;

pub struct Sink
  {
  dir: PathBuf,
  seq: AtomicU64,
  }

impl Sink
  {
  /// Create (or adopt) the sink directory, private to the owner.
  pub fn open(dir: &Path) -> Result<Self, MailError>
    {
    std::fs::create_dir_all(dir)
      .map_err(|err| MailError::Config(format!("sink_dir {}: {err}", dir.display())))?;
    // Review S19: private to the owner even when the directory already
    // existed (the gate creates it before the server starts).
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
      .map_err(|err| MailError::Config(format!("sink_dir {}: {err}", dir.display())))?;
    Ok(Self
      {
      dir: dir.to_path_buf(),
      seq: AtomicU64::new(0),
      })
    }

  /// Write the message exactly as the relay would have sent it: the full
  /// MIME text, headers and body.
  pub fn write(&self, message: &lettre::Message) -> Result<(), MailError>
    {
    let stamp = unix_millis();
    let mut body = message.formatted();
    if !body.ends_with(b"\r\n")
      {
      body.extend_from_slice(b"\r\n");
      }
    // Review S19: `create_new` never overwrites a live link; a collision
    // (a reload restarting the sequence inside one millisecond) takes the
    // next name. The file is 0600 on the platforms that carry a mode.
    for _ in 0..SINK_NAME_RETRIES
      {
      let seq = self.seq.fetch_add(1, Ordering::Relaxed);
      let mut options = OpenOptions::new();
      options.write(true).create_new(true);
      #[cfg(unix)]
      options.mode(0o600);
      match options.open(self.dir.join(format!("{stamp}-{seq}.eml")))
        {
        Ok(mut file) =>
          {
          use std::io::Write;
          return file
            .write_all(&body)
            .map(|_| ())
            .map_err(|err| MailError::Transport(format!("sink write: {err}")));
          }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
        Err(err) => return Err(MailError::Transport(format!("sink write: {err}"))),
        }
      }
    Err(MailError::Transport("sink write: too many name collisions".to_string()))
    }
  }

/// Milliseconds since the Unix epoch, saturating at `i64::MAX`.
fn unix_millis() -> i64
  {
  use std::time::
    {
    SystemTime,
    UNIX_EPOCH,
    };
  i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_millis()).unwrap_or(0)).unwrap_or(i64::MAX)
  }

#[cfg(test)]
mod tests
  {
  #[test]
  fn stamp_is_millis()
    {
    // Just the sanity of the type: the stamp is a Unix time in millis.
    assert!(super::unix_millis() > 1_600_000_000_000);
    }
  }
