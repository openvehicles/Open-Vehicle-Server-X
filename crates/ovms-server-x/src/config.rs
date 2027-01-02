// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One TOML file plus `OVMS_<SECTION>__<KEY>` for single-level keys.
//!
//! figment 0.10.19 ships with its `toml` feature commented out, so the file is
//! parsed with the `toml` crate and merged through figment. Environment
//! overrides use figment's `Env` provider.

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };

use figment::
  {
  Figment,
  providers::
    {
    Env,
    Serialized,
    },
  };
use ovms_core::Cidr;
use serde::
  {
  Deserialize,
  Serialize,
  };

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config
  {
  #[serde(default)]
  pub server: Server,
  #[serde(default)]
  pub v2: V2,
  #[serde(default)]
  pub mqtt: Mqtt,
  #[serde(default)]
  pub http: Http,
  #[serde(default)]
  pub tls: Tls,
  #[serde(default)]
  pub core_db: CoreDb,
  #[serde(default)]
  pub history: History,
  #[serde(default)]
  pub auth: Auth,
  #[serde(default)]
  pub mail: Mail,
  #[serde(default)]
  pub push_apns: PushApns,
  #[serde(default)]
  pub push_fcm: PushFcm,
  #[serde(default)]
  pub push_remote: PushRemote,
  /// SPEC §33.2: the Expo receipt check. Optional section; the key
  /// defaults and hot-reloads.
  #[serde(default)]
  pub push_expo: PushExpo,
  #[serde(default)]
  pub limits: Limits,
  #[serde(default)]
  pub log: Log,
  #[serde(default)]
  pub democar: Democar,
  /// SPEC §32, §12: the MCP endpoint. Optional section; every key
  /// defaults, and all three hot-reload.
  #[serde(default)]
  pub mcp: Mcp,
  #[serde(default)]
  pub metrics: Metrics,
  #[serde(default)]
  pub notify: Notify,
  /// SPEC §12, §26.1: the `[support]` section. The struct exists in every
  /// build so `deny_unknown_fields` accepts one config file with either
  /// build; in a build without the feature the section is ignored with one
  /// startup WARN.
  #[serde(default)]
  pub support: Support,
  /// SPEC §12, §26.1: the `[forum]` section, as above.
  #[serde(default)]
  pub forum: Forum,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server
  {
  pub data_dir: String,
  pub public_name: String,
  pub trusted_proxies: Vec<String>,
  pub strict_secret_perms: bool,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct V2
  {
  pub listen: String,
  pub tls_listen: String,
  pub allow_password_on_plaintext: bool,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mqtt
  {
  pub listen: String,
  pub tls_listen: String,
  pub message_expiry_interval: u64,
  /// SPEC §8.2, §30 D8: account passwords on the plaintext MQTT listener.
  /// `false` refuses them; an API key and a legacy token still work. Default
  /// `true`, matching the built-in behaviour before revision 11. A reload
  /// applies at the next CONNECT.
  #[serde(default = "default_true")]
  pub allow_password_on_plaintext: bool,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Http
  {
  pub listen: String,
  pub tls_listen: String,
  pub public_url: String,
  pub redirect_to_https: bool,
  pub cors_origins: Vec<String>,
  pub v1_session_seconds: u64,
  /// SPEC §15, §25 decision 20: the raster tile URL of the location map.
  /// Empty turns the map off. Hot-reloads.
  pub map_tile_url: String,
  /// SEC0-11: set when the loaded `map_tile_url` was not a host-source; the
  /// loader cleared the URL (the map is off) and the server says so with
  /// one WARN at startup and on reload (`unsafe_value_warnings`). Not a
  /// config key.
  #[serde(skip)]
  pub map_tile_refused: bool,
  /// SPEC §25 decision 20: the attribution the map shows behind its (i)
  /// control. Hot-reloads.
  pub map_attribution: String,
  /// SPEC §33.14: the list of the vehicle pictures. Empty turns them off.
  /// Hot-reloads.
  pub catalogue_url: String,
  /// Set when the loaded `catalogue_url` was not a host-source and the
  /// loader cleared it, as `map_tile_refused`. Not a config key.
  #[serde(skip)]
  pub catalogue_refused: bool,
  /// SPEC §15, §12: the path under which the web UI, its assets and its
  /// routes are served. It starts and ends with `/`. Hot-reloads.
  #[serde(default = "default_ui_path")]
  pub ui_path: String,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tls
  {
  pub chain_file: String,
  pub key_file: String,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreDb
  {
  pub backend: CoreBackend,
  pub url: String,
  pub password_file: String,
  /// Store pool size. `0` means the engine default: 8 for sqlite, 32 for
  /// mysql. Logged at startup; a reload that changes it is refused
  /// (SPEC §12, §14).
  #[serde(default)]
  pub max_connections: u32,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History
  {
  pub backend: HistoryBackend,
  pub url: String,
  pub password_file: String,
  /// Store pool size. `0` means the engine default: 8 for sqlite, 32 for
  /// mysql. Logged at startup; a reload that changes it is refused
  /// (SPEC §12, §14).
  #[serde(default)]
  pub max_connections: u32,
  /// SPEC §7.5, §14: a record's lifetime from the module is clamped to this
  /// many days. `0` means no clamp. Hot-reloads (SPEC §12).
  #[serde(default)]
  pub max_lifetime_days: u32,
  /// SPEC §7.5, §14: rows per vehicle in the history store; the periodic
  /// sweep deletes the oldest rows over this. `0` means no cap.
  /// Hot-reloads (SPEC §12).
  #[serde(default)]
  pub max_rows_per_vehicle: u64,
  /// SPEC §7.5: the per-message log history (`log.history` in Perl). Every
  /// stored module record is also a history row with this lifetime;
  /// `0` turns the log off. Hot-reloads (SPEC §12).
  #[serde(default = "default_log_records_seconds")]
  pub log_records_seconds: u64,
  /// SPEC §7.5, decision D30: rows the hourly expiry sweep deletes per
  /// statement, so one sweep never holds a long write transaction. `0`
  /// means one unbatched statement. Hot-reloads (SPEC §12).
  #[serde(default = "default_expiry_batch_rows")]
  pub expiry_batch_rows: u64,
  /// SPEC §7.5, decision D30: the pause between two batches of the expiry
  /// sweep, in milliseconds. Hot-reloads (SPEC §12).
  #[serde(default = "default_expiry_batch_pause_ms")]
  pub expiry_batch_pause_ms: u64,
  /// SPEC §7.5, §12, §26.14: the lifetime of the `*-Log-Notification`
  /// records, in days (the Perl `[push] history` key). `0` turns the
  /// writing off. Hot-reloads and applies to the next notification.
  #[serde(default = "default_notification_days")]
  pub notification_days: u32,
  /// Round A15, SPEC §7.5, §14: how many unacknowledged records the `H`
  /// write queue holds; a full queue drops and counts. Read once at
  /// startup — the queue is created there, so a reload cannot resize it.
  #[serde(default = "default_queue_records")]
  pub queue_records: u64,
  /// SEC0-5, SPEC §7.5: the byte budget of the same queue. The records
  /// waiting in it may not hold more bytes together than this; a record
  /// that would pass the budget is dropped and counted in
  /// `records_dropped`, the same way as one a full queue cannot take.
  /// `0` means no byte limit. Read once at startup, with the queue.
  #[serde(default = "default_queue_bytes")]
  pub queue_bytes: u64,
  /// SPEC §7.5, decision D25: the per-vehicle share of the write queue, in
  /// records. A vehicle over its share loses only its own records, so one
  /// flooding module cannot fill the queue for the others. `0` means no
  /// share. Read once at startup, with the queue.
  #[serde(default = "default_queue_records_per_vehicle")]
  pub queue_records_per_vehicle: u64,
  /// Round A15, SPEC §7.5: how long the history writer drains its queue at
  /// shutdown before what is left is counted and logged as lost. Read once
  /// at startup, with the queue it drains.
  #[serde(default = "default_drain_seconds")]
  pub drain_seconds: u64,
  /// SPEC §33.6: the metrics the sampler records. At most 32 names. A
  /// position metric, a `v2.` name or an invalid name is a config error.
  /// Hot-reloads (SPEC §12).
  #[serde(default = "default_sample_metrics")]
  pub sample_metrics: Vec<String>,
  /// SPEC §33.6: the sampling interval in minutes. `0` turns sampling off.
  /// Hot-reloads (SPEC §12).
  #[serde(default = "default_sample_minutes")]
  pub sample_minutes: u64,
  /// SPEC §33.6: how long a `*-OVM-Metrics` record is kept, in days. At
  /// least 1. Hot-reloads (SPEC §12).
  #[serde(default = "default_sample_days")]
  pub sample_days: u32,
  }

/// SPEC §7.5: one day of per-message log history by default.
fn default_log_records_seconds() -> u64
  {
  86_400
  }

/// SPEC §7.5, decision D30: 5000 rows per expiry-sweep statement.
fn default_expiry_batch_rows() -> u64
  {
  5_000
  }

/// SPEC §7.5, decision D30: 100 ms between two batches of the sweep.
fn default_expiry_batch_pause_ms() -> u64
  {
  100
  }

/// SPEC §8.1, decision D28: a 5 s first-line deadline while the pre-auth
/// pool is more than half full.
fn default_mp_first_line_seconds_busy() -> u64
  {
  5
  }

/// SPEC §14, decision D32: a 10 s whole-handler timeout.
fn default_handler_timeout_seconds() -> u64
  {
  10
  }

/// SPEC §14, decision D32: 5 s to acquire a store pool connection.
fn default_db_acquire_seconds() -> u64
  {
  5
  }

/// SPEC §14, decision D32: 512 MiB held for all WebSocket connections
/// together.
fn default_ws_outbound_total_bytes() -> u64
  {
  536_870_912
  }

/// SPEC §7.5, §12: 30 days, the lifetime of a notification record.
fn default_notification_days() -> u32
  {
  30
  }

/// Round A15: 8192, measured in the 10k MariaDB soak. Records arrive at
/// about 520 a second in steady state (about 400 of them the per-message
/// log), so 1024 filled in two seconds and every database stall became a
/// drop; 8192 holds about 16 seconds of full-arrival traffic and drains
/// well inside the 30 s shutdown deadline.
fn default_queue_records() -> u64
  {
  8_192
  }

/// SEC0-5: 64 MiB. The queue holds at most `queue_records` records whose
/// `data` may each be 65,535 bytes, so the count alone bounds the heap at
/// several gigabytes; the byte budget bounds it at 64 MiB of payload,
/// about a minute of the measured full-arrival soak traffic.
fn default_queue_bytes() -> u64
  {
  67_108_864
  }

/// SPEC §7.5, decision D25: 256 records of one vehicle may wait in the write
/// queue at once.
fn default_queue_records_per_vehicle() -> u64
  {
  256
  }

/// SPEC §33.6: the default slow metrics the sampler records.
fn default_sample_metrics() -> Vec<String>
  {
  ["v.b.soc", "v.b.soh", "v.b.range.est", "v.b.temp", "v.b.12v.voltage", "v.b.12v.voltage.ref", "v.b.12v.current", "v.p.odometer"].into_iter().map(str::to_string).collect()
  }

/// SPEC §33.6: sample every 15 minutes.
fn default_sample_minutes() -> u64
  {
  15
  }

/// SPEC §33.6: keep a sample for 90 days.
fn default_sample_days() -> u32
  {
  90
  }

/// SPEC §33.6: a position metric is never recorded. The names and the two
/// prefixes below are refused in `sample_metrics`.
pub fn sample_metric_refused(name: &str) -> bool
  {
  matches!(name, "v.p.latitude" | "v.p.longitude" | "v.p.altitude" | "v.p.direction" | "v.p.location") || name.starts_with("v.p.gps") || name.starts_with("v.p.valet.")
  }

/// Round A15: 30 s. The measured 10k MariaDB soak drained the writer well
/// over the full-arrival rate of about 520 records a second, so the queue
/// of 8192 empties in far under this, and a database that has stopped
/// answering must not hold the shutdown open either.
fn default_drain_seconds() -> u64
  {
  30
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Auth
  {
  pub registration: Registration,
  pub email_verification: EmailVerification,
  /// SPEC §9.1, §12: `altcha` needs a solved proof-of-work payload from
  /// `auth.captcha`; `off` turns the check off.
  #[serde(default)]
  pub captcha: Captcha,
  /// SPEC §9.1, §12: the optional StopForumSpam check of a new
  /// registration. Always built; off by default.
  #[serde(default)]
  pub stopforumspam: StopForumSpam,
  pub jwt_key_file: String,
  pub data_key_file: String,
  #[serde(default)]
  pub oidc: Vec<Oidc>,
  /// SPEC §9.1, §30 D20: the proof-of-work cost of a new CAPTCHA challenge.
  /// A challenge issued before a change keeps the cost it carries. Default
  /// 1000. Hot-reloads (read when the challenge is issued).
  #[serde(default = "default_captcha_cost")]
  pub captcha_cost: u64,
  /// SPEC §12, §33.3: the redirect addresses the app may use. Empty turns
  /// browser sign-in off. Default `["com.openvehicles.ovmsx:/sign-in"]`.
  /// Hot-reloads.
  #[serde(default = "default_app_redirects")]
  pub app_redirects: Vec<String>,
  /// SPEC §12, §33.3: the life of a one-time app sign-in code, in seconds.
  /// Default 60. Hot-reloads (read when a code is issued).
  #[serde(default = "default_app_code_seconds")]
  pub app_code_seconds: u64,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Oidc
  {
  pub name: String,
  pub issuer: String,
  pub client_id: String,
  /// The static client secret, in a file (SPEC §12: secrets are file
  /// paths, never inline). Empty means a public client with no secret —
  /// or, when the Apple keys below are set, an Apple provider whose
  /// client secret the server signs itself.
  #[serde(default)]
  pub client_secret_file: String,
  /// SPEC §9.2 (stage 8): the `Sign in with Apple` keys. All three set
  /// together make the client secret the ES256 JWT the server signs with
  /// the .p8 private key in `key_file` (header `kid` = `key_id`,
  /// `alg` ES256; payload `iss` = `team_id`, `exp` 180 days out, `aud` =
  /// `https://appleid.apple.com`, `sub` = `client_id`). Setting only some
  /// of the three, or them together with `client_secret_file`, refuses
  /// the configuration.
  #[serde(default)]
  pub team_id: String,
  #[serde(default)]
  pub key_id: String,
  #[serde(default)]
  pub key_file: String,
  }

/// SPEC §9.1, §12: the `[auth.stopforumspam]` section. The check looks a new
/// registration's source address and email up at stopforumspam.org; a hit is
/// refused, a timeout or error lets the registration through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopForumSpam
  {
  #[serde(default)]
  pub enabled: bool,
  /// File holding the API key, needed only to report spammers. Empty means
  /// no reporting. Never inline.
  #[serde(default)]
  pub api_key_file: String,
  /// Refuse a registration when the address or email has at least this
  /// confidence (0-100).
  #[serde(default = "default_stopforumspam_min_confidence")]
  pub min_confidence: u8,
  /// Timeout of one lookup, in seconds.
  #[serde(default = "default_stopforumspam_timeout_seconds")]
  pub timeout_seconds: u64,
  }

/// SPEC §9.1: from 50 % confidence up, a registration is refused.
fn default_stopforumspam_min_confidence() -> u8
  {
  50
  }

/// SPEC §9.1: a lookup times out after 5 s and lets the registration
/// through.
fn default_stopforumspam_timeout_seconds() -> u64
  {
  5
  }

impl Default for StopForumSpam
  {
  /// The check is off by default, with the field defaults above.
  fn default() -> Self
    {
    Self
      {
      enabled: false,
      api_key_file: String::new(),
      min_confidence: 50,
      timeout_seconds: 5,
      }
    }
  }

/// SPEC §9.1, §12: the `auth.captcha` choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Captcha
  {
  #[default]
  Altcha,
  Off,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mail
  {
  pub from: String,
  /// `smtp` relays through an SMTP server; `sink` writes each message as an
  /// `.eml` file into `sink_dir`. Stage 3 addition (SPEC §12 proposal).
  pub transport: MailTransport,
  pub smtp_host: String,
  pub smtp_port: u16,
  pub smtp_tls: SmtpTls,
  pub username: String,
  pub password_file: String,
  /// Where the sink transport writes. Empty means `<data_dir>/mail-sink`.
  /// Read once at start, like `password_file` (SPEC §12).
  pub sink_dir: String,
  /// SPEC §11 (SC-10): the global mail rate, sends per minute across both
  /// outboxes. `0` means no cap. Hot-reloads.
  #[serde(default = "default_mail_max_per_minute")]
  pub max_per_minute: u64,
  }

/// SPEC §11 (SC-10): 60 mails a minute across both outboxes.
fn default_mail_max_per_minute() -> u64
  {
  60
  }

impl Mail
  {
  /// Mail is configured when the sink transport is on, or an SMTP host is
  /// set. SPEC §9.1: unconfigured mail closes registration at startup.
  pub fn configured(&self) -> bool
    {
    matches!(self.transport, MailTransport::Sink) || !self.smtp_host.is_empty()
    }
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushApns
  {
  pub key_file: String,
  pub key_id: String,
  pub team_id: String,
  pub bundle_id: String,
  /// Test hook: the endpoint the channel posts to. Empty means the
  /// production host. Not a sample-config key.
  #[serde(default)]
  pub endpoint: String,
  /// Test hook: the sandbox host. Empty means the production sandbox host.
  #[serde(default)]
  pub sandbox_endpoint: String,
  }

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushFcm
  {
  pub credentials_file: String,
  /// Test hook: the OAuth token endpoint. Empty means Google's.
  #[serde(default)]
  pub token_uri: String,
  /// Test hook: the FCM API host. Empty means `https://fcm.googleapis.com`.
  #[serde(default)]
  pub endpoint: String,
  }

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushRemote
  {
  pub allowed_users: Vec<String>,
  pub hub_url: String,
  pub username: String,
  pub key_file: String,
  /// Test hook: the Expo push endpoint. Empty means `https://exp.host`.
  #[serde(default)]
  pub expo_endpoint: String,
  }

/// SPEC §33.2, §12: the Expo delivery settings. The section is optional
/// and every key defaults; `receipt_check_minutes` hot-reloads with the
/// whole push settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushExpo
  {
  /// SPEC §33.2: the age, in minutes, at which a ticket id of an accepted
  /// Expo send is checked. `0` turns the receipt check off.
  #[serde(default = "default_receipt_check_minutes")]
  pub receipt_check_minutes: u64,
  }

impl Default for PushExpo
  {
  fn default() -> Self
    {
    Self { receipt_check_minutes: default_receipt_check_minutes() }
    }
  }

fn default_receipt_check_minutes() -> u64
  {
  15
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits
  {
  pub metrics_per_vehicle: u64,
  /// SPEC §8.6: stored module summaries kept per vehicle, 1 to 100.
  #[serde(default = "default_module_summaries_per_vehicle")]
  pub module_summaries_per_vehicle: u64,
  pub vehicles_per_user: u64,
  pub live_entries_total: u64,
  pub retained_topics_per_user: u64,
  /// Non-metric retained payload per user. Over it, the publish is forwarded
  /// and not retained. Proposed SPEC §14 row.
  pub retained_bytes_per_user: u64,
  pub exempt_cidrs: Vec<String>,
  pub mp_connections: u64,
  pub mqtt_connections: u64,
  pub http_connections: u64,
  pub ws_connections: u64,
  pub per_address_connections: u64,
  pub per_address_per_second: u64,
  pub pre_auth_per_listener: u64,
  /// SPEC §14 (SA-3): pre-authentication connections per source address,
  /// IPv4 /32 and IPv6 /64. Hot-reloads.
  #[serde(default)]
  pub pre_auth_per_source: u64,
  pub tls_handshake_seconds: u64,
  pub mp_first_line_seconds: u64,
  /// SPEC §8.1, decision D28: the MP first-line deadline while the
  /// listener's pre-authentication pool is more than half full.
  /// Hot-reloads (SPEC §12).
  #[serde(default = "default_mp_first_line_seconds_busy")]
  pub mp_first_line_seconds_busy: u64,
  /// SPEC §14, decision D32: the whole-handler timeout. A handler over it
  /// answers 503; the uploads and the WebSocket are not cut.
  /// Hot-reloads (SPEC §12).
  #[serde(default = "default_handler_timeout_seconds")]
  pub handler_timeout_seconds: u64,
  /// SPEC §14, decision D32: the store pool acquire timeout. Read once at
  /// startup, with the pools.
  #[serde(default = "default_db_acquire_seconds")]
  pub db_acquire_seconds: u64,
  /// SPEC §14, decision D32: outbound WebSocket bytes held for all
  /// connections together. Hot-reloads (SPEC §12).
  #[serde(default = "default_ws_outbound_total_bytes")]
  pub ws_outbound_total_bytes: u64,
  pub mqtt_connect_seconds: u64,
  pub ws_hello_seconds: u64,
  pub http_header_seconds: u64,
  pub http_body_seconds: u64,
  pub write_seconds: u64,
  pub mp_line_bytes: u64,
  pub http_header_bytes: u64,
  pub http_body_bytes: u64,
  pub push_hub_body_bytes: u64,
  pub ws_inbound_bytes: u64,
  pub mqtt_packet_bytes: u64,
  pub retained_payload_bytes: u64,
  pub mqtt_subscriptions_per_client: u64,
  pub mqtt_inflight: u64,
  pub max_mqueue_len: u64,
  pub retained_per_subscribe: u64,
  pub mqtt_topic_aliases: u64,
  pub mqtt_min_keepalive_seconds: u64,
  pub max_session_expiry_interval: u64,
  pub command_timeout_seconds: u64,
  /// SPEC §33.4: how long a `client_ref` of `vehicle.commands.create` is
  /// held for a safe retry, in minutes. `0` accepts the member and ignores
  /// it. Hot-reloads (SPEC §12).
  pub command_ref_minutes: u64,
  /// SPEC §33.4: the live `client_ref` references one user holds at most.
  /// A new reference over the cap is refused with `429` `rate_limited` and
  /// `Retry-After`, and a held reference is never dropped. `0` means no
  /// cap. Hot-reloads (SPEC §12).
  #[serde(default = "default_command_refs_per_user")]
  pub command_refs_per_user: u64,
  pub mp_idle_module_seconds: u64,
  pub mp_idle_app_seconds: u64,
  pub mp_idle_batch_seconds: u64,
  pub ws_calls: u64,
  pub ws_subscriptions: u64,
  pub ws_outbound_bytes: u64,
  pub ws_outbound_queue_bytes: u64,
  pub ws_ping_seconds: u64,
  pub ws_idle_seconds: u64,
  pub hash_permits: u64,
  pub hash_waiters: u64,
  pub hash_wait_seconds: u64,
  pub login_failures_per_minute: u64,
  pub login_per_minute: u64,
  pub registration_per_hour: u64,
  pub password_reset_per_hour: u64,
  pub totp_per_minute: u64,
  pub commands_per_minute_per_vehicle: u64,
  pub commands_per_minute_per_principal: u64,
  pub v1_rate_burst: u64,
  pub v1_rate_per_minute: u64,
  pub v1_rate_max: u64,
  pub push_queue: u64,
  pub push_workers: u64,
  pub push_send_timeout_seconds: u64,
  pub push_targets_per_delivery: u64,
  pub push_deliveries_per_minute: u64,
  /// SPEC §33.12: push messages the one shared paced sender (admin
  /// broadcast, unused-registration reminders) sends per minute. `0` sends
  /// without pacing. Hot-reloads (the sender reads it on every send).
  #[serde(default = "default_broadcast_pushes_per_minute")]
  pub broadcast_pushes_per_minute: u64,
  /// SPEC §33.13: the age, in days, at which an unused phone registration
  /// is reminded once. `0` = no reminder. Hot-reloads (read on each
  /// hourly pass).
  #[serde(default = "default_push_reminder_days")]
  pub push_reminder_days: u64,
  /// SPEC §33.13: the age, in days, at which a phone registration may be
  /// removed. `0` = never remove. When both keys are set this must be
  /// greater than `push_reminder_days`. Hot-reloads (read on each
  /// hourly pass).
  #[serde(default = "default_push_remove_days")]
  pub push_remove_days: u64,
  /// SPEC §14: `vehicle.notify.send` per minute per vehicle.
  pub notification_sends_per_minute_per_vehicle: u64,
  /// SPEC §8.1, §30 E3: `p` push registrations per MP session per minute.
  /// `0` means no limit. Hot-reloads (read on each registration).
  #[serde(default = "default_push_registrations_per_minute")]
  pub push_registrations_per_minute: u64,
  /// SPEC §8.1, decision D25: the inbound token bucket, per MP session and
  /// per MQTT client. `0` means no cap on that side. Hot-reloads (read on
  /// each inbound line).
  #[serde(default = "default_messages_per_second")]
  pub messages_per_second: u64,
  #[serde(default = "default_bytes_per_second")]
  pub bytes_per_second: u64,
  /// SPEC §14, decision E2: connections one account may hold, per protocol
  /// (MP, MQTT, WebSocket). A device (module) connection is per vehicle and
  /// does not count toward the owner's app cap. Over the cap the new
  /// connection is refused the way a full server is. `0` means no cap.
  /// Hot-reloads (read at the seat insert).
  #[serde(default = "default_connections_per_account")]
  pub connections_per_account: u64,
  /// SPEC §8.4, decision D22: how often a WebSocket re-checks the access of
  /// each vehicle-scoped subscription, in seconds. A subscription whose
  /// caller lost access ends with `unavailable`. `0` turns the sweep off.
  /// Hot-reloads (read on each sweep).
  #[serde(default = "default_ws_access_recheck_seconds")]
  pub ws_access_recheck_seconds: u64,
  /// SPEC §8.4, §26.9: the grant, forum, ticket, report, upload, attachment
  /// and search limits. The values are used by later rounds; the structs
  /// exist in every build.
  pub grants_per_hour: u64,
  pub grants_per_vehicle: u64,
  pub grant_max_days: u64,
  pub forum_posts_per_hour: u64,
  pub forum_threads_per_hour: u64,
  pub new_account_hours: u64,
  pub new_account_posts_per_hour: u64,
  pub tickets_per_day: u64,
  pub ticket_posts_per_hour: u64,
  pub reports_per_hour: u64,
  pub uploads_per_hour: u64,
  pub attachment_max_bytes: u64,
  pub attachment_quota_bytes: u64,
  pub search_per_minute: u64,
  /// Stage 5 SEC0-3: confirmation mails per user per hour, across
  /// `vehicle.push.create`, `vehicle.push.resend` and the MP/MQTT mail
  /// registration. `0` means no limit, as the other per-hour keys do.
  pub push_confirm_per_hour: u64,
  /// SPEC §14 (owner 2026-12-19): modern API keys and legacy v1 tokens of
  /// one user, together. `0` means no limit. Hot-reloads.
  #[serde(default = "default_api_keys_per_user")]
  pub api_keys_per_user: u64,
  /// SPEC §33.1: Expo registrations over HTTP v2, per user per minute.
  /// `0` means no limit. Hot-reloads (read on each registration).
  #[serde(default = "default_push_registrations_per_minute_per_user")]
  pub push_registrations_per_minute_per_user: u64,
  /// SPEC §33.9: the size of the serialised `data` of one app settings
  /// document. A larger write is `413` `payload_too_large`. 1 to 1,000,000,
  /// refused outside the range at load. Hot-reloads (read on each request).
  #[serde(default = "default_appdata_bytes")]
  pub appdata_bytes: u64,
  /// SPEC §33.9: the app settings documents of one user. A create above
  /// it is `409` `limit_reached`; a write of an existing document is never
  /// refused for the count. At least 1, refused below at load.
  /// Hot-reloads (read on each request).
  #[serde(default = "default_appdata_keys")]
  pub appdata_keys: u64,
  /// SPEC §26.14: immediate category mails per user per UTC day. `0` means
  /// no limit. Hot-reloads.
  #[serde(default = "default_category_mails_per_day")]
  pub category_mails_per_day: u64,
  /// SPEC §26.14: hours after `created_at` in which the author may edit or
  /// delete a post. `0` means no limit. Hot-reloads.
  #[serde(default = "default_edit_window_hours")]
  pub edit_window_hours: u64,
  /// Owner decision 2026-12-22 (Q1 = C): soft-deleted posts (forum and
  /// ticket posts alike) lose their body, their revision rows and their
  /// attachments this many days after the delete; the tombstone row stays.
  /// `0` disables the purge. Hot-reloads (read on each sweep pass).
  #[serde(default = "default_deleted_content_days")]
  pub deleted_content_days: u64,
  /// SPEC §11, §31 N4 (stage 7 round x9): jobs in the bulk mail queue of
  /// the category mail and the digest, separate from the 256-job alert,
  /// ticket and account queues. Read once at startup; a reload that
  /// changes it is refused.
  #[serde(default = "default_bulk_mail_queue")]
  pub bulk_mail_queue: u64,
  /// SPEC §11, §31 N4 (stage 7 round x9): the bulk class's own send rate,
  /// per minute, on top of `mail.max_per_minute` (which bulk mail takes no
  /// slot of). Hot-reloads.
  #[serde(default = "default_bulk_mails_per_minute")]
  pub bulk_mails_per_minute: u64,
  /// SPEC §8.4, §30 D21 (stage 7 x4a): grant mails per grantee per UTC day.
  /// A grant over the cap is still created and sends no mail. `0` means no
  /// limit. Hot-reloads.
  #[serde(default = "default_grant_mails_per_grantee_day")]
  pub grant_mails_per_grantee_day: u64,
  /// SPEC §26.4, §30 D29 (stage 7 round x7b): Markdown previews per user
  /// per minute. Read at startup (SPEC §14); a reload that changes it is
  /// refused.
  #[serde(default = "default_previews_per_minute")]
  pub previews_per_minute: u64,
  /// SPEC §26.8, §30 D31 (stage 7 round x7b): uploads that run at once on
  /// the server; one more answers 503 `unavailable`. Read at startup
  /// (SPEC §14); a reload that changes it is refused.
  #[serde(default = "default_uploads_concurrent")]
  pub uploads_concurrent: u64,
  /// SPEC §9.2, §30 D17: wrong TOTP or recovery codes per account in 24 hours
  /// before TOTP logins lock for 1 hour. `0` means no lock. Hot-reloads.
  #[serde(default = "default_totp_failures_per_day")]
  pub totp_failures_per_day: u64,
  /// SPEC §9.1, §30 D18: the shortest gap between two reset or verification
  /// mails for one identifier, in minutes. Requests inside the window still
  /// answer 204, with no mail. Hot-reloads.
  #[serde(default = "default_reset_mail_minutes")]
  pub reset_mail_minutes: u64,
  /// SPEC §9.2, §30 D26: device logins (MP-C, MQTT module logins) per source
  /// address per minute, in their own bucket, separate from the interactive
  /// one. `0` refuses every device login. Hot-reloads.
  #[serde(default = "default_device_login_per_minute")]
  pub device_login_per_minute: u64,
  /// SPEC §9.2, §30 D26: minutes without a failure after which a (account,
  /// source) failure streak resets. `0` means the streak never decays.
  /// Hot-reloads.
  #[serde(default = "default_login_streak_reset_minutes")]
  pub login_streak_reset_minutes: u64,
  /// SPEC §9.2, §30 E1: sign-in sessions (cookie sessions and refresh
  /// families) per user. Creating one more drops the oldest. `0` means no
  /// cap. Hot-reloads.
  #[serde(default = "default_sessions_per_user")]
  pub sessions_per_user: u64,
  /// SPEC §33.5: the most metric names one `vehicles.list` `metrics`
  /// parameter takes. Read at use time, so a reload applies.
  #[serde(default = "default_list_metrics_max")]
  pub list_metrics_max: u64,
  /// SPEC §33.5: the most metric names one `vehicle.metrics.list` `names`
  /// parameter takes. Read at use time, so a reload applies.
  #[serde(default = "default_metric_names_max")]
  pub metric_names_max: u64,
  }

/// SPEC §26.4, §30 D29 (stage 7 round x7b): the preview budget per user.
fn default_previews_per_minute() -> u64
  {
  30
  }

/// SPEC §26.8, §30 D31 (stage 7 round x7b): the upload concurrency cap.
fn default_uploads_concurrent() -> u64
  {
  4
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Log
  {
  pub level: LogLevel,
  pub format: LogFormat,
  #[serde(default)]
  pub component: ComponentLevels,
  #[serde(default)]
  pub vehicle: BTreeMap<String, SubjectLevel>,
  #[serde(default)]
  pub user: BTreeMap<String, SubjectLevel>,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ComponentLevels
  {
  pub server: Option<LogLevel>,
  pub config: Option<LogLevel>,
  pub core: Option<LogLevel>,
  pub store: Option<LogLevel>,
  pub history: Option<LogLevel>,
  pub auth: Option<LogLevel>,
  pub v2: Option<LogLevel>,
  pub mqtt: Option<LogLevel>,
  pub http: Option<LogLevel>,
  pub ws: Option<LogLevel>,
  pub push: Option<LogLevel>,
  pub mail: Option<LogLevel>,
  pub democar: Option<LogLevel>,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectLevel
  {
  pub level: LogLevel,
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Democar
  {
  pub enabled: bool,
  pub owner: String,
  pub public: bool,
  /// SPEC §16: commands a minute of the demo car, from all its users.
  #[serde(default = "default_demo_commands")]
  pub commands_per_minute: u64,
  /// SPEC §16: notifications an hour that the demo car also pushes.
  #[serde(default)]
  pub pushes_per_hour: u64,
  }

fn default_demo_commands() -> u64
  {
  300
  }

/// SPEC §32, §12: the MCP endpoint. The section is optional and every key
/// defaults; all three hot-reload (SPEC §32 M11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mcp
  {
  /// With `false`, `POST /api/v2/mcp` answers `404` (SPEC §32 M1).
  #[serde(default = "default_true")]
  pub enabled: bool,
  /// `run_console_command` is listed and callable only with `true` and a
  /// key with `command` (SPEC §32 M7). Off by default (owner decision O3).
  #[serde(default)]
  pub raw_console: bool,
  /// How long an action waits for its command before it answers with the
  /// state and id and points at `get_command` (SPEC §32 M7). Valid from 0
  /// to 30; a reload applies to the next request.
  #[serde(default = "default_mcp_command_wait_seconds")]
  pub command_wait_seconds: u64,
  }

/// SPEC §32 M7, M11: an action waits 5 s by default, never past the
/// handler timeout minus 2.
fn default_mcp_command_wait_seconds() -> u64
  {
  5
  }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics
  {
  pub forget_after: u64,
  /// SPEC §7.6, §12: the write-behind interval of the persisted vehicle
  /// records, in seconds. Hot-reloads (SPEC §12).
  #[serde(default = "default_persist_interval_seconds")]
  pub persist_interval_seconds: u64,
  }

/// SPEC §7.6: vehicle records persist every 10 s.
fn default_persist_interval_seconds() -> u64
  {
  10
  }

/// SPEC §14 (owner 2026-12-19): 50 keys and v1 tokens together; `0` is no limit.
fn default_api_keys_per_user() -> u64
  {
  50
  }

/// SPEC §33.4: 512 live `client_ref` references per user.
fn default_command_refs_per_user() -> u64
  {
  512
  }

/// SPEC §33.9: 64 KiB of serialised data per app settings document.
fn default_appdata_bytes() -> u64
  {
  65_536
  }

/// SPEC §33.9: 32 app settings documents per user.
fn default_appdata_keys() -> u64
  {
  32
  }

/// SPEC §26.14: 20 immediate category mails per user per UTC day.
fn default_category_mails_per_day() -> u64
  {
  20
  }

/// SPEC §26.14: 24 hours; `0` is no limit.
fn default_edit_window_hours() -> u64
  {
  24
  }

/// Owner decision 2026-12-22 (Q1 = C): 30 days after the delete; `0` is off.
fn default_deleted_content_days() -> u64
  {
  30
  }

/// SPEC §11, §31 N4 (round x9): 20000 jobs in the bulk mail queue.
fn default_bulk_mail_queue() -> u64
  {
  20_000
  }

/// SPEC §11, §31 N4 (round x9): 60 bulk mails per minute.
fn default_bulk_mails_per_minute() -> u64
  {
  60
  }

/// SPEC §12, §33.3: the default app redirect of OVMS-X.
fn default_app_redirects() -> Vec<String>
  {
  vec!["com.openvehicles.ovmsx:/sign-in".to_string()]
  }

/// SPEC §12, §33.3: a one-time app sign-in code lives 60 seconds.
fn default_app_code_seconds() -> u64
  {
  60
  }

/// SPEC §9.1, §30 D20: ten times the built-in cost of 100.
fn default_captcha_cost() -> u64
  {
  1000
  }

/// SPEC §9.2, §30 D17: 20 wrong codes a day, then a 1 hour lock.
fn default_totp_failures_per_day() -> u64
  {
  20
  }

/// SPEC §9.1, §30 D18: one mail per identifier per 10 minutes.
fn default_reset_mail_minutes() -> u64
  {
  10
  }

/// SPEC §9.2, §30 D26: 60 device logins a minute per address.
fn default_device_login_per_minute() -> u64
  {
  60
  }

/// SPEC §8.4, §30 D21 (stage 7 x4a): 5 grant mails per grantee per UTC day.
fn default_grant_mails_per_grantee_day() -> u64
  {
  5
  }

/// SPEC §9.2, §30 D26: the failure streak resets after 15 quiet minutes.
fn default_login_streak_reset_minutes() -> u64
  {
  15
  }

/// SPEC §9.2, §30 E1: 50 sign-in sessions per user.
fn default_sessions_per_user() -> u64
  {
  50
  }

/// SPEC §33.5: 16 exact metric names on one `vehicles.list` `metrics` parameter.
fn default_list_metrics_max() -> u64
  {
  16
  }

/// SPEC §33.5: 64 exact metric names on one `vehicle.metrics.list` `names` parameter.
fn default_metric_names_max() -> u64
  {
  64
  }

/// SPEC §8.1, §30 E3: 10 `p` push registrations per MP session per minute.
fn default_push_registrations_per_minute() -> u64
  {
  10
  }

/// SPEC §33.1: 60 Expo registrations over HTTP v2 per user per minute.
fn default_push_registrations_per_minute_per_user() -> u64
  {
  60
  }

/// SPEC §33.12: 600 paced-sender pushes per minute.
fn default_broadcast_pushes_per_minute() -> u64
  {
  600
  }

/// SPEC §33.13: the reminder is due at 90 days of age.
fn default_push_reminder_days() -> u64
  {
  90
  }

/// SPEC §33.13: the removal is allowed at 100 days of age.
fn default_push_remove_days() -> u64
  {
  100
  }

/// SPEC §8.1, decision D25: 50 inbound messages a second per session.
fn default_messages_per_second() -> u64
  {
  50
  }

/// SPEC §8.1, decision D25: 64 KiB of inbound payload a second per session.
fn default_bytes_per_second() -> u64
  {
  65_536
  }

/// SPEC §14, decision E2: 32 connections per account per protocol.
fn default_connections_per_account() -> u64
  {
  32
  }

/// SPEC §8.4, decision D22: 30 seconds between access sweeps.
fn default_ws_access_recheck_seconds() -> u64
  {
  30
  }

/// SPEC §12, §15: the web UI is served from the root path.
fn default_ui_path() -> String
  {
  "/".to_string()
  }

/// SPEC §12: the `[notify]` section. `vece_dir` empty means the embedded
/// `vece/*.vece` tables (SPEC §7.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notify
  {
  #[serde(default)]
  pub vece_dir: String,
  }

/// SPEC §12, §26.5: the `[support]` section. Used only with the `support`
/// feature (SPEC §26.1); in a build without it the section is accepted and
/// ignored with one startup WARN, so one config file works with either
/// build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Support
  {
  /// SPEC §26.5: an answered ticket with no reply from the opener for this
  /// many days is closed, with one mail to the opener.
  #[serde(default = "default_auto_close_days")]
  pub auto_close_days: u64,
  /// SPEC §26.13: how long a ticket waits for the module summary, in
  /// seconds. The command is abandoned after this and the post records why.
  #[serde(default = "default_module_summary_timeout_s")]
  pub module_summary_timeout_s: u64,
  }

/// SPEC §26.5: an answered ticket auto-closes after 14 quiet days.
fn default_auto_close_days() -> u64
  {
  14
  }

/// SPEC §26.13: a ticket waits 20 s for the module summary.
fn default_module_summary_timeout_s() -> u64
  {
  20
  }

/// SPEC §8.6: the newest stored module summaries kept per vehicle.
fn default_module_summaries_per_vehicle() -> u64
  {
  5
  }

impl Default for Support
  {
  /// Support defaults: 14 days to auto-close, 20 s for the module summary.
  fn default() -> Self
    {
    Self
      {
      auto_close_days: 14,
      module_summary_timeout_s: 20,
      }
    }
  }

/// SPEC §12, §26.1, §26.12: the `[forum]` section. As `[support]`, the
/// struct exists in every build; without the feature the section is
/// accepted and ignored with one startup WARN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forum
  {
  /// SPEC §26.12 "Avatar": `author_avatar` is sent only when this is on.
  /// Default on; a deployment that does not want Gravatar sets it `false`.
  #[serde(default = "default_true")]
  pub gravatar: bool,
  /// SPEC §26.14: the UTC hour the daily category digest is due, 0 to 23.
  /// Hot-reloads.
  #[serde(default = "default_digest_hour_utc")]
  pub digest_hour_utc: u64,
  /// SPEC §26.14: one line shown on every forum page, for example while the
  /// forum is imported live. Empty means no banner. Hot-reloads.
  #[serde(default)]
  pub notice: String,
  /// SPEC §26.14 (§31 L2): the most bytes the feed cache holds, over every
  /// feed and sitemap document together. Read once at start; a reload that
  /// changes it is refused.
  #[serde(default = "default_feed_cache_bytes")]
  pub feed_cache_bytes: u64,
  /// SPEC §26.4, §30 D29 (stage 7 round x7b): container nesting above this
  /// renders as escaped plain text. Hot-reloads; the renderer reads the
  /// live value on every render.
  #[serde(default = "default_max_nesting")]
  pub max_nesting: u64,
  // stage 7 x4b: new keys of this round, decision D12 and N10 (SPEC §30, §31).
  /// SPEC §30 D12: "Delete as spammer" is allowed for a self-registered
  /// account at most this many days old (a target that owns vehicles or has
  /// no forum content and is older is refused with `409` `ask_admin`).
  /// Hot-reloads.
  #[serde(default = "default_spammer_max_age_days")]
  pub spammer_max_age_days: u64,
  /// SPEC §31 N10: the most revisions one post keeps. The first is always
  /// kept and the oldest after it is dropped; a smaller value is raised to
  /// 2 at use. Hot-reloads.
  #[serde(default = "default_revisions_per_post")]
  pub revisions_per_post: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): the minutes an avatar (or a
  /// "no Gravatar") stays in the RAM cache; the avatar route answers
  /// `Cache-Control` max-age of this times 60. Hot-reloads.
  #[serde(default = "default_gravatar_cache_minutes")]
  pub gravatar_cache_minutes: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): the most avatars held in the
  /// cache. Read once at start; a reload that changes it is refused.
  #[serde(default = "default_gravatar_cache_entries")]
  pub gravatar_cache_entries: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): the bytes the avatar cache
  /// holds in total (64 MiB). Read once at start; a reload that changes it
  /// is refused.
  #[serde(default = "default_gravatar_cache_bytes")]
  pub gravatar_cache_bytes: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): the timeout of one Gravatar
  /// fetch, in seconds. Hot-reloads for the next fetch.
  #[serde(default = "default_gravatar_timeout_seconds")]
  pub gravatar_timeout_seconds: u64,
  /// SPEC §26.12, §30 D15 (stage 7 round x5): Gravatar fetches at the same
  /// time. Read once at start; a reload that changes it is refused.
  #[serde(default = "default_gravatar_fetches_concurrent")]
  pub gravatar_fetches_concurrent: u64,
  }

/// SPEC §26.4, §30 D29 (stage 7 round x7b): the nesting cap, 20 levels.
fn default_max_nesting() -> u64
  {
  20
  }

/// SPEC §26.12, §30 D15 (stage 7 round x5): an avatar is cached 60 minutes.
fn default_gravatar_cache_minutes() -> u64
  {
  60
  }

/// SPEC §26.12, §30 D15 (stage 7 round x5): at most 10000 avatars cached.
fn default_gravatar_cache_entries() -> u64
  {
  10_000
  }

/// SPEC §26.12, §30 D15 (stage 7 round x5): the avatar cache holds at most
/// 64 MiB.
fn default_gravatar_cache_bytes() -> u64
  {
  67_108_864
  }

/// SPEC §26.12, §30 D15 (stage 7 round x5): a Gravatar fetch times out
/// after 5 seconds.
fn default_gravatar_timeout_seconds() -> u64
  {
  5
  }

/// SPEC §26.12, §30 D15 (stage 7 round x5): at most 4 fetches at once.
fn default_gravatar_fetches_concurrent() -> u64
  {
  4
  }

/// Serde default for the boolean keys that are on when absent
/// (`forum.gravatar`, `mqtt.allow_password_on_plaintext`).
fn default_true() -> bool
  {
  true
  }

/// SPEC §26.14: the digest is due at 06:00 UTC.
fn default_digest_hour_utc() -> u64
  {
  6
  }

/// SPEC §26.14 (§31 L2): the feed cache holds at most 32 MiB.
fn default_feed_cache_bytes() -> u64
  {
  33_554_432
  }

// stage 7 x4b: defaults of the new `[forum]` keys (D12, N10).
/// SPEC §30 D12: a self-registration may be deleted as a spammer for 30 days.
fn default_spammer_max_age_days() -> u64
  {
  30
  }

/// SPEC §31 N10: a post keeps at most 50 revisions.
fn default_revisions_per_post() -> u64
  {
  50
  }

impl Default for Forum
  {
  /// Forum defaults: Gravatar on, the 06:00 UTC digest, and the remaining
  /// field defaults below.
  fn default() -> Self
    {
    Self
      {
      gravatar: true,
      digest_hour_utc: default_digest_hour_utc(),
      notice: String::new(),
      feed_cache_bytes: default_feed_cache_bytes(),
      max_nesting: default_max_nesting(),
      spammer_max_age_days: default_spammer_max_age_days(),
      revisions_per_post: default_revisions_per_post(),
      gravatar_cache_minutes: default_gravatar_cache_minutes(),
      gravatar_cache_entries: default_gravatar_cache_entries(),
      gravatar_cache_bytes: default_gravatar_cache_bytes(),
      gravatar_timeout_seconds: default_gravatar_timeout_seconds(),
      gravatar_fetches_concurrent: default_gravatar_fetches_concurrent(),
      }
    }
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Registration
  {
  Open,
  Closed,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmailVerification
  {
  Required,
  Optional,
  Off,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoreBackend
  {
  Sqlite,
  Mysql,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryBackend
  {
  None,
  Sqlite,
  Mysql,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmtpTls
  {
  Starttls,
  Tls,
  None,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailTransport
  {
  Smtp,
  Sink,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat
  {
  Text,
  Json,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel
  {
  Error,
  Warn,
  Info,
  Debug,
  Trace,
  }

impl Default for Server
  {
  /// `[server]` defaults: `./data`, a generic public name, no trusted
  /// proxies, lax secret permissions.
  fn default() -> Self
    {
    Self
      {
      data_dir: "./data".to_string(),
      public_name: "OVMS Server".to_string(),
      trusted_proxies: Vec::new(),
      strict_secret_perms: false,
      }
    }
  }

impl Default for V2
  {
  /// MP defaults: plaintext 6867 and TLS 6870, passwords allowed on
  /// plaintext (both are defaults per AGENTS/SPEC §5).
  fn default() -> Self
    {
    Self
      {
      listen: "0.0.0.0:6867".to_string(),
      tls_listen: "0.0.0.0:6870".to_string(),
      allow_password_on_plaintext: true,
      }
    }
  }

impl Default for Mqtt
  {
  /// MQTT defaults: 1883 and 8883, a 30-day message expiry interval,
  /// passwords allowed on plaintext.
  fn default() -> Self
    {
    Self
      {
      listen: "0.0.0.0:1883".to_string(),
      tls_listen: "0.0.0.0:8883".to_string(),
      message_expiry_interval: 2_592_000,
      allow_password_on_plaintext: default_true(),
      }
    }
  }

impl Default for Http
  {
  /// HTTP defaults: 6868 and 6869, the OpenStreetMap tile URL, the UI at
  /// the root, a 300 s v1 session.
  fn default() -> Self
    {
    Self
      {
      listen: "0.0.0.0:6868".to_string(),
      tls_listen: "0.0.0.0:6869".to_string(),
      public_url: String::new(),
      redirect_to_https: false,
      cors_origins: Vec::new(),
      v1_session_seconds: 300,
      map_tile_url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".to_string(),
      map_tile_refused: false,
      map_attribution: "© OpenStreetMap contributors".to_string(),
      catalogue_url: "https://catalogue.openvehicles.com/catalogue.json".to_string(),
      catalogue_refused: false,
      ui_path: "/".to_string(),
      }
    }
  }

impl Default for Tls
  {
  /// TLS defaults: `config/ovms-chain.crt` and `config/ovms.key`.
  fn default() -> Self
    {
    Self
      {
      chain_file: "config/ovms-chain.crt".to_string(),
      key_file: "config/ovms.key".to_string(),
      }
    }
  }

impl Default for CoreDb
  {
  /// Core store defaults: the sqlite backend under `data_dir`.
  fn default() -> Self
    {
    Self
      {
      backend: CoreBackend::Sqlite,
      url: String::new(),
      password_file: String::new(),
      max_connections: 0,
      }
    }
  }

impl Default for History
  {
  /// History store defaults: the store off (`HistoryBackend::None`); the
  /// queue, sweep and record-lifetime defaults live in the field comments
  /// and the `default_*` helpers.
  fn default() -> Self
    {
    Self
      {
      backend: HistoryBackend::None,
      url: String::new(),
      password_file: String::new(),
      max_connections: 0,
      max_lifetime_days: 365,
      max_rows_per_vehicle: 1_000_000,
      log_records_seconds: 86_400,
      expiry_batch_rows: default_expiry_batch_rows(),
      expiry_batch_pause_ms: default_expiry_batch_pause_ms(),
      notification_days: 30,
      queue_records: 8_192,
      queue_bytes: default_queue_bytes(),
      queue_records_per_vehicle: default_queue_records_per_vehicle(),
      drain_seconds: 30,
      sample_metrics: default_sample_metrics(),
      sample_minutes: default_sample_minutes(),
      sample_days: default_sample_days(),
      }
    }
  }

impl Default for Auth
  {
  /// Auth defaults: open registration, required mail verification, ALTCHA
  /// on, no OIDC providers, no key files set.
  fn default() -> Self
    {
    Self
      {
      registration: Registration::Open,
      email_verification: EmailVerification::Required,
      captcha: Captcha::Altcha,
      stopforumspam: StopForumSpam::default(),
      jwt_key_file: String::new(),
      data_key_file: String::new(),
      oidc: Vec::new(),
      captcha_cost: default_captcha_cost(),
      app_redirects: default_app_redirects(),
      app_code_seconds: default_app_code_seconds(),
      }
    }
  }

impl Default for Mail
  {
  /// Mail defaults: the SMTP transport on port 587 with STARTTLS, no
  /// account, so mail is unconfigured until `smtp_host` is set.
  fn default() -> Self
    {
    Self
      {
      from: String::new(),
      transport: MailTransport::Smtp,
      smtp_host: String::new(),
      smtp_port: 587,
      smtp_tls: SmtpTls::Starttls,
      username: String::new(),
      password_file: String::new(),
      sink_dir: String::new(),
      max_per_minute: 60,
      }
    }
  }

impl Default for PushApns
  {
  /// APNs defaults: no credentials set, the OVMS bundle id, production
  /// endpoints.
  fn default() -> Self
    {
    Self
      {
      key_file: String::new(),
      key_id: String::new(),
      team_id: String::new(),
      bundle_id: "com.openvehicles.ovms".to_string(),
      endpoint: String::new(),
      sandbox_endpoint: String::new(),
      }
    }
  }

impl Default for Limits
  {
  /// Every limit's default; the field comments and the `default_*` helpers
  /// carry the values and the SPEC decisions behind them.
  fn default() -> Self
    {
    Self
      {
      metrics_per_vehicle: 2048,
      module_summaries_per_vehicle: default_module_summaries_per_vehicle(),
      // SPEC §7.1 (reversed 2026-12-17, section 25 decision 18): Perl had
      // no limit, so the default is no limit; `0` means unlimited.
      vehicles_per_user: 0,
      live_entries_total: 5_000_000,
      retained_topics_per_user: 10_000,
      retained_bytes_per_user: 8 * 1024 * 1024,
      exempt_cidrs: Vec::new(),
      mp_connections: 12000,
      mqtt_connections: 12000,
      http_connections: 1500,
      ws_connections: 3000,
      per_address_connections: 64,
      per_address_per_second: 20,
      pre_auth_per_listener: 512,
      pre_auth_per_source: 16,
      tls_handshake_seconds: 60,
      mp_first_line_seconds: 15,
      mp_first_line_seconds_busy: default_mp_first_line_seconds_busy(),
      handler_timeout_seconds: default_handler_timeout_seconds(),
      db_acquire_seconds: default_db_acquire_seconds(),
      ws_outbound_total_bytes: default_ws_outbound_total_bytes(),
      mqtt_connect_seconds: 10,
      ws_hello_seconds: 10,
      http_header_seconds: 10,
      http_body_seconds: 30,
      write_seconds: 30,
      mp_line_bytes: 65536,
      http_header_bytes: 16384,
      http_body_bytes: 65536,
      push_hub_body_bytes: 1_048_576,
      ws_inbound_bytes: 1_048_576,
      mqtt_packet_bytes: 262144,
      retained_payload_bytes: 16384,
      mqtt_subscriptions_per_client: 100,
      mqtt_inflight: 32,
      max_mqueue_len: 8192,
      retained_per_subscribe: 5000,
      mqtt_topic_aliases: 32,
      mqtt_min_keepalive_seconds: 30,
      max_session_expiry_interval: 0,
      command_timeout_seconds: 30,
      command_ref_minutes: 10,
      command_refs_per_user: default_command_refs_per_user(),
      mp_idle_module_seconds: 960,
      mp_idle_app_seconds: 1200,
      mp_idle_batch_seconds: 300,
      ws_calls: 4,
      ws_subscriptions: 32,
      ws_outbound_bytes: 4_194_304,
      ws_outbound_queue_bytes: 4_194_304,
      ws_ping_seconds: 20,
      ws_idle_seconds: 60,
      // SPEC §9.2, §30 D27: 0 means cores minus 1 (minimum 1).
      hash_permits: 0,
      hash_waiters: 1024,
      hash_wait_seconds: 5,
      login_failures_per_minute: 5,
      login_per_minute: 10,
      registration_per_hour: 5,
      password_reset_per_hour: 5,
      totp_per_minute: 5,
      commands_per_minute_per_vehicle: 30,
      commands_per_minute_per_principal: 30,
      v1_rate_burst: 120,
      v1_rate_per_minute: 60,
      v1_rate_max: 240,
      push_queue: 10_000,
      push_workers: 8,
      push_send_timeout_seconds: 15,
      push_targets_per_delivery: 20,
      push_deliveries_per_minute: 60,
      broadcast_pushes_per_minute: default_broadcast_pushes_per_minute(),
      push_reminder_days: default_push_reminder_days(),
      push_remove_days: default_push_remove_days(),
      notification_sends_per_minute_per_vehicle: 20,
      push_registrations_per_minute: default_push_registrations_per_minute(),
      messages_per_second: default_messages_per_second(),
      bytes_per_second: default_bytes_per_second(),
      connections_per_account: default_connections_per_account(),
      ws_access_recheck_seconds: default_ws_access_recheck_seconds(),
      grants_per_hour: 20,
      grants_per_vehicle: 10,
      grant_max_days: 30,
      forum_posts_per_hour: 30,
      forum_threads_per_hour: 10,
      new_account_hours: 24,
      new_account_posts_per_hour: 3,
      tickets_per_day: 5,
      ticket_posts_per_hour: 30,
      reports_per_hour: 10,
      uploads_per_hour: 30,
      attachment_max_bytes: 10 * 1024 * 1024,
      attachment_quota_bytes: 200 * 1024 * 1024,
      search_per_minute: 20,
      push_confirm_per_hour: 10,
      api_keys_per_user: default_api_keys_per_user(),
      push_registrations_per_minute_per_user: default_push_registrations_per_minute_per_user(),
      appdata_bytes: default_appdata_bytes(),
      appdata_keys: default_appdata_keys(),
      category_mails_per_day: default_category_mails_per_day(),
      edit_window_hours: default_edit_window_hours(),
      deleted_content_days: default_deleted_content_days(),
      bulk_mail_queue: default_bulk_mail_queue(),
      bulk_mails_per_minute: default_bulk_mails_per_minute(),
      grant_mails_per_grantee_day: default_grant_mails_per_grantee_day(),
      previews_per_minute: default_previews_per_minute(),
      uploads_concurrent: default_uploads_concurrent(),
      totp_failures_per_day: default_totp_failures_per_day(),
      reset_mail_minutes: default_reset_mail_minutes(),
      device_login_per_minute: default_device_login_per_minute(),
      login_streak_reset_minutes: default_login_streak_reset_minutes(),
      sessions_per_user: default_sessions_per_user(),
      list_metrics_max: default_list_metrics_max(),
      metric_names_max: default_metric_names_max(),
      }
    }
  }

impl Default for Log
  {
  /// Logging defaults: Info level, text format, no per-component or
  /// per-subject overrides.
  fn default() -> Self
    {
    Self
      {
      level: LogLevel::Info,
      format: LogFormat::Text,
      component: ComponentLevels::default(),
      vehicle: BTreeMap::new(),
      user: BTreeMap::new(),
      }
    }
  }

impl Default for Democar
  {
  /// Democar defaults: off, owned by `demo`, not public.
  fn default() -> Self
    {
    Self
      {
      enabled: false,
      owner: "demo".to_string(),
      public: false,
      commands_per_minute: default_demo_commands(),
      pushes_per_hour: 0,
      }
    }
  }

impl Default for Mcp
  {
  /// MCP defaults (SPEC §32 M11): the endpoint on, the raw console off,
  /// a 5 s action wait.
  fn default() -> Self
    {
    Self
      {
      enabled: true,
      raw_console: false,
      command_wait_seconds: 5,
      }
    }
  }

impl Default for Metrics
  {
  /// Metric defaults: a week's forget-after, a 10 s persist interval.
  fn default() -> Self
    {
    Self
      {
      forget_after: 604_800,
      persist_interval_seconds: 10,
      }
    }
  }

impl Config
  {
  /// Load and validate the config file, with env overrides applied
  /// (`load_with(path, true)`).
  pub fn load(path: &Path) -> Result<Self, String>
    {
    Self::load_with(path, true)
    }

  /// Load from `path`; `env` chooses whether the `OVMS_*` overrides apply
  /// (tests read files without them).
  pub fn load_with(path: &Path, env: bool) -> Result<Self, String>
    {
    let text = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    Self::parse_with(&text, env)
    }

  /// Parse `text` over the built-in defaults, apply env overrides when
  /// `env`, validate, and warn once per feature section the build lacks
  /// (SPEC §12, §26.1). Startup and reload both come through here.
  pub fn parse_with(text: &str, env: bool) -> Result<Self, String>
    {
    let value: toml::Value = toml::from_str(text).map_err(|err| toml_error(text, &err))?;
    let feature_warnings = feature_section_warnings(&value);
    let mut figment = Figment::from(Serialized::defaults(Config::default())).merge(Serialized::defaults(value));
    if env
      {
      figment = figment.merge(env_provider());
      }
    let mut config: Config = figment.extract().map_err(|err| one_line(&err.to_string()))?;
    config.validate()?;
    config.apply_csp_url_rules();
    // Sections of a feature that is not built: accepted and ignored, with
    // one WARN (SPEC §12, §26.1). Startup and reload both come through here.
    for warning in feature_warnings
      {
      tracing::warn!(target: "config", "{warning}");
      }
    Ok(config)
    }

  /// Refuse a config that cannot run: malformed listen addresses or CIDR
  /// lists, a `*` CORS origin, a bad `public_url` or `ui_path`, an
  /// out-of-range summary limit, and an OIDC provider with a mixed or
  /// partial client secret (SPEC §9.2).
  pub fn validate(&self) -> Result<(), String>
    {
    for (name, value) in listen_pairs(self)
      {
      if value.is_empty()
        {
        continue;
        }
      value.parse::<SocketAddr>().map_err(|err| format!("{name}: {err}"))?;
      }
    parse_cidrs("server.trusted_proxies", &self.server.trusted_proxies)?;
    parse_cidrs("limits.exempt_cidrs", &self.limits.exempt_cidrs)?;
    if self.http.cors_origins.iter().any(|origin| origin.trim() == "*")
      {
      return Err("http.cors_origins must list origins; \"*\" cannot be used with cookies".to_string());
      }
    check_public_url(&self.http.public_url)?;
    if !(1..=100).contains(&self.limits.module_summaries_per_vehicle)
      {
      return Err("limits.module_summaries_per_vehicle must be from 1 to 100".to_string());
      }
    // SPEC §33.9: `appdata_bytes` is 1 to 1,000,000 — the 1 MiB WebSocket
    // message cap bounds what an unauthenticated PUT can make the server
    // buffer — and `appdata_keys` is at least 1. Refused at load, and a
    // reload with such a value keeps the running config (SPEC §12).
    if self.limits.appdata_bytes < 1 || self.limits.appdata_bytes > 1_000_000
      {
      return Err("limits.appdata_bytes must be from 1 to 1000000".to_string());
      }
    if self.limits.appdata_keys < 1
      {
      return Err("limits.appdata_keys must be at least 1".to_string());
      }
    // SPEC §33.13: 100 years at most, which also keeps the times in range.
    if self.limits.push_reminder_days > 36_500 || self.limits.push_remove_days > 36_500
      {
      return Err("limits.push_reminder_days and limits.push_remove_days must be at most 36500; 0 turns them off".to_string());
      }
    // SPEC §33.13: when both ages are set, the removal age must leave the
    // reminder and the gap between them. Refused at load, and a reload
    // with such a value keeps the running config (SPEC §12).
    if self.limits.push_reminder_days > 0
      && self.limits.push_remove_days > 0
      && self.limits.push_remove_days <= self.limits.push_reminder_days
      {
      return Err("limits.push_remove_days must be greater than limits.push_reminder_days".to_string());
      }
    // SPEC §32 M11: the action wait is bounded so it never runs past the
    // handler timeout (the clamp is `timeout - 2` at use time).
    if self.mcp.command_wait_seconds > 30
      {
      return Err("mcp.command_wait_seconds must be from 0 to 30".to_string());
      }
    if !self.http.ui_path.starts_with('/') || !self.http.ui_path.ends_with('/') || self.http.ui_path.starts_with("//")
      {
      return Err("http.ui_path must start and end with \"/\"".to_string());
      }
    // SPEC §9.2 (stage 8): an OIDC provider carries one kind of client
    // secret — the static `client_secret_file`, or the Apple
    // client-secret JWT keys (`team_id`, `key_id`, `key_file`) as a
    // complete triple, never both kinds, never a partial triple.
    for provider in &self.auth.oidc
      {
      let apple_keys = [&provider.team_id, &provider.key_id, &provider.key_file];
      let set = apple_keys.iter().filter(|value| !value.is_empty()).count();
      if set > 0 && !provider.client_secret_file.is_empty()
        {
        return Err(format!("auth.oidc: the provider '{}' sets both client_secret_file and the Apple keys (team_id, key_id, key_file); one kind of client secret only", provider.name));
        }
      if set > 0 && set < 3
        {
        return Err(format!("auth.oidc: the provider '{}' sets only part of the Apple keys (team_id, key_id, key_file); all three or none", provider.name));
        }
      }
    check_mock_endpoints(self)?;
    // SPEC §12, §33.3: an `app_redirects` entry has a scheme with a period,
    // or is an `https` address. Any other entry is a config error.
    for entry in &self.auth.app_redirects
      {
      if !app_redirect_ok(entry)
        {
        return Err(format!("auth.app_redirects: '{entry}' must have a scheme that contains a period, or be an https address"));
        }
      }
    // SPEC §12, §33.3: a one-time code lives 10 to 600 seconds.
    if !(10..=600).contains(&self.auth.app_code_seconds)
      {
      return Err(format!("auth.app_code_seconds must be 10 to 600, is {}", self.auth.app_code_seconds));
      }
    self.check_sample_metrics()?;
    Ok(())
    }

  /// SPEC §33.6: `sample_metrics` holds at most 32 names; a name of the
  /// wrong form, a `v2.` name or a position metric is refused with a
  /// message that names the metric. `sample_days` of 0 is refused the
  /// same way. Startup does not start, and a reload keeps the running
  /// config (SPEC §12).
  fn check_sample_metrics(&self) -> Result<(), String>
    {
    if self.history.sample_days == 0
      {
      return Err("history.sample_days must be at least 1".to_string());
      }
    if self.history.sample_metrics.len() > 32
      {
      return Err("history.sample_metrics holds at most 32 names".to_string());
      }
    for name in &self.history.sample_metrics
      {
      if ovms_core::metric_name_to_path(name).is_none()
        {
        return Err(format!("history.sample_metrics: invalid metric name {name}"));
        }
      if name == "v2" || name.starts_with("v2.")
        {
        return Err(format!("history.sample_metrics: {name} is an internal metric"));
        }
      if sample_metric_refused(name)
        {
        return Err(format!("history.sample_metrics: {name} is a position metric, and the server keeps no location history"));
        }
      }
    Ok(())
    }

  /// True when any of the three TLS listeners is configured.
  pub fn tls_enabled(&self) -> bool
    {
    !self.v2.tls_listen.is_empty() || !self.mqtt.tls_listen.is_empty() || !self.http.tls_listen.is_empty()
    }

  /// The core store URL, `sqlite:<data_dir>/ovms.db` when unset.
  pub fn core_db_url(&self) -> String
    {
    resolved_db(&self.core_db.url, &self.server.data_dir, "ovms.db")
    }

  /// The history store URL, `sqlite:<data_dir>/history.db` when unset.
  pub fn history_url(&self) -> String
    {
    resolved_db(&self.history.url, &self.server.data_dir, "history.db")
    }

  /// The EdDSA JWT signing key path, `<data_dir>/jwt.key` when unset.
  pub fn jwt_key_path(&self) -> PathBuf
    {
    resolved_key(&self.auth.jwt_key_file, &self.server.data_dir, "jwt.key")
    }

  /// The data-encryption key path, `<data_dir>/data.key` when unset.
  pub fn data_key_path(&self) -> PathBuf
    {
    resolved_key(&self.auth.data_key_file, &self.server.data_dir, "data.key")
    }

  /// Where the mail sink writes. An empty `mail.sink_dir` means
  /// `<data_dir>/mail-sink`. Stage 3 addition (SPEC §12 proposal).
  pub fn mail_sink_dir(&self) -> PathBuf
    {
    resolved_key(&self.mail.sink_dir, &self.server.data_dir, "mail-sink")
    }

  /// The parsed trusted-proxy CIDRs; already validated at load, so the
  /// `expect` cannot fire on a live config.
  pub fn trusted(&self) -> Vec<Cidr>
    {
    parse_cidrs("server.trusted_proxies", &self.server.trusted_proxies).expect("validated")
    }

  /// The parsed limit-exempt CIDRs; already validated at load.
  pub fn exempt(&self) -> Vec<Cidr>
    {
    parse_cidrs("limits.exempt_cidrs", &self.limits.exempt_cidrs).expect("validated")
    }

  /// Create `data_dir` if missing and, on Unix, restrict it to 0700 —
  /// keys, databases and the mail sink live under it.
  pub fn ensure_data_dir(&self) -> Result<(), String>
    {
    fs::create_dir_all(&self.server.data_dir).map_err(|err| format!("data_dir {}: {err}", self.server.data_dir))?;
    #[cfg(unix)]
      {
      use std::os::unix::fs::PermissionsExt;
      fs::set_permissions(&self.server.data_dir, fs::Permissions::from_mode(0o700)).map_err(|err| format!("data_dir {}: {err}", self.server.data_dir))?;
      }
    Ok(())
    }

  /// SEC0-11 (SPEC §14, §25 decision 20): the map tile URL goes into the
  /// CSP `img-src`, so it must parse as a host-source
  /// (`https://host[:port]`, no path, userinfo, whitespace or directive
  /// separators). A value that does not parse turns the map off: this
  /// clears the URL (so `api.get` answers `map: null` and the policy keeps
  /// `img-src 'self' data:`) and flags it; the server logs one WARN at
  /// startup and on reload through `unsafe_value_warnings`. The loader
  /// runs this on every load, so a reload applies it too. The catalogue
  /// URL (SPEC §33.14) goes into the same policy under the same rule.
  pub fn apply_csp_url_rules(&mut self)
    {
    self.http.catalogue_refused = !self.http.catalogue_url.trim().is_empty()
      && ovms_http::url_host_origin(&self.http.catalogue_url).is_none();
    if self.http.catalogue_refused
      {
      self.http.catalogue_url.clear();
      }
    self.http.map_tile_refused = !self.http.map_tile_url.trim().is_empty()
      && ovms_http::url_host_origin(&self.http.map_tile_url).is_none();
    if self.http.map_tile_refused
      {
      self.http.map_tile_url.clear();
      }
    }

  /// Warnings for secret files that exist and are group- or other-readable.
  /// A missing required file, or `strict_secret_perms` with a loose file, is an error.
  /// The permission bits are checked on Unix only.
  /// `tls.chain_file` is a public certificate and is not checked.
  pub fn check_secrets(&self) -> Result<Vec<String>, String>
    {
    let mut warnings = Vec::new();
    for (name, path) in self.secret_paths()
      {
      if !path.exists()
        {
        if self.must_exist(name)
          {
          return Err(format!("{name} {}: file not found", path.display()));
          }
        continue;
        }
      if let Some(warning) = loose_secret(name, &path)?
        {
        if self.server.strict_secret_perms
          {
          return Err(warning);
          }
        warnings.push(warning);
        }
      }
    Ok(warnings)
    }

  /// SPEC §12 (SC-7): one WARN per key for a value that is dangerous on its
  /// own — a catch-all CIDR in `trusted_proxies` or `exempt_cidrs`, SMTP
  /// security `none` with a username, and a plain HTTP listener on a
  /// non-loopback address. The server logs these at startup and on reload;
  /// they never refuse the config.
  pub fn unsafe_value_warnings(&self) -> Vec<String>
    {
    let mut warnings = Vec::new();
    let trusted = self.trusted();
    let catch_all = |list: &[Cidr]| -> Vec<String>
      {
      list.iter().filter(|cidr| cidr.is_catch_all()).map(catch_all_text).collect()
      };
    let wide = catch_all(&trusted);
    if !wide.is_empty()
      {
      warnings.push(format!("server.trusted_proxies contains {}: every peer is trusted, so X-Forwarded-For and PROXY headers can be forged", wide.join(", ")));
      }
    let exempt = catch_all(&self.exempt());
    if !exempt.is_empty()
      {
      warnings.push(format!("limits.exempt_cidrs contains {}: no peer is subject to the per-address limits", exempt.join(", ")));
      }
    if self.mail.smtp_tls == SmtpTls::None && !self.mail.username.is_empty()
      {
      warnings.push("mail.smtp_tls = \"none\" with mail.username set: the SMTP password crosses the network in clear".to_string());
      }
    if let Ok(addr) = self.http.listen.parse::<std::net::SocketAddr>()
      && !addr.ip().is_loopback()
      {
      warnings.push(format!("http.listen {addr} is a plain HTTP listener on a non-loopback address: use the TLS listener, or bind a loopback address behind a TLS-terminating proxy"));
      }
    // SEC0-11: the loader cleared a tile URL that was not a host-source;
    // the map is off.
    if self.http.map_tile_refused
      {
      warnings.push("http.map_tile_url is not a host-source (https://host[:port]): the location map is off".to_string());
      }
    if self.http.catalogue_refused
      {
      warnings.push("http.catalogue_url is not a host-source (https://host[:port]): the vehicle pictures are off".to_string());
      }
    warnings
    }
  /// Whether a secret file must already exist: the TLS key only when a TLS
  /// listener runs; the JWT and data keys are created on first start.
  fn must_exist(&self, name: &str) -> bool
    {
    if name == "tls.key_file"
      {
      return self.tls_enabled();
      }
    if name == "auth.jwt_key_file" || name == "auth.data_key_file"
      {
      return false;
      }
    true
    }

  /// Every configured secret file with its config key name, for
  /// `check_secrets`.
  fn secret_paths(&self) -> Vec<(&'static str, PathBuf)>
    {
    let mut out = Vec::new();
    let mut push = |name: &'static str, path: &str|
      {
      if !path.is_empty()
        {
        out.push((name, PathBuf::from(path)));
        }
      };
    push("tls.key_file", &self.tls.key_file);
    push("core_db.password_file", &self.core_db.password_file);
    push("history.password_file", &self.history.password_file);
    push("mail.password_file", &self.mail.password_file);
    push("push_apns.key_file", &self.push_apns.key_file);
    push("push_fcm.credentials_file", &self.push_fcm.credentials_file);
    push("push_remote.key_file", &self.push_remote.key_file);
    for provider in &self.auth.oidc
      {
      push("auth.oidc.client_secret_file", &provider.client_secret_file);
      push("auth.oidc.key_file", &provider.key_file);
      }
    out.push(("auth.jwt_key_file", self.jwt_key_path()));
    out.push(("auth.data_key_file", self.data_key_path()));
    out
    }
  }

/// SPEC §12: the keys whose change a reload refuses — listeners, store
/// backends and URLs, key files, and the startup-read bounds (queues,
/// caches, pools) that a reload cannot resize. Returned as `section.key`.
pub fn refused_keys(old: &Config, new: &Config) -> Vec<String>
  {
  let mut keys = Vec::new();
  for ((name, before), (_, after)) in listen_pairs(old).iter().zip(listen_pairs(new))
    {
    if before != &after
      {
      keys.push((*name).to_string());
      }
    }
  if old.core_db.backend != new.core_db.backend
    {
    keys.push("core_db.backend".to_string());
    }
  if old.core_db_url() != new.core_db_url()
    {
    keys.push("core_db.url".to_string());
    }
  if old.history.backend != new.history.backend
    {
    keys.push("history.backend".to_string());
    }
  if old.history_url() != new.history_url()
    {
    keys.push("history.url".to_string());
    }
  if old.server.data_dir != new.server.data_dir
    {
    keys.push("server.data_dir".to_string());
    }
  if old.jwt_key_path() != new.jwt_key_path()
    {
    keys.push("auth.jwt_key_file".to_string());
    }
  if old.data_key_path() != new.data_key_path()
    {
    keys.push("auth.data_key_file".to_string());
    }
  if old.core_db.password_file != new.core_db.password_file
    {
    keys.push("core_db.password_file".to_string());
    }
  if old.core_db.max_connections != new.core_db.max_connections
    {
    keys.push("core_db.max_connections".to_string());
    }
  if old.history.password_file != new.history.password_file
    {
    keys.push("history.password_file".to_string());
    }
  if old.history.max_connections != new.history.max_connections
    {
    keys.push("history.max_connections".to_string());
    }
  // Round A15: the queue is created at startup; a reload cannot resize it.
  if old.history.queue_records != new.history.queue_records
    {
    keys.push("history.queue_records".to_string());
    }
  // SEC0-5: the byte budget is read once at startup, with the queue.
  if old.history.queue_bytes != new.history.queue_bytes
    {
    keys.push("history.queue_bytes".to_string());
    }
  // SPEC §7.5, D25: the per-vehicle share is read once at startup, like the
  // queue.
  if old.history.queue_records_per_vehicle != new.history.queue_records_per_vehicle
    {
    keys.push("history.queue_records_per_vehicle".to_string());
    }
  // Round A15: the writer's drain deadline is fixed at startup with the
  // queue it drains.
  if old.history.drain_seconds != new.history.drain_seconds
    {
    keys.push("history.drain_seconds".to_string());
    }
  // D32 (SPEC §14): the pools are opened once at startup, so the acquire
  // timeout changes only with a restart.
  if old.limits.db_acquire_seconds != new.limits.db_acquire_seconds
    {
    keys.push("limits.db_acquire_seconds".to_string());
    }
  // SPEC §31 L2: the feed cache's byte bound is read once at startup.
  if old.forum.feed_cache_bytes != new.forum.feed_cache_bytes
    {
    keys.push("forum.feed_cache_bytes".to_string());
    }
  // D15 (SPEC §26.12): the avatar cache is created at startup and the
  // fetcher is bounded once; the cache minutes and the fetch timeout
  // hot-reload and are not refused.
  if old.forum.gravatar_cache_entries != new.forum.gravatar_cache_entries
    {
    keys.push("forum.gravatar_cache_entries".to_string());
    }
  if old.forum.gravatar_cache_bytes != new.forum.gravatar_cache_bytes
    {
    keys.push("forum.gravatar_cache_bytes".to_string());
    }
  if old.forum.gravatar_fetches_concurrent != new.forum.gravatar_fetches_concurrent
    {
    keys.push("forum.gravatar_fetches_concurrent".to_string());
    }
  // SPEC §11, §31 N4 (round x9): the bulk mail queue is created at
  // startup; a reload cannot resize it. The send rate hot-reloads and is
  // not refused.
  if old.limits.bulk_mail_queue != new.limits.bulk_mail_queue
    {
    keys.push("limits.bulk_mail_queue".to_string());
    }
  // D29/D31 (SPEC §14, stage 7 round x7b): the preview budget and the
  // upload concurrency cap are read at startup (SPEC §14, "no (startup)");
  // the nesting cap hot-reloads and is not refused.
  if old.limits.previews_per_minute != new.limits.previews_per_minute
    {
    keys.push("limits.previews_per_minute".to_string());
    }
  if old.limits.uploads_concurrent != new.limits.uploads_concurrent
    {
    keys.push("limits.uploads_concurrent".to_string());
    }
  keys
  }

/// The six listener keys and their values, for validation and for the
/// reload refusal check.
fn listen_pairs(config: &Config) -> [(&'static str, &str); 6]
  {
  [
    ("v2.listen", config.v2.listen.as_str()),
    ("v2.tls_listen", config.v2.tls_listen.as_str()),
    ("mqtt.listen", config.mqtt.listen.as_str()),
    ("mqtt.tls_listen", config.mqtt.tls_listen.as_str()),
    ("http.listen", config.http.listen.as_str()),
    ("http.tls_listen", config.http.tls_listen.as_str()),
  ]
  }

/// First line of the parser message, plus the source location. The stock
/// `Display` is a multi-line diagnostic; the log keeps one line.
fn toml_error(text: &str, err: &toml::de::Error) -> String
  {
  let message = err.message().lines().next().unwrap_or("parse error");
  match err.span()
    {
    Some(span) =>
      {
      let (line, column) = line_column(text, span.start);
      format!("toml: {message} (line {line}, column {column})")
      }
    None => format!("toml: {message}"),
    }
  }

/// A byte offset in `text` as 1-based line and column, on a char boundary.
fn line_column(text: &str, offset: usize) -> (usize, usize)
  {
  let offset = offset.min(text.len());
  let offset = (0..=offset).rev().find(|at| text.is_char_boundary(*at)).unwrap_or(0);
  let head = &text[..offset];
  let line = head.chars().filter(|ch| *ch == '\n').count() + 1;
  let column = match head.rfind('\n')
    {
    Some(at) => text[at + 1..offset].chars().count() + 1,
    None => head.chars().count() + 1,
    };
  (line, column)
  }

/// The first line of a multi-line error string, for the log.
fn one_line(err: &str) -> String
  {
  err.lines().next().unwrap_or("").to_string()
  }

/// The store URL, `sqlite:<data_dir>/<file>` when the config leaves it
/// empty.
fn resolved_db(url: &str, data_dir: &str, file: &str) -> String
  {
  if url.is_empty()
    {
    let path = Path::new(data_dir).join(file);
    format!("sqlite:{}", path.display())
    }
  else
    {
    url.to_string()
    }
  }

/// A key or sink path, `<data_dir>/<file>` when the config leaves it empty.
fn resolved_key(path: &str, data_dir: &str, file: &str) -> PathBuf
  {
  if path.is_empty()
    {
    Path::new(data_dir).join(file)
    }
  else
    {
    PathBuf::from(path)
    }
  }

/// SPEC §12, §33.3: a redirect entry is allowed when its scheme contains a
/// period, or when the address is `https`.
fn app_redirect_ok(entry: &str) -> bool
  {
  let Some((scheme, _)) = entry.split_once(':')
  else
    {
    return false;
    };
  if scheme.is_empty()
    {
    return false;
    }
  scheme.eq_ignore_ascii_case("https") || scheme.contains('.')
  }

/// `http.public_url` must be an http or https URL with a host; empty is
/// allowed (the UI then uses relative addresses).
fn check_public_url(url: &str) -> Result<(), String>
  {
  if url.is_empty()
    {
    return Ok(());
    }
  let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).ok_or_else(|| "http.public_url must be an http or https URL".to_string())?;
  let host = rest.split(['/', '?', '#']).next().unwrap_or("");
  if host.is_empty() || host.contains(' ')
    {
    return Err("http.public_url has no host".to_string());
    }
  Ok(())
  }

/// One mock-endpoint override: the config key and the URL that was set.
pub fn mock_endpoint_overrides(config: &Config) -> Vec<(&'static str, String)>
  {
  let mut out = Vec::new();
  let mut push = |key: &'static str, value: &str|
    {
    if !value.is_empty()
      {
      out.push((key, value.to_string()));
      }
    };
  push("push_apns.endpoint", &config.push_apns.endpoint);
  push("push_apns.sandbox_endpoint", &config.push_apns.sandbox_endpoint);
  push("push_fcm.endpoint", &config.push_fcm.endpoint);
  push("push_fcm.token_uri", &config.push_fcm.token_uri);
  push("push_remote.expo_endpoint", &config.push_remote.expo_endpoint);
  out
  }

/// Review 3, S10: a non-loopback host with a non-`https` URL is a config
/// error. Loopback `http` stays allowed, so the mocks keep working.
///
/// Review 4, F8: the host is parsed, not split on the first colon, so
/// userinfo cannot hide the real host. `http://user:pass@evil.example/…`
/// is host `evil.example` and is refused.
fn check_mock_endpoints(config: &Config) -> Result<(), String>
  {
  for (key, url) in mock_endpoint_overrides(config)
    {
    let (scheme, host) = endpoint_host(&url).ok_or_else(|| format!("{key}: must be an http or https URL"))?;
    if scheme == "https"
      {
      continue;
      }
    if !loopback_host(&host)
      {
      return Err(format!("{key}: a non-loopback host must use https"));
      }
    }
  Ok(())
  }

/// `scheme://[userinfo@]host[:port][/…]`. Userinfo is skipped; the host is
/// what remains up to the port or the path. Anything else is not a URL.
fn endpoint_host(url: &str) -> Option<(&str, String)>
  {
  let (scheme, rest) = url.strip_prefix("https://").map(|rest| ("https", rest)).or_else(|| url.strip_prefix("http://").map(|rest| ("http", rest)))?;
  let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
  if authority.is_empty() || authority.contains(' ')
    {
    return None;
    }
  let hostport = authority.rsplit_once('@').map(|(_, host)| host).unwrap_or(authority);
  let host = if let Some(inner) = hostport.strip_prefix('[')
    {
    inner.split(']').next().unwrap_or("").to_string()
    }
  else
    {
    hostport.split(':').next().unwrap_or("").to_string()
    };
  if host.is_empty()
    {
    return None;
    }
  Some((scheme, host))
  }

/// The hosts a mock endpoint may still reach over plain http.
fn loopback_host(host: &str) -> bool
  {
  matches!(host, "127.0.0.1" | "localhost" | "::1")
  }

/// One WARN per mock-endpoint override that is set (review 3, S10). The
/// text names the scheme and the host only, never userinfo or the path
/// (review 4, F8), so a credential embedded in the URL cannot reach the log.
pub fn mock_endpoint_warnings(config: &Config) -> Vec<String>
  {
  mock_endpoint_overrides(config)
    .into_iter()
    .filter_map(|(key, url)|
      {
      let (scheme, host) = endpoint_host(&url)?;
      Some(format!("{key} is overridden to {scheme}://{host}"))
      })
    .collect()
  }

/// Parse every CIDR string, naming the config key in the error.
fn parse_cidrs(name: &str, values: &[String]) -> Result<Vec<Cidr>, String>
  {
  let mut out = Vec::new();
  for value in values
    {
    out.push(value.parse().map_err(|err: String| format!("{name}: {err}"))?);
    }
  Ok(out)
  }

/// Sections of a feature that is not built (SPEC §12, §26.1): one WARN per
/// section that the file carries and this build has no feature for, so one
/// config file works with either build. In a build with the feature the
/// section is used by later rounds and warns never.
fn feature_section_warnings(value: &toml::Value) -> Vec<String>
  {
  let mut out = Vec::new();
  if !cfg!(feature = "forum") && section_present(value, "forum")
    {
    out.push("[forum] is ignored: this build has no forum feature".to_string());
    }
  if !cfg!(feature = "support") && section_present(value, "support")
    {
    out.push("[support] is ignored: this build has no support feature".to_string());
    }
  out
  }

/// The section is there when the key holds a table (`[forum]` or
/// `forum = { … }`). A non-table key fails the parse before this runs.
fn section_present(value: &toml::Value, name: &str) -> bool
  {
  value.get(name).and_then(|item| item.as_table()).is_some()
  }

/// `OVMS_<SECTION>__<KEY>` overrides, single-level scalar keys only:
/// lists and nested tables (`log.vehicle`, `auth.oidc`, …) are skipped,
/// since their values are not one scalar per key.
fn env_provider() -> Env
  {
  const SKIP: &[&str] =
    &[
    "server.trusted_proxies",
    "http.cors_origins",
    "push_remote.allowed_users",
    "limits.exempt_cidrs",
    "log.component",
    "log.vehicle",
    "log.user",
    "auth.oidc",
    ];
  Env::prefixed("OVMS_").split("__").filter(move |key|
    {
    let key = key.as_str().to_ascii_lowercase();
    key.matches('.').count() == 1 && !SKIP.iter().any(|item| *item == key)
    })
  }

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The warning for a secret file readable by group or other (Unix only;
/// other platforms cannot tell and never warn).
fn loose_secret(name: &str, path: &Path) -> Result<Option<String>, String>
  {
  #[cfg(unix)]
    {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::metadata(path).map_err(|err| format!("{name} {}: {err}", path.display()))?;
    if meta.permissions().mode() & 0o044 != 0
      {
      return Ok(Some(format!("secret file {name} {} is readable by group or other", path.display())));
      }
    Ok(None)
  }
  #[cfg(not(unix))]
    {
    let _ = (name, path);
    Ok(None)
    }
  }

/// The catch-all CIDR as the config wrote it, for the WARN text.
fn catch_all_text(cidr: &Cidr) -> String
  {
  cidr.to_text()
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    Config,
    refused_keys,
    };

  /// The sample config parsed without env overrides — the shared fixture.
  fn sample() -> Config
    {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ovms-server-x.sample.toml");
    Config::load_with(&path, false).unwrap()
    }

  /// How many captured log lines contain `needle`.
  fn count_lines(lines: &[String], needle: &str) -> usize
    {
    lines.iter().filter(|line| line.contains(needle)).count()
    }

  /// Run `body` with the log capture on, and return the captured lines.
  /// The warning tests read the startup WARN out of this capture, the same
  /// way `config_warn_tests` reads the reload WARNs.
  async fn captured<R>(body: impl FnOnce() -> R) -> Vec<String>
    {
    use arc_swap::ArcSwap;
    use std::sync::
      {
      Arc,
      Mutex,
      };
    crate::log::install();
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let settings = Arc::new(ArcSwap::from_pointee(crate::log::LogSettings::from_config(&Config::default())));
    crate::log::scope(crate::log::LogLocal
      {
      settings,
      capture: Some(lines.clone()),
      }, async
      {
      body();
      }).await;
    lines.lock().expect("lines").clone()
    }

  #[test]
  fn sample_file_parses()
    {
    let config = sample();
    assert!(config.democar.enabled);
    assert_eq!(config.v2.listen, "0.0.0.0:6867");
    assert_eq!(config.auth.registration, super::Registration::Open);
    // SPEC §25 decision 22: the sample turns history on; the built-in
    // default when the key is absent stays none.
    assert_eq!(config.history.backend, super::HistoryBackend::Sqlite);
    assert_eq!(Config::default().history.backend, super::HistoryBackend::None);
    assert_eq!(config.mail.smtp_tls, super::SmtpTls::Starttls);
    assert!(config.auth.oidc.is_empty());
    // Round a1, SPEC §12: the new keys parse with their defaults.
    assert_eq!(config.http.ui_path, "/");
    assert_eq!(config.auth.captcha, super::Captcha::Altcha);
    // SPEC §32, §12: the `[mcp]` section and its defaults.
    assert!(config.mcp.enabled);
    assert!(!config.mcp.raw_console);
    assert_eq!(config.mcp.command_wait_seconds, 5);
    assert_eq!(Config::default().mcp, config.mcp);
    assert!(!config.auth.stopforumspam.enabled);
    assert_eq!(config.auth.stopforumspam.api_key_file, "");
    assert_eq!(config.auth.stopforumspam.min_confidence, 50);
    assert_eq!(config.auth.stopforumspam.timeout_seconds, 5);
    assert_eq!(config.limits.grants_per_hour, 20);
    assert_eq!(config.limits.attachment_quota_bytes, 209_715_200);
    assert_eq!(config.limits.search_per_minute, 20);
    // SPEC §8.4, §30 D21 (stage 7 x4a): the grant-mail cap per grantee.
    assert_eq!(config.limits.grant_mails_per_grantee_day, 5);
    assert_eq!(Config::default().limits.grant_mails_per_grantee_day, 5);
    // SPEC §8.1, §30 E3: the `p` registration cap per MP session.
    assert_eq!(config.limits.push_registrations_per_minute, 10);
    assert_eq!(Config::default().limits.push_registrations_per_minute, 10);
    // SPEC §33.1: Expo registrations over HTTP v2, per user.
    assert_eq!(config.limits.push_registrations_per_minute_per_user, 60);
    assert_eq!(Config::default().limits.push_registrations_per_minute_per_user, 60);
    // SPEC §33.12: the paced sender's rate.
    assert_eq!(config.limits.broadcast_pushes_per_minute, 600);
    assert_eq!(Config::default().limits.broadcast_pushes_per_minute, 600);
    // SPEC §30, stage 7 round x3: the authentication keys.
    assert!(config.mqtt.allow_password_on_plaintext);
    assert_eq!(config.auth.captcha_cost, 1000);
    assert_eq!(config.limits.totp_failures_per_day, 20);
    assert_eq!(config.limits.reset_mail_minutes, 10);
    assert_eq!(config.limits.device_login_per_minute, 60);
    assert_eq!(config.limits.login_streak_reset_minutes, 15);
    assert_eq!(config.limits.sessions_per_user, 50);
    // SPEC §8.1, decision D25: the inbound token bucket.
    assert_eq!(config.limits.messages_per_second, 50);
    assert_eq!(config.limits.bytes_per_second, 65_536);
    assert_eq!(Config::default().limits.messages_per_second, 50);
    // SPEC §8.4, decision D22: the access sweep interval.
    assert_eq!(config.limits.ws_access_recheck_seconds, 30);
    // SPEC §14, decision E2: connections per account per protocol.
    assert_eq!(config.limits.connections_per_account, 32);
    assert_eq!(Config::default().limits.connections_per_account, 32);
    assert_eq!(config.support.auto_close_days, 14);
    assert_eq!(config.forum, super::Forum::default());
    // SPEC §12, §26.14: the notification record lifetime, in days.
    assert_eq!(config.history.notification_days, 30);
    assert_eq!(Config::default().history.notification_days, 30);
    }

  /// SPEC §9.2: 1024 waiters, because 4 permits x 5 s wait / 20 ms verify
  /// serves 1000 (review 1, R1-11).
  #[test]
  fn config_hash_waiters_default_1024()
    {
    assert_eq!(Config::default().limits.hash_waiters, 1024);
    assert_eq!(sample().limits.hash_waiters, 1024);
    }

  #[test]
  fn defaults_match_sample_except_democar_and_history()
    {
    let mut config = sample();
    config.democar.enabled = false;
    // SPEC §25 decision 22: the sample turns history on; the default stays none.
    config.history.backend = super::HistoryBackend::None;
    assert_eq!(config, Config::default());
    }

  #[test]
  fn unknown_key_and_bad_enum_fail()
    {
    let err = Config::parse_with("server = { nope = 1 }\n", false).unwrap_err();
    assert!(err.contains("nope") || err.contains("unknown"), "{err}");
    let err = Config::parse_with("auth = { registration = \"sometimes\" }\n", false).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("registration") || err.contains("sometimes"), "{err}");
    }

  /// SPEC §9.2 (stage 8): the Apple keys parse, with `client_secret_file`
  /// absent (its default is empty) — the Apple provider carries no static
  /// secret.
  #[test]
  fn apple_provider_keys_parse()
    {
    let config = Config::parse_with(
      r#"
[[auth.oidc]]
name = "apple"
issuer = "https://appleid.apple.com"
client_id = "com.example.signin"
team_id = "TEAM1234"
key_id = "KEY1234"
key_file = "config/oidc-apple.p8"
"#,
      false,
      ).expect("the Apple provider parses");
    assert_eq!(config.auth.oidc.len(), 1);
    let provider = &config.auth.oidc[0];
    assert_eq!(provider.team_id, "TEAM1234");
    assert_eq!(provider.key_id, "KEY1234");
    assert_eq!(provider.key_file, "config/oidc-apple.p8");
    assert_eq!(provider.client_secret_file, "", "the Apple provider carries no static secret");
    }

  /// SPEC §9.2 (stage 8): a provider carrying both kinds of client secret
  /// — the static `client_secret_file` and the Apple key triple — is
  /// refused at config load, in the shape every other config refusal has.
  #[test]
  fn apple_provider_with_both_secret_kinds_refused()
    {
    let err = Config::parse_with(
      r#"
[[auth.oidc]]
name = "apple"
issuer = "https://appleid.apple.com"
client_id = "com.example.signin"
client_secret_file = "config/oidc-apple.secret"
team_id = "TEAM1234"
key_id = "KEY1234"
key_file = "config/oidc-apple.p8"
"#,
      false,
      ).unwrap_err();
    assert!(err.contains("auth.oidc") && err.contains("apple"), "{err}");
    assert!(err.contains("both"), "{err}");
    }

  /// SPEC §9.2 (stage 8): a partial Apple key triple — any of
  /// `team_id`, `key_id`, `key_file` without the other two — is refused
  /// at config load.
  #[test]
  fn apple_provider_with_partial_key_triple_refused()
    {
    for (label, partial) in
      [
      ("team_id only", "team_id = \"TEAM1234\"\n"),
      ("key_id only", "key_id = \"KEY1234\"\n"),
      ("key_file only", "key_file = \"config/oidc-apple.p8\"\n"),
      ("team_id and key_id", "team_id = \"TEAM1234\"\nkey_id = \"KEY1234\"\n"),
      ("key_id and key_file", "key_id = \"KEY1234\"\nkey_file = \"config/oidc-apple.p8\"\n"),
      ]
      {
      let toml = format!(
        r#"
[[auth.oidc]]
name = "apple"
issuer = "https://appleid.apple.com"
client_id = "com.example.signin"
{partial}
"#
        );
      let err = Config::parse_with(&toml, false).unwrap_err();
      assert!(err.contains("auth.oidc") && err.contains("apple"), "{label}: {err}");
      assert!(err.contains("part of the Apple keys"), "{label}: {err}");
      }
    }

  #[test]
  fn empty_paths_resolve_under_data_dir()
    {
    let config = Config::default();
    // Windows joins with a backslash.
    let data = std::path::Path::new("./data");
    assert_eq!(config.core_db_url(), format!("sqlite:{}", data.join("ovms.db").display()));
    assert_eq!(config.history_url(), format!("sqlite:{}", data.join("history.db").display()));
    assert_eq!(config.jwt_key_path(), std::path::PathBuf::from("./data/jwt.key"));
    assert_eq!(config.data_key_path(), std::path::PathBuf::from("./data/data.key"));
    }

  #[test]
  fn reload_refuses_listen_and_database_changes()
    {
    let old = Config::default();
    let mut listen = old.clone();
    listen.http.listen = "127.0.0.1:9".to_string();
    assert_eq!(refused_keys(&old, &listen), vec!["http.listen".to_string()]);
    let mut backend = old.clone();
    backend.core_db.backend = super::CoreBackend::Mysql;
    assert_eq!(refused_keys(&old, &backend), vec!["core_db.backend".to_string()]);
    let mut url = old.clone();
    url.history.url = "sqlite:/tmp/other.db".to_string();
    assert_eq!(refused_keys(&old, &url), vec!["history.url".to_string()]);
    let mut level = old.clone();
    level.log.level = super::LogLevel::Debug;
    assert!(refused_keys(&old, &level).is_empty());
    }

  /// SPEC §12, §14: `core_db.max_connections` and `history.max_connections`
  /// default to the engine pool (8 sqlite, 32 mysql) when 0 or unset, and a
  /// reload that changes either is refused.
  #[test]
  fn config_max_connections_defaults_and_reload_refused()
    {
    let config = Config::default();
    assert_eq!(config.core_db.max_connections, 0, "unset means the engine default");
    assert_eq!(config.history.max_connections, 0, "unset means the engine default");
    assert_eq!(ovms_store::pool_max(config.core_db.max_connections, ovms_store::Engine::Sqlite), 8);
    assert_eq!(ovms_store::pool_max(config.history.max_connections, ovms_store::Engine::Mysql), 32);
    // A set value is used as it is, for either engine.
    assert_eq!(ovms_store::pool_max(3, ovms_store::Engine::Sqlite), 3);
    assert_eq!(ovms_store::pool_max(3, ovms_store::Engine::Mysql), 3);
    let mut core = config.clone();
    core.core_db.max_connections = 3;
    assert_eq!(refused_keys(&config, &core), vec!["core_db.max_connections".to_string()]);
    let mut history = config.clone();
    history.history.max_connections = 3;
    assert_eq!(refused_keys(&config, &history), vec!["history.max_connections".to_string()]);
    }

  /// SPEC §7.5, §12, decision D25 (stage 8 x5): the per-vehicle share of the
  /// H write queue is read once at startup; a reload that changes it is
  /// refused, like the queue size and the byte budget beside it.
  #[test]
  fn queue_share_reload_change_refused()
    {
    let config = Config::default();
    assert_eq!(config.history.queue_records_per_vehicle, 256, "the SPEC default");
    let parsed = Config::parse_with("[history]\nqueue_records_per_vehicle = 128\n", false).unwrap();
    assert_eq!(parsed.history.queue_records_per_vehicle, 128);
    let reloaded = Config::parse_with("[history]\nqueue_records_per_vehicle = 64\n", false).unwrap();
    assert_eq!(refused_keys(&parsed, &reloaded), vec!["history.queue_records_per_vehicle".to_string()]);
    // An unchanged key is not refused.
    let same = Config::parse_with("[history]\nqueue_records_per_vehicle = 128\n", false).unwrap();
    assert!(refused_keys(&parsed, &same).is_empty(), "{:?}", refused_keys(&parsed, &same));
    }

  #[test]
  fn cors_star_and_bad_public_url_are_refused()
    {
    let mut config = Config::default();
    config.http.cors_origins = vec!["*".to_string()];
    let err = config.validate().expect_err("star");
    assert!(err.contains("cookies"), "{err}");
    config.http.cors_origins.clear();
    config.http.public_url = "not a url".to_string();
    let err = config.validate().expect_err("url");
    assert!(err.contains("public_url"), "{err}");
    config.http.public_url = "https://ovms.example".to_string();
    assert!(config.validate().is_ok());
    }

/// SPEC §32 M11: `mcp.command_wait_seconds` is valid from 0 to 30; any
/// other value refuses the config the way every other range refusal does.
#[test]
fn mcp_command_wait_seconds_range_is_refused()
  {
  let mut config = Config::default();
  config.mcp.command_wait_seconds = 0;
  assert!(config.validate().is_ok());
  config.mcp.command_wait_seconds = 30;
  assert!(config.validate().is_ok());
  config.mcp.command_wait_seconds = 31;
  let err = config.validate().expect_err("31");
  assert!(err.contains("mcp.command_wait_seconds"), "{err}");
  config.mcp.command_wait_seconds = 5;
  assert!(config.validate().is_ok());
  }

/// SPEC §33.9: `appdata_bytes` is 1 to 1,000,000 — the 1 MiB WebSocket
/// message cap, and the bound on what an unauthenticated `PUT` can make the
/// server buffer — and `appdata_keys` is at least 1. The load refuses
/// anything else; there is no silent clamp.
#[test]
fn appdata_limits_are_checked_at_config_load()
  {
  let mut config = Config::default();
  assert!(config.validate().is_ok(), "the defaults are in range");
  config.limits.appdata_bytes = 0;
  let err = config.validate().expect_err("0");
  assert!(err.contains("limits.appdata_bytes"), "{err}");
  config.limits.appdata_bytes = 1_000_001;
  let err = config.validate().expect_err("1000001");
  assert!(err.contains("limits.appdata_bytes"), "{err}");
  config.limits.appdata_bytes = 1_000_000;
  assert!(config.validate().is_ok(), "1,000,000 is the top of the range");
  config.limits.appdata_keys = 0;
  let err = config.validate().expect_err("keys 0");
  assert!(err.contains("limits.appdata_keys"), "{err}");
  config.limits.appdata_keys = 1;
  assert!(config.validate().is_ok(), "1 key is the floor");
  }

/// SPEC §33.13: when both ages are set, `push_remove_days` must be
/// greater than `push_reminder_days` — otherwise the reminder could name
/// a removal date its own gap has already passed. Refused at load and at
/// reload; the zeros are always fine.
#[test]
fn push_remove_days_must_exceed_reminder_days()
  {
  let mut config = Config::default();
  assert!(config.validate().is_ok(), "the defaults are in range");
  assert_eq!((config.limits.push_reminder_days, config.limits.push_remove_days), (90, 100));
  config.limits.push_remove_days = 90;
  let err = config.validate().expect_err("equal ages");
  assert!(err.contains("limits.push_remove_days"), "{err}");
  config.limits.push_remove_days = 89;
  let err = config.validate().expect_err("below the reminder");
  assert!(err.contains("limits.push_remove_days"), "{err}");
  config.limits.push_remove_days = 91;
  assert!(config.validate().is_ok(), "one day of gap is enough");
  config.limits.push_remove_days = 36_501;
  assert!(config.validate().is_err(), "over the maximum");
  config.limits.push_remove_days = 36_500;
  assert!(config.validate().is_ok(), "the maximum");
  // A zero never takes part in the check.
  config.limits.push_remove_days = 0;
  assert!(config.validate().is_ok(), "0 = never remove");
  config.limits.push_reminder_days = 0;
  config.limits.push_remove_days = 90;
  assert!(config.validate().is_ok(), "0 = no reminder");
  config.limits.push_reminder_days = 90;
  config.limits.push_remove_days = 90;
  let err = config.validate().expect_err("equal again");
  assert!(err.contains("limits.push_remove_days"), "{err}");
  config.limits.push_reminder_days = 0;
  config.limits.push_remove_days = 0;
  assert!(config.validate().is_ok(), "both off");
  }

  #[test]
  fn env_overrides_single_level_keys_only()
    {
    let _guard = super::ENV_LOCK.lock().unwrap();
    let saved: Vec<_> = std::env::vars().filter(|(key, _)| key.starts_with("OVMS_")).collect();
    for (key, _) in &saved
      {
      unsafe
        {
        std::env::remove_var(key);
        }
      }
    unsafe
      {
      std::env::set_var("OVMS_HTTP__PUBLIC_URL", "https://example.test");
      std::env::set_var("OVMS_LIMITS__MP_CONNECTIONS", "7");
      std::env::set_var("OVMS_LOG__VEHICLE__DEMO__LEVEL", "debug");
      std::env::set_var("OVMS_LIMITS__EXEMPT_CIDRS", "[\"10.0.0.0/8\"]");
      }
    let config = Config::parse_with("", true).unwrap();
    assert_eq!(config.http.public_url, "https://example.test");
    assert_eq!(config.limits.mp_connections, 7);
    assert!(config.log.vehicle.is_empty());
    assert!(config.limits.exempt_cidrs.is_empty());
    unsafe
      {
      std::env::remove_var("OVMS_HTTP__PUBLIC_URL");
      std::env::remove_var("OVMS_LIMITS__MP_CONNECTIONS");
      std::env::remove_var("OVMS_LOG__VEHICLE__DEMO__LEVEL");
      std::env::remove_var("OVMS_LIMITS__EXEMPT_CIDRS");
      }
    for (key, value) in saved
      {
      unsafe
        {
        std::env::set_var(key, value);
        }
      }
    }

  #[test]
  fn toml_error_is_one_line()
    {
    let err = Config::parse_with("this is not toml [[[", false).unwrap_err();
    assert!(!err.contains('\n'), "{err}");
    assert!(err.contains("line 1, column 6"), "{err}");
    assert!(err.contains("key with no value"), "{err}");
    }

  #[cfg(unix)]
  #[test]
  fn secret_perms_warn_or_fail()
    {
    let dir = std::env::temp_dir().join(format!("ovms-secret-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("ovms.key");
    let chain = dir.join("ovms-chain.crt");
    std::fs::write(&key, "secret").unwrap();
    std::fs::write(&chain, "certificate").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&chain, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut config = Config::default();
    config.v2.tls_listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.tls_listen.clear();
    config.tls.key_file = key.display().to_string();
    config.tls.chain_file = chain.display().to_string();
    config.server.strict_secret_perms = false;
    let warnings = config.check_secrets().unwrap();
    assert!(warnings.iter().any(|line| line.contains("ovms.key")), "{warnings:?}");
    assert!(warnings.iter().all(|line| !line.contains("ovms-chain.crt")), "{warnings:?}");
    config.server.strict_secret_perms = true;
    assert!(config.check_secrets().is_err());
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    config.check_secrets().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    }

  #[test]
  fn mock_endpoint_override_warns_and_rejects_plain_http_off_loopback()
    {
    let config = Config::default();
    assert!(config.validate().is_ok(), "the defaults name no override");
    assert!(super::mock_endpoint_warnings(&config).is_empty());
    let mut loopback = config.clone();
    loopback.push_remote.expo_endpoint = "http://127.0.0.1:9/push".to_string();
    assert!(loopback.validate().is_ok(), "loopback http stays allowed for the mocks");
    let warnings = super::mock_endpoint_warnings(&loopback);
    assert_eq!(warnings.len(), 1, "one WARN names the override: {warnings:?}");
    assert!(warnings[0].contains("push_remote.expo_endpoint"), "{warnings:?}");
    assert!(warnings[0].contains("http://127.0.0.1"), "{warnings:?}");
    assert!(!warnings[0].contains("/push"), "the WARN names scheme and host only: {warnings:?}");
    let mut remote = config.clone();
    remote.push_apns.endpoint = "http://collector.example/push".to_string();
    let err = remote.validate().expect_err("plain http off loopback");
    assert!(err.contains("push_apns.endpoint"), "{err}");
    assert!(err.contains("https"), "{err}");
    remote.push_apns.endpoint = "https://collector.example/push".to_string();
    assert!(remote.validate().is_ok(), "https to any host is allowed");
    let mut hidden = config.clone();
    hidden.push_fcm.endpoint = "http://user:pass@evil.example/push".to_string();
    let err = hidden.validate().expect_err("userinfo must not hide the host");
    assert!(err.contains("push_fcm.endpoint"), "{err}");
    assert!(err.contains("https"), "{err}");
    hidden.push_fcm.endpoint = "https://evil.example/push".to_string();
    hidden.push_fcm.token_uri = "http://localhost:9@evil.example/token".to_string();
    let err = hidden.validate().expect_err("a colon in the userinfo must not hide the host");
    assert!(err.contains("push_fcm.token_uri"), "{err}");
    let warnings = super::mock_endpoint_warnings(&hidden);
    assert!(warnings.iter().all(|line| !line.contains("pass@") && !line.contains(":pass")), "the WARN carries no credentials: {warnings:?}");
    assert!(warnings.iter().any(|line| line.contains("http://evil.example")), "{warnings:?}");
    }

  /// SEC0-11: a tile URL that is not a host-source turns the map off: the
  /// loader clears the URL, flags it, and the server logs one WARN through
  /// `unsafe_value_warnings` at startup and on reload. A good URL and an
  /// empty one are untouched.
  #[test]
  fn map_tile_rule_turns_the_map_off_for_a_non_host_source()
    {
    let mut config = Config::default();
    assert_eq!(config.http.map_tile_url, "https://tile.openstreetmap.org/{z}/{x}/{y}.png");
    config.apply_csp_url_rules();
    assert!(!config.http.map_tile_refused);
    assert_eq!(config.http.map_tile_url, "https://tile.openstreetmap.org/{z}/{x}/{y}.png");
    assert!(config.unsafe_value_warnings().iter().all(|line| !line.contains("map_tile_url")));
    // The injection attempt from the review: cleared, flagged, one WARN.
    config.http.map_tile_url = "https://a.example;script-src *".to_string();
    config.apply_csp_url_rules();
    assert!(config.http.map_tile_refused);
    assert!(config.http.map_tile_url.is_empty(), "the map is off: api.get answers map null");
    let warnings = config.unsafe_value_warnings();
    assert_eq!(warnings.iter().filter(|line| line.contains("map_tile_url")).count(), 1, "{warnings:?}");
    assert!(warnings.iter().any(|line| line.contains("the location map is off")), "{warnings:?}");
    // An empty URL is the map off by config, not a refusal.
    let mut config = Config::default();
    config.http.map_tile_url.clear();
    config.apply_csp_url_rules();
    assert!(!config.http.map_tile_refused);
    }

  /// SPEC §33.14: the catalogue URL follows the rule of the tile URL.
  #[test]
  fn catalogue_rule_turns_the_pictures_off_for_a_non_host_source()
    {
    let mut config = Config::default();
    config.apply_csp_url_rules();
    assert_eq!(config.http.catalogue_url, "https://catalogue.openvehicles.com/catalogue.json");
    assert!(config.unsafe_value_warnings().iter().all(|line| !line.contains("catalogue_url")));
    config.http.catalogue_url = "https://a.example;script-src *".to_string();
    config.apply_csp_url_rules();
    assert!(config.http.catalogue_url.is_empty());
    assert_eq!(config.unsafe_value_warnings().iter().filter(|line| line.contains("catalogue_url")).count(), 1);
    config.http.catalogue_url.clear();
    config.apply_csp_url_rules();
    assert!(!config.http.catalogue_refused);
    }

  /// SPEC §12, §26.1: a `[forum]` section in a build without the forum
  /// feature is accepted, kept, and ignored with exactly one startup WARN,
  /// component `config`. With the feature built there is no WARN.
  #[tokio::test]
  async fn config_forum_section_without_feature_warns_once()
    {
    let warning = "[forum] is ignored: this build has no forum feature";
    let value: toml::Value = toml::from_str("[forum]\n").unwrap();
    let warnings = super::feature_section_warnings(&value);
    #[cfg(not(feature = "forum"))]
      {
      assert_eq!(warnings, vec![warning.to_string()], "{warnings:?}");
      }
    #[cfg(feature = "forum")]
      {
      assert!(warnings.is_empty(), "{warnings:?}");
      }
    // The parse logs the WARN through the log pipeline, exactly once, and
    // the section keeps its place in every build.
    let lines = captured(|| Config::parse_with("[forum]\n", false).unwrap()).await;
    #[cfg(not(feature = "forum"))]
      {
      assert_eq!(count_lines(&lines, warning), 1, "exactly one WARN: {lines:?}");
      }
    #[cfg(feature = "forum")]
      {
      assert_eq!(count_lines(&lines, warning), 0, "no WARN with the feature built: {lines:?}");
      }
    let config = Config::parse_with("[forum]\n", false).unwrap();
    assert_eq!(config.forum, super::Forum::default());
    // The normal path first: a file without the section logs none.
    let lines = captured(|| Config::parse_with("[server]\ndata_dir = \"d\"\n", false).unwrap()).await;
    assert_eq!(count_lines(&lines, "is ignored: this build has no"), 0, "{lines:?}");
    }

  /// SPEC §12, §26.1: the same rule for a `[support]` section in a build
  /// without the support feature.
  #[tokio::test]
  async fn config_support_section_without_feature_warns_once()
    {
    let warning = "[support] is ignored: this build has no support feature";
    let value: toml::Value = toml::from_str("[support]\n").unwrap();
    let warnings = super::feature_section_warnings(&value);
    #[cfg(not(feature = "support"))]
      {
      assert_eq!(warnings, vec![warning.to_string()], "{warnings:?}");
      }
    #[cfg(feature = "support")]
      {
      assert!(warnings.is_empty(), "{warnings:?}");
      }
    let lines = captured(|| Config::parse_with("[support]\n", false).unwrap()).await;
    #[cfg(not(feature = "support"))]
      {
      assert_eq!(count_lines(&lines, warning), 1, "exactly one WARN: {lines:?}");
      }
    #[cfg(feature = "support")]
      {
      assert_eq!(count_lines(&lines, warning), 0, "no WARN with the feature built: {lines:?}");
      }
    let config = Config::parse_with("[support]\n", false).unwrap();
    assert_eq!(config.support, super::Support::default());
    }

  /// SPEC §12, §15: `http.ui_path` is parsed and validated; it starts and
  /// ends with `/`.
  #[test]
  fn config_ui_path_must_start_and_end_with_slash()
    {
    assert_eq!(Config::default().http.ui_path, "/");
    for good in ["/", "/app/"]
      {
      let mut config = Config::default();
      config.http.ui_path = good.to_string();
      assert!(config.validate().is_ok(), "{good}");
      }
    for bad in ["app", "/app", "app/", "", "//", "//app/"]
      {
      let mut config = Config::default();
      config.http.ui_path = bad.to_string();
      let err = config.validate().expect_err(bad);
      assert!(err.contains("ui_path"), "{err}");
      }
    let err = Config::parse_with("[http]\nui_path = \"app\"\n", false).unwrap_err();
    assert!(err.contains("ui_path"), "{err}");
    }

  /// Review L10: a leading `//` is a scheme-relative URL, not a path. The
  /// UI must not be served from one.
  #[test]
  fn config_ui_path_rejects_double_slash()
    {
    for bad in ["//", "//app/", "///"]
      {
      let mut config = Config::default();
      config.http.ui_path = bad.to_string();
      let err = config.validate().expect_err(bad);
      assert!(err.contains("ui_path"), "{bad}: {err}");
      }
    let err = Config::parse_with("[http]\nui_path = \"//app/\"\n", false).unwrap_err();
    assert!(err.contains("ui_path"), "{err}");
    // A single leading slash is the path root and stays valid.
    let mut config = Config::default();
    config.http.ui_path = "/app/".to_string();
    assert!(config.validate().is_ok());
    }

  /// SPEC §9.1, §12: `auth.captcha` is `altcha` (default) or `off`; any
  /// other value refuses the config.
  #[test]
  fn config_captcha_values()
    {
    assert_eq!(Config::default().auth.captcha, super::Captcha::Altcha);
    let config = Config::parse_with("[auth]\ncaptcha = \"off\"\n", false).unwrap();
    assert_eq!(config.auth.captcha, super::Captcha::Off);
    let config = Config::parse_with("[auth]\ncaptcha = \"altcha\"\n", false).unwrap();
    assert_eq!(config.auth.captcha, super::Captcha::Altcha);
    // An absent captcha leaves the default and the other keys in place.
    let config = Config::parse_with("", false).unwrap();
    assert_eq!(config.auth.captcha, super::Captcha::Altcha);
    let err = Config::parse_with("[auth]\ncaptcha = \"recaptcha\"\n", false).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("captcha"), "{err}");
    }

  /// SPEC §12, §33.3: an `app_redirects` entry needs a scheme with a
  /// period, or `https`. The default custom scheme is accepted; `myapp`
  /// and `http` are refused.
  #[test]
  fn app_redirect_config_needs_a_period_or_https()
    {
    let config = Config::default();
    assert_eq!(config.auth.app_redirects, vec!["com.openvehicles.ovmsx:/sign-in".to_string()]);
    assert_eq!(config.auth.app_code_seconds, 60);
    assert!(config.validate().is_ok());
    let parsed = Config::parse_with("[auth]\napp_redirects = [\"com.openvehicles.ovmsx:/sign-in\"]\n", false).unwrap();
    assert_eq!(parsed.auth.app_redirects, vec!["com.openvehicles.ovmsx:/sign-in".to_string()], "the default custom scheme is accepted");
    let https = Config::parse_with("[auth]\napp_redirects = [\"https://app.example/cb\"]\n", false).unwrap();
    assert_eq!(https.auth.app_redirects, vec!["https://app.example/cb".to_string()], "an https address is accepted");
    let dotted = Config::parse_with("[auth]\napp_redirects = [\"com.example.app:/cb\"]\n", false).unwrap();
    assert_eq!(dotted.auth.app_redirects, vec!["com.example.app:/cb".to_string()], "a scheme with a period is accepted");
    let bare = Config::parse_with("[auth]\napp_redirects = [\"myapp:/cb\"]\n", false).unwrap_err();
    assert!(bare.contains("app_redirects"), "{bare}");
    let http = Config::parse_with("[auth]\napp_redirects = [\"http://app.example/cb\"]\n", false).unwrap_err();
    assert!(http.contains("app_redirects"), "{http}");
    let empty = Config::parse_with("[auth]\napp_redirects = []\n", false).unwrap();
    assert!(empty.auth.app_redirects.is_empty(), "an empty list turns the feature off");
    }

  /// SPEC §12, §33.3: `app_code_seconds` must be 10 to 600; outside the
  /// range the config is refused, at start-up and on a reload.
  #[test]
  fn app_code_seconds_range()
    {
    assert!(Config::parse_with("[auth]\napp_code_seconds = 10\n", false).is_ok());
    assert!(Config::parse_with("[auth]\napp_code_seconds = 600\n", false).is_ok());
    for value in [9, 601]
      {
      let err = Config::parse_with(&format!("[auth]\napp_code_seconds = {value}\n"), false).unwrap_err();
      assert!(err.contains("app_code_seconds"), "{err}");
      }
    }

  /// D29 (SPEC §26.4, §30, stage 7 round x7b): `[forum] max_nesting`,
  /// default 20, hot-reloads — a reload that changes it is not refused.
  #[test]
  fn limit_max_nesting()
    {
    let config = Config::default();
    assert_eq!(config.forum.max_nesting, 20);
    let parsed = Config::parse_with("[forum]\nmax_nesting = 5\n", false).unwrap();
    assert_eq!(parsed.forum.max_nesting, 5);
    // The cap is read on every render, so the reload applies at once.
    let reloaded = Config::parse_with("[forum]\nmax_nesting = 7\n", false).unwrap();
    assert!(refused_keys(&parsed, &reloaded).is_empty(), "{:?}", refused_keys(&parsed, &reloaded));
    }

  /// D29 (SPEC §26.4, §14, stage 7 round x7b): the preview budget, default
  /// 30 per user per minute, read at startup — a reload that changes it is
  /// refused.
  #[test]
  fn limit_previews_per_minute()
    {
    let config = Config::default();
    assert_eq!(config.limits.previews_per_minute, 30);
    let parsed = Config::parse_with("[limits]\npreviews_per_minute = 3\n", false).unwrap();
    assert_eq!(parsed.limits.previews_per_minute, 3);
    let reloaded = Config::parse_with("[limits]\npreviews_per_minute = 4\n", false).unwrap();
    assert_eq!(refused_keys(&parsed, &reloaded), vec!["limits.previews_per_minute".to_string()]);
    }

  /// D31 (SPEC §26.8, §14, stage 7 round x7b): the upload concurrency cap,
  /// default 4, read at startup — a reload that changes it is refused.
  #[test]
  fn limit_uploads_concurrent()
    {
    let config = Config::default();
    assert_eq!(config.limits.uploads_concurrent, 4);
    let parsed = Config::parse_with("[limits]\nuploads_concurrent = 2\n", false).unwrap();
    assert_eq!(parsed.limits.uploads_concurrent, 2);
    let reloaded = Config::parse_with("[limits]\nuploads_concurrent = 3\n", false).unwrap();
    assert_eq!(refused_keys(&parsed, &reloaded), vec!["limits.uploads_concurrent".to_string()]);
    }

  /// D15 (SPEC §26.12, §12, stage 7 round x5): the avatar cache bounds and
  /// the fetch concurrency are read at startup — a reload that changes one
  /// is refused; the cache minutes and the fetch timeout hot-reload.
  #[test]
  fn forum_gravatar_keys()
    {
    let config = Config::default();
    assert_eq!(config.forum.gravatar_cache_minutes, 60);
    assert_eq!(config.forum.gravatar_cache_entries, 10_000);
    assert_eq!(config.forum.gravatar_cache_bytes, 67_108_864);
    assert_eq!(config.forum.gravatar_timeout_seconds, 5);
    assert_eq!(config.forum.gravatar_fetches_concurrent, 4);
    let parsed = Config::parse_with("[forum]\ngravatar_cache_entries = 5\ngravatar_cache_bytes = 6\ngravatar_fetches_concurrent = 7\ngravatar_timeout_seconds = 8\n", false).unwrap();
    assert_eq!(parsed.forum.gravatar_cache_entries, 5);
    let reloaded = Config::parse_with("[forum]\ngravatar_cache_entries = 6\ngravatar_cache_bytes = 6\ngravatar_fetches_concurrent = 7\ngravatar_timeout_seconds = 8\n", false).unwrap();
    assert_eq!(refused_keys(&parsed, &reloaded), vec!["forum.gravatar_cache_entries".to_string()]);
    let mut bytes_changed = parsed.clone();
    bytes_changed.forum.gravatar_cache_bytes = 7;
    assert_eq!(refused_keys(&parsed, &bytes_changed), vec!["forum.gravatar_cache_bytes".to_string()]);
    let mut concurrent_changed = parsed.clone();
    concurrent_changed.forum.gravatar_fetches_concurrent = 9;
    assert_eq!(refused_keys(&parsed, &concurrent_changed), vec!["forum.gravatar_fetches_concurrent".to_string()]);
    // The cache minutes and the fetch timeout hot-reload (SPEC §12).
    let mut hot = parsed.clone();
    hot.forum.gravatar_cache_minutes = 30;
    hot.forum.gravatar_timeout_seconds = 2;
    assert!(refused_keys(&parsed, &hot).is_empty(), "{:?}", refused_keys(&parsed, &hot));
    }

  /// SPEC §33.5, §12: the two metric-name caps are read at use time, so a
  /// reload that changes either is not refused.
  #[test]
  fn list_metric_name_limits_hot_reload()
    {
    let config = Config::default();
    assert_eq!(config.limits.list_metrics_max, 16);
    assert_eq!(config.limits.metric_names_max, 64);
    let parsed = Config::parse_with("[limits]\nlist_metrics_max = 8\nmetric_names_max = 32\n", false).unwrap();
    assert_eq!(parsed.limits.list_metrics_max, 8);
    assert_eq!(parsed.limits.metric_names_max, 32);
    let mut reloaded = parsed.clone();
    reloaded.limits.list_metrics_max = 9;
    reloaded.limits.metric_names_max = 33;
    assert!(refused_keys(&parsed, &reloaded).is_empty(), "{:?}", refused_keys(&parsed, &reloaded));
    }

  /// SPEC §33.2, §12: `[push_expo] receipt_check_minutes` defaults to 15,
  /// `0` turns the check off, and a reload that changes it is not refused
  /// (the whole push settings are replaced on reload).
  #[test]
  fn push_expo_receipt_check_minutes_hot_reload()
    {
    let config = Config::default();
    assert_eq!(config.push_expo.receipt_check_minutes, 15);
    let parsed = Config::parse_with("[push_expo]\nreceipt_check_minutes = 0\n", false).unwrap();
    assert_eq!(parsed.push_expo.receipt_check_minutes, 0);
    let mut reloaded = parsed.clone();
    reloaded.push_expo.receipt_check_minutes = 30;
    assert!(refused_keys(&parsed, &reloaded).is_empty(), "{:?}", refused_keys(&parsed, &reloaded));
    }

  /// SPEC §33.6: every refused position name and pattern, a `v2.` name and
  /// an invalid name fail config load with a message that names the metric.
  /// The default list loads, which is the normal path.
  #[test]
  fn sample_metrics_refuses_location()
    {
    let parsed = Config::parse_with("[history]\nsample_metrics = [\"v.b.soc\"]\n", false).expect("a listed metric loads");
    assert_eq!(parsed.history.sample_metrics, vec!["v.b.soc".to_string()]);
    assert_eq!(Config::default().history.sample_metrics, vec!["v.b.soc".to_string(), "v.b.soh".to_string(), "v.b.range.est".to_string(), "v.b.temp".to_string(), "v.b.12v.voltage".to_string(), "v.b.12v.voltage.ref".to_string(), "v.b.12v.current".to_string(), "v.p.odometer".to_string()]);
    assert_eq!(Config::default().history.sample_minutes, 15);
    assert_eq!(Config::default().history.sample_days, 90);
    let refused = [
      "v.p.latitude",
      "v.p.longitude",
      "v.p.altitude",
      "v.p.direction",
      "v.p.location",
      "v.p.gpslock",
      "v.p.gpsmode",
      "v.p.valet.latitude",
      "v.p.valet.",
      "v2.S.1",
      "v2",
      "not a name",
      "v..soc",
      ];
    for name in refused
      {
      let text = format!("[history]\nsample_metrics = [\"{name}\"]\n");
      let err = Config::parse_with(&text, false).expect_err(name);
      assert!(err.contains(name), "{name}: {err}");
      }
    let days = Config::parse_with("[history]\nsample_days = 0\n", false).expect_err("sample_days 0");
    assert!(days.contains("sample_days"), "{days}");
    let many: Vec<String> = (0..33).map(|n| format!("v.x.n{n}")).collect();
    let list = many.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
    let over = Config::parse_with(&format!("[history]\nsample_metrics = [{list}]\n"), false).expect_err("33 names");
    assert!(over.contains("32"), "{over}");
    }

  }
