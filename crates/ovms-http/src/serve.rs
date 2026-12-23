// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One HTTP connection: header cap, header timeout, and response write timeout,
//! then the axum router.

use std::pin::Pin;
use std::sync::
  {
  Arc,
  Mutex,
  };
use std::task::
  {
  Context,
  Poll,
  };
use std::time::Duration;

use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::
  {
  TokioIo,
  TokioTimer,
  };
use tokio::io::
  {
  AsyncRead,
  AsyncWrite,
  ReadBuf,
  };
use tower::ServiceExt;

use crate::headers::HeaderLimit;
use crate::router::
  {
  App,
  ConnParts,
  };

const HYPER_MIN_BUFFER: usize = 8192;

type ReleaseHook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Holds a listener pre-auth permit until `session.hello` or the last copy drops.
/// `http::Extensions` requires `Clone + Send + Sync`, so the hook sits behind an `Arc`.
#[derive(Clone)]
pub struct PreauthGate
  {
  hook: ReleaseHook,
  }

impl PreauthGate
  {
  /// Holds one release hook: the listener permit's return, run once.
  fn hold(hook: Box<dyn FnOnce() + Send>) -> Self
    {
    Self
      {
      hook: Arc::new(Mutex::new(Some(hook))),
      }
    }

  /// Runs and forgets the release hook, if it has not run already.
  pub fn release(&self)
    {
    if let Some(hook) = self.hook.lock().expect("preauth").take()
      {
      hook();
      }
    }
  }

impl Drop for PreauthGate
  {
  /// Returns the permit when the last copy drops (the upgrade was
  /// refused and `session.hello` never released it).
  fn drop(&mut self)
    {
    if Arc::strong_count(&self.hook) == 1
      {
      self.release();
      }
    }
  }

/// Serves one connection with hyper: the header cap and read timeout, the
/// response write timeout, and the axum router. `on_first` runs once before
/// the first request's handler; for `/api/v2/ws` and `/mqtt` it is deferred
/// into a [`PreauthGate`] so the upgrade holds the listener permit.
pub async fn serve_connection<IO, F>(io: IO, app: &App, meta: Arc<ConnParts>, header_timeout: Duration, header_limit: usize, write_timeout: Duration, on_first: F) -> std::io::Result<()>
where
  IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
  F: FnOnce() + Send + 'static,
  {
  let limited = HeaderLimit::new(io, header_limit);
  let io = TokioIo::new(WriteTimeout::new(limited, write_timeout));
  let router = app.axum();
  let on_first = Arc::new(Mutex::new(Some(on_first)));
  let service = service_fn(move |request: hyper::Request<Incoming>|
    {
    let router = router.clone();
    let meta = meta.clone();
    let on_first = on_first.clone();
    async move
      {
      let mut request = request.map(axum::body::Body::new);
      let path = request.uri().path();
      let deferred = path == "/api/v2/ws" || path == "/mqtt";
      if let Some(hook) = on_first.lock().expect("first request").take()
        {
        if deferred
          {
          request.extensions_mut().insert(PreauthGate::hold(Box::new(hook)));
          }
        else
          {
          hook();
          }
        }
      request.extensions_mut().insert(meta);
      router.oneshot(request).await.map_err(|err| match err {})
      }
    });
  let buffer = header_limit.max(HYPER_MIN_BUFFER);
  let mut builder = hyper::server::conn::http1::Builder::new();
  builder
    .timer(TokioTimer::new())
    .header_read_timeout(header_timeout)
    .max_buf_size(buffer);
  builder.serve_connection(io, service).with_upgrades().await.map_err(std::io::Error::other)
  }

/// Fails a `poll_write` or `poll_flush` that stays pending for `limit`.
struct WriteTimeout<IO>
  {
  inner: IO,
  limit: Duration,
  write_wait: Option<Pin<Box<tokio::time::Sleep>>>,
  flush_wait: Option<Pin<Box<tokio::time::Sleep>>>,
  }

impl<IO> WriteTimeout<IO>
  {
  /// Wraps `io` with a `limit` on each stalled write and flush.
  fn new(inner: IO, limit: Duration) -> Self
    {
    Self
      {
      inner,
      limit,
      write_wait: None,
      flush_wait: None,
      }
    }

  /// Arms (or reuses) the deadline for one pending poll, and answers the
  /// timed-out error once it fires.
  fn arm(slot: &mut Option<Pin<Box<tokio::time::Sleep>>>, limit: Duration, cx: &mut Context<'_>) -> Poll<std::io::Result<()>>
    {
    if slot.is_none()
      {
      *slot = Some(Box::pin(tokio::time::sleep(limit)));
      }
    match slot.as_mut().expect("deadline").as_mut().poll(cx)
      {
      Poll::Ready(()) => Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "write timeout"))),
      Poll::Pending => Poll::Pending,
      }
    }
  }

impl<IO: AsyncRead + Unpin> AsyncRead for WriteTimeout<IO>
  {
  /// Requests are read through, unbounded.
  fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>>
    {
    Pin::new(&mut self.inner).poll_read(cx, buf)
    }
  }

impl<IO: AsyncWrite + Unpin> AsyncWrite for WriteTimeout<IO>
  {
  /// A write that stays pending `limit` long fails with a timeout.
  fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>>
    {
    match Pin::new(&mut self.inner).poll_write(cx, buf)
      {
      Poll::Pending =>
        {
        let limit = self.limit;
        match Self::arm(&mut self.write_wait, limit, cx)
          {
          Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
          Poll::Ready(Ok(())) => Poll::Pending,
          Poll::Pending => Poll::Pending,
          }
        }
      ready =>
        {
        self.write_wait = None;
        ready
        }
      }
    }

  /// A flush that stays pending `limit` long fails with a timeout.
  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>>
    {
    match Pin::new(&mut self.inner).poll_flush(cx)
      {
      Poll::Pending =>
        {
        let limit = self.limit;
        Self::arm(&mut self.flush_wait, limit, cx)
        }
      ready =>
        {
        self.flush_wait = None;
        ready
        }
      }
    }

  /// Shutdown passes through.
  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>>
    {
    Pin::new(&mut self.inner).poll_shutdown(cx)
    }
  }

#[cfg(test)]
mod tests
  {
  use std::pin::Pin;
  use std::task::
    {
    Context,
    Poll,
    };
  use std::time::Duration;

  use tokio::io::
    {
    AsyncRead,
    AsyncWrite,
    AsyncWriteExt,
    ReadBuf,
    };

  use super::WriteTimeout;

  /// A sink that never accepts a write, to prove the timeout fires.
  struct Stall;

  impl AsyncRead for Stall
    {
    /// Never ready.
    fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>>
      {
      Poll::Pending
      }
    }

  impl AsyncWrite for Stall
    {
    /// Never ready, so the write timeout is the only way out.
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &[u8]) -> Poll<std::io::Result<usize>>
      {
      Poll::Pending
      }

    /// Never ready.
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>>
      {
      Poll::Pending
      }

    /// Ready immediately, so the drop ends the sink cleanly.
    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>>
      {
      Poll::Ready(Ok(()))
      }
    }

  #[tokio::test]
  async fn limit_write_seconds()
    {
    let mut io = WriteTimeout::new(Stall, Duration::from_millis(50));
    let err = io.write_all(&[1, 2, 3]).await.expect_err("stalled write");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
  }
