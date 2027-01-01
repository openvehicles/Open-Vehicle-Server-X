// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Rows the stores return. Passwords and TOTP secrets are ciphertext, never plaintext.

use crate::error::StoreError;

pub const HASH_LEN: usize = 32;
pub const NONCE_LEN: usize = 24;
pub const AUDIT_TEXT_CHARS: usize = 512;
/// 90 days, in milliseconds. `command_audit.created_at` older than this is swept.
pub const AUDIT_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// Round s3h / SPEC §9.1 "Email change": an account that registered while
/// verification was required, is still unverified, has an email, is not an
/// admin, and was created by self-registration (`auth.register` or an OIDC
/// first sign-in). Admin-created, demo and imported accounts survive.
pub const UNVERIFIED_ACCOUNT_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// SPEC §9.1: the registration address is kept 90 days, then the daily
/// sweeper sets it to NULL. The same span as the command-audit retention.
pub const REGISTRATION_ADDRESS_TTL_MS: i64 = AUDIT_RETENTION_MS;
pub const HISTORY_QUERY_LIMIT: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine
  {
  Sqlite,
  Mysql,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreInfo
  {
  pub engine: &'static str,
  pub version: String,
  pub database: String,
  /// Empty for SQLite. MySQL is `required` unless the URL named `ssl-mode`.
  pub ssl_mode: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlitePragmas
  {
  pub journal_mode: String,
  pub foreign_keys: bool,
  pub busy_timeout_ms: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User
  {
  pub id: i64,
  pub username: String,
  pub email: Option<String>,
  /// Round s3h / SPEC §9.1 "Email change": the address a pending change
  /// waits for, or `None`. The live `email` stays in place until this is
  /// confirmed through `auth.verifyEmail`.
  pub pending_email: Option<String>,
  pub email_verified: bool,
  /// SPEC §9.1/§9.2 (SB-6): what proves the address. True when a
  /// verification or reset mail completed, or an admin set the address.
  /// A self-registered address stays false even when `email_verified` is
  /// true under `email_verification = off`.
  pub email_proven: bool,
  pub password_hash: Option<String>,
  pub must_change_password: bool,
  pub disabled: bool,
  pub is_admin: bool,
  /// Stage 5 / SPEC §9.1 "Account flags": the forum and support powers. An
  /// admin has every one of them anyway; neither flag gives vehicle access.
  pub moderator: bool,
  pub support: bool,
  /// Review S2 / SPEC §9.1: the account was created by `auth.register` or by
  /// an OIDC first sign-in. Admin-created, bootstrap, demo and imported
  /// accounts stay false, and the 7-day purge never touches them.
  pub self_registered: bool,
  /// SPEC §9.1: the source address at registration, after trusted-proxy
  /// processing. `None` for an account that was not self-registered, and
  /// `None` again 90 days after `created_at`, when the daily sweeper clears
  /// it. No API operation returns it.
  pub registration_address: Option<String>,
  pub created_at: i64,
  pub updated_at: i64,
  pub last_login_at: Option<i64>,
  /// SPEC §9.2 (D16): the session floor, UTC ms. An access token whose `iat`
  /// is before it is refused. A password change sets it to now; 0 means none.
  /// Persisted, so a restart keeps the revocation.
  pub session_floor: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser
  {
  pub username: String,
  pub email: Option<String>,
  pub email_verified: bool,
  pub password_hash: Option<String>,
  pub must_change_password: bool,
  pub disabled: bool,
  pub is_admin: bool,
  /// Review S2 / SPEC §9.1: set only by `auth.register` and an OIDC first
  /// sign-in. Every other creator leaves it false, so a construction that
  /// does not name the field stays out of the purge.
  pub self_registered: bool,
  /// SPEC §9.1: the source address of a self-registration, after
  /// trusted-proxy processing. Every other creator leaves it `None`.
  pub registration_address: Option<String>,
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserUpdate
  {
  pub email: Option<String>,
  pub email_verified: bool,
  /// SPEC §9.1/§9.2 (SB-6): what to store as the proof of the address.
  /// `None` leaves the stored proof unchanged; `Some(true)` marks it proven
  /// (an admin set it or verified it), `Some(false)` unproves a
  /// self-claimed address.
  pub email_proven: Option<bool>,
  pub password_hash: Option<String>,
  pub must_change_password: bool,
  pub disabled: bool,
  pub is_admin: bool,
  pub updated_at: i64,
  pub last_login_at: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedUser
  {
  pub username: String,
  pub vehicles: Vec<String>,
  /// The sha256 of every file whose last attachment or upload row went with
  /// the account (SPEC §9.1, §26.8). The caller deletes the files from disk
  /// after the transaction commits; a missing file is not an error.
  pub files: Vec<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vehicle
  {
  pub id: i64,
  pub vehicle_id: String,
  pub owner_id: i64,
  pub name: Option<String>,
  pub password_nonce: Vec<u8>,
  pub password_ciphertext: Vec<u8>,
  pub is_public: bool,
  pub disabled: bool,
  pub created_at: i64,
  pub updated_at: i64,
  /// SPEC §9.1: the module's SIM number, free text of digits, spaces and
  /// `+ - ( )`, at most 32 characters. Empty means none.
  pub phone: String,
  /// SPEC §7.6: the paranoid token (`v_ptoken` in Perl, `ApiV2.pm:1004`).
  pub ptoken: String,
  /// SPEC §7.6: the time of the latest record (UTC ms), the source of the
  /// MP `T` record. `None` until a record arrives.
  pub last_update: Option<i64>,
  /// SPEC §25 decision 19 (G2): when the last module session ended (UTC ms).
  /// `None` while connected and for a vehicle that never connected. Kept
  /// with the persisted vehicle state, so it survives a restart.
  pub disconnected_at: Option<i64>,
  /// SPEC §33.14: how the owner wants the vehicle drawn.
  pub appearance: Appearance,
  }

/// SPEC §33.14: the owner's choices for the picture of a vehicle. The ids
/// belong to the public catalogue; the server checks only their form, so a
/// new car in the catalogue needs no server update. `None` is not chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Appearance
  {
  pub model: Option<String>,
  pub paint: Option<String>,
  pub wheels: Option<String>,
  }

impl Appearance
  {
  /// The member that breaks its rule, if any.
  pub fn invalid(&self) -> Option<&'static str>
    {
    let bad = |value: &Option<String>, rule: fn(&str) -> bool| value.as_deref().is_some_and(|text| !rule(text));
    if bad(&self.model, catalogue_id_ok)
      {
      return Some("model");
      }
    if bad(&self.paint, paint_ok)
      {
      return Some("paint");
      }
    bad(&self.wheels, catalogue_id_ok).then_some("wheels")
    }
  }

/// SPEC §33.14: an id of the catalogue, `^[a-z0-9][a-z0-9-]{0,63}$`.
fn catalogue_id_ok(value: &str) -> bool
  {
  value.len() <= 64 && !value.starts_with('-') && !value.is_empty() && value.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
  }

/// SPEC §33.14: a paint, `^#[0-9a-f]{6}$`.
fn paint_ok(value: &str) -> bool
  {
  value.len() == 7 && value.starts_with('#') && value.bytes().skip(1).all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVehicle
  {
  pub vehicle_id: String,
  pub owner_id: i64,
  pub name: Option<String>,
  pub password_nonce: Vec<u8>,
  pub password_ciphertext: Vec<u8>,
  pub is_public: bool,
  pub disabled: bool,
  pub created_at: i64,
  pub phone: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VehicleUpdate
  {
  pub owner_id: i64,
  pub name: Option<String>,
  pub password_nonce: Vec<u8>,
  pub password_ciphertext: Vec<u8>,
  pub is_public: bool,
  pub disabled: bool,
  pub updated_at: i64,
  pub phone: String,
  pub appearance: Appearance,
  }

/// One record of the persisted vehicle state (SPEC §7.6): what the writer
/// task upserts into `vehicle_records`. The text is what an app would
/// receive at login, rendered from the store in the module's units; a
/// paranoid record is the opaque payload as the module sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVehicleRecord
  {
  pub code: char,
  pub msg: String,
  /// UTC ms: the time the record was received (the newest `updated` among
  /// the record's metrics for a plain record, the arrival for a paranoid one).
  pub msg_time: i64,
  pub paranoid: bool,
  /// The paranoid token of the record. Empty for a plain record.
  pub ptoken: String,
  }

/// SPEC §7.6, decision E10: one vehicle's flush payload for the batched
/// persist write [`CoreStore::save_vehicles_records`] — the same state
/// `save_vehicle_records` writes for one vehicle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VehicleFlush
  {
  pub vehicle_id: String,
  pub records: Vec<NewVehicleRecord>,
  pub last_update: Option<i64>,
  pub ptoken: String,
  pub disconnected_at: Option<i64>,
  }

/// One loaded `vehicle_records` row, joined with its vehicle (SPEC §7.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VehicleRecordRow
  {
  /// The display vehicle id of the owning `vehicles` row.
  pub vehicle_id: String,
  /// The lowercased key of the owning `vehicles` row (the registry key).
  pub vehicle_key: String,
  pub code: char,
  pub msg: String,
  pub msg_time: i64,
  pub paranoid: bool,
  /// The token this record was encrypted with; the vehicle's current token
  /// decides whether it is valid.
  pub ptoken: String,
  /// The vehicle's current paranoid token.
  pub vehicle_ptoken: String,
  /// The vehicle's persisted latest-record time.
  pub vehicle_last_update: Option<i64>,
  /// The vehicle's persisted end of the last module session (SPEC §7.6,
  /// decision 19). The loader takes the later of this and
  /// `vehicle_last_update`, since a crash may have lost the newer end.
  pub vehicle_disconnected_at: Option<i64>,
  }

/// SPEC §9.1: the phone rule. Free text of digits, spaces and `+ - ( )`,
/// at most 32 characters; empty means none.
pub fn phone_ok(value: &str) -> bool
  {
  value.chars().count() <= 32 && value.chars().all(|ch| matches!(ch, '0'..='9' | ' ' | '+' | '-' | '(' | ')'))
  }

/// SPEC §9.1 (reversed 2026-12-17, gaps G-USERNAME, G-NAME, G10): a username
/// is valid exactly when Drupal 7 accepts it, `user_validate_name` in core
/// `modules/user/user.module`; the Perl server took its names from Drupal
/// (`AuthDrupal.pm:61-90`, `DbGetOwner` by name). 1 to 60 characters
/// (Drupal's `USERNAME_MAX_LENGTH`); ASCII letters, digits, space and
/// `@ + _ . ' -`; any other ASCII character refused; non-ASCII allowed
/// except the ranges the Drupal check refuses; no control character; no
/// space at the start or the end, and no two spaces in a row.
///
/// Stage 5 SEC0-1 narrows that rule: the names `+`, `.` and `..` are
/// refused even though Drupal accepts them. A username that is exactly `+`
/// is an MQTT wildcard at the user level of every topic, and `.` / `..` are
/// path segments a browser or proxy normalises away, so the account could
/// never be addressed. A name that merely contains `+` (`x+y`) stays valid;
/// the MQTT boundary writes it `%2B`.
pub fn username_ok(value: &str) -> bool
  {
  let chars = value.chars().count();
  (1..=60).contains(&chars)
    && !matches!(value, "+" | "." | "..")
    && !value.starts_with(' ')
    && !value.ends_with(' ')
    && !value.contains("  ")
    && value.chars().all(username_char_ok)
  }

/// One character of the section 9.1 username rule: the ASCII set Drupal
/// accepts, or a non-ASCII character outside the ranges Drupal refuses.
fn username_char_ok(ch: char) -> bool
  {
  match ch
    {
    'a'..='z' | 'A'..='Z' | '0'..='9' | ' ' | '@' | '+' | '_' | '.' | '\'' | '-' => true,
    // Every other ASCII character, control characters included, Drupal refuses.
    ch if (ch as u32) < 0x80 => false,
    // The non-ASCII ranges the Drupal check refuses.
    '\u{0080}'..='\u{00A0}'
    | '\u{00AD}'
    | '\u{2000}'..='\u{200F}'
    | '\u{2028}'..='\u{202F}'
    | '\u{205F}'..='\u{206F}'
    | '\u{FEFF}'
    | '\u{FF01}'..='\u{FF60}'
    | '\u{FFF9}'..='\u{FFFD}' => false,
    _ => true,
    }
  }

/// SPEC §9.1 (reversed 2026-12-17, gap G10): Perl and its Drupal form
/// accepted any text of 1 to 32 characters for a vehicle id
/// (`openvehicles.module:111-117`, `ovms_cars.vehicleid varchar(32)`); what
/// could work on every wire fixes the rule: no whitespace (the MP first line
/// is split on spaces, `ApiV2.pm:293`), no `,` (the keyed `p` registration,
/// `g` lines and `MP-S 1` lists are comma or space separated), none of `/`,
/// `+`, `#` (an MQTT topic level), no control character, and not the single
/// character `*` (it selects the first vehicle on `MP-A 1`).
///
/// Stage 5 SEC0-1 also refuses the ids `.` and `..`: they are path segments
/// a browser or proxy normalises away, so the vehicle could never be
/// addressed through the REST path.
pub fn vehicle_id_ok(value: &str) -> bool
  {
  let chars = value.chars().count();
  (1..=32).contains(&chars)
    && !matches!(value, "*" | "." | "..")
    && value.chars().all(|ch| !ch.is_whitespace() && !ch.is_control() && !matches!(ch, ',' | '/' | '+' | '#'))
  }

/// SPEC §33.9: a key of the app settings store matches
/// `^[a-z0-9][a-z0-9._-]{0,63}$`. The rule lives with the row validation
/// in the store, which both crates share, like the username rule.
pub fn appdata_key_ok(value: &str) -> bool
  {
  let bytes = value.as_bytes();
  (1..=64).contains(&bytes.len())
    && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
    && bytes[1..].iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-'))
  }

/// One stored app settings document (SPEC §33.9). `data` is the JSON
/// value as compact text; `version` is 1 on creation and grows by 1 at
/// each write; `updated_at` is the time of the last write, in UTC
/// milliseconds like the other tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppData
  {
  pub key: String,
  pub version: i64,
  pub data: String,
  pub updated_at: i64,
  }

/// The write of one app settings document (SPEC §33.9). `replaced_version`
/// is the version the caller replaces: 0 creates the document, and any
/// other value must equal the stored one. `max_bytes` and `max_keys` are
/// `[limits] appdata_bytes` and `[limits] appdata_keys`, at least 1, read
/// live by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAppData
  {
  pub user_id: i64,
  pub key: String,
  pub replaced_version: i64,
  pub data: String,
  pub now: i64,
  pub max_bytes: i64,
  pub max_keys: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session
  {
  pub id: i64,
  pub user_id: i64,
  pub created_at: i64,
  pub expires_at: i64,
  pub last_used_at: i64,
  /// Unix SECONDS of the last interactive credential check (SPEC §9.2).
  /// `None` is a session from before the feature; it counts as too old.
  pub auth_time: Option<i64>,
  /// The client address after trusted proxies, cut at 256 octets (SPEC §14).
  pub client_address: String,
  /// The `User-Agent` header, cut at 256 octets (SPEC §14).
  pub user_agent: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession
  {
  pub user_id: i64,
  pub token_hash: Vec<u8>,
  pub created_at: i64,
  pub expires_at: i64,
  /// Unix SECONDS of this sign-in (SPEC §9.2). `None` keeps the row too old.
  pub auth_time: Option<i64>,
  pub client_address: String,
  pub user_agent: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRefresh
  {
  pub user_id: i64,
  pub family_id: String,
  pub token_hash: Vec<u8>,
  pub created_at: i64,
  pub expires_at: i64,
  /// Unix SECONDS of this sign-in (SPEC §9.2). `None` keeps the family too old.
  pub auth_time: Option<i64>,
  pub client_address: String,
  pub user_agent: String,
  }

/// What one refresh-token rotation leaves behind: the user the family
/// belongs to, its id, and the family's `auth_time` and provenance, which
/// the new row copies from the row it replaces (SPEC §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotatedRefresh
  {
  pub user_id: i64,
  pub family_id: String,
  pub auth_time: Option<i64>,
  pub client_address: String,
  pub user_agent: String,
  pub last_used_at: i64,
  }

/// One row of `me.sessions.list` before the wire mapping (SPEC §9.2): a
/// cookie session or a refresh-token family (the live, unrevoked newest
/// token of the family).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSession
  {
  /// Opaque: `c_<sessions.id>` for a cookie session, `t_<family_id>` for a
  /// token family. It names the row, never the cookie value or a token hash.
  pub id: String,
  /// The key the WebSocket board closes the session's sockets by:
  /// `session:<hash hex>` for a cookie row, `family:<family id>` for a
  /// token family. Server-internal; never sent to a client.
  pub close_key: String,
  /// `true` for a refresh-token family, `false` for a cookie session.
  pub token: bool,
  /// Epoch milliseconds: the sign-in for a family is its first row.
  pub created_at: i64,
  /// Epoch milliseconds: the last request of a cookie session, the last
  /// rotation of a token family.
  pub last_used_at: i64,
  pub client_address: String,
  pub user_agent: String,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFormat
  {
  Modern,
  Legacy,
  }

impl KeyFormat
  {
  /// The stored text of the format.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Modern => "modern",
      Self::Legacy => "legacy",
      }
    }

  /// Parses the stored text; anything else is `Invalid`.
  pub(crate) fn parse(value: &str) -> Result<Self, StoreError>
    {
    match value
      {
      "modern" => Ok(Self::Modern),
      "legacy" => Ok(Self::Legacy),
      _ => Err(StoreError::Invalid(format!("api key format {value}"))),
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKey
  {
  pub id: String,
  pub user_id: i64,
  pub name: String,
  pub format: KeyFormat,
  pub permissions: Vec<String>,
  pub expires_at: Option<i64>,
  pub created_at: i64,
  pub last_used_at: Option<i64>,
  /// The v1 permit text as the caller sent it (SPEC §8.3). `None` for a modern key.
  pub legacy_permit: Option<String>,
  /// The v1 purpose text. `None` for a modern key.
  pub legacy_purpose: Option<String>,
  /// The last 4 characters of the legacy token, so the list can mask it
  /// without storing the secret (SPEC §8.3). `None` for a modern key.
  pub legacy_tail: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApiKey
  {
  pub id: String,
  pub user_id: i64,
  pub name: String,
  pub format: KeyFormat,
  pub secret_hash: Vec<u8>,
  pub permissions: Vec<String>,
  pub expires_at: Option<i64>,
  pub created_at: i64,
  pub legacy_permit: Option<String>,
  pub legacy_purpose: Option<String>,
  pub legacy_tail: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyUpdate
  {
  pub name: String,
  pub permissions: Vec<String>,
  pub expires_at: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRegistration
  {
  pub id: i64,
  pub user_id: i64,
  pub vehicle_id: String,
  pub app_id: String,
  pub push_type: String,
  pub key_type: String,
  pub token: String,
  pub active: bool,
  pub created_at: i64,
  pub updated_at: i64,
  /// SPEC §25 decision 19 (G4): the time of the last delivery attempt,
  /// success or failure. `None` before any attempt.
  pub last_used_at: Option<i64>,
  /// The reason class of the last failed delivery attempt, at most 200
  /// characters; `None` after a success or before any attempt.
  pub last_error: Option<String>,
  /// SPEC §25 decision 21: an email target is delivered to only once it is
  /// verified. Other channels have no confirmation, so they read `true`.
  pub verified: bool,
  /// SPEC §33.1: the refresh family of the token session that made the
  /// row. Null for MP, MQTT, mail and `import-perl`.
  pub sid: Option<String>,
  /// SPEC §33.1: the API key that made the row. Null when a session did.
  pub api_key_id: Option<String>,
  /// SPEC §33.1: comma list of `alert`, `error`, `info`. Null means all.
  pub types: Option<String>,
  /// SPEC §33.1: optional label, at most 64 characters.
  pub name: Option<String>,
  /// SPEC §33.1: `http-v2` for a row made by `vehicle.push.create` with
  /// `type: expo`, else null.
  pub via: Option<String>,
  /// SPEC §33.13: the time at which the unused-registration reminder was
  /// handed to the sender. Every upsert sets it back to null, so renewing
  /// clears the reminder.
  pub reminded_at: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPush
  {
  pub vehicle_id: String,
  pub app_id: String,
  pub push_type: String,
  pub key_type: String,
  pub token: String,
  pub at: i64,
  /// SPEC §25 decision 21: an email target added through `vehicle.push.create`
  /// starts unverified; the Perl import and the other channels start true.
  pub verified: bool,
  /// SPEC §33.1: the refresh family of the token session, or null.
  pub sid: Option<String>,
  /// SPEC §33.1: the API key that made the row, or null.
  pub api_key_id: Option<String>,
  /// SPEC §33.1: comma list of types, or null for all.
  pub types: Option<String>,
  /// SPEC §33.1: optional label, or null.
  pub name: Option<String>,
  /// SPEC §33.1: `http-v2` for an Expo HTTP registration, else null.
  /// MP `p` and MQTT with the same `app_id` write null and clear the
  /// other HTTP fields.
  pub via: Option<String>,
  }

/// The two `[limits]` ages of the unused-registration job, in days
/// (SPEC §33.13). A day is 86,400 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnusedLimits
  {
  /// `push_reminder_days`: the age at which the reminder is sent.
  /// `0` = no reminder.
  pub reminder_days: u64,
  /// `push_remove_days`: the age at which a registration may be removed.
  /// `0` = never remove. When both are set this must be greater than
  /// [`UnusedLimits::reminder_days`]; the config check refuses the rest.
  pub remove_days: u64,
  }

impl UnusedLimits
  {
  /// The gap of SPEC §33.13: `push_remove_days` minus
  /// `push_reminder_days`, in days. Only read when both are set.
  pub fn gap(&self) -> u64
    {
    self.remove_days.saturating_sub(self.reminder_days)
    }
  }

/// What the unused-registration job does with one registration
/// (SPEC §33.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusedDecision
  {
  /// The registration is left alone.
  Leave,
  /// One reminder is due: the row is active, on a configured channel,
  /// old enough, and never reminded.
  Remind,
  /// The registration is removed: old enough, on a configured channel,
  /// and reminded at least the gap ago — unless it is inactive or
  /// reminders are off, when the age alone decides.
  Remove,
  }

/// One day, in milliseconds (SPEC §33.13).
pub const DAY_MS: i64 = 86_400_000;

/// The decision for one registration (SPEC §33.13), over the row, the
/// config and the time. The store's removal `DELETE` carries the same
/// conditions in SQL; this function is the reminder's filter and the
/// readable statement of the rule.
///
/// A row that is far older than `remove_days` but was never reminded —
/// after the Perl import, or a long stop of the server — is reminded
/// first, and removed only once the reminder itself is the gap old.
pub fn unused_registration_decision(row: &PushRegistration, channel_configured: bool, limits: &UnusedLimits, now: i64) -> UnusedDecision
  {
  if !channel_configured
    {
    return UnusedDecision::Leave;
    }
  let age = now.saturating_sub(row.updated_at);
  // The removal: the age is at least `push_remove_days`, and — when
  // reminders are on — the row was reminded and the reminder is at least
  // the gap old. An inactive row has no usable token and gets no
  // reminder, so its age alone decides.
  if limits.remove_days > 0
    && age >= limits.remove_days as i64 * DAY_MS
    && (!row.active
      || limits.reminder_days == 0
      || row.reminded_at.is_some_and(|reminded| now.saturating_sub(reminded) >= limits.gap() as i64 * DAY_MS))
    {
    return UnusedDecision::Remove;
    }
  // The reminder: active, old enough, never reminded. Mail targets and
  // other channels the server has no handler for never reach this
  // function; the job reads only the four app channels.
  if limits.reminder_days > 0
    && row.active
    && row.reminded_at.is_none()
    && age >= limits.reminder_days as i64 * DAY_MS
    {
    return UnusedDecision::Remind;
    }
  UnusedDecision::Leave
  }

/// One registration the unused-registration job read (SPEC §33.13), with
/// the name of its car for the reminder text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedRegistration
  {
  pub registration: PushRegistration,
  /// The car's name, or `None` when it has none; the text then uses the
  /// vehicle id.
  pub vehicle_name: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord
  {
  pub id: i64,
  pub created_at: i64,
  pub vehicle_id: String,
  pub username: Option<String>,
  pub interface: String,
  pub text: String,
  pub code: Option<i64>,
  pub params: Option<String>,
  pub result: Option<i64>,
  pub output: Option<String>,
  /// Command UUID. `None` for rows that are not a vehicle command (password reveal).
  pub command_id: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAudit
  {
  pub created_at: i64,
  pub vehicle_id: String,
  pub username: Option<String>,
  pub interface: String,
  pub text: String,
  pub code: Option<i64>,
  pub params: Option<String>,
  pub result: Option<i64>,
  pub output: Option<String>,
  /// Command UUID. `None` for rows that are not a vehicle command.
  pub command_id: Option<String>,
  }

/// A vehicle access grant (SPEC §8.4 "Vehicle access grants"): time-limited
/// access by one user (`grantee_id`) to one vehicle (`vehicle_key`, the
/// lower-cased canonical id). `perms` is `read` or `read,command`. A grant
/// is ended by a revoke (`revoked_at`, `revoked_by`) or by expiry, where the
/// sweeper sets `revoked_at = expires_at` and leaves `revoked_by` NULL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant
  {
  /// UUID v7 text, as on the wire.
  pub id: String,
  pub vehicle_key: String,
  pub grantee_id: i64,
  /// `read` or `read,command`.
  pub perms: String,
  pub created_by: Option<i64>,
  pub created_at: i64,
  pub expires_at: i64,
  pub revoked_at: Option<i64>,
  pub revoked_by: Option<i64>,
  /// The support ticket the grant was made from, when it was. No foreign
  /// key: tickets are deleted in code.
  pub ticket_id: Option<i64>,
  /// At most 200 characters.
  pub note: Option<String>,
  }

/// One stored module summary of a vehicle (SPEC §8.6). `id` is the generated
/// row id. `source` is `mp`, `mqtt` or `upload`. `username` and `interface`
/// are kept as text and may be absent. `output` is at most 65,000 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSummary
  {
  pub id: i64,
  pub vehicle_key: String,
  pub created_at: i64,
  /// `mp`, `mqtt` or `upload`.
  pub source: String,
  /// The requester, or the uploader. `None` stores NULL.
  pub username: Option<String>,
  /// The requester's interface, for example `http-v2`, `mp` or `ticket`.
  /// `None` stores NULL.
  pub interface: Option<String>,
  /// The summary text, at most 65,000 bytes.
  pub output: String,
  }

/// A new module summary for
/// [`CoreStore::insert_summary`](crate::CoreStore::insert_summary). The
/// insert keeps the newest `keep` rows of the vehicle and deletes the
/// oldest beyond that, in the same transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewModuleSummary
  {
  pub vehicle_key: String,
  pub created_at: i64,
  /// `mp`, `mqtt` or `upload`.
  pub source: String,
  pub username: Option<String>,
  pub interface: Option<String>,
  /// At most 65,000 bytes.
  pub output: String,
  }

/// A new grant for [`CoreStore::create_grant`](crate::CoreStore::create_grant).
/// The `id` is the caller's UUID v7 text. Creating a grant revokes the
/// earlier active grant of the same vehicle and grantee in the same
/// transaction, with `revoked_by` set to this grant's creator (SPEC §8.4
/// "One per person").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGrant
  {
  pub id: String,
  pub vehicle_key: String,
  pub grantee_id: i64,
  /// `read` or `read,command`.
  pub perms: String,
  pub created_by: Option<i64>,
  pub created_at: i64,
  pub expires_at: i64,
  pub ticket_id: Option<i64>,
  /// At most 200 characters; `None` stores NULL.
  pub note: Option<String>,
  }

/// One `vehicle_access_log` row (SPEC §8.4 "Access log"). `actor_kind` is
/// `grant` or `admin`; `actor_name` is kept as text, so the row survives the
/// deletion of its actor. On insert the `id` is ignored and the generated
/// row id is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessLogRow
  {
  pub id: i64,
  pub vehicle_key: String,
  pub actor_id: Option<i64>,
  pub actor_name: String,
  pub actor_kind: String,
  pub grant_id: Option<String>,
  /// `grant.created`, `grant.revoked`, `grant.expired`, `view`, `command`
  /// or `admin`.
  pub kind: String,
  pub started_at: i64,
  pub last_at: i64,
  pub detail: String,
  pub command_id: Option<String>,
  }

/// The keyset cursor of [`CoreStore::list_access`](crate::CoreStore::list_access):
/// the `(last_at, id)` of the newest row already returned, which pages
/// newest `last_at` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessCursor
  {
  pub last_at: i64,
  pub id: i64,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailPurpose
  {
  VerifyEmail,
  PasswordReset,
  /// Round s3h / SPEC §9.1 "Email change": the confirmation link of a
  /// `me.update` email change. `auth.verifyEmail` spends it to make the
  /// parked `pending_email` the account's email.
  EmailChange,
  /// SPEC §25 decision 21: the confirmation link of an email notification
  /// target. `push.email.verify` spends it to mark the target verified.
  /// The token row's `target_id` names the registration.
  PushTarget,
  }

impl EmailPurpose
  {
  /// The stored text of the purpose.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::VerifyEmail => "verify_email",
      Self::PasswordReset => "password_reset",
      Self::EmailChange => "email_change",
      Self::PushTarget => "push_target",
      }
    }

  /// Parses the stored text; anything else is `Invalid`.
  pub(crate) fn parse(value: &str) -> Result<Self, StoreError>
    {
    match value
      {
      "verify_email" => Ok(Self::VerifyEmail),
      "password_reset" => Ok(Self::PasswordReset),
      "email_change" => Ok(Self::EmailChange),
      "push_target" => Ok(Self::PushTarget),
      _ => Err(StoreError::Invalid(format!("email token purpose {value}"))),
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailToken
  {
  pub id: i64,
  pub user_id: i64,
  pub purpose: EmailPurpose,
  pub created_at: i64,
  pub expires_at: i64,
  pub used_at: Option<i64>,
  /// SPEC §25 decision 21: the push registration a `push_target` token
  /// confirms. `None` for the other purposes.
  pub target_id: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEmailToken
  {
  pub user_id: i64,
  pub purpose: EmailPurpose,
  pub token_hash: Vec<u8>,
  pub created_at: i64,
  pub expires_at: i64,
  /// The push registration id of a `PushTarget` token; `None` otherwise.
  pub target_id: Option<i64>,
  }

/// One batched push-registration usage write (SPEC §11, decision 19): the
/// time of the last delivery attempt and the reason class of the last
/// failure (`None` after a success).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushUsage
  {
  pub id: i64,
  pub last_used_at: i64,
  pub last_error: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity
  {
  pub id: i64,
  pub user_id: i64,
  pub provider: String,
  pub subject: String,
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIdentity
  {
  pub user_id: i64,
  pub provider: String,
  pub subject: String,
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey
  {
  pub id: String,
  pub user_id: i64,
  pub name: String,
  pub credential: Vec<u8>,
  pub counter: i64,
  pub created_at: i64,
  pub last_used_at: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPasskey
  {
  pub id: String,
  pub user_id: i64,
  pub name: String,
  pub credential: Vec<u8>,
  pub counter: i64,
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totp
  {
  pub user_id: i64,
  pub secret_nonce: Vec<u8>,
  pub secret_ciphertext: Vec<u8>,
  pub enabled: bool,
  pub enabled_at: Option<i64>,
  pub last_step: Option<i64>,
  pub recovery_hashes: Vec<u8>,
  pub recovery_used: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord
  {
  pub id: i64,
  pub vehicle_id: String,
  pub record_type: String,
  pub record_number: i64,
  pub timestamp: i64,
  pub lifetime: i64,
  pub expires_at: i64,
  pub data: String,
  /// SPEC §33.7: the notification subtype. Only a `*-Log-Notification`
  /// record carries it, null when the subtype is empty or is `-`; the
  /// importer and every other record read null. Not part of the record
  /// key (§7.5).
  pub subtype: Option<String>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewHistory
  {
  pub vehicle_id: String,
  pub record_type: String,
  pub record_number: i64,
  pub timestamp: i64,
  pub lifetime: i64,
  pub expires_at: i64,
  pub data: String,
  /// SPEC §33.7: the notification subtype. Only the notification log
  /// writes it, null when the subtype is empty or is `-`; every other
  /// writer leaves it null.
  pub subtype: Option<String>,
  }

/// Round A15: one `add` to a history row, as the utilisation flush sends
/// them (SPEC §7.5): `addend` is added to the (vehicle, `record_type`,
/// `record_number`, `timestamp`) row's `data`, creating the row when it is
/// missing, as Perl's `DbSaveHistoricalNumeric` upsert does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddData
  {
  pub vehicle_id: String,
  pub record_type: String,
  pub record_number: i64,
  pub timestamp: i64,
  pub expires_at: i64,
  pub addend: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryFilter
  {
  pub vehicle_id: String,
  pub record_type: Option<String>,
  pub from: Option<i64>,
  pub to: Option<i64>,
  pub now: i64,
  pub limit: i64,
  /// Keyset `(timestamp, record_number, id)`. Rows at or before this key are skipped.
  pub after: Option<(i64, i64, i64)>,
  /// SPEC §26.14: a case-insensitive substring of `data`. The caller sends
  /// it raw; the query escapes `%` and `_`, so they match literally. Only
  /// `vehicle.notifications.list` sets it.
  pub data_contains: Option<String>,
  /// SPEC §26.14: the notification letter (`A`, `I` or `E`). A row matches
  /// when its `data` starts with `<letter>,`.
  pub data_letter: Option<char>,
  /// SPEC §7.5, §30 D2, §31 L13: the current vehicle row's `created_at`.
  /// Owner-facing reads set it, so a row written before the current vehicle
  /// row — the previous owner's history under a reused vehicle id — is not
  /// returned. `None` keeps every row, which is what an admin audit read
  /// and the import checks ask for. The import round sets `created_at`
  /// itself; this field only filters. It defaults, so a literal that does
  /// not name it asks for every row.
  pub since: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTypeSummary
  {
  pub record_type: String,
  pub count: i64,
  pub oldest: i64,
  pub newest: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SweepCounts
  {
  pub command_audit: u64,
  /// SPEC §9.1: registration addresses the sweep set to NULL, 90 days after
  /// the account was created.
  pub registration_addresses: u64,
  pub sessions: u64,
  pub refresh_tokens: u64,
  pub email_tokens: u64,
  pub api_keys: u64,
  /// Review S2 / SPEC §9.1: the accounts the sweep found due for the 7-day
  /// purge. The sweep does not delete them; the caller removes each through
  /// `Registry::delete_user`, and only while verification is required.
  pub unverified_user_ids: Vec<i64>,
  /// The username of each due account, in the same order as
  /// `unverified_user_ids`, so the caller can log what it removes.
  pub unverified_usernames: Vec<String>,
  /// Whether each due account owns a vehicle, in the same order. An account
  /// that owns one is in use and is never purged (review 4, F3).
  pub unverified_owns_vehicle: Vec<bool>,
  /// SPEC §25 decision 21: unverified email notification targets older than
  /// 7 days, deleted by this sweep.
  pub push_targets: u64,
  /// Stage 5 / SPEC §10 "Retention": `vehicle_access_log` keeps 90 days,
  /// like `command_audit`; this sweep's deletion count.
  pub access_log: u64,
  }

/// A bool as the 0/1 integer the flag columns store.
pub(crate) fn bit(value: bool) -> i64
  {
  i64::from(value)
  }

/// The stored vehicle key (SPEC §9.1): the vehicle id validated by the
/// section 9.1 rule and lower-cased. The message keeps the `must match`
/// shape the import report parses for a field name.
pub(crate) fn canonical(label: &str, value: &str) -> Result<String, StoreError>
  {
  if !vehicle_id_ok(value)
    {
    return Err(StoreError::Invalid(format!("{label} must match the vehicle id rule of section 9.1")));
    }
  Ok(value.to_ascii_lowercase())
  }

/// The stored username key (SPEC §9.1): unique without regard to case by
/// Unicode lower-casing. A name that was created is never checked again, so
/// the lookups key without validating; only `create_user` validates.
pub(crate) fn username_key(value: &str) -> String
  {
  value.to_lowercase()
  }

/// The generic bound check: 1 to `max` characters (`empty_ok` lifts the
/// lower bound), and no control character.
pub(crate) fn bounded(label: &str, value: &str, max: usize, empty_ok: bool) -> Result<(), StoreError>
  {
  let chars = value.chars().count();
  if (chars == 0 && !empty_ok) || chars > max || value.chars().any(|ch| ch.is_control())
    {
    return Err(StoreError::Invalid(format!("{label} length")));
    }
  Ok(())
  }

/// `bounded` for multi-line text (post bodies): newlines, carriage
/// returns and tabs are allowed; every other control character is refused.
pub(crate) fn bounded_text(label: &str, value: &str, max: usize, empty_ok: bool) -> Result<(), StoreError>
  {
  let chars = value.chars().count();
  if (chars == 0 && !empty_ok) || chars > max || value.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
    return Err(StoreError::Invalid(format!("{label} length")));
    }
  Ok(())
  }

// stage 7 x4b: thread title character rule (SPEC §30 F5, §31 L8).
/// A thread title holds no control character and no bidi control
/// (U+202A-202E, U+2066-2069); the line and paragraph separators U+2028 and
/// U+2029 count as controls here too (review INJ-7). A title can otherwise
/// visually spoof or reorder text in lists, page heads and mail subjects.
pub fn title_chars_ok(ch: char) -> bool
  {
  !ch.is_control()
    && !matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}')
  }

/// The full store-level title rule: the length bound of `bounded` plus the
/// character rule of [`title_chars_ok`].
pub(crate) fn thread_title_ok(title: &str) -> Result<(), StoreError>
  {
  bounded("thread title", title, 150, false)?;
  if let Some(ch) = title.chars().find(|ch| !title_chars_ok(*ch))
    {
    return Err(StoreError::Invalid(format!("thread title character U+{:04X}", ch as u32)));
    }
  Ok(())
  }

/// The 32-byte secret-hash shape check (token and key hashes).
pub(crate) fn hash_bytes(value: &[u8]) -> Result<&[u8], StoreError>
  {
  if value.len() != HASH_LEN
    {
    return Err(StoreError::Invalid("secret hash must be 32 bytes".to_string()));
    }
  Ok(value)
  }

/// The 24-byte XChaCha20 nonce shape check.
pub(crate) fn nonce_bytes(value: &[u8]) -> Result<&[u8], StoreError>
  {
  if value.len() != NONCE_LEN
    {
    return Err(StoreError::Invalid("nonce must be 24 bytes".to_string()));
    }
  Ok(value)
  }

/// Sealed material must be present: an empty ciphertext would read as
/// "no secret" and pass the sealed-rows check.
pub(crate) fn ciphertext(value: &[u8]) -> Result<&[u8], StoreError>
  {
  if value.is_empty()
    {
    return Err(StoreError::Invalid("ciphertext is empty".to_string()));
    }
  Ok(value)
  }

/// The address shape check: present, at most 254 bytes, no control
/// character. The stored address is lower-cased by the caller.
pub(crate) fn email_ok(value: &Option<String>) -> Result<(), StoreError>
  {
  if let Some(email) = value
    && (email.is_empty() || email.len() > 254 || email.chars().any(|ch| ch.is_control()))
    {
    return Err(StoreError::Invalid("email length".to_string()));
    }
  Ok(())
  }

const PERMISSIONS: &[&str] = &["admin", "command", "mqtt", "push", "read", "v2", "vehicle"];

/// Validates and stores the API-key permissions: one space-joined, sorted,
/// de-duplicated line of the known names.
pub(crate) fn encode_permissions(items: &[String]) -> Result<String, StoreError>
  {
  let mut names = Vec::new();
  for item in items
    {
    if !PERMISSIONS.contains(&item.as_str())
      {
      return Err(StoreError::Invalid(format!("permission {item}")));
      }
    names.push(item.as_str());
    }
  names.sort_unstable();
  names.dedup();
  Ok(names.join(" "))
  }

/// Splits the stored permissions line back into names.
pub(crate) fn decode_permissions(stored: &str) -> Vec<String>
  {
  if stored.is_empty()
    {
    return Vec::new();
    }
  stored.split(' ').map(str::to_string).collect()
  }

/// The filter of `users.list` (SPEC §8.4). Absent means every user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserFilter
  {
  #[default]
  All,
  Admin,
  Disabled,
  NoEmail,
  }

/// The sort of `users.list`. Ties break on the username, in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserSort
  {
  #[default]
  Username,
  Email,
  Created,
  LastLogin,
  }

/// The sort of `admin.vehicles.list`. Ties break on the vehicle id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VehicleSort
  {
  #[default]
  Id,
  Name,
  Owner,
  LastSeen,
  }

/// The status filter of `admin.vehicles.list`. Absent means every vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VehicleStatus
  {
  #[default]
  All,
  Online,
  Offline,
  Disabled,
  }

/// `asc` or `desc`. The SQL word comes from here, never from the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListOrder
  {
  #[default]
  Asc,
  Desc,
  }

impl ListOrder
  {
  pub(crate) fn sql(self) -> &'static str
    {
    match self
      {
      Self::Asc => "ASC",
      Self::Desc => "DESC",
      }
    }
  }

/// One page of `users.list`. `q` is already lower-cased. `limit` and
/// `offset` are the page; the store does not clamp them.
#[derive(Debug, Clone, Default)]
pub struct UserQuery
  {
  pub q: Option<String>,
  pub filter: UserFilter,
  pub sort: UserSort,
  pub order: ListOrder,
  pub limit: i64,
  pub offset: i64,
  }

/// The rows of one page and the number of rows that match, over all pages.
#[derive(Debug, Clone)]
pub struct UserPage
  {
  pub items: Vec<User>,
  pub total: i64,
  }

/// One page of `admin.vehicles.list`. `online` is the connection state the
/// server holds in memory: `Some` keeps those vehicle ids (`online`), and
/// `status` `Offline` drops them. `None` does not filter on connection.
#[derive(Debug, Clone, Default)]
pub struct VehicleQuery
  {
  pub q: Option<String>,
  pub owner_id: Option<i64>,
  pub status: VehicleStatus,
  pub online: Option<Vec<String>>,
  pub sort: VehicleSort,
  pub order: ListOrder,
  pub limit: i64,
  pub offset: i64,
  }

/// The rows of one page and the number of rows that match, over all pages.
#[derive(Debug, Clone)]
pub struct VehiclePage
  {
  pub items: Vec<Vehicle>,
  pub total: i64,
  }

/// The first `max` characters of a text (the hard cut the callers apply
/// before storing, e.g. display names).
pub(crate) fn limit_chars(value: &str, max: usize) -> String
  {
  value.chars().take(max).collect()
  }

/// UTC milliseconds from the system clock; the maximum `i64` if the clock
/// is before the epoch.
pub fn unix_ms() -> i64
  {
  use std::time::
    {
    SystemTime,
    UNIX_EPOCH,
    };
  i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_millis()).unwrap_or(0)).unwrap_or(i64::MAX)
  }
