// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Auth behaviour against a temporary SQLite store.

use std::sync::
  {
  Arc,
  Mutex,
  };
use std::time::Duration;

use ovms_auth::
  {
  decide,
  legacy_permissions,
  permission_for,
  origin_matches,
  password_ok,
  set_cookie,
  Auth,
  AuthError,
  DataKey,
  AuthLimits,
  Caller,
  HashLimits,
  Hasher,
  LoginLimits,
  Secret,
  COOKIE,
  INTERACTIVE_ONLY,
  PASSWORD_CHANGE_ALLOW,
  };
use ovms_core::
  {
  Core,
  CoreLimits,
  Interface as CoreInterface,
  Principal,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  EmailPurpose,
  NewPush,
  NewRefresh,
  NewUser,
  NewVehicle,
  UserUpdate,
  };

/// The limits the suites run with: a small hashing queue and the
/// three-failures-per-minute login budget.
fn limits() -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 4,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 3,
      per_ip_per_minute: 10,
      ..Default::default()
      },
    ..Default::default()
    }
  }

/// The per-test harness: an isolated SQLite store, kernel and auth service
/// in a temp directory.
struct Lab
  {
  auth: Auth,
  core: Core,
  store: CoreStore,
  dir: std::path::PathBuf,
  }

impl Drop for Lab
  {
  /// Remove the temp directory (the store files with it).
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

/// Bring up a `Lab` with the given limits, each in its own numbered temp
/// directory so parallel tests never share a store.
async fn lab(limits: AuthLimits) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-auth-{}-{n}", std::process::id()));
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

/// Occupy one hashing permit on a background thread until the test
/// releases it, so the queue's limits can be observed.
fn hold_permit(hasher: &Hasher)
  {
  let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
  let started = gate.clone();
  let hasher = hasher.clone();
  std::thread::spawn(move ||
    {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("rt");
    runtime.block_on(hasher.run(move ||
      {
      let (lock, cv) = &*started;
      let mut hold = lock.lock().expect("lock");
      *hold = true;
      cv.notify_all();
      while *hold
        {
        hold = cv.wait(hold).expect("wait");
        }
      })).expect("run");
    });
  let (lock, cv) = &*gate;
  let mut hold = lock.lock().expect("lock");
  while !*hold
    {
    let (guard, timeout) = cv.wait_timeout(hold, Duration::from_secs(5)).expect("wait");
    hold = guard;
    if timeout.timed_out()
      {
      panic!("permit was not acquired");
      }
    }
  }

#[tokio::test]
async fn limit_hash_permits()
  {
  let hasher = Hasher::new(HashLimits
    {
    permits: 1,
    waiters: 4,
    wait: Duration::from_millis(20),
    });
  hold_permit(&hasher);
  let err = hasher.run(|| ()).await.expect_err("second");
  assert!(matches!(err, AuthError::Unavailable));
  }

#[tokio::test]
async fn limit_hash_waiters()
  {
  let hasher = Hasher::new(HashLimits
    {
    permits: 1,
    waiters: 0,
    wait: Duration::from_secs(5),
    });
  hold_permit(&hasher);
  let err = hasher.run(|| ()).await.expect_err("waiter");
  assert!(matches!(err, AuthError::Unavailable));
  }

#[tokio::test]
async fn limit_hash_wait_seconds()
  {
  let hasher = Hasher::new(HashLimits
    {
    permits: 1,
    waiters: 2,
    wait: Duration::from_millis(30),
    });
  hold_permit(&hasher);
  let err = hasher.run(|| ()).await.expect_err("timeout");
  assert!(matches!(err, AuthError::Unavailable));
  }

/// SPEC §9.2: 1024 waiters, because 4 permits x 5 s wait / 20 ms verify
/// serves 1000. A full queue of 1000 waiters is served inside the wait:
/// none of them is refused with "server unavailable" (review 1, R1-11).
/// The fake verify is 2 ms, not 20 ms: at 20 ms the drain takes exactly
/// 5.0 s plus the spawn overhead. The suite runs beside other tests, and a
/// small machine has fewer than four processors for the four permits.
#[tokio::test]
async fn hash_queue_serves_1000_waiters_inside_the_wait()
  {
  let hasher = Hasher::new(HashLimits
    {
    permits: 4,
    waiters: 1024,
    wait: Duration::from_secs(5),
    });
  let mut handles = Vec::new();
  for _ in 0..1000
    {
    let hasher = hasher.clone();
    handles.push(tokio::spawn(async move
      {
      // Busy-wait the fake verify: `thread::sleep` is coarsened by timer
      // coalescing on some hosts (a few ms can take ~60 ms), which would
      // stretch the drain past the 5 s wait. Spinning holds the permit for
      // the real 2 ms of wall time without an OS timer.
      hasher.run(move ||
        {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(2)
          {
          std::hint::spin_loop();
          }
        }).await
      }));
    }
  for handle in handles
    {
    handle.await.expect("join").expect("served inside the wait");
    }
  }

#[tokio::test]
async fn limit_login_failures_per_minute_and_device_unavailable()
  {
  let lab = lab(AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 2,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..limits()
    }).await;
  let err = lab.auth.authenticate_account("admin", "not-the-password", "10.0.0.1", CoreInterface::Mp).await.expect_err("bad");
  assert!(matches!(err, AuthError::InvalidCredentials));
  let err = lab.auth.authenticate_account("admin", "not-the-password", "10.0.0.1", CoreInterface::Mp).await.expect_err("bad");
  assert!(matches!(err, AuthError::InvalidCredentials));
  let err = lab.auth.authenticate_account("admin", "not-the-password", "10.0.0.1", CoreInterface::Mp).await.expect_err("throttle");
  assert!(matches!(err, AuthError::Unavailable));
  let err = lab.auth.authenticate_account("admin", "not-the-password", "10.0.0.1", CoreInterface::HttpV2).await.expect_err("web");
  assert!(matches!(err, AuthError::RateLimited { .. }));
  }

#[tokio::test]
async fn limit_login_failures_share_canonical_case()
  {
  let lab = lab(AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 2,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..limits()
    }).await;
  let err = lab.auth.authenticate_account("admin", "not-the-password", "10.3.0.1", CoreInterface::Mp).await.expect_err("lower");
  assert!(matches!(err, AuthError::InvalidCredentials));
  let err = lab.auth.authenticate_account("ADMIN", "not-the-password", "10.3.0.1", CoreInterface::Mp).await.expect_err("upper");
  assert!(matches!(err, AuthError::InvalidCredentials));
  let err = lab.auth.authenticate_account("Admin", "not-the-password", "10.3.0.1", CoreInterface::Mp).await.expect_err("mixed");
  assert!(matches!(err, AuthError::Unavailable));
  lab.auth.device_fail("DeMo", "10.3.0.2");
  lab.auth.device_fail("DEMO", "10.3.0.2");
  let err = lab.auth.device_check("demo", "10.3.0.2").expect_err("vehicle case");
  assert!(matches!(err, AuthError::Unavailable));
  }

#[tokio::test]
async fn invalid_vehicle_id_is_not_a_throttle_key()
  {
  let lab = lab(limits()).await;
  for index in 0..8
    {
    let err = lab.auth.device_check(&format!("bad {index}"), "10.4.0.1").expect_err("illegal");
    assert!(matches!(err, AuthError::Unavailable));
    lab.auth.device_fail(&format!("bad {index}"), "10.4.0.1");
    }
  assert!(lab.auth.device_check("DEMO", "10.4.0.1").is_ok());
  }

#[tokio::test]
async fn ipv6_login_throttle_uses_a_64()
  {
  let lab = lab(AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 2,
      device_per_minute: 2,
      ..Default::default()
      },
    ..limits()
    }).await;
  assert!(lab.auth.device_check("alpha", "2001:db8:1:2::1").is_ok());
  lab.auth.device_fail("alpha", "2001:db8:1:2::1");
  assert!(lab.auth.device_check("alpha", "2001:db8:1:2::2").is_ok());
  lab.auth.device_fail("alpha", "2001:db8:1:2::2");
  let err = lab.auth.device_check("alpha", "2001:db8:1:2::3").expect_err("same prefix");
  assert!(matches!(err, AuthError::Unavailable));
  assert!(lab.auth.device_check("alpha", "2001:db8:1:3::1").is_ok());
  }

/// SPEC §9.2: the failed-login throttle is keyed by (account, source address)
/// only, on every interface. The normal path first: one failure from A does
/// not slow anything. Then 20 bad logins for `admin` from source A: A is
/// throttled, while the right password from source B logs in at once — the
/// account-wide block is gone. A device login (MP module, MQTT) hears
/// `Unavailable`, an interactive one `RateLimited`. The pair key shares one
/// budget inside an IPv6 /64 and not across /64s.
#[tokio::test]
async fn throttle_is_per_account_and_source()
  {
  let lab = lab(AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 5,
      per_ip_per_minute: 10,
      ..Default::default()
      },
    ..limits()
    }).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("password");
  let password = password.trim().to_string();
  // Normal path: one failure from A throttles nothing, on any interface.
  for (n, interface) in [CoreInterface::Mp, CoreInterface::Mqtt, CoreInterface::HttpV1, CoreInterface::HttpV2].into_iter().enumerate()
    {
    let err = lab.auth.authenticate_account("admin", "not-the-password", &format!("198.51.100.{n}"), interface).await.expect_err("bad");
    assert!(matches!(err, AuthError::InvalidCredentials), "{interface:?}");
    assert!(lab.auth.authenticate_account("admin", &password, &format!("198.51.100.{}", 50 + n), interface).await.is_ok(), "{interface:?}");
    }
  // 20 bad logins for admin from A throttle (admin, A) on every interface.
  for (n, interface) in [CoreInterface::Mp, CoreInterface::Mqtt, CoreInterface::HttpV1, CoreInterface::HttpV2].into_iter().enumerate()
    {
    let a = format!("198.51.100.{}", 100 + n);
    let b = format!("198.51.100.{}", 150 + n);
    for index in 0..20
      {
      let err = lab.auth.authenticate_account("admin", "not-the-password", &a, interface).await.expect_err("bad");
      if index < 5
        {
        assert!(matches!(err, AuthError::InvalidCredentials), "{interface:?} {index}");
        }
      else
        {
        assert!(matches!(err, AuthError::RateLimited { .. } | AuthError::Unavailable), "{interface:?} {index}");
        }
      }
    // The right password from source B logs in at once.
    assert!(lab.auth.authenticate_account("admin", &password, &b, interface).await.is_ok(), "{interface:?} B");
    // From A the login is still throttled, with the right password.
    let err = lab.auth.authenticate_account("admin", &password, &a, interface).await.expect_err("A is throttled");
    assert!(matches!(err, AuthError::RateLimited { .. } | AuthError::Unavailable), "{interface:?}");
    }
  // A module login for a vehicle behaves the same: the vehicle key.
  for index in 0..20
    {
    lab.auth.device_fail("DEMO", "203.0.113.7");
    let outcome = lab.auth.device_check("DEMO", "203.0.113.7");
    if index < 4
      {
      assert!(outcome.is_ok(), "failure {index} was {outcome:?}");
      }
    else
      {
      assert!(matches!(outcome, Err(AuthError::Unavailable)), "failure {index} was {outcome:?}");
      }
    }
  assert!(lab.auth.device_check("DEMO", "203.0.113.8").is_ok(), "another source logs in at once");
  // The (account, source) pair shares one budget inside an IPv6 /64 and
  // not across /64s.
  for _ in 0..5
    {
    lab.auth.device_fail("DEMO", "2001:db8:1:2::1");
    }
  assert!(lab.auth.device_check("DEMO", "2001:db8:1:2::2").is_err(), "same /64 shares the pair budget");
  assert!(lab.auth.device_check("DEMO", "2001:db8:1:3::1").is_ok(), "another /64 does not");
  }

#[tokio::test]
async fn set_limits_does_not_clear_the_ip_bucket()
  {
  let tightened = AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 1,
      device_per_minute: 1,
      ..Default::default()
      },
    ..limits()
    };
  let lab = lab(tightened.clone()).await;
  assert!(lab.auth.device_check("alpha", "10.8.0.1").is_ok());
  lab.auth.device_fail("alpha", "10.8.0.1");
  lab.auth.set_limits(tightened);
  let err = lab.auth.device_check("beta", "10.8.0.1").expect_err("still spent");
  assert!(matches!(err, AuthError::Unavailable));
  }

#[tokio::test]
async fn limit_login_per_minute()
  {
  let lab = lab(AuthLimits
    {
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 2,
      ..Default::default()
      },
    ..limits()
    }).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("password");
  let password = password.trim();
  assert!(lab.auth.authenticate_account("admin", password, "10.1.0.1", CoreInterface::HttpV2).await.is_ok());
  assert!(lab.auth.authenticate_account("admin", password, "10.1.0.1", CoreInterface::HttpV2).await.is_ok());
  let err = lab.auth.authenticate_account("admin", password, "10.1.0.1", CoreInterface::HttpV2).await.expect_err("ip");
  assert!(matches!(err, AuthError::RateLimited { .. }));
  }

#[tokio::test]
async fn device_cache_skips_argon2_until_password_change()
  {
  let lab = lab(limits()).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("password");
  let password = password.trim().to_string();
  lab.auth.authenticate_account("admin", &password, "10.2.0.1", CoreInterface::Mp).await.expect("first");
  let hashed = lab.auth.hashes();
  lab.auth.authenticate_account("admin", &password, "10.2.0.1", CoreInterface::Mp).await.expect("cached");
  assert_eq!(lab.auth.hashes(), hashed);
  let user = lab.core.registry().user("admin").expect("admin");
  let stored = lab.core.registry();
  let _ = stored;
  let row = {
    // The registry cache has no password. Read it back through a login after a change.
    user
    };
  lab.auth.set_password(&ovms_store::User
    {
    id: row.id,
    username: row.username,
    email: None,
    pending_email: None,
    email_verified: false,
    email_proven: false,
    password_hash: None,
    must_change_password: true,
    disabled: false,
    is_admin: true,
    moderator: false,
    support: false,
    self_registered: false,
    registration_address: None,
    created_at: 0,
    updated_at: 0,
    last_login_at: None,
    session_floor: 0,
    }, "a-new-secret", None, 0).await.expect("set");
  let before = lab.auth.hashes();
  let err = lab.auth.authenticate_account("admin", &password, "10.2.0.2", CoreInterface::Mp).await.expect_err("old");
  assert!(matches!(err, AuthError::InvalidCredentials));
  assert!(lab.auth.hashes() > before);
  let _ = password_ok;
  }

/// Review 2, R2-2: the device cache is keyed by user id, never by name, and
/// a deleted account's entry dies with the removal — including the entry an
/// in-flight device login writes after the removal. A re-created username
/// inside the 10-minute TTL must not answer the old account's secret. The
/// in-flight login is pinned with the rehash pause: a `$S$` account's login
/// stops between the password check and the compare-and-set write, which is
/// exactly the window a removal can fall into.
#[tokio::test]
async fn device_cache_keyed_by_id_survives_recreated_name()
  {
  let lab = lab(limits()).await;
  // A `$S$` account: its device login reaches the pause after the check.
  let dory = lab.core.registry().create_user(&NewUser
    {
    username: "dory".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some("$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("dory");
  let pause = ovms_auth::RehashPause::default();
  lab.auth.set_rehash_pause(Some(pause.clone()));
  let auth = lab.auth.clone();
  let login = tokio::spawn(async move
    {
    auth.authenticate_account("dory", "test-secret-1", "10.6.0.1", CoreInterface::Mp).await
    });
  // The login is parked between the check and the write; the removal and
  // the re-create happen underneath it.
  let waited = tokio::time::timeout(Duration::from_secs(5), async
    {
    while !pause.arrived.load(std::sync::atomic::Ordering::Acquire)
      {
      tokio::time::sleep(Duration::from_millis(2)).await;
      }
    }).await;
  assert!(waited.is_ok(), "the device login reached the pause");
  lab.auth.delete_user(dory.id, "admin").await.expect("delete");
  tokio::time::sleep(Duration::from_millis(2)).await;
  let again = lab.core.registry().create_user(&NewUser
    {
    username: "dory".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("dory again");
  assert_ne!(again.created_at, dory.created_at, "the re-created account is a new incarnation");
  assert_eq!(again.id, dory.id, "SQLite reuses the deleted row's id — the case R2-2 closes");
  lab.auth.set_password(&lab.store.get_user(again.id).await.expect("row"), "dory-pass-02", None, 0).await.expect("set");
  pause.release.notify_one();
  // The login still succeeds (SPEC §9.1): its write found the row changed
  // and skipped with a WARN, and the cache put found the account gone.
  let caller = tokio::time::timeout(Duration::from_secs(5), login).await.expect("login join").expect("task").expect("login");
  assert!(caller.principal.username().is_some_and(|name| name.eq_ignore_ascii_case("dory")));
  // The old password is refused: a name-keyed cache, or a put without the
  // incarnation check, would have answered it from the warm entry.
  let hashed = lab.auth.hashes();
  let err = lab.auth.authenticate_account("dory", "test-secret-1", "10.6.0.1", CoreInterface::Mp).await.expect_err("old password");
  assert!(matches!(err, AuthError::InvalidCredentials));
  assert!(lab.auth.hashes() > hashed, "the refusal hashed: no entry of the old account was answered");
  // The new password works, and warms the new incarnation's own entry.
  lab.auth.set_rehash_pause(None);
  lab.auth.authenticate_account("dory", "dory-pass-02", "10.6.0.1", CoreInterface::Mp).await.expect("new password");
  let hashed = lab.auth.hashes();
  lab.auth.authenticate_account("dory", "dory-pass-02", "10.6.0.1", CoreInterface::Mp).await.expect("cached");
  assert_eq!(lab.auth.hashes(), hashed, "the new incarnation's device login answers from the cache");
  }

#[tokio::test]
async fn cipher_round_trip_and_aad_mismatch()
  {
  let lab = lab(limits()).await;
  let (nonce, ciphertext) = lab.auth.seal_vehicle_password("DEMO", "MODULEPASSWORD1").expect("seal");
  let owner = lab.core.registry().user("admin").expect("admin");
  lab.core.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: owner.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  let secret = lab.auth.vehicle_secret("DEMO").await.expect("open").expect("text");
  assert_eq!(secret.as_str(), "MODULEPASSWORD1");
  let caller = Caller
    {
    principal: Principal::User
      {
      username: "admin".to_string(),
      },
    credential_id: "session:1".to_string(),
    interactive: true,
    must_change_password: false,
    permissions: vec!["admin".to_string()],
    issued_at: None,
    auth_time: None,
    sid: None,
    };
  let revealed = lab.auth.reveal_vehicle_password(&caller, "DEMO", CoreInterface::HttpV2).await.expect("reveal");
  assert_eq!(revealed.expose(), "MODULEPASSWORD1");
  let fresh = lab.auth.regenerate_vehicle_password(&caller, "DEMO", CoreInterface::HttpV2).await.expect("regen");
  assert_ne!(fresh.expose(), "MODULEPASSWORD1");
  assert_eq!(fresh.expose().len(), 16);
  let again = lab.auth.vehicle_secret("DEMO").await.expect("again").expect("text");
  assert_eq!(again.as_str(), fresh.expose());
  }

#[tokio::test]
async fn key_files_are_mode_0600_and_admin_is_created_once()
  {
  let lab = lab(limits()).await;
  #[cfg(unix)]
  {
  use std::os::unix::fs::PermissionsExt;
  for name in ["data.key", "jwt.key", "initial-admin-password"]
    {
    let mode = std::fs::metadata(lab.dir.join(name)).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "{name}");
    }
  }
  let user = lab.core.registry().user("admin").expect("admin");
  assert!(user.is_admin);
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("file");
  let caller = lab.auth.authenticate_account("admin", password.trim(), "10.3.0.1", CoreInterface::HttpV2).await.expect("login");
  assert!(caller.must_change_password);
  assert!(decide(&caller, "me.update").is_err());
  assert!(decide(&caller, "me.get").is_ok());
  }

#[tokio::test]
async fn session_cookie_slides_and_jwt_refresh_and_api_keys()
  {
  let lab = lab(limits()).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("file");
  let caller = lab.auth.authenticate_account("admin", password.trim(), "10.4.0.1", CoreInterface::HttpV2).await.expect("login");
  let user = ovms_store::User
    {
    id: lab.core.registry().user("admin").expect("id").id,
    username: "admin".to_string(),
    email: None,
    pending_email: None,
    email_verified: false,
    email_proven: false,
    password_hash: None,
    must_change_password: true,
    disabled: false,
    is_admin: true,
    moderator: false,
    support: false,
    self_registered: false,
    registration_address: None,
    created_at: 0,
    updated_at: 0,
    last_login_at: None,
    session_floor: 0,
    };
  let cookie = lab.auth.open_session(&user, "127.0.0.1", "auth-tests").await.expect("cookie");
  let header = set_cookie(cookie.expose(), true);
  assert!(header.starts_with(&format!("{COOKIE}=")));
  assert!(header.contains("HttpOnly"));
  assert!(header.contains("SameSite=Lax"));
  assert!(header.contains("Secure"));
  let now = unix_ms();
  let (resumed, refresh) = lab.auth.resume_session(cookie.expose(), now).await.expect("resume");
  assert!(!refresh, "the first slide of a new session does not reissue the cookie");
  assert_eq!(resumed.principal.username(), Some("admin"));
  let mid = now + 29 * 24 * 60 * 60 * 1_000;
  let (_, refresh) = lab.auth.resume_session(cookie.expose(), mid).await.expect("still inside");
  assert!(refresh, "a later day reissues the cookie");
  let past_original = now + 40 * 24 * 60 * 60 * 1_000;
  lab.auth.resume_session(cookie.expose(), past_original).await.expect("slid");
  let token = lab.auth.issue_jwt("admin", "read").expect("jwt");
  let verified = lab.auth.verify_jwt(token.expose()).await.expect("verify");
  assert_eq!(verified.principal.username(), Some("admin"));
  lab.auth.revoke_jti(verified.credential_id.trim_start_matches("jwt:"));
  assert!(lab.auth.verify_jwt(token.expose()).await.is_err());
  let (refresh, _family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "auth-tests").await.expect("refresh");
  let rotated = lab.auth.rotate_refresh(refresh.expose()).await.expect("rotate");
  assert!(lab.auth.rotate_refresh(refresh.expose()).await.is_err());
  assert!(lab.auth.rotate_refresh(rotated.expose()).await.is_err());
  let (_id, key) = lab.auth.create_api_key(user.id, "phone", &["read".to_string(), "v2".to_string()]).await.expect("key");
  let other = lab.auth.open_session(&user, "127.0.0.1", "auth-tests").await.expect("other session");
  lab.auth.set_password(&user, "a-new-secret", Some(cookie.expose()), unix_ms() / 1000).await.expect("password");
  assert!(lab.auth.resume_session(cookie.expose(), unix_ms()).await.is_ok(), "the session that changed the password stays");
  assert!(lab.auth.resume_session(other.expose(), unix_ms()).await.is_err(), "another session is revoked");
  assert!(lab.auth.authenticate_api_key(key.expose()).await.is_ok(), "an API key survives a password change");
  let parsed = ovms_auth::parse_modern(key.expose()).expect("parse");
  assert!(key.expose().starts_with("ovk_"));
  let api = lab.auth.authenticate_api_key(key.expose()).await.expect("api");
  assert!(!api.interactive);
  assert!(api.permissions.iter().any(|item| item == "read"));
  assert!(decide(&api, "me.keys.create").is_err());
  assert!(decide(&api, "vehicle.metrics.list").is_ok());
  let device = lab.auth.authenticate_account("admin", key.expose(), "10.4.0.2", CoreInterface::Mp).await.expect("mp-a1");
  assert!(matches!(device.principal, Principal::ApiKey { .. }));
  let _ = (caller, parsed, origin_matches("https://ovms.example", "https://ovms.example/ui", "http", "localhost"));
  }

#[test]
fn legacy_permit_mapping_and_openapi_ids()
  {
  assert_eq!(legacy_permissions("*").expect("all").len(), 7);
  assert_eq!(legacy_permissions("v2").expect("v2"), vec!["v2".to_string()]);
  assert_eq!(legacy_permissions("v3").expect("v3"), vec!["mqtt".to_string()]);
  assert_eq!(legacy_permissions("mqtt").expect("mqtt"), vec!["mqtt".to_string()]);
  assert_eq!(legacy_permissions("token.admin").expect("token"), vec!["admin".to_string()]);
  assert_eq!(legacy_permissions("admin").expect("admin"), vec!["admin".to_string()]);
  assert_eq!(legacy_permissions("auth").expect("auth"), vec!["read".to_string()]);
  assert!(legacy_permissions("nope").is_none());
  let yaml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/api/http-v2.openapi.yaml")).expect("openapi");
  let ids: Vec<&str> = yaml.lines().filter_map(|line| line.trim().strip_prefix("operationId:")).map(str::trim).collect();
  for id in INTERACTIVE_ONLY.iter().chain(PASSWORD_CHANGE_ALLOW.iter())
    {
    assert!(ids.contains(id), "unknown operationId {id}");
    }
  assert!(ids.contains(&"me.totp.get"));
  assert!(!INTERACTIVE_ONLY.contains(&"me.totp.get"));
  }

#[tokio::test]
async fn drupal_hash_rehashes_to_argon2id()
  {
  let lab = lab(limits()).await;
  lab.core.registry().create_user(&NewUser
    {
    username: "legacy".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some("$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("legacy");
  lab.auth.authenticate_account("legacy", "test-secret-1", "10.5.0.1", CoreInterface::HttpV2).await.expect("login");
  let stored = lab.store.get_user_by_username("legacy").await.expect("row").password_hash.expect("hash");
  assert!(stored.starts_with("$argon2id$"));
  lab.auth.authenticate_account("legacy", "test-secret-1", "10.5.0.2", CoreInterface::HttpV2).await.expect("again");
  }

#[test]
fn xchacha_round_trip_rejects_a_different_aad()
  {
  let key = DataKey::new([9u8; 32]);
  let (nonce, ciphertext) = key.seal("vehicle:DEMO", b"module-secret").expect("seal");
  assert_eq!(key.open("vehicle:DEMO", &nonce, &ciphertext).expect("open").as_slice(), b"module-secret");
  assert!(key.open("vehicle:OTHER", &nonce, &ciphertext).is_err());
  }

#[tokio::test]
async fn login_refuses_an_api_key_as_the_password()
  {
  let lab = lab(limits()).await;
  let user = lab.store.get_user_by_username("admin").await.expect("admin");
  let (_id, secret) = lab.auth.create_api_key(user.id, "v2", &["v2".to_string()]).await.expect("key");
  let err = lab.auth.authenticate_account("admin", secret.expose(), "10.9.0.1", CoreInterface::HttpV2).await.expect_err("http");
  assert!(matches!(err, AuthError::InvalidCredentials));
  }

#[tokio::test]
async fn demotion_strips_admin_from_the_key()
  {
  let lab = lab(limits()).await;
  let user = lab.core.registry().create_user(&NewUser
    {
    username: "boss".to_string(),
    email: None,
    email_verified: false,
    password_hash: Some("hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: true,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("boss");
  let (_id, secret) = lab.auth.create_api_key(user.id, "admin", &["admin".to_string(), "read".to_string()]).await.expect("key");
  let caller = lab.auth.authenticate_api_key(secret.expose()).await.expect("before");
  assert!(caller.permissions.iter().any(|item| item == "admin"));
  lab.core.registry().update_user(user.id, &UserUpdate
    {
    email: user.email,
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash,
    must_change_password: user.must_change_password,
    disabled: false,
    is_admin: false,
    updated_at: unix_ms(),
    last_login_at: user.last_login_at,
    }).await.expect("demote");
  let caller = lab.auth.authenticate_api_key(secret.expose()).await.expect("after");
  assert!(!caller.permissions.iter().any(|item| item == "admin"));
  assert!(decide(&caller, "users.list").is_err());
  assert!(decide(&caller, "me.get").is_ok());
  }

#[test]
fn permission_for_matches_the_documented_permission()
  {
  assert_eq!(permission_for("vehicle.commands.list"), Some("read"));
  assert_eq!(permission_for("vehicle.command.get"), Some("read"));
  assert_eq!(permission_for("vehicle.push.list"), Some("read"));
  assert_eq!(permission_for("push.deliver"), Some("push"));
  assert_eq!(permission_for("vehicle.commands.create"), Some("command"));
  let admin = Caller
    {
    principal: Principal::ApiKey
      {
      id: "k".to_string(),
      username: "admin".to_string(),
      permissions: vec!["admin".to_string()],
      },
    credential_id: "apikey:k".to_string(),
    interactive: false,
    must_change_password: false,
    permissions: vec!["admin".to_string()],
    issued_at: None,
    auth_time: None,
    sid: None,
    };
  assert!(decide(&admin, "me.get").is_err());
  }

#[test]
fn secrets_debug_as_redacted()
  {
  let secret = Secret::new("super-secret".to_string());
  assert_eq!(format!("{secret:?}"), "***");
  assert!(password_ok("long-enough-1", "admin"));
  }

/// Hold every hashing permit, with a handle the caller can release.
fn hold_all_permits(hasher: &Hasher, permits: usize) -> Arc<(Mutex<(u32, bool)>, std::sync::Condvar)>
  {
  let gate = Arc::new((Mutex::new((0u32, false)), std::sync::Condvar::new()));
  for _ in 0..permits
    {
    let started = gate.clone();
    let hasher = hasher.clone();
    std::thread::spawn(move ||
      {
      let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("rt");
      runtime.block_on(hasher.run(move ||
        {
        let (lock, cv) = &*started;
        let mut state = lock.lock().expect("lock");
        state.0 += 1;
        cv.notify_all();
        while !state.1
          {
          state = cv.wait(state).expect("wait");
          }
        })).expect("run");
      });
    }
  let deadline = std::time::Instant::now() + Duration::from_secs(5);
    {
    let (lock, cv) = &*gate;
    let mut state = lock.lock().expect("lock");
    while (state.0 as usize) < permits
      {
      let (guard, _timeout) = cv.wait_timeout(state, Duration::from_millis(100)).expect("wait");
      state = guard;
      assert!(std::time::Instant::now() < deadline, "permits were not acquired");
      }
    }
  gate
  }

/// Free the permits `burst_limits`-based tests hold, so the queue drains.
fn release_permits(gate: &Arc<(Mutex<(u32, bool)>, std::sync::Condvar)>)
  {
  let (lock, cv) = &**gate;
  let mut state = lock.lock().expect("lock");
  state.1 = true;
  cv.notify_all();
  }

/// Wide limits, so concurrency tests fill neither the hashing queue nor
/// the login throttle for their own reasons.
fn burst_limits() -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 16,
      wait: Duration::from_secs(5),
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

/// SPEC §9.2: concurrent device logins with the same user and password share
/// one check. The permits are held, so the shared verify queues behind them
/// while every login joins the same in-flight check; the hash count rises by
/// one, not five.
#[tokio::test]
async fn device_login_burst_for_one_user_hashes_once()
  {
  let lab = lab(burst_limits()).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("password");
  let password = Arc::new(password.trim().to_string());
  let gate = hold_all_permits(lab.auth.hasher(), 4);
  let before = lab.auth.hashes();
  let mut handles = Vec::new();
  for _ in 0..5
    {
    let auth = lab.auth.clone();
    let password = password.clone();
    handles.push(tokio::spawn(async move { auth.authenticate_mqtt("admin", &password, "10.7.0.1", true).await }));
    }
  // Every login is now parked on the one shared check.
  tokio::time::sleep(Duration::from_millis(800)).await;
  release_permits(&gate);
  for handle in handles
    {
    handle.await.expect("join").expect("login");
    }
  assert_eq!(lab.auth.hashes(), before + 1, "five logins shared one verify");
  }

/// The negative: one shared check for a wrong password. All five logins
/// fail, the hash count still rises by one, and the device cache stays
/// empty — the next correct login has to verify again.
#[tokio::test]
async fn device_login_burst_wrong_password_hashes_once_and_all_fail()
  {
  let lab = lab(burst_limits()).await;
  let wrong = Arc::new("not-the-password".to_string());
  let gate = hold_all_permits(lab.auth.hasher(), 4);
  let before = lab.auth.hashes();
  let mut handles = Vec::new();
  for _ in 0..5
    {
    let auth = lab.auth.clone();
    let wrong = wrong.clone();
    handles.push(tokio::spawn(async move { auth.authenticate_mqtt("admin", &wrong, "10.7.0.2", true).await }));
    }
  tokio::time::sleep(Duration::from_millis(800)).await;
  release_permits(&gate);
  for handle in handles
    {
    let err = handle.await.expect("join").expect_err("wrong password");
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
    }
  assert_eq!(lab.auth.hashes(), before + 1, "five logins shared one verify");
  // The failed burst filled no cache entry: the right password verifies.
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("password");
  lab.auth.authenticate_mqtt("admin", password.trim(), "10.7.0.2", true).await.expect("login");
  assert_eq!(lab.auth.hashes(), before + 2, "the right password was not served from a cache the failures filled");
  }

/// The signed-in admin's row, the shape `open_session` and `set_password`
/// take. The registry's copy is authoritative for the id.
fn admin_row(id: i64) -> ovms_store::User
  {
  ovms_store::User
    {
    id,
    username: "admin".to_string(),
    email: None,
    pending_email: None,
    email_verified: false,
    email_proven: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: true,
    moderator: false,
    support: false,
    self_registered: false,
    registration_address: None,
    created_at: 0,
    updated_at: 0,
    last_login_at: None,
    session_floor: 0,
    }
  }

/// SPEC §9.2 (E1): at most `sessions_per_user` sign-in sessions. Creating
/// one more drops the oldest, which stops answering; the others stay.
#[tokio::test]
async fn session_cap_drops_oldest()
  {
  let mut cap = limits();
  cap.sessions_per_user = 3;
  let lab = lab(cap).await;
  let user = admin_row(lab.core.registry().user("admin").expect("admin").id);
  let mut cookies = Vec::new();
  for _ in 0..3
    {
    cookies.push(lab.auth.open_session(&user, "127.0.0.1", "auth-tests").await.expect("session"));
    }
  // The normal path first: all three answer.
  for cookie in &cookies
    {
    assert!(lab.auth.resume_session(cookie.expose(), unix_ms()).await.is_ok());
    }
  // A fourth sign-in drops the oldest.
  let fourth = lab.auth.open_session(&user, "127.0.0.1", "auth-tests").await.expect("fourth");
  assert!(lab.auth.resume_session(cookies[0].expose(), unix_ms()).await.is_err(), "the oldest session was dropped");
  for cookie in cookies.iter().skip(1)
    {
    assert!(lab.auth.resume_session(cookie.expose(), unix_ms()).await.is_ok());
    }
  assert!(lab.auth.resume_session(fourth.expose(), unix_ms()).await.is_ok());
  }

/// SPEC §9.2 (D16): a password change revokes the access tokens of every
/// refresh family, not only the caller's own, and the old refresh tokens no
/// longer rotate.
#[tokio::test]
async fn other_family_access_token_dies_on_password_change()
  {
  let lab = lab(limits()).await;
  let id = lab.core.registry().user("admin").expect("admin").id;
  let user = admin_row(id);
  let (phone_refresh, _phone_family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "phone").await.expect("phone family");
  let (phone_access, _next, _scope) = lab.auth.refresh_tokens(phone_refresh.expose()).await.expect("phone access");
  let (pad_refresh, _pad_family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "pad").await.expect("pad family");
  let (pad_access, _next2, _scope2) = lab.auth.refresh_tokens(pad_refresh.expose()).await.expect("pad access");
  // The normal path first: both access tokens read their account.
  assert!(lab.auth.verify_jwt(phone_access.expose()).await.is_ok());
  assert!(lab.auth.verify_jwt(pad_access.expose()).await.is_ok());
  // The password change on the caller's own credentials…
  lab.auth.set_password(&user, "a-new-secret", None, unix_ms() / 1000).await.expect("password");
  // …kills the other family's access token too, and both refresh tokens.
  assert!(lab.auth.verify_jwt(phone_access.expose()).await.is_err(), "the other family's access token is dead");
  assert!(lab.auth.verify_jwt(pad_access.expose()).await.is_err(), "the caller's own family's access token is dead");
  assert!(lab.auth.refresh_tokens(phone_refresh.expose()).await.is_err(), "the other family no longer rotates");
  }

/// SPEC §9.2 (D16): the password change writes the session floor in UTC
/// milliseconds — the unit the `users.session_floor` column and the registry
/// cache both keep — and the floor survives a restart, which keeps refusing
/// a token minted before the change.
#[tokio::test]
async fn password_change_floor_persists_restart()
  {
  let lab = lab(limits()).await;
  let id = lab.core.registry().user("admin").expect("admin").id;
  let user = admin_row(id);
  // The normal path first: the token reads its account.
  let token = lab.auth.issue_jwt("admin", "read").expect("jwt");
  assert!(lab.auth.verify_jwt(token.expose()).await.is_ok());
  // The `iat` has seconds, so the change lands in a later second than the
  // mint — the resolution the floor compares at.
  tokio::time::sleep(Duration::from_millis(1100)).await;
  let before = unix_ms();
  lab.auth.set_password(&user, "a-new-secret", None, before / 1000).await.expect("password");
  let stored = lab.store.get_user(id).await.expect("row");
  assert_eq!(stored.session_floor, before / 1000 * 1000, "the floor is the change instant, in UTC ms");
  // The live token died with the change.
  assert!(lab.auth.verify_jwt(token.expose()).await.is_err(), "the token died with the change");
  // The restart: a fresh service on the same store reads the column back
  // and keeps refusing the token.
  let reopened = Auth::open(lab.store.clone(), lab.core.clone(), &lab.dir.join("data.key"), &lab.dir.join("jwt.key"), &lab.dir.join("initial-admin-password"), limits()).await.expect("reopened");
  assert!(reopened.verify_jwt(token.expose()).await.is_err(), "the floor survived the restart");
  }

/// SPEC §9.2, §30 D7: an account with TOTP keeps account-password logins on
/// MP-A 1 and on the v2 account login — the second factor is checked above
/// these primitives, and legacy apps cannot send a code.
#[tokio::test]
async fn totp_account_mp_a_password_still_accepted()
  {
  let lab = lab(limits()).await;
  let password = std::fs::read_to_string(lab.dir.join("initial-admin-password")).expect("file").trim().to_string();
  let id = lab.core.registry().user("admin").expect("admin").id;
  // The normal path first: the password works without TOTP.
  assert!(lab.auth.authenticate_account("admin", &password, "10.6.0.1", CoreInterface::Mp).await.is_ok());
  // Enrol TOTP.
  let setup = lab.auth.totp_setup(id, "admin", "OVMS Test").await.expect("setup");
  let at = (unix_ms() / 1000) as u64;
  let code = ovms_auth::generate_code_base32(setup.secret.expose(), at).expect("code");
  lab.auth.totp_confirm(id, &code).await.expect("confirm");
  // D7: MP-A 1 and the v2 account login still accept the bare password.
  let mp = lab.auth.authenticate_account("admin", &password, "10.6.0.2", CoreInterface::Mp).await.expect("MP-A 1 accepts the password of a TOTP account");
  assert_eq!(mp.principal.username(), Some("admin"));
  let v2 = lab.auth.authenticate_account("admin", &password, "10.6.0.3", CoreInterface::HttpV2).await.expect("the v2 account login accepts the password of a TOTP account");
  assert_eq!(v2.principal.username(), Some("admin"));
  }

/// SPEC §9.2 (E1): a warm cookie session writes `last_used_at` at most once
/// a minute. The first read slides; a read inside the minute writes nothing;
/// the next minute writes again.
#[tokio::test]
async fn cookie_last_used_written_once_a_minute()
  {
  let lab = lab(limits()).await;
  let user = admin_row(lab.core.registry().user("admin").expect("admin").id);
  let cookie = lab.auth.open_session(&user, "127.0.0.1", "auth-tests").await.expect("cookie");
  let hash = ovms_auth::sha256(cookie.expose().as_bytes());
  let now = unix_ms();
  // The normal path first: the first read slides, and writes `now`.
  lab.auth.resume_session(cookie.expose(), now).await.expect("first read");
  assert_eq!(lab.store.get_session(&hash).await.expect("row").last_used_at, now);
  // A read inside the minute writes nothing.
  lab.auth.resume_session(cookie.expose(), now + 1_000).await.expect("second read");
  assert_eq!(lab.store.get_session(&hash).await.expect("row").last_used_at, now, "the second read inside the minute wrote nothing");
  // The next minute writes again.
  lab.auth.resume_session(cookie.expose(), now + 61_000).await.expect("third read");
  assert_eq!(lab.store.get_session(&hash).await.expect("row").last_used_at, now + 61_000);
  }

/// The note's vector, byte for byte: the signed string, the signature under
/// the note's test key, and the derived key for counter 1099. Counters below
/// 1099 give a key that does not start with byte 00.
#[test]
fn captcha_vector_matches_reference()
  {
  let signed = "{\"algorithm\":\"SHA-256\",\"cost\":100,\"expiresAt\":4102444800,\"keyLength\":32,\"keyPrefix\":\"00\",\"nonce\":\"000102030405060708090a0b0c0d0e0f\",\"salt\":\"f0e1d2c3b4a5968778695a4b3c2d1e0f\"}";
  assert_eq!(ovms_auth::captcha_signed_string("SHA-256", 100, 4_102_444_800, 32, "00", "000102030405060708090a0b0c0d0e0f", "f0e1d2c3b4a5968778695a4b3c2d1e0f"), signed, "the signed string");
  let signature = ovms_auth::captcha_hmac(b"ovms-captcha-test-key-0123456789", signed.as_bytes());
  assert_eq!(hex_encode(&signature), "23b3f5d3e388efc9a1b6e9015358be0c2e4fb11646f901bde6b6be5e32470183", "the signature");
  let derived = ovms_auth::captcha_derive("f0e1d2c3b4a5968778695a4b3c2d1e0f", "000102030405060708090a0b0c0d0e0f", 1099, 100, 32).expect("the derivation");
  assert_eq!(hex_encode(&derived), "00865b002e9b822bf9b8f9ab4f60db7f69fe7c5e64e86896429ccca35ab8b978", "the derived key for counter 1099");
  for counter in 0..1099
    {
    let earlier = ovms_auth::captcha_derive("f0e1d2c3b4a5968778695a4b3c2d1e0f", "000102030405060708090a0b0c0d0e0f", counter, 100, 32).expect("the derivation");
    assert_ne!(earlier[0], 0x00, "counter {counter} must not start with byte 00");
    }
  }

/// Lowercase hex, for asserting derived keys.
fn hex_encode(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

/// `report` posts the deleted account to StopForumSpam. Nothing calls it yet
/// (stage 6); this proves the request it would make, against a local mock.
#[tokio::test]
async fn sfs_report_posts_the_deleted_account()
  {
  use std::io::{Read, Write};
  let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
  let port = listener.local_addr().expect("addr").port();
  let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
  let recorded = seen.clone();
  std::thread::spawn(move ||
    {
    if let Ok((mut stream, _)) = listener.accept()
      {
      let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
      let mut buf = [0u8; 4096];
      let read = stream.read(&mut buf).unwrap_or(0);
      *recorded.lock().unwrap() = String::from_utf8_lossy(&buf[..read]).into_owned();
      let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
      }
    });
  let client = reqwest::Client::builder().build().expect("the client");
  let checker = ovms_auth::StopForumSpam::new(client);
  checker.set_config(ovms_auth::StopForumSpamConfig
    {
    api_key: "report-key".to_string(),
    report_url: format!("http://127.0.0.1:{port}/add"),
    ..ovms_auth::StopForumSpamConfig::default()
    });
  checker.report("spammer", "203.0.113.9", "spammer@example.test", "deleted as spammer").await.expect("the report");
  let body = seen.lock().unwrap().clone();
  assert!(body.contains("username=spammer"), "the report names the account: {body}");
  assert!(body.contains("ip_addr=203.0.113.9"), "the report carries the address: {body}");
  assert!(body.contains("api_key=report-key"), "the report carries the key: {body}");
  }

/// A driver with one vehicle, for the phone-registration sign-out tests.
async fn driver_with_car(lab: &Lab) -> ovms_store::User
  {
  let user = lab.core.registry().create_user(&NewUser
    {
    username: "driver".to_string(),
    email: Some("driver@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("driver");
  lab.auth.set_password(&lab.store.get_user(user.id).await.expect("row"), "driver-pass-1", None, 0).await.expect("password");
  lab.store.create_vehicle(&NewVehicle
    {
    vehicle_id: "CAR1".to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: vec![0u8; 24],
    password_ciphertext: vec![1, 2, 3, 4],
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  lab.store.get_user(user.id).await.expect("row")
  }

async fn plant_phone(lab: &Lab, app_id: &str, sid: Option<String>, api_key_id: Option<String>)
  {
  lab.store.upsert_push(&NewPush
    {
    vehicle_id: "CAR1".to_string(),
    app_id: app_id.to_string(),
    push_type: "expo".to_string(),
    key_type: "expo".to_string(),
    token: format!("ExponentPushToken[{app_id}]"),
    at: unix_ms(),
    verified: true,
    sid,
    api_key_id,
    types: None,
    name: Some("Phone".to_string()),
    via: Some("http-v2".to_string()),
    }).await.expect("push");
  }

/// SPEC §33.1: a password change or a password reset deletes every phone
/// registration of the user whose `sid` is not null. An API-key row and
/// an MP row stay.
#[tokio::test]
async fn password_change_deletes_phone_registrations()
  {
  let lab = lab(limits()).await;
  let user = driver_with_car(&lab).await;
  let (_refresh, family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "phone").await.expect("family");
  let (key_id, _secret) = lab.auth.create_api_key(user.id, "phone", &["push".to_string()]).await.expect("key");
  plant_phone(&lab, "phone-session", Some(family), None).await;
  plant_phone(&lab, "phone-key", None, Some(key_id)).await;
  plant_phone(&lab, "phone-mp", None, None).await;
  assert_eq!(lab.store.list_push("CAR1").await.expect("rows").len(), 3);
  lab.auth.set_password(&user, "driver-pass-2", None, unix_ms() / 1000).await.expect("password");
  let rows = lab.store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 2);
  assert!(rows.iter().all(|row| row.sid.is_none()), "session rows are gone");
  let user = lab.store.get_user(user.id).await.expect("row");
  let (_refresh, family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "phone").await.expect("family");
  plant_phone(&lab, "phone-session", Some(family), None).await;
  assert_eq!(lab.store.list_push("CAR1").await.expect("rows").len(), 3);
  let token = lab.auth.issue_email_token(user.id, EmailPurpose::PasswordReset).await.expect("token");
  lab.auth.confirm_password_reset(&user, "driver-pass-3", token.expose(), unix_ms() / 1000).await.expect("reset");
  let rows = lab.store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 2);
  assert!(rows.iter().all(|row| row.sid.is_none()), "reset deletes session rows");
  }

/// SPEC §33.1: a refresh token that expires, and the sweep that removes
/// it, leave the phone registration.
#[tokio::test]
async fn refresh_expiry_keeps_the_registration()
  {
  let lab = lab(limits()).await;
  let user = driver_with_car(&lab).await;
  let now = unix_ms();
  let family = "expired-family-1".to_string();
  lab.store.create_refresh(&NewRefresh
    {
    user_id: user.id,
    family_id: family.clone(),
    token_hash: vec![7u8; 32],
    created_at: now - 1_000,
    expires_at: now - 1,
    auth_time: Some(now / 1000),
    client_address: "127.0.0.1".to_string(),
    user_agent: "phone".to_string(),
    }).await.expect("refresh");
  plant_phone(&lab, "phone-session", Some(family.clone()), None).await;
  assert_eq!(lab.store.list_push("CAR1").await.expect("rows").len(), 1);
  assert!(lab.store.list_user_families(user.id).await.expect("families").iter().any(|id| id == &family), "the family is stored");
  lab.store.sweep(unix_ms()).await.expect("sweep");
  assert!(!lab.store.list_user_families(user.id).await.expect("families").iter().any(|id| id == &family), "the sweep removed the expired family");
  let rows = lab.store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].sid.as_deref(), Some(family.as_str()));
  }

/// SPEC §33.1: eviction of the oldest session by the cap of section 9.2
/// leaves the phone registration. The normal path first: the family
/// exists and the registration is stored.
#[tokio::test]
async fn session_cap_eviction_keeps_the_registration()
  {
  let mut cap = limits();
  cap.sessions_per_user = 2;
  let lab = lab(cap).await;
  let user = driver_with_car(&lab).await;
  let (_first, family) = lab.auth.issue_refresh(user.id, "127.0.0.1", "phone").await.expect("first");
  tokio::time::sleep(Duration::from_millis(20)).await;
  let (_second, _) = lab.auth.issue_refresh(user.id, "127.0.0.1", "pad").await.expect("second");
  plant_phone(&lab, "phone-session", Some(family.clone()), None).await;
  assert_eq!(lab.store.list_push("CAR1").await.expect("rows").len(), 1);
  let listed = lab.store.list_sessions_for_user(user.id).await.expect("sessions");
  assert!(listed.iter().any(|row| row.id == format!("t_{family}")), "the first family is listed");
  tokio::time::sleep(Duration::from_millis(20)).await;
  let (_third, _) = lab.auth.issue_refresh(user.id, "127.0.0.1", "desk").await.expect("third");
  let listed = lab.store.list_sessions_for_user(user.id).await.expect("sessions");
  assert!(!listed.iter().any(|row| row.id == format!("t_{family}")), "the oldest family was evicted");
  let rows = lab.store.list_push("CAR1").await.expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].sid.as_deref(), Some(family.as_str()));
  }

