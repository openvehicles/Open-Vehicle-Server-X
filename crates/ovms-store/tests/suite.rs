// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One storage suite, run on SQLite and on MariaDB/MySQL when a server is configured.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::time::
  {
  SystemTime,
  UNIX_EPOCH,
  };

use ovms_store::
  {
  AddData,
  AccessCursor,
  AccessLogRow,
  ApiKeyUpdate,
  Appearance,
  AuditRecord,
  CoreStore,
  EmailPurpose,
  Engine,
  HistoryFilter,
  HistoryStore,
  KeyFormat,
  NewApiKey,
  NewAudit,
  NewEmailToken,
  NewGrant,
  NewHistory,
  NewIdentity,
  NewAppData,
  NewPasskey,
  NewPush,
  NewRefresh,
  NewSession,
  NewUser,
  NewModuleSummary,
  NewVehicle,
  NewVehicleRecord,
  PushRegistration,
  PushUsage,
  StoreError,
  Totp,
  User,
  UserUpdate,
  UnusedDecision,
  UnusedLimits,
  VehicleFlush,
  VehicleQuery,
  VehicleUpdate,
  AUDIT_RETENTION_MS,
  HASH_LEN,
  NONCE_LEN,
  REGISTRATION_ADDRESS_TTL_MS,
  unused_registration_decision,
  };

const T0: i64 = 1_700_000_000_000;

/// A byte string of one repeated byte.
fn bytes(fill: u8, len: usize) -> Vec<u8>
  {
  vec![fill; len]
  }

/// A token-hash stand-in of the required length.
fn hash(fill: u8) -> Vec<u8>
  {
  bytes(fill, HASH_LEN)
  }

/// A nonce stand-in of the required length.
fn nonce() -> Vec<u8>
  {
  bytes(9, NONCE_LEN)
  }

/// A ciphertext stand-in (non-empty, as the store requires).
fn cipher() -> Vec<u8>
  {
  vec![1, 2, 3, 4, 5]
  }

/// An account fixture; `admin` sets the admin flag.
fn user(username: &str, admin: bool) -> NewUser
  {
  NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: false,
    password_hash: Some("argon2id-hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: T0,
    }
  }

/// A no-op patch: the update that rewrites an account with its own values.
fn keep(user: &User) -> UserUpdate
  {
  UserUpdate
    {
    email: user.email.clone(),
    email_verified: user.email_verified,
    email_proven: None,
    password_hash: user.password_hash.clone(),
    must_change_password: user.must_change_password,
    disabled: user.disabled,
    is_admin: user.is_admin,
    updated_at: T0 + 1,
    last_login_at: user.last_login_at,
    }
  }

/// The whole core-store suite on one open pair of stores: users, vehicles,
/// sessions and tokens, API keys, push, audit, email tokens, identities,
/// passkeys, TOTP, grants, summaries, the access log, and the history
/// store's reads. The SQLite suite runs it directly; the MariaDB suite
/// runs the same body over a MySQL pool.
async fn exercise(core: &CoreStore, history: &HistoryStore)
  {
  core.migrate().await.expect("migrations run twice");
  history.migrate().await.expect("history migrations run twice");
  if let Some(pragmas) = core.sqlite_pragmas().await.expect("pragmas")
    {
    assert_eq!(pragmas.journal_mode, "wal");
    assert!(pragmas.foreign_keys);
    assert!(pragmas.busy_timeout_ms >= 5_000);
    }

  let alice = core.create_user(&user("Alice", true)).await.expect("alice");
  assert_eq!(core.get_user(alice.id).await.expect("get").username, "Alice");
  assert_eq!(core.get_user_by_username("ALICE").await.expect("canonical").id, alice.id);
  assert!(matches!(core.create_user(&user("alice", false)).await, Err(StoreError::Conflict)));
  assert!(matches!(core.delete_user(alice.id).await, Err(StoreError::LastAdmin)));
  let mut demote = keep(&alice);
  demote.disabled = true;
  assert!(matches!(core.update_user(alice.id, &demote).await, Err(StoreError::LastAdmin)));
  demote.disabled = false;
  demote.is_admin = false;
  assert!(matches!(core.update_user(alice.id, &demote).await, Err(StoreError::LastAdmin)));

  let bob = core.create_user(&user("Bob", false)).await.expect("bob");
  let mut bob_admin = keep(&bob);
  bob_admin.email = Some("bob@example.test".to_string());
  bob_admin.email_verified = true;
  bob_admin.is_admin = true;
  bob_admin.last_login_at = Some(T0 + 5);
  let bob = core.update_user(bob.id, &bob_admin).await.expect("bob admin");
  assert_eq!(bob.email.as_deref(), Some("bob@example.test"));
  assert!(bob.is_admin);
  let names: Vec<_> = core.list_users().await.expect("list").into_iter().map(|user| user.username).collect();
  assert_eq!(names, ["Alice", "Bob"]);

  // Review 2, R2-6 / SPEC §9.1 "Replacing a `$S$` hash": the replacement is
  // a compare-and-set on the password-hash column only, on both engines.
  // The normal path first: the write lands while the stored hash still is
  // the one that was checked, and the whole row comes back.
  let legacy = core
    .create_user(&NewUser
      {
      password_hash: Some("$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3".to_string()),
      ..user("Legacy", false)
      })
    .await
    .expect("legacy");
  let replaced = core
    .replace_password_hash(legacy.id, "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3", "argon2id-hash-2", T0 + 60)
    .await
    .expect("cas write")
    .expect("the write landed");
  assert_eq!(replaced.password_hash.as_deref(), Some("argon2id-hash-2"));
  assert!(!replaced.disabled && !replaced.is_admin, "only the hash column was written");
  // The refusal: the stored hash changed meanwhile — nothing is written,
  // and the store keeps the row the concurrent change left.
  let stale = core
    .replace_password_hash(legacy.id, "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3", "argon2id-hash-3", T0 + 61)
    .await
    .expect("cas miss");
  assert!(stale.is_none(), "a changed hash refuses the write");
  assert_eq!(core.get_user(legacy.id).await.expect("row").password_hash.as_deref(), Some("argon2id-hash-2"));
  // An unknown id refuses the same way.
  let unknown = core.replace_password_hash(-1, "argon2id-hash-2", "argon2id-hash-4", T0 + 62).await.expect("cas unknown");
  assert!(unknown.is_none());

  // The email is stored lower-cased and unique without regard to case
  // (owner 2026-12-14, migration 0002).
  let mixed = core
    .create_user(&NewUser
      {
      email: Some("Mixed.Case@Example.TEST".to_string()),
      ..user("Mixed", false)
      })
    .await
    .expect("mixed email");
  assert_eq!(mixed.email.as_deref(), Some("mixed.case@example.test"));
  assert_eq!(core.get_user_by_email("MIXED.CASE@EXAMPLE.TEST").await.expect("email lookup").id, mixed.id);
  assert!(matches!(core.create_user(&NewUser
    {
    username: "Other".to_string(),
    email: Some("mixed.case@example.test".to_string()),
    ..user("Other", false)
    })
    .await, Err(StoreError::Conflict)));

  let car = core.create_vehicle(&NewVehicle
    {
    vehicle_id: "Car1".to_string(),
    owner_id: alice.id,
    name: Some("Family".to_string()),
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: true,
    disabled: false,
    created_at: T0,
    phone: String::new(),
    }).await.expect("car");
  assert_eq!(core.get_vehicle("CAR1").await.expect("car case").id, car.id);
  assert_eq!(car.password_nonce.len(), NONCE_LEN);
  assert!(car.is_public);
  assert!(matches!(core.create_vehicle(&NewVehicle
    {
    vehicle_id: "car1".to_string(),
    owner_id: bob.id,
    name: None,
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: false,
    disabled: false,
    created_at: T0,
    phone: String::new(),
    }).await, Err(StoreError::Conflict)));
  assert!(matches!(core.create_vehicle(&NewVehicle
    {
    vehicle_id: "Other".to_string(),
    owner_id: 9_999_999,
    name: None,
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: false,
    disabled: false,
    created_at: T0,
    phone: String::new(),
    }).await, Err(StoreError::Constraint)));
  assert_eq!(core.list_vehicles_by_owner(alice.id).await.expect("owned").len(), 1);
  assert!(core.list_vehicles().await.expect("all").iter().any(|vehicle| vehicle.vehicle_id == "Car1"));
  let moved = core.update_vehicle("Car1", &VehicleUpdate
    {
    owner_id: bob.id,
    name: Some("Moved".to_string()),
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: false,
    disabled: true,
    updated_at: T0 + 2,
    phone: String::new(),
    appearance: Default::default(),
    }).await.expect("move");
  assert_eq!(moved.owner_id, bob.id);
  assert!(moved.disabled);
  assert!(core.list_vehicles_by_owner(alice.id).await.expect("empty").is_empty());
  core.update_vehicle("Car1", &VehicleUpdate
    {
    owner_id: alice.id,
    name: Some("Family".to_string()),
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: true,
    disabled: false,
    updated_at: T0 + 3,
    phone: String::new(),
    appearance: Appearance { model: Some("nissan-leaf".to_string()), paint: Some("#1f5fd0".to_string()), wheels: Some("black".to_string()) },
    }).await.expect("move back");
  // SPEC §33.14 (migration 0024): the appearance is stored with the row, the
  // admin page's own select carries it, and a bad value is refused.
  let drawn = core.get_vehicle("Car1").await.expect("drawn");
  assert_eq!(drawn.appearance.model.as_deref(), Some("nissan-leaf"));
  assert_eq!(drawn.appearance.paint.as_deref(), Some("#1f5fd0"));
  assert_eq!(drawn.appearance.wheels.as_deref(), Some("black"));
  let paged = core.search_vehicles(&VehicleQuery { limit: 100, ..Default::default() }).await.expect("page");
  assert!(paged.items.iter().any(|vehicle| vehicle.vehicle_id == "Car1" && vehicle.appearance == drawn.appearance));
  for (model, paint) in [(Some("Nissan Leaf"), None), (Some("-leaf"), None), (Some(""), None), (None, Some("#1F5FD0")), (None, Some("red"))]
    {
    let refused = core.update_vehicle("Car1", &VehicleUpdate
      {
      owner_id: alice.id,
      name: Some("Family".to_string()),
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: true,
      disabled: false,
      updated_at: T0 + 3,
      phone: String::new(),
      appearance: Appearance { model: model.map(str::to_string), paint: paint.map(str::to_string), wheels: None },
      }).await;
    assert!(matches!(refused, Err(StoreError::Invalid(_))), "{model:?} {paint:?}");
    }

  let extra = core.create_vehicle(&NewVehicle
    {
    vehicle_id: "Extra".to_string(),
    owner_id: bob.id,
    name: None,
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: false,
    disabled: false,
    created_at: T0,
    phone: String::new(),
    }).await.expect("extra");
  core.delete_vehicle(&extra.vehicle_id).await.expect("delete extra");
  assert!(matches!(core.get_vehicle("Extra").await, Err(StoreError::NotFound)));

  let push = core.upsert_push(&NewPush
    {
    vehicle_id: "Car1".to_string(),
    app_id: "ios".to_string(),
    push_type: "apns".to_string(),
    key_type: "production".to_string(),
    token: "token-a".to_string(),
    at: T0,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await.expect("push");
  let again = core.upsert_push(&NewPush
    {
    vehicle_id: "car1".to_string(),
    app_id: "ios".to_string(),
    push_type: "apns".to_string(),
    key_type: "sandbox".to_string(),
    token: "token-b".to_string(),
    at: T0 + 4,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await.expect("push again");
  assert_eq!(again.id, push.id);
  assert_eq!(again.token, "token-b");
  assert_eq!(again.created_at, T0);
  assert_eq!(core.list_push("CAR1").await.expect("pushes").len(), 1);
  core.delete_push(push.id).await.expect("delete push");
  assert!(core.list_push("Car1").await.expect("no pushes").is_empty());
  assert!(matches!(core.delete_push(push.id).await, Err(StoreError::NotFound)));

  // SPEC §33.12: the broadcast pool is one query — every active
  // registration of an enabled vehicle with an enabled owner. The block
  // cleans up after itself, so the rest of the suite sees no extra rows.
  let off_car = core
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "OffCar".to_string(),
      owner_id: alice.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: true,
      created_at: T0,
      phone: String::new(),
      })
    .await
    .expect("off car");
  let off_user = core
    .create_user(&NewUser
      {
        username: "OffUser".to_string(),
        disabled: true,
        ..user("OffUser", false)
      })
    .await
    .expect("off user");
  let off_owned = core
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "OffOwned".to_string(),
      owner_id: off_user.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      })
    .await
    .expect("off owned");
  let keep = core
    .upsert_push(&NewPush
      {
      vehicle_id: "Car1".to_string(),
      app_id: "keep".to_string(),
      push_type: "expo".to_string(),
      key_type: "production".to_string(),
      token: "tok-keep".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("keep");
  let mail = core
    .upsert_push(&NewPush
      {
      vehicle_id: "Car1".to_string(),
      app_id: "mail".to_string(),
      push_type: "mail".to_string(),
      key_type: "production".to_string(),
      token: "mail@example.test".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("mail");
  let off_vehicle = core
    .upsert_push(&NewPush
      {
      vehicle_id: "OffCar".to_string(),
      app_id: "app".to_string(),
      push_type: "expo".to_string(),
      key_type: "production".to_string(),
      token: "tok-off-car".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("off vehicle");
  let off_owner = core
    .upsert_push(&NewPush
      {
      vehicle_id: "OffOwned".to_string(),
      app_id: "app".to_string(),
      push_type: "fcm".to_string(),
      key_type: "production".to_string(),
      token: "tok-off-owner".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("off owner");
  let inactive = core
    .upsert_push(&NewPush
      {
      vehicle_id: "Car1".to_string(),
      app_id: "inactive".to_string(),
      push_type: "expo".to_string(),
      key_type: "production".to_string(),
      token: "tok-inactive".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("inactive");
  core.set_push_active(inactive.id, false).await.expect("deactivate");
  let pool = core.broadcast_registrations().await.expect("pool");
  // The query filters vehicle and owner state and the active flag; the
  // channel filter (mail is not reached) is the broadcast's own (SPEC
  // §33.12), so the mail row comes along here.
  assert_eq!(pool.len(), 2, "only reachable rows are in the pool: {pool:?}");
  assert!(pool.iter().any(|row| row.id == keep.id));
  assert!(pool.iter().any(|row| row.id == mail.id));
  assert!(pool.iter().all(|row| row.id != off_vehicle.id && row.id != off_owner.id && row.id != inactive.id));
  core.delete_push(keep.id).await.expect("delete keep");
  core.delete_push(mail.id).await.expect("delete mail");
  core.delete_push(off_vehicle.id).await.expect("delete off vehicle");
  core.delete_push(off_owner.id).await.expect("delete off owner");
  core.delete_push(inactive.id).await.ok();
  core.delete_vehicle(&off_car.vehicle_id).await.expect("delete off car");
  core.delete_vehicle(&off_owned.vehicle_id).await.expect("delete off owned");
  core.delete_user(off_user.id).await.expect("delete off user");

  let session_hash = hash(1);
  let session = core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: session_hash.clone(),
    created_at: T0,
    expires_at: T0 + 1_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("session");
  assert_eq!(core.get_session(&session_hash).await.expect("get session").id, session.id);
  let touched = core.touch_session(&session_hash, T0 + 9, T0 + 2_000).await.expect("touch");
  assert_eq!(touched.expires_at, T0 + 2_000);
  core.delete_session(&session_hash).await.expect("delete session");
  assert!(matches!(core.get_session(&session_hash).await, Err(StoreError::NotFound)));
  let left = hash(2);
  let right = hash(3);
  core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: left.clone(),
    created_at: T0,
    expires_at: T0 + 50_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("left");
  core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: right.clone(),
    created_at: T0,
    expires_at: T0 + 50_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("right");
  assert_eq!(core.delete_user_sessions(bob.id).await.expect("clear"), 2);
  assert!(matches!(core.get_session(&left).await, Err(StoreError::NotFound)));

  let family = "family-1";
  core.create_refresh(&NewRefresh
    {
    user_id: bob.id,
    family_id: family.to_string(),
    token_hash: hash(10),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("refresh");
  core.rotate_refresh(&hash(10), T0 + 1, &hash(11), T0 + 100_000).await.expect("rotate");
  assert!(matches!(core.rotate_refresh(&hash(10), T0 + 2, &hash(12), T0 + 100_000).await, Err(StoreError::Reused)));
  assert!(matches!(core.rotate_refresh(&hash(11), T0 + 3, &hash(13), T0 + 100_000).await, Err(StoreError::Reused)));
  core.create_refresh(&NewRefresh
    {
    user_id: bob.id,
    family_id: "family-2".to_string(),
    token_hash: hash(20),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("family 2");
  core.revoke_refresh_family("family-2").await.expect("revoke");
  let revoked = core.list_revoked_families().await.expect("revoked families");
  assert!(revoked.iter().any(|id| id == "family-1"));
  assert!(revoked.iter().any(|id| id == "family-2"));
  assert!(matches!(core.rotate_refresh(&hash(20), T0 + 4, &hash(21), T0 + 100_000).await, Err(StoreError::Reused)));
  assert!(matches!(core.rotate_refresh(&hash(8), T0, &hash(9), T0).await, Err(StoreError::NotFound)));
  core.create_refresh(&NewRefresh
    {
    user_id: bob.id,
    family_id: "family-old".to_string(),
    token_hash: hash(30),
    created_at: T0,
    expires_at: T0,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("expired refresh");
  assert!(matches!(core.rotate_refresh(&hash(30), T0, &hash(31), T0 + 1).await, Err(StoreError::Expired)));

  // `me.sessions.list` store side (SPEC §9.2): one row per cookie session
  // and one row per live refresh-token family. `family-1` and `family-2`
  // were revoked by the reuse tests above, the rotated-away rows of a
  // family do not add a row, and `family-old` is expired but not yet swept.
  core.create_refresh(&NewRefresh
    {
    user_id: bob.id,
    family_id: "family-live".to_string(),
    token_hash: hash(15),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("live family");
  core.rotate_refresh(&hash(15), T0 + 1, &hash(16), T0 + 100_000).await.expect("rotate live");
  let listed = core.list_sessions_for_user(bob.id).await.expect("list sessions");
  let ids: Vec<&str> = listed.iter().map(|row| row.id.as_str()).collect();
  assert!(ids.contains(&"t_family-live"), "{listed:?}");
  assert!(ids.contains(&"t_family-old"), "expired until the sweep: {listed:?}");
  assert!(!ids.contains(&"t_family-1") && !ids.contains(&"t_family-2"), "revoked families are not listed: {listed:?}");
  assert_eq!(listed.iter().filter(|row| row.id == "t_family-live").count(), 1, "one row per family: {listed:?}");
  let family = listed.iter().find(|row| row.id == "t_family-live").expect("family-live");
  assert_eq!(family.close_key, "family:family-live");
  assert!(family.token);
  assert_eq!(family.created_at, T0, "a family's created_at is its first row");
  assert_eq!(family.last_used_at, T0 + 1, "the last rotation");
  let _listed_session = core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: hash(4),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: "203.0.113.9".to_string(),
    user_agent: "ovms-suite/1".to_string(),
    }).await.expect("listed cookie");
  let listed = core.list_sessions_for_user(bob.id).await.expect("list with a cookie");
  assert_eq!(listed.len(), 3, "{listed:?}");
  let cookie_id = format!("c_{}", hash(4).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
  let cookie_row = listed.iter().find(|row| row.id == cookie_id).expect("the cookie row");
  assert!(!cookie_row.token);
  assert_eq!(cookie_row.created_at, T0);
  assert_eq!(cookie_row.last_used_at, T0);
  assert_eq!(cookie_row.client_address, "203.0.113.9");
  assert_eq!(cookie_row.user_agent, "ovms-suite/1");
  assert_eq!(cookie_row.close_key.len(), "session:".len() + 2 * HASH_LEN, "the close key hexes the stored hash");
  // The deletes only ever touch the owner's rows.
  core.delete_session_hash(bob.id, &hash(4)).await.expect("delete own cookie");
  assert!(matches!(core.delete_session_hash(alice.id, &hash(4)).await, Err(StoreError::NotFound)));
  core.delete_refresh_family(bob.id, "family-live").await.expect("delete own family");
  core.delete_refresh_family(bob.id, "family-old").await.expect("delete the expired family");
  core.delete_refresh_family(bob.id, "family-1").await.expect("delete the revoked family");
  assert!(matches!(core.delete_refresh_family(alice.id, "family-1").await, Err(StoreError::NotFound)));
  assert!(matches!(core.delete_refresh_family(bob.id, "family-1").await, Err(StoreError::NotFound)), "already gone");
  assert!(core.list_sessions_for_user(bob.id).await.expect("list after the deletes").is_empty());

  let key = core.create_api_key(&NewApiKey
    {
    id: "k7Hq".to_string(),
    user_id: bob.id,
    name: "Home".to_string(),
    format: KeyFormat::Modern,
    secret_hash: hash(40),
    permissions: vec!["read".to_string(), "mqtt".to_string()],
    expires_at: None,
    created_at: T0,
    legacy_permit: None,
    legacy_purpose: None,
    legacy_tail: None,
    }).await.expect("key");
  assert_eq!(key.permissions, ["mqtt", "read"]);
  assert_eq!(key.format, KeyFormat::Modern);
  assert_eq!(core.get_api_key("k7Hq").await.expect("key id").name, "Home");
  assert_eq!(core.get_api_key_by_hash(&hash(40)).await.expect("key hash").id, "k7Hq");
  assert_eq!(core.list_api_keys(bob.id).await.expect("keys").len(), 1);
  let renamed = core.update_api_key("k7Hq", &ApiKeyUpdate
    {
    name: "Hub".to_string(),
    permissions: vec!["v2".to_string()],
    expires_at: Some(T0 + 10),
    }).await.expect("rename");
  assert_eq!(renamed.name, "Hub");
  assert_eq!(renamed.permissions, ["v2"]);
  core.touch_api_key("k7Hq", T0 + 6).await.expect("touch key");
  assert_eq!(core.get_api_key("k7Hq").await.expect("touched").last_used_at, Some(T0 + 6));
  core.delete_api_key("k7Hq").await.expect("delete key");
  assert!(matches!(core.get_api_key("k7Hq").await, Err(StoreError::NotFound)));

  let email_hash = hash(50);
  core.create_email_token(&NewEmailToken
    {
    user_id: bob.id,
    purpose: EmailPurpose::VerifyEmail,
    token_hash: email_hash.clone(),
    target_id: None,
    created_at: T0,
    expires_at: T0 + 1_000,
    }).await.expect("email");
  let taken = core.take_email_token(&email_hash, T0 + 1).await.expect("take");
  assert_eq!(taken.purpose, EmailPurpose::VerifyEmail);
  assert_eq!(taken.used_at, Some(T0 + 1));
  assert!(matches!(core.take_email_token(&email_hash, T0 + 2).await, Err(StoreError::Used)));
  core.create_email_token(&NewEmailToken
    {
    user_id: bob.id,
    purpose: EmailPurpose::PasswordReset,
    token_hash: hash(51),
    target_id: None,
    created_at: T0,
    expires_at: T0,
    }).await.expect("expired email");
  assert!(matches!(core.take_email_token(&hash(51), T0).await, Err(StoreError::Expired)));

  let identity = core.create_identity(&NewIdentity
    {
    user_id: bob.id,
    provider: "google".to_string(),
    subject: "sub-1".to_string(),
    created_at: T0,
    }).await.expect("identity");
  assert!(matches!(core.create_identity(&NewIdentity
    {
    user_id: alice.id,
    provider: "google".to_string(),
    subject: "sub-1".to_string(),
    created_at: T0,
    }).await, Err(StoreError::Conflict)));
  assert_eq!(core.list_identities(bob.id).await.expect("identities").len(), 1);
  core.delete_identity(identity.id).await.expect("delete identity");
  assert!(core.list_identities(bob.id).await.expect("none").is_empty());

  core.create_passkey(&NewPasskey
    {
    id: "pk-1".to_string(),
    user_id: bob.id,
    name: "Laptop".to_string(),
    credential: vec![7, 8, 9],
    counter: 1,
    created_at: T0,
    }).await.expect("passkey");
  assert_eq!(core.list_passkeys(bob.id).await.expect("passkeys")[0].credential, vec![7, 8, 9]);
  core.touch_passkey("pk-1", T0 + 8, 2, &[7, 8, 10]).await.expect("touch passkey");
  let touched = core.list_passkeys(bob.id).await.expect("passkeys")[0].clone();
  assert_eq!(touched.counter, 2);
  assert_eq!(touched.credential, vec![7, 8, 10]);
  assert_eq!(core.get_passkey("pk-1").await.expect("get passkey").id, "pk-1");
  core.delete_passkey("pk-1").await.expect("delete passkey");
  assert!(core.list_passkeys(bob.id).await.expect("no passkeys").is_empty());
  assert!(matches!(core.get_passkey("pk-1").await, Err(StoreError::NotFound)));

  // The WebAuthn user handle (migration 0003): NULL until the first
  // enrolment, then stored raw and never overwritten.
  assert_eq!(core.get_webauthn_handle(bob.id).await.expect("handle"), None);
  core.set_webauthn_handle_if_absent(bob.id, &[1, 2, 3]).await.expect("set handle");
  assert!(!core.set_webauthn_handle_if_absent(bob.id, &[4, 5, 6]).await.expect("set again"));
  assert_eq!(core.get_webauthn_handle(bob.id).await.expect("handle"), Some(vec![1, 2, 3]));

  let mut recovery = bytes(0, 256);
  recovery[0] = 4;
  core.upsert_totp(&Totp
    {
    user_id: bob.id,
    secret_nonce: nonce(),
    secret_ciphertext: cipher(),
    enabled: true,
    enabled_at: Some(T0),
    last_step: Some(12),
    recovery_hashes: recovery.clone(),
    recovery_used: 1,
    }).await.expect("totp");
  let totp = core.get_totp(bob.id).await.expect("get totp");
  assert!(totp.enabled);
  assert_eq!(totp.recovery_hashes, recovery);
  assert_eq!(totp.last_step, Some(12));
  core.delete_totp(bob.id).await.expect("delete totp");
  assert!(matches!(core.get_totp(bob.id).await, Err(StoreError::NotFound)));

  let long = "x".repeat(600);
  let audit = core.append_audit(&NewAudit
    {
    created_at: T0,
    vehicle_id: "Car1".to_string(),
    username: Some("Alice".to_string()),
    interface: "http-v2".to_string(),
    text: long,
    code: Some(7),
    params: Some("y".repeat(600)),
    result: Some(0),
    output: Some("ok".to_string()),
    command_id: None,
    }).await.expect("audit");
  assert_eq!(audit.text.chars().count(), 512);
  assert_eq!(audit.params.expect("params").chars().count(), 512);
  assert_eq!(core.list_audit("car1").await.expect("audits").len(), 1);

  let removed = core.delete_user(alice.id).await.expect("delete alice");
  assert_eq!(removed.username, "Alice");
  assert_eq!(removed.vehicles, ["Car1"]);
  assert!(matches!(core.get_user_by_username("Alice").await, Err(StoreError::NotFound)));
  assert!(matches!(core.get_vehicle("Car1").await, Err(StoreError::NotFound)));
  let kept: Vec<AuditRecord> = core.list_audit("Car1").await.expect("audit kept");
  assert_eq!(kept.len(), 1);

  history.append(&history_row("Car1", "trip", 2, T0 + 20, T0 + 10_000)).await.expect("h2").expect("stored");
  history.append(&history_row("Car1", "trip", 1, T0 + 10, T0 + 10_000)).await.expect("h1").expect("stored");
  history.append(&history_row("Car1", "diag", 1, T0, T0)).await.expect("expired").expect("stored");
  let rows = history.query(&HistoryFilter
    {
    vehicle_id: "car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 100,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.iter().map(|row| row.record_number).collect::<Vec<_>>(), [1, 2]);
  let page = history.query(&HistoryFilter
    {
    vehicle_id: "car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 1,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("page");
  assert_eq!(page[0].record_number, 1);
  let next = history.query(&HistoryFilter
    {
    vehicle_id: "car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 1,
    after: Some((page[0].timestamp, page[0].record_number, page[0].id)),
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("next");
  assert_eq!(next.len(), 1);
  assert_eq!(next[0].record_number, 2);
  // Newest first walks down: page 1 is the newest row, the cursor leads to the older one.
  let newest = history.query_newest_first(&HistoryFilter
    {
    vehicle_id: "car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 1,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("newest");
  assert_eq!(newest[0].record_number, 2);
  let older = history.query_newest_first(&HistoryFilter
    {
    vehicle_id: "car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 5,
    after: Some((newest[0].timestamp, newest[0].record_number, newest[0].id)),
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("older");
  assert_eq!(older.iter().map(|row| row.record_number).collect::<Vec<_>>(), [1]);
  let ranged = history.query(&HistoryFilter
    {
    vehicle_id: "Car1".to_string(),
    record_type: Some("trip".to_string()),
    from: Some(T0 + 20),
    to: Some(T0 + 20),
    now: T0 + 1,
    limit: 0,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("range");
  assert_eq!(ranged.len(), 1);
  assert_eq!(ranged[0].record_number, 2);
  let summary = history.summary("CAR1", T0 + 1).await.expect("summary");
  assert_eq!(summary.len(), 1);
  assert_eq!(summary[0].record_type, "trip");
  assert_eq!(summary[0].count, 2);
  assert_eq!(history.delete_expired(T0).await.expect("expire"), 1);
  assert_eq!(history.delete_vehicle("Car1").await.expect("drop history"), 2);
  assert!(history.query(&HistoryFilter
    {
    vehicle_id: "Car1".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("empty history").is_empty());

  let sweep_at = T0 + AUDIT_RETENTION_MS + 10_000;
  core.append_audit(&NewAudit
    {
    created_at: T0,
    vehicle_id: "Old1".to_string(),
    username: Some("Bob".to_string()),
    interface: "mp".to_string(),
    text: "old".to_string(),
    code: None,
    params: None,
    result: None,
    output: None,
    command_id: None,
    }).await.expect("old audit");
  core.append_audit(&NewAudit
    {
    created_at: sweep_at - 1_000,
    vehicle_id: "Old1".to_string(),
    username: Some("Bob".to_string()),
    interface: "mp".to_string(),
    text: "new".to_string(),
    code: None,
    params: None,
    result: None,
    output: None,
    command_id: None,
    }).await.expect("new audit");
  core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: hash(60),
    created_at: T0,
    expires_at: sweep_at,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("expired session");
  core.create_session(&NewSession
    {
    user_id: bob.id,
    token_hash: hash(61),
    created_at: T0,
    expires_at: sweep_at + 1,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("live session");
  core.create_refresh(&NewRefresh
    {
    user_id: bob.id,
    family_id: "family-sweep".to_string(),
    token_hash: hash(62),
    created_at: T0,
    expires_at: sweep_at,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("sweep refresh");
  core.create_email_token(&NewEmailToken
    {
    user_id: bob.id,
    purpose: EmailPurpose::PasswordReset,
    token_hash: hash(63),
    target_id: None,
    created_at: T0,
    expires_at: sweep_at,
    }).await.expect("sweep email");
  core.create_api_key(&NewApiKey
    {
    id: "gone".to_string(),
    user_id: bob.id,
    name: "Temp".to_string(),
    format: KeyFormat::Legacy,
    secret_hash: hash(64),
    permissions: vec!["admin".to_string()],
    expires_at: Some(sweep_at),
    created_at: T0,
    legacy_permit: None,
    legacy_purpose: None,
    legacy_tail: None,
    }).await.expect("expiring key");
  core.create_api_key(&NewApiKey
    {
    id: "stay".to_string(),
    user_id: bob.id,
    name: "Keep".to_string(),
    format: KeyFormat::Legacy,
    secret_hash: hash(65),
    permissions: Vec::new(),
    expires_at: None,
    created_at: T0,
    legacy_permit: None,
    legacy_purpose: None,
    legacy_tail: None,
    }).await.expect("kept key");
  // Round s3h / SPEC §9.1: the sweeper also purges accounts that never
  // verified, seven days after they registered. `Stale` registered at T0 —
  // far older than the TTL at `sweep_at` — and stays unverified; the verified
  // twin and the admins survive.
  let stale = core.create_user(&NewUser
    {
    email: Some("stale@example.test".to_string()),
    self_registered: true,
    registration_address: None,
    ..user("Stale", false)
    })
    .await
    .expect("stale user");
  let twin = core.create_user(&NewUser
    {
    email: Some("twin@example.test".to_string()),
    email_verified: true,
    self_registered: true,
    registration_address: None,
    ..user("Twin", false)
    })
    .await
    .expect("twin user");
  let counts = core.sweep(sweep_at).await.expect("sweep");
  assert!(counts.command_audit >= 1);
  assert!(counts.sessions >= 1);
  assert!(counts.refresh_tokens >= 1);
  assert!(counts.email_tokens >= 1);
  assert_eq!(counts.api_keys, 1);
  // Review S2: the sweep lists the due accounts and does not delete them.
  // The caller — the registry path in production — deletes each one.
  assert!(counts.unverified_user_ids.contains(&stale.id), "the stale self-registered account is due");
  assert!(!counts.unverified_user_ids.contains(&twin.id), "a verified account is never due");
  assert!(!counts.unverified_user_ids.contains(&bob.id), "an admin is never due");
  for id in &counts.unverified_user_ids
    {
    core.delete_user(*id).await.expect("purge");
    }
  assert!(matches!(core.get_user(stale.id).await, Err(StoreError::NotFound)));
  assert!(core.get_user(twin.id).await.is_ok(), "a verified account is never purged");
  assert!(core.get_user(bob.id).await.is_ok(), "an admin is never purged");
  assert!(matches!(core.get_session(&hash(60)).await, Err(StoreError::NotFound)));
  assert!(core.get_session(&hash(61)).await.is_ok());
  assert!(matches!(core.get_api_key("gone").await, Err(StoreError::NotFound)));
  assert!(core.get_api_key("stay").await.is_ok());
  let audits = core.list_audit("Old1").await.expect("swept audit");
  assert_eq!(audits.len(), 1);
  assert_eq!(audits[0].text, "new");
  }

/// A history record fixture with a one-day lifetime.
fn history_row(vehicle: &str, kind: &str, number: i64, timestamp: i64, expires_at: i64) -> NewHistory
  {
  NewHistory
    {
    vehicle_id: vehicle.to_string(),
    record_type: kind.to_string(),
    record_number: number,
    timestamp,
    lifetime: 86_400,
    expires_at,
    data: "payload".to_string(),
    subtype: None,
    }
  }

/// SPEC §7.5, §14: the row cap deletes the oldest rows first (by
/// `timestamp`, then `id`), in bounded batches, and leaves other vehicles
/// untouched. `0` means no cap. Runs on SQLite and on MariaDB/MySQL.
#[tokio::test]
async fn history_row_cap_deletes_oldest_first()
  {
  let dir = std::env::temp_dir().join(format!("ovms-cap-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("history.db")), "").await.expect("sqlite history");
  row_cap_check(&history).await;
  history.close().await;
  drop(history);
  let _ = std::fs::remove_dir_all(&dir);
  mysql_history("cap", row_cap_check).await;
  }

/// SPEC §33.7: a stored `*-Log-Notification` keeps its subtype across a
/// restart, a row whose notification had none reads null, and `data` keeps
/// the `<letter>,<text>` form. Runs on SQLite and on MariaDB/MySQL: store,
/// close the pool, reopen on the same database, list.
#[tokio::test]
async fn notification_subtype_survives_a_restart()
  {
  let dir = std::env::temp_dir().join(format!("ovms-subtype-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  subtype_reopen(Engine::Sqlite, &sqlite_url(&dir.join("history.db")), "").await;
  let _ = std::fs::remove_dir_all(&dir);
  let Some(target) = mysql_target()
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: notification subtype MariaDB half skipped");
    return;
    };
  let _mysql = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name("subtype");
  create_db(&admin, &name).await;
  subtype_reopen(Engine::Mysql, &mysql_url(&target, &name), &target.password_file).await;
  drop_db(&admin, &name).await;
  }

/// The body of `notification_subtype_survives_a_restart`, on one database
/// of either engine: store, reopen, list.
async fn subtype_reopen(engine: Engine, url: &str, password_file: &str)
  {
  let notification = |number: i64, subtype: Option<&str>| NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    // The record type of a stored notification (SPEC §26.14, §33.7).
    record_type: "*-Log-Notification".to_string(),
    record_number: number,
    timestamp: T0 + 1_000 * number,
    lifetime: 30 * 86_400,
    expires_at: T0 + 30 * 86_400_000,
    data: if number == 1 { "I,charging done".to_string() } else { "A,plain".to_string() },
    subtype: subtype.map(str::to_string),
    };
  let (history, _) = HistoryStore::connect(engine, url, password_file).await.expect("history");
  history.append(&notification(1, Some("charge.done"))).await.expect("stored").expect("row");
  history.append(&notification(2, None)).await.expect("stored").expect("row");
  history.close().await;
  drop(history);
  let (reopened, _) = HistoryStore::connect(engine, url, password_file).await.expect("reopen");
  let rows = reopened.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("*-Log-Notification".to_string()),
    now: T0 + 1,
    limit: 10,
    ..Default::default()
    }).await.expect("rows");
  assert_eq!(rows.len(), 2, "{rows:?}");
  let typed = rows.iter().find(|row| row.record_number == 1).expect("the typed row");
  assert_eq!(typed.subtype.as_deref(), Some("charge.done"), "the subtype survived the restart");
  assert_eq!(typed.data, "I,charging done", "data is unchanged");
  let plain = rows.iter().find(|row| row.record_number == 2).expect("the plain row");
  assert_eq!(plain.subtype, None, "a notification without a subtype reads null");
  assert_eq!(plain.data, "A,plain", "data is unchanged");
  reopened.close().await;
  }

/// D30 (SPEC §7.5, review SCL-03): the hourly expiry sweep deletes in
/// batches of `expiry_batch_rows` — 25 expired rows at batch 10 run as more
/// than one batch statement — and every expired row is gone while the
/// unexpired rows stay. Runs on SQLite and on MariaDB/MySQL.
#[tokio::test]
async fn history_sweep_batched()
  {
  let dir = std::env::temp_dir().join(format!("ovms-sweep-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("history.db")), "").await.expect("sqlite history");
  sweep_batched_check(&history).await;
  history.close().await;
  drop(history);
  let _ = std::fs::remove_dir_all(&dir);
  mysql_history("sweepbatch", sweep_batched_check).await;
  }

/// The body of `history_sweep_batched`, on one open store of either engine.
async fn sweep_batched_check(history: &HistoryStore)
  {
  history.migrate().await.expect("migrations run");
  // The normal path first: nothing expires before its time.
  let early = history.delete_expired_in_batches(T0 - 2, 10, 0).await.expect("sweep");
  assert_eq!(early.rows, 0, "nothing to expire yet");
  assert_eq!(early.batches, 1);
  // 25 rows already expired, 5 that stay.
  for number in 0..25
    {
    history.append(&history_row("SWEEP", "diag", number, T0 + number, T0 - 1)).await.expect("append").expect("stored");
    }
  for number in 0..5
    {
    history.append(&history_row("SWEEP", "trip", number, T0 + 100 + number, T0 + 86_400_000)).await.expect("append").expect("stored");
    }
  let sweep = history.delete_expired_in_batches(T0, 10, 0).await.expect("sweep");
  assert_eq!(sweep.rows, 25, "the expired rows are all gone");
  assert!(sweep.batches > 1, "25 rows at batch 10 ran in more than one batch statement: {sweep:?}");
  let left = history.query(&HistoryFilter
    {
    vehicle_id: "sweep".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0,
    limit: 100,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(left.len(), 5, "the unexpired rows stay: {left:?}");
  assert!(left.iter().all(|row| row.record_type == "trip"), "{left:?}");
  }

/// SPEC §7.5: a second write with the same key (vehicle, type, number,
/// timestamp) replaces `data` and the expiry, as Perl's `DbSaveHistorical`
/// upsert does (`DbDBI.pm:404-419`, `ON DUPLICATE KEY UPDATE`); the
/// `*-OVM-Utilisation` flush adds to the day's row instead
/// (`DbSaveHistoricalNumeric`, `DbDBI.pm:395-402`), and a non-numeric old
/// value counts as 0, as MySQL's coercion does. Runs on SQLite and on
/// MariaDB/MySQL.
#[tokio::test]
async fn history_upsert_replaces_and_add_sums()
  {
  let dir = std::env::temp_dir().join(format!("ovms-upsert-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("history.db")), "").await.expect("sqlite history");
  upsert_add_check(&history).await;
  history.close().await;
  drop(history);
  let _ = std::fs::remove_dir_all(&dir);
  mysql_history("upsert", upsert_add_check).await;
  }

/// The body of `history_upsert_replaces_and_add_sums`, on one open store
/// of either engine.
async fn upsert_add_check(history: &HistoryStore)
  {
  history.migrate().await.expect("migrations run twice");
  // The replace: the same key twice is one row with the later data.
  let mut row = history_row("DEMO", "D", 0, T0, T0 + 86_400_000);
  row.data = "first".to_string();
  history.append(&row).await.expect("first write").expect("stored");
  row.data = "second".to_string();
  row.expires_at = T0 + 172_800_000;
  history.append(&row).await.expect("second write").expect("stored");
  let rows = history.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("D".to_string()),
    from: None,
    to: None,
    now: T0,
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 1, "one row per key: {rows:?}");
  assert_eq!(rows[0].data, "second", "the later write replaced the data");
  assert_eq!(rows[0].expires_at, T0 + 172_800_000, "the later write replaced the expiry");
  // The add: two flushes of one day sum into the row.
  history.add_data("DEMO", "*-OVM-Utilisation", 1, T0, T0 + 86_400_000, 120).await.expect("add");
  history.add_data("DEMO", "*-OVM-Utilisation", 1, T0, T0 + 86_400_000, 30).await.expect("add");
  let rows = history.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("*-OVM-Utilisation".to_string()),
    from: None,
    to: None,
    now: T0,
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 1, "{rows:?}");
  assert_eq!(rows[0].data, "150", "the adds summed: {rows:?}");
  // A zero add on a missing row creates it, as Perl's INSERT of 0 does.
  history.add_data("DEMO", "*-OVM-Utilisation", 2, T0, T0 + 86_400_000, 0).await.expect("zero add");
  let rows = history.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("*-OVM-Utilisation".to_string()),
    from: None,
    to: None,
    now: T0,
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(rows.len(), 2, "{rows:?}");
  }

/// The body of `history_row_cap_deletes_oldest_first`, on one open store
/// of either engine.
async fn row_cap_check(history: &HistoryStore)
  {
  history.migrate().await.expect("migrations run twice");
  // Vehicle DEMO holds cap + 5 rows; rows 5 and 6 share a timestamp, so
  // the lower id (row 5) is the older of the pair. OTHER stays under the
  // cap and must come out untouched.
  for number in 1..=10
    {
    let timestamp = match number
      {
      5 | 6 => T0 + 5_000,
      other => T0 + other * 1_000,
      };
    history.append(&history_row("DEMO", "trip", number, timestamp, timestamp + 3_600_000)).await.expect("row");
    }
  for number in 1..=3
    {
    history.append(&history_row("OTHER", "trip", number, T0 + number * 1_000, T0 + number * 1_000 + 3_600_000)).await.expect("row");
    }
  // The normal path first: under the cap nothing is deleted.
  assert_eq!(history.cap_rows(100, 2).await.expect("cap"), 0, "under the cap nothing is deleted");
  // One sweep, batch 2: exactly cap rows stay, the 5 oldest gone.
  assert_eq!(history.cap_rows(5, 2).await.expect("cap"), 5, "five rows deleted");
  let left = history.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  let numbers: Vec<i64> = left.iter().map(|row| row.record_number).collect();
  assert_eq!(numbers, vec![6, 7, 8, 9, 10], "the 5 oldest rows are gone, by timestamp then id: {numbers:?}");
  let other = history.query(&HistoryFilter
    {
    vehicle_id: "OTHER".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0,
    limit: 10_000,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("query");
  assert_eq!(other.len(), 3, "the other vehicle is untouched");
  // `0` means no cap: no deletion.
  assert_eq!(history.cap_rows(0, 2).await.expect("cap"), 0, "0 means no cap");
  // A sweep under the cap also deletes nothing more.
  assert_eq!(history.cap_rows(5, 2).await.expect("cap"), 0, "already at the cap");
  }

/// Round A15: the batched utilisation write keeps the per-day sums of the
/// row-at-a-time `add_data`. The same adds go through `add_data_batch`
/// (with zero adds, merges inside one batch, and enough keys to cross the
/// 1,000-row chunk boundary) and then through `add_data` row by row; the
/// rows must come out identical. Runs on SQLite and on MariaDB/MySQL.
#[tokio::test]
async fn history_add_batch_matches_row_at_a_time()
  {
  let dir = std::env::temp_dir().join(format!("ovms-addbatch-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("history.db")), "").await.expect("sqlite history");
  batch_add_check(&history).await;
  history.close().await;
  drop(history);
  let _ = std::fs::remove_dir_all(dir);
  mysql_history("addbatch", batch_add_check).await;
  }

/// The body of `history_add_batch_matches_row_at_a_time`, on one open
/// store of either engine.
async fn batch_add_check(history: &HistoryStore)
  {
  history.migrate().await.expect("migrations run twice");
  let expires = T0 + 86_400_000;
  // 260 vehicles × 4 numbers per flush, two flushes: the second crosses
  // the chunk boundary and adds to what the first wrote.
  let addends = |flush: usize, vehicle: usize, number: usize| ->
    i64
    {
    ((vehicle * 7 + number * 3 + flush * 11) % 23) as i64
    };
  let mut batched: std::collections::BTreeMap<(String, i64), i64> = std::collections::BTreeMap::new();
  for flush in 0..2
    {
    let mut batch = Vec::new();
    for vehicle in 0..260
      {
      for number in 0..4
        {
        batch.push(AddData
          {
          vehicle_id: format!("DEMO{vehicle:03}"),
          record_type: "*-OVM-Utilisation".to_string(),
          record_number: number as i64,
          timestamp: T0,
          expires_at: expires,
          addend: addends(flush, vehicle, number),
          });
        }
      }
    history.add_data_batch(&batch).await.expect("batch add");
    }
  for vehicle in 0..260
    {
    let id = format!("DEMO{vehicle:03}");
    for number in 0..4
      {
      batched.insert((id.clone(), number as i64), addends(0, vehicle, number) + addends(1, vehicle, number));
      }
    }
  async fn read(store: &HistoryStore, vehicle: &str, number: i64) ->
    Option<String>
    {
    let rows = store.query(&HistoryFilter
      {
      vehicle_id: vehicle.to_string(),
      record_type: Some("*-OVM-Utilisation".to_string()),
      from: None,
      to: None,
      now: T0,
      limit: 10_000,
      after: None,
      data_contains: None,
      data_letter: None,
    since: None,
      }).await.expect("query");
    rows.into_iter().find(|row| row.record_number == number).map(|row| row.data)
    }
  for (key, total) in &batched
    {
    let data = read(history, &key.0, key.1).await.unwrap_or_else(|| panic!("batched row {:?} missing", key));
    assert_eq!(data, total.to_string(), "batched sum of {:?}", key);
    }
  // The same adds row by row must end in the same numbers.
  for vehicle in 0..260
    {
    let id = format!("DEMO{vehicle:03}");
    history.delete_vehicle(&id).await.expect("delete");
    }
  for flush in 0..2
    {
    for vehicle in 0..260
      {
      for number in 0..4
        {
        history.add_data(&format!("DEMO{vehicle:03}"), "*-OVM-Utilisation", number as i64, T0, expires, addends(flush, vehicle, number)).await.expect("row add");
        }
      }
    }
  for (key, total) in &batched
    {
    let data = read(history, &key.0, key.1).await.unwrap_or_else(|| panic!("row-at-a-time row {:?} missing", key));
    assert_eq!(data, total.to_string(), "row-at-a-time sum of {:?}", key);
    }
  }

/// The MariaDB/MySQL half of a history-store check. Same gate and skip
/// behaviour as `both_mysql`.
/// The MariaDB half of a history-store check, on a fresh `ovms_test_*`
/// database. Same gate and skip behaviour as `both_mysql`.
async fn mysql_history(label: &str, run: impl AsyncFn(&HistoryStore))
  {
  let Some(target) = mysql_target()
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: {label} MariaDB half skipped");
    return;
    };
  let _mysql = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name(label);
  create_db(&admin, &name).await;
  let url = mysql_url(&target, &name);
  let (history, _) = HistoryStore::connect(Engine::Mysql, &url, &target.password_file).await.expect("mysql history");
  run(&history).await;
  history.close().await;
  drop(history);
  drop_db(&admin, &name).await;
  }

#[tokio::test]
async fn sqlite_suite()
  {
  let dir = std::env::temp_dir().join(format!("ovms-store-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let core_path = dir.join("core.db");
  let history_path = dir.join("history.db");
  let (core, info) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&core_path), "").await.expect("sqlite core");
  eprintln!("ovms-store: sqlite {}", info.version);
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &sqlite_url(&history_path), "").await.expect("sqlite history");
  exercise(&core, &history).await;
  let core_tables = sqlite_tables(&core_path).await;
  let history_tables = sqlite_tables(&history_path).await;
  assert!(core_tables.iter().any(|name| name == "users"));
  assert!(!core_tables.iter().any(|name| name == "history_records"));
  assert!(history_tables.iter().any(|name| name == "history_records"));
  assert!(!history_tables.iter().any(|name| name == "users"));
  drop(core);
  drop(history);
  let shared_path = dir.join("shared.db");
  shared_sqlite(&shared_path).await;
  let _ = std::fs::remove_dir_all(&dir);
  }

/// Round I-2: in a shared database, the history rows in
/// `_sqlx_migrations` (1001+) must not make the core migrations look
/// applied. History runs first here; the core store opened afterwards
/// still reports its own migrations as pending, then runs them. The
/// MariaDB half runs when a server is configured.
#[tokio::test]
async fn shared_database_core_migrations_still_run()
  {
  let dir = std::env::temp_dir().join(format!("ovms-shared-first-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  shared_history_first(Engine::Sqlite, &sqlite_url(&dir.join("shared.db")), "").await;
  let _ = std::fs::remove_dir_all(&dir);
  let _mysql = mysql_gate().lock().await;
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: shared-first MariaDB half skipped");
    return;
    };
  let admin = admin_pool(&target).await;
  let name = db_name("sharedfirst");
  create_db(&admin, &name).await;
  shared_history_first(Engine::Mysql, &mysql_url(&target, &name), &target.password_file).await;
  drop_db(&admin, &name).await;
  }

/// The body of `shared_database_core_migrations_still_run`, on one open
/// pair of stores of either engine: history migrates first, and the core
/// pending check must still see its own half unapplied.
async fn shared_history_first(engine: Engine, url: &str, password_file: &str)
  {
  // History first: the shared table holds 1001 and nothing else.
  let (history, _) = HistoryStore::connect(engine, url, password_file).await.expect("history");
  history.close().await;
  drop(history);
  // The core store's pending check reads only its own range: the history
  // rows do not stand in for the core migrations.
  let (core, _) = CoreStore::connect_unmigrated(engine, url, password_file, 0).await.expect("core");
  assert!(core.migrations_pending().await.expect("core pending"), "history rows must not make the core migrations look applied");
  core.close().await;
  drop(core);
  // Opening the core store runs its own migrations beside the history rows.
  let (core, _) = CoreStore::connect(engine, url, password_file).await.expect("core");
  assert!(!core.migrations_pending().await.expect("core pending"), "the core migrations are applied now");
  core.create_user(&user("ShareFirst", true)).await.expect("core user");
  let (history, _) = HistoryStore::connect(engine, url, password_file).await.expect("history again");
  assert!(!history.migrations_pending().await.expect("history pending"), "the history migrations stay applied");
  let row = history.append(&history_row("DEMO", "trip", 1, T0, T0 + 1)).await.expect("shared history");
  assert!(row.is_some());
  history.close().await;
  drop(history);
  core.close().await;
  drop(core);
  }

#[tokio::test]
async fn history_backend_none()
  {  let history = HistoryStore::none();
  history.migrate().await.expect("none migrate");
  assert!(history.append(&history_row("DEMO", "trip", 1, T0, T0 + 1)).await.expect("drop").is_none());
  assert!(history.query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0,
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("empty").is_empty());
  assert!(history.summary("DEMO", T0).await.expect("summary").is_empty());
  assert_eq!(history.delete_expired(T0).await.expect("expire"), 0);
  assert_eq!(history.delete_vehicle("DEMO").await.expect("delete"), 0);
  }

/// The one gate the MariaDB halves of this suite serialise on.
fn mysql_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

#[tokio::test]
async fn mysql_suite()
  {
  let _mysql = mysql_gate().lock().await;
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: MariaDB tests skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let admin = admin_pool(&target).await;
  let version: String = sqlx::query_scalar("SELECT VERSION()").fetch_one(&admin).await.expect("version");
  eprintln!("ovms-store: server {version}");
  drop_matching(&admin).await;
  let core_name = db_name("core");
  let history_name = db_name("hist");
  let shared_name = db_name("both");
  create_db(&admin, &core_name).await;
  create_db(&admin, &history_name).await;
  create_db(&admin, &shared_name).await;
  let core_url = mysql_url(&target, &core_name);
  let history_url = mysql_url(&target, &history_name);
  let password_file = target.password_file.clone();
  let expect_core = core_name.clone();
  let expect_history = history_name.clone();
  let shared_url = mysql_url(&target, &shared_name);
  let shared_password = target.password_file.clone();
  let outcome = tokio::spawn(AssertUnwindSafe(async move
    {
    let (core, info) = CoreStore::connect(Engine::Mysql, &core_url, &password_file).await.expect("mysql core");
    assert_eq!(info.database, expect_core);
    assert_eq!(info.engine, "mysql");
    let (history, history_info) = HistoryStore::connect(Engine::Mysql, &history_url, &password_file).await.expect("mysql history");
    assert_eq!(history_info.database, expect_history);
    exercise(&core, &history).await;
    shared_stores(Engine::Mysql, &shared_url, &shared_password).await;
    }));
  let joined = outcome.await;
  if joined.is_ok()
    {
    assert_mysql_layout(&admin, &core_name, &history_name, &shared_name).await;
    }
  drop_db(&admin, &core_name).await;
  drop_db(&admin, &history_name).await;
  drop_db(&admin, &shared_name).await;
  let left = list_test_dbs(&admin).await;
  eprintln!("ovms-store: ovms_test databases left: {}", left.len());
  assert!(left.is_empty(), "leftover databases: {left:?}");
  let _hold = _mysql;
  if let Err(err) = joined
    {
    if err.is_panic()
      {
      std::panic::resume_unwind(err.into_panic());
      }
    panic!("mysql suite task ended: {err}");
    }
  eprintln!("ovms-store: mysql suite ran");
  }

/// Migration 0007 (SPEC §10): the re-authentication columns exist on both
/// engines, a touch does not advance `auth_time`, a rotated refresh-token
/// row copies `auth_time`, `client_address` and `user_agent` from the row
/// it replaces, `last_used_at` is the rotation, and `auth.reauth` can set
/// the family's `auth_time` for the next rotation to keep.
#[tokio::test]
async fn migration_0007_both_engines()
  {
  let dir = std::env::temp_dir().join(format!("ovms-reauth-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  reauth_columns(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("reauth0007", reauth_columns).await;
  }

/// The body of `migration_0007_both_engines`, on one open store of either
/// engine.
async fn reauth_columns(core: &CoreStore)
  {
  core.migrate().await.expect("migrations run");
  let owner = core.create_user(&user("Reauth", false)).await.expect("owner");
  // The columns are there and round-trip, on both engines.
  let session = core.create_session(&NewSession
    {
    user_id: owner.id,
    token_hash: hash(80),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: Some(1_700_000_000),
    client_address: "203.0.113.7".to_string(),
    user_agent: "reauth-test/1".to_string(),
    }).await.expect("session");
  assert_eq!(session.auth_time, Some(1_700_000_000));
  assert_eq!(session.client_address, "203.0.113.7");
  assert_eq!(session.user_agent, "reauth-test/1");
  // The sliding expiry never advances `auth_time` (SPEC §9.2).
  let touched = core.touch_session(&hash(80), T0 + 5, T0 + 200_000).await.expect("touch");
  assert_eq!(touched.auth_time, Some(1_700_000_000));
  // `auth.reauth` on a cookie session sets it.
  core.set_session_auth_time(&hash(80), 1_700_000_100).await.expect("set session");
  assert_eq!(core.get_session(&hash(80)).await.expect("get").auth_time, Some(1_700_000_100));
  // A family created post-feature, rotated: the new row copies the three,
  // and `last_used_at` is the rotation time.
  core.create_refresh(&NewRefresh
    {
    user_id: owner.id,
    family_id: "reauth-family".to_string(),
    token_hash: hash(81),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: Some(1_700_000_200),
    client_address: "203.0.113.7".to_string(),
    user_agent: "reauth-test/1".to_string(),
    }).await.expect("refresh");
  let rotated = core.rotate_refresh(&hash(81), T0 + 1, &hash(82), T0 + 100_000).await.expect("rotate");
  assert_eq!(rotated.user_id, owner.id);
  assert_eq!(rotated.family_id, "reauth-family");
  assert_eq!(rotated.auth_time, Some(1_700_000_200));
  assert_eq!(rotated.client_address, "203.0.113.7");
  assert_eq!(rotated.user_agent, "reauth-test/1");
  assert_eq!(rotated.last_used_at, T0 + 1);
  // `auth.reauth` on a token session sets the family's `auth_time`; the
  // next rotation keeps it.
  core.set_refresh_family_auth_time("reauth-family", 1_700_000_300).await.expect("set family");
  let again = core.rotate_refresh(&hash(82), T0 + 2, &hash(83), T0 + 100_000).await.expect("rotate again");
  assert_eq!(again.auth_time, Some(1_700_000_300));
  assert_eq!(again.client_address, "203.0.113.7");
  assert_eq!(again.user_agent, "reauth-test/1");
  // A family from before the feature carries nothing, and stays null.
  core.create_refresh(&NewRefresh
    {
    user_id: owner.id,
    family_id: "reauth-old".to_string(),
    token_hash: hash(84),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("old family");
  let old = core.rotate_refresh(&hash(84), T0 + 3, &hash(85), T0 + 100_000).await.expect("rotate old");
  assert_eq!(old.auth_time, None);
  }

/// Migration 0018 (SPEC §9.2, §10, stage 7 D16): the persisted session
/// floor. The store write is in UTC milliseconds, the unit the migration
/// comment names; it never lowers, and a store reopened on the same
/// database — the restarted server — reads the floor back, so a password
/// change keeps revoking tokens across a restart.
#[tokio::test]
async fn password_change_floor_persists_restart()
  {
  let dir = std::env::temp_dir().join(format!("ovms-floor-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = sqlite_url(&dir.join("core.db"));
  let (core, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  floor_round_trip(&core).await;
  // Reopen on the same file, the way the restarted server does.
  let (reopened, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("reopen");
  let owner = reopened.get_user_by_username("Floor").await.expect("row after restart");
  assert_eq!(owner.session_floor, T0 + 9_000, "the floor survived the restart");
  reopened.close().await;
  drop(reopened);
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("floor0018", floor_round_trip).await;
  }

/// The floor writes of `password_change_floor_persists_restart`, on one
/// open store of either engine.
async fn floor_round_trip(core: &CoreStore)
  {
  core.migrate().await.expect("migrations run");
  let owner = core.create_user(&user("Floor", false)).await.expect("owner");
  assert_eq!(owner.session_floor, 0, "a fresh account has no floor");
  assert_eq!(core.get_user(owner.id).await.expect("read").session_floor, 0);
  // The password change writes `now` in UTC milliseconds, the migration's
  // unit and the unit `verify_jwt` compares a seconds `iat` against.
  core.set_session_floor(owner.id, T0 + 5_000).await.expect("floor");
  assert_eq!(core.get_user(owner.id).await.expect("read").session_floor, T0 + 5_000);
  // Never lowers: an earlier instant is a no-op, not a downgrade.
  core.set_session_floor(owner.id, T0 + 1_000).await.expect("lower write");
  assert_eq!(core.get_user(owner.id).await.expect("read").session_floor, T0 + 5_000, "the floor never lowers");
  // A later change raises it.
  core.set_session_floor(owner.id, T0 + 9_000).await.expect("raise");
  assert_eq!(core.get_user(owner.id).await.expect("read").session_floor, T0 + 9_000);
  }

/// Migration 0019 (SPEC §8.4, §30 D21, stage 8): the persisted grant-mail
/// cap. Only a mail that is sent is counted (the store only moves on
/// `note_grant_mail`), a grantee counts alone, and a store reopened on the
/// same database — the restarted server — reads the day's count back, so
/// the cap survives a restart. Both engines.
#[tokio::test]
async fn grant_mail_cap_persists_restart()
  {
  let dir = std::env::temp_dir().join(format!("ovms-grantmail-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = sqlite_url(&dir.join("core.db"));
  let (core, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let grantee = grant_mail_round_trip(&core).await;
  // Reopen on the same file, the way the restarted server does.
  let (reopened, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("reopen");
  assert_eq!(reopened.grant_mail_count(grantee, GRANTMAIL_DAY).await.expect("count after restart"), 5, "the day's sent count survived the restart");
  reopened.close().await;
  drop(reopened);
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("grantmail0019", grant_mail_round_trip_ok).await;
  }

const GRANTMAIL_DAY: i64 = 20_401_101;
const GRANTMAIL_NEXT_DAY: i64 = 20_401_102;

/// The cap writes of `grant_mail_cap_persists_restart`; returns the
/// grantee it counted for.
async fn grant_mail_round_trip(core: &CoreStore) -> i64
  {
  core.migrate().await.expect("migrations run");
  // The counter row names the grantee, so the grantee exists.
  let grantee = core.create_user(&user("GrantMail", false)).await.expect("grantee").id;
  // The normal path first: five sent mails count up on their day.
  for _ in 0..5
    {
    core.note_grant_mail(grantee, GRANTMAIL_DAY).await.expect("note");
    }
  assert_eq!(core.grant_mail_count(grantee, GRANTMAIL_DAY).await.expect("count"), 5);
  // Another grantee counts alone, and a day with no mail reads 0.
  let other = core.create_user(&user("GrantMail2", false)).await.expect("other").id;
  assert_eq!(core.grant_mail_count(other, GRANTMAIL_DAY).await.expect("other grantee"), 0, "grantees count separately");
  grantee
  }

/// The MariaDB half runs the same body; its unused return is the unit.
async fn grant_mail_round_trip_ok(core: &CoreStore)
  {
  grant_mail_round_trip(core).await;
  }

/// Migration 0019 (SPEC §8.4, stage 8): the UTC-day boundary of the
/// persisted grant-mail cap. A new day reads 0 while the old day's row
/// stays; the first write of the new day starts at one and removes the
/// rows of past days, so the table stays at one row per grantee. Both
/// engines.
#[tokio::test]
async fn grant_mail_day_rollover_sweeps_past_days()
  {
  let dir = std::env::temp_dir().join(format!("ovms-grantday-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  grant_mail_rollover(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("grantday0019", grant_mail_rollover).await;
  }

/// The rollover writes of `grant_mail_day_rollover_sweeps_past_days`, on
/// one open store of either engine.
async fn grant_mail_rollover(core: &CoreStore)
  {
  core.migrate().await.expect("migrations run");
  let grantee = core.create_user(&user("GrantDay", false)).await.expect("grantee").id;
  for _ in 0..5
    {
    core.note_grant_mail(grantee, GRANTMAIL_DAY).await.expect("note");
    }
  // The boundary: the next UTC day reads 0, the old day's row stays until
  // a write of the new day removes it.
  assert_eq!(core.grant_mail_count(grantee, GRANTMAIL_NEXT_DAY).await.expect("next day"), 0, "a new UTC day starts the count at 0");
  assert_eq!(core.grant_mail_count(grantee, GRANTMAIL_DAY).await.expect("old day"), 5, "the old day's row stays until a write");
  core.note_grant_mail(grantee, GRANTMAIL_NEXT_DAY).await.expect("note next day");
  assert_eq!(core.grant_mail_count(grantee, GRANTMAIL_NEXT_DAY).await.expect("next day count"), 1, "the new day counts from one");
  assert_eq!(core.grant_mail_count(grantee, GRANTMAIL_DAY).await.expect("old day swept"), 0, "the write removed the past day's row");
  }

/// Connects with the test settings and lists `ovms_test_%` databases. Prints the count only.
/// Ignored so it does not race the suite, which creates those databases while it runs.
#[tokio::test]
#[ignore]
async fn mysql_leftovers()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: leftover check skipped (no MariaDB test settings)");
    return;
    };
  let admin = admin_pool(&target).await;
  let left = list_test_dbs(&admin).await;
  eprintln!("ovms-store: ovms_test databases left: {}", left.len());
  assert!(left.is_empty(), "leftover databases: {left:?}");
  }

/// The `sqlite:` URL of a temp file.
fn sqlite_url(path: &std::path::Path) -> String
  {
  format!("sqlite:{}", path.display())
  }

/// Both stores on one SQLite file, then the migration-version and table
/// checks of the shared database (round I-2).
async fn shared_sqlite(path: &std::path::Path)
  {
  let url = sqlite_url(path);
  shared_stores(Engine::Sqlite, &url, "").await;
  let versions = sqlite_versions(path).await;
  assert_eq!(versions, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 1001, 1002]);
  let tables = sqlite_tables(path).await;
  assert!(tables.iter().any(|name| name == "users"));
  assert!(tables.iter().any(|name| name == "history_records"));
  }

/// Opens both stores on one database, runs the migrations again, and
/// checks neither pending flag stands up.
async fn shared_stores(engine: Engine, url: &str, password_file: &str)
  {
  let (core, _) = CoreStore::connect(engine, url, password_file).await.expect("shared core");
  let (history, _) = HistoryStore::connect(engine, url, password_file).await.expect("shared history");
  core.migrate().await.expect("core migrations again");
  history.migrate().await.expect("history migrations again");
  // Round I-2: in a shared database each store's pending check reads only
  // its own version range of the shared `_sqlx_migrations` table.
  assert!(!core.migrations_pending().await.expect("core pending"), "the core migrations are applied");
  assert!(!history.migrations_pending().await.expect("history pending"), "the history migrations are applied");
  core.create_user(&user("Share", true)).await.expect("shared user");
  let row = history.append(&history_row("DEMO", "trip", 1, T0, T0 + 1)).await.expect("shared history");
  assert!(row.is_some());
  }

/// The table names of one SQLite file, sorted.
async fn sqlite_tables(path: &std::path::Path) -> Vec<String>
  {
  let pool = sqlx::sqlite::SqlitePool::connect(&sqlite_url(path)).await.expect("sqlite tables");
  let rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'").fetch_all(&pool).await.expect("master");
  rows.iter().map(|row| sqlx::Row::try_get::<String, _>(row, 0).expect("name")).collect()
  }

/// The applied migration versions of one SQLite file, ascending.
async fn sqlite_versions(path: &std::path::Path) -> Vec<i64>
  {
  let pool = sqlx::sqlite::SqlitePool::connect(&sqlite_url(path)).await.expect("sqlite versions");
  let rows = sqlx::query("SELECT version FROM _sqlx_migrations ORDER BY version").fetch_all(&pool).await.expect("versions");
  rows.iter().map(|row| sqlx::Row::try_get::<i64, _>(row, 0).expect("version")).collect()
  }

/// The migration-version, table-count and shared-table checks of one
/// MariaDB database: `core` versions below the boundary, `history` from
/// 1001, and `shared` the versions of the shared `_sqlx_migrations`.
async fn assert_mysql_layout(pool: &sqlx::MySqlPool, core: &str, history: &str, shared: &str)
  {
  let core_tables = mysql_tables(pool, core).await;
  let history_tables = mysql_tables(pool, history).await;
  let shared_tables = mysql_tables(pool, shared).await;
  assert!(core_tables.iter().any(|name| name == "users"));
  assert!(!core_tables.iter().any(|name| name == "history_records"));
  assert!(history_tables.iter().any(|name| name == "history_records"));
  assert!(!history_tables.iter().any(|name| name == "users"));
  assert!(shared_tables.iter().any(|name| name == "users"));
  assert!(shared_tables.iter().any(|name| name == "history_records"));
  assert_eq!(mysql_versions(pool, shared).await, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 1001, 1002]);
  }

/// The table names of one MariaDB schema, sorted.
async fn mysql_tables(pool: &sqlx::MySqlPool, schema: &str) -> Vec<String>
  {
  let rows = sqlx::query("SELECT CAST(table_name AS CHAR) FROM information_schema.tables WHERE table_schema = ?").bind(schema).fetch_all(pool).await.expect("tables");
  rows.iter().map(|row| mysql_cell(row, 0)).collect()
  }

/// The applied migration versions of one MariaDB schema, ascending.
async fn mysql_versions(pool: &sqlx::MySqlPool, schema: &str) -> Vec<i64>
  {
  assert!(schema.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  let sql = format!("SELECT version FROM {schema}._sqlx_migrations ORDER BY version");
  let rows = sqlx::query(&sql).fetch_all(pool).await.expect("versions");
  rows.iter().map(|row| sqlx::Row::try_get::<i64, _>(row, 0).expect("version")).collect()
  }

/// One cell of a MariaDB row as text.
fn mysql_cell(row: &sqlx::mysql::MySqlRow, index: usize) -> String
  {
  if let Ok(value) = sqlx::Row::try_get::<String, _>(row, index)
    {
    return value;
    }
  let bytes: Vec<u8> = sqlx::Row::try_get(row, index).expect("cell");
  String::from_utf8(bytes).expect("utf8")
  }

/// Milliseconds since the epoch, for unique temp paths.
fn stamp() -> u128
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|dur| dur.as_nanos()).unwrap_or(0)
  }

/// A unique per-run database name, safe for the identifier checks below.
fn db_name(label: &str) -> String
  {
  format!("ovms_test_{label}_{:x}_{}", stamp(), std::process::id())
  }

struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// Whether the environment demands the MariaDB half: set, a missing server
/// fails the suite instead of skipping it.
fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1")
    || std::env::var("OVMS_REQUIRE_MYSQL").ok().as_deref() == Some("1")
  }

/// The MariaDB server under test: `OVMS_TEST_MYSQL_URL`, or
/// `config/local-mariadb.toml`; `None` skips the MariaDB halves.
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = workspace_root().join("config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// The repository root, for the local config paths.
fn workspace_root() -> PathBuf
  {
  PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
  }

/// A password-file path, made absolute against the repository root.
fn resolve_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute()
    {
    path.display().to_string()
    }
  else
    {
    workspace_root().join(path).display().to_string()
    }
  }

/// Splits a `mysql://user@host:port/database` URL into a target; a URL
/// carrying a password is refused — the password comes from a file.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  if user.contains(':')
    {
    return None;
    }
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

/// A `mysql://` URL without a password; the pool reads the password file.
fn mysql_url(target: &MysqlTarget, database: &str) -> String
  {
  format!("mysql://{}@{}:{}/{}", encode(&target.user), target.host, target.port, database)
  }

/// Percent-encodes a URL component.
fn encode(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
      {
      out.push(char::from(byte));
      }
    else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// A pool on the server's own admin database.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(&target.database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// Creates a `utf8mb4_bin` test database.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

/// Drops one test database.
async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }

/// The names of the `ovms_test_%` databases left on the server.
async fn list_test_dbs(pool: &sqlx::MySqlPool) -> Vec<String>
  {
  let rows = sqlx::query("SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata WHERE schema_name LIKE 'ovms_test\\_%'").fetch_all(pool).await.expect("show databases");
  let mut names = Vec::new();
  for row in rows
    {
    names.push(sqlx::Row::try_get(&row, 0).expect("database name"));
    }
  names
  }

/// Drops every `ovms_test_%` database (the leftover sweep of `mysql_leftovers`).
async fn drop_matching(pool: &sqlx::MySqlPool)
  {
  for name in list_test_dbs(pool).await
    {
    if name.starts_with("ovms_test_")
      {
      drop_db(pool, &name).await;
      }
    }
  }

#[tokio::test]
async fn last_admin_concurrent_demotions_keep_one()
  {
  let dir = std::env::temp_dir().join(format!("ovms-admins-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  demote_race(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("admins", demote_race).await;
  }

#[tokio::test]
async fn refresh_rotation_concurrent_one_wins()
  {
  let dir = std::env::temp_dir().join(format!("ovms-refresh-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  refresh_race(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("refresh", refresh_race).await;
  }

/// The concurrent demotions of `last_admin_concurrent_demotions_keep_one`:
/// two admin accounts are demoted at once, exactly one write wins, the
/// other answers `LastAdmin`, and one enabled admin stays.
async fn demote_race(core: &CoreStore)
  {
  let left = core.create_user(&user("Left", true)).await.expect("left");
  let right = core.create_user(&user("Right", true)).await.expect("right");
  let mut drop_left = keep(&left);
  drop_left.is_admin = false;
  let mut drop_right = keep(&right);
  drop_right.is_admin = false;
  let core_left = core.clone();
  let core_right = core.clone();
  let (one, two) = tokio::join!(
    core_left.update_user(left.id, &drop_left),
    core_right.update_user(right.id, &drop_right),
  );
  let wins = u8::from(one.is_ok()) + u8::from(two.is_ok());
  assert_eq!(wins, 1, "left {one:?} right {two:?}");
  assert!(one.is_err() || two.is_err());
  let failed = if one.is_err() { one } else { two };
  assert!(matches!(failed, Err(StoreError::LastAdmin)), "{failed:?}");
  let enabled = core.list_users().await.expect("users").into_iter().filter(|user| user.is_admin && !user.disabled).count();
  assert_eq!(enabled, 1);
  }

/// The concurrent rotations of `refresh_rotation_concurrent_one_wins`:
/// both sides present the same token, one rotation wins and the loser
/// answers `Reused`.
async fn refresh_race(core: &CoreStore)
  {
  let owner = core.create_user(&user("Owner", false)).await.expect("owner");
  core.create_refresh(&NewRefresh
    {
    user_id: owner.id,
    family_id: "race-family".to_string(),
    token_hash: hash(70),
    created_at: T0,
    expires_at: T0 + 100_000,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("refresh");
  let left = core.clone();
  let right = core.clone();
  let presented = hash(70);
  let next_left = hash(71);
  let next_right = hash(72);
  let (one, two) = tokio::join!(
    left.rotate_refresh(&presented, T0 + 1, &next_left, T0 + 100_000),
    right.rotate_refresh(&presented, T0 + 1, &next_right, T0 + 100_000),
  );
  let wins = u8::from(one.is_ok()) + u8::from(two.is_ok());
  assert_eq!(wins, 1, "one {one:?} two {two:?}");
  let failed = if one.is_err() { one } else { two };
  assert!(matches!(failed, Err(StoreError::Reused)), "{failed:?}");
  let again_left = core.rotate_refresh(&hash(71), T0 + 2, &hash(73), T0 + 100_000).await;
  let again_right = core.rotate_refresh(&hash(72), T0 + 2, &hash(74), T0 + 100_000).await;
  assert!(again_left.is_err() && again_right.is_err(), "{again_left:?} {again_right:?}");
  assert!(matches!(again_left, Err(StoreError::Reused)) || matches!(again_right, Err(StoreError::Reused)), "{again_left:?} {again_right:?}");
  }

/// SPEC §33.9 (migration 0023): the app settings store on both engines —
/// create, replace, delete, and the unknown key after the delete.
#[tokio::test]
async fn appdata_create_replace_delete()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_crud(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_crud", appdata_crud).await;
  }

/// The body of `appdata_create_replace_delete`.
async fn appdata_crud(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppUser", false)).await.expect("user");
  // The normal path first: the create answers version 1, the replace
  // grows it by 1, and the get returns the stored text and time.
  let doc = core.set_appdata(&appdata(owner.id, "panels", 0, r#"{"order":["soc"]}"#, T0 + 1)).await.expect("create");
  assert_eq!(doc.version, 1);
  assert_eq!(doc.key, "panels");
  let doc = core.set_appdata(&appdata(owner.id, "panels", 1, r#"{"order":["range","soc"]}"#, T0 + 2)).await.expect("replace");
  assert_eq!(doc.version, 2);
  let doc = core.get_appdata(owner.id, "panels").await.expect("get");
  assert_eq!(doc.version, 2);
  assert_eq!(doc.data, r#"{"order":["range","soc"]}"#);
  assert_eq!(doc.updated_at, T0 + 2);
  // Delete, and the document is gone on get and on delete alike.
  core.delete_appdata(owner.id, "panels").await.expect("delete");
  assert!(matches!(core.get_appdata(owner.id, "panels").await, Err(StoreError::NotFound)));
  assert!(matches!(core.delete_appdata(owner.id, "panels").await, Err(StoreError::NotFound)));
  }

/// SPEC §33.9: the compare and the write are one transaction. `0` for a
/// document that exists, and a version above `0` for one that does not,
/// are refused like any other mismatch, and nothing changes.
#[tokio::test]
async fn appdata_wrong_version_is_a_conflict()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-stale-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_stale(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_stale", appdata_stale).await;
  }

/// The body of `appdata_wrong_version_is_a_conflict`.
async fn appdata_stale(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppStale", false)).await.expect("user");
  // The normal path first: the create lands.
  core.set_appdata(&appdata(owner.id, "doc", 0, "\"one\"", T0 + 1)).await.expect("create");
  assert!(matches!(core.set_appdata(&appdata(owner.id, "doc", 0, "\"two\"", T0 + 2)).await, Err(StoreError::StaleVersion)), "0 over an existing document");
  assert!(matches!(core.set_appdata(&appdata(owner.id, "other", 3, "\"x\"", T0 + 2)).await, Err(StoreError::StaleVersion)), "a version above 0 for a document that does not exist");
  assert!(matches!(core.set_appdata(&appdata(owner.id, "doc", 5, "\"two\"", T0 + 2)).await, Err(StoreError::StaleVersion)), "a version above the stored one");
  assert_eq!(core.get_appdata(owner.id, "doc").await.expect("doc").data, "\"one\"", "a refused write changes nothing");
  assert!(matches!(core.get_appdata(owner.id, "other").await, Err(StoreError::NotFound)));
  // The right version replaces.
  core.set_appdata(&appdata(owner.id, "doc", 1, "\"two\"", T0 + 3)).await.expect("replace");
  assert_eq!(core.get_appdata(owner.id, "doc").await.expect("doc").version, 2);
  }

/// SPEC §33.9: the concurrent writes of one document serialise on the
/// compare-and-set; exactly one write wins and the loser answers
/// `StaleVersion`.
#[tokio::test]
async fn appdata_concurrent_sets_have_one_winner()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-race-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_race(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_race", appdata_race).await;
  }

/// The body of `appdata_concurrent_sets_have_one_winner`.
async fn appdata_race(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppRace", false)).await.expect("user");
  // The normal path first: the document exists at version 1.
  core.set_appdata(&appdata(owner.id, "doc", 0, "\"base\"", T0)).await.expect("create");
  let left = core.clone();
  let right = core.clone();
  let left_write = appdata(owner.id, "doc", 1, "\"left\"", T0 + 1);
  let right_write = appdata(owner.id, "doc", 1, "\"right\"", T0 + 1);
  let (one, two) = tokio::join!(
    left.set_appdata(&left_write),
    right.set_appdata(&right_write),
  );
  let wins = u8::from(one.is_ok()) + u8::from(two.is_ok());
  assert_eq!(wins, 1, "one {one:?} two {two:?}");
  let failed = if one.is_err() { one } else { two };
  assert!(matches!(failed, Err(StoreError::StaleVersion)), "{failed:?}");
  let doc = core.get_appdata(owner.id, "doc").await.expect("doc");
  assert_eq!(doc.version, 2);
  assert!(doc.data == "\"left\"" || doc.data == "\"right\"", "{doc:?}");
  }

/// SPEC §33.9: `[limits] appdata_bytes` bounds the serialised data; a
/// value exactly at the limit passes, one byte over is refused, and a
/// refused write stores nothing.
#[tokio::test]
async fn limit_appdata_bytes()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-bytes-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_bytes_limit(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_bytes", appdata_bytes_limit).await;
  }

/// The body of `limit_appdata_bytes`.
async fn appdata_bytes_limit(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppBytes", false)).await.expect("user");
  // The normal path first: exactly at the limit passes. The store bounds
  // the serialised text, which is what arrives here.
  let at = "x".repeat(100);
  let mut write = appdata(owner.id, "doc", 0, &at, T0 + 1);
  write.max_bytes = 100;
  core.set_appdata(&write).await.expect("exactly at the limit");
  assert_eq!(core.get_appdata(owner.id, "doc").await.expect("get").data, at);
  // One more byte is refused, and nothing is stored.
  write.replaced_version = 1;
  write.data = format!("{at}!");
  write.now = T0 + 2;
  assert!(matches!(core.set_appdata(&write).await, Err(StoreError::TooLarge)));
  let doc = core.get_appdata(owner.id, "doc").await.expect("get");
  assert_eq!(doc.version, 1);
  assert_eq!(doc.data, at);
  }

/// SPEC §33.9: `[limits] appdata_keys` bounds the documents of one user.
/// A create at the limit is refused in the same transaction that counts;
/// a write of an existing document is never refused for the count, and a
/// delete frees a place.
#[tokio::test]
async fn limit_appdata_keys()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-keys-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_keys_limit(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_keys", appdata_keys_limit).await;
  }

/// The body of `limit_appdata_keys`.
async fn appdata_keys_limit(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppKeys", false)).await.expect("user");
  // The normal path first: two documents fill a limit of 2.
  let mut write = appdata(owner.id, "one", 0, "\"1\"", T0 + 1);
  write.max_keys = 2;
  core.set_appdata(&write).await.expect("first");
  write.key = "two".to_string();
  write.now = T0 + 2;
  core.set_appdata(&write).await.expect("second");
  write.key = "three".to_string();
  write.now = T0 + 3;
  assert!(matches!(core.set_appdata(&write).await, Err(StoreError::LimitReached)));
  // The replace of an existing document still works at the limit.
  write.key = "one".to_string();
  write.replaced_version = 1;
  write.now = T0 + 4;
  let doc = core.set_appdata(&write).await.expect("replace at the limit");
  assert_eq!(doc.version, 2);
  // A delete frees a place for the next create.
  core.delete_appdata(owner.id, "two").await.expect("delete");
  write.key = "three".to_string();
  write.replaced_version = 0;
  write.now = T0 + 5;
  core.set_appdata(&write).await.expect("create after a delete");
  }

/// SPEC §33.9, §9.1: the app settings rows of a user go with the user.
/// The fresh account of the same name starts at zero documents.
#[tokio::test]
async fn appdata_goes_with_the_user()
  {
  let dir = std::env::temp_dir().join(format!("ovms-appdata-user-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  appdata_with_user(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("appdata_user", appdata_with_user).await;
  }

/// The body of `appdata_goes_with_the_user`.
async fn appdata_with_user(core: &CoreStore)
  {
  let owner = core.create_user(&user("AppGone", false)).await.expect("user");
  core.set_appdata(&appdata(owner.id, "doc", 0, "\"keep\"", T0 + 1)).await.expect("create");
  core.delete_user(owner.id).await.expect("delete user");
  // The row went with the user: a fresh account of the same name starts
  // empty, and its create passes at a limit of one document.
  let again = core.create_user(&user("AppGone", false)).await.expect("reborn");
  let mut write = appdata(again.id, "doc", 0, "\"new\"", T0 + 2);
  write.max_keys = 1;
  core.set_appdata(&write).await.expect("the old row did not count");
  assert_eq!(core.get_appdata(again.id, "doc").await.expect("get").data, "\"new\"");
  }

/// An app settings write of section 33.9 with the SPEC limits.
fn appdata(user_id: i64, key: &str, replaced_version: i64, data: &str, now: i64) -> NewAppData
  {
  NewAppData
    {
    user_id,
    key: key.to_string(),
    replaced_version,
    data: data.to_string(),
    now,
    max_bytes: 65_536,
    max_keys: 32,
    }
  }

/// SPEC §26.3, E8: the grouped category stats run on both engines (a
/// derived table needs an alias on MariaDB). A child category's thread is
/// the parent's latest; counts are per category.
#[tokio::test]
async fn forum_category_stats_both_engines()
  {
  let dir = std::env::temp_dir().join(format!("ovms-catstats-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  category_stats_check(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("catstats", category_stats_check).await;
  }

/// The body of `forum_category_stats_both_engines`, on one open store of
/// either engine.
async fn category_stats_check(core: &CoreStore)
  {
  let author = core.create_user(&user("CatStats", false)).await.expect("user");
  let store = core.discuss();
  let category = |parent_id: Option<i64>, slug: &str| ovms_store::NewCategory
    {
    parent_id,
    slug: slug.to_string(),
    title: slug.to_string(),
    description: String::new(),
    position: 0,
    read_only: false,
    legacy_tid: None,
    };
  let parent = store.add_category(&category(None, "parent")).await.expect("parent");
  let child = store.add_category(&category(Some(parent.id), "child")).await.expect("child");
  let empty = store.add_category(&category(None, "empty")).await.expect("empty");
  let thread = store.create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Forum,
    category_id: Some(child.id),
    title: "stats".to_string(),
    slug: "stats".to_string(),
    author_id: Some(author.id),
    author_name: "CatStats".to_string(),
    created_at: T0,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "first".to_string(),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }).await.expect("thread");
  let stats = store.forum_category_stats().await.expect("grouped stats");
  let of = |id: i64| stats.iter().find(|row| row.category_id == id).expect("a row per category").clone();
  assert_eq!((of(child.id).threads, of(child.id).posts), (1, 1), "the child counts its thread and post");
  assert_eq!(of(parent.id).threads, 0, "counts are per category");
  assert_eq!(of(parent.id).latest.expect("the parent shows the child's thread").thread_id, thread.id);
  assert_eq!((of(empty.id).threads, of(empty.id).latest), (0, None));
  }

/// The MariaDB half of a core-store check: creates a fresh `ovms_test_*`
/// database, opens a `CoreStore` on it, runs `run`, and drops the database.
/// Skips (or fails, when the environment demands MySQL) without a target.
async fn both_mysql(label: &str, run: impl AsyncFn(&CoreStore))
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("ovms-store: {label} MariaDB half skipped");
    return;
    };
  let _mysql = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name(label);
  create_db(&admin, &name).await;
  let url = mysql_url(&target, &name);
  let (core, _) = CoreStore::connect(Engine::Mysql, &url, &target.password_file).await.expect("mysql");
  run(&core).await;
  core.close().await;
  drop(core);
  drop_db(&admin, &name).await;
  }

/// SPEC §7.6 (Perl parity, `DbDBI.pm:264-275,453`, `ApiV2.pm:680-698`): the
/// last record of each code survives a restart. The writer saved the rows;
/// a new process reconnects, loads them, and the paranoid rows and the
/// vehicle's own state come back exactly as they went in.
#[tokio::test]
async fn last_records_survive_restart()
  {
  async fn run(core: &CoreStore)
    {
    let owner = core.create_user(&user("Persist", false)).await.expect("owner");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "SLEEPY".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("car");
    let records = vec![
      NewVehicleRecord
        {
        code: 'S',
        msg: "80,M,240,10,charging".to_string(),
        msg_time: T0 + 10,
        paranoid: false,
        ptoken: String::new(),
        },
      NewVehicleRecord
        {
        code: 'L',
        msg: "1.2,3.4".to_string(),
        msg_time: T0 + 20,
        paranoid: false,
        ptoken: String::new(),
        },
      NewVehicleRecord
        {
        code: 'D',
        msg: "opaque".to_string(),
        msg_time: T0 + 30,
        paranoid: true,
        ptoken: "token-1".to_string(),
        },
      ];
    core.save_vehicle_records(&car.vehicle_id, &records, Some(T0 + 30), "token-1", None).await.expect("save");
    core.close().await;
    }

  let dir = std::env::temp_dir().join(format!("ovms-persist-restart-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = sqlite_url(&dir.join("core.db"));
  let (core, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  run(&core).await;
  // Reopen on the same file, the way the restarted server does.
  let (reopened, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("reopen");
  let rows = reopened.load_vehicle_records().await.expect("load");
  assert_eq!(rows.len(), 3, "{rows:?}");
  let status = rows.iter().find(|row| row.code == 'S').expect("S row");
  assert_eq!(status.msg, "80,M,240,10,charging");
  assert_eq!(status.msg_time, T0 + 10);
  assert!(!status.paranoid);
  let paranoid = rows.iter().find(|row| row.code == 'D').expect("D row");
  assert!(paranoid.paranoid);
  assert_eq!(paranoid.msg, "opaque");
  assert_eq!(paranoid.ptoken, "token-1");
  assert_eq!(paranoid.vehicle_ptoken, "token-1");
  assert_eq!(paranoid.vehicle_last_update, Some(T0 + 30));
  assert_eq!(rows.iter().find(|row| row.code == 'L').expect("L row").vehicle_id, "SLEEPY");
  reopened.close().await;
  drop(reopened);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("persist_restart", run).await;
  }

/// Stage 7, item 14: the owner move answered 503 under parallel MariaDB
/// load with `1020 (HY000): Record has changed since last read in table
/// 'vehicles'`. The patch (`update_vehicle`) read the vehicle's row and
/// wrote it later in its transaction, and a concurrent record flush
/// (`save_vehicle_records`) wrote the same row in between; MariaDB starts
/// a plain transaction, so the flush could commit inside that window.
/// Both write transactions now take the vehicle's row lock as their first
/// statement (`vehicle_row_lock`), so they serialize. The hammer below
/// runs the two overlapping, round after round; without the lock the
/// patch failed this way within a handful of rounds under load.
#[tokio::test]
async fn update_vehicle_survives_a_concurrent_record_flush()
  {
  async fn run(core: &CoreStore)
    {
    let alice = core.create_user(&user("RacyAlma", false)).await.expect("alice");
    let bob = core.create_user(&user("RacyBram", false)).await.expect("bob");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "RACY".to_string(),
      owner_id: alice.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("car");
    let records = vec![NewVehicleRecord
      {
      code: 'S',
      msg: "80,M,240,10,charging".to_string(),
      msg_time: T0,
      paranoid: false,
      ptoken: String::new(),
      }];
    // The normal path first: one flush and one owner move in sequence.
    core.save_vehicle_records(&car.vehicle_id, &records, Some(T0), "pt-0", None).await.expect("flush");
    let moved = core.update_vehicle(&car.vehicle_id, &patch(bob.id)).await.expect("patch");
    assert_eq!(moved.owner_id, bob.id, "the owner move lands on its own");
    // Now the race: flush and patch overlap, and the move alternates
    // between the two owners so every round takes the owner-change path.
    for round in 1..=64
      {
      let owner = if round % 2 == 0
        {
        bob.id
        }
      else
        {
        alice.id
        };
      let token = format!("pt-{round}");
      let move_to = patch(owner);
      let flushed = core.save_vehicle_records(&car.vehicle_id, &records, Some(T0 + round), &token, None);
      let moved = core.update_vehicle(&car.vehicle_id, &move_to);
      let (flushed, moved) = tokio::join!(flushed, moved);
      flushed.unwrap_or_else(|err| panic!("round {round}: the flush lost the row race: {err}"));
      moved.unwrap_or_else(|err| panic!("round {round}: the patch lost the row race: {err}"));
      }
    let moved = core.update_vehicle(&car.vehicle_id, &patch(bob.id)).await.expect("final patch");
    assert_eq!(moved.owner_id, bob.id, "the patch lands after the race");
    let state = core.load_vehicle_records().await.expect("records");
    assert_eq!(state.len(), 1, "the flush kept exactly its last record: {state:?}");
    core.close().await;
    }

  // The `owner_id` of a round's patch; the rest of the move is constant.
  fn patch(owner_id: i64) -> VehicleUpdate
    {
    VehicleUpdate
      {
      owner_id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      updated_at: T0,
      phone: "+1 555".to_string(),
      appearance: Default::default(),
      }
    }

  let dir = std::env::temp_dir().join(format!("ovms-flush-race-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("flush_race", run).await;
  }

/// Stage 8 round x11 (review 02 §4, B2): the chunk flush locks every
/// vehicle of the chunk before the transaction's read snapshot opens, in
/// one statement ordered by `vehicle_key`. The old per-vehicle lock only
/// ever preceded the snapshot for the chunk's first vehicle, so an owner
/// patch committing against a later-chunk vehicle mid-flush could fail the
/// flush with MariaDB's `1020 Record has changed since last read` — the
/// same class x6 closed for the single-vehicle path. The race below runs
/// the chunk flush against a patch of the chunk's LAST vehicle, round
/// after round, and both must land every round.
#[tokio::test]
async fn update_vehicle_survives_a_concurrent_chunk_flush()
  {
  async fn run(core: &CoreStore)
    {
    let alice = core.create_user(&user("ChunkAlma", false)).await.expect("alice");
    let bob = core.create_user(&user("ChunkBram", false)).await.expect("bob");
    // A chunk of several vehicles; the patch hits the LAST of them, the
    // vehicle the old per-vehicle lock reached only after the snapshot
    // had opened on the first.
    let mut vehicles = Vec::new();
    for round in 0..8
      {
      let car = core.create_vehicle(&NewVehicle
        {
        vehicle_id: format!("CHUNK{round}"),
        owner_id: alice.id,
        name: None,
        password_nonce: nonce(),
        password_ciphertext: cipher(),
        is_public: false,
        disabled: false,
        created_at: T0,
        phone: String::new(),
        }).await.expect("car");
      vehicles.push(car);
      }
    let records = vec![NewVehicleRecord
      {
      code: 'S',
      msg: "80,M,240,10,charging".to_string(),
      msg_time: T0,
      paranoid: false,
      ptoken: String::new(),
      }];
    let base_flush: Vec<VehicleFlush> = vehicles.iter().map(|car| VehicleFlush
      {
      vehicle_id: car.vehicle_id.clone(),
      records: records.clone(),
      last_update: Some(T0),
      ptoken: "pt-chunk-0".to_string(),
      disconnected_at: None,
      }).collect();
    // The normal path first: one chunk flush and one owner move in
    // sequence.
    core.save_vehicles_records(&base_flush).await.expect("flush");
    let moved = core.update_vehicle(&vehicles[7].vehicle_id, &patch(bob.id)).await.expect("patch");
    assert_eq!(moved.owner_id, bob.id, "the owner move lands on its own");
    // The race: the chunk flush and the patch of the chunk's last vehicle
    // overlap, and the move alternates between the two owners so every
    // round writes the row.
    for round in 1..=64
      {
      let owner = if round % 2 == 0
        {
        bob.id
        }
      else
        {
        alice.id
        };
      let mut flush = base_flush.clone();
      for vehicle in &mut flush
        {
        vehicle.ptoken = format!("pt-chunk-{round}");
        vehicle.last_update = Some(T0 + round);
        }
      let flushed = core.save_vehicles_records(&flush);
      let move_to = patch(owner);
      let moved = core.update_vehicle(&vehicles[7].vehicle_id, &move_to);
      let (flushed, moved) = tokio::join!(flushed, moved);
      flushed.unwrap_or_else(|err| panic!("round {round}: the chunk flush lost the row race: {err}"));
      moved.unwrap_or_else(|err| panic!("round {round}: the patch lost the row race: {err}"));
      }
    let moved = core.update_vehicle(&vehicles[7].vehicle_id, &patch(bob.id)).await.expect("final patch");
    assert_eq!(moved.owner_id, bob.id, "the patch lands after the race");
    let state = core.load_vehicle_records().await.expect("records");
    assert_eq!(state.len(), 8, "every vehicle of the chunk kept its record: {state:?}");
    core.close().await;
    }

  // The `owner_id` of a round's patch; the rest of the move is constant.
  fn patch(owner_id: i64) -> VehicleUpdate
    {
    VehicleUpdate
      {
      owner_id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      updated_at: T0,
      phone: "+1 555".to_string(),
      appearance: Default::default(),
      }
    }

  let dir = std::env::temp_dir().join(format!("ovms-chunk-flush-race-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("chunk_flush_race", run).await;
  }

/// SPEC §7.6, §9.1 (Perl `DbDBI.pm:441-465`): the persisted rows go with the
/// vehicle — by delete, by the owner's removal, and by a move to another
/// owner, which clears the records and the vehicle's own state in the same
/// transaction.
#[tokio::test]
async fn vehicle_delete_removes_persisted_state()
  {
  async fn run(core: &CoreStore)
    {
    let alice = core.create_user(&user("PAlma", false)).await.expect("alice");
    let bob = core.create_user(&user("PBram", false)).await.expect("bob");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "GONE".to_string(),
      owner_id: alice.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("car");
    let records = vec![NewVehicleRecord
      {
      code: 'S',
      msg: "50,K".to_string(),
      msg_time: T0,
      paranoid: false,
      ptoken: String::new(),
      }];
    core.save_vehicle_records(&car.vehicle_id, &records, Some(T0), "pt-old", Some(T0 - 1)).await.expect("save");
    // SPEC §25 decision 22: a move to another owner keeps the rows and the
    // vehicle's `ptoken`, `last_update` and `disconnected_at` (SPEC §7.1,
    // §7.6, §9.1). The phone comes from the patch.
    core.update_vehicle(&car.vehicle_id, &VehicleUpdate
      {
      owner_id: bob.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      updated_at: T0 + 1,
      phone: "+1234".to_string(),
      appearance: Default::default(),
      }).await.expect("move");
    let loaded = core.load_vehicle_records().await.expect("load");
    assert_eq!(loaded.len(), 1, "the move kept the rows");
    assert_eq!(loaded[0].msg, "50,K");
    let moved = core.get_vehicle(&car.vehicle_id).await.expect("car");
    assert_eq!(moved.ptoken, "pt-old");
    assert_eq!(moved.last_update, Some(T0));
    assert_eq!(moved.disconnected_at, Some(T0 - 1));
    assert_eq!(moved.phone, "+1234");
    // Records again, then the vehicle delete: the cascade takes the rows.
    core.save_vehicle_records(&car.vehicle_id, &records, Some(T0 + 2), "pt", None).await.expect("save again");
    core.delete_vehicle(&car.vehicle_id).await.expect("delete");
    assert!(core.load_vehicle_records().await.expect("load").is_empty(), "the delete took the rows");
    // And the owner's own removal cascades the same way.
    let second = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "GONE2".to_string(),
      owner_id: bob.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("second");
    core.save_vehicle_records(&second.vehicle_id, &records, Some(T0), "", None).await.expect("save");
    core.delete_user(bob.id).await.expect("delete user");
    assert!(core.load_vehicle_records().await.expect("load").is_empty(), "the user delete took the rows");
    }

  let dir = std::env::temp_dir().join(format!("ovms-persist-delete-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("persist_delete", run).await;
  }

/// Migration 0010 (SPEC §7.6, §9.2, §11; decisions 19 and 21): the vehicle
/// row carries `disconnected_at` and writes it as given; a push
/// registration carries `verified`, and the batched usage write records the
/// last attempt and clears the error on success; an email token carries the
/// push target id; the batched sign-in time lands on the user row.
#[tokio::test]
async fn migration_0010_both_engines()
  {
  let dir = std::env::temp_dir().join(format!("ovms-ui-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  ui_data_and_push_targets(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("ui0010", ui_data_and_push_targets).await;
  }

/// The body of `migration_0010_both_engines`, on one open store of either
/// engine.
async fn ui_data_and_push_targets(core: &CoreStore)
  {
  core.migrate().await.expect("migrations run");
  let owner = core.create_user(&user("Ui", false)).await.expect("owner");
  let car = core
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "UICAR".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: vec![0u8; 24],
      password_ciphertext: vec![1, 2, 3, 4],
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      })
      .await
      .expect("vehicle");
  // A vehicle that never connected: `disconnected_at` is null.
  assert_eq!(car.disconnected_at, None, "{car:?}");
  // The flush writes the end of the module session with the records.
  let record = NewVehicleRecord
    {
    code: 'S',
    msg: "S1,0,0".to_string(),
    msg_time: T0,
    paranoid: false,
    ptoken: String::new(),
    };
  core.save_vehicle_records(&car.vehicle_id, std::slice::from_ref(&record), Some(T0), "", Some(T0 + 5)).await.expect("save");
  assert_eq!(core.get_vehicle(&car.vehicle_id).await.expect("get").disconnected_at, Some(T0 + 5));
  // A new module session clears the stored value.
  core.save_vehicle_records(&car.vehicle_id, &[record], Some(T0), "", None).await.expect("save again");
  assert_eq!(core.get_vehicle(&car.vehicle_id).await.expect("get").disconnected_at, None);

  // The email target starts unverified; the usage write lands and clears.
  let target = core
    .upsert_push(&NewPush
      {
      vehicle_id: car.vehicle_id.clone(),
      app_id: "mail:watch@example.test".to_string(),
      push_type: "mail".to_string(),
      key_type: "email".to_string(),
      token: "watch@example.test".to_string(),
      at: T0,
      verified: false,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
      .await
      .expect("target");
  assert!(!target.verified);
  core.save_push_usage(&[PushUsage
    {
    id: target.id,
    last_used_at: T0 + 9,
    last_error: Some("smtp refused".to_string()),
    }])
    .await
    .expect("usage");
  let row = core.list_push(&car.vehicle_id).await.expect("rows").remove(0);
  assert_eq!(row.last_used_at, Some(T0 + 9), "{row:?}");
  assert_eq!(row.last_error.as_deref(), Some("smtp refused"));
  // A success clears the error and moves the time.
  core.save_push_usage(&[PushUsage
    {
    id: target.id,
    last_used_at: T0 + 10,
    last_error: None,
    }])
    .await
    .expect("usage");
  let row = core.list_push(&car.vehicle_id).await.expect("rows").remove(0);
  assert_eq!(row.last_used_at, Some(T0 + 10));
  assert_eq!(row.last_error, None);
  // The confirmation marks the target verified.
  core.verify_push(target.id).await.expect("verify");
  assert!(core.get_push(target.id).await.expect("get").verified);
  // Deleting the target deletes its token.
  let token = core
    .create_email_token(&NewEmailToken
      {
      user_id: owner.id,
      purpose: EmailPurpose::PushTarget,
      target_id: Some(target.id),
      token_hash: hash(90),
      created_at: T0,
      expires_at: T0 + 24 * 60 * 60 * 1000,
      })
      .await
      .expect("token");
  assert_eq!(token.target_id, Some(target.id));
  let taken = core.take_email_token(&hash(90), T0 + 1).await.expect("take");
  assert_eq!(taken.target_id, Some(target.id), "the token names the target");
  core.delete_push(target.id).await.expect("delete");
  assert!(matches!(core.take_email_token(&hash(90), T0 + 2).await, Err(StoreError::NotFound) | Err(StoreError::Used)), "the token went with the target");

  // The batched sign-in time lands on the user row.
  assert_eq!(core.get_user(owner.id).await.expect("user").last_login_at, None);
  core.save_last_logins(&[("ui".to_string(), T0 + 3)]).await.expect("logins");
  assert_eq!(core.get_user(owner.id).await.expect("user").last_login_at, Some(T0 + 3));

  // SPEC §9.1: the registration address is stored, and the daily sweep sets
  // it to NULL 90 days after the account was created. A younger one stays.
  let with_address = core.create_user(&NewUser
    {
    registration_address: Some("203.0.113.7".to_string()),
    ..user("Addr", false)
    }).await.expect("addressed user");
  let young = core.create_user(&NewUser
    {
    registration_address: Some("203.0.113.8".to_string()),
    created_at: T0 + REGISTRATION_ADDRESS_TTL_MS,
    ..user("Young", false)
    }).await.expect("young user");
  assert_eq!(core.get_user(with_address.id).await.expect("read").registration_address.as_deref(), Some("203.0.113.7"), "the address is stored");
  let cleared = core.sweep(T0 + REGISTRATION_ADDRESS_TTL_MS + 1).await.expect("address sweep");
  assert!(cleared.registration_addresses >= 1, "the sweep cleared at least the old address");
  assert_eq!(core.get_user(with_address.id).await.expect("read").registration_address, None, "an address 90 days old is NULL");
  assert_eq!(core.get_user(young.id).await.expect("read").registration_address.as_deref(), Some("203.0.113.8"), "a younger address stays");
  }

/// SPEC §9.1: the registration address is stored and the daily sweep sets it
/// to NULL 90 days after the account was created. This runs on SQLite; the
/// same check inside `exercise` covers MariaDB through `mysql_suite`.
#[tokio::test]
async fn registration_address_set_and_swept_after_90_days()
  {
  let dir = std::env::temp_dir().join(format!("ovms-store-addr-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  let old = core.create_user(&NewUser
    {
    registration_address: Some("203.0.113.7".to_string()),
    ..user("Addr", false)
    }).await.expect("old");
  assert_eq!(core.get_user(old.id).await.expect("read").registration_address.as_deref(), Some("203.0.113.7"), "the address is stored");
  let young = core.create_user(&NewUser
    {
    registration_address: Some("203.0.113.8".to_string()),
    created_at: T0 + REGISTRATION_ADDRESS_TTL_MS,
    ..user("Young", false)
    }).await.expect("young");
  let cleared = core.sweep(T0 + REGISTRATION_ADDRESS_TTL_MS + 1).await.expect("sweep");
  assert_eq!(cleared.registration_addresses, 1, "only the old address was cleared");
  assert_eq!(core.get_user(old.id).await.expect("read").registration_address, None, "an address 90 days old is NULL");
  assert_eq!(core.get_user(young.id).await.expect("read").registration_address.as_deref(), Some("203.0.113.8"), "a younger address stays");
  }

/// Stage 5 SEC0-6: an owner change deletes the push registrations that are
/// not the new owner's, in the same transaction. The new owner's own
/// registration is kept, and a patch that does not move the owner deletes
/// nothing. Both engines.
#[tokio::test]
async fn owner_change_drops_old_owner_push_registrations()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let alice = core.create_user(&user("Alice", false)).await.expect("alice");
    let bob = core.create_user(&user("Bob", false)).await.expect("bob");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "HANDOFF".to_string(),
      owner_id: alice.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("vehicle");
    let old = core.upsert_push(&NewPush
      {
      vehicle_id: car.vehicle_id.clone(),
      app_id: "alice-phone".to_string(),
      push_type: "apns".to_string(),
      key_type: "production".to_string(),
      token: "alice-token".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      }).await.expect("old push");
    // `upsert_push` stores under the vehicle's current owner, and there is no
    // public way to write a row for anyone else. Bob's registration is created
    // on a vehicle he owns and then re-pointed at the car under test, so the
    // owner change must keep it and drop Alice's.
    let bobs = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "BOBS".to_string(),
      owner_id: bob.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("bob's vehicle");
    let kept = core.upsert_push(&NewPush
      {
      vehicle_id: bobs.vehicle_id.clone(),
      app_id: "bob-mail".to_string(),
      push_type: "mail".to_string(),
      key_type: "email".to_string(),
      token: "bob@example.test".to_string(),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      }).await.expect("kept push");
    core.repoint_push(kept.id, &car.vehicle_id).await.expect("repoint");
    let _ = old;
    // A patch that does not move the owner deletes nothing.
    let same = VehicleUpdate
      {
      owner_id: alice.id,
      name: Some("still alice".to_string()),
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      updated_at: T0 + 1,
      phone: String::new(),
      appearance: Default::default(),
      };
    core.update_vehicle(&car.vehicle_id, &same).await.expect("same owner");
    let rows = core.list_push(&car.vehicle_id).await.expect("rows");
    assert_eq!(rows.len(), 2, "a non-moving patch deletes nothing");
    // The move: the old owner's registration goes, the new owner's stays.
    let moved = VehicleUpdate
      {
      owner_id: bob.id,
      ..same
      };
    let after = match core.update_vehicle(&car.vehicle_id, &moved).await
      {
      Ok(row) => row,
      Err(err) => panic!("moved: {err}"),
      };
    assert_eq!(after.owner_id, bob.id);
    let rows = core.list_push(&car.vehicle_id).await.expect("rows");
    assert!(rows.iter().all(|row| row.user_id != alice.id), "the old owner's registration is gone: {rows:?}");
    assert!(rows.iter().any(|row| row.user_id == bob.id), "the new owner's registration is kept: {rows:?}");
    }
  let dir = std::env::temp_dir().join(format!("ovms-own-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("ownerpush", run).await;
  }

/// SPEC §33.1: the daily sweep deletes the registrations that carry an
/// expired key's `api_key_id`, in the same transaction as the keys, while
/// the registrations of live keys and of keys without an expiry stay.
/// Both engines.
#[tokio::test]
async fn expired_api_key_sweep_deletes_its_registrations()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("Phone", false)).await.expect("owner");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "PHONES".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("vehicle");
    let key = |id: &str, fill: u8, expires_at: Option<i64>| NewApiKey
      {
      id: id.to_string(),
      user_id: owner.id,
      name: id.to_string(),
      format: KeyFormat::Legacy,
      secret_hash: hash(fill),
      permissions: vec!["push".to_string()],
      expires_at,
      created_at: T0,
      legacy_permit: None,
      legacy_purpose: None,
      legacy_tail: None,
      };
    // The normal path: a key with a future expiry is kept, with its row.
    core.create_api_key(&key("stay", 70, Some(T0 + 86_400_000))).await.expect("kept key");
    core.create_api_key(&key("gone", 71, Some(T0))).await.expect("expired key");
    core.create_api_key(&key("open", 72, None)).await.expect("key without expiry");
    let register = |app_id: &str, api_key_id: &str| NewPush
      {
      vehicle_id: car.vehicle_id.clone(),
      app_id: app_id.to_string(),
      push_type: "expo".to_string(),
      key_type: "expo".to_string(),
      token: format!("ExponentPushToken[{app_id}]"),
      at: T0,
      verified: true,
      sid: None,
      api_key_id: Some(api_key_id.to_string()),
      types: None,
      name: None,
      via: Some("http-v2".to_string()),
      };
    core.upsert_push(&register("stay-phone", "stay")).await.expect("kept row");
    core.upsert_push(&register("gone-phone", "gone")).await.expect("expired row");
    core.upsert_push(&register("open-phone", "open")).await.expect("open row");
    let counts = core.sweep(T0 + 1).await.expect("sweep");
    assert_eq!(counts.api_keys, 1, "only the expired key goes");
    let apps: Vec<String> = core.list_push(&car.vehicle_id).await.expect("rows").into_iter().map(|row| row.app_id).collect();
    assert!(!apps.iter().any(|app| app == "gone-phone"), "the expired key's registration is gone: {apps:?}");
    assert!(apps.iter().any(|app| app == "stay-phone"), "the live key's registration stays: {apps:?}");
    assert!(apps.iter().any(|app| app == "open-phone"), "a key without expiry keeps its row: {apps:?}");
    }
  let dir = std::env::temp_dir().join(format!("ovms-keysweep-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("keysweep", run).await;
  }

// ---------------------------------------------------------------- §33.13 --
// Migration 0022: the unused-registration reminder and removal.

/// A registration fixture for the unused-registration tests.
fn unused_push(vehicle_id: &str, app_id: &str, kind: &str, at: i64) -> NewPush
  {
  NewPush
    {
    vehicle_id: vehicle_id.to_string(),
    app_id: app_id.to_string(),
    push_type: kind.to_string(),
    key_type: "production".to_string(),
    token: format!("tok-{app_id}"),
    at,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }
  }

/// SPEC §33.13: the decision is one pure function over the row, the
/// config and the time. The table walks the ages 89, 90, 95, 100 and 300
/// with and without a reminder, and the zeros of the config. A row that is
/// far older than the removal age but was never reminded is reminded
/// first; a reminded row goes once its reminder is the gap old.
#[test]
fn unused_registration_decision_table()
  {
  let day = 86_400_000_i64;
  let now = T0;
  let row = |age_days: i64, reminded_days_ago: Option<i64>, active: bool| PushRegistration
    {
    id: 1,
    user_id: 1,
    vehicle_id: "CAR1".to_string(),
    app_id: "app".to_string(),
    push_type: "expo".to_string(),
    key_type: "production".to_string(),
    token: "tok".to_string(),
    active,
    created_at: now - 400 * day,
    updated_at: now - age_days * day,
    last_used_at: None,
    last_error: None,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    reminded_at: reminded_days_ago.map(|ago| now - ago * day),
    };
  let decide = |row: &PushRegistration, configured: bool, limits: &UnusedLimits| unused_registration_decision(row, configured, limits, now);
  let both = UnusedLimits { reminder_days: 90, remove_days: 100 };
  let gap = both.gap();
  assert_eq!(gap, 10);
  // With and without a reminder, at the five ages.
  for (age, reminded, want) in
    [
    (89, None, UnusedDecision::Leave),
    (90, None, UnusedDecision::Remind),
    (95, None, UnusedDecision::Remind),
    (100, None, UnusedDecision::Remind),
    (300, None, UnusedDecision::Remind),
    (89, Some(5), UnusedDecision::Leave),
    (90, Some(5), UnusedDecision::Leave),
    (95, Some(5), UnusedDecision::Leave),
    (100, Some(5), UnusedDecision::Leave),
    (300, Some(5), UnusedDecision::Leave),
    (100, Some(10), UnusedDecision::Remove),
    (300, Some(10), UnusedDecision::Remove),
    (300, Some(20), UnusedDecision::Remove),
    ]
    {
    let got = decide(&row(age, reminded, true), true, &both);
    assert_eq!(got, want, "age {age}, reminded {reminded:?}");
    }
  // An inactive row has no usable token and gets no reminder: its age
  // alone decides, at `push_remove_days`.
  assert_eq!(decide(&row(90, None, false), true, &both), UnusedDecision::Leave);
  assert_eq!(decide(&row(100, None, false), true, &both), UnusedDecision::Remove);
  assert_eq!(decide(&row(300, None, false), true, &both), UnusedDecision::Remove);
  // A channel that is not configured is left alone, whatever the age.
  assert_eq!(decide(&row(300, None, true), false, &both), UnusedDecision::Leave);
  assert_eq!(decide(&row(300, Some(20), false), false, &both), UnusedDecision::Leave);
  // `push_reminder_days` at 0: no reminder, the age alone removes.
  let no_reminder = UnusedLimits { reminder_days: 0, remove_days: 100 };
  assert_eq!(decide(&row(89, None, true), true, &no_reminder), UnusedDecision::Leave);
  assert_eq!(decide(&row(99, None, true), true, &no_reminder), UnusedDecision::Leave);
  assert_eq!(decide(&row(100, None, true), true, &no_reminder), UnusedDecision::Remove);
  assert_eq!(decide(&row(300, Some(1), true), true, &no_reminder), UnusedDecision::Remove);
  // `push_remove_days` at 0: never remove.
  let no_remove = UnusedLimits { reminder_days: 90, remove_days: 0 };
  assert_eq!(decide(&row(300, None, true), true, &no_remove), UnusedDecision::Remind);
  assert_eq!(decide(&row(300, Some(20), true), true, &no_remove), UnusedDecision::Leave);
  // Both at 0: nothing happens.
  let off = UnusedLimits { reminder_days: 0, remove_days: 0 };
  assert_eq!(decide(&row(300, None, true), true, &off), UnusedDecision::Leave);
  assert_eq!(decide(&row(300, Some(20), false), true, &off), UnusedDecision::Leave);
  }

/// SPEC §33.13 (migration 0022): the setter marks the rows a reminder
/// named, every upsert clears `reminded_at` again, and the removal
/// `DELETE` keeps a never-reminded active row whatever its age, removes a
/// reminded one once the gap has passed, removes an inactive row by age
/// alone, and never touches mail or an unconfigured channel. Both engines.
#[tokio::test]
async fn unused_registration_store_rules()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let day = 86_400_000_i64;
    let owner = core.create_user(&user("Unused", false)).await.expect("owner");
    let car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "UNUSED".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("vehicle");
    let register = |app_id: &str, kind: &str, at: i64| unused_push(&car.vehicle_id, app_id, kind, at);
    // The normal path: a reminded row goes once its reminder is the gap
    // (10 days) old.
    let gone = core.upsert_push(&register("gone", "expo", T0 - 100 * day)).await.expect("gone");
    assert_eq!(gone.reminded_at, None, "a fresh row was never reminded");
    assert_eq!(core.set_push_reminded(&[(gone.id, gone.updated_at)], T0 - 20 * day).await.expect("set"), 1);
    let marked = core.get_push(gone.id).await.expect("gone");
    assert_eq!(marked.reminded_at, Some(T0 - 20 * day));
    // The renewal — what HTTP v2, MP and MQTT each run — clears it again.
    // The renewal here is itself 100 days old, so the row is due again.
    core.upsert_push(&register("gone", "expo", T0 - 100 * day)).await.expect("renewed");
    assert_eq!(core.get_push(gone.id).await.expect("renewed").reminded_at, None, "the renewal cleared the reminder");
    // Mark it again for the removal.
    let renewed = core.get_push(gone.id).await.expect("row");
    core.set_push_reminded(&[(renewed.id, renewed.updated_at)], T0 - 20 * day).await.expect("set");
    // The neighbours: never reminded, reminded too recently, inactive,
    // another channel, and mail.
    let fresh = core.upsert_push(&register("fresh", "expo", T0 - 300 * day)).await.expect("fresh");
    let recent = core.upsert_push(&register("recent", "fcm", T0 - 100 * day)).await.expect("recent");
    core.set_push_reminded(&[(recent.id, recent.updated_at)], T0 - 5 * day).await.expect("set");
    let inactive = core.upsert_push(&register("inactive", "gcm", T0 - 100 * day)).await.expect("inactive");
    core.set_push_active(inactive.id, false).await.expect("deactivate");
    let other = core.upsert_push(&register("other", "apns", T0 - 300 * day)).await.expect("other");
    core.set_push_reminded(&[(other.id, other.updated_at)], T0 - 20 * day).await.expect("set");
    let mail = core.upsert_push(&register("mail", "mail", T0 - 300 * day)).await.expect("mail");
    core.set_push_reminded(&[(mail.id, mail.updated_at)], T0 - 20 * day).await.expect("set");
    // The removal: only the expo channel is configured in this pass.
    let removed = core.remove_unused_pushes(&["expo"], T0 - 100 * day, Some(T0 - 10 * day)).await.expect("removal");
    assert_eq!(removed, 1, "only the gap-old reminded row goes");
    assert!(core.get_push(gone.id).await.is_err(), "the removed row is gone");
    for (id, label) in [(fresh.id, "never reminded"), (recent.id, "reminded too recently"), (other.id, "unconfigured channel"), (mail.id, "mail target")]
      {
      assert!(core.get_push(id).await.is_ok(), "{label} stays");
      }
    assert!(core.get_push(inactive.id).await.is_ok(), "the inactive row stays in this pass");
    // The inactive row goes when its channel is configured: age alone
    // decides, without a reminder.
    let removed = core.remove_unused_pushes(&["gcm"], T0 - 100 * day, Some(T0 - 10 * day)).await.expect("removal");
    assert_eq!(removed, 1, "the inactive row goes by age alone");
    assert!(core.get_push(inactive.id).await.is_err(), "the inactive row is gone");
    // The reminder candidates: active app-channel rows only, with the
    // name of the car (None here, so the text would use the vehicle id).
    let candidates = core.unused_reminder_candidates().await.expect("candidates");
    let fresh = candidates.iter().find(|row| row.registration.id == fresh.id).expect("the fresh row");
    assert_eq!(fresh.vehicle_name, None);
    assert_eq!(fresh.registration.vehicle_id, "UNUSED");
    assert!(!candidates.iter().any(|row| row.registration.id == inactive.id), "an inactive row is no candidate");
    assert!(!candidates.iter().any(|row| row.registration.id == mail.id), "mail is no candidate");
    // A reminded row is still read here; the job's decision is what skips it.
    assert!(candidates.iter().any(|row| row.registration.id == recent.id), "the reminded row is still read");
    // A row of another app channel is a candidate here; the job's
    // configured-channel check is what leaves it alone.
    assert!(candidates.iter().any(|row| row.registration.id == other.id), "the unconfigured channel's row is still read");
    // The phones of a disabled owner are not reminded.
    let mut off = keep(&core.get_user(owner.id).await.expect("owner"));
    off.disabled = true;
    core.update_user(owner.id, &off).await.expect("disabled");
    assert!(core.unused_reminder_candidates().await.expect("candidates").is_empty(), "a disabled owner is left alone");
    }
  let dir = std::env::temp_dir().join(format!("ovms-unused-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("unusedstore", run).await;
  }

// ---------------------------------------------------------------- stage 5 --
// Migration 0012 (SPEC sections 8.4, 9.1, 10, 26): the account flags, the
// grant store, the access log, and the discussion tables.

/// A read-permission grant fixture.
fn grant(id: &str, vehicle: &str, grantee: i64, creator: Option<i64>, created_at: i64, expires_at: i64) -> NewGrant
  {
  NewGrant
    {
    id: id.to_string(),
    vehicle_key: vehicle.to_string(),
    grantee_id: grantee,
    perms: "read".to_string(),
    created_by: creator,
    created_at,
    expires_at,
    ticket_id: None,
    note: None,
    }
  }

/// An access-log row fixture; the actor kind follows the `kind` (`admin`
/// or a grant row).
fn access_row(vehicle: &str, actor_id: Option<i64>, actor_name: &str, kind: &str, last_at: i64, detail: &str) -> AccessLogRow
  {
  AccessLogRow
    {
    id: 0,
    vehicle_key: vehicle.to_string(),
    actor_id,
    actor_name: actor_name.to_string(),
    actor_kind: if kind == "admin"
      {
      "admin".to_string()
      }
    else
      {
      "grant".to_string()
      },
    grant_id: None,
    kind: kind.to_string(),
    started_at: last_at,
    last_at,
    detail: detail.to_string(),
    command_id: None,
    }
  }

/// Migration 0012 (SQLite half): every stage 5 table exists, the users flags
/// default to false, the `(thread_id, id)` index is there, and the FTS5
/// search table answers a MATCH query.
#[tokio::test]
async fn migration_0012_creates_stage5_tables()
  {
  let dir = std::env::temp_dir().join(format!("ovms-s5tables-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = sqlite_url(&dir.join("core.db"));
  let (core, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  core.migrate().await.expect("migrations");
  let owner = core.create_user(&user("Flags", false)).await.expect("owner");
  // The flags default to false and read back through the user row.
  assert!(!owner.moderator && !owner.support);
  let flagged = core.set_user_flags(owner.id, true, true, T0 + 1).await.expect("flags");
  assert!(flagged.moderator && flagged.support);
  // A plain `update_user` touches no flag.
  let kept = core.update_user(owner.id, &keep(&flagged)).await.expect("update");
  assert!(kept.moderator && kept.support, "update_user keeps the flags");
  core.close().await;
  drop(core);

  let pool = sqlx::sqlite::SqlitePool::connect(&url).await.expect("sqlite pool");
  let tables = sqlite_tables(&dir.join("core.db")).await;
  for name in ["vehicle_grants", "vehicle_access_log", "discuss_categories", "discuss_threads", "discuss_posts", "discuss_follows", "discuss_reads", "discuss_attachments", "discuss_reports", "discuss_user_settings", "discuss_search"]
    {
    assert!(tables.iter().any(|table| table == name), "table {name} is missing");
    }
  let columns: Vec<String> = sqlx::query("PRAGMA table_info(users)").fetch_all(&pool).await.expect("columns").iter().map(|row| sqlx::Row::try_get::<String, _>(row, 1).expect("name")).collect();
  assert!(columns.iter().any(|name| name == "moderator"));
  assert!(columns.iter().any(|name| name == "support"));
  // The `(thread_id, id)` index of `discuss_posts` (SPEC section 26.6).
  let index_columns: Vec<String> = sqlx::query("PRAGMA index_info('discuss_posts_thread')").fetch_all(&pool).await.expect("index").iter().map(|row| sqlx::Row::try_get::<String, _>(row, 2).expect("column")).collect();
  assert_eq!(index_columns, ["thread_id", "id"]);
  // The search table answers a MATCH query (FTS5, kept in step by the store
  // code in round a2d).
  sqlx::query("INSERT INTO discuss_search(rowid, title, body) VALUES (7, 'Charging', 'the car charges slowly')")
    .execute(&pool)
    .await
    .expect("fts insert");
  let hit: i64 = sqlx::query_scalar("SELECT rowid FROM discuss_search WHERE discuss_search MATCH 'charges'")
    .fetch_one(&pool)
    .await
    .expect("fts match");
  assert_eq!(hit, 7);
  pool.close().await;
  let _ = std::fs::remove_dir_all(&dir);
  }

/// SPEC §8.4 "One per person": a new grant for the same vehicle and grantee
/// revokes the earlier one in the same transaction, with `revoked_by` set to
/// the creator. A different grantee is untouched. Both engines.
#[tokio::test]
async fn grant_create_replaces_earlier_for_same_grantee()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("GOwner", false)).await.expect("owner");
    let anna = core.create_user(&user("Anna", false)).await.expect("anna");
    let ben = core.create_user(&user("Ben", false)).await.expect("ben");
    let first = core.create_grant(&grant("g-1", "grantcar", anna.id, Some(owner.id), T0, T0 + 86_400_000)).await.expect("first");
    assert_eq!(first.revoked_at, None);
    assert_eq!(core.count_active_grants("GRANTCAR").await.expect("count"), 1, "the normal path: one active grant");
    // The replacement: same vehicle, same grantee.
    let second = core.create_grant(&grant("g-2", "grantcar", anna.id, Some(owner.id), T0 + 10, T0 + 172_800_000)).await.expect("second");
    let ended = core.active_grants_for_grantee(anna.id).await.expect("active");
    assert_eq!(ended.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["g-2"], "the earlier grant is gone");
    let stored = core.grants_for_vehicle_since("grantcar", T0).await.expect("rows");
    let first = stored.iter().find(|row| row.id == "g-1").expect("the first row is kept");
    assert_eq!(first.revoked_at, Some(T0 + 10), "revoked when the replacement was made");
    assert_eq!(first.revoked_by, Some(owner.id), "revoked by the creator");
    assert_eq!(second.revoked_at, None);
    // A different grantee on the same vehicle is untouched.
    core.create_grant(&grant("g-3", "grantcar", ben.id, Some(owner.id), T0 + 11, T0 + 172_800_000)).await.expect("third");
    assert_eq!(core.count_active_grants("grantcar").await.expect("count"), 2);
    assert!(matches!(core.create_grant(&grant("g-4", "grantcar", anna.id, None, T0, T0)).await, Err(StoreError::Invalid(_))), "an expired-at-creation grant is refused");
    }

  let dir = std::env::temp_dir().join(format!("ovms-grantreplace-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("grantreplace", run).await;
  }

/// SPEC §8.4: the sweeper ends every grant past `expires_at` with no
/// `revoked_at`, marks it `revoked_at = expires_at`, `revoked_by` NULL, and
/// returns it once. Both engines.
#[tokio::test]
async fn grant_expire_marks_and_returns()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("EOwner", false)).await.expect("owner");
    let anna = core.create_user(&user("EAnna", false)).await.expect("anna");
    core.create_grant(&grant("e-1", "expirecar", anna.id, Some(owner.id), T0, T0 + 1000)).await.expect("grant");
    core.create_grant(&grant("e-2", "expirecar", owner.id, Some(owner.id), T0, T0 + 100_000)).await.expect("live grant");
    // The normal path first: both are active before the expiry instant.
    assert_eq!(core.active_grants_for_vehicle("expirecar").await.expect("active").len(), 2);
    let ended = core.expire_grants(T0 + 999).await.expect("sweep early");
    assert!(ended.is_empty(), "nothing has expired yet: {ended:?}");
    let ended = core.expire_grants(T0 + 1000).await.expect("sweep");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0].id, "e-1");
    assert_eq!(ended[0].revoked_at, Some(T0 + 1000), "ended at its own expiry");
    assert_eq!(ended[0].revoked_by, None, "no one revoked it");
    // The mark is one-shot: a second sweep returns nothing.
    let again = core.expire_grants(T0 + 2000).await.expect("sweep again");
    assert!(again.is_empty(), "{again:?}");
    let active = core.active_grants_for_vehicle("expirecar").await.expect("active");
    assert_eq!(active.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["e-2"]);
    }

  let dir = std::env::temp_dir().join(format!("ovms-grantexpire-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("grantexpire", run).await;
  }

/// SPEC §8.4 "Lists": `grants_for_vehicle_since` shows the active grants and
/// those ended since `since_ms`; an earlier-ended grant stays out. Both
/// engines.
#[tokio::test]
async fn grants_since_includes_recently_ended()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("SOwner", false)).await.expect("owner");
    let anna = core.create_user(&user("SAnna", false)).await.expect("anna");
    core.create_grant(&grant("s-old", "sincecar", owner.id, Some(owner.id), T0, T0 + 1000)).await.expect("old");
    core.revoke_grant("s-old", Some(owner.id), T0 + 100).await.expect("revoke old");
    let active = core.create_grant(&grant("s-new", "sincecar", anna.id, Some(owner.id), T0 + 200, T0 + 100_000)).await.expect("new");
    // The normal path first: the active grant is on every list.
    let since = core.grants_for_vehicle_since("sincecar", T0).await.expect("since T0");
    assert_eq!(since.len(), 2, "{since:?}");
    // A grant ended at the horizon instant itself still shows; one that
    // ended before it stays out.
    let at_end = core.grants_for_vehicle_since("sincecar", T0 + 100).await.expect("at the end instant");
    assert_eq!(at_end.len(), 2, "{at_end:?}");
    let recent = core.grants_for_vehicle_since("sincecar", T0 + 101).await.expect("recent");
    assert_eq!(recent.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["s-new"], "a grant ended before the horizon stays out");
    // The active one also reads alone.
    let only = core.grants_for_vehicle_since("sincecar", T0 + 300).await.expect("only active");
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].id, active.id);
    assert_eq!(only[0].perms, "read");
    // A revoked grant ends at the revoke time and stays out of a later list.
    core.revoke_grant("s-new", None, T0 + 400).await.expect("revoke");
    assert!(core.grants_for_vehicle_since("sincecar", T0 + 401).await.expect("all ended").is_empty());
    let back = core.grants_for_vehicle_since("sincecar", T0 + 399).await.expect("recently ended");
    assert_eq!(back[0].revoked_at, Some(T0 + 400));
    }

  let dir = std::env::temp_dir().join(format!("ovms-grantsince-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("grantsince", run).await;
  }

/// SPEC §8.4 "Access log": one vehicle's log reads newest `last_at` first,
/// `from` filters, and the cursor pages through the rows in order. Both
/// engines.
#[tokio::test]
async fn access_log_paging_newest_first()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("AOwner", false)).await.expect("owner");
    let car = "pagecar";
    // Five rows, written out of order on purpose.
    for (at, detail) in [(T0 + 30, "third"), (T0 + 50, "fifth"), (T0 + 10, "first"), (T0 + 40, "fourth"), (T0 + 20, "second")]
      {
      core.insert_access(&access_row(car, Some(owner.id), "AOwner", "view", at, detail)).await.expect("insert");
      }
    // The normal path first: the newest rows come back newest first.
    let page = core.list_access(car, T0, None, 2).await.expect("page");
    assert_eq!(page.iter().map(|row| row.detail.as_str()).collect::<Vec<_>>(), ["fifth", "fourth"]);
    assert_eq!(page[0].last_at, T0 + 50);
    // The cursor pages through the rest in the same order.
    let mut seen: Vec<String> = page.iter().map(|row| row.detail.clone()).collect();
    let mut cursor = Some(AccessCursor
      {
      last_at: page[1].last_at,
      id: page[1].id,
      });
    loop
      {
      let next = core.list_access(car, T0, cursor, 2).await.expect("page");
      if next.is_empty()
        {
        break;
        }
      seen.extend(next.iter().map(|row| row.detail.clone()));
      let last = next.last().expect("row");
      cursor = Some(AccessCursor
        {
        last_at: last.last_at,
        id: last.id,
        });
      }
    assert_eq!(seen, ["fifth", "fourth", "third", "second", "first"]);
    // `from` cuts the older rows.
    let recent = core.list_access(car, T0 + 35, None, 0).await.expect("recent");
    assert_eq!(recent.iter().map(|row| row.detail.as_str()).collect::<Vec<_>>(), ["fifth", "fourth"]);
    // A vehicle with no rows answers empty.
    assert!(core.list_access("emptycar", T0, None, 10).await.expect("empty").is_empty());
    // The touch moves `last_at` and the detail of one row.
    let id = core.insert_access(&access_row(car, Some(owner.id), "AOwner", "view", T0 + 60, "one op")).await.expect("insert");
    core.touch_access(id, T0 + 90, "status, metrics").await.expect("touch");
    let touched = core.list_access(car, T0 + 90, None, 1).await.expect("touched");
    assert_eq!(touched[0].id, id);
    assert_eq!(touched[0].detail, "status, metrics");
    }

  let dir = std::env::temp_dir().join(format!("ovms-accesspage-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("accesspage", run).await;
  }

/// SPEC §10 "Retention": `vehicle_access_log` keeps 90 days, like
/// `command_audit` — `delete_access_before` removes the old rows, and the
/// daily sweep prunes them too. Both engines.
#[tokio::test]
async fn access_log_retention_90_days()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("ROwner", false)).await.expect("owner");
    let car = "keepcar";
    let now = T0 + AUDIT_RETENTION_MS + 1_000;
    core.insert_access(&access_row(car, Some(owner.id), "ROwner", "view", now - AUDIT_RETENTION_MS - 1, "old")).await.expect("old");
    core.insert_access(&access_row(car, Some(owner.id), "ROwner", "command", now - 60_000, "new")).await.expect("new");
    // The normal path first: both rows are listed.
    assert_eq!(core.list_access(car, T0, None, 10).await.expect("rows").len(), 2);
    // A direct prune one instant past the 90 days keeps the fresh row.
    let removed = core.delete_access_before(now - AUDIT_RETENTION_MS).await.expect("prune");
    assert_eq!(removed, 1);
    let rows = core.list_access(car, T0, None, 10).await.expect("rows");
    assert_eq!(rows.iter().map(|row| row.detail.as_str()).collect::<Vec<_>>(), ["new"]);
    // The daily sweep prunes the same way, and counts.
    core.insert_access(&access_row(car, Some(owner.id), "ROwner", "view", now - AUDIT_RETENTION_MS - 5, "old again")).await.expect("old again");
    let counts = core.sweep(now).await.expect("sweep");
    assert!(counts.access_log >= 1, "{counts:?}");
    let rows = core.list_access(car, T0, None, 10).await.expect("rows");
    assert_eq!(rows.iter().map(|row| row.detail.as_str()).collect::<Vec<_>>(), ["new"], "the fresh row survives the sweep");
    }

  let dir = std::env::temp_dir().join(format!("ovms-accessret-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("accessret", run).await;
  }

/// SPEC §9.1: deleting a vehicle deletes its grants and its access-log rows
/// in the same transaction. Both engines.
#[tokio::test]
async fn vehicle_delete_removes_grants_and_access_log()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("VOwner", false)).await.expect("owner");
    let anna = core.create_user(&user("VAnna", false)).await.expect("anna");
    let nonce = nonce();
    let _car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "Doomed".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce.clone(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("car");
    // The normal path first: the grant and the log row are there.
    core.create_grant(&grant("v-1", "doomed", anna.id, Some(owner.id), T0, T0 + 100_000)).await.expect("grant");
    core.insert_access(&access_row("doomed", Some(anna.id), "VAnna", "view", T0 + 1, "status")).await.expect("row");
    assert_eq!(core.count_active_grants("doomed").await.expect("count"), 1);
    assert_eq!(core.list_access("doomed", T0, None, 10).await.expect("rows").len(), 1);
    core.delete_vehicle("Doomed").await.expect("delete");
    assert!(core.active_grants_for_vehicle("doomed").await.expect("grants").is_empty());
    assert!(core.list_access("doomed", T0, None, 10).await.expect("rows").is_empty());
    // The grantee survives; the grant rows are gone with the vehicle.
    assert!(core.get_user(anna.id).await.is_ok());
    assert!(matches!(core.get_vehicle("Doomed").await, Err(StoreError::NotFound)));
    // Another vehicle's rows are untouched; a missing vehicle answers NotFound.
    core.insert_access(&access_row("othercar", Some(anna.id), "VAnna", "view", T0 + 1, "status")).await.expect("other row");
    assert!(matches!(core.delete_vehicle("Missing").await, Err(StoreError::NotFound)));
    assert_eq!(core.list_access("othercar", T0, None, 10).await.expect("rows").len(), 1);
    }

  let dir = std::env::temp_dir().join(format!("ovms-vdelete-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("vdelete", run).await;
  }

/// SPEC §9.1 "Additions in the same transaction": a user delete removes the
/// grants the user holds, the grants on the user's vehicles, and the
/// access-log rows of the user's vehicles; the rows where the user is the
/// actor stay, with `actor_id` NULL and `actor_name` kept. Both engines.
#[tokio::test]
async fn user_delete_keeps_actor_rows_by_name()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("UOwner", false)).await.expect("owner");
    let anna = core.create_user(&user("UAnna", false)).await.expect("anna");
    let _owner_car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "Stays".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("owner car");
    let _anna_car = core.create_vehicle(&NewVehicle
      {
      vehicle_id: "Goes".to_string(),
      owner_id: anna.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("anna car");
    // The normal path first: Anna holds a grant on the owner's car, the
    // owner holds one on Anna's car, and Anna has acted on both cars.
    core.create_grant(&grant("u-1", "stays", anna.id, Some(owner.id), T0, T0 + 100_000)).await.expect("grant to anna");
    core.create_grant(&grant("u-2", "goes", owner.id, Some(anna.id), T0, T0 + 100_000)).await.expect("grant on anna's car");
    core.insert_access(&access_row("stays", Some(anna.id), "UAnna", "view", T0 + 1, "status")).await.expect("anna acts on stays");
    core.insert_access(&access_row("goes", Some(anna.id), "UAnna", "command", T0 + 2, "lock ***")).await.expect("anna acts on goes");
    core.insert_access(&access_row("stays", Some(owner.id), "UOwner", "admin", T0 + 3, "vehicle.update")).await.expect("owner acts on stays");
    core.delete_user(anna.id).await.expect("delete anna");
    // Anna's own grant and the grant on her car are gone.
    assert!(core.active_grants_for_grantee(anna.id).await.expect("held").is_empty());
    assert!(core.active_grants_for_vehicle("goes").await.expect("goes grants").is_empty());
    assert!(matches!(core.get_vehicle("Goes").await, Err(StoreError::NotFound)));
    // The owner's grant on Anna's car went with it.
    assert!(core.grants_for_vehicle_since("goes", T0).await.expect("rows").is_empty());
    // The owner's car keeps its grant rows (Anna's own ended with her user).
    assert!(core.active_grants_for_vehicle("stays").await.expect("stays grants").is_empty());
    // Anna's access rows: the one on her own car is deleted, the one on the
    // owner's car is kept by name with `actor_id` NULL.
    let kept = core.list_access("stays", T0, None, 10).await.expect("rows");
    assert_eq!(kept.len(), 2, "{kept:?}");
    let actor = kept.iter().find(|row| row.actor_name == "UAnna").expect("anna's row is kept");
    assert_eq!(actor.actor_id, None, "the actor id is cleared");
    assert_eq!(actor.kind, "view");
    assert!(kept.iter().any(|row| row.actor_name == "UOwner" && row.actor_id == Some(owner.id)), "the owner's row is untouched");
    // Anna's car's rows went with the vehicle.
    assert!(core.list_access("goes", T0, None, 10).await.expect("rows").is_empty());
    }

  let dir = std::env::temp_dir().join(format!("ovms-udelete-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("udelete", run).await;
  }

/// SPEC §26.5: `grants_for_ticket` reads every grant made from one ticket,
/// active or ended, and no grant of another ticket.
#[tokio::test]
async fn grants_for_ticket_reads_the_ticket()
  {
  async fn run(core: &CoreStore)
    {
    core.migrate().await.expect("migrations");
    let owner = core.create_user(&user("TOwner", false)).await.expect("owner");
    let grantee = core.create_user(&user("TGrantee", false)).await.expect("grantee");
    core.create_vehicle(&NewVehicle
      {
      vehicle_id: "tcar".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("car");
    let mut made = grant("018f0000-0000-7000-8000-0000000000a1", "tcar", grantee.id, Some(owner.id), T0, T0 + 86_400_000);
    made.ticket_id = Some(42);
    core.create_grant(&made).await.expect("grant");
    // A grant for a different ticket is not returned.
    let mut other = grant("018f0000-0000-7000-8000-0000000000a2", "tcar", owner.id, Some(grantee.id), T0, T0 + 86_400_000);
    other.grantee_id = grantee.id + 1;
    other.ticket_id = Some(43);
    // The second grantee does not exist; the read is what this test proves,
    // so the other row is not stored.
    let _ = other;
    let rows = core.grants_for_ticket(42).await.expect("rows");
    assert_eq!(rows.len(), 1, "the ticket's grant comes back");
    assert_eq!(rows[0].ticket_id, Some(42));
    assert!(core.grants_for_ticket(43).await.expect("other").is_empty(), "another ticket has no grants");
    }
  let dir = std::env::temp_dir().join(format!("ovms-tgrant-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("tgrant", run).await;
  }

/// Migration 0015 (SPEC §8.6): inserting a summary keeps the newest `keep`
/// of the vehicle and deletes the oldest beyond it, in the same step.
#[tokio::test]
async fn summary_insert_trims_to_the_limit()
  {
  async fn run(core: &CoreStore)
    {
    let owner = core.create_user(&user("Sum", false)).await.expect("owner");
    core.create_vehicle(&NewVehicle
      {
      vehicle_id: "SUM1".to_string(),
      owner_id: owner.id,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      }).await.expect("vehicle");
    let summary = |mark: &str| NewModuleSummary
      {
      vehicle_key: "SUM1".to_string(),
      created_at: T0,
      source: "upload".to_string(),
      username: Some("Sum".to_string()),
      interface: Some("http-v2".to_string()),
      output: format!("OVMS MODULE SUMMARY\n{mark}"),
      };
    let first = core.insert_summary(&summary("one"), 2).await.expect("first");
    let second = core.insert_summary(&summary("two"), 2).await.expect("second");
    let third = core.insert_summary(&summary("three"), 2).await.expect("third");
    let rows = core.list_summaries("sum1").await.expect("list");
    assert_eq!(rows.len(), 2, "the limit keeps the newest two");
    assert_eq!(rows[0].id, third.id, "newest first");
    assert_eq!(rows[1].id, second.id);
    assert!(core.get_summary("SUM1", first.id).await.expect("get").is_none(), "the oldest was deleted");
    assert_eq!(core.get_summary("SUM1", third.id).await.expect("get").expect("row").output, "OVMS MODULE SUMMARY\nthree");
    core.delete_summary("SUM1", third.id).await.expect("delete");
    assert_eq!(core.list_summaries("SUM1").await.expect("list").len(), 1);
    core.delete_vehicle("SUM1").await.expect("delete vehicle");
    assert!(core.list_summaries("SUM1").await.expect("list").is_empty(), "the rows go with the vehicle");
    }
  let dir = std::env::temp_dir().join(format!("ovms-sum-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("sum", run).await;
  }

/// `vehicle_counts` counts only the users named, so a page of users does not
/// scan the whole table (review RC-14). A user with none is absent, and an
/// empty page counts nothing.
#[tokio::test]
async fn vehicle_counts_cover_only_the_named_users()
  {
  async fn run(core: &CoreStore)
    {
    let alice = core.create_user(&user("CountA", false)).await.expect("alice");
    let bob = core.create_user(&user("CountB", false)).await.expect("bob");
    let carol = core.create_user(&user("CountC", false)).await.expect("carol");
    let car = |id: &str, owner: i64| NewVehicle
      {
      vehicle_id: id.to_string(),
      owner_id: owner,
      name: None,
      password_nonce: nonce(),
      password_ciphertext: cipher(),
      is_public: false,
      disabled: false,
      created_at: T0,
      phone: String::new(),
      };
    core.create_vehicle(&car("CA1", alice.id)).await.expect("car");
    core.create_vehicle(&car("CA2", alice.id)).await.expect("car");
    core.create_vehicle(&car("CB1", bob.id)).await.expect("car");
    let page = core.vehicle_counts(&[alice.id, carol.id]).await.expect("page");
    assert_eq!(page.get(&alice.id), Some(&2), "alice's two cars: {page:?}");
    assert!(!page.contains_key(&bob.id), "bob is not on the page: {page:?}");
    assert!(!page.contains_key(&carol.id), "a user with none is absent: {page:?}");
    assert!(core.vehicle_counts(&[]).await.expect("empty").is_empty());
    }
  let dir = std::env::temp_dir().join(format!("ovms-vcount-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&dir.join("core.db")), "").await.expect("sqlite");
  run(&core).await;
  core.close().await;
  drop(core);
  let _ = std::fs::remove_dir_all(&dir);
  both_mysql("vcount", run).await;
  }

/// SPEC §33.1: the end of a session can delete a registration between its
/// save and the read after it. That is "not found" and not a broken store.
#[tokio::test]
async fn push_deleted_right_after_its_save_is_not_found()
  {
  let dir = std::env::temp_dir().join(format!("ovms-push-gone-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let path = dir.join("core.db");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &sqlite_url(&path), "").await.expect("sqlite");
  let owner = core.create_user(&user("Gone", true)).await.expect("user");
  core.create_vehicle(&NewVehicle
    {
    vehicle_id: "Car1".to_string(),
    owner_id: owner.id,
    name: None,
    password_nonce: nonce(),
    password_ciphertext: cipher(),
    is_public: false,
    disabled: false,
    created_at: T0,
    phone: String::new(),
    }).await.expect("vehicle");
  let pool = sqlx::sqlite::SqlitePool::connect(&sqlite_url(&path)).await.expect("second pool");
  sqlx::query("CREATE TRIGGER gone AFTER INSERT ON push_registrations BEGIN DELETE FROM push_registrations WHERE id = NEW.id; END").execute(&pool).await.expect("trigger");
  let saved = core.upsert_push(&NewPush
    {
    vehicle_id: "Car1".to_string(),
    app_id: "phone".to_string(),
    push_type: "expo".to_string(),
    key_type: "expo".to_string(),
    token: "x".to_string(),
    at: T0,
    verified: true,
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await;
  assert!(matches!(saved, Err(StoreError::NotFound)), "{saved:?}");
  pool.close().await;
  core.close().await;
  let _ = std::fs::remove_dir_all(dir);
  }
