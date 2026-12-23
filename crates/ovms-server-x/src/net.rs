// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The accepted stream, before and after a replayed prefix and TLS.
//!
//! `Replay` is the prefix left after PROXY parsing, or any bytes a later
//! round needs to hand to another protocol. MQTT will take this same `Io`.

use std::io;
use std::pin::Pin;
use std::task::
  {
  Context,
  Poll,
  };

use ovms_core::PrefixedIo;
use tokio::io::
  {
  AsyncRead,
  AsyncWrite,
  ReadBuf,
  };
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;

/// One accepted connection, in whatever shape the accept path left it:
/// plain TCP, TCP with a replayed prefix (the bytes read while looking for
/// a PROXY header), TLS, or TLS over a replayed prefix.
pub enum Io
  {
  Tcp(TcpStream),
  Replay(PrefixedIo<TcpStream>),
  Tls(TlsStream<TcpStream>),
  TlsReplay(TlsStream<PrefixedIo<TcpStream>>),
  }

impl AsyncRead for Io
  {
  /// Reads from the inner stream, whichever shape it takes.
  fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>>
    {
    match self.get_mut()
      {
      Io::Tcp(io) => Pin::new(io).poll_read(cx, buf),
      Io::Replay(io) => Pin::new(io).poll_read(cx, buf),
      Io::Tls(io) => Pin::new(io).poll_read(cx, buf),
      Io::TlsReplay(io) => Pin::new(io).poll_read(cx, buf),
      }
    }
  }

impl AsyncWrite for Io
  {
  /// Writes to the inner stream.
  fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>
    {
    match self.get_mut()
      {
      Io::Tcp(io) => Pin::new(io).poll_write(cx, buf),
      Io::Replay(io) => Pin::new(io).poll_write(cx, buf),
      Io::Tls(io) => Pin::new(io).poll_write(cx, buf),
      Io::TlsReplay(io) => Pin::new(io).poll_write(cx, buf),
      }
    }

  /// Flushes the inner stream.
  fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    match self.get_mut()
      {
      Io::Tcp(io) => Pin::new(io).poll_flush(cx),
      Io::Replay(io) => Pin::new(io).poll_flush(cx),
      Io::Tls(io) => Pin::new(io).poll_flush(cx),
      Io::TlsReplay(io) => Pin::new(io).poll_flush(cx),
      }
    }

  /// Shuts the inner stream down.
  fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    {
    match self.get_mut()
      {
      Io::Tcp(io) => Pin::new(io).poll_shutdown(cx),
      Io::Replay(io) => Pin::new(io).poll_shutdown(cx),
      Io::Tls(io) => Pin::new(io).poll_shutdown(cx),
      Io::TlsReplay(io) => Pin::new(io).poll_shutdown(cx),
      }
    }
  }
