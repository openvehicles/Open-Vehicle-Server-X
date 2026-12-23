// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 / SPEC §8.4 "Registry": the active grants are loaded at start and
//! kept in step on create, revoke and expiry; the account flags live in the
//! cache. The data only — authorization reads it in a later round.

use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use ovms_core::{Core, CoreLimits};
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryStore,
  NewGrant,
  NewUser,
  };

const T0: i64 = 1_700_000_000_000;

/// A unique per-test suffix for the temporary directory name.
fn stamp() -> u64
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  NEXT.fetch_add(1, Ordering::Relaxed)
  }

/// A user row the test creates; `hash` stands in for a real Argon2 hash.
fn user(name: &str, admin: bool) -> NewUser
  {
  NewUser
    {
    username: name.to_string(),
    email: None,
    email_verified: false,
    password_hash: Some("hash".to_string()),
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: T0,
    }
  }

/// An active read,command grant of `grantee` on `vehicle`, created by `creator`.
fn grant(id: &str, vehicle: &str, grantee: i64, creator: i64) -> NewGrant
  {
  NewGrant
    {
    id: id.to_string(),
    vehicle_key: vehicle.to_string(),
    grantee_id: grantee,
    perms: "read,command".to_string(),
    created_by: Some(creator),
    created_at: T0,
    expires_at: T0 + 100_000,
    ticket_id: None,
    note: Some("from the test".to_string()),
    }
  }

/// The normal path first: a grant created through the registry is in both
/// caches; a revoke and an expiry take it out; a grant loaded at start (a
/// fresh `Core` on the same store) is in the cache; and the account flags
/// ride the user cache.
#[tokio::test]
async fn registry_loads_and_tracks_grants()
  {
  let dir = std::env::temp_dir().join(format!("ovms-reggrant-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
  let registry = core.registry();

  let owner = registry.create_user(&user("RgOwner", false)).await.expect("owner");
  let anna = registry.create_user(&user("RgAnna", false)).await.expect("anna");
  let car = "rgcar";

  // The flags: default false, and a change reads back from the cache on the
  // next request.
  assert!(!registry.user("RgAnna").expect("cached").moderator);
  registry.set_user_flags(anna.id, false, true).await.expect("flags");
  let cached = registry.user("RGANNA").expect("cached");
  assert!(!cached.moderator && cached.support);

  // Create: the grant is in both indexes.
  let made = registry.create_grant(&grant("rg-1", car, anna.id, owner.id)).await.expect("create");
  assert_eq!(made.perms, "read,command");
  assert_eq!(registry.grants_for_vehicle("RGCAR").iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rg-1"]);
  assert_eq!(registry.grants_for_grantee(anna.id).iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rg-1"]);
  assert_eq!(registry.grants_for_grantee(owner.id).len(), 0);

  // One per person: the replacement drops the earlier grant from the cache.
  registry.create_grant(&grant("rg-2", car, anna.id, owner.id)).await.expect("replace");
  assert_eq!(registry.grants_for_grantee(anna.id).iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rg-2"]);
  assert!(store.active_grants_for_grantee(anna.id).await.expect("store").iter().all(|row| row.id == "rg-2"));

  // Revoke: gone from the cache, and the store row is ended by the rector.
  let revoked = registry.revoke_grant("rg-2", Some(owner.id), T0 + 10).await.expect("revoke");
  assert_eq!(revoked.revoked_at, Some(T0 + 10));
  assert_eq!(revoked.revoked_by, Some(owner.id));
  assert!(registry.grants_for_vehicle(car).is_empty());
  assert!(registry.grants_for_grantee(anna.id).is_empty());

  // Expiry: the sweeper ends the row, returns it once, and the cache follows.
  registry.create_grant(&grant("rg-3", car, anna.id, owner.id)).await.expect("third");
  registry.create_grant(&grant("rg-4", car, owner.id, owner.id)).await.expect("fourth");
  let ended = registry.expire_grants(T0 + 100_000).await.expect("expire");
  assert_eq!(ended.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rg-3", "rg-4"]);
  assert_eq!(ended[0].revoked_at, Some(T0 + 100_000));
  assert_eq!(ended[0].revoked_by, None);
  assert!(registry.grants_for_vehicle(car).is_empty(), "the cache is empty after the expiry");
  assert!(registry.expire_grants(T0 + 200_000).await.expect("again").is_empty(), "the mark is one-shot");

  // Load at start: a fresh registry on the same store holds the remaining
  // active grants without a second apply.
  registry.create_grant(&grant("rg-5", car, anna.id, owner.id)).await.expect("fifth");
  let reopened = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core again");
  let loaded = reopened.registry();
  assert_eq!(loaded.grants_for_vehicle("rgcar").iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["rg-5"]);
  assert_eq!(loaded.grants_for_grantee(anna.id).len(), 1);
  // `apply_grant` and `drop_grant` move a row in and out by hand.
  loaded.apply_grant(ovms_store::Grant
    {
    id: "rg-6".to_string(),
    vehicle_key: "rgother".to_string(),
    grantee_id: owner.id,
    perms: "read".to_string(),
    created_by: Some(owner.id),
    created_at: T0,
    expires_at: T0 + 100_000,
    revoked_at: None,
    revoked_by: None,
    ticket_id: None,
    note: None,
    });
  assert_eq!(loaded.grants_for_vehicle("rgother").len(), 1);
  loaded.drop_grant("rg-6");
  assert!(loaded.grants_for_vehicle("rgother").is_empty());

  store.close().await;
  let _ = std::fs::remove_dir_all(&dir);
  }
