// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The auth service. Writes that change users, vehicles, or revocations go through `Registry`.

use std::collections::HashMap;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::
  {
  atomic::
    {
    AtomicBool,
    AtomicU64,
    Ordering,
    },
  Arc,
  };
use arc_swap::ArcSwap;
use ovms_core::
  {
  username_ok,
  vehicle_id_ok,
  Core,
  Interface,
  Principal,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  EmailPurpose,
  EmailToken,
  KeyFormat,
  NewApiKey,
  NewEmailToken,
  NewPasskey,
  NewRefresh,
  NewSession,
  NewUser,
  Totp,
  User,
  UserUpdate,
  VehicleUpdate,
  };
use parking_lot::Mutex;
use serde_json::Value;
use webauthn_rs::prelude::
  {
  PublicKeyCredential,
  RegisterPublicKeyCredential,
  Uuid,
  Webauthn,
  };
use zeroize::
  {
  Zeroize,
  Zeroizing,
  };

use crate::cipher::
  {
  totp_aad,
  vehicle_aad,
  DataKey,
  };
use crate::device::DeviceCache;
use crate::error::AuthError;
use crate::files::
  {
  ensure_key,
  write_initial_password,
  };
use crate::jwt::
  {
  JwtKey,
  ACCESS_TTL,
  };
use crate::app_sign::
  {
  hash_bytes,
  new_app_code,
  pkce_ok,
  AppCode,
  AppCodeStore,
  AppSignIn,
  };
use crate::oidc;
use crate::password::
  {
  password_ok,
  HashLimits,
  Hasher,
  Verdict,
  };
use crate::passkey;
use crate::policy::Caller;
use crate::secret::
  {
  b64,
  ct_eq,
  random_bytes,
  random_text,
  sha256,
  Secret,
  VEHICLE_PASSWORD_LEN,
  };
use crate::session::SLIDING;
use crate::throttle::
  {
  ExpiryLru,
  LoginLimits,
  NameKind,
  Throttle,
  };
use crate::totp;
use crate::captcha::
  {
  self,
  UsedSet,
  };
use crate::stopforumspam::
  {
  self,
  StopForumSpam,
  StopForumSpamConfig,
  };

const KEY_USE_CAP: usize = 4_096;

/// One shared credential check (SPEC §9.2): the in-flight verdict, keyed by
/// (canonical user, SHA-256 of the secret).
type InFlight = Arc<tokio::sync::OnceCell<Result<Verdict, AuthError>>>;

/// A cookie session held in memory (SPEC §9.2, E1). `last_written` is when
/// `last_used_at` was last written to the store; the next request inside a
/// minute skips the write.
#[derive(Clone)]
struct CachedSession
  {
  user_id: i64,
  username: String,
  disabled: bool,
  must_change_password: bool,
  is_admin: bool,
  created_at: i64,
  expires_at: i64,
  last_used_at: i64,
  auth_time: Option<i64>,
  last_written: i64,
  }

/// A minute, in milliseconds: the longest a cached `last_used_at` may lag
/// the store (SPEC §9.2, E1).
const SESSION_TOUCH_MS: i64 = 60_000;

/// SPEC §9.1: an email verification or password reset token lasts 30 minutes.
pub const EMAIL_TOKEN_TTL_MS: i64 = 30 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct AuthLimits
  {
  pub hash: HashLimits,
  pub login: LoginLimits,
  /// SPEC §9.2 (E1): the session cap, read live so a reload applies to the
  /// next sign-in. `0` means no cap.
  pub sessions_per_user: u64,
  /// SPEC §9.2 (D17): wrong TOTP codes per account per day before the lock.
  /// `0` disables the lock.
  pub totp_failures_per_day: u64,
  /// SPEC §9.1 (D20): the cost a new challenge is issued with.
  pub captcha_cost: u64,
  /// SPEC §9.1 (D18): minutes between reset or verification mails for one
  /// identifier. `0` sends none.
  pub reset_mail_minutes: u64,
  }

/// The SPEC §30 defaults, so a limits literal that names only the pieces a
/// test or a caller tunes keeps the standard budgets for the rest.
impl Default for AuthLimits
  {
  /// See the impl block above: the SPEC §30 budgets for the unnamed fields.
  fn default() -> Self
    {
    Self
      {
      hash: HashLimits
        {
        permits: 4,
        waiters: 1024,
        wait: std::time::Duration::from_secs(5),
        },
      login: LoginLimits::default(),
      sessions_per_user: 50,
      totp_failures_per_day: 20,
      captcha_cost: 1000,
      reset_mail_minutes: 10,
      }
    }
  }

/// SPEC §9.2: the TOTP state returned by `me.totp.get`. Never carries the
/// secret.
#[derive(Debug, Clone)]
pub struct TotpStatus
  {
  pub enabled: bool,
  pub recovery_codes_remaining: u64,
  pub enabled_at: Option<i64>,
  }

/// SPEC §9.2: a pending secret from `me.totp.setup`, shown once.
pub struct TotpSetupOut
  {
  /// The base32 secret, for the authenticator app.
  pub secret: Secret,
  /// The `otpauth://totp/...` URI.
  pub otpauth_uri: String,
  }

/// SPEC §9.2: a stored passkey as `me.passkeys.*` exposes it. The public key
/// and the WebAuthn user handle never leave the server.
#[derive(Debug, Clone)]
pub struct PasskeyView
  {
  /// The passkey id: the credential id, base64url without padding.
  pub id: String,
  /// The client-supplied label.
  pub name: String,
  /// When it was registered (Unix ms).
  pub created_at: i64,
  /// The last sign-in with it (Unix ms), or `None`.
  pub last_used_at: Option<i64>,
  }

/// SPEC §9.2 (D17): one account's wrong TOTP codes for one UTC day, and the
/// one-hour lock that follows the day's budget.
struct TotpFailures
  {
  day: i64,
  count: u64,
  locked_until: Option<std::time::Instant>,
  /// Whether the owner has already been mailed for the current lock.
  mailed: bool,
  }

/// Unix seconds, taken from the store's millisecond clock.
fn unix_secs() -> u64
  {
  (unix_ms() / 1000) as u64
  }

/// The lowercase hex of a 32-byte hash, as `list_sessions_for_user` writes a
/// cookie row's id (`c_<hex>`). Anything else is not a session hash.
fn hex32(value: &str) -> Option<[u8; 32]>
  {
  let bytes = value.as_bytes();
  if bytes.len() != 64
    {
    return None;
    }
  let mut out = [0u8; 32];
  for (index, byte) in out.iter_mut().enumerate()
    {
    let high = hex_nibble(bytes[index * 2])?;
    let low = hex_nibble(bytes[index * 2 + 1])?;
    *byte = (high << 4) | low;
    }
  Some(out)
  }

/// One lowercase hex digit, or `None`.
fn hex_nibble(byte: u8) -> Option<u8>
  {
  match byte
    {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    _ => None,
    }
  }

/// SPEC §9.2 (SC-4): the data key is read when it exists; a missing key is
/// generated only for an empty store. A store that holds sealed rows —
/// vehicle passwords, TOTP secrets — refuses the start with one ERROR
/// naming the file, because a fresh key can never open those rows again.
async fn ensure_data_key(store: CoreStore, path: &Path) -> Result<[u8; 32], AuthError>
  {
  if path.exists()
    {
    return ensure_key(path);
    }
  if store.has_sealed_secrets().await.map_err(|err| AuthError::Invalid(err.to_string()))?
    {
    return Err(AuthError::Invalid(format!(
      "{} is missing while the store holds sealed vehicle passwords or TOTP secrets; a new key cannot open them. Restore the key file, or empty the store to start over",
      path.display()
      )));
    }
  ensure_key(path)
  }

/// Review 2, R2-6 test hook: installed by a test, it stops the `$S$`
/// replacement after the password check passes and before the
/// compare-and-set write, so the test can change the stored row in
/// between. Production never installs one.
#[derive(Clone, Default)]
pub struct RehashPause
  {
  /// Set once the login reached the pause, just before it waits.
  pub arrived: Arc<AtomicBool>,
  /// Fired once the test has changed the row.
  pub release: Arc<tokio::sync::Notify>,
  }

#[derive(Clone)]
pub struct Auth
  {
  inner: Arc<Inner>,
  }

struct Inner
  {
  store: CoreStore,
  kernel: Core,
  hasher: Hasher,
  throttle: Throttle,
  devices: DeviceCache,
  /// SPEC §9.2: one shared credential check for concurrent device logins
  /// with the same user and password. Keyed by (canonical user, SHA-256 of
  /// the secret); the entry is removed when the check ends, so only the
  /// first caller takes a hashing permit.
  in_flight: Mutex<HashMap<(String, [u8; 32]), InFlight>>,
  cipher: DataKey,
  jwt: JwtKey,
  key_used: Mutex<HashMap<String, i64>>,
  /// Store reads the login paths made (SPEC §6: a device login reads the
  /// store only for the Argon2 hash on a credential-cache miss). The count
  /// backs the round A3f-1 tests.
  store_reads: AtomicU64,
  /// SPEC §9.2 (E1): the cookie session, cached in memory. A request reads
  /// the cache and writes `last_used_at` at most once a minute; a delete or
  /// a revocation drops the entry.
  sessions: Mutex<HashMap<[u8; 32], CachedSession>>,
  /// The session cap, read live so a reload applies to the next sign-in.
  /// `0` means no cap.
  sessions_per_user: ArcSwap<u64>,
  initial_password: PathBuf,
  /// SPEC §9.2: the passkey relying party, rebuilt from the config at
  /// startup and on reload. `None` disables passkeys (SPEC §9.1).
  passkeys: Mutex<Option<Webauthn>>,
  /// The ceremony state between `auth.passkey.options` and the verify or
  /// create that completes it. Bounded and single-use (SPEC §14).
  passkey_challenges: passkey::ChallengeStore,
  /// SPEC §9.2: the configured OIDC provider set, rebuilt from the config
  /// at startup and on reload. `None` disables OIDC (SPEC §9.1: without a
  /// usable `http.public_url` the operations answer 404).
  oidc: Mutex<Option<oidc::OidcSet>>,
  /// The ceremony state between `auth.oidc.start` and the callback. Bounded
  /// and single-use (SPEC §14).
  oidc_states: oidc::StateStore,
  /// Review 2, R2-6 test hook: the pause between the password check and the
  /// compare-and-set write of a `$S$` rehash. `None` in production.
  rehash_pause: Mutex<Option<RehashPause>>,
  /// SPEC §9.1: the CAPTCHA signing key, derived from the data key, and the
  /// solved challenges accepted so far. The set is bounded and never evicts
  /// an unexpired entry.
  captcha_key: [u8; 32],
  captcha_used: UsedSet,
  /// SPEC §9.2 (D17): wrong TOTP codes per account per day, and the one-hour
  /// lock that follows. Read live, so a reload applies to the next attempt.
  totp_failures_per_day: ArcSwap<u64>,
  /// The day's failures per account: the count, the day it belongs to, and
  /// the instant the lock ends. The day rolls the count back to zero.
  totp_failures: Mutex<HashMap<i64, TotpFailures>>,
  /// SPEC §9.1 (D20): the cost a new challenge is issued with, read live.
  captcha_cost: ArcSwap<u64>,
  /// SPEC §9.1 (D18): minutes between reset or verification mails for one
  /// identifier, read live. `0` sends none.
  reset_mail_minutes: ArcSwap<u64>,
  /// SPEC §33.3: `[auth] app_redirects` and `app_code_seconds`, read live.
  app_sign: ArcSwap<AppSignIn>,
  /// SPEC §33.3: the one-time codes of the browser sign-in, in memory.
  app_codes: AppCodeStore,
  /// The last mail per identifier. A request inside the window answers 204
  /// with no mail, so the gate never refuses.
  reset_mail: Mutex<ExpiryLru<String, std::time::Instant>>,
  /// SPEC §9.1: the StopForumSpam check of a new registration. Off until the
  /// server configures it.
  stopforumspam: StopForumSpam,
  }

impl Auth
  {
  /// Open the auth service: read or create the two key files, refuse a
  /// shared key, and create the bootstrap admin on an empty store (SPEC §9.1).
  pub async fn open(store: CoreStore, kernel: Core, data_key: &Path, jwt_key: &Path, initial_password: &Path, limits: AuthLimits) -> Result<Self, AuthError>
    {
    let mut data = ensure_data_key(store.clone(), data_key).await?;
    let mut jwt_seed = ensure_key(jwt_key)?;
    if data_key == jwt_key || data == jwt_seed
      {
      data.zeroize();
      jwt_seed.zeroize();
      return Err(AuthError::Invalid("auth.jwt_key_file and auth.data_key_file must differ".to_string()));
      }
    let jwt = match JwtKey::from_seed(&jwt_seed)
      {
      Ok(jwt) => jwt,
      Err(err) =>
        {
        data.zeroize();
        jwt_seed.zeroize();
        return Err(err);
        }
      };
    jwt_seed.zeroize();
    let auth = Self
      {
      inner: Arc::new(Inner
        {
        store,
        kernel,
        hasher: Hasher::new(limits.hash.clone()),
        throttle: Throttle::new(limits.login.clone()),
        devices: DeviceCache::new(),
        in_flight: Mutex::new(HashMap::new()),
        cipher: DataKey::new(data),
        jwt,
        key_used: Mutex::new(HashMap::new()),
        store_reads: AtomicU64::new(0),
        sessions: Mutex::new(HashMap::new()),
        sessions_per_user: ArcSwap::from_pointee(limits.sessions_per_user),
        initial_password: initial_password.to_path_buf(),
        rehash_pause: Mutex::new(None),
        passkeys: Mutex::new(None),
        passkey_challenges: passkey::ChallengeStore::new(),
        oidc: Mutex::new(None),
        oidc_states: oidc::StateStore::new(),
        captcha_key: captcha::signing_key(&data),
        captcha_used: UsedSet::new(),
        stopforumspam: StopForumSpam::new(reqwest::Client::builder().build().expect("the default reqwest client builds")),
        totp_failures_per_day: ArcSwap::from_pointee(limits.totp_failures_per_day),
        totp_failures: Mutex::new(HashMap::new()),
        captcha_cost: ArcSwap::from_pointee(limits.captcha_cost.max(1)),
        reset_mail_minutes: ArcSwap::from_pointee(limits.reset_mail_minutes),
        reset_mail: Mutex::new(ExpiryLru::new()),
        app_sign: ArcSwap::from_pointee(AppSignIn::defaults()),
        app_codes: AppCodeStore::new(),
        }),
      };
    auth.ensure_admin().await?;
    Ok(auth)
    }

  /// SPEC §33.3: the live `[auth] app_redirects` and `app_code_seconds`.
  /// An empty redirect list turns browser sign-in off. Both hot-reload.
  pub fn configure_app_sign_in(&self, redirects: Vec<String>, code_seconds: u64)
    {
    self.inner.app_sign.store(Arc::new(AppSignIn::new(redirects, code_seconds)));
    }

  /// Whether browser sign-in for the app is on (SPEC §33.3).
  pub fn app_sign_in_enabled(&self) -> bool
    {
    self.inner.app_sign.load().enabled()
    }

  /// Whether `redirect` is exactly an entry of `[auth] app_redirects`.
  pub fn app_redirect_allowed(&self, redirect: &str) -> bool
    {
    self.inner.app_sign.load().allows(redirect)
    }

  /// Issue a one-time code for the cookie session that approved the app
  /// sign-in (SPEC §33.3). The answer is the code; only its SHA-256 is kept.
  pub fn issue_app_code(&self, user_id: i64, challenge: &str, session_hash: [u8; 32], auth_time: Option<i64>) -> String
    {
    let now = unix_ms();
    let seconds = self.inner.app_sign.load().code_seconds();
    let code = new_app_code();
    self.inner.app_codes.insert(hash_bytes(&code), AppCode
      {
      user_id,
      challenge: challenge.to_string(),
      session_hash,
      auth_time,
      expires_at: now.saturating_add((seconds as i64).saturating_mul(1000)),
      }, now);
    code
    }

  /// Redeem a one-time code (SPEC §33.3). Every failure is the same
  /// `InvalidCredentials`. A wrong verifier still spends the code. The
  /// code is void when the web session has ended or the user is disabled.
  pub async fn redeem_app_code(&self, code: &str, verifier: &str) -> Result<(User, Option<i64>), AuthError>
    {
    let now = unix_ms();
    let Some(entry) = self.inner.app_codes.take(&hash_bytes(code))
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    if entry.expires_at <= now
      {
      return Err(AuthError::InvalidCredentials);
      }
    if !pkce_ok(verifier, &entry.challenge)
      {
      return Err(AuthError::InvalidCredentials);
      }
    if self.session_hash_open(&entry.session_hash, now).await.is_err()
      {
      return Err(AuthError::InvalidCredentials);
      }
    let user = self.inner.store.get_user(entry.user_id).await.map_err(|_| AuthError::InvalidCredentials)?;
    if user.disabled
      {
      return Err(AuthError::InvalidCredentials);
      }
    Ok((user, entry.auth_time))
    }

  /// Whether the cookie session whose token hash is `hash` is still open
  /// (SPEC §33.3: a code is void after the web session ends).
  pub async fn session_hash_open(&self, hash: &[u8; 32], now: i64) -> Result<(), AuthError>
    {
    if self.inner.kernel.registry().is_revoked("session", &hex(hash))
      {
      return Err(AuthError::InvalidCredentials);
      }
    let session = self.inner.store.get_session(hash).await.map_err(|_| AuthError::InvalidCredentials)?;
    if session.expires_at <= now
      {
      return Err(AuthError::InvalidCredentials);
      }
    let user = self.inner.store.get_user(session.user_id).await.map_err(|_| AuthError::InvalidCredentials)?;
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    Ok(())
    }

  /// SPEC §14, §33.3: charge one place in the per-address login bucket.
  pub fn login_ip_charge(&self, source_ip: &str) -> Result<(), AuthError>
    {
    self.inner.throttle.charge_ip(source_ip)
    }

  /// Apply new hashing and login limits on reload; every hot value is read
  /// live on its next use.
  pub fn set_limits(&self, limits: AuthLimits)
    {
    self.inner.hasher.set_limits(limits.hash);
    self.inner.throttle.set_limits(limits.login);
    // SPEC §9.2, §9.1 (E1, D17, D20, D18): the session cap, the TOTP daily
    // budget, the challenge cost and the mail window all hot-reload through
    // the same call the server already makes on a reload.
    self.set_sessions_per_user(limits.sessions_per_user);
    self.set_totp_failures_per_day(limits.totp_failures_per_day);
    self.inner.captcha_cost.store(Arc::new(limits.captcha_cost.max(1)));
    self.inner.reset_mail_minutes.store(Arc::new(limits.reset_mail_minutes));
    }

  /// SPEC §9.2 (E1): the session cap, read live so a reload applies to the
  /// next sign-in. `0` means no cap.
  pub fn set_sessions_per_user(&self, cap: u64)
    {
    self.inner.sessions_per_user.store(Arc::new(cap));
    }

  /// SPEC §9.1 (D18): whether a reset or verification mail may go out for
  /// `identifier` now. `true` records the mail; `false` means one already went
  /// inside `reset_mail_minutes`, so the caller answers 204 and sends nothing.
  /// A window of 0 sends nothing. The key is the identifier as typed, in lower
  /// case, so a known and an unknown identifier share one window.
  pub fn reset_mail_due(&self, identifier: &str) -> bool
    {
    let minutes = *self.inner.reset_mail_minutes.load_full();
    if minutes == 0
      {
      return false;
      }
    let window = std::time::Duration::from_secs(minutes.saturating_mul(60));
    let now = std::time::Instant::now();
    let key = identifier.to_ascii_lowercase();
    let mut map = self.inner.reset_mail.lock();
    if map.get(&key, now).is_some_and(|last| now.duration_since(*last) < window)
      {
      return false;
      }
    map.put(key.clone(), now, now, now + window);
    let _ = map.admit(&key, 65_536, now);
    true
    }

  /// SPEC §9.2 (D17): the daily TOTP failure budget, read live. `0`
  /// disables the lock.
  pub fn set_totp_failures_per_day(&self, limit: u64)
    {
    self.inner.totp_failures_per_day.store(Arc::new(limit));
    }

  /// The hashing queue, for callers that run their own CPU-heavy job behind
  /// the same permits (SPEC §6).
  pub fn hasher(&self) -> &Hasher
    {
    &self.inner.hasher
    }

  /// Hash and verify calls made since the process started; test hook.
  pub fn hashes(&self) -> u64
    {
    self.inner.hasher.hashes()
    }

  /// Store reads the login paths made since the process started (SPEC §6:
  /// a device login reads the store only for the Argon2 hash on a
  /// credential-cache miss). Test hook for the round A3f-1 tests.
  pub fn store_reads(&self) -> u64
    {
    self.inner.store_reads.load(Ordering::Relaxed)
    }

  /// Review 2, R2-6 test hook: install or remove the pause between the
  /// password check and the compare-and-set write of a `$S$` rehash.
  #[doc(hidden)]
  pub fn set_rehash_pause(&self, pause: Option<RehashPause>)
    {
    *self.inner.rehash_pause.lock() = pause;
    }

  /// The one store read a login may make: the Argon2 hash on a
  /// credential-cache miss (SPEC §6).
  async fn store_user(&self, username: &str) -> Result<User, AuthError>
    {
    self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
    Ok(self.inner.store.get_user_by_username(username).await?)
    }

  /// Interactive (web, HTTP v2) and device (MP, MP WebSocket) account login
  /// with a password or an API key. The throttle, the device cache and the
  /// shared hashing queue all sit in front of the Argon2 verify
  /// (SPEC §6, §9.2).
  pub async fn authenticate_account(&self, username: &str, secret: &str, source_ip: &str, interface: Interface) -> Result<Caller, AuthError>
    {
    let device = is_device(interface);
    if !username_ok(username)
      {
      return Err(AuthError::InvalidCredentials);
      }
    self.inner.throttle.check(username, source_ip, device, NameKind::User)?;
    if secret.starts_with("ovk_") && !device
      {
      self.verify_dummy(secret).await;
      self.inner.throttle.fail(username, source_ip, device, NameKind::User);
      return Err(AuthError::InvalidCredentials);
      }
    if secret.starts_with("ovk_")
      {
      let caller = self.authenticate_api_key(secret).await?;
      if !caller.permissions.iter().any(|item| item == "v2" || item == "admin")
        {
        return Err(AuthError::InsufficientScope);
        }
      if caller.principal.username().is_none_or(|name| !name.eq_ignore_ascii_case(username))
        {
        return Err(AuthError::InvalidCredentials);
        }
      return Ok(caller);
      }
    // SPEC §6: the user is looked up in the registry; the store is read
    // only for the Argon2 hash, on a credential-cache miss.
    let Some(cached) = self.inner.kernel.registry().user(username)
    else
      {
      self.verify_dummy(secret).await;
      self.inner.throttle.fail(username, source_ip, device, NameKind::User);
      return Err(AuthError::InvalidCredentials);
      };
    // Review 2, R2-2: the device cache is keyed by user id, never by name —
    // a re-created username must not answer a warm entry of the old account.
    // A disabled account never answers a warm entry either: the password is
    // checked below, as SPEC §9.2 wants.
    let cache_key = format!("user:{}", cached.id);
    if device && !cached.disabled && self.inner.devices.get(&cache_key, secret)
      {
      self.inner.throttle.success(&cached.username, source_ip, NameKind::User);
      return Ok(caller_cached(&cached, &format!("password:{}", cached.id), false));
      }
    // The cache miss is the one store read a login makes: the Argon2 hash.
    let user = self.store_user(username).await?;
    let stored = user.password_hash.clone().filter(|hash| !hash.is_empty());
    if stored.is_none()
      {
      self.verify_dummy(secret).await;
      self.inner.throttle.fail(&user.username, source_ip, device, NameKind::User);
      return Err(AuthError::InvalidCredentials);
      }
    let stored = stored.expect("password hash");
    let password = secret.to_string();
    let hasher = self.inner.hasher.clone();
    let verdict = self.inner.hasher.run(move || hasher.verify(&password, &stored)).await??;
    // Review S1: an interactive sign-in for a TOTP account does not clear the
    // login throttle until the second factor passes; the HTTP handler records
    // the success with `note_login_success` once the code is accepted.
    let defer = !device && self.totp_pending(user.id).await;
    // SPEC §9.2: a disabled account answers exactly like a wrong password
    // unless the password is right — the hash check runs either way, so the
    // answer and its timing cannot separate a disabled name from a wrongly
    // passworded one, and a wrong password still counts against the
    // throttle. Only a proven password says `Disabled`.
    if user.disabled
      {
      return match verdict
        {
        Verdict::No =>
          {
          self.inner.throttle.fail(&user.username, source_ip, device, NameKind::User);
          Err(AuthError::InvalidCredentials)
          }
        Verdict::Yes | Verdict::Rehash(_) =>
          {
          tracing::info!(target: "auth", "login refused: the account {} is disabled", user.username);
          Err(AuthError::Disabled)
          }
        };
      }
    match verdict
      {
      Verdict::No =>
        {
        self.inner.throttle.fail(&user.username, source_ip, device, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      Verdict::Yes =>
        {
        self.accept_user(&user, secret, source_ip, !device, defer)
        }
      Verdict::Rehash(hash) =>
        {
        self.replace_checked_hash(&user, hash).await;
        self.accept_user(&user, secret, source_ip, !device, defer)
        }
      }
    }

  /// MQTT device login. Successes do not spend the per-IP budget. A throttle,
  /// a full hashing queue, or a store error is [`AuthError::Unavailable`].
  /// A JWT, a vehicle password, an anonymous secret, and a key without `mqtt`
  /// are [`AuthError::InvalidCredentials`]. Legacy permission `v3` counts as `mqtt`.
  ///
  /// `allow_password` is false on the plaintext listener when
  /// `[mqtt] allow_password_on_plaintext` is off (SPEC §8.2, §30 D8): the
  /// account password is then refused by policy, not as wrong — an API key
  /// and a legacy token of the account still sign in.
  pub async fn authenticate_mqtt(&self, username: &str, secret: &str, source_ip: &str, allow_password: bool) -> Result<Caller, AuthError>
    {
    if !username_ok(username)
      {
      return Err(AuthError::InvalidCredentials);
      }
    self.inner.throttle.check(username, source_ip, true, NameKind::User)?;
    if secret.is_empty() || looks_like_jwt(secret)
      {
      self.inner.throttle.fail(username, source_ip, true, NameKind::User);
      return Err(AuthError::InvalidCredentials);
      }
    if secret.starts_with("ovk_")
      {
      return self.mqtt_modern_key(username, secret, source_ip).await;
      }
    if let Some(cookie) = secret.strip_prefix("cookie:")
      {
      return self.mqtt_cookie(username, cookie, source_ip).await;
      }
    // SPEC §6: the user is looked up in the registry; the store is read
    // only for the Argon2 hash, on a credential-cache miss.
    let Some(cached) = self.inner.kernel.registry().user(username)
    else
      {
      let dummy = crate::password::dummy_password_hash();
      if let Err(AuthError::Unavailable) = self.verify_stored(secret, dummy).await
        {
        return Err(AuthError::Unavailable);
        }
      self.inner.throttle.fail(username, source_ip, true, NameKind::User);
      return Err(AuthError::InvalidCredentials);
      };
    // Review 2, R2-2: the device cache is keyed by user id, never by name —
    // a re-created username must not answer a warm entry of the old account.
    let cache_key = format!("user:{}", cached.id);
    if allow_password && !cached.disabled && self.inner.devices.get(&cache_key, secret)
      {
      self.inner.throttle.success(&cached.username, source_ip, NameKind::User);
      return Ok(caller_cached(&cached, &format!("password:{}", cached.id), false));
      }
    let user = self.store_user(username).await?;
    let Some(stored) = user.password_hash.clone().filter(|hash| !hash.is_empty())
    else
      {
      return self.mqtt_legacy_or_fail(&user, secret, source_ip).await;
      };
    // SPEC §8.2, §30 D8: on the plaintext listener with the flag off, the
    // account password is refused without a check and without charging the
    // password budget; the account's legacy token still gets through, and a
    // failed one is charged the way `mqtt_legacy_or_fail` charges it.
    if !allow_password
      {
      return self.mqtt_legacy_or_fail(&user, secret, source_ip).await;
      }
    // SPEC §9.2: concurrent device logins with the same user and password
    // share one check; only the first takes a hashing permit.
    let verdict = match self.verify_shared(&cached.username, secret, &stored).await
      {
      Ok(verdict) => verdict,
      Err(AuthError::Unavailable) => return Err(AuthError::Unavailable),
      Err(err) => return Err(err),
      };
    if user.disabled
      {
      // SPEC §9.2: the password has been checked; only a proven password
      // says `Disabled`. The broker answers both errors the same way.
      return match verdict
        {
        Verdict::No => self.mqtt_legacy_or_fail(&user, secret, source_ip).await,
        Verdict::Yes | Verdict::Rehash(_) => Err(AuthError::Disabled),
        };
      }
    match verdict
      {
      Verdict::No => self.mqtt_legacy_or_fail(&user, secret, source_ip).await,
      Verdict::Yes => self.accept_user(&user, secret, source_ip, false, false),
      Verdict::Rehash(hash) =>
        {
        self.replace_checked_hash(&user, hash).await;
        self.accept_user(&user, secret, source_ip, false, false)
        }
      }
    }

  /// MQTT login with `cookie:<token>`: only the session's own account is
  /// accepted, and a wrong or unknown cookie is charged to the throttle.
  async fn mqtt_cookie(&self, username: &str, cookie: &str, source_ip: &str) -> Result<Caller, AuthError>
    {
    self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
    match self.session_open(cookie, unix_ms()).await
      {
      Ok(caller) if caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case(username)) =>
        {
        self.inner.throttle.success(username, source_ip, NameKind::User);
        Ok(caller)
        }
      Ok(_) =>
        {
        self.inner.throttle.fail(username, source_ip, true, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      Err(AuthError::Unavailable) => Err(AuthError::Unavailable),
      Err(_) =>
        {
        self.inner.throttle.fail(username, source_ip, true, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      }
    }

  /// MQTT login with a modern `ovk_` API key; the `mqtt` scope is required.
  async fn mqtt_modern_key(&self, username: &str, secret: &str, source_ip: &str) -> Result<Caller, AuthError>
    {
    match self.mqtt_key_caller(username, secret).await
      {
      Ok(caller) =>
        {
        let canonical = caller.principal.username().unwrap_or(username);
        self.inner.throttle.success(canonical, source_ip, NameKind::User);
        Ok(caller)
        }
      Err(AuthError::Unavailable) => Err(AuthError::Unavailable),
      Err(AuthError::Store(err)) => Err(AuthError::Store(err)),
      Err(_) =>
        {
        self.inner.throttle.fail(username, source_ip, true, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      }
    }

  /// The caller of a modern API key, checked for the MQTT permission and the
  /// account the key names.
  async fn mqtt_key_caller(&self, username: &str, secret: &str) -> Result<Caller, AuthError>
    {
    let caller = self.authenticate_api_key(secret).await?;
    if !mqtt_permission(&caller.permissions)
      {
      return Err(AuthError::InsufficientScope);
      }
    if caller.principal.username().is_none_or(|name| !name.eq_ignore_ascii_case(username))
      {
      return Err(AuthError::InvalidCredentials);
      }
    Ok(caller)
    }

  /// The legacy-token fallback of an MQTT login: a legacy `ovk_` key of the
  /// account, else a charged failure.
  async fn mqtt_legacy_or_fail(&self, user: &User, secret: &str, source_ip: &str) -> Result<Caller, AuthError>
    {
    let hash = sha256(secret.as_bytes());
    self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
    match self.inner.store.get_api_key_by_hash(&hash).await
      {
      Ok(key) if key.format == KeyFormat::Legacy && key.user_id == user.id =>
        {
        let caller = self.caller_key(key).await?;
        if !mqtt_permission(&caller.permissions)
          {
          self.inner.throttle.fail(&user.username, source_ip, true, NameKind::User);
          return Err(AuthError::InvalidCredentials);
          }
        if caller.principal.username().is_none_or(|name| !name.eq_ignore_ascii_case(&user.username))
          {
          self.inner.throttle.fail(&user.username, source_ip, true, NameKind::User);
          return Err(AuthError::InvalidCredentials);
          }
        self.inner.throttle.success(&user.username, source_ip, NameKind::User);
        Ok(caller)
        }
      Ok(_) =>
        {
        self.inner.throttle.fail(&user.username, source_ip, true, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      Err(ovms_store::StoreError::NotFound) =>
        {
        self.inner.throttle.fail(&user.username, source_ip, true, NameKind::User);
        Err(AuthError::InvalidCredentials)
        }
      Err(err) => Err(err.into()),
      }
    }

  /// One verify through the hashing queue, without the shared in-flight
  /// check (the caller does its own bookkeeping around it).
  async fn verify_stored(&self, secret: &str, stored: &str) -> Result<Verdict, AuthError>
    {
    let password = secret.to_string();
    let stored = stored.to_string();
    let hasher = self.inner.hasher.clone();
    self.inner.hasher.run(move || hasher.verify(&password, &stored)).await?
    }

  /// SPEC §9.2: concurrent device logins with the same user and password
  /// share one credential check. The key is the canonical user and a
  /// SHA-256 of the secret; the entry is removed when the check ends. Only
  /// the first caller takes a hashing permit; the waiters get the same
  /// verdict, so a wrong password fails all of them and fills no cache.
  async fn verify_shared(&self, username: &str, secret: &str, stored: &str) -> Result<Verdict, AuthError>
    {
    let key = (username.to_string(), sha256(secret.as_bytes()));
    let cell =
      {
      let mut guard = self.inner.in_flight.lock();
      match guard.entry(key.clone())
        {
        std::collections::hash_map::Entry::Occupied(slot) => slot.get().clone(),
        std::collections::hash_map::Entry::Vacant(slot) =>
          {
          let cell = Arc::new(tokio::sync::OnceCell::new());
          slot.insert(cell.clone());
          cell
          }
        }
      };
    let password = secret.to_string();
    let stored = stored.to_string();
    let runner = self.inner.hasher.clone();
    let result = cell.get_or_init(||
      {
      let hasher = self.inner.hasher.clone();
      async move { runner.run(move || hasher.verify(&password, &stored)).await? }
      }).await.clone();
    // The check ended: drop the entry so a later login runs its own check.
    let mut guard = self.inner.in_flight.lock();
    if guard.get(&key).is_some_and(|live| Arc::ptr_eq(live, &cell))
      {
      guard.remove(&key);
      }
    result
    }

  /// Burn a hashing permit on the dummy hash, so a lookup miss costs what a
  /// wrong password costs (timing, SPEC §9.2).
  async fn verify_dummy(&self, secret: &str)
    {
    let password = secret.to_string();
    let stored = crate::password::dummy_password_hash().to_string();
    let hasher = self.inner.hasher.clone();
    let _ = self.inner.hasher.run(move || hasher.verify(&password, &stored)).await;
    }

  /// Vehicle password login for MP-C and the module (SPEC §9.2). The device
  /// cache and the throttle sit in front; the secret compare is
  /// constant-time, and the disabled answer comes only after the secret is
  /// proven.
  pub async fn authenticate_vehicle(&self, vehicle_id: &str, secret: &str, source_ip: &str) -> Result<Caller, AuthError>
    {
    if !vehicle_id_ok(vehicle_id)
      {
      return Err(AuthError::InvalidCredentials);
      }
    self.inner.throttle.check(vehicle_id, source_ip, true, NameKind::Vehicle)?;
    let Some(cached) = self.inner.kernel.registry().vehicle(vehicle_id)
    else
      {
      self.inner.throttle.fail(vehicle_id, source_ip, true, NameKind::Vehicle);
      return Err(AuthError::InvalidCredentials);
      };
    let owner_disabled = self.inner.kernel.registry().user(&cached.owner_username).is_some_and(|user| user.disabled);
    let Some(stored) = self.vehicle_secret(&cached.vehicle_id).await?
    else
      {
      self.inner.throttle.fail(&cached.vehicle_id, source_ip, true, NameKind::Vehicle);
      return Err(AuthError::InvalidCredentials);
      };
    if stored.is_empty()
      {
      self.inner.throttle.fail(&cached.vehicle_id, source_ip, true, NameKind::Vehicle);
      return Err(AuthError::InvalidCredentials);
      }
    // SPEC §9.2: the secret is checked before the disabled answer, so a
    // disabled vehicle with a wrong password answers exactly like an
    // enabled one with a wrong password.
    let cache_key = format!("vehicle:{}", cached.vehicle_id);
    if !(self.inner.devices.get(&cache_key, secret) || ct_eq(stored.as_bytes(), secret.as_bytes()))
      {
      self.inner.throttle.fail(&cached.vehicle_id, source_ip, true, NameKind::Vehicle);
      return Err(AuthError::InvalidCredentials);
      }
    if cached.disabled || owner_disabled
      {
      return Err(AuthError::Disabled);
      }
    self.inner.devices.put(&cache_key, secret);
    self.inner.throttle.success(&cached.vehicle_id, source_ip, NameKind::Vehicle);
    Ok(Caller
        {
        principal: Principal::Vehicle
          {
          vehicle_id: cached.vehicle_id.clone(),
          },
        credential_id: format!("vehicle:{}", cached.vehicle_id),
        interactive: false,
        must_change_password: false,
        permissions: Vec::new(),
        issued_at: None,
        auth_time: None,
        sid: None,
        })
    }

  /// Device-login throttle. `Unavailable` means close the MP socket and send no auth reply.
  /// An illegal vehicle id is `Unavailable` and is not stored as a throttle key.
  pub fn device_check(&self, account: &str, ip: &str) -> Result<(), AuthError>
    {
    if !vehicle_id_ok(account)
      {
      return Err(AuthError::Unavailable);
      }
    self.inner.throttle.check(account, ip, true, NameKind::Vehicle)
    }

  /// Record a failed device (MP-C) login. An illegal vehicle id is never a
  /// throttle key.
  pub fn device_fail(&self, account: &str, ip: &str)
    {
    if vehicle_id_ok(account)
      {
      self.inner.throttle.fail(account, ip, true, NameKind::Vehicle);
      }
    }

  /// Clear the device-login throttle after a successful MP-C login. An
  /// illegal vehicle id is never a throttle key.
  pub fn device_ok(&self, account: &str, ip: &str)
    {
    if vehicle_id_ok(account)
      {
      self.inner.throttle.success(account, ip, NameKind::Vehicle);
      }
    }

  /// The vehicle password, unsealed from the registry's cached row (SPEC §6:
  /// the store row is never read for a login). `None` for an unknown vehicle
  /// or an empty password.
  pub async fn vehicle_secret(&self, vehicle_id: &str) -> Result<Option<Zeroizing<String>>, AuthError>
    {
    // SPEC §6: the registry holds the sealed password; the store row is
    // never read for a login or a push registration.
    let Some(cached) = self.inner.kernel.registry().vehicle(vehicle_id)
    else
      {
      return Ok(None);
      };
    let plain = self.inner.cipher.open(&vehicle_aad(&cached.vehicle_id), &cached.password_nonce, &cached.password_ciphertext)?;
    let text = String::from_utf8(plain.to_vec()).map_err(|_| AuthError::Invalid("vehicle password".to_string()))?;
    if text.is_empty()
      {
      return Ok(None);
      }
    Ok(Some(Zeroizing::new(text)))
    }

  /// Seal a vehicle password with the vehicle AAD (SPEC §9.2). An empty
  /// password is refused.
  pub fn seal_vehicle_password(&self, vehicle_id: &str, password: &str) -> Result<([u8; 24], Vec<u8>), AuthError>
    {
    if password.is_empty()
      {
      return Err(AuthError::Invalid("vehicle password".to_string()));
      }
    self.inner.cipher.seal(&vehicle_aad(vehicle_id), password.as_bytes())
    }

  /// A fresh module password: 16 characters of the module alphabet
  /// (SPEC §9.1), shown once.
  pub fn generate_vehicle_password() -> Secret
    {
    Secret::new(random_text(VEHICLE_PASSWORD_LEN))
    }

  /// `vehicle.password.reveal`: the owner or an admin, and audited
  /// (SPEC §8.4).
  pub async fn reveal_vehicle_password(&self, caller: &Caller, vehicle_id: &str, interface: Interface) -> Result<Secret, AuthError>
    {
    let cached = self.owner_or_admin_vehicle(caller, vehicle_id)?;
    let Some(secret) = self.vehicle_secret(&cached.vehicle_id).await?
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    self.audit(&cached.vehicle_id, caller, interface, "vehicle.password.reveal").await?;
    Ok(Secret::new(secret.to_string()))
    }

  /// `vehicle.password.regenerate`: a fresh module password, sealed and
  /// stored; the module's live sessions close (SPEC §8.4).
  pub async fn regenerate_vehicle_password(&self, caller: &Caller, vehicle_id: &str, interface: Interface) -> Result<Secret, AuthError>
    {
    let cached = self.owner_or_admin_vehicle(caller, vehicle_id)?;
    let secret = Self::generate_vehicle_password();
    let (nonce, ciphertext) = self.seal_vehicle_password(&cached.vehicle_id, secret.expose())?;
    let current = self.inner.kernel.registry().vehicle(&cached.vehicle_id).ok_or(AuthError::InvalidCredentials)?;
    let row = self.inner.store.get_vehicle(&current.vehicle_id).await?;
    self.inner.kernel.registry().update_vehicle(&current.vehicle_id, &VehicleUpdate
      {
      owner_id: row.owner_id,
      name: row.name,
      password_nonce: nonce.to_vec(),
      password_ciphertext: ciphertext,
      is_public: row.is_public,
      disabled: row.disabled,
      updated_at: unix_ms(),
      phone: row.phone,
      appearance: row.appearance,
      }).await?;
    self.inner.devices.invalidate(&format!("vehicle:{}", current.vehicle_id));
    self.inner.kernel.close_vehicle(&current.vehicle_id);
    self.audit(&current.vehicle_id, caller, interface, "vehicle.password.regenerate").await?;
    Ok(secret)
    }

  /// `vehicle.password.set`: the owner or an admin chooses the password. The
  /// rules of a person-set password are checked before the call (SPEC §9.1);
  /// this path accepts any length, like the import keeps them. The module's
  /// MP and MQTT sessions close exactly as `regenerate` closes them, and the
  /// two share the audit and the session invalidation.
  pub async fn set_vehicle_password(&self, caller: &Caller, vehicle_id: &str, password: &str, interface: Interface) -> Result<(), AuthError>
    {
    let cached = self.owner_or_admin_vehicle(caller, vehicle_id)?;
    let (nonce, ciphertext) = self.seal_vehicle_password(&cached.vehicle_id, password)?;
    let current = self.inner.kernel.registry().vehicle(&cached.vehicle_id).ok_or(AuthError::InvalidCredentials)?;
    let row = self.inner.store.get_vehicle(&current.vehicle_id).await?;
    self.inner.kernel.registry().update_vehicle(&current.vehicle_id, &VehicleUpdate
      {
      owner_id: row.owner_id,
      name: row.name,
      password_nonce: nonce.to_vec(),
      password_ciphertext: ciphertext,
      is_public: row.is_public,
      disabled: row.disabled,
      updated_at: unix_ms(),
      phone: row.phone,
      appearance: row.appearance,
      }).await?;
    self.inner.devices.invalidate(&format!("vehicle:{}", current.vehicle_id));
    self.inner.kernel.close_vehicle(&current.vehicle_id);
    self.audit(&current.vehicle_id, caller, interface, "vehicle.password.set").await?;
    Ok(())
    }

  /// Open a cookie sign-in session (SPEC §9.2, E1): a random token is
  /// returned once, only its hash is stored, and the cap is enforced.
  pub async fn open_session(&self, user: &User, client_address: &str, user_agent: &str) -> Result<Secret, AuthError>
    {
    // SPEC §9.2 (E1): at most `sessions_per_user` sign-in sessions. Creating
    // one more drops the oldest. `0` is no cap.
    self.enforce_session_cap(user.id, 1).await?;
    let token = b64(&random_bytes(32));
    let now = unix_ms();
    self.inner.store.create_session(&NewSession
      {
      user_id: user.id,
      token_hash: sha256(token.as_bytes()).to_vec(),
      created_at: now,
      expires_at: now + SLIDING.as_millis() as i64,
      // SPEC §9.2: a sign-in is the credential check; `auth_time` is Unix
      // seconds. The address and agent are cut to 256 octets by the caller.
      auth_time: Some(now / 1000),
      client_address: client_address.to_string(),
      user_agent: user_agent.to_string(),
      }).await?;
    Ok(Secret::new(token))
    }

  /// Resume a cookie session and slide it. The bool is the once-a-day
  /// cookie reissue decision the HTTP layer acts on.
  pub async fn resume_session(&self, cookie: &str, now: i64) -> Result<(Caller, bool), AuthError>
    {
    let (caller, session, hash, warm) = self.open_session_row(cookie, now).await?;
    let refresh = cookie_day(now, session.created_at) > cookie_day(session.last_used_at, session.created_at);
    // SPEC §9.2 (E1): the slide writes `last_used_at` at most once a minute
    // on a warm session; the cold first read slides as before. The write
    // follows the reissue decision, so a WebSocket check cannot hide the
    // once-a-day cookie reissue from the next HTTP request.
    self.touch_warm_session(&hash, now, warm).await?;
    Ok((caller, refresh))
    }

  /// The session is still valid. Does not slide it, so a WebSocket check does not
  /// hide the once-a-day cookie reissue from the next HTTP request.
  pub async fn session_open(&self, cookie: &str, now: i64) -> Result<Caller, AuthError>
    {
    Ok(self.open_session_row(cookie, now).await?.0)
    }

  /// SPEC §9.2: `auth.reauth` on a cookie session sets `auth_time` to now,
  /// in Unix seconds. The store row and the in-memory cache (SPEC §9.2, E1)
  /// move together, so the session's next request reads the new instant.
  pub async fn set_session_auth_time(&self, cookie: &str, auth_time: i64) -> Result<(), AuthError>
    {
    let hash = sha256(cookie.as_bytes());
    self.inner.store.set_session_auth_time(&hash, auth_time).await?;
    if let Some(slot) = self.inner.sessions.lock().get_mut(&hash)
      {
      slot.auth_time = Some(auth_time);
      }
    Ok(())
    }

  /// Drop a cookie session from the in-memory cache (SPEC §9.2, E1): a row
  /// deleted in the store must not keep answering from memory. No-op for
  /// anything that is not a 32-byte hash.
  pub fn forget_session(&self, token_hash: &[u8])
    {
    let Ok(hash) = <[u8; 32]>::try_from(token_hash)
    else
      {
      return;
      };
    self.inner.sessions.lock().remove(&hash);
    }

  /// Drop every cached cookie session (SPEC §9.2, E1), so a session row
  /// changed in the store from outside the service — a fix-up, an import —
  /// is seen on the next request instead of after the cache's minute.
  pub fn forget_cached_sessions(&self)
    {
    self.inner.sessions.lock().clear();
    }

  /// The session lookup behind `resume_session` and `session_open`: the
  /// warm cache first (SPEC §9.2, E1), the store row on a miss or when the
  /// minute has passed, the caller built either way.
  async fn open_session_row(&self, cookie: &str, now: i64) -> Result<(Caller, ovms_store::Session, [u8; 32], bool), AuthError>
    {
    let hash = sha256(cookie.as_bytes());
    if self.inner.kernel.registry().is_revoked("session", &hex(&hash))
      {
      self.inner.sessions.lock().remove(&hash);
      return Err(AuthError::InvalidCredentials);
      }
    // SPEC §9.2 (E1): a warm entry answers from memory for one minute. After
    // that the store row is read again, so a changed `auth_time` (a reauth),
    // a disabled flag or an expiry is seen within the minute; the slide of
    // `resume_session` follows. The answer is built before any `.await`,
    // so the lock guard never crosses one (it is not `Send`).
    let warm = self.inner.sessions.lock().get(&hash).cloned();
    if let Some(cached) = warm
      {
      if cached.expires_at <= now
        {
        self.inner.sessions.lock().remove(&hash);
        return Err(AuthError::InvalidCredentials);
        }
      if now.saturating_sub(cached.last_written) < SESSION_TOUCH_MS
        {
        if cached.disabled
          {
          return Err(AuthError::Disabled);
          }
        return Ok((caller_cached_session(&cached, &hash), session_of(&cached), hash, true));
        }
      self.inner.sessions.lock().remove(&hash);
      }
    let session = self.inner.store.get_session(&hash).await?;
    if session.expires_at <= now
      {
      self.inner.sessions.lock().remove(&hash);
      return Err(AuthError::InvalidCredentials);
      }
    let user = self.inner.store.get_user(session.user_id).await?;
    if user.disabled
      {
      self.inner.sessions.lock().remove(&hash);
      return Err(AuthError::Disabled);
      }
    // SPEC §9.2 (E1): the row is cached, so the next request reads memory.
    self.inner.sessions.lock().insert(hash, cached_of(&user, &session, now));
    let caller = caller_user(&user, &format!("session:{}", hex(&hash)), true);
    Ok((Caller
      {
      auth_time: session.auth_time,
      ..caller
      }, session, hash, false))
    }

  /// The once-a-minute store write of a warm session (SPEC §9.2, E1): the
  /// slide extends the expiry and records `last_used_at`; the cache follows.
  async fn touch_warm_session(&self, hash: &[u8; 32], now: i64, warm: bool) -> Result<(), AuthError>
    {
    let due = if warm
      {
      let cached = self.inner.sessions.lock().get(hash).map(|slot| slot.last_written);
      cached.is_none_or(|last_written| now.saturating_sub(last_written) >= SESSION_TOUCH_MS)
      }
    else
      {
      true
      };
    if !due
      {
      return Ok(());
      }
    let expires = now.saturating_add(SLIDING.as_millis() as i64);
    self.inner.store.touch_session(hash, now, expires).await?;
    let mut guard = self.inner.sessions.lock();
    if let Some(slot) = guard.get_mut(hash)
      {
      slot.last_used_at = now;
      slot.expires_at = expires;
      slot.last_written = now;
      }
    Ok(())
    }

  /// Signs an access token (SPEC §9.2): `sub` is the user id, resolved from
  /// the registry. An unknown name answers `InvalidCredentials`.
  pub fn issue_jwt(&self, username: &str, scope: &str) -> Result<Secret, AuthError>
    {
    let user = self.inner.kernel.registry().user(username).ok_or(AuthError::InvalidCredentials)?;
    Ok(self.inner.jwt.sign(user.id, scope, ACCESS_TTL)?.0)
    }

  /// Signs an access token that carries the family id and `auth_time`
  /// (SPEC §9.2). Used by sign-in and `auth.refresh`. `sub` is the user id.
  pub fn issue_jwt_for(&self, username: &str, scope: &str, sid: Option<&str>, auth_time: Option<i64>) -> Result<Secret, AuthError>
    {
    let user = self.inner.kernel.registry().user(username).ok_or(AuthError::InvalidCredentials)?;
    Ok(self.inner.jwt.sign_for(user.id, scope, ACCESS_TTL, sid, auth_time)?.0)
    }

  /// Verify an access token and build its caller. Revocations, the family,
  /// the account's existence and creation, the disabled flag and the session
  /// floor are all checked (SPEC §9.2, D16).
  pub async fn verify_jwt(&self, token: &str) -> Result<Caller, AuthError>
    {
    let claims = self.inner.jwt.open(token)?;
    if self.inner.kernel.registry().is_revoked("jwt", &claims.jti)
      {
      return Err(AuthError::InvalidCredentials);
      }
    // SPEC §9.2: a family deleted by `me.sessions.delete` is in the
    // revocation set, so its access tokens stop working at once.
    if let Some(sid) = &claims.sid
      && self.inner.kernel.registry().is_revoked("sid", sid)
      {
      return Err(AuthError::InvalidCredentials);
      }
    // SPEC §9.2: `sub` is the user id. The check resolves the id in the
    // registry: a token of a deleted account is refused even when the name
    // has been re-created, and the account's creation time separates the
    // incarnations when SQLite hands a deleted row's id to the new account.
    let Ok(id) = claims.sub.parse::<i64>()
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    let Some(user) = self.inner.kernel.registry().user_by_id(id)
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    if claims.iat < user.created_at / 1000
      {
      return Err(AuthError::InvalidCredentials);
      }
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    // SPEC §9.2 (D16): the floor is UTC milliseconds, the unit the store
    // column keeps; `iat` is seconds, so the token dies when the second it
    // was minted in began before the floor.
    if user.session_floor > claims.iat.saturating_mul(1000)
      {
      return Err(AuthError::InvalidCredentials);
      }
    Ok(Caller
      {
      principal: Principal::User
        {
        username: user.username,
        },
      credential_id: format!("jwt:{}", claims.jti),
      interactive: true,
      must_change_password: user.must_change_password,
      permissions: claims.scope.split_whitespace().map(str::to_string).filter(|item| !item.is_empty()).collect(),
      issued_at: Some(claims.iat),
      auth_time: claims.auth_time,
      sid: claims.sid,
      })
    }

  /// The caller's permissions intersected with the owner's rights right now.
  pub fn live(&self, caller: &Caller) -> Result<Caller, AuthError>
    {
    let mut next = caller.clone();
    let Some(name) = next.principal.username()
    else
      {
      return Ok(next);
      };
    let Some(user) = self.inner.kernel.registry().user(name)
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    next.must_change_password = user.must_change_password;
    if !user.is_admin
      {
      next.permissions.retain(|item| item != "admin");
      if let Principal::ApiKey { permissions, .. } = &mut next.principal
        {
        permissions.retain(|item| item != "admin");
        }
      }
    Ok(next)
    }

  /// Revoke one access token until its 15-minute lifetime can have expired,
  /// then the sweep prunes it.
  pub fn revoke_jti(&self, jti: &str)
    {
    self.inner.kernel.registry().note_until("jwt", jti, unix_ms().saturating_add(15 * 60 * 1000));
    }

  /// SPEC §9.2: after `me.sessions.delete` the family's `sid` joins the
  /// in-memory revocation set until the longest access token of the family
  /// can have expired (the 15-minute access lifetime), then the sweep prunes
  /// it. The set is bounded like the other in-memory sets.
  pub fn revoke_family_access(&self, family_id: &str)
    {
    self.inner.kernel.registry().note_until("sid", family_id, unix_ms().saturating_add(ACCESS_TTL.as_millis() as i64));
    }

  /// Start a refresh-token family (SPEC §9.2): a token returned once, only
  /// its hash stored, and the family id the access tokens carry in `sid`.
  pub async fn issue_refresh(&self, user_id: i64, client_address: &str, user_agent: &str) -> Result<(Secret, String), AuthError>
    {
    // SPEC §9.2 (E1): a refresh family is a sign-in session and counts
    // against the same cap as a cookie session.
    self.enforce_session_cap(user_id, 1).await?;
    let token = b64(&random_bytes(32));
    let now = unix_ms();
    let family_id = uuid::Uuid::now_v7().to_string();
    self.inner.store.create_refresh(&NewRefresh
      {
      user_id,
      family_id: family_id.clone(),
      token_hash: sha256(token.as_bytes()).to_vec(),
      created_at: now,
      expires_at: now + SLIDING.as_millis() as i64,
      // SPEC §9.2: a sign-in is the credential check; `auth_time` is Unix
      // seconds. The address and agent are cut to 256 octets by the caller.
      auth_time: Some(now / 1000),
      client_address: client_address.to_string(),
      user_agent: user_agent.to_string(),
      }).await?;
    Ok((Secret::new(token), family_id))
    }

  /// `auth.refresh` with a Bearer refresh token: rotate it and return the
  /// new token.
  pub async fn rotate_refresh(&self, token: &str) -> Result<Secret, AuthError>
    {
    Ok(self.rotate(token).await?.0)
    }

  /// Rotates the refresh token and signs a new access token for that user.
  /// The new token carries the family's `auth_time`; the family's value
  /// never advances here (SPEC §9.2).
  pub async fn refresh_tokens(&self, token: &str) -> Result<(Secret, Secret, String), AuthError>
    {
    let (refresh, rotated) = self.rotate(token).await?;
    let user = self.inner.store.get_user(rotated.user_id).await?;
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    let scope = token_scope(&user);
    let access = self.issue_jwt_for(&user.username, scope, Some(&rotated.family_id), rotated.auth_time)?;
    Ok((access, refresh, scope.to_string()))
    }

  /// `auth.logout` with the cookie: delete the row and drop the cache entry.
  pub async fn end_session(&self, cookie: &str) -> Result<(), AuthError>
    {
    let hash = sha256(cookie.as_bytes());
    // SPEC §9.2 (E1): the cache drops with the row, so a logged-out cookie
    // does not keep answering from memory.
    self.inner.sessions.lock().remove(&hash);
    match self.inner.kernel.revoke_session(&hash).await
      {
      Ok(()) | Err(ovms_core::CoreError::NotFound) => Ok(()),
      Err(err) => Err(err.into()),
      }
    }

  /// Revoke the refresh family the presented token belongs to (`auth.logout`
  /// with a Bearer token). Unknown token: nothing to do.
  pub async fn revoke_presented_refresh(&self, token: &str) -> Result<(), AuthError>
    {
    let hash = sha256(token.as_bytes());
    match self.inner.store.refresh_family(&hash).await
      {
      Ok(family) =>
        {
        self.inner.kernel.registry().revoke_refresh_family(&family).await?;
        // The family's live access tokens stop at once (SPEC §9.2).
        self.revoke_family_access(&family);
        // SPEC §33.1: logout with a refresh token deletes that family's
        // phone registrations. A failed delete is a warning, with no token
        // in the line.
        self.delete_push_family(&family).await;
        Ok(())
        }
      Err(ovms_store::StoreError::NotFound) => Ok(()),
      Err(err) => Err(err.into()),
      }
    }

  /// SPEC §9.2: `auth.logout` with a Bearer token revokes the token's whole
  /// refresh family: the rows go away, and the `sid` joins the revocation
  /// set so the family's other access tokens stop at once — the same answer
  /// `me.sessions.delete` gives for that session.
  pub async fn revoke_family(&self, username: &str, family_id: &str) -> Result<(), AuthError>
    {
    let Some(user) = self.inner.kernel.registry().user(username)
    else
      {
      return Ok(());
      };
    match self.inner.store.delete_refresh_family(user.id, family_id).await
      {
      Ok(()) | Err(ovms_store::StoreError::NotFound) =>
        {}
      Err(err) => return Err(err.into()),
      }
    self.revoke_family_access(family_id);
    // SPEC §33.1: `auth.logout` deletes the phone registrations of its
    // `sid`. A failed delete is a warning, with no token in the line.
    self.delete_push_family(family_id).await;
    Ok(())
    }

  /// SPEC §33.1: the phone registrations of one refresh family go with it.
  /// A failure is only logged, because the revocation must stand; the phone
  /// then keeps its alerts until the owner deletes the registration, so the
  /// line is a warning. It names the failure, never a token.
  async fn delete_push_family(&self, family_id: &str)
    {
    if let Err(err) = self.inner.store.delete_push_by_sid(family_id).await
      {
      tracing::warn!(target: "auth", "phone registration delete failed for the revoked family: {err}");
      }
    }

  /// Rotate a refresh token. Reuse of an already-rotated token revokes the
  /// whole family (SPEC §9.2).
  async fn rotate(&self, token: &str) -> Result<(Secret, ovms_store::RotatedRefresh), AuthError>
    {
    let next = b64(&random_bytes(32));
    let now = unix_ms();
    let presented = sha256(token.as_bytes());
    match self.inner.store.rotate_refresh(&presented, now, &sha256(next.as_bytes()), now + SLIDING.as_millis() as i64).await
      {
      Ok(rotated) => Ok((Secret::new(next), rotated)),
      Err(ovms_store::StoreError::Reused) =>
        {
        if let Ok(family) = self.inner.store.refresh_family(&presented).await
          {
          let _ = self.inner.kernel.registry().revoke_refresh_family(&family).await;
          // SPEC §9.2: the family's live access tokens stop at once, so a
          // detected reuse cannot keep riding the current access token.
          self.revoke_family_access(&family);
          // SPEC §33.1: reuse detection revokes the family and deletes its
          // phone registrations. A failed delete is a warning, with no
          // token in the line.
          self.delete_push_family(&family).await;
          }
        Err(AuthError::InvalidCredentials)
        }
      Err(ovms_store::StoreError::NotFound | ovms_store::StoreError::Expired) => Err(AuthError::InvalidCredentials),
      Err(err) => Err(err.into()),
      }
    }

  /// Create a modern API key: `ovk_<id>_<secret>` returned once, only the
  /// secret's hash stored (SPEC §9.2).
  pub async fn create_api_key(&self, user_id: i64, name: &str, permissions: &[String]) -> Result<(String, Secret), AuthError>
    {
    if !crate::policy::permissions_ok(permissions)
      {
      return Err(AuthError::Invalid("permissions".to_string()));
      }
    let id = random_text(12);
    let secret = random_text(32);
    let token = format!("ovk_{id}_{secret}");
    self.inner.store.create_api_key(&NewApiKey
      {
      id: id.clone(),
      user_id,
      name: name.to_string(),
      format: KeyFormat::Modern,
      secret_hash: sha256(secret.as_bytes()).to_vec(),
      permissions: permissions.to_vec(),
      expires_at: None,
      created_at: unix_ms(),
      legacy_permit: None,
      legacy_purpose: None,
      legacy_tail: None,
      }).await?;
    Ok((id, Secret::new(token)))
    }

  /// Verify an `ovk_` API key, modern or legacy format, and build its
  /// caller. A revoked or wrong key is `InvalidCredentials`.
  pub async fn authenticate_api_key(&self, token: &str) -> Result<Caller, AuthError>
    {
    if let Some((id, secret)) = parse_modern(token)
      {
      if self.inner.kernel.registry().is_revoked("apikey", id)
        {
        return Err(AuthError::InvalidCredentials);
        }
      self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
      let key = self.inner.store.get_api_key(id).await?;
      self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
      let stored = self.inner.store.api_key_secret_hash(id).await?;
      if !ct_eq(&stored, &sha256(secret.as_bytes()))
        {
        return Err(AuthError::InvalidCredentials);
        }
      return self.caller_key(key).await;
      }
    let hash = sha256(token.as_bytes());
    self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
    let key = self.inner.store.get_api_key_by_hash(&hash).await?;
    if key.format != KeyFormat::Legacy
      {
      return Err(AuthError::InvalidCredentials);
      }
    self.caller_key(key).await
    }

  /// Change a password, keeping the caller's own session: rehash behind the
  /// queue, revoke the other sessions and the legacy tokens, and raise the
  /// session floor (SPEC §9.2, D16).
  pub async fn set_password(&self, user: &User, new_password: &str, keep_cookie: Option<&str>, floor: i64) -> Result<(), AuthError>
    {
    if !password_ok(new_password, &user.username)
      {
      return Err(AuthError::Invalid("password".to_string()));
      }
    let password = new_password.to_string();
    let hasher = self.inner.hasher.clone();
    let hash = self.inner.hasher.run(move || hasher.hash(&password)).await??;
    self.store_password(user, hash, false).await?;
    let keep = keep_cookie.map(|cookie| sha256(cookie.as_bytes()));
    self.revoke_sessions(user.id, &user.username, keep.as_ref()).await?;
    // SPEC §9.2: a password change revokes the account's v1 tokens exactly
    // as a password reset does — v1 mints them with the password alone, so
    // a password the attacker learned once must not keep authenticating. A
    // modern API key is a credential the owner chose to keep. The v1
    // cookies die in the HTTP layer, which owns the in-memory map.
    self.revoke_legacy_tokens(user.id).await?;
    // SPEC §9.2 (D16): the floor is persisted, so a restart keeps the
    // revocation. `raise_session_floor` keeps the cache current; a reload
    // reads the column back. Both take UTC milliseconds, the unit the
    // `users.session_floor` column keeps (the callers hand seconds).
    let floor_ms = floor.saturating_mul(1000);
    self.inner.store.set_session_floor(user.id, floor_ms).await?;
    self.inner.kernel.registry().raise_session_floor(&user.username, floor_ms);
    self.inner.kernel.close_password(&user.username);
    Ok(())
  }

  /// Issue a one-time email token (SPEC §9.1): 32 random bytes, valid 30
  /// minutes, single use. The link carries the token as 64 hex characters;
  /// only its SHA-256 is stored. Returns the token for the link.
  pub async fn issue_email_token(&self, user_id: i64, purpose: EmailPurpose) -> Result<Secret, AuthError>
    {
    self.issue_email_token_for(user_id, purpose, None, EMAIL_TOKEN_TTL_MS).await
    }

  /// The same, for a token that names something beyond the account and may
  /// live longer: a `PushTarget` token carries the registration id it
  /// confirms and is valid 24 hours (SPEC §25 decision 21).
  pub async fn issue_email_token_for(&self, user_id: i64, purpose: EmailPurpose, target_id: Option<i64>, ttl_ms: i64) -> Result<Secret, AuthError>
    {
    let raw = random_bytes(32);
    let now = unix_ms();
    self.inner.store.create_email_token(&NewEmailToken
      {
      user_id,
      purpose,
      target_id,
      token_hash: sha256(&raw).to_vec(),
      created_at: now,
      expires_at: now + ttl_ms,
      })
      .await?;
    Ok(Secret::new(hex(&raw)))
    }

  /// SPEC §25 decision 21: the 32-byte, 24-hour confirmation token of an
  /// email notification target, stored as SHA-256 with the target id.
  pub async fn issue_push_target_token(&self, user_id: i64, target_id: i64) -> Result<Secret, AuthError>
    {
    self.issue_email_token_for(user_id, EmailPurpose::PushTarget, Some(target_id), 24 * 60 * 60 * 1000).await
    }

  /// Consume an email token. Unknown, used, expired, malformed, and
  /// wrong-purpose tokens all answer `Err`; callers map them to the same
  /// problem answer so a token cannot be probed.
  pub async fn take_email_token(&self, token: &str, purpose: EmailPurpose) -> Result<EmailToken, AuthError>
    {
    let raw = unhex(token).ok_or_else(|| AuthError::Invalid("token".to_string()))?;
    let taken = self.inner.store.take_email_token(&sha256(&raw), unix_ms()).await?;
    if taken.purpose != purpose
      {
      return Err(AuthError::Invalid("token".to_string()));
      }
    Ok(taken)
    }

  /// Review S2: the checks of `take_email_token` without spending the token,
  /// so the new password can be validated against the policy first. Unknown,
  /// used, expired, malformed, and wrong-purpose tokens all answer `Err`.
  pub async fn peek_email_token(&self, token: &str, purpose: EmailPurpose) -> Result<EmailToken, AuthError>
    {
    let raw = unhex(token).ok_or_else(|| AuthError::Invalid("token".to_string()))?;
    let peeked = self.inner.store.peek_email_token(&sha256(&raw), unix_ms()).await?;
    if peeked.purpose != purpose
      {
      return Err(AuthError::Invalid("token".to_string()));
      }
    Ok(peeked)
    }

  /// Round s3h: the purpose of a live token without spending it.
  /// `auth.verifyEmail` honours both verification and email-change tokens;
  /// peeking lets it spend only the family it is about to honour, so a
  /// wrong-family token is never burnt. Unknown, used, expired, and
  /// malformed tokens all answer `Err`.
  pub async fn peek_email_token_purpose(&self, token: &str) -> Result<EmailPurpose, AuthError>
    {
    let raw = unhex(token).ok_or_else(|| AuthError::Invalid("token".to_string()))?;
    let peeked = self.inner.store.peek_email_token(&sha256(&raw), unix_ms()).await?;
    Ok(peeked.purpose)
    }

  /// Review S2 / SPEC §9.1: confirm a password reset. The new password is
  /// checked against the policy first; the link is then spent in the same
  /// store call that writes the hash, and sessions and refresh families are
  /// revoked exactly as `set_password` does.
  pub async fn confirm_password_reset(&self, user: &User, new_password: &str, token: &str, floor: i64) -> Result<(), AuthError>
    {
    if !password_ok(new_password, &user.username)
      {
      return Err(AuthError::Invalid("password".to_string()));
      }
    let raw = unhex(token).ok_or_else(|| AuthError::Invalid("token".to_string()))?;
    let password = new_password.to_string();
    let hasher = self.inner.hasher.clone();
    let hash = self.inner.hasher.run(move || hasher.hash(&password)).await??;
    self.inner.kernel.registry().set_password_with_token(user.id, &hash, &sha256(&raw), unix_ms()).await?;
    self.inner.devices.invalidate(&format!("user:{}", user.id));
    self.revoke_sessions(user.id, &user.username, None).await?;
    // Review 4, F10: a password reset also deletes the user's legacy tokens.
    // An API key is a distinct credential the owner chose to keep, so a
    // modern key survives. The live JWT dies by the session floor below,
    // within the 15 minutes SPEC §9.2 already names.
    self.revoke_legacy_tokens(user.id).await?;
    // SPEC §9.2 (D16): the reset sets the same persisted floor a password
    // change does, so a token minted before it dies across a restart too.
    // Milliseconds, the unit the column and the registry cache keep.
    let floor_ms = floor.saturating_mul(1000);
    self.inner.store.set_session_floor(user.id, floor_ms).await?;
    self.inner.kernel.registry().raise_session_floor(&user.username, floor_ms);
    self.inner.kernel.close_password(&user.username);
    Ok(())
    }

  /// SPEC §9.2: start enrolment. A pending secret, encrypted at rest with
  /// the data key, returned once as base32 with its `otpauth://` URI. A
  /// pending secret is replaced; an enabled one answers `TotpConflict`.
  pub async fn totp_setup(&self, user_id: i64, username: &str, issuer: &str) -> Result<TotpSetupOut, AuthError>
    {
    if let Ok(row) = self.inner.store.get_totp(user_id).await
      && row.enabled
      {
      return Err(AuthError::TotpConflict);
      }
    let raw = totp::new_secret();
    let (nonce, ciphertext) = self.inner.cipher.seal(&totp_aad(user_id), &raw)?;
    let secret = totp::secret_base32(&raw)?;
    let uri = totp::otpauth_uri(&raw, username, issuer)?;
    self.inner.store.upsert_totp(&Totp
      {
      user_id,
      secret_nonce: nonce.to_vec(),
      secret_ciphertext: ciphertext,
      enabled: false,
      enabled_at: None,
      last_step: None,
      recovery_hashes: Vec::new(),
      recovery_used: 0,
      })
      .await?;
    Ok(TotpSetupOut
      {
      secret: Secret::new(secret),
      otpauth_uri: uri,
      })
    }

  /// SPEC §9.2: confirm enrolment with one code. Enables TOTP and mints the
  /// eight recovery codes, returned once. Review S14: the matched enrolment
  /// step is stored as `last_step`, so the enrolment code cannot sign in
  /// afterwards, and the enable is one conditional UPDATE (`WHERE enabled =
  /// 0`), so two concurrent confirms cannot both succeed — the loser
  /// answers `TotpConflict`, the same 409 an already-enabled confirm
  /// answers. Nothing pending, or already enabled, answers `TotpConflict`;
  /// a wrong code, `TotpInvalid`.
  pub async fn totp_confirm(&self, user_id: i64, code: &str) -> Result<Vec<String>, AuthError>
    {
    let row = match self.inner.store.get_totp(user_id).await
      {
      Ok(row) if !row.enabled => row,
      Ok(_) => return Err(AuthError::TotpConflict),
      Err(ovms_store::StoreError::NotFound) => return Err(AuthError::TotpConflict),
      Err(err) => return Err(err.into()),
      };
    let secret = self.totp_plain_secret(&row)?;
    let step = match totp::check_code(&secret, code, unix_secs())
      {
      Some(step) => step,
      None => return Err(AuthError::TotpInvalid),
      };
    let codes = totp::new_recovery_codes();
    // SPEC §9.2 (D17): a new code is stored as an HMAC keyed with the data
    // key, in the same column the old SHA-256 codes use.
    let key = self.inner.cipher.bytes();
    let hashes: Vec<u8> = codes.iter().flat_map(|code| totp::recovery_hmac(code, key)).collect();
    // Review S14: the enrolment step is spent with the enable, in one
    // conditional UPDATE. Another confirm that won the row in between
    // means this enrolment is already enabled.
    if !self.inner.store
      .enable_totp(user_id, unix_ms(), step as i64, &hashes, &row.secret_nonce, &row.secret_ciphertext)
      .await?
      {
      return Err(AuthError::TotpConflict);
      }
    Ok(codes)
    }

  /// SPEC §9.2: disable. Verifies a current TOTP code or an unused recovery
  /// code, then deletes the secret and the codes. With no enabled factor, or
  /// a wrong code, every answer is `TotpInvalid`, so the state cannot be
  /// probed. The row goes away, so neither code is consumed.
  pub async fn totp_disable(&self, user_id: i64, code: &str) -> Result<(), AuthError>
    {
    let row = match self.inner.store.get_totp(user_id).await
      {
      Ok(row) if row.enabled => row,
      Ok(_) | Err(ovms_store::StoreError::NotFound) => return Err(AuthError::TotpInvalid),
      Err(err) => return Err(err.into()),
      };
    if totp::is_six_digits(code)
      {
      let secret = self.totp_plain_secret(&row)?;
      if totp::check_code(&secret, code, unix_secs()).is_none()
        {
        return Err(AuthError::TotpInvalid);
        }
      }
    else if self.recovery_slot(&row, code).is_none()
      {
      return Err(AuthError::TotpInvalid);
      }
    self.inner.store.delete_totp(user_id).await?;
    Ok(())
    }

  /// SPEC §9.2: the login second factor, web and v2 logins only. No code,
  /// `TotpRequired`; wrong, replayed, or malformed, `TotpInvalid`. A TOTP
  /// step is accepted once — the claim in the store is atomic, so two
  /// concurrent logins cannot both spend it — and a recovery code is spent.
  ///
  /// SPEC §9.2 (D17): after `totp_failures_per_day` wrong codes in one UTC
  /// day the account locks for one hour and answers `RateLimited`. A correct
  /// code clears the day's count. The caller learns whether the lock began
  /// with this call, so the owner is mailed once per lock. The `bool` is
  /// unused; callers read `totp_lock_fresh` instead, so the signature stays
  /// `Result<(), AuthError>`.
  pub async fn totp_login_check(&self, user_id: i64, code: Option<&str>) -> Result<(), AuthError>
    {
    let row = match self.inner.store.get_totp(user_id).await
      {
      Ok(row) if row.enabled => row,
      Ok(_) | Err(ovms_store::StoreError::NotFound) => return Ok(()),
      Err(err) => return Err(err.into()),
      };
    if let Some(retry) = self.totp_locked(user_id)
      {
      return Err(AuthError::RateLimited { retry_after: retry });
      }
    let Some(code) = code
    else
      {
      return Err(AuthError::TotpRequired);
      };
    if totp::is_six_digits(code)
      {
      let secret = self.totp_plain_secret(&row)?;
      let step = totp::check_code(&secret, code, unix_secs()).ok_or_else(|| self.totp_wrong(user_id))?;
      if !self.inner.store.accept_totp_step(user_id, step as i64).await?
        {
        // SPEC §25 decision 19 (G1): the code was right but spent in its
        // step — replayed, not wrong. A recovery code that was already
        // used stays `TotpInvalid`, as it is wrong.
        return Err(AuthError::TotpReplayed);
        }
      }
    else
      {
      match self.recovery_slot(&row, code)
        {
        Some(index) =>
          {
          if !self.inner.store.claim_recovery(user_id, 1_i64 << index).await?
            {
            return Err(self.totp_wrong(user_id));
            }
          }
        None => return Err(self.totp_wrong(user_id)),
        }
      }
    self.totp_clear(user_id);
    Ok(())
    }

  /// SPEC §9.2 (D17): the remaining lock, if the account is locked now.
  fn totp_locked(&self, user_id: i64) -> Option<std::time::Duration>
    {
    let now = std::time::Instant::now();
    let map = self.inner.totp_failures.lock();
    let entry = map.get(&user_id)?;
    let until = entry.locked_until?;
    if until <= now
      {
      return None;
      }
    Some(until.saturating_duration_since(now))
    }

  /// SPEC §9.2 (D17): one wrong code. At the day's budget the account locks
  /// for one hour. The error is `RateLimited` when the lock began with this
  /// call, `TotpInvalid` otherwise. The returned error's `RateLimited`
  /// variant carries `retry_after` of one hour; the caller distinguishes a
  /// fresh lock by `totp_lock_fresh`. A budget of `0` disables the lock,
  /// as `[limits] totp_failures_per_day` documents.
  fn totp_wrong(&self, user_id: i64) -> AuthError
    {
    let limit = *self.inner.totp_failures_per_day.load_full();
    if limit == 0
      {
      return AuthError::TotpInvalid;
      }
    let day = unix_ms() / (24 * 60 * 60 * 1000);
    let mut map = self.inner.totp_failures.lock();
    let entry = map.entry(user_id).or_insert(TotpFailures
      {
      day,
      count: 0,
      locked_until: None,
      mailed: false,
      });
    if entry.day != day
      {
      entry.day = day;
      entry.count = 0;
      entry.locked_until = None;
      entry.mailed = false;
      }
    entry.count = entry.count.saturating_add(1);
    if entry.count >= limit
      {
      entry.locked_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(3600));
      AuthError::RateLimited { retry_after: std::time::Duration::from_secs(3600) }
      }
    else
      {
      AuthError::TotpInvalid
      }
    }

  /// SPEC §9.2 (D17): a correct code clears the day's count, so the next
  /// wrong code starts again from one.
  fn totp_clear(&self, user_id: i64)
    {
    self.inner.totp_failures.lock().remove(&user_id);
    }

  /// SPEC §9.2 (D17): `true` once per lock, the first time the caller asks
  /// after the lock began. The owner is mailed on that one call.
  pub fn totp_lock_fresh(&self, user_id: i64) -> bool
    {
    let mut map = self.inner.totp_failures.lock();
    let Some(entry) = map.get_mut(&user_id)
    else
      {
      return false;
      };
    if entry.locked_until.is_none() || entry.mailed
      {
      return false;
      }
    entry.mailed = true;
    true
    }

  /// SPEC §9.2: the status for `me.totp.get`. Never carries the secret.
  pub async fn totp_status(&self, user_id: i64) -> Result<TotpStatus, AuthError>
    {
    match self.inner.store.get_totp(user_id).await
      {
      Ok(row) if row.enabled => Ok(TotpStatus
        {
        enabled: true,
        recovery_codes_remaining: totp::RECOVERY_COUNT.saturating_sub(row.recovery_used.count_ones() as usize) as u64,
        enabled_at: row.enabled_at,
        }),
      Ok(_) | Err(ovms_store::StoreError::NotFound) => Ok(TotpStatus
        {
        enabled: false,
        recovery_codes_remaining: 0,
        enabled_at: None,
        }),
      Err(err) => Err(err.into()),
      }
    }

  /// The decrypted secret of a stored row, bound to its account by the AAD.
  fn totp_plain_secret(&self, row: &Totp) -> Result<Zeroizing<Vec<u8>>, AuthError>
    {
    self.inner.cipher.open(&totp_aad(row.user_id), &row.secret_nonce, &row.secret_ciphertext)
    }

  /// The slot of an unused recovery code that matches, or `None`. A code
  /// issued now is stored as an HMAC keyed with the data key (SPEC §9.2,
  /// D17); a code issued before that is stored as a plain SHA-256 and keeps
  /// verifying until the owner regenerates the set. Both comparisons are
  /// constant-time.
  fn recovery_slot(&self, row: &Totp, code: &str) -> Option<usize>
    {
    let hmac = totp::recovery_hmac(code, self.inner.cipher.bytes());
    let hash = totp::recovery_hash(code);
    (0..totp::RECOVERY_COUNT).find(|index|
      {
      row.recovery_hashes.get(index * totp::RECOVERY_HASH_LEN..(index + 1) * totp::RECOVERY_HASH_LEN).is_some_and(|slot| row.recovery_used & (1_i64 << *index) == 0 && (ct_eq(slot, &hmac) || ct_eq(slot, &hash)))
      })
    }

  /// SPEC §9.1/§9.2: (re)build the passkey relying party from the current
  /// configuration. Called at startup and on reload. Without a usable
  /// `http.public_url` the instance is `None` and every passkey operation
  /// answers `feature_disabled`; the server logs the one §9.1 WARN.
  pub fn configure_passkeys(&self, public_url: &str, public_name: &str)
    {
    *self.inner.passkeys.lock() = passkey::build_webauthn(public_url, public_name);
    }

  /// Whether passkeys are enabled: `http.public_url` set and a relying party
  /// built from it (SPEC §9.1, §9.2).
  pub fn passkeys_enabled(&self) -> bool
    {
    self.inner.passkeys.lock().is_some()
    }

  /// The relying party, or `Unavailable` when passkeys are disabled. The
  /// handlers check `passkeys_enabled` first, so this is only a race guard.
  fn passkey_instance(&self) -> Result<Webauthn, AuthError>
    {
    self
      .inner
      .passkeys
      .lock()
      .clone()
      .ok_or(AuthError::Unavailable)
    }

  /// SPEC §9.2: (re)build the OIDC provider set from the current
  /// configuration. Called at startup and on reload. Without a usable
  /// `http.public_url` the set is `None` and every OIDC operation answers
  /// `feature_disabled`; the server logs one WARN per disabled provider.
  pub fn configure_oidc(&self, public_url: &str, providers: Vec<oidc::OidcProviderConfig>)
    {
    *self.inner.oidc.lock() = if public_url.is_empty()
      {
      None
    }
    else
      {
      Some(oidc::OidcSet
        {
        public_url: public_url.to_string(),
        providers,
        })
      };
    }

  /// Whether OIDC sign-in is enabled: `http.public_url` set and a provider
  /// set built from it (SPEC §9.1, §9.2).
  pub fn oidc_enabled(&self) -> bool
    {
    self.inner.oidc.lock().is_some()
    }

  /// The configured provider names for `api.get`'s `auth.oidc`, sorted;
  /// empty when OIDC is off.
  pub fn oidc_provider_names(&self) -> Vec<String>
    {
    self.inner.oidc.lock().as_ref().map_or(Vec::new(), |set| set.names())
    }

  /// SPEC §9.1: a fresh CAPTCHA challenge. `Err(Full)` when the used set
  /// holds its bound of unexpired entries, so a new challenge could not be
  /// tracked; the caller answers `503 captcha_busy`.
  pub fn captcha_challenge(&self) -> Result<captcha::Challenge, captcha::CaptchaError>
    {
    let now = captcha::now_seconds();
    captcha::can_issue(&self.inner.captcha_used, now)?;
    captcha::create(&self.inner.captcha_key, *self.inner.captcha_cost.load_full(), now)
    }

  /// SPEC §9.1: check a solved payload. Any failure is `Invalid`, and the
  /// caller answers `400 captcha_invalid` with no detail about which step
  /// failed. A payload is accepted once.
  pub fn captcha_verify(&self, payload_b64: &str) -> Result<(), captcha::CaptchaError>
    {
    captcha::verify(&self.inner.captcha_key, &self.inner.captcha_used, payload_b64, captcha::now_seconds())
    }

  /// The used-challenge set. Tests read its size; production never needs it.
  pub fn captcha_used(&self) -> &UsedSet
    {
    &self.inner.captcha_used
    }

  /// SPEC §9.1: (re)build the StopForumSpam check from the current
  /// configuration. Called at startup and on reload. `lookup_url` is the
  /// test override; an empty one uses the public endpoint.
  pub fn configure_stopforumspam(&self, config: StopForumSpamConfig)
    {
    self.inner.stopforumspam.set_config(config);
    }

  /// SPEC §9.1: look a new registration up. A hit on the source address or
  /// the email refuses it; a hit on the username alone never does. A timeout
  /// or an error lets it through. Disabled makes no request.
  pub async fn registration_allowed(&self, ip: &str, email: &str, username: &str) -> Result<(), stopforumspam::Verdict>
    {
    let verdict = self.inner.stopforumspam.check(&stopforumspam::Lookup
      {
      ip: ip.to_string(),
      email: email.to_string(),
      username: username.to_string(),
      }).await;
    match verdict
      {
      stopforumspam::Verdict::Clear => Ok(()),
      refused => Err(refused),
      }
    }

  /// SPEC §9.1, stage 6: report a deleted account as a spammer. Nothing calls
  /// this yet; the tests drive it against a mock.
  pub async fn report_spammer(&self, username: &str, address: &str, email: &str, evidence: &str) -> Result<(), String>
    {
    self.inner.stopforumspam.report(username, address, email, evidence).await
    }

  /// SPEC §9.2: `auth.oidc.start` — fetch the discovery document, build the
  /// authorize URL with the PKCE challenge, and store the ceremony behind
  /// the `state`. The handler sets the `state` cookie and redirects.
  pub async fn oidc_start(&self, provider_name: &str, return_to: &str) -> Result<oidc::OidcStartOut, AuthError>
    {
    let set = self.inner.oidc.lock().clone().ok_or(AuthError::Unavailable)?;
    let provider = set.get(provider_name).cloned().ok_or(AuthError::OidcNotFound)?;
    let (state, nonce, verifier, challenge) = oidc::fresh();
    let out = oidc::begin(&set, &provider, &state, &nonce, &verifier, &challenge).await?;
    self.inner.oidc_states.insert(
      state.clone(),
      oidc::Pending
        {
        provider: provider.name.clone(),
        nonce: out.nonce,
        verifier: out.verifier,
        return_to: return_to.to_string(),
        token_endpoint: out.token_endpoint,
        jwks_uri: out.jwks_uri,
        userinfo_endpoint: out.userinfo_endpoint,
        expires_at: unix_ms() + oidc::OIDC_STATE_TTL_MS,
        },
      unix_ms(),
      );
    Ok(oidc::OidcStartOut
      {
      state,
      authorize_url: out.authorize_url,
      })
    }

  /// SPEC §9.2: `auth.oidc.callback` — check the `state` against the cookie
  /// bound at start, take the ceremony (single-use), exchange the code with
  /// the PKCE verifier, and verify the ID token. Returns the verified
  /// profile the handler resolves against the accounts.
  pub async fn oidc_complete(&self, provider_name: &str, state_cookie: Option<&str>, state: &str, code: Option<&str>, error: Option<&str>) -> Result<oidc::OidcProfile, AuthError>
    {
    // The provider answered `error` instead of a code (access_denied &c.).
    if error.is_some()
      {
      return Err(AuthError::OidcFailed);
      }
    let set = self.inner.oidc.lock().clone().ok_or(AuthError::Unavailable)?;
    let provider = set.get(provider_name).cloned().ok_or(AuthError::OidcNotFound)?;
    // The `state` must come back through the cookie bound to the browser.
    let cookie_state = state_cookie.filter(|value| !value.is_empty()).ok_or(AuthError::OidcFailed)?;
    if cookie_state != state
      {
      return Err(AuthError::OidcFailed);
      }
    // Take the ceremony; an unknown, spent, expired, or other-provider
    // state is refused. `take` is single-use.
    let pending = self.inner.oidc_states.take(state, unix_ms()).ok_or(AuthError::OidcFailed)?;
    if pending.provider != provider_name
      {
      return Err(AuthError::OidcFailed);
      }
    let code = code.filter(|value| !value.is_empty()).ok_or(AuthError::OidcFailed)?;
    let client = oidc::client()?;
    oidc::complete(&client, &set, &provider, &pending, code).await
    }

  /// The WebAuthn user handle of an account (decision D3-7): random bytes,
  /// generated lazily at the first enrolment, stable afterwards. Stored raw
  /// in `users.webauthn_user_handle`; never logged, never in an account
  /// response. A concurrent first enrolment that wins the store race is
  /// re-read, never overwritten.
  async fn webauthn_handle(&self, user_id: i64) -> Result<Vec<u8>, AuthError>
    {
    for _ in 0..3
      {
      if let Some(handle) = self.inner.store.get_webauthn_handle(user_id).await?
        {
        return Ok(handle);
        }
      let handle = random_bytes(passkey::WEBAUTHN_HANDLE_LEN);
      if self.inner.store.set_webauthn_handle_if_absent(user_id, &handle).await?
        {
        return Ok(handle);
        }
      // Another enrolment won the race; the loop re-reads.
      }
    Err(AuthError::Unavailable)
    }

  /// SPEC §9.2: start a registration ceremony (`auth.passkey.options`,
  /// `purpose = "register"`). The account's existing credential ids are
  /// excluded, and the state is stored under a fresh `challenge_id` (five
  /// minutes, once).
  pub async fn passkey_begin_register(&self, user: &User) -> Result<(String, Value), AuthError>
    {
    let webauthn = self.passkey_instance()?;
    let handle = self.webauthn_handle(user.id).await?;
    let unique = Uuid::from_slice(&handle).map_err(|_|
      {
      tracing::error!(target: "auth", "the stored WebAuthn user handle is not 16 bytes");
      AuthError::Unavailable
      })?;
    let mut exclude = Vec::new();
    for row in self.inner.store.list_passkeys(user.id).await?
      {
      if let Ok(id) = passkey::cred_id(&row.id)
        {
        exclude.push(id);
        }
      }
    let (options, state) = webauthn
      .start_passkey_registration(
        unique,
        &user.username,
        &user.username,
        if exclude.is_empty()
          {
          None
          }
        else
          {
          Some(exclude)
          },
        )
      .map_err(|err|
        {
        tracing::error!(target: "auth", "passkey registration could not start: {err}");
        AuthError::Unavailable
        })?;
    let challenge_id = passkey::new_challenge_id();
    self
      .inner
      .passkey_challenges
      .insert(challenge_id.clone(), passkey::Ceremony::Register { user_id: user.id, state }, unix_ms());
    // Review Q-w3-1: the client must be told to create a discoverable
    // credential — webauthn-rs 0.6 hard-codes the opposite in the options
    // it generates, and the finish path ignores the flag, so the body is
    // corrected before it leaves the server.
    Ok((challenge_id, passkey::require_discoverable(&passkey::options_json(&options)?)?))
    }

  /// SPEC §9.2: complete a registration ceremony (`me.passkeys.create`).
  /// The attestation is verified behind the hashing queue (SPEC §6) and the
  /// credential is stored in its serialised form; the public key never
  /// leaves the server. A credential id already stored answers
  /// `Store(Conflict)`.
  pub async fn passkey_finish_register(&self, user: &User, challenge_id: &str, credential: &Value, name: &str) -> Result<PasskeyView, AuthError>
    {
    let webauthn = self.passkey_instance()?;
    let ceremony = self.inner.passkey_challenges.take(challenge_id, unix_ms()).ok_or(AuthError::PasskeyInvalid)?;
    let passkey::Ceremony::Register { user_id, state } = ceremony else
      {
      return Err(AuthError::PasskeyInvalid);
      };
    if user_id != user.id
      {
      return Err(AuthError::PasskeyInvalid);
      }
    let reg: RegisterPublicKeyCredential = serde_json::from_value(credential.clone()).map_err(|_| AuthError::PasskeyInvalid)?;
    let passkey = match self.inner.hasher.run(move || webauthn.finish_passkey_registration(&reg, &state)).await
      {
      Ok(Ok(passkey)) => passkey,
      Ok(Err(err)) => return Err(passkey::verification_failed(err)),
      Err(err) => return Err(err),
      };
    let id = passkey::passkey_id(passkey.cred_id());
    if id.chars().count() > 512
      {
      return Err(AuthError::PasskeyInvalid);
      }
    let blob = passkey::encode_credential(&passkey)?;
    let row = self
      .inner
      .store
      .create_passkey(&NewPasskey
        {
        id,
        user_id: user.id,
        name: name.to_string(),
        credential: blob,
        counter: 0,
        created_at: unix_ms(),
        })
      .await?;
    Ok(PasskeyView
      {
      id: row.id,
      name: row.name,
      created_at: row.created_at,
      last_used_at: row.last_used_at,
      })
    }

  /// SPEC §9.2: start a sign-in ceremony (`auth.passkey.options`,
  /// `purpose = "authenticate"`). Review S3: the ceremony is always
  /// discoverable. `username` is accepted and ignored — looking the name up
  /// and listing its credential ids told a caller which accounts exist and
  /// leaked the credential ids. The user is resolved from the credential at
  /// verify time.
  pub async fn passkey_begin_authenticate(&self, _username: Option<&str>) -> Result<(String, Value), AuthError>
    {
    let webauthn = self.passkey_instance()?;
    let (options, state) = webauthn
      .start_discoverable_authentication()
      .map_err(|err|
        {
        tracing::error!(target: "auth", "passkey sign-in could not start: {err}");
        AuthError::Unavailable
        })?;
    let ceremony = passkey::Ceremony::Discoverable { state };
    let challenge_id = passkey::new_challenge_id();
    self
      .inner
      .passkey_challenges
      .insert(challenge_id.clone(), ceremony, unix_ms());
    Ok((challenge_id, passkey::options_json(&options)?))
    }

  /// SPEC §9.2: verify an assertion (`auth.passkey.verify`). The ceremony
  /// state is spent by the attempt; the user is resolved from the
  /// credential; a disabled account answers `Disabled` as at password
  /// login; the user handle the authenticator returned must be the
  /// account's; and the counter is ratcheted into the stored credential.
  /// A regressed counter refuses the sign-in and keeps the credential, so
  /// the genuine device — whose counter is ahead — still signs in while the
  /// copy is locked out.
  pub async fn passkey_finish_authenticate(&self, challenge_id: &str, credential: &Value) -> Result<User, AuthError>
    {
    let webauthn = self.passkey_instance()?;
    let ceremony = self.inner.passkey_challenges.take(challenge_id, unix_ms()).ok_or(AuthError::PasskeyInvalid)?;
    let reg: PublicKeyCredential = serde_json::from_value(credential.clone()).map_err(|_| AuthError::PasskeyInvalid)?;
    // The user handle the authenticator returned, taken before the
    // ceremony moves the response into the verification queue.
    let presented_handle = reg.get_user_unique_id().map(<[u8]>::to_vec);
    let result = match ceremony
      {
      passkey::Ceremony::Register { .. } => return Err(AuthError::PasskeyInvalid),
      passkey::Ceremony::Discoverable { state } =>
        {
        let row = self
          .inner
          .store
          .get_passkey(&passkey::passkey_id(reg.get_credential_id()))
          .await
          .map_err(|_| AuthError::PasskeyInvalid)?;
        let stored = passkey::decode_credential(&row.credential)?;
        match self.inner.hasher.run(move || webauthn.finish_discoverable_authentication_v2(&reg, state, stored)).await
          {
          Ok(Ok(result)) => result,
          Ok(Err(err)) => return Err(passkey::verification_failed(err)),
          Err(err) => return Err(err),
          }
        }
      };
    let row = self
      .inner
      .store
      .get_passkey(&passkey::passkey_id(result.cred_id()))
      .await
      .map_err(|_| AuthError::PasskeyInvalid)?;
    let user = self.inner.store.get_user(row.user_id).await?;
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    if let Some(handle) = presented_handle.as_deref()
      {
      let stored = self.inner.store.get_webauthn_handle(user.id).await?;
      if stored.is_some_and(|stored| !ct_eq(handle, &stored))
        {
        return Err(AuthError::PasskeyInvalid);
        }
      }
    let mut passkey = passkey::decode_credential(&row.credential)?;
    let _ = passkey.update_credential(&result);
    let blob = passkey::encode_credential(&passkey)?;
    let counter = i64::from(result.counter()).max(row.counter);
    self.inner.store.touch_passkey(&row.id, unix_ms(), counter, &blob).await?;
    Ok(user)
    }

  /// SPEC §9.2: the account's passkeys as the contract exposes them.
  pub async fn passkey_list(&self, user_id: i64) -> Result<Vec<PasskeyView>, AuthError>
    {
    Ok(self
      .inner
      .store
      .list_passkeys(user_id)
      .await?
      .into_iter()
      .map(|row| PasskeyView
        {
        id: row.id,
        name: row.name,
        created_at: row.created_at,
        last_used_at: row.last_used_at,
        })
      .collect())
    }

  /// SPEC §9.2: remove one passkey. An unknown id, and another account's
  /// id, both answer `PasskeyNotFound` (404), so existence cannot be
  /// probed. The account's only credential is refused with
  /// `PasskeyLastCredential` (409 `last_credential`): a passkey can be the
  /// only credential an account has (SPEC §9.2), and removing it would lock
  /// the account out.
  pub async fn passkey_delete(&self, user_id: i64, passkey_id: &str) -> Result<(), AuthError>
    {
    let row = self.inner.store.get_passkey(passkey_id).await.map_err(|_| AuthError::PasskeyNotFound)?;
    if row.user_id != user_id
      {
      return Err(AuthError::PasskeyNotFound);
      }
    let user = self.inner.store.get_user(user_id).await?;
    let remaining = self.inner.store.list_passkeys(user_id).await?.len();
    if user.password_hash.is_none() && remaining <= 1
      {
      return Err(AuthError::PasskeyLastCredential);
      }
    self.inner.store.delete_passkey(passkey_id).await?;
    Ok(())
    }

  /// Admin disable: set the flag, then the sessions, keys and live
  /// connections of the account go (SPEC §8.4).
  pub async fn disable_user(&self, id: i64) -> Result<(), AuthError>
    {
    let user = self.inner.store.get_user(id).await?;
    let mut patch = user_patch(&user, user.password_hash.clone());
    patch.disabled = true;
    self.inner.kernel.registry().update_user(id, &patch).await?;
    self.revoke_user(id, &user.username).await?;
    self.inner.kernel.close_user(&user.username);
    Ok(())
    }

  /// SPEC §9.1: `user.delete` and `me.delete` share the one account-removal
  /// cascade in the core. `by` names the actor for the INFO line: the
  /// admin's name, or `self`. Review 2, R2-2: the device-cache entry is
  /// invalidated after the removal — keyed by user id, so an in-flight
  /// device login of the removed account can never re-warm an entry a
  /// re-created username would answer.
  pub async fn delete_user(&self, id: i64, by: &str) -> Result<(), AuthError>
    {
    let user = self.inner.store.get_user(id).await?;
    self.inner.kernel.remove_user(&user.username, by).await?;
    self.inner.devices.invalidate(&format!("user:{}", id));
    Ok(())
    }

  /// Write the batched API-key `last_used` stamps to the store; the
  /// periodic task calls this.
  pub async fn flush_key_usage(&self)
    {
    let pending: Vec<(String, i64)> = self.inner.key_used.lock().drain().collect();
    for (id, at) in pending
      {
      if let Err(err) = self.inner.store.touch_api_key(&id, at).await
        {
        tracing::warn!(target: "auth", "api key last-used update failed: {err}");
        }
      }
    }

  /// The bootstrap admin (SPEC §9.1): created once on an empty store with a
  /// random password, which is written once to the initial-password file.
  async fn ensure_admin(&self) -> Result<(), AuthError>
    {
    if !self.inner.store.list_users().await?.is_empty()
      {
      return Ok(());
      }
    let mut password = random_text(20);
    if !password_ok(&password, "admin")
      {
      password = format!("{password}x");
      }
    let hasher = self.inner.hasher.clone();
    let to_hash = password.clone();
    let hash = self.inner.hasher.run(move || hasher.hash(&to_hash)).await??;
    self.inner.kernel.registry().create_user(&NewUser
      {
      username: "admin".to_string(),
      email: None,
      email_verified: false,
      password_hash: Some(hash),
      must_change_password: true,
      disabled: false,
      is_admin: true,
      // The bootstrap admin is not self-registered, so the purge never
      // touches it, and it has no registration address.
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await?;
    write_initial_password(&self.inner.initial_password, &password)?;
    Ok(())
    }

  /// Review S1: whether the account has TOTP enabled, for deferring the
  /// login-throttle success of an interactive sign-in until the second
  /// factor passes. A store error answers `false`: `totp_login_check`
  /// checks the second factor either way.
  async fn totp_pending(&self, user_id: i64) -> bool
    {
    matches!(self.inner.store.get_totp(user_id).await, Ok(row) if row.enabled)
    }

  /// The common success of a password login: warm the device cache (device
  /// logins only, and only while the account checked is still the live
  /// incarnation), and clear the throttle unless the second factor is
  /// still pending.
  fn accept_user(&self, user: &User, secret: &str, source_ip: &str, interactive: bool, defer_success: bool) -> Result<Caller, AuthError>
    {
    if !interactive
      {
      // Review 2, R2-2: the device cache is keyed by user id, and an entry
      // is written only while the account the check ran against is still
      // the live one — same id and same creation. A login that was in
      // flight when the account was deleted (its Argon2 verify takes tens
      // of milliseconds) must not re-warm an entry after the removal:
      // SQLite hands a deleted row's id to a re-created username, and the
      // old password would answer the new account for the rest of the TTL.
      let live = self.inner.kernel.registry().user(&user.username);
      let same_incarnation = live.is_some_and(|live| live.id == user.id && live.created_at == user.created_at);
      if same_incarnation
        {
        self.inner.devices.put(&format!("user:{}", user.id), secret);
        }
      }
    if !defer_success
      {
      self.inner.throttle.success(&user.username, source_ip, NameKind::User);
      }
    Ok(caller_user(user, &format!("password:{}", user.id), interactive))
    }

  /// Review S1: record the login-throttle success for an interactive sign-in
  /// whose second factor has now passed. `authenticate_account` defers the
  /// success while the account's TOTP is pending.
  pub fn note_login_success(&self, username: &str, source_ip: &str)
    {
    self.inner.throttle.success(username, source_ip, NameKind::User);
    }

  /// Review 4, F2: the shared per-account login throttle, for a password
  /// check that does not go through `authenticate_account`. HTTP v1 is one.
  /// `check` refuses a slowed account; `fail` records a wrong password;
  /// `success` clears the account, the same three calls v2 makes. The v1
  /// per-address gate is separate and stays where it is.
  pub fn login_throttle_check(&self, username: &str, source_ip: &str) -> Result<(), AuthError>
    {
    self.inner.throttle.check(username, source_ip, false, NameKind::User)
    }

  /// Record a failed v1 login against the shared per-account throttle.
  pub fn login_throttle_fail(&self, username: &str, source_ip: &str)
    {
    self.inner.throttle.fail(username, source_ip, false, NameKind::User);
    }

  /// Clear the shared per-account throttle after a successful v1 login.
  pub fn login_throttle_success(&self, username: &str, source_ip: &str)
    {
    self.inner.throttle.success(username, source_ip, NameKind::User);
    }

  /// SPEC §9.2, §30 D26: the v1 password check reads the same interactive
  /// budgets but spends no per-IP place on the check — a successful v1
  /// password check is not charged. A failure charges the bucket.
  pub fn login_throttle_check_uncharged(&self, username: &str, source_ip: &str) -> Result<(), AuthError>
    {
    self.inner.throttle.check_uncharged(username, source_ip, NameKind::User)
    }

  /// A failed v1 password check: record the failure and charge the per-IP
  /// bucket the uncharged check did not spend.
  pub fn login_throttle_fail_uncharged(&self, username: &str, source_ip: &str)
    {
    self.inner.throttle.fail_uncharged(username, source_ip, NameKind::User);
    }

  /// Write a password hash through the registry and drop the device-cache
  /// entry, so the old password stops answering at once.
  async fn store_password(&self, user: &User, hash: String, must_change: bool) -> Result<(), AuthError>
    {
    let mut patch = user_patch(user, Some(hash));
    patch.must_change_password = must_change;
    self.inner.kernel.registry().update_user(user.id, &patch).await?;
    self.inner.devices.invalidate(&format!("user:{}", user.id));
    Ok(())
    }

  /// SPEC §9.2, §30 D27 (EXT-3): HTTP v1 sends the account password on
  /// every request; a warm device-cache entry for the account answers it
  /// without an Argon2 verify. Keyed by user id (review 2, R2-2), never
  /// for a disabled account.
  pub fn cached_password(&self, user: &User, secret: &str) -> bool
    {
    !user.disabled && self.inner.devices.get(&format!("user:{}", user.id), secret)
    }

  /// SPEC §9.2, §30 D27: warm the device cache after a v1 password passed
  /// its Argon2 verify, only while the account checked is still the live
  /// one (same id and creation, review 2, R2-2), as the MP and MQTT paths do.
  pub fn remember_password(&self, user: &User, secret: &str)
    {
    let live = self.inner.kernel.registry().user(&user.username);
    if !user.disabled && live.is_some_and(|live| live.id == user.id && live.created_at == user.created_at)
      {
      self.inner.devices.put(&format!("user:{}", user.id), secret);
      }
    }

  /// SPEC §9.1 "Replacing a `$S$` hash" (review 2, R2-5, R2-6): the write of
  /// the hash a successful password check produced. The replacement is a
  /// compare-and-set on the password-hash column only — the write lands only
  /// while the stored hash still equals the `$S$` value that was checked, so
  /// a concurrent disable, demotion or password change is never overwritten.
  /// Zero rows changed, or a store error, is one WARN line and the login
  /// still succeeds; the next login tries again. The registry cache is
  /// refreshed from the store row, never from the stale in-memory copy.
  /// This is the one replacement path: v2 and the web UI, HTTP v1, MP
  /// `MP-A 1` and MQTT all end here.
  pub async fn replace_checked_hash(&self, user: &User, hash: String)
    {
    let pause = self.inner.rehash_pause.lock().clone();
    if let Some(pause) = pause
      {
      // The permit is taken before `arrived` is set, so the test's release
      // cannot be lost between the two lines.
      let wait = pause.release.notified();
      pause.arrived.store(true, Ordering::Release);
      wait.await;
      }
    let expected_old = user.password_hash.clone().unwrap_or_default();
    match self
      .inner
      .kernel
      .registry()
      .replace_password_hash(user.id, &expected_old, &hash, unix_ms())
      .await
      {
      Ok(Some(_)) =>
        {
        self.inner.devices.invalidate(&format!("user:{}", user.id));
        }
      Ok(None) =>
        {
        tracing::warn!(target: "auth", "password rehash skipped for user {}: the stored hash changed during the check", user.username);
        }
      Err(err) =>
        {
        tracing::warn!(target: "auth", "password rehash write failed for user {}; the next login tries again: {err}", user.username);
        }
      }
    }

  /// SPEC §9.2 (E1): at most `sessions_per_user` sign-in sessions (cookie
  /// sessions and refresh families together). Creating `adding` more drops the
  /// oldest until the count fits. `0` is no cap. The dropped rows are revoked
  /// the way `me.sessions.delete` revokes one.
  async fn enforce_session_cap(&self, user_id: i64, adding: usize) -> Result<(), AuthError>
    {
    let cap = *self.inner.sessions_per_user.load_full();
    if cap == 0
      {
      return Ok(());
      }
    let mut rows = self.inner.store.list_sessions_for_user(user_id).await?;
    let room = usize::try_from(cap).unwrap_or(usize::MAX);
    if rows.len().saturating_add(adding) <= room
      {
      return Ok(());
      }
    rows.sort_by_key(|row| row.last_used_at);
    let drop_count = rows.len().saturating_add(adding).saturating_sub(room);
    for row in rows.iter().take(drop_count)
      {
      self.drop_listed_session(user_id, row).await;
      }
    Ok(())
    }

  /// Revoke one listed session: a cookie row or a refresh family, the same
  /// effects as `me.sessions.delete`.
  async fn drop_listed_session(&self, user_id: i64, row: &ovms_store::UserSession)
    {
    if row.token
      {
      let family = row.id.strip_prefix("t_").unwrap_or(&row.id);
      self.revoke_family_access(family);
      let _ = self.inner.kernel.registry().revoke_refresh_family(family).await;
      }
    else if let Some(hex_hash) = row.id.strip_prefix("c_")
      && let Some(hash) = hex32(hex_hash)
      {
      self.inner.sessions.lock().remove(&hash);
      let _ = self.inner.kernel.revoke_session(&hash).await;
      }
    let _ = (user_id, row);
    }

  /// Revoke every sign-in session of an account except one optional cookie:
  /// rows deleted, cache entries dropped, refresh families revoked.
  async fn revoke_sessions(&self, id: i64, _username: &str, keep: Option<&[u8; 32]>) -> Result<(), AuthError>
    {
    self.inner.devices.invalidate(&format!("user:{}", id));
    // SPEC §9.2 (E1): the revoked sessions leave the cache too, so the next
    // request of a dropped cookie reads the store and finds nothing. The
    // kept cookie (the caller's own, on a password change) stays warm.
    self.inner.sessions.lock().retain(|hash, cached| cached.user_id != id || keep.is_some_and(|kept| kept == hash.as_slice()));
    let hashes = self.inner.store.delete_sessions_except(id, keep.map(|hash| hash.as_slice())).await?;
    for hash in hashes
      {
      let _ = self.inner.kernel.registry().delete_session(&hash).await;
      }
    let families = self.inner.store.list_user_families(id).await?;
    for family in families
      {
      // SPEC §9.2 (D16): the family's access tokens stop at once, not at
      // their expiry. The `sid` stays in the revocation set until the
      // longest access token has expired.
      self.revoke_family_access(&family);
      let _ = self.inner.kernel.registry().revoke_refresh_family(&family).await;
      }
    // SPEC §33.1: a password change or reset deletes every phone
    // registration of the user whose `sid` is not null. API-key rows stay.
    if let Err(err) = self.inner.store.delete_push_with_sid(id).await
      {
      tracing::warn!(target: "auth", "phone registration delete failed for the revoked sessions of user {id}: {err}");
      }
    Ok(())
    }

  /// Review 4, F10: legacy tokens only. A modern API key is left in place.
  async fn revoke_legacy_tokens(&self, id: i64) -> Result<(), AuthError>
    {
    let keys = self.inner.store.list_api_keys(id).await?;
    for key in keys
      {
      if key.format == KeyFormat::Legacy
        {
        let _ = self.inner.kernel.registry().delete_api_key(&key.id).await;
        }
      }
    Ok(())
    }

  /// Revoke every session, refresh family and API key of an account, before
  /// its removal.
  async fn revoke_user(&self, id: i64, username: &str) -> Result<(), AuthError>
    {
    self.revoke_sessions(id, username, None).await?;
    let keys = self.inner.store.list_api_keys(id).await?;
    for key in keys
      {
      let _ = self.inner.kernel.registry().delete_api_key(&key.id).await;
      }
    Ok(())
    }

  /// Resolve the vehicle and check the caller is its owner or an admin
  /// (SPEC §8.4).
  fn owner_or_admin_vehicle(&self, caller: &Caller, vehicle_id: &str) -> Result<ovms_core::CachedVehicle, AuthError>
    {
    let Some(cached) = self.inner.kernel.registry().vehicle(vehicle_id)
    else
      {
      return Err(AuthError::InvalidCredentials);
      };
    // SPEC §8.4: reveal, regenerate and set are the owner's or an admin's.
    // An API key needs `vehicle` (checked by `decide`), and an admin acting
    // on another user's vehicle also `admin`.
    crate::policy::owner_or_admin(caller, &cached.owner_username, true)?;
    Ok(cached)
    }

  /// Append the audit row of a vehicle password operation (SPEC §8.4).
  async fn audit(&self, vehicle_id: &str, caller: &Caller, interface: Interface, text: &str) -> Result<(), AuthError>
    {
    self.inner.store.append_audit(&ovms_store::NewAudit
      {
      created_at: unix_ms(),
      vehicle_id: vehicle_id.to_string(),
      username: caller.principal.username().map(str::to_string),
      interface: interface.as_str().to_string(),
      text: text.to_string(),
      code: None,
      params: None,
      result: None,
      output: None,
      command_id: None,
      }).await?;
    Ok(())
    }

  /// The caller an API-key row answers with: expiry checked, the admin
  /// scope kept only while the account is admin.
  async fn caller_key(&self, key: ovms_store::ApiKey) -> Result<Caller, AuthError>
    {
    if key.expires_at.is_some_and(|at| at <= unix_ms())
      {
      return Err(AuthError::InvalidCredentials);
      }
    self.inner.store_reads.fetch_add(1, Ordering::Relaxed);
    let user = self.inner.store.get_user(key.user_id).await?;
    if user.disabled
      {
      return Err(AuthError::Disabled);
      }
    let mut permissions = key.permissions;
    if !user.is_admin
      {
      permissions.retain(|item| item != "admin");
      }
    self.note_used(&key.id);
    Ok(Caller
      {
      principal: Principal::ApiKey
        {
        id: key.id.clone(),
        username: user.username,
        permissions: permissions.clone(),
        },
      credential_id: format!("apikey:{}", key.id),
      interactive: false,
      must_change_password: user.must_change_password,
      permissions,
      issued_at: None,
      auth_time: None,
      sid: None,
      })
    }

  /// Batch an API-key use for the next `flush_key_usage`. Bounded; at the
  /// cap the pending set is cleared whole rather than grown (SPEC §14).
  fn note_used(&self, id: &str)
    {
    let mut guard = self.inner.key_used.lock();
    if guard.len() >= KEY_USE_CAP && !guard.contains_key(id)
      {
      guard.clear();
      }
    guard.insert(id.to_string(), unix_ms());
    }
  }

impl std::fmt::Debug for Auth
  {
  /// Redacted: the service holds key material, so nothing is printed.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("Auth")
    }
  }

/// The scope of an access token minted from a refresh family: the admin
/// scope rides along only while the account is admin.
fn token_scope(user: &User) -> &'static str
  {
  if user.is_admin
    {
    "read command vehicle push admin"
    }
  else
    {
    "read command vehicle"
    }
  }

/// The caller of a password login: the admin scope only while the account
/// is admin, and no token claims.
fn caller_user(user: &User, credential_id: &str, interactive: bool) -> Caller
  {
  Caller
    {
    principal: Principal::User
      {
      username: user.username.clone(),
      },
    credential_id: credential_id.to_string(),
    interactive,
    must_change_password: user.must_change_password,
    permissions: if user.is_admin
      {
      vec!["admin".to_string()]
      }
    else
      {
      Vec::new()
      },
    issued_at: None,
    auth_time: None,
    sid: None,
    }
  }

/// A cached cookie session, taken from the store row at the moment it was read
/// (SPEC §9.2, E1). `last_written` starts at `now`, so the first request after
/// the read writes `last_used_at` only once the minute has passed.
fn cached_of(user: &User, session: &ovms_store::Session, now: i64) -> CachedSession
  {
  CachedSession
    {
    user_id: user.id,
    username: user.username.clone(),
    disabled: user.disabled,
    must_change_password: user.must_change_password,
    is_admin: user.is_admin,
    created_at: session.created_at,
    expires_at: session.expires_at,
    last_used_at: session.last_used_at,
    auth_time: session.auth_time,
    last_written: now,
    }
  }

/// The caller a warm cookie session answers with, the same shape
/// `caller_user` builds from the store row.
fn caller_cached_session(cached: &CachedSession, hash: &[u8; 32]) -> Caller
  {
  Caller
    {
    principal: Principal::User
      {
      username: cached.username.clone(),
      },
    credential_id: format!("session:{}", hex(hash)),
    interactive: true,
    must_change_password: cached.must_change_password,
    permissions: if cached.is_admin
      {
      vec!["admin".to_string()]
      }
    else
      {
      Vec::new()
      },
    issued_at: None,
    auth_time: cached.auth_time,
    sid: None,
    }
  }

/// The session row the callers of `open_session_row` read, rebuilt from the
/// cache. The address and agent are not held in the cache; nothing that reads
/// the returned row uses them.
fn session_of(cached: &CachedSession) -> ovms_store::Session
  {
  ovms_store::Session
    {
    id: 0,
    user_id: cached.user_id,
    created_at: cached.created_at,
    expires_at: cached.expires_at,
    last_used_at: cached.last_used_at,
    auth_time: cached.auth_time,
    client_address: String::new(),
    user_agent: String::new(),
    }
  }

/// The cache-hit login: the registry row stands in for the store row
/// (SPEC §6). It carries the same fields the caller needs.
fn caller_cached(cached: &ovms_core::CachedUser, credential_id: &str, interactive: bool) -> Caller
  {
  Caller
    {
    principal: Principal::User
      {
      username: cached.username.clone(),
      },
    credential_id: credential_id.to_string(),
    interactive,
    must_change_password: cached.must_change_password,
    permissions: if cached.is_admin
      {
      vec!["admin".to_string()]
      }
    else
      {
      Vec::new()
      },
    issued_at: None,
    auth_time: None,
    sid: None,
    }
  }

/// The update row that changes one field of a user while keeping the rest
/// of the stored row as it was read.
fn user_patch(user: &User, password_hash: Option<String>) -> UserUpdate
  {
  UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash,
    must_change_password: user.must_change_password,
    disabled: user.disabled,
    is_admin: user.is_admin,
    updated_at: unix_ms(),
    last_login_at: user.last_login_at,
    }
  }

/// Whether the interface is a vehicle- or module-facing one (MP, MP
/// WebSocket, MQTT); the others are interactive.
fn is_device(interface: Interface) -> bool
  {
  matches!(interface, Interface::Mp | Interface::MpWs | Interface::Mqtt)
  }

/// Cheap JWT shape check: `eyJ…` with two dots, so a JWT secret is never
/// tried as a password.
fn looks_like_jwt(secret: &str) -> bool
  {
  secret.starts_with("eyJ") && secret.bytes().filter(|byte| *byte == b'.').count() == 2
  }

/// Whether the key's permissions allow MQTT: modern `mqtt`, or legacy `v3`.
fn mqtt_permission(permissions: &[String]) -> bool
  {
  permissions.iter().any(|item| item == "mqtt" || item == "v3")
  }

/// Split `ovk_<id>_<secret>` into its id and secret, or `None` for
/// anything else.
pub fn parse_modern(token: &str) -> Option<(&str, &str)>
  {
  let rest = token.strip_prefix("ovk_")?;
  let (id, secret) = rest.split_once('_')?;
  if id.is_empty() || secret.is_empty()
    {
    return None;
    }
  Some((id, secret))
  }

/// Lowercase hex of a byte slice (session hashes, email tokens).
fn hex(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// The reverse of `hex` for the 32-byte email tokens: exactly 64 hex
/// characters, or `None`.
fn unhex(text: &str) -> Option<Vec<u8>>
  {
  if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
    return None;
    }
  (0..32).map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()).collect()
  }

const COOKIE_DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Which 24-hour bucket since the session's creation `at` falls in: the
/// once-a-day cookie reissue marker.
fn cookie_day(at: i64, created: i64) -> i64
  {
  at.saturating_sub(created) / COOKIE_DAY_MS
  }

#[cfg(test)]
mod cookie_tests
  {
  use super::
    {
    cookie_day,
    COOKIE_DAY_MS,
    };

  #[test]
  fn cookie_slides_on_the_next_day()
    {
    let created = 1_700_000_000_000;
    assert_eq!(cookie_day(created, created), 0);
    assert_eq!(cookie_day(created + COOKIE_DAY_MS - 1, created), cookie_day(created, created));
    assert!(cookie_day(created + COOKIE_DAY_MS, created) > cookie_day(created, created));
    }
  }
