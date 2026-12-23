// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Read one MP first line, keeping the bytes so a later round can replay them.

use std::time::Duration;

use ovms_core::
  {
  escape_peer_text,
  PrefixedIo,
  };
use tokio::io::
  {
  AsyncRead,
  AsyncReadExt,
  };
use tokio::time::
  {
  timeout_at,
  Instant,
  };

/// The first line that was read, plus the connection with everything read
/// past the line still queued in front of it.
pub struct FirstLine<IO>
  {
  pub line: Vec<u8>,
  pub rest: PrefixedIo<IO>,
  }

/// Why the first line never arrived: the client timed out, sent too much
/// before the newline, hung up, or the socket failed.
#[derive(Debug)]
pub enum LineError
  {
  Timeout,
  TooLong,
  Eof,
  Io(std::io::Error),
  }

impl<IO> FirstLine<IO>
  {
  /// Put the first line back in front of anything read past it.
  /// Round 6 passes this to hyper for `GET /apiv2`.
  pub fn replay(self) -> PrefixedIo<IO>
    {
    let (extra, io) = self.rest.into_inner();
    let mut prefix = self.line;
    prefix.push(b'\n');
    prefix.extend_from_slice(&extra);
    PrefixedIo::new(prefix, io)
    }
  }

/// Read up to `max` bytes until the first `\n`, within `wait`. Bytes read
/// past the line stay queued in `rest`, so the caller can replay them.
pub async fn read_first_line<IO>(mut io: IO, max: usize, wait: Duration) -> Result<FirstLine<IO>, LineError>
where
  IO: AsyncRead + Unpin,
  {
  let mut buf = Vec::new();
  let deadline = Instant::now() + wait;
  loop
    {
    if let Some(pos) = buf.iter().position(|byte| *byte == b'\n')
      {
      if pos > max
        {
        return Err(LineError::TooLong);
        }
      let extra = buf.split_off(pos + 1);
      buf.pop();
      return Ok(FirstLine
        {
        line: buf,
        rest: PrefixedIo::new(extra, io),
        });
      }
    if buf.len() > max
      {
      return Err(LineError::TooLong);
      }
    let mut tmp = [0u8; 512];
    let n = match timeout_at(deadline, io.read(&mut tmp)).await
      {
      Ok(Ok(0)) => return Err(LineError::Eof),
      Ok(Ok(n)) => n,
      Ok(Err(err)) => return Err(LineError::Io(err)),
      Err(_) => return Err(LineError::Timeout),
      };
    buf.extend_from_slice(&tmp[..n]);
    }
  }

/// The one-word kind of an MP first line, as the log line reports it.
pub fn classify(line: &str) -> &'static str
  {
  ovms_v2::classify(line).label()
  }

/// The log line for a first line: `MP-A`/`MP-B`/`MP-C` lines carry
/// credentials, so only their kind is logged; anything else is escaped
/// verbatim.
pub fn log_text(line: &[u8]) -> String
  {
  let text = String::from_utf8_lossy(line);
  let text = text.trim_end_matches(['\r', '\n']);
  let kind = classify(text);
  if text.starts_with("MP-C") || text.starts_with("MP-A") || text.starts_with("MP-B")
    {
    format!("mp first line {kind} (credentials redacted)")
    }
  else
    {
    format!("mp first line {}", escape_peer_text(text))
    }
  }

#[cfg(test)]
mod tests
  {
  use tokio::io::
    {
    AsyncReadExt,
    AsyncWriteExt,
    duplex,
    };

  use super::
    {
    read_first_line,
    FirstLine,
    };

  #[tokio::test]
  async fn replay_includes_the_line_and_the_overread()
    {
    let (client, mut server) = duplex(64);
    server.write_all(b"GET /apiv2 HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    let head = read_first_line(client, 1024, std::time::Duration::from_secs(1)).await.unwrap();
    assert_eq!(head.line, b"GET /apiv2 HTTP/1.1\r");
    let mut replay = head.replay();
    let mut buf = vec![0u8; b"GET /apiv2 HTTP/1.1\r\nHost: x\r\n".len()];
    replay.read_exact(&mut buf).await.unwrap();
    assert_eq!(buf, b"GET /apiv2 HTTP/1.1\r\nHost: x\r\n");
    }

  #[test]
  fn replay_is_public_for_the_next_round()
    {
    /// Compile-time check that `replay` is visible to the next round.
    fn assert_replay<IO>(head: FirstLine<IO>) -> ovms_core::PrefixedIo<IO>
      {
      head.replay()
      }
    let _ = assert_replay::<std::io::Cursor<Vec<u8>>>;
    }
  }
