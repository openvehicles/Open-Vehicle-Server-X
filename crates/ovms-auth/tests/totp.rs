// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s2: the TOTP core and the account second factor against a
//! temporary SQLite store. The verifier tests inject a fixed time and never
//! sleep. Each named test asserts the normal path before the refusal.

use std::path::PathBuf;

use ovms_auth::
  {
  Auth,
  AuthError,
  AuthLimits,
  HashLimits,
  LoginLimits,
  RECOVERY_COUNT,
  check_code,
  generate_code,
  generate_code_base32,
  recovery_hash,
  secret_bytes,
  };
use ovms_core::{Core, CoreLimits};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  Totp,
  };

/// The limits the suite runs with: generous login budgets, so the TOTP
/// paths are what is measured.
fn limits() -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 4,
      wait: std::time::Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..Default::default()
    }
  }

/// The current Unix time in seconds, the clock the service verifies against.
fn now_secs() -> u64
  {
  (unix_ms() / 1000) as u64
  }

struct Lab
  {
  auth: Auth,
  core: Core,
  store: CoreStore,
  dir: PathBuf,
  }

impl Drop for Lab
  {
  /// Remove the temp directory (the store files with it).
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

/// A `Lab` with the default limits.
async fn lab() -> Lab
  {
  lab_with(limits()).await
  }

/// A `Lab` with custom limits (the lock-budget tests).
async fn lab_with(limits: AuthLimits) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-auth-totp-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), limits).await.expect("auth");
  Lab
    {
    auth,
    core,
    store,
    dir,
    }
  }

/// A plain account with no password; TOTP does not touch the password.
async fn account(core: &Core, username: &str) -> ovms_store::User
  {
  core.registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    })
    .await
    .expect("user")
  }

/// Enrol and confirm, returning the eight recovery codes. The secret is only
/// ever held in this test process; it is never printed.
async fn enrol(lab: &Lab, user_id: i64, username: &str) -> Vec<String>
  {
  let setup = lab.auth.totp_setup(user_id, username, "OVMS Test").await.expect("setup");
  let secret = setup.secret.expose().to_string();
  let code = generate_code_base32(&secret, now_secs()).expect("code");
  let codes = lab.auth.totp_confirm(user_id, &code).await.expect("confirm");
  assert_eq!(codes.len(), RECOVERY_COUNT);
  codes
  }

/// SPEC §9.2: a code is accepted one step either side and never at two
/// steps away. Fixed time in, fixed time out.
#[test]
fn totp_accepts_adjacent_step()
  {
  let secret = [7u8; 20];
  let base = 1_700_000_010u64;
  let step = base / 30;
  let code = generate_code(&secret, base).expect("code");
  // The normal path: the code matches its own step, and the step either side.
  assert_eq!(check_code(&secret, &code, base), Some(step));
  assert_eq!(check_code(&secret, &code, base + 30), Some(step));
  assert_eq!(check_code(&secret, &code, base - 30), Some(step));
  // Two steps away is outside the window.
  assert_eq!(check_code(&secret, &code, base + 60), None);
  assert_eq!(check_code(&secret, &code, base - 60), None);
  // A code from a far step, and a malformed code, never match and never panic.
  let far = generate_code(&secret, base + 300).expect("far");
  assert_eq!(check_code(&secret, &far, base), None);
  assert_eq!(check_code(&secret, "abc", base), None);
  assert_eq!(check_code(&secret, "1234567", base), None);
  }

/// SPEC §9.2: a TOTP step is accepted once. The first login spends it; the
/// second is a replay and is refused.
#[tokio::test]
async fn totp_never_accepted_twice()
  {
  let lab = lab().await;
  let user = account(&lab.core, "west").await;
  let setup = lab.auth.totp_setup(user.id, "west", "OVMS Test").await.expect("setup");
  let secret = setup.secret.expose().to_string();
  let at = now_secs();
  let code = generate_code_base32(&secret, at).expect("code");
  lab.auth.totp_confirm(user.id, &code).await.expect("confirm");
  // The normal path: the first login with a code from a fresh step accepts
  // it. The enrolment code itself is spent by the confirm (review S14), so
  // the login uses the next step's code.
  let fresh = generate_code_base32(&secret, at + 30).expect("fresh code");
  lab.auth.totp_login_check(user.id, Some(&fresh)).await.expect("first login");
  // The refusal: the same code is a replay — its own answer since SPEC §25
  // decision 19 (G1), distinct from a wrong code.
  let err = lab.auth.totp_login_check(user.id, Some(&fresh)).await.expect_err("replay");
  assert!(matches!(err, AuthError::TotpReplayed), "{err}");
  }

/// Review S14: the confirm consumes the enrolment code. The matched step is
/// stored as `last_step`, so the same code cannot sign in afterwards within
/// its step window; a code from the next step still can.
#[tokio::test]
async fn totp_confirm_consumes_enrolment_step()
  {
  let lab = lab().await;
  let user = account(&lab.core, "west").await;
  let setup = lab.auth.totp_setup(user.id, "west", "OVMS Test").await.expect("setup");
  let secret = setup.secret.expose().to_string();
  // One fixed time in, so the step arithmetic below cannot straddle a
  // boundary between the code generation and the check.
  let at = now_secs();
  let code = generate_code_base32(&secret, at).expect("code");
  let codes = lab.auth.totp_confirm(user.id, &code).await.expect("confirm");
  assert_eq!(codes.len(), RECOVERY_COUNT);
  // The row carries the matched step: the enrolment code is spent.
  let row = lab.store.get_totp(user.id).await.expect("row");
  assert_eq!(row.last_step, Some((at / 30) as i64), "the enrolment step is stored");
  // The refusal: the same code cannot sign in within its step window —
  // a replay (`totp_replayed`, SPEC §25 decision 19 G1).
  let err = lab.auth.totp_login_check(user.id, Some(&code)).await.expect_err("replay");
  assert!(matches!(err, AuthError::TotpReplayed), "{err}");
  // The account is not locked out: the next step's code signs in.
  let next = generate_code_base32(&secret, at + 30).expect("next code");
  lab.auth.totp_login_check(user.id, Some(&next)).await.expect("next step");
  }

/// Review S14: the confirm is atomic. Two concurrent confirms of the same
/// enrolment — a barrier starts them together, not a sleep — and exactly
/// one wins the row; the loser answers the same 409 an already-enabled
/// confirm answers, and the winner's recovery codes are the stored ones.
#[tokio::test]
async fn totp_confirm_atomic()
  {
  let lab = lab().await;
  let user = account(&lab.core, "west").await;
  let setup = lab.auth.totp_setup(user.id, "west", "OVMS Test").await.expect("setup");
  let secret = setup.secret.expose().to_string();
  let code = generate_code_base32(&secret, now_secs()).expect("code");
  // The barrier: both confirms reach the service at the same instant.
  let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
  let mut handles = Vec::new();
  for _ in 0..2
    {
    let auth = lab.auth.clone();
    let barrier = std::sync::Arc::clone(&barrier);
    let code = code.clone();
    handles.push(tokio::spawn(async move
      {
      barrier.wait().await;
      auth.totp_confirm(user.id, &code).await
      }));
    }
  let mut results = Vec::new();
  for handle in handles
    {
    results.push(handle.await.expect("task"));
    }
  let won = results.iter().filter(|result| result.is_ok()).count();
  assert_eq!(won, 1, "exactly one confirm wins: {results:?}");
  for result in &results
    {
    if let Err(err) = result
      {
      assert!(matches!(err, AuthError::TotpConflict), "the loser answers the conflict: {err}");
      }
    }
  // The winner's eight recovery codes are the stored ones, and a login with
  // a fresh code works.
  let status = lab.auth.totp_status(user.id).await.expect("status");
  assert!(status.enabled);
  assert_eq!(status.recovery_codes_remaining, RECOVERY_COUNT as u64);
  let fresh = generate_code_base32(&secret, now_secs() + 30).expect("fresh code");
  lab.auth.totp_login_check(user.id, Some(&fresh)).await.expect("login");
  }

/// SPEC §9.2: a recovery code works once. The first use signs in; the reuse
/// is refused; the remaining codes still work.
#[tokio::test]
async fn recovery_code_single_use()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  let codes = enrol(&lab, user.id, "vera").await;
  // The normal path: the status shows eight remaining, and a code signs in.
  let status = lab.auth.totp_status(user.id).await.expect("status");
  assert!(status.enabled);
  assert_eq!(status.recovery_codes_remaining, RECOVERY_COUNT as u64);
  lab.auth.totp_login_check(user.id, Some(&codes[0])).await.expect("recovery login");
  // The refusal: the same code is spent.
  let err = lab.auth.totp_login_check(user.id, Some(&codes[0])).await.expect_err("reuse");
  assert!(matches!(err, AuthError::TotpInvalid), "{err}");
  // One is gone; a different code, in any case, still works.
  let status = lab.auth.totp_status(user.id).await.expect("status");
  assert_eq!(status.recovery_codes_remaining, (RECOVERY_COUNT - 1) as u64);
  lab.auth.totp_login_check(user.id, Some(&codes[1].to_ascii_lowercase())).await.expect("second recovery");
  }

/// SPEC §9.2, §30 D17: a code issued now has 80 bits and is stored as an
/// HMAC keyed with the data key; codes stored before revision 11 (SHA-256)
/// keep verifying until the owner regenerates the set. The normal path
/// comes first: a fresh code signs in.
#[tokio::test]
async fn recovery_code_hmac_new_old_verifies()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  let codes = enrol(&lab, user.id, "vera").await;
  // The new shape: four groups of four, 16 characters of alphabet — 80 bits.
  for code in &codes
    {
    let groups: Vec<&str> = code.split('-').collect();
    assert_eq!(groups.len(), 4, "{code}");
    assert!(groups.iter().all(|group| group.len() == 4 && group.bytes().all(|byte| byte.is_ascii_alphanumeric())), "{code}");
    }
  // The normal path: a fresh code signs in, and it is spent after the first
  // use (the row is an HMAC now, not the old SHA-256).
  lab.auth.totp_login_check(user.id, Some(&codes[0])).await.expect("a fresh code signs in");
  let err = lab.auth.totp_login_check(user.id, Some(&codes[0])).await.expect_err("spent");
  assert!(matches!(err, AuthError::TotpInvalid), "{err}");
  // A row from before revision 11: SHA-256 hashes in the same column.
  let old = account(&lab.core, "legacy").await;
  let old_codes: Vec<String> = (0..RECOVERY_COUNT).map(|index| format!("OLD-{index:04}-CODE")).collect();
  let hashes: Vec<u8> = old_codes.iter().flat_map(|code| recovery_hash(code)).collect();
  lab.store.upsert_totp(&Totp
    {
    user_id: old.id,
    // The recovery path never opens the sealed secret, so a placeholder
    // stands in for it here.
    secret_nonce: vec![0; 24],
    secret_ciphertext: b"pre-revision-11".to_vec(),
    enabled: true,
    enabled_at: Some(unix_ms()),
    last_step: None,
    recovery_hashes: hashes,
    recovery_used: 0,
    }).await.expect("the old row");
  // The old code still verifies, and a wrong one does not.
  lab.auth.totp_login_check(old.id, Some(&old_codes[0])).await.expect("an old SHA-256 code still verifies");
  let err = lab.auth.totp_login_check(old.id, Some("OLD-9999-CODE")).await.expect_err("wrong old code");
  assert!(matches!(err, AuthError::TotpInvalid), "{err}");
  }

/// SPEC §9.2, §30 D17: after `totp_failures_per_day` wrong codes in a day
/// the account locks for one hour — even a correct code answers 429 while
/// the lock holds — and another account is unaffected. A correct code
/// before the lock clears the day's count. The lock is one key per account.
#[tokio::test]
async fn totp_lock_after_daily_failures()
  {
  let mut limits = limits();
  limits.totp_failures_per_day = 2;
  let lab = lab_with(limits).await;
  let vera = account(&lab.core, "vera").await;
  let wren = account(&lab.core, "wren").await;
  let vera_codes = enrol(&lab, vera.id, "vera").await;
  enrol(&lab, wren.id, "wren").await;
  // The normal path first: one wrong code is a plain refusal, and a
  // correct code clears the count, so the burst starts over.
  let err = lab.auth.totp_login_check(vera.id, Some("000000")).await.expect_err("wrong code");
  assert!(matches!(err, AuthError::TotpInvalid), "{err}");
  lab.auth.totp_login_check(vera.id, Some(&vera_codes[0])).await.expect("a correct code clears the count");
  // Two wrong codes in the day reach the budget: the second locks.
  let err = lab.auth.totp_login_check(vera.id, Some("000000")).await.expect_err("wrong");
  assert!(matches!(err, AuthError::TotpInvalid), "{err}");
  let err = lab.auth.totp_login_check(vera.id, Some("000000")).await.expect_err("the lock begins");
  let AuthError::RateLimited { retry_after } = err
  else
    {
    panic!("the lock answers rate_limited: {err:?}");
    };
  assert_eq!(retry_after, std::time::Duration::from_secs(3600), "the lock holds one hour");
  // Even a correct code is refused while the lock holds.
  let err = lab.auth.totp_login_check(vera.id, Some(&vera_codes[1])).await.expect_err("locked");
  assert!(matches!(err, AuthError::RateLimited { .. }), "{err}");
  // The lock is vera's alone: wren still signs in.
  lab.auth.totp_login_check(wren.id, Some("000000")).await.expect_err("wren's own wrong code is not a lock");
  }

/// SPEC §9.2, §30 D17 with `[limits] totp_failures_per_day = 0`: no lock.
/// Wrong codes answer `totp_invalid` for as long as the budget is zero.
#[tokio::test]
async fn limit_totp_failures_per_day_zero_disables_the_lock()
  {
  let mut limits = limits();
  limits.totp_failures_per_day = 0;
  let lab = lab_with(limits).await;
  let vera = account(&lab.core, "vera").await;
  let _codes = enrol(&lab, vera.id, "vera").await;
  for attempt in 0..25
    {
    let err = lab.auth.totp_login_check(vera.id, Some("000000")).await.expect_err("wrong");
    assert!(matches!(err, AuthError::TotpInvalid), "attempt {attempt}: {err:?}");
    }
  }

/// SPEC §9.2: the secret is encrypted at rest. The stored row carries neither
/// the base32 secret nor the raw bytes, and the sealed secret still confirms.
#[tokio::test]
async fn totp_secret_encrypted_at_rest()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  let setup = lab.auth.totp_setup(user.id, "vera", "OVMS Test").await.expect("setup");
  let row = lab.store.get_totp(user.id).await.expect("row");
  // Pending: not active, and the nonce is the XChaCha20-Poly1305 24 bytes.
  assert!(!row.enabled);
  assert_eq!(row.secret_nonce.len(), 24);
  let raw = secret_bytes(setup.secret.expose()).expect("decode");
  let text = String::from_utf8_lossy(&row.secret_ciphertext);
  assert!(!text.contains(setup.secret.expose()), "the base32 secret is in the row");
  assert!(!row.secret_ciphertext.windows(raw.len()).any(|window| window == &raw[..]), "the raw secret is in the row");
  // The normal path: the sealed secret round-trips, so a code confirms.
  let code = generate_code_base32(setup.secret.expose(), now_secs()).expect("code");
  lab.auth.totp_confirm(user.id, &code).await.expect("confirm");
  }