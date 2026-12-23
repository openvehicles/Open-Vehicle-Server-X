// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! A stream that replays bytes already read, then the underlying IO.
//!
//! Round 6 hands `GET /apiv2` to hyper by replaying the first line and any
//! bytes read past it. Writes go straight to the inner stream.

use std::io::
  {
  self,
  Cursor,
  };
use std::pin::Pin;
use std::task::
  {
  Context,
  Poll,
  };

use tokio::io::
  {
  AsyncRead,
  AsyncWrite,
  ReadBuf,
  };

pub struct PrefixedIo<IO>
  {
  prefix: Cursor<Vec<u8>>,
  io: IO,
  }

impl<IO> PrefixedIo<IO>
  {
  /// Wrap `io` so reads replay `prefix` first.
  pub fn new(prefix: Vec<u8>, io: IO) -> Self
    {
    Self
      {
      prefix: Cursor::new(prefix),
      io,
      }
    }

  /// The replay bytes not yet read.
  pub fn prefix(&self) -> &[u8]
    {
    let pos = self.prefix.position() as usize;
    &self.prefix.get_ref()[pos..]
    }

  /// The still-unread prefix bytes and the inner stream, for a handover that
  /// re-wraps both.
  pub fn into_inner(self) -> (Vec<u8>, IO)
    {
    let pos = self.prefix.position() as usize;
    let mut prefix = self.prefix.into_inner();
    prefix.drain(..pos.min(prefix.len()));
    (prefix, self.io)
    }
  }

impl<IO: Unpin> AsyncRead for PrefixedIo<IO>
where
  IO: AsyncRead,
  {
  /// The prefix until it is spent, then the inner stream.
  fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>>
    {
    let me = self.get_mut();
    let pending = me.prefix.get_ref().len() as u64 - me.prefix.position();
    if pending > 0
      {
      let dest = buf.initialize_unfilled();
      let n = io::Read::read(&mut me.prefix, dest)?;
      buf.advance(n);
      return Poll::Ready(Ok(()));
      }
    Pin::new(&mut me.io).poll_read(cx, buf)
    }
  }

impl<IO: Unpin> AsyncWrite for PrefixedIo<IO>
where
  IO: AsyncWrite,
  {
  /// Writes pass straight through to the inner stream.
  fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>
    {
    Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

  /// Pass the flush on to the inner stream.
  fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

  /// Pass the shutdown on to the inner stream.
  fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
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

  use super::PrefixedIo;

  #[tokio::test]
  async fn replay_then_inner_and_writes_pass_through()
    {
    let (client, mut server) = duplex(64);
    let mut io = PrefixedIo::new(b"GET /apiv2 HTTP/1.1\r\n".to_vec(), client);
    let mut buf = [0u8; 4];
    io.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"GET ");
    server.write_all(b"TAIL").await.unwrap();
    let mut rest = vec![0u8; b"/apiv2 HTTP/1.1\r\nTAIL".len()];
    io.read_exact(&mut rest).await.unwrap();
    assert_eq!(rest, b"/apiv2 HTTP/1.1\r\nTAIL");
    let mut io = PrefixedIo::new(Vec::new(), io);
    io.write_all(b"out").await.unwrap();
    let mut got = [0u8; 3];
    server.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"out");
    }
  }
