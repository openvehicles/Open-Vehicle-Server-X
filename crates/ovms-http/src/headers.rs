// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Count request-header bytes before the header block ends.

use std::io;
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

pub struct HeaderLimit<IO>
  {
  io: IO,
  cap: usize,
  counted: usize,
  /// Stays true after the first header block. Later requests on a keep-alive
  /// connection are bounded by hyper's `max_buf_size`, which equals `cap`.
  done: bool,
  tail: Vec<u8>,
  }

impl<IO> HeaderLimit<IO>
  {
  /// Wraps `io`, counting header bytes up to `cap` (SPEC §14
  /// `http_header_bytes`).
  pub fn new(io: IO, cap: usize) -> Self
    {
    Self
      {
      io,
      cap,
      counted: 0,
      done: false,
      tail: Vec::new(),
      }
    }
  }

impl<IO: AsyncRead + Unpin> AsyncRead for HeaderLimit<IO>
  {
  /// Passes reads through while counting the bytes of the first header
  /// block; past the cap, or a block that ends beyond it, the read fails.
  fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>>
    {
    let me = self.get_mut();
    if me.done
      {
      return Pin::new(&mut me.io).poll_read(cx, buf);
      }
    let before = buf.filled().len();
    match Pin::new(&mut me.io).poll_read(cx, buf)
      {
      Poll::Pending => return Poll::Pending,
      Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
      Poll::Ready(Ok(())) =>
        {
        }
      }
    let new = &buf.filled()[before..];
    if new.is_empty()
      {
      return Poll::Ready(Ok(()));
      }
    let mut window = std::mem::take(&mut me.tail);
    window.extend_from_slice(new);
    if let Some(end) = header_end(&window)
      {
      let previous = window.len() - new.len();
      let in_this_read = end.saturating_sub(previous);
      if me.counted.saturating_add(in_this_read) > me.cap
        {
        return Poll::Ready(Err(too_large()));
        }
      me.done = true;
      me.tail.clear();
      return Poll::Ready(Ok(()));
      }
    me.counted = me.counted.saturating_add(new.len());
    if me.counted > me.cap
      {
      return Poll::Ready(Err(too_large()));
      }
    let keep = window.len().min(3);
    me.tail = window[window.len() - keep..].to_vec();
    Poll::Ready(Ok(()))
    }
  }

impl<IO: AsyncWrite + Unpin> AsyncWrite for HeaderLimit<IO>
  {
  /// Responses are written through unchanged.
  fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>
    {
    Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

  /// Flushes pass through unchanged.
  fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

  /// Shutdown passes through, ending the connection cleanly.
  fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
  }

/// The byte index just past the `\r\n\r\n` that ends a header block.
fn header_end(buf: &[u8]) -> Option<usize>
  {
  buf.windows(4).position(|window| window == b"\r\n\r\n").map(|pos| pos + 4)
  }

/// The read error a header block over the cap produces.
fn too_large() -> io::Error
  {
  io::Error::new(io::ErrorKind::InvalidData, "http header block exceeds http_header_bytes")
  }
