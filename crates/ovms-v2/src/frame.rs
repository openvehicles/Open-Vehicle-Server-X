// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Line framing.
//!
//! Firmware ends the hello with CRLF (`ovms_server_v2.cpp:1117`). Perl writes
//! every MP line plus CRLF (`ApiV2.pm:835`, `:862`). AnyEvent::Handle's line
//! reader uses `qr|\015?\012|` and strips it (`Handle.pm` around the `push_read
//! (line =>` default). A bare CR is not a line ending. Scheme 0 is
//! base64(RC4("MP-0 " + code + data)) and the CRLF stays outside the ciphertext
//! (`ApiV2.pm:849-862`). Scheme 1 is the code and data, and the reader puts
//! `MP-0 ` back in front (`ApiV2.pm:434-437`).

use crate::crypto::
  {
  Rc4,
  SessionKey,
  b64_decode,
  b64_encode,
  session_key,
  };
use crate::error::V2Error;

pub const MAX_LINE: usize = 65536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstKind
  {
  Module,
  App,
  Batch,
  AppPlain,
  WebSocket,
  Unsupported,
  }

impl FirstKind
  {
  /// The log label for the connection's first-line kind.
  pub fn label(self) -> &'static str
    {
    match self
      {
      Self::Module => "mp-c",
      Self::App => "mp-a-0",
      Self::Batch => "mp-b",
      Self::AppPlain => "mp-a-1",
      Self::WebSocket => "mp-ws",
      Self::Unsupported => "unsupported",
      }
    }
  }

/// First-line kind. `AP-C`, `MP-S`, `MP-B 1`, and anything else are [`FirstKind::Unsupported`].
pub fn classify(line: &str) -> FirstKind
  {
  let line = line.trim_end_matches(['\r', '\n']).trim();
  if is_websocket(line)
    {
    return FirstKind::WebSocket;
    }
  let mut parts = line.split_whitespace();
  let head = parts.next().unwrap_or("");
  let scheme = parts.next().unwrap_or("");
  match (head, scheme)
    {
    ("MP-C", "0") => FirstKind::Module,
    ("MP-A", "0") => FirstKind::App,
    ("MP-B", "0") => FirstKind::Batch,
    ("MP-A", "1") => FirstKind::AppPlain,
    _ => FirstKind::Unsupported,
    }
  }

/// A plaintext `GET /apiv2 HTTP/1.x` request line — the MQTT-over-WebSocket
/// upgrade arriving on the MP ports (SPEC §5).
fn is_websocket(line: &str) -> bool
  {
  let mut parts = line.split_whitespace();
  let method = parts.next();
  let path = parts.next();
  let version = parts.next();
  method == Some("GET") && matches!(path, Some("/apiv2" | "/apiv2/")) && version.is_some_and(|item| item.starts_with("HTTP/")) && parts.next().is_none()
  }

/// Whether the traffic on this channel is RC4-wrapped or plaintext.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme
  {
  Encrypted,
  Plain,
  }

/// The parsed first line of an encrypted (`MP-0`-scheme) connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello
  {
  pub kind: FirstKind,
  pub token: String,
  pub digest: String,
  pub vehicle_id: String,
  pub extra: String,
  }

/// `MP-C 0`, `MP-A 0`, or `MP-B 0`. The vehicle id is uppercased (`ApiV2.pm:301`).
pub fn parse_scheme0(line: &str) -> Result<ClientHello, V2Error>
  {
  let line = line.trim_end_matches(['\r', '\n']);
  let kind = classify(line);
  if !matches!(kind, FirstKind::Module | FirstKind::App | FirstKind::Batch)
    {
    return Err(V2Error::BadFrame);
    }
  let mut parts = line.split_whitespace();
  let _head = parts.next();
  let _scheme = parts.next();
  let token = parts.next().ok_or(V2Error::BadFrame)?.to_string();
  let digest = parts.next().ok_or(V2Error::BadFrame)?.to_string();
  let vehicle_id = parts.next().ok_or(V2Error::BadFrame)?.to_ascii_uppercase();
  let extra = parts.collect::<Vec<_>>().join(" ");
  Ok(ClientHello
    {
    kind,
    token,
    digest,
    vehicle_id,
    extra,
    })
  }

/// One decoded MP message: its one-letter code and raw payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame
  {
  pub code: u8,
  pub payload: Vec<u8>,
  }

/// Incremental line reassembler over CRLF/LF-terminated MP lines.
pub struct LineBuffer
  {
  pending: Vec<u8>,
  /// Leading bytes of `pending` already scanned for `\n`, so a slow drip of
  /// small chunks cannot rescan the buffer on every push.
  scanned: usize,
  max: usize,
  /// Test-only counter of bytes scanned or moved by `push`, so a regression
  /// test can assert a linear bound instead of timing.
  #[cfg(test)]
  scanned_total: u64,
  }

impl LineBuffer
  {
  /// A buffer with the default 64 KiB line limit.
  pub fn new() -> Self
    {
    Self::with_max(MAX_LINE)
    }

  /// A buffer that rejects any line longer than `max` bytes.
  pub fn with_max(max: usize) -> Self
    {
    Self
      {
      pending: Vec::new(),
      scanned: 0,
      max,
      #[cfg(test)]
      scanned_total: 0,
      }
    }

  /// Complete lines, without CR or LF. Content longer than `max` is [`V2Error::TooLong`].
  pub fn push(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, V2Error>
    {
    self.pending.extend_from_slice(data);
    #[cfg(test)]
      {
      self.scanned_total += (self.pending.len() - self.scanned) as u64;
      }
    let mut lines = Vec::new();
    let mut take_from = 0;
    let mut scan_from = self.scanned;
    while let Some(offset) = self.pending[scan_from..].iter().position(|byte| *byte == b'\n')
      {
      let index = scan_from + offset;
      scan_from = index + 1;
      if index > self.max
        {
        self.pending.clear();
        self.scanned = 0;
        return Err(V2Error::TooLong);
        }
      #[cfg(test)]
        {
        self.scanned_total += (index - take_from) as u64;
        }
      let mut line: Vec<u8> = self.pending[take_from..index].to_vec();
      if line.last() == Some(&b'\r')
        {
        line.pop();
        }
      take_from = index + 1;
      lines.push(line);
      }
    if take_from > 0
      {
      #[cfg(test)]
        {
        self.scanned_total += (self.pending.len() - take_from) as u64;
        }
      self.pending.drain(..take_from);
      }
    self.scanned = self.pending.len();
    if self.pending.len() > self.max
      {
      self.pending.clear();
      self.scanned = 0;
      return Err(V2Error::TooLong);
      }
    Ok(lines)
    }
  }

impl Default for LineBuffer
  {
  /// A buffer with the default line limit.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// Transmit and receive ciphers. Each discards 1024 keystream bytes at open.
pub struct Channel
  {
  scheme: Scheme,
  tx: Option<Rc4>,
  rx: Option<Rc4>,
  }

impl Channel
  {
  /// A channel encrypted with the session key derived from the tokens.
  pub fn encrypted(password: &str, server_token: &str, client_token: &str) -> Result<Self, V2Error>
    {
    let key = session_key(password, server_token, client_token)?;
    Self::from_key(&key)
    }

  /// A channel from an already-derived session key (batch connections
  /// reuse the key the server chose for the module hello).
  pub fn from_key(key: &SessionKey) -> Result<Self, V2Error>
    {
    let mut tx = Rc4::new(key.as_bytes())?;
    let mut rx = Rc4::new(key.as_bytes())?;
    tx.prime();
    rx.prime();
    Ok(Self
      {
      scheme: Scheme::Encrypted,
      tx: Some(tx),
      rx: Some(rx),
      })
    }

  /// A channel with no encryption, for `MP-A 1` plaintext apps.
  pub fn plain() -> Self
    {
    Self
      {
      scheme: Scheme::Plain,
      tx: None,
      rx: None,
      }
    }

  /// Encode a message as a complete wire line, CRLF included.
  pub fn encode(&mut self, code: u8, payload: &[u8]) -> Result<Vec<u8>, V2Error>
    {
    let mut line = self.encode_body(code, payload)?;
    line.extend_from_slice(b"\r\n");
    Ok(line)
    }

  /// Encode a message without the trailing CRLF — for writers that batch
  /// the line ending separately.
  pub fn encode_body(&mut self, code: u8, payload: &[u8]) -> Result<Vec<u8>, V2Error>
    {
    match self.scheme
      {
      Scheme::Plain =>
        {
        // SPEC §30 D3: the plaintext encoder never sends a payload with CR
        // or LF, whatever its source, so no relay path can split a line
        // into forged lines in another user's session. The caller drops
        // the one line and logs one rate-limited WARN; the session stays
        // up. The RC4 scheme is untouched.
        if payload.contains(&b'\r') || payload.contains(&b'\n')
          {
          return Err(V2Error::Crlf);
          }
        let mut line = Vec::with_capacity(payload.len() + 1);
        line.push(code);
        line.extend_from_slice(payload);
        Ok(line)
        }
      Scheme::Encrypted =>
        {
        let mut plain = Vec::with_capacity(payload.len() + 6);
        plain.extend_from_slice(b"MP-0 ");
        plain.push(code);
        plain.extend_from_slice(payload);
        let tx = self.tx.as_mut().ok_or(V2Error::BadFrame)?;
        tx.crypt(&mut plain);
        Ok(b64_encode(&plain).into_bytes())
        }
      }
    }

  /// Decode one wire line (CRLF optional) back into code and payload.
  pub fn decode(&mut self, line: &[u8]) -> Result<Frame, V2Error>
    {
    let line = trim_line(line);
    match self.scheme
      {
      Scheme::Plain =>
        {
        let code = *line.first().ok_or(V2Error::BadFrame)?;
        Ok(Frame
          {
          code,
          payload: line[1..].to_vec(),
          })
        }
      Scheme::Encrypted =>
        {
        let mut plain = b64_decode(line)?;
        let rx = self.rx.as_mut().ok_or(V2Error::BadFrame)?;
        rx.crypt(&mut plain);
        if plain.len() < 6 || &plain[..5] != b"MP-0 "
          {
          return Err(V2Error::BadFrame);
          }
        Ok(Frame
          {
          code: plain[5],
          payload: plain[6..].to_vec(),
          })
        }
      }
    }
  }

/// Strip any trailing CR/LF bytes a reader may have left on the line.
fn trim_line(line: &[u8]) -> &[u8]
  {
  let mut end = line.len();
  while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r')
    {
    end -= 1;
    }
  &line[..end]
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn classify_covers_every_first_line()
    {
    assert_eq!(classify("MP-C 0 tok digest DEMO\r\n"), FirstKind::Module);
    assert_eq!(classify("MP-A 0 tok digest DEMO extra"), FirstKind::App);
    assert_eq!(classify("MP-B 0 tok digest DEMO"), FirstKind::Batch);
    assert_eq!(classify("MP-A 1 demo secret DEMO"), FirstKind::AppPlain);
    assert_eq!(classify("GET /apiv2 HTTP/1.1\r"), FirstKind::WebSocket);
    assert_eq!(classify("GET /apiv2/ HTTP/1.0"), FirstKind::WebSocket);
    assert_eq!(classify("AP-C 0 secret"), FirstKind::Unsupported);
    assert_eq!(classify("MP-S 0 tok digest"), FirstKind::Unsupported);
    assert_eq!(classify("MP-B 1 demo secret DEMO"), FirstKind::Unsupported);
    assert_eq!(classify("MP-C 1 x"), FirstKind::Unsupported);
    assert_eq!(classify("HELLO"), FirstKind::Unsupported);
    }

  #[test]
  fn crlf_and_lf_both_end_a_line()
    {
    let mut buffer = LineBuffer::new();
    let lines = buffer.push(b"MP-C 0 a b DEMO\r\nGET").expect("push");
    assert_eq!(lines, vec![b"MP-C 0 a b DEMO".to_vec()]);
    let lines = buffer.push(b" /apiv2 HTTP/1.1\n").expect("rest");
    assert_eq!(lines, vec![b"GET /apiv2 HTTP/1.1".to_vec()]);
    }

  #[test]
  fn limit_mp_line_bytes()
    {
    let mut buffer = LineBuffer::with_max(8);
    let err = buffer.push(b"012345678\n").expect_err("over");
    assert_eq!(err, V2Error::TooLong);
    let mut buffer = LineBuffer::with_max(8);
    let lines = buffer.push(b"01234567\n").expect("exact");
    assert_eq!(lines[0], b"01234567");
    }

  /// A slow drip of one-byte pushes must produce exactly what one push of the
  /// whole stream produces, and must not rescan the buffer on every push.
  #[test]
  fn drip_feed_matches_one_push()
    {
    let stream = b"MP-C 0 tok digest DEMO\r\nsecond\r\npartial".to_vec();
    let mut dripped = LineBuffer::new();
    for byte in &stream
      {
      dripped.push(std::slice::from_ref(byte)).expect("drip");
      }
    let mut whole = LineBuffer::new();
    assert_eq!(whole.push(&stream).expect("whole"), vec![b"MP-C 0 tok digest DEMO".to_vec(), b"second".to_vec()]);
    assert_eq!(dripped.push(&stream).expect("tail"), whole.push(&stream).expect("tail"));
    assert_eq!(dripped.push(b"more\n").expect("done"), vec![b"partialmore".to_vec()]);
    assert_eq!(whole.push(b"more\n").expect("done"), vec![b"partialmore".to_vec()]);
    }

  /// R1-9: the scan-offset fix must actually hold. A drip of one-byte pushes
  /// with no newline may scan each byte at most twice (once when it lands,
  /// once when the scan resumes past it).
  #[test]
  fn line_buffer_scans_each_byte_once()
    {
    let mut buffer = LineBuffer::new();
    let chunk = vec![b'x'; 64 * 1024];
    for byte in &chunk
      {
      buffer.push(std::slice::from_ref(byte)).expect("drip");
      }
    assert!(
      buffer.scanned_total <= 2 * chunk.len() as u64,
      "scanned {} bytes for {} pushed",
      buffer.scanned_total,
      chunk.len()
      );
    }

  /// R1-10: one push carrying many lines must take them by offset and compact
  /// once, not drain from the front once per line.
  #[test]
  fn line_buffer_many_lines_per_push_linear()
    {
    let mut buffer = LineBuffer::new();
    let lines = buffer.push(b"a\nb\n").expect("push");
    assert_eq!(lines, vec![b"a".to_vec(), b"b".to_vec()]);
    let lines = buffer.push(b"partial").expect("push");
    assert!(lines.is_empty());
    let lines = buffer.push(b" tail\n").expect("push");
    assert_eq!(lines, vec![b"partial tail".to_vec()]);
    let data = vec![b'\n'; 64 * 1024];
    let lines = buffer.push(&data).expect("push");
    assert_eq!(lines.len(), 64 * 1024);
    assert!(lines.iter().all(Vec::is_empty));
    assert!(
      buffer.scanned_total <= 2 * data.len() as u64,
      "scanned {} bytes for {} pushed",
      buffer.scanned_total,
      data.len()
      );
    }
  }
