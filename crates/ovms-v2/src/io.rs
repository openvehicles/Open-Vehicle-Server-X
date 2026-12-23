// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Socket writes with a deadline. MP uses this now; the WebSocket path uses the same helper.

use std::time::Duration;

use tokio::io::
  {
  AsyncWrite,
  AsyncWriteExt,
  };

/// Write every byte of `bytes` or fail with `TimedOut` after `wait`, so a
/// stalled peer cannot pin a session task forever.
pub async fn write_all_timeout<W>(io: &mut W, bytes: &[u8], wait: Duration) -> std::io::Result<()>
where
  W: AsyncWrite + Unpin,
  {
  match tokio::time::timeout(wait, io.write_all(bytes)).await
    {
    Ok(result) => result,
    Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "write timeout")),
    }
  }

#[cfg(test)]
mod tests
  {
  use std::time::Duration;

  use tokio::io::duplex;

  use super::write_all_timeout;

  #[tokio::test]
  async fn limit_write_seconds()
    {
    let (mut writer, _reader) = duplex(16);
    let bytes = vec![0u8; 65_536];
    let err = write_all_timeout(&mut writer, &bytes, Duration::from_millis(200)).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
  }
