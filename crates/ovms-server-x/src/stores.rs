// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Open the stores at startup and run the background sweeps: retention
//! hourly (D30), metric forget every second, the utilisation and access-log
//! flushes each minute. A failed sweep is logged. It does not stop the process.

use std::collections::HashMap;
use std::time::Duration;

use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewHistory,
  };
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::config::
  {
  Config,
  CoreBackend,
  EmailVerification,
  HistoryBackend,
  };
use crate::server::Shared;

/// D30 (SPEC §7.5): the expiry sweep runs once an hour, in batches, so it
/// never holds the writers for long.
const RETENTION_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FORGET_INTERVAL: Duration = Duration::from_secs(1);
/// SPEC §7.5 (Perl `DbDBI.pm:50`): the utilisation counters flush once a
/// minute.
const UTILISATION_INTERVAL: Duration = Duration::from_secs(60);
/// SPEC §8.4: the access log's coalesced `view` rows are written at most
/// once a minute.
const ACCESS_LOG_FLUSH_INTERVAL: Duration = Duration::from_secs(60);

/// Open the core and history stores at startup, logging when they share
/// one database (SPEC §10).
pub(crate) async fn open(config: &Config) -> Result<(CoreStore, HistoryStore), String>
  {
  let shared = shared_database(config);
  let core = open_core(config).await?;
  let history = open_history(config).await?;
  if shared
    {
    // Round I-2: the two stores share one `_sqlx_migrations` table, so each
    // store's pending check reads only its own version range (core < 1000,
    // history >= 1000). The line names the condition, so an operator who
    // sees core migrations run beside history rows knows it is by design.
    tracing::info!(target: "store", "shared_database_core_migrations_still_run: core_db and history share one database; each store migrates only its own version range (core < {}, history >= {})", ovms_store::CORE_HISTORY_BOUNDARY, ovms_store::CORE_HISTORY_BOUNDARY);
    }
  Ok((core, history))
  }

/// Whether the two stores land in one database (SPEC §10 allows it): the
/// same SQLite file, or the same MySQL/MariaDB server and database name.
pub(crate) fn shared_database(config: &Config) -> bool
  {
  match (config.core_db.backend, config.history.backend)
    {
    (CoreBackend::Sqlite, HistoryBackend::Sqlite) => config.core_db_url() == config.history_url(),
    (CoreBackend::Mysql, HistoryBackend::Mysql) => !config.core_db.url.is_empty() && mysql_target(&config.core_db.url) == mysql_target(&config.history.url),
    _ => false,
    }
  }

/// The `user@host:port/database` a MySQL URL names, without its query.
fn mysql_target(url: &str) -> Option<String>
  {
  let rest = url.strip_prefix("mysql://")?;
  let authority = rest.split('/').next()?;
  let database = rest.split_once('/')?.1.split(['?', '#']).next()?;
  Some(format!("{authority}/{database}"))
  }

/// The hourly retention task (D30, SPEC §7.5): the core sweep (which also
/// drives the unverified-account purge), the batched history expiry, the
/// per-vehicle row cap and — in discussion builds — the unused-upload and
/// deleted-content sweeps. Quiet when the shutdown signal arrives.
pub(crate) fn retention(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let shared = shared.clone();
  let core = shared.core.clone();
  let history = shared.history.clone();
  let kernel = shared.kernel.clone();
  let config = shared.config.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      // A sweep that overlaps the shutdown may see closed pools; that is
      // not a failure, so it stops quietly (round A6).
      if *shutdown.borrow()
        {
        break;
        }
      let now = unix_ms();
      let swept = core.sweep(now).await;
      if *shutdown.borrow()
        {
        break;
        }
      match swept
        {
        Ok(counts) => apply_unverified_purge(&kernel, config.load().auth.email_verification, &counts).await,
        Err(err) => tracing::error!(target: "store", "retention sweep failed: {err}"),
        }
      // D30 (SPEC §7.5): the expiry deletes in batches of
      // `[history] expiry_batch_rows` with `[history] expiry_batch_pause_ms`
      // between them; both keys are read at each sweep, so a reload applies
      // without a restart.
      let snapshot = config.load();
      let batch_rows = snapshot.history.expiry_batch_rows;
      let pause_ms = snapshot.history.expiry_batch_pause_ms;
      drop(snapshot);
      match history.delete_expired_in_batches(now, batch_rows, pause_ms).await
        {
        Ok(sweep) =>
          {
          if sweep.rows > 0
            {
            tracing::debug!(target: "history", "history expiry deleted {} rows in {} batch statement(s)", sweep.rows, sweep.batches);
            }
          }
        Err(err) => tracing::error!(target: "history", "retention sweep failed: {err}"),
        }
      // SPEC §7.5, §14: the row cap is enforced by the periodic sweep. The
      // cap is read at use time, so a reload applies without a restart.
      let cap = config.load().history.max_rows_per_vehicle;
      if cap > 0
        {
        let capped = history.cap_rows(cap, ovms_store::HISTORY_CAP_BATCH).await;
        if *shutdown.borrow()
          {
          break;
          }
        match capped
          {
          Ok(0) => {}
          Ok(deleted) => tracing::debug!(target: "history", "history row cap deleted {deleted}"),
          Err(err) => tracing::error!(target: "history", "history row cap sweep failed: {err}"),
          }
        }
      // SPEC §26.8: an upload not attached to a post within 24 hours is
      // deleted, and its file goes when no row still references the sha256
      // (review spec5 P1-7). A build without the discussion features has no
      // attachments table, so the sweep is feature-gated.
      #[cfg(any(feature = "forum", feature = "support"))]
      sweep_unused_uploads(&shared, now).await;
      // Owner decision 2026-12-22 (Q1 = C): soft-deleted posts older than
      // `[limits] deleted_content_days` lose their body, revisions and
      // attachments; the tombstone stays. The pass rides the retention
      // sweep with the day-based cutoff, like the unverified-account purge
      // of SPEC §9.1, so a delete is purged within an hour of falling due.
      // Feature-gated like the upload sweep: only a build with the
      // discussion features deletes files from disk.
      #[cfg(any(feature = "forum", feature = "support"))]
      sweep_deleted_content(&shared, now).await;
      // SPEC §33.13: the unused phone registrations are reminded once and
      // then removed. The two ages are read live, so a reload applies to
      // the next pass.
      sweep_unused_registrations(&shared, now).await;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(RETENTION_INTERVAL) => {}
        }
      }
    })
  }

/// SPEC §26.8: uploads not attached to a post within 24 hours are deleted,
/// and the file on disk goes when the deleted row was the last to reference
/// its sha256 (review spec5 P1-7). `delete_attachment` reports whether a
/// row still references the digest; the file removal is the helper account
/// removal already uses.
#[cfg(any(feature = "forum", feature = "support"))]
pub(crate) async fn sweep_unused_uploads(shared: &Arc<Shared>, now: i64)
  {
  let discuss = shared.core.discuss();
  let stale = match discuss.unused_attachments_before(now - 24 * 60 * 60 * 1000).await
    {
    Ok(rows) => rows,
    Err(err) =>
      {
      tracing::error!(target: "support", "unused upload sweep failed: {err}");
      return;
      }
    };
  let data_dir = std::path::PathBuf::from(&shared.config.load().server.data_dir);
  let mut gone = Vec::new();
  for row in stale
    {
    match discuss.delete_attachment(row.id).await
      {
      Ok(Some(false)) => gone.push(row.sha256),
      Ok(_) => {}
      Err(err) => tracing::error!(target: "support", "unused upload delete failed: {err}"),
      }
    }
  if !gone.is_empty()
    {
    ovms_discuss::files::remove_stored_blocking(&data_dir, &gone).await;
    }
  }

/// SPEC §33.13: the unused-registration job. The push service runs it —
/// the reminders go through the one shared paced sender — with the two
/// `[limits]` ages taken live from the config. One INFO line per run
/// that did something,
/// component `push`, with the phones reminded and the rows removed.
/// Returns the counts, for the test hook.
pub(crate) async fn sweep_unused_registrations(shared: &Arc<Shared>, now: i64) -> ovms_push::UnusedSweep
  {
  let Some(push) = shared.push.load_full().as_ref().clone() else
    {
    return ovms_push::UnusedSweep::default();
    };
  let config = shared.config.load();
  let limits = ovms_store::UnusedLimits
    {
    reminder_days: config.limits.push_reminder_days,
    remove_days: config.limits.push_remove_days,
    };
  drop(config);
  match push.unused_sweep(now, &limits).await
    {
    Ok(sweep) =>
      {
      if sweep != ovms_push::UnusedSweep::default()
        {
        tracing::info!(target: "push", "unused registrations: {} phone(s) to remind, {} removed", sweep.phones_reminded, sweep.removed);
        }
      sweep
      }
    Err(err) =>
      {
      tracing::error!(target: "push", "unused-registration sweep failed: {err}");
      ovms_push::UnusedSweep::default()
      }
    }
  }

/// How many soft-deleted posts one purge pass takes (owner decision
/// 2026-12-22, Q1 = C). A bounded pass, like the other sweeps; the next
/// pass takes the rest, oldest delete first.
#[cfg(any(feature = "forum", feature = "support"))]
const DELETED_CONTENT_BATCH: u64 = 200;

/// Owner decision 2026-12-22 (Q1 = C): soft-deleted posts older than
/// `[limits] deleted_content_days` lose their body, their revision rows
/// and their attachments; the tombstone row stays, so a reader sees the
/// same deleted text as before. Forum posts and ticket posts alike. The
/// files whose last attachment row went are deleted from disk (SPEC
/// §26.8). `0` disables the purge (the stage's `0` = off rule). The key is
/// read live from the config on each pass, so a reload applies without a
/// restart (SPEC §12). Returns what the pass removed, so the tests can
/// assert on it.
#[cfg(any(feature = "forum", feature = "support"))]
pub(crate) async fn sweep_deleted_content(shared: &Arc<Shared>, now: i64) -> ovms_store::PurgedContent
  {
  let days = shared.config.load().limits.deleted_content_days;
  if days == 0
    {
    return ovms_store::PurgedContent::default();
    }
  let days = i64::try_from(days).unwrap_or(i64::MAX);
  let before = now.saturating_sub(days.saturating_mul(24 * 60 * 60 * 1000));
  let purged = match shared.core.discuss().purge_deleted_content(before, now, DELETED_CONTENT_BATCH).await
    {
    Ok(purged) => purged,
    Err(err) =>
      {
      tracing::error!(target: "store", "deleted-content purge failed: {err}");
      return ovms_store::PurgedContent::default();
      }
    };
  if !purged.files.is_empty()
    {
    let data_dir = std::path::PathBuf::from(&shared.config.load().server.data_dir);
    ovms_discuss::files::remove_stored_blocking(&data_dir, &purged.files).await;
    }
  // One INFO line per pass that removed something, with the counts; a pass
  // with nothing due is quiet.
  if purged.posts > 0
    {
    tracing::info!(target: "store", "deleted-content purge removed {} post(s), {} attachment(s), {} file(s)", purged.posts, purged.attachments, purged.files.len());
    }
  purged
  }

/// SPEC §8.4 "One `view` row per access period": the coalesced `view` rows
/// are written at most once a minute. The loop runs until shutdown; the
/// shutdown path flushes once more before the stores close.
pub(crate) fn access_log_flusher(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let kernel = shared.kernel.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(ACCESS_LOG_FLUSH_INTERVAL) => {}
        }
      if *shutdown.borrow()
        {
        break;
        }
      kernel.access_log().flush().await;
      }
    })
  }

/// The core-side limits one config load maps onto (SPEC §14).
pub(crate) fn core_limits(config: &Config) -> ovms_core::CoreLimits
  {
  ovms_core::CoreLimits
    {
    metrics_per_vehicle: config.limits.metrics_per_vehicle,
    module_summaries_per_vehicle: config.limits.module_summaries_per_vehicle,
    live_entries_total: config.limits.live_entries_total,
    retained_topics_per_user: config.limits.retained_topics_per_user,
    retained_bytes_per_user: config.limits.retained_bytes_per_user,
    retained_payload_bytes: usize::try_from(config.limits.retained_payload_bytes).unwrap_or(usize::MAX),
    retained_per_subscribe: usize::try_from(config.limits.retained_per_subscribe).unwrap_or(usize::MAX),
    forget_after: Duration::from_secs(config.metrics.forget_after),
    command_timeout: Duration::from_secs(config.limits.command_timeout_seconds),
    command_ref_minutes: u32::try_from(config.limits.command_ref_minutes).unwrap_or(u32::MAX),
    command_refs_per_user: config.limits.command_refs_per_user,
    commands_per_minute_per_vehicle: u32::try_from(config.limits.commands_per_minute_per_vehicle).unwrap_or(u32::MAX),
    commands_per_minute_per_principal: u32::try_from(config.limits.commands_per_minute_per_principal).unwrap_or(u32::MAX),
    demo_commands_per_minute: if config.democar.enabled { u32::try_from(config.democar.commands_per_minute).unwrap_or(u32::MAX).max(1) } else { 0 },
    vehicles_per_user: config.limits.vehicles_per_user,
    push_queue: usize::try_from(config.limits.push_queue).unwrap_or(10_000),
    notification_sends_per_minute_per_vehicle: u32::try_from(config.limits.notification_sends_per_minute_per_vehicle).unwrap_or(u32::MAX),
    history_max_lifetime_days: config.history.max_lifetime_days,
    notification_days: config.history.notification_days,
    history_max_rows_per_vehicle: config.history.max_rows_per_vehicle,
    history_queue: usize::try_from(config.history.queue_records).unwrap_or(ovms_core::HISTORY_QUEUE).max(1),
    history_queue_bytes: usize::try_from(config.history.queue_bytes).unwrap_or(ovms_core::HISTORY_QUEUE_BYTES),
    history_queue_per_vehicle: usize::try_from(config.history.queue_records_per_vehicle).unwrap_or(ovms_core::HISTORY_PER_VEHICLE),
    }
  }

/// The auth-side limits one config load maps onto (SPEC §14).
pub(crate) fn auth_limits(config: &Config) -> ovms_auth::AuthLimits
  {
  ovms_auth::AuthLimits
    {
    hash: ovms_auth::HashLimits
      {
      permits: usize::try_from(config.limits.hash_permits).unwrap_or(1),
      waiters: usize::try_from(config.limits.hash_waiters).unwrap_or(1024),
      wait: Duration::from_secs(config.limits.hash_wait_seconds),
      },
    login: ovms_auth::LoginLimits
      {
      failures_per_minute: u32::try_from(config.limits.login_failures_per_minute).unwrap_or(u32::MAX),
      per_ip_per_minute: u32::try_from(config.limits.login_per_minute).unwrap_or(u32::MAX),
      // SPEC §9.2, §30 D26: the device-login bucket and the streak decay,
      // read live so a reload applies at the next login.
      device_per_minute: u32::try_from(config.limits.device_login_per_minute).unwrap_or(u32::MAX),
      streak_reset_minutes: u32::try_from(config.limits.login_streak_reset_minutes).unwrap_or(u32::MAX),
      },
    sessions_per_user: config.limits.sessions_per_user,
    totp_failures_per_day: config.limits.totp_failures_per_day,
    captcha_cost: config.auth.captcha_cost,
    reset_mail_minutes: config.limits.reset_mail_minutes,
    }
  }

/// Review S2 / SPEC §9.1: the sweep lists the accounts due for the 7-day
/// purge. Each one goes through the same account-removal cascade as
/// `user.delete` and `me.delete` (`Core::remove_user`), so the store rows,
/// the cache, the hubs, the live state and the sessions die with the row.
/// A raw delete left all three holding the purged user.
///
/// Review 4, F3: the purge runs only while the live verification mode is
/// `required`. Under `optional` an unverified account signs in normally, and
/// a mode flip must not delete accounts that were registered under the old
/// mode. An account that owns a vehicle is in use and is skipped either way.
pub(crate) async fn apply_unverified_purge(kernel: &ovms_core::Core, mode: EmailVerification, counts: &ovms_store::SweepCounts)
  {
  if mode != EmailVerification::Required
    {
    if !counts.unverified_user_ids.is_empty()
      {
      tracing::info!(target: "store", "unverified-account purge skipped: email verification is not required");
      }
    return;
    }
  let mut purged = Vec::new();
  for (index, id) in counts.unverified_user_ids.iter().enumerate()
    {
    let username = counts.unverified_usernames.get(index).map(String::as_str).unwrap_or("?");
    if counts.unverified_owns_vehicle.get(index).copied().unwrap_or(false)
      {
      tracing::info!(target: "store", "unverified-account purge skipped {username}: the account owns a vehicle");
      continue;
      }
    match kernel.remove_user(username, "sweeper").await
      {
      Ok(_) => purged.push(username.to_string()),
      Err(err) => tracing::error!(target: "store", "unverified-account purge failed for user {id}: {err}"),
      }
    }
  if !purged.is_empty()
    {
    let names = purged.join(", ");
    tracing::info!(target: "store", "purged {} unverified account(s) older than 7 days: {names}", purged.len());
    }
  }

/// Forget stale metrics and expire commands. A failure is logged. The process stays up.
pub(crate) fn forget(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let kernel = shared.kernel.clone();
  let shared_auth = shared.auth.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      // SPEC §7.1, §7.6: the metrics that feed a record survive
      // `forget_after` (they are the last known car); only the metrics no
      // record carries go.
      kernel.sweep(&feeds_record).await;
      // SPEC §8.4: an expired grant stops working within 60 s. This task
      // wakes every second, so one pass here keeps the bound.
      if let Err(err) = kernel.expire_grants().await
        {
        tracing::error!(target: "core", "grant expiry failed: {err}");
        }
      shared_auth.flush_key_usage().await;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(FORGET_INTERVAL) => {}
        }
      }
    })
  }

/// Whether a metric feeds an MP record (SPEC §7.1, §7.6): a `v2.*` metric,
/// a field-table name, or a derived `S` column. The metrics that feed a
/// record survive `forget_after`; the rest go. The field tables live in the
/// codec crate, so the predicate is built here, where it is available.
fn feeds_record(path: &str) -> bool
  {
  let Some(name) = ovms_core::metric_path_to_name(path)
  else
    {
    return false;
    };
  ovms_core::parse_v2_name(&name).is_some() || !ovms_v2::codes_for_metric(&name).is_empty()
  }

/// What the last flush wrote for one vehicle: every row it left in the
/// store, and when the time-only refresh last ran (SPEC §7.6: a record
/// whose text did not change refreshes its time at most every 5 minutes).
#[derive(Default)]
pub(crate) struct PersistWritten
  {
  rows: std::collections::BTreeMap<u8, WrittenRow>,
  refreshed: Option<tokio::time::Instant>,
  /// SPEC §7.6, decision 19: the `disconnected_at` the last flush wrote, so
  /// a changed end of the module session writes the vehicle row even when
  /// no record changed.
  disconnected: Option<Option<i64>>,
  }

/// One written row, as the flush compares it: the record text, its time,
/// and — for a paranoid record — its flag and token, which the flush must
/// rewrite when the module sets a new token.
#[derive(Clone, PartialEq, Eq)]
struct WrittenRow
  {
  text: String,
  time: i64,
  paranoid: bool,
  ptoken: String,
  }

/// The time-only refresh waits this long between runs (SPEC §7.6).
const PERSIST_REFRESH: Duration = Duration::from_secs(300);

/// SPEC §7.6: the one writer task for the persisted vehicle records. It
/// runs every `metrics.persist_interval_seconds` (hot-reloadable), wakes at
/// once when a module uplink drops, and is drained again at shutdown before
/// the stores close. A write failure is logged at WARN and retried at the
/// next run.
pub(crate) fn persist(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let kernel = shared.kernel.clone();
  let core = shared.core.clone();
  let config = shared.config.clone();
  let push = shared.push.clone();
  let lock_owner = Arc::clone(shared);
  let mut shutdown = shared.shutdown_tx.subscribe();
  let mut written: HashMap<String, PersistWritten> = HashMap::new();
  tokio::spawn(async move
    {
    loop
      {
      let interval = Duration::from_secs(config.load().metrics.persist_interval_seconds.max(1));
      tokio::select!
        {
        biased;
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = kernel.persist().changed() => {}
        _ = tokio::time::sleep(interval) => {}
        }
      let _flushing = lock_owner.persist_lock.lock().await;
      if *shutdown.borrow()
        {
        break;
        }
      persist_flush(&kernel, &core, &mut written).await;
      // SPEC §9.2, §11 (decisions 19): the batched sign-in times and push
      // delivery attempts ride the same writer cadence.
      flush_logins(&kernel, &core).await;
      flush_push_usage(&push).await;
      }
    })
  }

/// SPEC §9.2 (decision 19 G5): the registry's dirty sign-in times go to the
/// store in one pass. `username_key` is the store's own lower-cased key.
async fn flush_logins(kernel: &ovms_core::Core, core: &CoreStore)
  {
  let rows = kernel.registry().take_logins();
  if rows.is_empty()
    {
    return;
    }
  if let Err(err) = core.save_last_logins(&rows).await
    {
    tracing::warn!(target: "store", "last_login_at write failed: {err}");
    kernel.registry().remark_logins(rows);
    }
  }

/// SPEC §11 (decision 19 G4): the push workers' delivery attempts go to the
/// store with the same cadence.
async fn flush_push_usage(push: &ovms_push::PushHandle)
  {
  let Some(push) = push.load_full().as_ref().as_ref().cloned()
  else
    {
    return;
    };
  push.flush_usage().await;
  }

/// One flush pass: every vehicle the dirty set holds. The caller runs it at
/// the interval and on a module drop. A fresh `written` map (the shutdown
/// path) treats every dirty row as changed, so that flush writes all of a
/// dirty vehicle's rows.
///
/// SPEC §7.6, decision E10: the rendered vehicles go to the store about 100
/// at a time, in one transaction each. Returns the number of transactions
/// the flush began, so the tests can prove the batching.
pub(crate) async fn persist_flush(kernel: &ovms_core::Core, core: &CoreStore, written: &mut HashMap<String, PersistWritten>) -> usize
  {
  let keys = kernel.persist().take_dirty();
  let mut batch: Vec<(String, ovms_store::VehicleFlush)> = Vec::with_capacity(ovms_store::VEHICLE_FLUSH_BATCH);
  let mut transactions = 0usize;
  for key in keys
    {
    match render_vehicle(kernel, core, written, &key).await
      {
      Ok(Some(flush)) =>
        {
        batch.push((key, flush));
        if batch.len() >= ovms_store::VEHICLE_FLUSH_BATCH
          {
          transactions += write_flush_batch(kernel, core, written, &mut batch).await;
          }
        }
      Ok(None) =>
        {}
      Err(err) =>
        {
        // SPEC §7.6: a write failure is logged at WARN and retried at the
        // next run. The rows keep their record times.
        tracing::warn!(target: "store", "persisted records write failed for {key}: {err}");
        written.remove(&key);
        kernel.persist().remark_dirty(&key);
        }
      }
    }
  transactions += write_flush_batch(kernel, core, written, &mut batch).await;
  transactions
  }

/// Write one batch of rendered vehicles in one transaction (SPEC §7.6,
/// decision E10). A failed transaction logs at WARN, re-marks every vehicle
/// of the batch and drops their `written` state, so the next run renders
/// and writes them again; the rows keep their record times. Returns the
/// number of transactions it began.
async fn write_flush_batch(kernel: &ovms_core::Core, core: &CoreStore, written: &mut HashMap<String, PersistWritten>, batch: &mut Vec<(String, ovms_store::VehicleFlush)>) -> usize
  {
  if batch.is_empty()
    {
    return 0;
    }
  let payloads: Vec<ovms_store::VehicleFlush> = batch.iter().map(|(_, flush)| flush.clone()).collect();
  let outcome = core.save_vehicles_records(&payloads).await;
  let keys: Vec<String> = batch.drain(..).map(|(key, _)| key).collect();
  match outcome
    {
    Ok(transactions) => transactions,
    Err(err) =>
      {
      for key in &keys
        {
        tracing::warn!(target: "store", "persisted records write failed for {key}: {err}");
        written.remove(key);
        kernel.persist().remark_dirty(key);
        }
      0
      }
    }
  }

/// The shutdown flush: every dirty vehicle, every row of it (SPEC §7.6),
/// then the batched sign-in times and push delivery attempts, all before
/// the stores close.
pub(crate) async fn persist_flush_all(shared: &Shared)
  {
  // The periodic writer finishes the flush it is in first (it stops at the
  // shutdown signal); the vehicles it took are written by it, not lost.
  let _flushing = shared.persist_lock.lock().await;
  tracing::info!(target: "store", "shutdown flush");
  let mut written = HashMap::new();
  persist_flush(&shared.kernel, &shared.core, &mut written).await;
  flush_logins(&shared.kernel, &shared.core).await;
  flush_push_usage(&shared.push).await;
  }

/// Render one vehicle's dirty rows (SPEC §7.6). The plain records are
/// rendered from the LiveStore in the module's units; the paranoid records
/// go as stored, never read. A row is written when its text changed, or —
/// at most every 5 minutes — when only its time moved. Returns the flush
/// payload, or `None` when the vehicle is gone or has nothing to write;
/// the caller writes the payloads in batched transactions (decision E10).
async fn render_vehicle(kernel: &ovms_core::Core, core: &CoreStore, written: &mut HashMap<String, PersistWritten>, key: &str) -> Result<Option<ovms_store::VehicleFlush>, ovms_store::StoreError>
  {
  let Some(cached) = kernel.registry().vehicle(key)
  else
    {
    // The vehicle is gone; the store rows went with the delete cascade.
    kernel.persist().drop_vehicle(key);
    written.remove(key);
    return Ok(None);
    };
  let username = cached.owner_username.as_str();
  let vehicle = cached.vehicle_id.as_str();
  let (ptoken, last_update) = kernel.persist().state(key);
  // The candidate codes: every code the LiveStore holds metrics for — a
  // `v2.*` name, or a name a field table carries, which covers an MQTT
  // uplink whose records render from its metrics — plus the paranoid slots.
  let mut times: std::collections::BTreeMap<u8, i64> = std::collections::BTreeMap::new();
  for item in kernel.live().metrics(username, vehicle)
    {
    let Some(name) = item.topic.rsplit("/metric/").next().and_then(ovms_core::metric_path_to_name)
    else
      {
      continue;
      };
    let ovms_core::LiveWrite::Metric(entry) = item.entry
    else
      {
      continue;
      };
    let mut codes = Vec::new();
    if let Some(name) = ovms_core::parse_v2_name(&name)
      {
      match name
        {
        ovms_core::V2Name::Raw { code } => push_code(&mut codes, code),
        ovms_core::V2Name::Indexed { code, .. } => push_code(&mut codes, code),
        }
      }
    else
      {
      codes.extend(ovms_v2::codes_for_metric(&name));
      }
    for code in codes
      {
      times.entry(code).and_modify(|held| *held = (*held).max(entry.updated)).or_insert(entry.updated);
      }
    }
  let mut unit = ovms_v2::Unit::Km;
  if let Some(flag) = kernel.live().metric(username, vehicle, &ovms_core::metric_name_to_path("v2.S.1").unwrap_or_default()).map(|entry| entry.value)
    {
    unit = ovms_v2::Unit::parse(&flag);
    }
  let paranoid = kernel.persist().paranoid_records(key);
  let mut codes: std::collections::BTreeSet<u8> = times.keys().copied().collect();
  codes.extend(paranoid.iter().map(|(code, _)| *code));
  let get = |name: &str| ->
    Option<String>
    {
    let path = ovms_core::metric_name_to_path(name)?;
    kernel.live().metric(username, vehicle, &path).map(|entry| entry.value)
    };
  let state = written.entry(key.to_string()).or_default();
  let refresh_due = state.refreshed.is_none_or(|at| at.elapsed() >= PERSIST_REFRESH);
  let mut rows = Vec::new();
  let mut touched = false;
  for code in &codes
    {
    if let Some((_, record)) = paranoid.iter().find(|(slot, _)| slot == code)
      {
      // The paranoid row is written when it differs from the last write,
      // token included: a new `ET` invalidates the old rows.
      let fresh = WrittenRow
        {
        text: record.msg.clone(),
        time: record.msg_time,
        paranoid: true,
        ptoken: record.ptoken.clone(),
        };
      if state.rows.get(code) != Some(&fresh)
        {
        rows.push(ovms_store::NewVehicleRecord
          {
          code: *code as char,
          msg: record.msg.clone(),
          msg_time: record.msg_time,
          paranoid: true,
          ptoken: record.ptoken.clone(),
          });
        state.rows.insert(*code, fresh);
        touched = true;
        }
      continue;
      }
    let Some(time) = times.get(code)
    else
      {
      continue;
      };
    let text = ovms_v2::render_metrics_in(*code, get, unit);
    let fresh = WrittenRow
      {
      text: text.clone(),
      time: *time,
      paranoid: false,
      ptoken: String::new(),
      };
    match state.rows.get(code)
      {
      Some(old) if old.text == text && !old.paranoid =>
        {
        // SPEC §7.6: the text did not change; only the time refreshes, at
        // most every 5 minutes.
        if old.time != *time && refresh_due
          {
          rows.push(ovms_store::NewVehicleRecord
            {
            code: *code as char,
            msg: text,
            msg_time: *time,
            paranoid: false,
            ptoken: String::new(),
            });
          state.rows.insert(*code, fresh);
          // The row is overwritten with no token, as Perl's new row would
          // be (`ApiV2.pm:1228`); the seeded `m_ptoken` goes.
          kernel.persist().clear_plain_token(key, *code);
          touched = true;
          }
        }
      _ =>
        {
        rows.push(ovms_store::NewVehicleRecord
          {
          code: *code as char,
          msg: text.clone(),
          msg_time: *time,
          paranoid: false,
          ptoken: String::new(),
          });
        state.rows.insert(*code, fresh);
        // A record the module just sent replaces the stored row, token
        // included (`ApiV2.pm:1228` stores the session's token, empty until
        // an `ET` of this session).
        kernel.persist().clear_plain_token(key, *code);
        touched = true;
        }
      }
    }
  // A code that was written before but has no record now (its metrics were
  // deleted) loses its row, so a restart does not resurrect it.
  let stale: Vec<u8> = state.rows.keys().copied().filter(|code| !codes.contains(code)).collect();
  for code in stale
    {
    core.delete_vehicle_record(vehicle, code as char).await?;
    state.rows.remove(&code);
    touched = true;
    }
  if refresh_due && !rows.is_empty()
    {
    state.refreshed = Some(tokio::time::Instant::now());
    }
  // SPEC §7.6, decision 19: the vehicle row also carries the end of the
  // last module session. The hub holds it; `None` says the module is
  // connected again. A change writes the row at once (the module drop woke
  // the writer for exactly this).
  let disconnected = kernel.hubs().disconnected_at(username, vehicle);
  let disconnect_changed = state.disconnected != Some(disconnected);
  if disconnect_changed
    {
    touched = true;
    state.disconnected = Some(disconnected);
    }
  // The vehicle's own state: the latest-record time and the paranoid token.
  if touched || refresh_due || state.rows.is_empty()
    {
    return Ok(Some(ovms_store::VehicleFlush
      {
      vehicle_id: vehicle.to_string(),
      records: rows,
      last_update,
      ptoken,
      disconnected_at: disconnected,
      }));
    }
  Ok(None)
  }

/// Add a record code to the candidate list, when it fits in a byte.
fn push_code(codes: &mut Vec<u8>, code: char)
  {
  if let Ok(byte) = u8::try_from(code as u32)
    {
    codes.push(byte);
    }
  }

/// The loader's unpack callback (SPEC §7.6): the plain record rows of one
/// vehicle become their metric pairs, indexed by position in the slice the
/// core hands back. The unit is the module's own flag, from the vehicle's
/// stored `S` row (the rows arrive with `S` first); `K` when there is none.
pub(crate) fn load_unpack(rows: &[&ovms_store::VehicleRecordRow]) -> Vec<(usize, Vec<(String, String)>)>
  {
  let unit = rows.iter().find(|row| row.code == 'S').map_or(ovms_v2::Unit::Km, |row| ovms_v2::Unit::parse(row.msg.split(',').nth(1).unwrap_or("K")));
  rows.iter().enumerate().map(|(index, row)|
    {
    let code = u8::try_from(row.code as u32).unwrap_or(b'?');
    (index, ovms_v2::unpack(code, &row.msg, unit).metrics)
    }).collect()
  }

/// SPEC §7.5: the once-a-minute flush of the MP utilisation counters into
/// the `*-OVM-Utilisation` history rows (Perl `_db_housekeep`,
/// `DbDBI.pm:94-137`). A write failure is logged; the counters are back
/// with the next minute's traffic.
pub(crate) fn utilisation(shared: &Arc<Shared>) -> JoinHandle<()>
  {
  let kernel = shared.kernel.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      kernel.flush_utilisation().await;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(UTILISATION_INTERVAL) => {}
        }
      }
    })
  }

/// SPEC §7.5: the writer side of the unacknowledged-history write queue. A
/// full queue drops and counts at enqueue (the core owns that); the writers
/// only write. At shutdown everything drains before the store closes, for
/// at most `drain`; what is left then is counted in `records_dropped` and
/// logged with its count (round A15). Once every 10 s the router logs the
/// queue's arrivals and drain at debug (round A15 instrumentation).
///
/// Round A15: the writes run concurrently, `HISTORY_WRITE_CONCURRENCY` of
/// them at most. The store round trips decide the drain — one 50-row batch
/// measured about 450 ms on the soak's MariaDB link, 112 rows a second for
/// one writer, under the 10k soak's arrival of about 520 — and the
/// concurrent writers drain about 900 a second, over it. The router hands
/// each record to the shard of its vehicle id (FNV-1a), so the records of
/// one key stay in one shard's FIFO and their order never depends on which
/// writer commits first; each shard channel holds a share of the
/// configured queue size.
pub(crate) fn history_writer(kernel: &ovms_core::Core, history: HistoryStore, shutdown: tokio::sync::watch::Receiver<bool>, drain: std::time::Duration) -> Option<JoinHandle<()>>
  {
  let mut inbox = kernel.take_history_inbox()?;
  let pause = kernel.history_pause_receiver();
  let kernel = kernel.clone();
  // SEC0-5: each shard channel holds its share of the configured queue
  // records, `queue_records / 8` (at least 1), so the shards together
  // never hold more than `queue_records`. A paused writer stops the router
  // too (the select guards on `pause`), so a pause keeps every record in
  // the main queue, where the shutdown drain counts it.
  let capacity = shard_queue_capacity(kernel.history_queue_capacity());
  let pending = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let mut shard_tx = Vec::with_capacity(HISTORY_WRITE_CONCURRENCY);
  let mut workers = Vec::with_capacity(HISTORY_WRITE_CONCURRENCY);
  for _ in 0..HISTORY_WRITE_CONCURRENCY
    {
    let (tx, rx) = mpsc::channel::<NewHistory>(capacity);
    shard_tx.push(tx);
    workers.push(tokio::spawn(shard_writer(kernel.clone(), history.clone(), rx, shutdown.clone(), pause.clone(), drain, pending.clone())));
    }
  Some(tokio::spawn(async move
    {
    let mut shutdown = shutdown;
    let mut pause = pause;
    drop(pause.borrow_and_update());
    let mut stats = tokio::time::interval(std::time::Duration::from_secs(10));
    stats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: (u64, u64, u64, u64) = (0, 0, 0, 0);
    loop
      {
      if *shutdown.borrow()
        {
        break;
        }
      tokio::select!
        {
        biased;
        _ = shutdown.changed() => {}
        // The pause guard keeps `recv` unpolled while the test hook holds
        // the writer, so no record leaves the queue (SPEC §7.5 test).
        _ = pause.changed() => {}
        _ = stats.tick() =>
          {
          let totals = kernel.history_rate_totals();
          let depth = inbox.len() + pending.load(std::sync::atomic::Ordering::Relaxed);
          tracing::debug!(target: "history", "history rate: queue depth={} arrivals/s={} log/s={} written/s={} dropped total={}", depth, (totals.0.saturating_sub(last.0)) / 10, (totals.1.saturating_sub(last.1)) / 10, (totals.2.saturating_sub(last.2)) / 10, totals.3);
          last = totals;
          }
        record = inbox.recv(), if !*pause.borrow() =>
          {
          match record
            {
            Some(record) =>
              {
              // SEC0-5: the writer side took the record out of the queue;
              // the bytes reserved for it on enqueue are released.
              kernel.release_history_record(&record);
              // Same vehicle, same shard: the shard's FIFO keeps the
              // records of one key in arrival order. A full shard queue
              // waits here, so the backpressure stays inside the main
              // queue's accounting.
              let slot = shard_of(&record.vehicle_id);
              if shard_tx[slot].send(record).await.is_err()
                {
                break;
                }
              pending.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
              }
            None => break,
            }
          }
        }
      }
    // The shutdown drain: the queue's records go to their shards, waiting
    // while a shard queue is full — a shard that is merely busy writing
    // frees a slot within the drain deadline — and the workers then see
    // the end of their streams and drain. A shard that cannot take a
    // record (its writer is paused, or it has stopped) has records that
    // cannot be written in time, and they are counted here. Each worker
    // returns what it could not write in time; the total is counted lost
    // and logged once (SPEC §7.5).
    let mut lost_now = 0u64;
    while let Ok(record) = inbox.try_recv()
      {
      // SEC0-5: the record leaves the queue accounting as it is handed on.
      kernel.release_history_record(&record);
      let slot = shard_of(&record.vehicle_id);
      let mut record = Some(record);
      loop
        {
        let current = record.take().expect("the record waits until a shard takes it");
        match shard_tx[slot].try_send(current)
          {
          Ok(()) =>
            {
            pending.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            break;
            }
          // A busy shard frees a slot as its writer drains; a paused
          // shard never does, and the deadline counts the record lost.
          Err(tokio::sync::mpsc::error::TrySendError::Full(current)) =>
            {
            if tokio::time::timeout(drain, shard_tx[slot].reserve()).await.is_err()
              {
              lost_now += 1;
              break;
              }
            record = Some(current);
            }
          Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) =>
            {
            lost_now += 1;
            break;
            }
          }
        }
      }
    drop(shard_tx);
    let mut lost = lost_now;
    for worker in workers
      {
      if let Ok(count) = worker.await
        {
        lost += count;
        }
      }
    if lost > 0
      {
      kernel.note_history_lost(lost);
      tracing::warn!(target: "history", "the history writer did not drain in time; {lost} records lost");
      }
    }))
  }

/// How many batch writes run at once (round A15). The drain is bound by the
/// store's round trips — one 50-row batch took about 450 ms on the soak's
/// MariaDB link, so one writer drained 112 rows a second, under the
/// measured arrival of about 520 — and eight concurrent writers drain about
/// 900 a second, over it. Eight also stays inside the default pool of 32.
const HISTORY_WRITE_CONCURRENCY: usize = 8;

/// SEC0-5: the channel size of one shard: its share of the configured
/// queue records, `queue_records / HISTORY_WRITE_CONCURRENCY` (at least
/// 1), so the shards together never hold more than `queue_records` on top
/// of the main queue.
fn shard_queue_capacity(queue_records: usize) -> usize
  {
  (queue_records / HISTORY_WRITE_CONCURRENCY).max(1)
  }

/// The shard of a vehicle id: FNV-1a, so the same id always lands in the
/// same shard and its records keep their arrival order.
fn shard_of(vehicle_id: &str) -> usize
  {
  let mut hash = 0x811c_9dc5u32;
  for byte in vehicle_id.as_bytes()
    {
    hash ^= u32::from(*byte);
    hash = hash.wrapping_mul(0x0100_0193);
    }
  usize::try_from(hash % HISTORY_WRITE_CONCURRENCY as u32).unwrap_or(0)
  }

/// One shard's writer: the classic loop over its own queue — gather up to
/// `HISTORY_WRITE_BATCH` rows, write, repeat — and, once shutdown is
/// signaled, a drain until the deadline. Returns the records it could not
/// write in time.
async fn shard_writer(kernel: ovms_core::Core, history: HistoryStore, mut inbox: mpsc::Receiver<NewHistory>, shutdown: tokio::sync::watch::Receiver<bool>, pause: tokio::sync::watch::Receiver<bool>, drain: std::time::Duration, pending: Arc<std::sync::atomic::AtomicUsize>) -> u64
  {
  let mut shutdown = shutdown;
  let mut pause = pause;
  drop(pause.borrow_and_update());
  loop
    {
    if *shutdown.borrow()
      {
      return drain_shard(&kernel, &history, &mut inbox, &pause, drain, &pending).await;
      }
    tokio::select!
      {
      biased;
      _ = shutdown.changed() => {}
      // The pause guard keeps `recv` unpolled while the test hook holds
      // the writer, so no record leaves the queue (SPEC §7.5 test).
      _ = pause.changed() => {}
      record = inbox.recv(), if !*pause.borrow() =>
        {
        match record
          {
          Some(first) =>
            {
            pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            write_batch(&kernel, &history, &mut inbox, first, &pending).await;
            }
          None => return 0,
          }
        }
      }
    }
  }

/// The shutdown drain of one shard (round A15): write until the shard's
/// queue is closed and empty or the deadline passes. The channel closes
/// only after the router has forwarded everything, so an empty channel
/// alone proves nothing yet. The writer's pause hook holds here too — a
/// parked writer cannot drain. What the deadline leaves is returned; the
/// router counts and logs the total (SPEC §7.5).
async fn drain_shard(kernel: &ovms_core::Core, history: &HistoryStore, inbox: &mut mpsc::Receiver<NewHistory>, pause: &tokio::sync::watch::Receiver<bool>, drain: std::time::Duration, pending: &Arc<std::sync::atomic::AtomicUsize>) -> u64
  {
  let deadline = tokio::time::Instant::now() + drain;
  loop
    {
    if inbox.is_closed() && inbox.is_empty()
      {
      return 0;
      }
    if tokio::time::Instant::now() >= deadline
      {
      let held = inbox.len();
      while inbox.try_recv().is_ok()
        {
        pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        }
      return u64::try_from(held).unwrap_or(u64::MAX);
      }
    if *pause.borrow()
      {
      tokio::time::sleep(std::time::Duration::from_millis(20)).await;
      continue;
      }
    match inbox.recv().await
      {
      Some(first) =>
        {
        pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        write_batch(kernel, history, inbox, first, pending).await;
        }
      None => return 0,
      }
    }
  }

/// Gather up to `HISTORY_WRITE_BATCH` more records from the shard's queue
/// and write them as one batch. On failure the batch counts as lost (SPEC
/// §7.1); on success the delivery waiters of every committed vehicle are
/// re-woken (SPEC §7.5, §26.14).
async fn write_batch(kernel: &ovms_core::Core, history: &HistoryStore, inbox: &mut mpsc::Receiver<NewHistory>, first: NewHistory, pending: &Arc<std::sync::atomic::AtomicUsize>)
  {
  let mut batch = vec![first];
  while batch.len() < ovms_core::HISTORY_WRITE_BATCH
    {
    match inbox.try_recv()
      {
      Ok(record) =>
        {
        pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        batch.push(record);
        }
      Err(_) => break,
      }
    }
  // R2-4: a record for a vehicle the registry no longer knows is dropped
  // without a count. The removal already deleted that vehicle's history
  // rows (SPEC §9.1 step 5); a re-created id must not inherit the old ones,
  // and a record the removal voided is neither a refusal nor a lost record
  // (SPEC §7.1).
  batch.retain(|record| kernel.registry().vehicle(&record.vehicle_id).is_some());
  if batch.is_empty()
    {
    return;
    }
  if let Err(err) = history.append_batch(&batch).await
    {
    // SPEC §7.1: every record of the failed batch was received and not
    // kept, so each one counts in `records_dropped`. A batch refused
    // because `history.backend = "none"` returns `Ok` and never counts.
    tracing::error!(target: "history", "history writer: {err}");
    kernel.note_history_lost(batch.len() as u64);
    }
  else
    {
    // Round A15 instrumentation: the drain side of the debug rate line.
    kernel.note_history_written(batch.len() as u64);
    // SPEC §7.5, §26.14: the commit is what the stored-list subscriptions
    // wait for. Their delivery events raced this write; one event per
    // committed vehicle re-wakes them now that the rows are readable.
    let written: std::collections::BTreeSet<&str> = batch.iter().map(|record| record.vehicle_id.as_str()).collect();
    for vehicle in written
      {
      kernel.history_committed(vehicle);
      }
    }
  }

/// Open the core store and log the engine, version, database, TLS mode and
/// pool size it connected with.
pub(crate) async fn open_core(config: &Config) -> Result<CoreStore, String>
  {
  let (engine, url, password_file) = core_target(config)?;
  // SPEC §14, decision D32: the pool acquire timeout, read once at startup.
  let acquire = config.limits.db_acquire_seconds;
  let (store, info) = CoreStore::connect_max_acquire(engine, &url, &password_file, config.core_db.max_connections, acquire).await.map_err(|err| format!("core_db: {err}"))?;
  if info.ssl_mode.is_empty()
    {
    tracing::info!(target: "store", "{} {} {} pool={}", info.engine, info.version, info.database, ovms_store::pool_max(config.core_db.max_connections, engine));
    }
  else
    {
    tracing::info!(target: "store", "{} {} {} ssl-mode={} pool={}", info.engine, info.version, info.database, info.ssl_mode, ovms_store::pool_max(config.core_db.max_connections, engine));
    }
  Ok(store)
  }

/// The `core_db` target of a config: engine, URL and password file. The
/// server and `import-perl` (SPEC §18) both open the store from this.
pub(crate) fn core_target(config: &Config) -> Result<(Engine, String, String), String>
  {
  let engine = match config.core_db.backend
    {
    CoreBackend::Sqlite => Engine::Sqlite,
    CoreBackend::Mysql => Engine::Mysql,
    };
  let url = match config.core_db.backend
    {
    CoreBackend::Sqlite => config.core_db_url(),
    CoreBackend::Mysql if config.core_db.url.is_empty() => return Err("core_db.url is required when backend is mysql".to_string()),
    CoreBackend::Mysql => config.core_db.url.clone(),
    };
  Ok((engine, url, config.core_db.password_file.clone()))
  }

/// The `history` target of a config: engine and URL. `import-perl --history`
/// (SPEC §18) opens the same store the server would.
pub(crate) fn history_target(config: &Config) -> Result<(Engine, String), String>
  {
  let engine = match config.history.backend
    {
    HistoryBackend::None => return Err("history.backend is none".to_string()),
    HistoryBackend::Sqlite => Engine::Sqlite,
    HistoryBackend::Mysql if config.history.url.is_empty() => return Err("history.url is required when backend is mysql".to_string()),
    HistoryBackend::Mysql => Engine::Mysql,
    };
  Ok((engine, config.history_url()))
  }

/// Open the history store — a no-op store when `history.backend` is `none`
/// — and log the engine, version, database, TLS mode and pool size.
pub(crate) async fn open_history(config: &Config) -> Result<HistoryStore, String>
  {
  if config.history.backend == HistoryBackend::None
    {
    tracing::info!(target: "history", "none");
    return Ok(HistoryStore::none());
    }
  let (engine, url) = history_target(config)?;
  // SPEC §14, decision D32: the pool acquire timeout, read once at startup.
  let acquire = config.limits.db_acquire_seconds;
  let (store, info) = HistoryStore::connect_max_acquire(engine, &url, &config.history.password_file, config.history.max_connections, acquire).await.map_err(|err| format!("history: {err}"))?;
  if info.ssl_mode.is_empty()
    {
    tracing::info!(target: "history", "{} {} {} pool={}", info.engine, info.version, info.database, ovms_store::pool_max(config.history.max_connections, engine));
    }
  else
    {
    tracing::info!(target: "history", "{} {} {} ssl-mode={} pool={}", info.engine, info.version, info.database, info.ssl_mode, ovms_store::pool_max(config.history.max_connections, engine));
    }
  Ok(store)
  }

#[cfg(test)]
mod tests
  {
  use super::shard_queue_capacity;

  /// SEC0-5: the 8 shard channels share the configured queue records,
  /// `queue_records / 8` each (at least 1), so the shards together never
  /// hold more than `queue_records`.
  #[test]
  fn history_shards_share_queue_records()
    {
    assert_eq!(shard_queue_capacity(8192), 1024, "the default queue shares out over 8 shards");
    assert_eq!(shard_queue_capacity(80), 10);
    assert_eq!(shard_queue_capacity(9), 1, "9 / 8 is 1 each, 8 in total");
    assert_eq!(shard_queue_capacity(8), 1);
    assert_eq!(shard_queue_capacity(3), 1, "below one record per shard, at least 1");
    assert_eq!(shard_queue_capacity(0), 1, "at least 1");
    }
  }
