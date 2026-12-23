// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Codec and handshake failures. A bad digest is never reported as a frame error.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V2Error
  {
  BadFrame,
  TooLong,
  ShortToken,
  BadDigest,
  /// SPEC §30 D3: the plaintext encoder refuses a payload with CR or LF,
  /// so no relay path can split a line into forged lines.
  Crlf,
  Replay,
  }

impl std::fmt::Display for V2Error
  {
  /// Short human-readable text for logs and protocol error replies.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::BadFrame => write!(formatter, "bad frame"),
      Self::TooLong => write!(formatter, "line too long"),
      Self::ShortToken => write!(formatter, "client token too short"),
      Self::BadDigest => write!(formatter, "bad digest"),
      Self::Crlf => write!(formatter, "payload holds CR or LF"),
      Self::Replay => write!(formatter, "replayed client token"),
      }
    }
  }
