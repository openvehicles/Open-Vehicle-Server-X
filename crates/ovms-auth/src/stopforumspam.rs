// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The StopForumSpam registration check (SPEC §9.1). Lookups happen only at
//! registration - `auth.register` and an OIDC sign-in that would create an
//! account - never on general traffic, as the StopForumSpam terms require.
//!
//! A hit on the source address or the email refuses the registration. A hit
//! on the username alone never does. A timeout or an error lets the
//! registration through and logs one rate-limited WARN.
//!
//! Reporting a deleted spammer (SPEC §9.1, "Delete as spammer") is stage 6:
//! `report` is written and tested here, and nothing calls it yet.

use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use serde::Deserialize;

/// The lookup endpoint. Overridable only from tests, through
/// [`StopForumSpamConfig::lookup_url`]; it is not a config key.
pub const LOOKUP_URL: &str = "https://api.stopforumspam.org/api";

/// The reporting endpoint (SPEC §9.1). Stage 6 wires the caller.
const REPORT_URL: &str = "https://www.stopforumspam.com/add.php";

/// The lookup response cap (review L5). A larger body is not the expected
/// JSON; the lookup is ignored and the registration is allowed.
const RESPONSE_CAP: usize = 64 * 1024;

/// How often a burst of lookup failures may log its WARN (SPEC §13: one line
/// per key per minute, the shape of the other rate-limited WARNs).
const WARN_INTERVAL_MS: u64 = 60_000;

/// The check's settings. `lookup_url` is the test override; production leaves
/// it empty and the lookup goes to [`LOOKUP_URL`].
#[derive(Debug, Clone)]
  pub struct StopForumSpamConfig
  {
  pub enabled: bool,
  /// Refuse when the address or the email has at least this confidence.
  pub min_confidence: u8,
  /// The timeout of one lookup, in seconds.
  pub timeout_seconds: u64,
  /// The API key, needed only for reporting. Empty means no reporting.
  pub api_key: String,
  /// Test hook: the lookup URL. Empty means [`LOOKUP_URL`]. Not a config key.
  pub lookup_url: String,
  /// Test hook: the report URL. Empty means [`REPORT_URL`]. Not a config key.
  pub report_url: String,
  }

impl Default for StopForumSpamConfig
  {
  /// The check off; the SPEC §9.1 defaults for the rest.
  fn default() -> Self
    {
    Self
      {
      enabled: false,
      min_confidence: 50,
      timeout_seconds: 5,
      api_key: String::new(),
      lookup_url: String::new(),
      report_url: String::new(),
      }
    }
  }

/// What one registration asks about.
pub struct Lookup
  {
  /// The source address, after trusted-proxy processing.
  pub ip: String,
  pub email: String,
  pub username: String,
  }

/// The outcome of one lookup.
#[derive(Debug, PartialEq)]
  pub enum Verdict
  {
  /// Nothing matched, or the check is off.
  Clear,
  /// The address or the email is at or above the confidence. `field` is
  /// `ip` or `email`; the confidence is the one StopForumSpam reported.
  Refused
    {
    field: &'static str,
    confidence: f64,
    },
  }

#[derive(Debug, Deserialize)]
  struct Answer
  {
  #[serde(default)]
  ip: Option<Entry>,
  #[serde(default)]
  email: Option<Entry>,
  }

#[derive(Debug, Deserialize)]
  struct Entry
  {
  #[serde(default)]
  appears: Appears,
  #[serde(default)]
  confidence: f64,
  }

/// StopForumSpam sends `appears` as `1`, `0`, `true` or `false` depending on
/// the endpoint version. Anything else counts as not appearing.
#[derive(Debug, Default, Deserialize)]
  #[serde(untagged)]
  enum Appears
  {
  #[default]
  Missing,
  Bool(bool),
  Number(u64),
  }

impl Appears
  {
  /// Whether the endpoint says the value appears in its database.
  fn yes(&self) -> bool
    {
    match self
      {
      Appears::Bool(value) => *value,
      Appears::Number(value) => *value != 0,
      Appears::Missing => false,
      }
    }
  }

/// The check. `client` is the process HTTP client (the one OIDC and push
/// use); each lookup sets its own timeout.
#[derive(Clone)]
  pub struct StopForumSpam
  {
  client: reqwest::Client,
  config: std::sync::Arc<std::sync::Mutex<StopForumSpamConfig>>,
  /// The last WARN, in Unix milliseconds. `0` means none yet.
  warned_at: std::sync::Arc<AtomicU64>,
  }

impl StopForumSpam
  {
  /// A check with the default (disabled) configuration.
  pub fn new(client: reqwest::Client) -> Self
    {
    Self
      {
      client,
      config: std::sync::Arc::new(std::sync::Mutex::new(StopForumSpamConfig::default())),
      warned_at: std::sync::Arc::new(AtomicU64::new(0)),
      }
    }

  /// Apply new settings on reload; the next lookup reads them.
  pub fn set_config(&self, config: StopForumSpamConfig)
    {
    if let Ok(mut guard) = self.config.lock()
      {
      *guard = config;
      }
    }

  /// Look the registration up. Disabled makes no request. A timeout or any
  /// error lets the registration through and logs one rate-limited WARN.
  pub async fn check(&self, lookup: &Lookup) -> Verdict
    {
    let config = match self.config.lock()
      {
      Ok(guard) => guard.clone(),
      Err(_) => return Verdict::Clear,
      };
    if !config.enabled
      {
      return Verdict::Clear;
      }
    let url = if config.lookup_url.is_empty()
      {
      LOOKUP_URL
      }
    else
      {
      config.lookup_url.as_str()
      };
    let timeout = Duration::from_secs(config.timeout_seconds.max(1));
    // The public API takes GET query or POST form parameters
    // (stopforumspam.com/usage); a JSON body is not read. `json` asks for a
    // JSON answer. The response is read only up to 64 KiB; a larger body is
    // not the expected answer and is ignored.
    let response = match self
      .client
      .post(url)
      .timeout(timeout)
      .form(&[("ip", lookup.ip.to_string()), ("email", lookup.email.to_string()), ("username", lookup.username.to_string()), ("json", String::new())])
      .send()
      .await
      {
      Ok(response) => response,
      Err(err) =>
        {
        self.warn(&format!("stopforumspam lookup failed, registration allowed: {err}"));
        return Verdict::Clear;
        }
      };
    if !response.status().is_success()
      {
      self.warn(&format!("stopforumspam lookup answered {}, registration allowed", response.status()));
      return Verdict::Clear;
      }
    // Review L5: read at most 64 KiB. A body that does not fit is not the
    // expected JSON, so the lookup is ignored and the rest is never read.
    let body = match read_capped(response, RESPONSE_CAP).await
      {
      Ok(Some(bytes)) => bytes,
      Ok(None) =>
        {
        self.warn("stopforumspam lookup body exceeded 64 KiB, registration allowed");
        return Verdict::Clear;
        }
      Err(err) =>
        {
        self.warn(&format!("stopforumspam lookup body failed, registration allowed: {err}"));
        return Verdict::Clear;
        }
      };
    let answer: Answer = match serde_json::from_slice(&body)
      {
      Ok(answer) => answer,
      Err(err) =>
        {
        self.warn(&format!("stopforumspam lookup answer was not the expected JSON, registration allowed: {err}"));
        return Verdict::Clear;
        }
      };
    verdict_of(&answer, config.min_confidence)
    }

  /// Report a deleted account as a spammer (SPEC §9.1, stage 6; §30 D12).
  /// The `evidence` names no moderator. It needs the API key and a
  /// registration address; without either it does nothing and reports why.
  pub async fn report(&self, username: &str, address: &str, email: &str, evidence: &str) -> Result<(), String>
    {
    let config = self.config.lock().map_err(|_| "the stopforumspam config lock is poisoned".to_string())?.clone();
    if config.api_key.is_empty()
      {
      return Err("no api key configured".to_string());
      }
    if address.is_empty()
      {
      return Err("no registration address".to_string());
      }
    let response = self
      .client
      .post(if config.report_url.is_empty() { REPORT_URL } else { config.report_url.as_str() })
      .timeout(Duration::from_secs(config.timeout_seconds.max(1)))
      .form(&[
        ("username", username),
        ("ip_addr", address),
        ("email", email),
        ("evidence", evidence),
        ("api_key", config.api_key.as_str()),
        ])
      .send()
      .await
      .map_err(|err| format!("report failed: {err}"))?;
    if response.status().is_success()
      {
      Ok(())
      }
    else
      {
      Err(format!("report answered {}", response.status()))
      }
    }

  /// One WARN per minute for a burst of lookup failures (SPEC §13).
  fn warn(&self, message: &str)
    {
    let now = now_ms();
    let last = self.warned_at.load(Ordering::Relaxed);
    if now.saturating_sub(last) < WARN_INTERVAL_MS
      {
      return;
      }
    if self.warned_at.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
      {
      tracing::warn!(target: "auth", "{message}");
      }
    }
  }

/// Read a response body up to `cap` bytes. `Ok(None)` means the body is
/// larger than the cap; the read stops there and the rest is dropped.
async fn read_capped(mut response: reqwest::Response, cap: usize) -> Result<Option<Vec<u8>>, reqwest::Error>
  {
  let mut out = Vec::new();
  while let Some(chunk) = response.chunk().await?
    {
    if out.len().saturating_add(chunk.len()) > cap
      {
      return Ok(None);
      }
    out.extend_from_slice(&chunk);
    }
  Ok(Some(out))
  }

/// The refusal rule (SPEC §9.1): the address or the email, when it appears
/// and its confidence is at or above the minimum. The username is never read.
fn verdict_of(answer: &Answer, min_confidence: u8) -> Verdict
  {
  let min = f64::from(min_confidence);
  for (field, entry) in [("ip", &answer.ip), ("email", &answer.email)]
    {
    if let Some(entry) = entry
      && entry.appears.yes()
      && entry.confidence >= min
      {
      return Verdict::Refused
        {
        field,
        confidence: entry.confidence,
        };
      }
    }
  Verdict::Clear
  }

/// An email address as a log line may show it (SPEC §13: never in clear).
/// `a...@example.test` keeps the domain, which is not the address, and one
/// character of the local part.
pub fn mask_email(email: &str) -> String
  {
  match email.split_once('@')
    {
    Some((local, domain)) =>
      {
      let first = local.chars().next().unwrap_or('?');
      format!("{first}...@{domain}")
      }
    None => "?".to_string(),
    }
  }

/// Unix milliseconds, for the WARN throttle.
fn now_ms() -> u64
  {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as u64).unwrap_or(0)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  use std::io::
    {
    Read,
    Write,
    };

  /// A one-request HTTP server. The handler sees the request line and the body,
  /// so a test can assert the JSON POST the SPEC requires and answer with a
  /// body of any size.
  fn serve(answer: impl Fn(&str, &str) -> Vec<u8> + Send + 'static) -> String
    {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move ||
      {
      let (mut stream, _) = listener.accept().expect("accept");
      stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
      let mut raw = Vec::new();
      let mut buffer = [0u8; 1024];
      let mut length = None;
      loop
        {
        match stream.read(&mut buffer)
          {
          Ok(0) => break,
          Ok(read) =>
            {
            raw.extend_from_slice(&buffer[..read]);
            if length.is_none()
              && let Some(split) = raw.windows(4).position(|window| window == b"\r\n\r\n")
              {
              let head = String::from_utf8_lossy(&raw[..split]).to_string();
              length = Some(head.lines().find_map(|line|
                {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length")
                  {
                  value.trim().parse::<usize>().ok()
                  }
                else
                  {
                  None
                  }
                }).unwrap_or(0));
              }
            if let Some(length) = length
              && raw.windows(4).position(|window| window == b"\r\n\r\n").is_some_and(|split| raw.len() >= split + 4 + length)
              {
              break;
              }
            }
          Err(_) => break,
          }
        }
      let head_end = raw.windows(4).position(|window| window == b"\r\n\r\n").unwrap_or(raw.len());
      let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
      let body_start = head_end.saturating_add(4).min(raw.len());
      let body = String::from_utf8_lossy(&raw[body_start..]).to_string();
      let line = head.lines().next().unwrap_or("").to_string();
      let response_body = answer(&line, &body);
      let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response_body.len());
      stream.write_all(response.as_bytes()).expect("head");
      stream.write_all(&response_body).expect("body");
      });
    format!("http://127.0.0.1:{port}/api")
    }

  /// A checker pointed at a mock URL, enabled.
  fn checker(url: &str) -> StopForumSpam
    {
    let checker = StopForumSpam::new(reqwest::Client::new());
    checker.set_config(StopForumSpamConfig
      {
      enabled: true,
      min_confidence: 50,
      timeout_seconds: 5,
      api_key: String::new(),
      lookup_url: url.to_string(),
      report_url: String::new(),
      });
    checker
    }

  /// The registration the tests look up.
  fn lookup() -> Lookup
    {
    Lookup
      {
      ip: "198.51.100.7".to_string(),
      email: "mark+tag@example.test".to_string(),
      username: "Mark Johnson".to_string(),
      }
    }

  /// Review L5: the lookup is a form POST with `ip`, `email`, `username`
  /// and `json`, as the public API reads it. The normal path first gets a
  /// clear verdict from a clean answer.
  #[tokio::test]
  async fn sfs_lookup_uses_form_encoding_against_mock()
    {
    let seen = std::sync::Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let record = seen.clone();
    let url = serve(move |line, body|
      {
      *record.lock().expect("seen") = (line.to_string(), body.to_string());
      b"{\"success\":1,\"ip\":{\"appears\":0},\"email\":{\"appears\":0},\"username\":{\"appears\":0}}".to_vec()
      });
    let verdict = checker(&url).check(&lookup()).await;
    assert_eq!(verdict, Verdict::Clear, "a clean lookup lets the registration through");
    let (line, body) = seen.lock().expect("seen").clone();
    assert!(line.starts_with("POST /api "), "the lookup is a POST: {line}");
    let fields: Vec<&str> = body.split('&').collect();
    assert!(fields.contains(&"ip=198.51.100.7"), "the address is a form field: {body}");
    assert!(fields.contains(&"email=mark%2Btag%40example.test"), "the email is form-encoded: {body}");
    assert!(fields.contains(&"username=Mark+Johnson"), "the username is form-encoded: {body}");
    assert!(fields.contains(&"json="), "the answer is asked for as JSON: {body}");
    }

  /// Review L5: a response over 64 KiB is ignored and the registration is
  /// allowed. A normal-sized answer is read first, so the cap is the only
  /// difference.
  #[tokio::test]
  async fn sfs_oversized_response_is_ignored()
    {
    let url = serve(|_, _| b"{\"success\":1,\"ip\":{\"appears\":1,\"confidence\":90.5},\"email\":{\"appears\":0},\"username\":{\"appears\":0}}".to_vec());
    let verdict = checker(&url).check(&lookup()).await;
    assert!(matches!(verdict, Verdict::Refused { field: "ip", .. }), "a normal hit is read and refused: {verdict:?}");
    let url = serve(|_, _| vec![b'x'; 64 * 1024 + 1]);
    let verdict = checker(&url).check(&lookup()).await;
    assert_eq!(verdict, Verdict::Clear, "an oversized body is ignored and the registration is allowed");
    }
  }
