// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HTTP v1 pollers (SPEC section 8.3, `docs/api/http-v1.openapi.yaml`).
//! Each poller is a distinct simulated client: it sends a unique
//! `X-Forwarded-For` in the RFC 2544 benchmark range `198.18.0.0/15`, and
//! the server (with the address in `[server] trusted_proxies`) keys the
//! v1 per-address rate limit and its logs on that address, as in
//! production. Login is the v1 cookie session: `GET /api/cookie` sets
//! `ovmsapisession`, exactly as `checks/e2e/gate.py` does it.
//!
//! The cookie lasts a fixed `http.v1_session_seconds` from the login, and
//! use does not extend it (SPEC section 8.3). A poller therefore logs in
//! again before its cookie reaches that age — the relogin threshold is
//! `v1_session_seconds - 30`, never less than half the lifetime — so a
//! correctly configured run sends no expired cookie at all. A poll that
//! still answers 401 triggers one relogin and one retry, counted as
//! `relogins_after_401`, not as an error.

use crate::client::Refusal;
use std::time::
  {
  Duration,
  Instant,
  };

pub struct Poller
  {
  http: reqwest::Client,
  cookie: String,
  address: String,
  username: String,
  password: String,
  logged_at: Instant,
  pub peer: String,
  }

pub struct PollAnswer
  {
  pub status: u16,
  pub ms: u32,
  /// True when a poll came back 401 and the poller logged in again and
  /// retried it.
  pub relogged: bool,
  }

/// The `198.18.<a>.<b>` address of poller number `index` (unique while
/// there are fewer than 65_025 pollers).
pub fn forwarded_for(index: u32) -> String
  {
  format!("198.18.{}.{}", index / 254 + 1, index % 254 + 1)
  }

/// `GET /api/cookie?username=…&password=…` with the forwarded client.
/// Established when the answer is `200 Login ok` and the cookie is set.
pub async fn login(http_address: &str, username: &str, password: &str, peer: &str) -> Result<Poller, Refusal>
  {
  let refused = |reason: String| Refusal
    {
    reason,
    };
  let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).pool_idle_timeout(Duration::from_secs(5)).build().map_err(|err| refused(format!("http client: {err}")))?;
  let cookie = login_cookie(&http, http_address, username, password, peer).await.map_err(refused)?;
  Ok(Poller
    {
    http,
    cookie,
    address: http_address.to_string(),
    username: username.to_string(),
    password: password.to_string(),
    logged_at: Instant::now(),
    peer: peer.to_string(),
    })
  }

async fn login_cookie(http: &reqwest::Client, http_address: &str, username: &str, password: &str, peer: &str) -> Result<String, String>
  {
  let path = format!("/api/cookie?username={username}&password={password}");
  let response = http.get(format!("http://{http_address}{path}")).header("x-forwarded-for", peer).send().await.map_err(|err| format!("login: {err}"))?;
  let status = response.status().as_u16();
  if status != 200
    {
    return Err(format!("{status} {}", snippet(&response.text().await.unwrap_or_default())));
    }
  response.headers().get("set-cookie").and_then(|value| value.to_str().ok()).and_then(|text|
    {
    text.split(';').map(str::trim).find_map(|part| part.strip_prefix("ovmsapisession=")).map(str::to_string)
    }).ok_or_else(|| "login set no ovmsapisession cookie".to_string())
  }

/// When a cookie stops being trustworthy: `lifetime - 30` seconds, but
/// never less than half the lifetime (a short test lifetime must still
/// get a usable relogin cadence).
fn relogin_threshold(lifetime_seconds: u64) -> Duration
  {
  let lifetime = Duration::from_secs(lifetime_seconds.max(1));
  let early = lifetime.saturating_sub(Duration::from_secs(30));
  let half = lifetime / 2;
  early.max(half)
  }

impl Poller
  {
  /// Re-login, replacing the cookie and its clock.
  async fn relogin(&mut self) -> Result<(), String>
    {
    self.cookie = login_cookie(&self.http, &self.address, &self.username, &self.password, &self.peer).await?;
    self.logged_at = Instant::now();
    Ok(())
    }

  /// One status poll, keeping the cookie fresh: re-login before the poll
  /// when the cookie is at the relogin threshold, and if the poll still
  /// answers 401, log in again once and retry that poll.
  pub async fn poll_status_fresh(&mut self, vehicle: &str, lifetime_seconds: u64) -> Result<PollAnswer, String>
    {
    if self.logged_at.elapsed() >= relogin_threshold(lifetime_seconds)
      {
      self.relogin().await?;
      }
    let first = self.poll_once(vehicle).await?;
    if first.0 != 401
      {
      return Ok(PollAnswer
        {
        status: first.0,
        ms: first.1,
        relogged: false,
        });
      }
    self.relogin().await?;
    let second = self.poll_once(vehicle).await?;
    Ok(PollAnswer
      {
      status: second.0,
      ms: second.1,
      relogged: true,
      })
    }

  /// `GET /api/status/<vehicle>` with the cookie and the forwarded
  /// client, no freshness handling. One send error is retried once on a
  /// fresh connection: the server closes idle keep-alive connections
  /// sooner than a pool might assume, and a lost pool race is not a
  /// failed poll.
  pub async fn poll_status(&self, http_address: &str, vehicle: &str) -> Result<(u16, u32), String>
    {
    match self.poll_once_at(http_address, vehicle).await
      {
      Ok(answer) => Ok(answer),
      Err(_) => self.poll_once_at(http_address, vehicle).await,
      }
    }

  async fn poll_once(&self, vehicle: &str) -> Result<(u16, u32), String>
    {
    self.poll_once_at(&self.address, vehicle).await
    }

  async fn poll_once_at(&self, http_address: &str, vehicle: &str) -> Result<(u16, u32), String>
    {
    let started = Instant::now();
    let response = self.http.get(format!("http://{http_address}/api/status/{vehicle}")).header("x-forwarded-for", &self.peer).header("cookie", format!("ovmsapisession={}", self.cookie)).send().await.map_err(|err| format!("poll: {err}"))?;
    let ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
    Ok((response.status().as_u16(), ms))
    }
  }

fn snippet(text: &str) -> String
  {
  let mut cut = text.len().min(120);
  while !text.is_char_boundary(cut)
    {
    cut -= 1;
    }
  text[..cut].to_string()
  }
