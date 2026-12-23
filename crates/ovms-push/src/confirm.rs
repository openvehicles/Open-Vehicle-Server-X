// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The one confirmation mail of an email notification target (SPEC §25
//! decision 21). `vehicle.push.create`, `vehicle.push.resend` and the MP `p`
//! and MQTT `client/<cid>/push` registrations all send through here, so the
//! text, the token and the budget stay one thing.
//!
//! Stage 5 SEC0-3: the budget is per user per hour, across all three paths.
//! Over it the target is still stored unverified and no mail goes out; the
//! caller answers `429` (REST) or keeps the registration with one WARN
//! (MP/MQTT).

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };
use std::time::
  {
  Duration,
  Instant,
  };

use ovms_store::
  {
  CoreStore,
  PushRegistration,
  };
use parking_lot::Mutex;

const WINDOW: Duration = Duration::from_secs(3600);
/// The map cannot grow without bound. The oldest key is dropped over it, the
/// same cap the HTTP gates use.
const MAP_CAP: usize = 65_536;

/// The per-user confirmation budget. Cloning shares the hits, so every path
/// of one server spends the same hour. The limit lives here too, so a reload
/// changes it for every path at once and no caller has to carry it.
#[derive(Clone)]
pub struct ConfirmBudget
  {
  hits: Arc<Mutex<HashMap<String, VecDeque<Instant>>>>,
  per_hour: Arc<AtomicU64>,
  }

impl ConfirmBudget
  {
  pub fn new() -> Self
    {
    Self
      {
      hits: Arc::new(Mutex::new(HashMap::new())),
      per_hour: Arc::new(AtomicU64::new(10)),
      }
    }

  /// The current `[limits] push_confirm_per_hour`. `0` is no limit. A reload
  /// calls this so every path that shares the budget sees the new value.
  pub fn set_per_hour(&self, per_hour: u64)
    {
    self.per_hour.store(per_hour, Ordering::Relaxed);
    }

  /// Record one confirmation for `user` against the current limit.
  /// `Ok(())` when it is inside the budget; `Err(retry_after_seconds)` when
  /// the user already had that many inside the window, and the attempt is
  /// not recorded. A limit of `0` is no limit.
  pub fn admit(&self, user: &str) -> Result<(), u64>
    {
    let per_hour = self.per_hour.load(Ordering::Relaxed);
    if per_hour == 0
      {
      return Ok(());
      }
    let key = user.to_ascii_lowercase();
    let now = Instant::now();
    let mut map = self.hits.lock();
    let hits = map.entry(key).or_default();
    while let Some(front) = hits.front().copied()
      {
      if now.saturating_duration_since(front) >= WINDOW
        {
        hits.pop_front();
        }
      else
        {
        break;
        }
      }
    if hits.len() as u64 >= per_hour
      {
      let retry = hits.front().map(|front| WINDOW.saturating_sub(now.saturating_duration_since(*front)).as_secs()).unwrap_or_else(|| WINDOW.as_secs());
      return Err(retry.max(1));
      }
    hits.push_back(now);
    if map.len() > MAP_CAP
      && let Some(oldest) = map.iter().min_by_key(|(_, hits)| hits.front().copied()).map(|(key, _)| key.clone())
      {
      map.remove(&oldest);
      }
    Ok(())
    }
  }

impl Default for ConfirmBudget
  {
  fn default() -> Self
    {
    Self::new()
    }
  }

/// Why the confirmation mail did not go out. The target is stored either way.
#[derive(Debug)]
pub enum ConfirmError
  {
  /// No `public_url`, so no link can be built. The REST answer is
  /// `feature_disabled`.
  NoPublicUrl,
  /// The per-user budget is spent. `retry_after` is the seconds until the
  /// oldest mail of the window falls out of it.
  RateLimited
    {
    retry_after: u64,
    },
  /// The token could not be issued, or the mailer refused the send.
  Send(String),
  }

impl std::fmt::Display for ConfirmError
  {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::NoPublicUrl => formatter.write_str("no public url"),
      Self::RateLimited { retry_after } => write!(formatter, "rate limited, retry after {retry_after}s"),
      Self::Send(detail) => write!(formatter, "{detail}"),
      }
    }
  }

/// The web UI's base URL for a link in a mail: `http.public_url` plus
/// `http.ui_path` (SPEC §12, §27.3), with no doubled slash. An empty
/// `public_url` stays empty, so the caller still sees "no link possible".
pub fn ui_base(public_url: &str, ui_path: &str) -> String
  {
  let base = public_url.trim().trim_end_matches('/');
  if base.is_empty()
    {
    return String::new();
    }
  let path = ui_path.trim().trim_matches('/');
  if path.is_empty()
    {
    return base.to_string();
    }
  format!("{base}/{path}")
  }

/// The confirmation mail, exactly as `vehicle.push.create` has always sent
/// it: who added the address, for which vehicle, and the one link that
/// verifies it. Account mail, so it rides ahead of notification mail.
///
/// `per_hour` is the current `[limits] push_confirm_per_hour`; the budget is
/// spent only when a mail is actually attempted, so a refused send does not
/// count. The vehicle name is read from the store, as the REST path did.
#[allow(clippy::too_many_arguments)]
pub async fn send_confirmation(auth: &ovms_auth::Auth, store: &CoreStore, mail: &ovms_mail::Mailer, budget: &ConfirmBudget, public_url: &str, public_name: &str, owner: &str, vehicle_id: &str, saved: &PushRegistration, address: &str) -> Result<(), ConfirmError>
  {
  let base = public_url.trim().trim_end_matches('/');
  if base.is_empty()
    {
    return Err(ConfirmError::NoPublicUrl);
    }
  if let Err(retry_after) = budget.admit(owner)
    {
    return Err(ConfirmError::RateLimited
      {
      retry_after,
      });
    }
  let token = match auth.issue_push_target_token(saved.user_id, saved.id).await
    {
    Ok(token) => token,
    Err(err) => return Err(ConfirmError::Send(err.to_string())),
    };
  let link = format!("{base}/verify-target?token={}", token.expose());
  let name = store.get_vehicle(vehicle_id).await.ok().and_then(|row| row.name).unwrap_or_default();
  let subject = format!("{public_name}: confirm notifications for {vehicle_id}");
  let text = format!(
    "Hi {owner},\n\n{owner} added the address {address} as a notification target for the vehicle {vehicle_id} ({name}) on {public_name}.\n\nConfirm it by opening this link within 24 hours:\n\n{link}\n\nUntil you confirm, nothing will be sent to this address. If you ignore this message, no notifications will be sent and the entry is removed after 7 days.\n"
    );
  if let Err(err) = mail.send(address, &subject, &text).await
    {
    tracing::warn!(target: "push", "email target confirmation refused: mail failed for vehicle {vehicle_id}: {err}");
    return Err(ConfirmError::Send(err.to_string()));
    }
  Ok(())
  }

#[cfg(test)]
mod tests
  {
  #[test]
  fn ui_base_joins_public_url_and_ui_path()
    {
    assert_eq!(super::ui_base("https://www.example.org/", "/"), "https://www.example.org");
    assert_eq!(super::ui_base("https://www.example.org", "/app/"), "https://www.example.org/app");
    assert_eq!(super::ui_base("", "/app/"), "");
    }
  }
