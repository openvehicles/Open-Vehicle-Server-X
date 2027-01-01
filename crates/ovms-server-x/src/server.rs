// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Process lifetime: config swap, supervision, signals, and shutdown.
//!
//! A panicking listener or supervisor task is logged and the process exits
//! non-zero. A panicking connection task is logged and that connection closes.
//! Tasks are not restarted. Accept errors are retried.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::
  {
  atomic::
    {
    AtomicBool,
    AtomicU16,
    AtomicU64,
    AtomicUsize,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use arc_swap::ArcSwap;
use ovms_http::
  {
  router,
  App,
  HelloLimits,
  HourGate,
  HttpServices,
  HttpSettings,
  HttpSnapshot,
  ListenPorts,
  MinuteGate,
  MqttAdmit,
  MqttHand,
  MqttReady,
  ReloadHook,
  };
use tokio::sync::
  {
  oneshot,
  watch,
  };
use tokio::task::
  {
  AbortHandle,
  JoinHandle,
  };
use tokio_rustls::TlsAcceptor;

use crate::config::
  {
  refused_keys,
  Config,
  EmailVerification,
  MailTransport,
  Registration,
  SmtpTls,
  Captcha,
  };
use crate::limits::
  {
  AddressBook,
  SourceBook,
  };
use crate::listen::open_listeners;
use crate::log::
  {
  scope,
  LogLocal,
  LogSettings,
  };
use crate::stores;
use crate::tls::HotCert;
use crate::VERSION;
use ovms_auth::Auth;
use ovms_core::Core;
use ovms_store::
  {
  unix_ms,
  CoreStore,
  HistoryStore,
  };

const SHUTDOWN_DRAIN: Duration = Duration::from_secs(5);

/// The state every listener, connection task, and background task shares,
/// held in one `Arc`.
pub(crate) struct Shared
  {
  pub config: Arc<ArcSwap<Config>>,
  pub log: Arc<ArcSwap<LogSettings>>,
  pub path: Option<PathBuf>,
  pub addresses: AddressBook,
  pub preauth_sources: SourceBook,
  pub acceptor: Option<TlsAcceptor>,
  pub hot: Mutex<Option<Arc<HotCert>>>,
  pub http: App,
  pub https: App,
  pub https_port: Arc<AtomicU16>,
  pub(crate) shutdown_tx: watch::Sender<bool>,
  pub fatal: AtomicBool,
  pub ids: AtomicU64,
  pub inflight: Arc<AtomicUsize>,
  pub mp_live: Arc<AtomicUsize>,
  pub http_live: Arc<AtomicUsize>,
  pub local: LogLocal,
  pub(crate) core: CoreStore,
  pub(crate) history: HistoryStore,
  /// The one unacknowledged-history writer task (SPEC §7.5). It drains the
  /// queue on shutdown, before the history store closes.
  pub(crate) history_writer: Mutex<Option<JoinHandle<()>>>,
  pub(crate) kernel: Core,
  pub(crate) auth: Auth,
  pub(crate) mail: ovms_mail::Mailer,
  pub(crate) push: ovms_push::PushHandle,
  /// Stage 5 SEC0-3: the confirmation-mail budget, shared with the MQTT
  /// broker and the HTTP services so every path spends the same hour.
  pub(crate) push_confirm: ovms_push::ConfirmBudget,
  pub(crate) sessions: crate::session::Directory,
  pub(crate) mqtt: ovms_mqtt::Broker,
  ws: ovms_http::WsBoard,
  /// The HTTP services handle, kept so the bound MQTT ports can be published
  /// once the listeners exist. The apps hold clones of the same handle.
  mqtt_ports: HttpServices,
  demo: std::sync::Arc<tokio::sync::Mutex<Option<ovms_democar::Demo>>>,
  /// Every tracked task by connection id, inserted and removed in O(1)
  /// (review 1, R1-16: no `retain` over the whole list per connect/close).
  tasks: Mutex<HashMap<u64, Tracked>>,
  next_task: AtomicU64,
  /// SPEC §7.6: held by the periodic persisted-records writer for each
  /// flush and taken by the shutdown flush, so the shutdown waits for a
  /// flush in progress instead of racing it past the store close (the
  /// vehicles that flush had taken were lost with "closed pool").
  pub(crate) persist_lock: tokio::sync::Mutex<()>,
  /// Test hook (R2-3): when held, a login that has authenticated parks here,
  /// between the registry read and the seat insert, until it is released, so
  /// a test can run a removal inside that window.
  pub(crate) seat_hold: SeatHold,
  /// Test hook (stage 8 x1): the persist-lock hold, see `FlushHold`.
  pub(crate) flush_hold: FlushHold,
  /// Test hook (review 1, R1-16): the insert and remove operations on the
  /// task map, so a test can prove each costs one map operation.
  #[cfg(test)]
  task_ops: AtomicU64,
  /// SPEC §33.6: last-written metric values of the sampler.
  pub(crate) samples: crate::sample::SampleState,
  }

/// The HTTP services handle, for the discussion routes' grant panel (SPEC
/// section 26.5). The apps hold clones of the same handle.
#[cfg(any(feature = "support", feature = "forum"))]
impl Shared
  {
  pub(crate) fn services(&self) -> &HttpServices
    {
    &self.mqtt_ports
    }
  }

/// The R2-3 seat-insert hold: the flag the waiter polls and the notify that
/// wakes it.
pub(crate) struct SeatHold
  {
  pub held: AtomicBool,
  pub release: tokio::sync::Notify,
  }

/// Test hook (stage 8 x1): a holder parked on `persist_lock` — what the
/// periodic persisted-records writer holds for each flush — so a test can
/// prove the shutdown flush waits for a flush in progress (stage 7
/// `7d3cf62`) behind a flush that is genuinely in progress.
pub(crate) struct FlushHold
  {
  /// Set while the holder must keep the lock.
  pub held: AtomicBool,
  /// Set by the holder once it holds the lock.
  pub acquired: AtomicBool,
  }

/// The fan-out of a session close to the MP directory, the MQTT broker,
/// the v2 WebSocket board, and the v1 cookie sessions.
struct SessionHub
  {
  kernel: Core,
  sessions: crate::session::Directory,
  mqtt: ovms_mqtt::Broker,
  ws: ovms_http::WsBoard,
  v1: ovms_http::V1Sessions,
  }

impl SessionHub
  {
  /// The shared close for `close_vehicle` and `end_vehicle`: every MP,
  /// MQTT, and v2-WebSocket session on the vehicle, as the SPEC §9.1 count.
  fn finish_vehicle(&self, vehicle_id: &str, reason: &'static str) -> usize
    {
    // SPEC §9.1: the INFO line counts the sessions the removal closes.
    ovms_core::SessionWatch::close_vehicle(&self.sessions, vehicle_id)
      + self.mqtt.close_vehicle_sessions(vehicle_id, reason == "deleted")
      + self.ws.vehicle(vehicle_id, reason)
    }
  }

impl ovms_core::SessionWatch for SessionHub
  {
  /// A user's account is gone or signed out everywhere: every session it
  /// holds, across MP, MQTT, v2-WebSocket, and v1, closes (SPEC §9.1).
  fn close_user(&self, username: &str) -> usize
    {
    // SPEC §9.1: the v1 `ovmsapisession` cookies go with the account, so
    // the count joins the MP, MQTT and v2-WebSocket sessions. SPEC §8.3:
    // the v1 peers the closed sessions and parameter peers held are
    // released with them, so the module sees the app count fall.
    let kernel = self.kernel.clone();
    let owner = username.to_string();
    ovms_core::SessionWatch::close_user(&self.sessions, username)
      + self.mqtt.close_user(username)
      + self.ws.user(username)
      + self.v1.drop_user(username, move |vehicle, peer| kernel.remove_peer(&owner, vehicle, peer))
    }

  /// The vehicle became unavailable: every session on it closes.
  fn close_vehicle(&self, vehicle_id: &str) -> usize
    {
    self.finish_vehicle(vehicle_id, "unavailable")
    }

  /// The vehicle ended for `reason` (for example deleted): every session
  /// on it closes.
  fn end_vehicle(&self, vehicle_id: &str, reason: &'static str) -> usize
    {
    self.finish_vehicle(vehicle_id, reason)
    }

  /// SPEC §8.4: a grant ended for one grantee. Only that grantee's WebSocket
  /// subscriptions on the vehicle end; the module's sessions and the owner's
  /// stay, because the vehicle itself did not change.
  fn end_grant(&self, grantee: &str, vehicle_id: &str) -> usize
    {
    if grantee.is_empty()
      {
      return 0;
      }
    self.ws.grant_ended(grantee, vehicle_id);
    1
    }

  /// SPEC §25 decision 22: the owner changed. The module's MP and MQTT
  /// sessions and the old owner's app sessions for the vehicle close; the
  /// module reconnects by itself. The MQTT wildcard subscriptions of the
  /// old owner end with the move (SPEC §7.1: the old prefix holds nothing
  /// of the vehicle afterwards), and the old owner's v1 peers for the
  /// vehicle are released, their cookies staying (SPEC §8.3).
  fn moved_vehicle(&self, vehicle_id: &str, old_owner: &str) -> usize
    {
    let kernel = self.kernel.clone();
    let owner = old_owner.to_string();
    ovms_core::SessionWatch::moved_vehicle(&self.sessions, vehicle_id, old_owner)
      + self.mqtt.close_vehicle_sessions(vehicle_id, true)
      + self.ws.vehicle(vehicle_id, "unavailable")
      + self.v1.release_vehicle(old_owner, vehicle_id, move |vehicle, peer| kernel.remove_peer(&owner, vehicle, peer))
    }

  /// A credential was removed: the sessions that logged in with it end.
  fn close_credential(&self, credential_id: &str)
    {
    ovms_core::SessionWatch::close_credential(&self.sessions, credential_id);
    self.mqtt.close_credential(credential_id);
    }

  /// A password changed: the MQTT sessions that authenticated with the old
  /// one end (a reconnect must re-authenticate).
  fn close_password(&self, username: &str)
    {
    self.mqtt.close_password(username);
    }
  }

/// One tracked task and its abort handle, for the shutdown abort-all.
struct Tracked
  {
  abort: AbortHandle,
  }

/// The live config view the HTTP apps read per request, so a reload
/// applies without a restart.
struct LiveHttp
  {
  config: Arc<ArcSwap<Config>>,
  https_port: Arc<AtomicU16>,
  }

/// The account-mail feature flags for a config (SPEC §9.1). Registration
/// needs `auth.registration = open` and configured mail; password reset and
/// email verification additionally need `http.public_url`. Review S18: with
/// verification required, registration needs `http.public_url` too — the
/// verification link can only be built from it, and an account registered
/// without one could never prove its address.
pub(crate) fn auth_feature_flags(config: &Config) -> (bool, bool, bool, bool)
  {
  let mail = config.mail.configured();
  let public = !config.http.public_url.is_empty();
  let verification_buildable = public || config.auth.email_verification != EmailVerification::Required;
  (
  config.auth.registration == Registration::Open && mail && verification_buildable,
  mail && public,
  config.auth.email_verification != EmailVerification::Off && mail && public,
  config.auth.email_verification == EmailVerification::Required && mail && public,
  )
  }

/// Review S18: the one startup WARN for an empty `http.public_url`. When
/// mail is configured and verification is required, registration closes
/// with verification — no verification link can be built — and the WARN
/// says so, instead of leaving registration silently open.
pub(crate) fn public_url_warnings(config: &Config) -> Vec<String>
  {
  let base = "http.public_url is empty; password reset, email verification, OIDC, and passkeys stay disabled";
  if config.mail.configured()
    && config.auth.email_verification == EmailVerification::Required
    && config.auth.registration == Registration::Open
    {
    vec![format!("{base}, and registration is closed because no verification link can be built")]
    }
  else
    {
    vec![base.to_string()]
    }
  }

/// SPEC §26.6: discussion mail needs `[mail]` and `[http] public_url`.
/// Without either, no discussion mail is sent and one WARN names what is
/// missing. A build without the discussion features has nothing to warn
/// about, so the caller is feature-gated.
#[cfg(any(feature = "forum", feature = "support"))]
fn discussion_mail_warnings(config: &Config) -> Vec<String>
  {
  let mut warnings = Vec::new();
  if !config.mail.configured()
    {
    warnings.push("discussion mail is off: [mail] is not configured".to_string());
    }
  if config.http.public_url.trim().is_empty()
    {
    warnings.push("discussion mail is off: http.public_url is empty".to_string());
    }
  warnings
  }

impl HttpSettings for LiveHttp
  {
  /// The HTTP settings snapshot, read from the current config on every
  /// call, so a reload reaches the next request.
  fn load(&self) -> HttpSnapshot
    {
    let config = self.config.load();
    let port = self.https_port.load(Ordering::Acquire);
    let (registration, password_reset, email_verification, email_verification_required) = auth_feature_flags(&config);
    HttpSnapshot
      {
      body_bytes: config.limits.http_body_bytes,
      body_seconds: config.limits.http_body_seconds,
      redirect_to_https: config.http.redirect_to_https,
      public_url: config.http.public_url.clone(),
      https_port: if port == 0
        {
        None
        }
      else
        {
        Some(port)
        },
      cors_origins: config.http.cors_origins.clone(),
      trusted: config.trusted(),
      public_name: config.server.public_name.clone(),
      registration,
      password_reset,
      email_verification,
      email_verification_required,
      // SPEC §25 decision 22: the `mail` flag of `api.get`'s auth object.
      mail: config.mail.configured(),
      // SPEC §9.1: the `captcha` flag of `api.get`'s auth object.
      captcha: config.auth.captcha == Captcha::Altcha,
      // SPEC §17, §26.1: the built feature names, read once at start.
      features: crate::built_features().iter().map(|name| (*name).to_string()).collect(),
      registration_per_hour: config.limits.registration_per_hour,
      password_reset_per_hour: config.limits.password_reset_per_hour,
      totp_per_minute: config.limits.totp_per_minute,
      ceremony_per_minute: config.limits.login_per_minute,
      democar_public: config.democar.public,
      demo_owner: config.democar.owner.clone(),
      hello: HelloLimits
        {
        concurrent_calls: config.limits.ws_calls,
        subscriptions: config.limits.ws_subscriptions,
        inbound_message_bytes: config.limits.ws_inbound_bytes,
        outbound_message_bytes: config.limits.ws_outbound_bytes,
        outbound_queue_bytes: config.limits.ws_outbound_queue_bytes,
        credit_default: 4,
        credit_max: 64,
        min_interval_ms_default: 250,
        min_interval_ms_min: 50,
        ping_interval_s: config.limits.ws_ping_seconds,
        idle_timeout_s: config.limits.ws_idle_seconds,
        hello_timeout_s: config.limits.ws_hello_seconds,
        },
      ws_connections: config.limits.ws_connections,
      connections_per_account: config.limits.connections_per_account,
      mqtt_connections: config.limits.mqtt_connections,
      v1_session_seconds: config.http.v1_session_seconds,
      // SPEC §15, §25 decision 20: the location map, both hot-reloadable.
      map_tile_url: config.http.map_tile_url.clone(),
      catalogue_url: config.http.catalogue_url.clone(),
      map_attribution: config.http.map_attribution.clone(),
      // SPEC §12, §15: the UI base path, hot-reloadable.
      ui_path: config.http.ui_path.clone(),
      // SPEC §14 (owner 2026-12-19): the API key limit, hot-reloadable.
      api_keys_per_user: config.limits.api_keys_per_user,
      // SPEC §33.5: the metric-name caps of the two list parameters,
      // hot-reloadable.
      list_metrics_max: config.limits.list_metrics_max,
      metric_names_max: config.limits.metric_names_max,
      // SPEC §33.1: Expo registrations over HTTP v2, hot-reloadable.
      push_registrations_per_minute_per_user: config.limits.push_registrations_per_minute_per_user,
      // SPEC §33.9: the app settings limits, both hot-reloadable (read on
      // each request).
      appdata_bytes: config.limits.appdata_bytes,
      appdata_keys: config.limits.appdata_keys,
      // SPEC §33.6: the `app.metric_history` flag — the sampler runs when
      // the interval is on, the list holds names and a backend stores.
      metric_history: config.history.sample_minutes > 0
        && !config.history.sample_metrics.is_empty()
        && config.history.backend != crate::config::HistoryBackend::None,
      v1_rate_burst: config.limits.v1_rate_burst,
      v1_rate_per_minute: config.limits.v1_rate_per_minute,
      v1_rate_max: config.limits.v1_rate_max,
      push_targets_per_delivery: config.limits.push_targets_per_delivery,
      push_deliveries_per_minute: config.limits.push_deliveries_per_minute,
      notification_sends_per_minute_per_vehicle: config.limits.notification_sends_per_minute_per_vehicle,
      push_hub_body_bytes: config.limits.push_hub_body_bytes,
      grants_per_hour: config.limits.grants_per_hour,
      grants_per_vehicle: config.limits.grants_per_vehicle,
      grant_max_days: config.limits.grant_max_days,
      grant_mails_per_grantee_day: config.limits.grant_mails_per_grantee_day,
      module_summaries_per_vehicle: config.limits.module_summaries_per_vehicle,
      push_allowed_users: config.push_remote.allowed_users.clone(),
      // SPEC §15: the `v2.*` and `mqtt.*` listen ports `api.get` reports.
      connect: ListenPorts
        {
        mp: listen_port(&config.v2.listen),
        mp_tls: listen_port(&config.v2.tls_listen),
        mqtt: listen_port(&config.mqtt.listen),
        mqtt_tls: listen_port(&config.mqtt.tls_listen),
        },
      }
    }

  /// D32 (SPEC §14): the handler timeout, read live so a reload applies to
  /// new requests.
  fn handler_timeout_seconds(&self) -> u64
    {
    self.config.load().limits.handler_timeout_seconds
    }

  /// D32 (SPEC §14): the global WS outbound byte cap, read live.
  fn ws_outbound_total_bytes(&self) -> u64
    {
    self.config.load().limits.ws_outbound_total_bytes
    }

  /// SPEC §32 M11: the `[mcp]` settings, read live so a reload applies to
  /// the next request without a restart.
  fn mcp(&self) -> ovms_http::McpSettings
    {
    let config = self.config.load();
    ovms_http::McpSettings
      {
      enabled: config.mcp.enabled,
      raw_console: config.mcp.raw_console,
      command_wait_seconds: config.mcp.command_wait_seconds,
      }
    }
  }

/// The port of a `listen` address (`host:port`), 0 when the listener is off.
fn listen_port(listen: &str) -> u16
  {
  listen.rsplit(':').next().and_then(|port| port.parse().ok()).unwrap_or(0)
  }

/// The addresses the listeners bound; `None` for a listener that is off.
#[derive(Clone, Debug, Default)]
pub struct Bound
  {
  pub mp: Option<SocketAddr>,
  pub mp_tls: Option<SocketAddr>,
  pub http: Option<SocketAddr>,
  pub https: Option<SocketAddr>,
  pub mqtt: Option<SocketAddr>,
  pub mqtt_tls: Option<SocketAddr>,
  }

/// A handle onto the running server: reload, config access, and the test
/// hooks. Clones cheaply.
#[derive(Clone)]
pub struct ServerHandle
  {
  shared: Arc<Shared>,
  }

impl ServerHandle
  {
  /// Reloads the config file now — the same function a SIGHUP handler
  /// calls (SPEC §12).
  pub fn reload(&self) -> Result<(), String>
    {
    reload_shared(&self.shared)
    }

  /// A copy of the currently running config.
  pub fn config(&self) -> Config
    {
    self.shared.config.load_full().as_ref().clone()
    }

  /// Tests change settings that listeners read per connection. Production
  /// changes go through `reload`, which needs a config file. The core limits
  /// are pushed too, so a hot-reloadable limit (SPEC §12) applies without a
  /// restart, as it does on a real reload.
  pub fn set_config(&self, config: Config)
    {
    self.shared.kernel.set_limits(stores::core_limits(&config));
    self.shared.config.store(Arc::new(config.clone()));
    ovms_http::set_access_recheck_seconds(config.limits.ws_access_recheck_seconds);
    }

  /// A handle to the core.
  pub fn kernel(&self) -> ovms_core::Core
    {
    self.shared.kernel.clone()
    }

  /// Test hook: one metric-sampler step at `now_ms` (SPEC §33.6). The
  /// background task calls the same function.
  pub fn sample_metrics_step(&self, now_ms: i64)
    {
    crate::sample::step(&self.shared, now_ms);
    }

  /// A handle to the auth service.
  pub fn auth(&self) -> ovms_auth::Auth
    {
    self.shared.auth.clone()
    }

  /// Test hook: the mailer, so a test can flush the outbox before it reads
  /// the sink.
  pub fn mail(&self) -> ovms_mail::Mailer
    {
    self.shared.mail.clone()
    }

  /// Test hook: one unused-upload sweep, at the caller's clock.
  #[cfg(feature = "support")]
  pub async fn sweep_unused_uploads(&self, now: i64)
    {
    crate::stores::sweep_unused_uploads(&self.shared, now).await;
    }

  /// Test hook: one deleted-content purge pass, at the caller's clock. The
  /// hourly retention task calls the same function.
  #[cfg(any(feature = "forum", feature = "support"))]
  pub async fn sweep_deleted_content(&self, now: i64) -> ovms_store::PurgedContent
    {
    crate::stores::sweep_deleted_content(&self.shared, now).await
    }

  /// Test hook: one unused-registration pass, at the caller's clock. The
  /// hourly retention task calls the same function (SPEC §33.13).
  pub async fn sweep_unused_registrations(&self, now: i64) -> ovms_push::UnusedSweep
    {
    crate::stores::sweep_unused_registrations(&self.shared, now).await
    }

  /// Run one auto-close pass now (tests). The hourly task calls the same
  /// function at startup and then every hour.
  #[cfg(feature = "support")]
  pub async fn auto_close_pass(&self, now: i64)
    {
    crate::discuss::auto_close_pass(&self.shared, now).await;
    }

  /// Test hook (R2-3): while held, an authenticated login parks between the
  /// registry read and the seat insert, so a test can run a removal inside
  /// that window.
  pub fn hold_seats(&self, hold: bool)
    {
    self.shared.seat_hold.held.store(hold, Ordering::Release);
    }

  /// Releases the logins parked by `hold_seats`.
  pub fn release_seats(&self)
    {
    self.shared.seat_hold.held.store(false, Ordering::Release);
    self.shared.seat_hold.release.notify_waiters();
    }

  /// Test hook (stage 8 x1): the shutdown settle — the close of the module
  /// sessions, the shutdown time and the final flush — exactly what the
  /// signal path runs at the end of `serve`, so a test can drive the
  /// ordering directly, without a signal. The settle logs under the
  /// server's own scope, so the captured log holds its lines in order.
  pub async fn shutdown_settle(&self)
    {
    crate::log::scope(self.shared.local.clone(), shutdown_settle(&self.shared)).await;
    }

  /// Test hook (stage 8 x1): park a holder on `persist_lock` — what the
  /// periodic writer holds for each flush — so a test can prove the
  /// shutdown flush waits for a flush in progress (stage 7 `7d3cf62`).
  /// `persist_flush_held` reports the holder on the lock;
  /// `release_persist_flush` lets it go.
  pub fn hold_persist_flush(&self)
    {
    let shared = self.shared.clone();
    self.shared.flush_hold.acquired.store(false, Ordering::Release);
    self.shared.flush_hold.held.store(true, Ordering::Release);
    tokio::spawn(async move
      {
      let _guard = shared.persist_lock.lock().await;
      shared.flush_hold.acquired.store(true, Ordering::Release);
      while shared.flush_hold.held.load(Ordering::Acquire)
        {
        tokio::time::sleep(Duration::from_millis(10)).await;
        }
      });
    }

  /// Test hook: whether the persist-lock holder holds the lock.
  pub fn persist_flush_held(&self) -> bool
    {
    self.shared.flush_hold.acquired.load(Ordering::Acquire)
    }

  /// Test hook: the persist-lock holder lets the lock go.
  pub fn release_persist_flush(&self)
    {
    self.shared.flush_hold.held.store(false, Ordering::Release);
    }

  /// The core store. Tests drive the retention sweep and the discussion
  /// pages directly; the daily task is the only production caller.
  #[cfg(any(test, feature = "support", feature = "forum"))]
  pub fn core(&self) -> ovms_store::CoreStore
    {
    self.shared.core.clone()
    }

  /// Test hook: the stored password hash of one account, if it has one.
  #[cfg(test)]
  pub async fn password_hash(&self, username: &str) -> Option<String>
    {
    self.shared.core.get_user_by_username(username).await.ok().and_then(|user| user.password_hash)
    }

  /// Test hook: whether a supervisor task has panicked fatally.
  #[cfg(test)]
  pub fn fatal(&self) -> bool
    {
    self.shared.fatal.load(Ordering::Acquire)
    }

  /// Spawns a connection task that panics. Used to prove the process stays up.
  #[cfg(test)]
  pub fn poke_connection_panic(&self)
    {
    let task = tokio::spawn(async
      {
      panic!("connection task");
      });
    track_connection(&self.shared, task, "#9@127.0.0.1:1/http".to_string());
    }

  /// Spawns a tracked connection task that finishes at once. Test hook for
  /// the task-map insert/remove counters (review 1, R1-16).
  #[cfg(test)]
  pub fn poke_connection_ok(&self)
    {
    let task = tokio::spawn(async {});
    track_connection(&self.shared, task, "#9@127.0.0.1:2/http".to_string());
    }

  /// Spawns a tracked connection task that parks for a long time, so the
  /// shutdown abort is what ends it.
  #[cfg(test)]
  pub fn poke_connection_hold(&self)
    {
    let task = tokio::spawn(async
      {
      tokio::time::sleep(Duration::from_secs(60)).await;
      });
    track_connection(&self.shared, task, "#9@127.0.0.1:3/http".to_string());
    }

  /// How many tasks are tracked right now.
  #[cfg(test)]
  pub fn tracked_tasks(&self) -> usize
    {
    self.shared.tasks.lock().expect("tasks").len()
    }

  /// How many insert and remove operations the task map saw.
  #[cfg(test)]
  pub fn task_ops(&self) -> u64
    {
    self.shared.task_ops.load(Ordering::Relaxed)
    }
  }

/// A running (test) server: the bound addresses, the captured log lines, a
/// handle, and the shutdown plumbing.
pub struct Running
  {
  pub bound: Bound,
  pub lines: Arc<Mutex<Vec<String>>>,
  pub handle: ServerHandle,
  shutdown: watch::Sender<bool>,
  task: JoinHandle<i32>,
  }

impl Running
  {
  /// Signals shutdown and waits for the serve task, returning its exit code.
  pub async fn stop(self) -> i32
    {
    let _ = self.shutdown.send(true);
    self.task.await.unwrap_or(1)
    }
  }

/// What `launch` sends back once the listeners are bound: the addresses
/// and the shared state.
#[cfg_attr(not(test), allow(dead_code))]
struct Started
  {
  addrs: Bound,
  shared: Arc<Shared>,
  }

/// Starts a test server with no config file path, so a reload is refused
/// for want of one.
pub async fn test_start(config: Config) -> Result<Running, String>
  {
  launch(config, None, false).await
  }

/// `test_start` for a server that reloads. `path` is the config file
/// `reload` reads, so a test can call the same function the `SIGHUP`
/// handler calls (SPEC §12, §26.14).
#[cfg_attr(not(test), allow(dead_code))]
pub async fn test_start_reloadable(config: Config, path: PathBuf) -> Result<Running, String>
  {
  launch(config, Some(path), false).await
  }

/// Starts a test server from a config file already on disk.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn test_start_file(path: PathBuf) -> Result<Running, String>
  {
  let config = Config::load(&path)?;
  launch(config, Some(path), false).await
  }

/// The common test launcher: installs logging, spawns `serve` with or
/// without signals, and waits for the listeners to bind — or for the start
/// to fail, which returns the error.
#[cfg_attr(not(test), allow(dead_code))]
async fn launch(config: Config, path: Option<PathBuf>, signals: bool) -> Result<Running, String>
  {
  crate::log::install();
  let lines = Arc::new(Mutex::new(Vec::new()));
  let log = Arc::new(ArcSwap::from_pointee(LogSettings::from_config(&config)));
  crate::log::publish_settings(log.clone());
  let local = LogLocal
    {
    settings: log,
    capture: Some(lines.clone()),
    };
  let (shutdown_tx, shutdown_rx) = watch::channel(false);
  let (bound_tx, bound_rx) = oneshot::channel();
  let task_local = local.clone();
  let task_shutdown = shutdown_tx.clone();
  let task = tokio::spawn(async move
    {
    scope(task_local.clone(), serve(config, path, task_shutdown, shutdown_rx, task_local, signals, Some(bound_tx))).await
    });
  let started = match bound_rx.await
    {
    Ok(Ok(started)) => started,
    Ok(Err(err)) =>
      {
      let _ = shutdown_tx.send(true);
      let _ = task.await;
      return Err(err);
      }
    Err(_) =>
      {
      let _ = shutdown_tx.send(true);
      let _ = task.await;
      return Err("server stopped before listening".to_string());
      }
    };
  Ok(Running
    {
    bound: started.addrs,
    lines,
    handle: ServerHandle
      {
      shared: started.shared,
      },
    shutdown: shutdown_tx,
    task,
    })
  }

/// The production entry point: serves with signals enabled until TERM, INT,
/// or a fatal task ends it, and returns the process exit code.
pub async fn run(config: Config, path: PathBuf) -> i32
  {
  crate::log::install();
  let log = Arc::new(ArcSwap::from_pointee(LogSettings::from_config(&config)));
  crate::log::publish_settings(log.clone());
  let local = LogLocal
    {
    settings: log,
    capture: None,
    };
  let (shutdown_tx, shutdown_rx) = watch::channel(false);
  let task_local = local.clone();
  scope(task_local.clone(), serve(config, Some(path), shutdown_tx, shutdown_rx, task_local, true, None)).await
  }

/// The process body: builds the shared state, opens the listeners, waits
/// for shutdown (signals or a fatal task), then runs the ordered teardown —
/// connection drain, mail flush, shutdown settle, history drain, store
/// close, abort-all — and yields the exit code.
async fn serve(config: Config, path: Option<PathBuf>, shutdown_tx: watch::Sender<bool>, mut shutdown_rx: watch::Receiver<bool>, local: LogLocal, signals: bool, bound_tx: Option<oneshot::Sender<Result<Started, String>>>) -> i32
  {
  let built = match build(config, path, shutdown_tx, local).await
    {
    Ok(shared) => shared,
    Err(err) =>
      {
      tracing::error!(target: "config", "{err}");
      if let Some(tx) = bound_tx
        {
        let _ = tx.send(Err(err));
        }
      return 1;
      }
    };
  let addrs = match open_listeners(&built).await
    {
    Ok(addrs) => addrs,
    Err(err) =>
      {
      tracing::error!(target: "server", "{err}");
      let _ = built.shutdown_tx.send(true);
      abort_all(&built);
      if let Some(tx) = bound_tx
        {
        let _ = tx.send(Err(err));
        }
      return 1;
      }
    };
  // Listeners bind after build(), so the ports are published here. The apps
  // hold clones of this same handle.
  built.mqtt_ports.mqtt_port.store(addrs.mqtt.map(|addr| addr.port()).unwrap_or(0), Ordering::Release);
  built.mqtt_ports.mqtt_tls_port.store(addrs.mqtt_tls.map(|addr| addr.port()).unwrap_or(0), Ordering::Release);
  if let Some(tx) = bound_tx
    {
    let _ = tx.send(Ok(Started
      {
      addrs,
      shared: built.clone(),
      }));
    }
  let code = if signals
    {
    wait_signals(&built, &mut shutdown_rx).await
    }
  else
    {
    let _ = shutdown_rx.wait_for(|stopped| *stopped).await;
    if built.fatal.load(Ordering::Acquire)
      {
      1
      }
    else
      {
      0
      }
    };
  tracing::info!(target: "server", "shutting down");
  let _ = built.shutdown_tx.send(true);
  built.ws.close_all();
  built.mqtt.disconnect_all().await;
  let deadline = tokio::time::Instant::now() + SHUTDOWN_DRAIN;
  while built.inflight.load(Ordering::Acquire) > 0 && tokio::time::Instant::now() < deadline
    {
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // Review S4: the mail outbox delivers before the process exits, so a
  // graceful shutdown does not lose a queued verification or reset link.
  // The wait is bounded: a relay that never answers must not hold the
  // shutdown open.
  match tokio::time::timeout(Duration::from_secs(10), built.mail.flush()).await
    {
    Ok(()) => {}
    Err(_) => tracing::warn!(target: "mail", "the shutdown mail flush timed out; queued mail was not delivered"),
    }
  // Stage 8 (SPEC §7.6): the module sessions are closed before the final
  // flush — the same close a disconnect takes, so every session's pending
  // records are in the dirty set before the flush takes it, and nothing
  // arrives after the flush has run. The flush itself still waits for a
  // periodic flush in progress (`persist_lock`, stage 7), the shutdown
  // time is written with it (decision 19), and the coalesced `view` rows
  // go before the stores close (SPEC §8.4).
  shutdown_settle(&built).await;
  // SPEC §7.5: the history writer drains its queue before the store closes,
  // for at most `history.drain_seconds` (round A15); what it leaves is
  // counted and logged with its count. The wait is the drain plus a grace,
  // so a database that has stopped answering cannot hold the shutdown open.
  let writer = built.history_writer.lock().expect("history writer").take();
  let drain = Duration::from_secs(built.config.load().history.drain_seconds.max(1));
  if let Some(writer) = writer
    && tokio::time::timeout(drain + Duration::from_secs(10), writer).await.is_err()
    {
    tracing::warn!(target: "history", "the history writer did not drain in time");
    }
  built.core.close().await;
  built.history.close().await;
  abort_all(&built);
  tracing::info!(target: "server", "stopped");
  code
  }

/// Stage 8 (SPEC §7.6): the shutdown settle. The module sessions are closed
/// first — the same close a disconnect takes, so each session's pending
/// records are settled into the dirty set and no module can deliver after
/// the flush has run — then the final flush writes every dirty row and
/// still waits for a periodic flush in progress through `persist_lock`
/// (stage 7). A vehicle whose module is still connected — the close could
/// not take it inside the drain — gets the shutdown time as its
/// `disconnected_at` (decision 19).
pub(crate) async fn shutdown_settle(shared: &Shared)
  {
  close_module_sessions(shared).await;
  shared.kernel.shutdown_connected();
  stores::persist_flush_all(shared).await;
  // SPEC §8.4: the coalesced `view` rows are written at shutdown, before
  // the stores close, so an access period is not lost with the process.
  shared.kernel.access_log().flush().await;
  }

/// The close of the module sessions at shutdown. Every module seat is
/// cancelled the way a disconnect cascade cancels it; the wait is for each
/// session's own cleanup to have run (its seat gone), so the dirty set is
/// complete before the caller flushes it. A session that logs in during the
/// close is cancelled too; one that will not end inside the drain is
/// reported and left to the abort, as today.
async fn close_module_sessions(shared: &Shared)
  {
  let open = shared.sessions.close_modules();
  if open == 0
    {
    return;
    }
  tracing::info!(target: "server", "closing {open} module session(s) before the final flush");
  let deadline = tokio::time::Instant::now() + SHUTDOWN_DRAIN;
  while shared.sessions.module_count() > 0 && tokio::time::Instant::now() < deadline
    {
    tokio::time::sleep(Duration::from_millis(20)).await;
    // A session that logged in during the close joins here; cancel it too.
    shared.sessions.close_modules();
    }
  let open = shared.sessions.module_count();
  if open > 0
    {
    tracing::warn!(target: "server", "{open} module session(s) did not close before the final flush");
    }
  }

/// Wires the MQTT-over-WebSocket admission hand from the HTTP app to the
/// broker: the broker's slot cap admits, then the connection runs under
/// the server's log scope and span.
fn install_mqtt(hand: &MqttHand, broker: ovms_mqtt::Broker, log: crate::log::LogLocal)
  {
  use tracing::Instrument;
  hand.install(move |local, remote, tls, release|
    {
    let Some(slot) = broker.acquire()
    else
      {
      return Err(MqttAdmit::Full);
      };
    let broker = broker.clone();
    let log = log.clone();
    Ok(MqttReady
      {
      run: Box::new(move |io, conn|
        {
        Box::pin(async move
          {
          let _slot = slot;
          crate::log::scope(log, async move
            {
            let span = tracing::info_span!(target: "mqtt", "connection", conn = conn.as_str(), user = "", authenticated = false);
            async move
              {
              broker.serve(io, local, remote, tls, release).await;
              }
              .instrument(span)
              .await;
            }).await;
          })
        }),
      })
    });
  }

/// Opens the stores, the core, auth, mail, push, MQTT, and the TLS
/// material, then assembles `Shared` and starts the background tasks.
/// Every warning is logged; only a hard failure (stores, keys) refuses.
async fn build(config: Config, path: Option<PathBuf>, shutdown_tx: watch::Sender<bool>, local: LogLocal) -> Result<Arc<Shared>, String>
  {
  config.ensure_data_dir()?;
  let warnings = config.check_secrets()?;
  let (core, history) = stores::open(&config).await?;
  let kernel = ovms_core::Core::open(core.clone(), history.clone(), stores::core_limits(&config)).await.map_err(|err| format!("core: {err}"))?;
  // SPEC §7.6: the persisted vehicle records load before any listener
  // opens, so a login or request shows the last known car with a real `T`.
  // A row the limits refuse is counted and logged; the load itself never
  // fails the start on one bad row.
  match kernel.load_persisted(&stores::load_unpack).await
    {
    Ok(count) => tracing::info!(target: "store", "persisted vehicle records loaded: {count}"),
    Err(err) => tracing::error!(target: "store", "persisted vehicle records load failed: {err}"),
    }
  // SPEC §7.3: the VECE tables come from `[notify] vece_dir` when it is
  // set, else from the embedded `vece/*.vece` files. A directory that
  // cannot be read keeps the embedded tables; one WARN says so.
  match vece_table(&config)
    {
    Ok(table) => kernel.set_vece(table),
    Err(err) => tracing::warn!(target: "notify", "notify.vece_dir: {err}; the embedded vece tables are kept"),
    }
  let history_writer = stores::history_writer(&kernel, history.clone(), shutdown_tx.subscribe(), Duration::from_secs(config.history.drain_seconds.max(1)));
  let initial_password = std::path::Path::new(&config.server.data_dir).join("initial-admin-password");
  // Review sec5 M1: a discussion build signs unsubscribe tokens with a key
  // derived from the data key. An unreadable key used to fall back to an
  // all-zero key, which anyone can forge. The key is read here, before
  // `Auth::open`, so a key that exists but cannot be read refuses the start
  // with an error that names the path. A missing key is generated below by
  // `Auth::open`, which also refuses when sealed rows exist — that error
  // says what was lost, and this one must not hide it.
  #[cfg(any(feature = "forum", feature = "support"))]
  {
  // `ovms_auth::read_key` is not public, and a key that is missing is not a
  // refusal: `Auth::open` generates one. A key that exists but cannot be
  // read, and a path whose parent is a file (so the key can never be
  // created), both refuse the start here, naming the path. The second case
  // is what a permission-blocked path looks like in a test.
  let path = config.data_key_path();
  let parent_blocked = path.parent().is_some_and(|parent| parent.exists() && !parent.is_dir());
  let unreadable = path.exists() && !std::fs::read(&path).is_ok_and(|bytes| bytes.len() == 32);
  if parent_blocked || unreadable
    {
    let message = format!("data key {} cannot be read", path.display());
    tracing::error!(target: "config", "{message}");
    return Err(message);
    }
  }
  let auth = ovms_auth::Auth::open(core.clone(), kernel.clone(), &config.data_key_path(), &config.jwt_key_path(), &initial_password, stores::auth_limits(&config)).await.map_err(|err| format!("auth: {err}"))?;
  // SPEC §9.1/§9.2: the passkey relying party comes from `http.public_url`
  // and `server.public_name`; without a usable public URL the feature stays
  // disabled (the WARN below is the one §9.1 requires).
  auth.configure_passkeys(&config.http.public_url, &config.server.public_name);
  // SPEC §9.2: the OIDC provider set comes from `[[auth.oidc]]` plus
  // `http.public_url`; without a usable public URL every provider stays
  // disabled and the server logs one WARN per provider (SPEC §9.1).
  let oidc = oidc_providers(&config).map_err(|err| format!("oidc: {err}"))?;
  auth.configure_oidc(&config.http.public_url, oidc);
  auth.configure_stopforumspam(stopforumspam_config(&config));
  // SPEC §33.3: the app redirect list and the code lifetime, both live.
  auth.configure_app_sign_in(config.auth.app_redirects.clone(), config.auth.app_code_seconds);
  if config.http.public_url.is_empty()
    {
    for provider in &config.auth.oidc
      {
      tracing::warn!(target: "config", "OIDC provider '{}' is disabled: http.public_url is empty", provider.name);
      }
    }
  let mail = ovms_mail::Mailer::open(&mail_settings(&config)).map_err(|err| format!("mail: {err}"))?;
  let push_handle = ovms_push::handle();
  if let Some(inbox) = kernel.take_push_inbox()
    {
    let push = ovms_push::Push::start(core.clone(), mail.clone(), push_settings(&config)?, inbox).map_err(|err| format!("push: {err}"))?;
    push_handle.store(std::sync::Arc::new(Some(push)));
    }
  if !config.push_apns.key_file.is_empty() && (config.push_apns.key_id.is_empty() || config.push_apns.team_id.is_empty())
    {
    tracing::warn!(target: "push", "APNS is not configured: key_id or team_id is empty");
    }
  else if config.push_apns.key_file.is_empty()
    {
    tracing::info!(target: "push", "APNS is off: no key configured");
    }
  if config.push_fcm.credentials_file.is_empty()
    {
    tracing::info!(target: "push", "FCM is off: no credentials configured");
    }
  for warning in crate::config::mock_endpoint_warnings(&config)
    {
    tracing::warn!(target: "config", "{warning}");
    }
  if !config.push_remote.hub_url.is_empty()
    {
    // Edge forwarding does not exist yet (review 3, S16). The setting is
    // accepted so a config written for it still loads; it does nothing.
    tracing::warn!(target: "config", "push_remote.hub_url is set and edge forwarding does not exist; the setting is ignored");
    }
  let sessions = crate::session::Directory::new();
  let push_confirm = ovms_push::ConfirmBudget::new();
  push_confirm.set_per_hour(config.limits.push_confirm_per_hour);
  let mqtt = ovms_mqtt::Broker::open(kernel.clone(), auth.clone(), mqtt_limits(&config)).await?;
  // Stage 5 SEC0-2: a mail registration over MQTT confirms through the same
  // mail the REST path sends. The budget is the one the HTTP services hold.
  mqtt.set_mail(mail.clone(), core.clone(), push_confirm.clone(), ovms_push::ui_base(&config.http.public_url, &config.http.ui_path), config.server.public_name.clone());
  let ws_board = ovms_http::WsBoard::new();
  let v1_sessions = ovms_http::V1Sessions::new();
  kernel.set_session_watch(Arc::new(SessionHub
    {
    kernel: kernel.clone(),
    sessions: sessions.clone(),
    mqtt: mqtt.clone(),
    ws: ws_board.clone(),
    v1: v1_sessions.clone(),
    }));
  let (acceptor, hot) = if config.tls_enabled()
    {
    let (acceptor, hot) = HotCert::load(&config)?;
    (Some(acceptor), Some(hot))
    }
  else
    {
    (None, None)
    };
  let stored = Arc::new(ArcSwap::from_pointee(config.clone()));
  let https_port = Arc::new(AtomicU16::new(0));
  let settings = Arc::new(LiveHttp
    {
    config: stored.clone(),
    https_port: https_port.clone(),
    });
  let mp_live = Arc::new(AtomicUsize::new(0));
  let http_live = Arc::new(AtomicUsize::new(0));
  let reload = ReloadHook::new();
  let boot = uuid::Uuid::now_v7().to_string();
  let started_at = unix_ms();
  let hand = MqttHand::new();
  let services = HttpServices
    {
    kernel: kernel.clone(),
    auth: auth.clone(),
    store: core.clone(),
    history: history.clone(),
    mail: mail.clone(),
    push: push_handle.clone(),
    push_gate: MinuteGate::new(),
    registration_gate: HourGate::new(),
    reset_gate: HourGate::new(),
    totp_gate: MinuteGate::new(),
    notify_gate: MinuteGate::new(),
    ceremony_gate: MinuteGate::new(),
    push_resend_gate: HourGate::with_confirm(push_confirm.clone()),
    push_register_gate: MinuteGate::new(),
    reload: reload.clone(),
    version: VERSION.to_string(),
    boot,
    started_at,
    mp: mp_live.clone(),
    mqtt: mqtt.connections(),
    http: http_live.clone(),
    ws: Arc::new(AtomicUsize::new(0)),
    mqtt_hand: hand.clone(),
    ws_board: ws_board.clone(),
    mqtt_port: Arc::new(AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(AtomicU16::new(0)),
    v1_sessions,
    };
  install_mqtt(&hand, mqtt.clone(), local.clone());
  let demo = Arc::new(tokio::sync::Mutex::new(None));
  let shared = Arc::new(Shared
    {
    config: stored.clone(),
    log: local.settings.clone(),
    path,
    addresses: AddressBook::new(stored.clone()),
    preauth_sources: SourceBook::new(stored.clone()),
    acceptor,
    hot: Mutex::new(hot),
    http: router(settings.clone(), false, services.clone()),
    https: router(settings, true, services.clone()),
    https_port,
    shutdown_tx,
    fatal: AtomicBool::new(false),
    ids: AtomicU64::new(0),
    inflight: Arc::new(AtomicUsize::new(0)),
    mp_live,
    http_live,
    local,
    core,
    history,
    history_writer: Mutex::new(history_writer),
    kernel,
    auth,
    mail,
    push: push_handle,
    push_confirm,
    sessions,
    mqtt,
    ws: ws_board,
    mqtt_ports: services,
    demo: demo.clone(),
    tasks: Mutex::new(HashMap::new()),
    persist_lock: tokio::sync::Mutex::new(()),
    next_task: AtomicU64::new(1),
    seat_hold: SeatHold
      {
      held: AtomicBool::new(false),
      release: tokio::sync::Notify::new(),
      },
    flush_hold: FlushHold
      {
      held: AtomicBool::new(false),
      acquired: AtomicBool::new(false),
      },
    #[cfg(test)]
    task_ops: AtomicU64::new(0),
    samples: crate::sample::SampleState::new(),
    });
  let weak = Arc::downgrade(&shared);
  reload.install(move ||
    {
    let Some(shared) = weak.upgrade()
    else
      {
      return Err("reload refused: stopped".to_string());
      };
    reload_shared(&shared)
    });
  track_shared(&shared, stores::retention(&shared));
  #[cfg(any(feature = "support", feature = "forum"))]
  crate::discuss::install_grant_events(&shared);
  #[cfg(feature = "support")]
  track_shared(&shared, crate::discuss::auto_close(&shared));
  // SPEC §26.14: the category digest runs at startup and then hourly. It is
  // a forum sweep, not a support one, so a forum-only build still sends it.
  #[cfg(feature = "forum")]
  track_shared(&shared, crate::discuss::category_digest(&shared));
  // The queue follows are reconciled once at startup, so an account that
  // was flagged before the rule existed starts following without waiting
  // for the hourly pass, and a demotion that happened while the server was
  // down stops the follow at once.
  #[cfg(feature = "support")]
    {
    let follows = shared.clone();
    tokio::spawn(async move { crate::discuss::reconcile_queue_follows(&follows).await; });
    }
  track_shared(&shared, stores::forget(&shared));
  track_shared(&shared, stores::utilisation(&shared));
  // SPEC §33.6: one sampler task for the server.
  track_shared(&shared, crate::sample::run(&shared));
  track_shared(&shared, stores::persist(&shared));
  track_shared(&shared, stores::access_log_flusher(&shared));
  crate::democar::apply(crate::democar::Hooks
    {
    config: shared.config.clone(),
    kernel: shared.kernel.clone(),
    auth: shared.auth.clone(),
    core: shared.core.clone(),
    sessions: shared.sessions.clone(),
    demo,
    }).await;
  tracing::info!(target: "server", "version {}", VERSION.as_str());
  for warning in warnings
    {
    tracing::warn!(target: "config", "{warning}");
    }
  for warning in config.unsafe_value_warnings()
    {
    tracing::warn!(target: "config", "{warning}");
    }
  if config.http.public_url.is_empty()
    {
    for warning in public_url_warnings(&config)
      {
      tracing::warn!(target: "config", "{warning}");
      }
    }
  if config.auth.registration == Registration::Open && !config.mail.configured()
    {
    tracing::warn!(target: "config", "mail.smtp_host is empty; registration is closed");
    }
  // SPEC §26.6: discussion mail needs [mail] and [http] public_url. Without
  // either, no discussion mail is sent, and one WARN says which is missing.
  #[cfg(any(feature = "forum", feature = "support"))]
  for warning in discussion_mail_warnings(&config)
    {
    tracing::warn!(target: "config", "{warning}");
    }
  log_fd_limit(&config);
  Ok(shared)
  }

/// Tracks a background task whose panic is fatal: the process exits
/// non-zero (see the module doc).
pub(crate) fn track_shared(shared: &Arc<Shared>, task: JoinHandle<()>)
  {
  watch_task(shared, task, true, "-".to_string());
  }

/// Tracks a connection task, whose panic closes that connection only.
pub(crate) fn track_connection(shared: &Arc<Shared>, task: JoinHandle<()>, conn: String)
  {
  watch_task(shared, task, false, conn);
  }

/// Puts a task in the map and spawns its watcher: the O(1) remove when the
/// task ends (review 1, R1-16), the panic log, and — for supervisor tasks —
/// the fatal flag and the shutdown signal.
fn watch_task(shared: &Arc<Shared>, task: JoinHandle<()>, fatal: bool, conn: String)
  {
  let abort = task.abort_handle();
  let id = shared.next_task.fetch_add(1, Ordering::Relaxed);
  shared.tasks.lock().expect("tasks").insert(id, Tracked { abort });
  #[cfg(test)]
    {
    shared.task_ops.fetch_add(1, Ordering::Relaxed);
    }
  let owner = Arc::clone(shared);
  let local = shared.local.clone();
  tokio::spawn(async move
    {
    let panicked = matches!(task.await, Err(err) if err.is_panic());
    // The task is done: remove it in O(1) (review 1, R1-16). A task that
    // was already taken by `abort_all` is gone; its id does not match.
    if let Ok(mut guard) = owner.tasks.lock()
      {
      guard.remove(&id);
      }
    #[cfg(test)]
      {
      owner.task_ops.fetch_add(1, Ordering::Relaxed);
      }
    if panicked
      {
      let shown = ovms_core::escape_peer_text(&conn);
      scope(local, async move
        {
        let span = tracing::error_span!(target: "server", "panic", conn = shown.as_str());
        let _entered = span.enter();
        tracing::error!(target: "server", "task panicked");
        }).await;
      if fatal
        {
        owner.fatal.store(true, Ordering::Release);
        let _ = owner.shutdown_tx.send(true);
        }
      }
    });
  }

/// Aborts every tracked task and drains the map; the shutdown path's last
/// step, after the stores close.
fn abort_all(shared: &Shared)
  {
  let tasks = std::mem::take(&mut *shared.tasks.lock().expect("tasks"));
  for (_, task) in tasks
    {
    task.abort.abort();
    }
  }

/// The SPEC §12 config swap: load the file, refuse changed keys and failed
/// validation, build and validate every new piece, and only then apply —
/// so a refusal leaves the running settings untouched (review 4, F4).
fn reload_shared(shared: &Shared) -> Result<(), String>
  {
  let Some(path) = &shared.path
  else
    {
    let err = "reload refused: no config path".to_string();
    tracing::error!(target: "config", "{err}");
    return Err(err);
    };
  let new = match Config::load(path)
    {
    Ok(config) => config,
    Err(err) =>
      {
      let err = format!("reload refused: {err}");
      tracing::error!(target: "config", "{err}");
      return Err(err);
      }
    };
  let old = shared.config.load_full();
  let refused = refused_keys(&old, &new);
  if !refused.is_empty()
    {
    let keys = refused.join(", ");
    tracing::error!(target: "config", "reload refused: {keys}");
    return Err(format!("reload refused: {keys}"));
    }
  if let Err(err) = new.ensure_data_dir()
    {
    tracing::error!(target: "config", "reload refused: {err}");
    return Err(err);
    }
  let warnings = match new.check_secrets()
    {
    Ok(warnings) => warnings,
    Err(err) =>
      {
      tracing::error!(target: "config", "reload refused: {err}");
      return Err(err);
      }
    };
  // Review 4, F4: build and validate every new piece before applying any of
  // them. A refusal answers the §12 ERROR with the running settings
  // untouched — a half-applied reload left the new limits in force while the
  // log said "refused".
  let tls_material = if new.tls_enabled()
    {
    let hot = shared.hot.lock().expect("tls").clone();
    let Some(hot) = hot
    else
      {
      let err = "reload refused: tls is not loaded".to_string();
      tracing::error!(target: "config", "{err}");
      return Err(err);
      };
    match hot.prepare(&new)
      {
      Ok(material) => Some((hot, material)),
      Err(err) =>
        {
        tracing::error!(target: "config", "reload refused: {err}");
        return Err(err);
        }
      }
    }
  else
    {
    None
    };
  let oidc = match oidc_providers(&new)
    {
    Ok(providers) => providers,
    Err(err) =>
      {
      tracing::error!(target: "config", "reload refused: oidc: {err}");
      return Err(format!("oidc: {err}"));
      }
    };
  let mail = mail_settings(&new);
  if let Err(err) = shared.mail.prepare(&mail)
    {
    tracing::error!(target: "config", "reload refused: mail: {err}");
    return Err(format!("mail: {err}"));
    }
  let push = match push_settings(&new)
    {
    Ok(settings) => settings,
    Err(err) =>
      {
      tracing::error!(target: "config", "reload refused: push: {err}");
      return Err(format!("push: {err}"));
      }
    };
  for warning in warnings
    {
    tracing::warn!(target: "config", "{warning}");
    }
  // SPEC §12 (SC-7): the unsafe-value WARNs are re-read with the config at
  // every reload, exactly as at startup.
  for warning in new.unsafe_value_warnings()
    {
    tracing::warn!(target: "config", "{warning}");
    }
  if let Some((hot, material)) = tls_material
    {
    hot.install(material);
    }
  shared.kernel.set_limits(stores::core_limits(&new));
  shared.auth.set_limits(stores::auth_limits(&new));
  // SPEC §7.3, §12: the VECE tables are hot-reloadable through
  // `[notify] vece_dir`. A directory that cannot be read is not a refused
  // reload; the running tables are kept and one WARN says so.
  match vece_table(&new)
    {
    Ok(table) => shared.kernel.set_vece(table),
    Err(err) => tracing::warn!(target: "notify", "notify.vece_dir: {err}; the running vece tables are kept"),
    }
  shared.auth.configure_passkeys(&new.http.public_url, &new.server.public_name);
  shared.auth.configure_oidc(&new.http.public_url, oidc);
  shared.auth.configure_stopforumspam(stopforumspam_config(&new));
  // SPEC §33.3: the app redirect list and the code lifetime hot-reload.
  shared.auth.configure_app_sign_in(new.auth.app_redirects.clone(), new.auth.app_code_seconds);
  if let Err(err) = shared.mail.apply(&mail)
    {
    tracing::error!(target: "config", "reload refused: mail: {err}");
    return Err(format!("mail: {err}"));
    }
  if let Some(running) = shared.push.load_full().as_ref()
    {
    running.apply(push);
    }
  shared.mqtt.apply(mqtt_limits(&new));
  // Stage 5 SEC0-3: the confirmation limit and the link follow the reload.
  // The budget itself is shared, so the HTTP path sees the new limit too.
  shared.push_confirm.set_per_hour(new.limits.push_confirm_per_hour);
  shared.mqtt.set_mail(shared.mail.clone(), shared.core.clone(), shared.push_confirm.clone(), ovms_push::ui_base(&new.http.public_url, &new.http.ui_path), new.server.public_name.clone());
  shared.log.store(Arc::new(LogSettings::from_config(&new)));
  // stage 7 x7b (D29, SPEC §26.4): the renderer's nesting cap is read on
  // every render, so the reload reaches the next one. The value is taken
  // before `new` moves into the shared config.
  #[cfg(any(feature = "forum", feature = "support"))]
  let max_nesting = new.forum.max_nesting;
  let recheck = new.limits.ws_access_recheck_seconds;
  shared.config.store(Arc::new(new));
  ovms_http::set_access_recheck_seconds(recheck);
  tracing::callsite::rebuild_interest_cache();
  tracing::info!(target: "config", "reloaded configuration");
  // SPEC §26.14: a live import writes the store the server already has open
  // and then signals this reload. The category tree, the feeds and the
  // sitemap are cached; drop them so the next read sees the imported rows.
  #[cfg(feature = "forum")]
  ovms_discuss::api_forum::drop_category_cache();
  // stage 7 x7b (D29, SPEC §26.4): the reload applies to the next render.
  #[cfg(any(feature = "forum", feature = "support"))]
  ovms_discuss::markdown::set_max_nesting(max_nesting);
  #[cfg(feature = "forum")]
  ovms_http::cache().clear();
  crate::democar::schedule(crate::democar::Hooks
    {
    config: shared.config.clone(),
    kernel: shared.kernel.clone(),
    auth: shared.auth.clone(),
    core: shared.core.clone(),
    sessions: shared.sessions.clone(),
    demo: shared.demo.clone(),
    }, shared.local.clone());
  Ok(())
  }

/// Map the `[mail]` section onto the mailer settings. The password file and
/// the sink directory are read once at start (SPEC §12); `Mailer::apply`
/// keeps the start values when the paths change on reload.
fn mail_settings(config: &Config) -> ovms_mail::MailSettings
  {
  ovms_mail::MailSettings
    {
    from: config.mail.from.clone(),
    transport: match config.mail.transport
      {
      MailTransport::Smtp => ovms_mail::TransportKind::Smtp,
      MailTransport::Sink => ovms_mail::TransportKind::Sink,
      },
    smtp_host: config.mail.smtp_host.clone(),
    smtp_port: config.mail.smtp_port,
    smtp_tls: match config.mail.smtp_tls
      {
      SmtpTls::None => ovms_mail::TlsKind::None,
      SmtpTls::Starttls => ovms_mail::TlsKind::Starttls,
      SmtpTls::Tls => ovms_mail::TlsKind::Tls,
      },
    username: config.mail.username.clone(),
    password_file: config.mail.password_file.clone(),
    sink_dir: config.mail_sink_dir(),
    max_per_minute: config.mail.max_per_minute,
    }
  }

/// Map the `[notify]` section onto the VECE tables (SPEC §7.3): the
/// embedded `vece/*.vece` files, or every `*.vece` of `[notify] vece_dir`
/// in file-name order when it is set.
fn vece_table(config: &Config) -> Result<ovms_core::Vece, String>
  {
  if config.notify.vece_dir.is_empty()
    {
    return Ok(ovms_core::Vece::embedded());
    }
  ovms_core::Vece::from_dir(std::path::Path::new(&config.notify.vece_dir))
  }

/// Map the push sections onto the delivery settings. The key files are read
/// now; a reload reads them again (SPEC §12: push hot-reloads). An empty
/// `key_file` leaves the channel off — one INFO at startup, no credentials
/// required.
fn push_settings(config: &Config) -> Result<ovms_push::PushSettings, String>
  {
  let apns = if config.push_apns.key_file.is_empty()
    {
    None
    }
  else
    {
    let key_pem = std::fs::read_to_string(&config.push_apns.key_file).map_err(|err| format!("push_apns.key_file: {err}"))?;
    let endpoint = if config.push_apns.endpoint.is_empty() { "https://api.push.apple.com".to_string() } else { config.push_apns.endpoint.clone() };
    let sandbox = if config.push_apns.sandbox_endpoint.is_empty() { "https://api.sandbox.push.apple.com".to_string() } else { config.push_apns.sandbox_endpoint.clone() };
    Some(ovms_push::ApnsConfig
      {
      key_pem,
      key_id: config.push_apns.key_id.clone(),
      team_id: config.push_apns.team_id.clone(),
      bundle_id: config.push_apns.bundle_id.clone(),
      endpoint,
      sandbox_endpoint: sandbox,
      })
    };
  let fcm = if config.push_fcm.credentials_file.is_empty()
    {
    None
    }
  else
    {
    let text = std::fs::read_to_string(&config.push_fcm.credentials_file).map_err(|err| format!("push_fcm.credentials_file: {err}"))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|err| format!("push_fcm.credentials_file: {err}"))?;
    let project_id = value.get("project_id").and_then(|item| item.as_str()).unwrap_or("").to_string();
    let client_email = value.get("client_email").and_then(|item| item.as_str()).unwrap_or("").to_string();
    let private_key = value.get("private_key").and_then(|item| item.as_str()).unwrap_or("").to_string();
    if project_id.is_empty() || client_email.is_empty() || private_key.is_empty()
      {
      return Err("push_fcm.credentials_file: project_id, client_email and private_key are required".to_string());
      }
    let token_uri = if config.push_fcm.token_uri.is_empty()
      {
      value.get("token_uri").and_then(|item| item.as_str()).unwrap_or("https://oauth2.googleapis.com/token").to_string()
      }
    else
      {
      config.push_fcm.token_uri.clone()
      };
    let endpoint = if config.push_fcm.endpoint.is_empty() { "https://fcm.googleapis.com".to_string() } else { config.push_fcm.endpoint.clone() };
    Some(ovms_push::FcmConfig { project_id, client_email, private_key, token_uri, endpoint })
    };
  let expo_endpoint = if config.push_remote.expo_endpoint.is_empty() { "https://exp.host/--/api/v2/push/send".to_string() } else { config.push_remote.expo_endpoint.clone() };
  let workers = usize::try_from(config.limits.push_workers).unwrap_or(8).max(1);
  let timeout = std::time::Duration::from_secs(config.limits.push_send_timeout_seconds.max(1));
  Ok(ovms_push::PushSettings
    {
    apns,
    fcm,
    // SPEC §33.2: `[push_expo] receipt_check_minutes` × 60 s; 0 is off.
    expo: ovms_push::ExpoConfig
      {
      endpoint: expo_endpoint,
      receipt_check: std::time::Duration::from_secs(config.push_expo.receipt_check_minutes.saturating_mul(60)),
      },
    workers,
    send_timeout: timeout,
    targets_per_delivery: usize::try_from(config.limits.push_targets_per_delivery).unwrap_or(20).max(1),
    deliveries_per_minute: config.limits.push_deliveries_per_minute,
    // SPEC §33.12: the paced sender's rate, read live on each send, so a
    // reload applies without a restart.
    broadcast_pushes_per_minute: config.limits.broadcast_pushes_per_minute,
    // How often the one receipt task wakes. Not a config key.
    receipt_tick: std::time::Duration::from_secs(60),
    })
  }

/// The `[[auth.oidc]]` provider set for the auth service: the shape is
/// checked here (a bad name, issuer, or client id refuses the file, as every
/// other value does) and each `client_secret_file` is read now — an empty
/// path means a public client with no secret (SPEC §12: secrets are file
/// paths, never inline).
fn oidc_providers(config: &Config) -> Result<Vec<ovms_auth::OidcProviderConfig>, String>
  {
  let mut out = Vec::new();
  let mut seen: Vec<&str> = Vec::new();
  for provider in &config.auth.oidc
    {
    if provider.name.is_empty() || provider.name.len() > 64 || !provider.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
      {
      return Err("auth.oidc: a provider name must be 1-64 characters of [A-Za-z0-9._-]".to_string());
      }
    if seen.contains(&provider.name.as_str())
      {
      return Err(format!("auth.oidc: the provider name '{}' is duplicated", provider.name));
      }
    seen.push(&provider.name);
    if provider.client_id.is_empty() || provider.client_id.chars().any(|c| c.is_whitespace() || c.is_control())
      {
      return Err(format!("auth.oidc: the provider '{}' has an invalid client_id", provider.name));
      }
    if !valid_issuer(&provider.issuer)
      {
      return Err(format!("auth.oidc: the provider '{}' has an invalid issuer", provider.name));
      }
    let client_secret = if provider.client_secret_file.is_empty()
      {
      None
      }
    else
      {
      let text = std::fs::read_to_string(&provider.client_secret_file).map_err(|err| format!("auth.oidc: cannot read {}: {err}", provider.client_secret_file))?;
      Some(ovms_auth::Secret::new(text.trim().to_string()))
      };
    // SPEC §9.2 (stage 8): an Apple provider signs its client secret with
    // the .p8 key in `key_file`. The shape (a complete triple, and no
    // static secret beside it) is validated at config load; the key file
    // is read and parsed here, once per load, like every secret.
    let apple = if provider.team_id.is_empty() && provider.key_id.is_empty() && provider.key_file.is_empty()
      {
      None
      }
    else
      {
      let key = std::fs::read_to_string(&provider.key_file).map_err(|err| format!("auth.oidc: cannot read {}: {err}", provider.key_file))?;
      Some(ovms_auth::AppleSecret::new(&provider.team_id, &provider.key_id, ovms_auth::Secret::new(key), &provider.client_id)?)
      };
    out.push(ovms_auth::OidcProviderConfig
      {
      name: provider.name.clone(),
      issuer: provider.issuer.trim_end_matches('/').to_string(),
      client_id: provider.client_id.clone(),
      client_secret,
      apple,
      });
    }
  Ok(out)
  }

/// An issuer is an `http` or `https` URL with a host and no control or
/// whitespace characters; the full URL parse happens implicitly at
/// discovery.
fn valid_issuer(issuer: &str) -> bool
  {
  let Some((scheme, rest)) = issuer.split_once("://") else { return false };
  if scheme != "http" && scheme != "https"
    {
    return false;
    }
  !rest.is_empty() && !rest.starts_with('/') && !issuer.chars().any(|c| c.is_whitespace() || c.is_control())
  }

/// SPEC §9.1: the StopForumSpam settings for the auth service. The API key
/// is read from its file when reporting is configured; a file that cannot be
/// read leaves reporting off and the startup log says so, rather than
/// refusing to start. The lookup URL is not a config key: tests set it on
/// the service directly.
fn stopforumspam_config(config: &Config) -> ovms_auth::StopForumSpamConfig
  {
  let api_key = if config.auth.stopforumspam.api_key_file.is_empty()
    {
    String::new()
    }
  else
    {
    match std::fs::read_to_string(&config.auth.stopforumspam.api_key_file)
      {
      Ok(text) => text,
      Err(err) =>
        {
        tracing::warn!(target: "config", "auth.stopforumspam.api_key_file cannot be read: {err}; reporting is off");
        String::new()
        }
      }
    };
  ovms_auth::StopForumSpamConfig
    {
    enabled: config.auth.stopforumspam.enabled,
    min_confidence: config.auth.stopforumspam.min_confidence,
    timeout_seconds: config.auth.stopforumspam.timeout_seconds,
    api_key: api_key.trim().to_string(),
    lookup_url: String::new(),
    report_url: String::new(),
    }
  }

/// Map the `[limits]` MQTT keys onto the broker's limits. The rate caps
/// are read at each CONNECT (SPEC §8.2), so a reload applies at once.
fn mqtt_limits(config: &Config) -> ovms_mqtt::Limits
  {
  let mut limits = ovms_mqtt::Limits::from_config(config.limits.mqtt_connections, config.limits.mqtt_connect_seconds, config.mqtt.message_expiry_interval);
  limits.max_packet_size = u32::try_from(config.limits.mqtt_packet_bytes).unwrap_or(u32::MAX);
  limits.max_inflight = u16::try_from(config.limits.mqtt_inflight).unwrap_or(32).max(1);
  limits.max_mqueue_len = usize::try_from(config.limits.max_mqueue_len).unwrap_or(8192);
  limits.max_subscriptions = usize::try_from(config.limits.mqtt_subscriptions_per_client).unwrap_or(100);
  limits.max_topic_aliases = u16::try_from(config.limits.mqtt_topic_aliases).unwrap_or(32);
  limits.min_keepalive = u16::try_from(config.limits.mqtt_min_keepalive_seconds).unwrap_or(30);
  limits.write_timeout = Duration::from_secs(config.limits.write_seconds);
  limits.max_session_expiry = Duration::from_secs(config.limits.max_session_expiry_interval);
  // SPEC §8.2, §30 D8: read at each CONNECT, so a reload applies at once.
  limits.allow_password_on_plaintext = config.mqtt.allow_password_on_plaintext;
  limits.messages_per_second = u32::try_from(config.limits.messages_per_second).unwrap_or(u32::MAX);
  limits.bytes_per_second = u32::try_from(config.limits.bytes_per_second).unwrap_or(u32::MAX);
  limits.connections_per_account = config.limits.connections_per_account;
  limits
  }

/// Logs the process fd limit once at startup, and WARNs when the sum of
/// the configured connection caps (twice over, for the sockets) could
/// exceed it.
fn log_fd_limit(config: &Config)
  {
  let sum = config.limits.mp_connections
    + config.limits.mqtt_connections
    + config.limits.http_connections
    + config.limits.ws_connections;
  let needed = sum.saturating_mul(2);
  match process_fd_limit()
    {
    Some(limit) =>
      {
      tracing::info!(target: "server", "process fd limit {limit}");
      if limit < needed
        {
        tracing::warn!(target: "server", "process fd limit {limit} is below {needed}");
        }
      }
    None => tracing::info!(target: "server", "process fd limit unavailable"),
    }
  }

/// The current `RLIMIT_NOFILE` soft limit, or `None` when the call fails.
#[cfg(unix)]
fn process_fd_limit() -> Option<u64>
  {
  let mut limit = libc::rlimit
    {
    rlim_cur: 0,
    rlim_max: 0,
    };
  if unsafe
    {
    libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit)
    }
    != 0
    {
    return None;
    }
  if limit.rlim_cur == libc::RLIM_INFINITY
    {
    return Some(u64::MAX);
    }
  Some(limit.rlim_cur)
  }

/// There is no queryable fd limit on this platform, so none is logged.
#[cfg(not(unix))]
fn process_fd_limit() -> Option<u64>
  {
  None
  }

/// Waits for TERM or INT (Ctrl-C on Windows) or a shutdown signal, and
/// returns the exit code: 1 when a supervisor task panicked fatally.
async fn wait_signals(shared: &Shared, shutdown_rx: &mut watch::Receiver<bool>) -> i32
  {
  #[cfg(unix)]
    {
    if let Err(err) = unix_signals(shared, shutdown_rx).await
      {
      tracing::error!(target: "server", "signals: {err}");
      return 1;
      }
    }
  #[cfg(not(unix))]
    {
    windows_stop(shutdown_rx).await;
    }
  if shared.fatal.load(Ordering::Acquire)
    {
    1
    }
  else
    {
    0
    }
  }

/// The Unix signal loop: SIGHUP runs the config reload (SPEC §12), TERM
/// and INT end the wait, and an internal shutdown does too.
#[cfg(unix)]
async fn unix_signals(shared: &Shared, shutdown_rx: &mut watch::Receiver<bool>) -> std::io::Result<()>
  {
  use tokio::signal::unix::
    {
    signal,
    SignalKind,
    };
  let mut hangup = signal(SignalKind::hangup())?;
  let mut term = signal(SignalKind::terminate())?;
  let mut interrupt = signal(SignalKind::interrupt())?;
  loop
    {
    tokio::select!
      {
      _ = hangup.recv() =>
        {
        let _ = reload_shared(shared);
        }
      _ = term.recv() => break,
      _ = interrupt.recv() => break,
      changed = shutdown_rx.changed() =>
        {
        if changed.is_err() || *shutdown_rx.borrow()
          {
          break;
          }
        }
      }
    }
  Ok(())
  }

/// The Windows substitute for the signal loop: Ctrl-C or an internal
/// shutdown ends the wait.
#[cfg(not(unix))]
async fn windows_stop(shutdown_rx: &mut watch::Receiver<bool>)
  {
  tokio::select!
    {
    result = tokio::signal::ctrl_c() =>
      {
      if let Err(err) = result
        {
        tracing::error!(target: "server", "ctrl-c: {err}");
        }
      }
    changed = shutdown_rx.changed() =>
      {
      let _ = changed;
      }
    }
  }

#[cfg(all(test, unix))]
mod sighup
  {
  use super::*;
  use crate::config::LogLevel;

  #[tokio::test]
  async fn sighup_reloads_the_config_file()
    {
    let dir = std::env::temp_dir().join(format!("ovms-hup-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ovms.toml");
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen = "127.0.0.1:0".to_string();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen.clear();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    config.log.level = LogLevel::Info;
    std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    let loaded = Config::load(&path).unwrap();
    let running = launch(loaded, Some(path.clone()), true).await.unwrap();
    let mut next = running.handle.config();
    next.log.level = LogLevel::Debug;
    std::fs::write(&path, toml::to_string(&next).unwrap()).unwrap();
    let rc = unsafe { libc::kill(std::process::id() as i32, libc::SIGHUP) };
    assert_eq!(rc, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop
      {
      if running.handle.config().log.level == LogLevel::Debug
        {
        break;
        }
      assert!(tokio::time::Instant::now() < deadline, "SIGHUP did not reload");
      tokio::time::sleep(Duration::from_millis(20)).await;
      }
    assert_eq!(running.stop().await, 0);
    let _ = std::fs::remove_dir_all(&dir);
    }
  }

#[cfg(test)]
mod mail_flags
  {
  use super::{auth_feature_flags, public_url_warnings};
  use crate::config::
    {
    Config,
    EmailVerification,
    MailTransport,
    Registration,
    };

  /// A config with no `[mail]` section leaves mail unconfigured, and
  /// registration closes even though it is open by default (SPEC §9.1).
  #[test]
  fn registration_closed_without_mail()
    {
    let config = Config::default();
    assert_eq!(config.auth.registration, Registration::Open);
    assert!(!config.mail.configured());
    let (registration, password_reset, email_verification, email_verification_required) = auth_feature_flags(&config);
    assert!(!registration, "registration is closed without configured mail");
    assert!(!password_reset);
    assert!(!email_verification);
    assert!(!email_verification_required);
    }

  /// Mail configured but no `public_url`: reset and verification stay
  /// disabled. Review S18: with verification required (the default),
  /// registration closes with them — no verification link can be built.
  #[test]
  fn reset_disabled_without_public_url()
    {
    let mut config = Config::default();
    config.mail.transport = MailTransport::Sink;
    assert!(config.mail.configured());
    assert!(config.http.public_url.is_empty());
    let (registration, password_reset, email_verification, email_verification_required) = auth_feature_flags(&config);
    assert!(!registration, "review S18: registration closes without a public URL");
    assert!(!password_reset, "reset needs public_url");
    assert!(!email_verification);
    assert!(!email_verification_required);
    }

  /// Review S18: mail configured, `public_url` empty, verification
  /// required — registration is closed (a register would answer 403), and
  /// the one startup WARN says registration is closed because no
  /// verification link can be built.
  #[test]
  fn registration_closed_without_public_url()
    {
    let mut config = Config::default();
    config.mail.transport = MailTransport::Sink;
    assert!(config.mail.configured());
    assert!(config.http.public_url.is_empty());
    assert_eq!(config.auth.email_verification, EmailVerification::Required);
    let (registration, password_reset, email_verification, email_verification_required) = auth_feature_flags(&config);
    assert!(!registration, "registration is closed without a public URL");
    assert!(!password_reset);
    assert!(!email_verification);
    assert!(!email_verification_required);
    let warnings = public_url_warnings(&config);
    assert_eq!(warnings.len(), 1, "the one startup WARN");
    assert!(warnings[0].contains("registration is closed"), "{}", warnings[0]);
    // With verification not required, no link is needed, so registration
    // stays open: the close is specific to the required-verification state.
    config.auth.email_verification = EmailVerification::Optional;
    let (registration, _, _, _) = auth_feature_flags(&config);
    assert!(registration, "optional verification does not need a link");
    let warnings = public_url_warnings(&config);
    assert_eq!(warnings.len(), 1);
    assert!(!warnings[0].contains("registration is closed"), "{}", warnings[0]);
    }
  }

#[cfg(test)]
mod task_map
  {
  use super::
    {
    Config,
    test_start,
    };
  use std::time::Duration;

  /// A listener-less config in a fresh temp data dir, so the server starts
  /// with no sockets and nothing to collide with.
  fn config() -> Config
    {
    let dir = std::env::temp_dir().join(format!("ovms-task-map-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen.clear();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen.clear();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    config
    }

  /// Review 1, R1-16: the task map is keyed by connection id, so insert and
  /// remove cost one map operation each — no `retain` over the whole list
  /// per connect and close. The map drains back to the baseline, and the
  /// abort-all at shutdown still ends a parked task.
  #[tokio::test]
  async fn tracked_tasks_remove_in_constant_time()
    {
    let server = test_start(config()).await.expect("start");
    let ops0 = server.handle.task_ops();
    let baseline = server.handle.tracked_tasks();
    for _ in 0..1_000
      {
      server.handle.poke_connection_ok();
      }
    assert_eq!(server.handle.task_ops() - ops0, 1_000, "one insert per tracked task");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.handle.tracked_tasks() > baseline
      {
      assert!(tokio::time::Instant::now() < deadline, "tasks did not drain: {}", server.handle.tracked_tasks());
      tokio::time::sleep(Duration::from_millis(10)).await;
      }
    assert_eq!(server.handle.task_ops() - ops0, 2_000, "one remove per finished task");
    // The abort-all at shutdown: a parked task is aborted and stop is clean.
    server.handle.poke_connection_hold();
    assert_eq!(server.stop().await, 0);
    }
  }
