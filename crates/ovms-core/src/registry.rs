// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-memory users, vehicles, and revoked credentials.
//! Every write goes through here, then the cache is updated. SPEC §6.
//! Access checks read the cache and do not touch the database.

use std::collections::HashMap;
use std::hash::
  {
  Hash,
  Hasher,
  };

use arc_swap::ArcSwap;
use parking_lot::RwLock;

use ovms_store::
  {
  unix_ms,
  CoreStore,
  DeletedUser,
  // The registry's own `Grant` names the access level (`Owner`, `Admin`,
  // `PublicRead`); the store's grant row comes in under this alias.
  Grant as StoredGrant,
  NewGrant,
  NewPush,
  NewUser,
  NewVehicle,
  PushRegistration,
  User,
  UserUpdate,
  Vehicle,
  VehicleUpdate,
  };

use crate::error::CoreError;
use crate::limits::CoreLimits;
use crate::live::LiveStore;
use crate::model::Principal;

/// SPEC §30 E3: how many push-registration gates the vehicle ids hash into.
/// Fixed, so the gate set cannot grow with the fleet.
const PUSH_GATES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedUser
  {
  pub id: i64,
  pub username: String,
  pub disabled: bool,
  pub is_admin: bool,
  pub must_change_password: bool,
  /// Stage 5 / SPEC §9.1 "Account flags": held in the cache, so a change
  /// takes effect on the next request. They carry no vehicle access; the
  /// forum and support pages read them (section 26).
  pub moderator: bool,
  pub support: bool,
  /// UTC milliseconds (SPEC §9.2, D16): an access token whose `iat`, in
  /// seconds, falls inside or before this instant is dead. Raised on a
  /// password change or reset; the store column keeps the same unit.
  pub session_floor: i64,
  /// When the account row was created (review 2, R2-2: SQLite can reuse a
  /// deleted row's id, so the id alone does not identify the incarnation).
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedVehicle
  {
  pub id: i64,
  pub vehicle_id: String,
  pub owner_id: i64,
  pub owner_username: String,
  pub disabled: bool,
  pub is_public: bool,
  /// The sealed (encrypted) vehicle password. SPEC §6: logins decrypt it
  /// from the cache and never read the store row.
  pub password_nonce: Vec<u8>,
  pub password_ciphertext: Vec<u8>,
  /// The current vehicle row's `created_at` (SPEC §7.5, §30 D2). Owner-facing
  /// reads floor at it, so a reused vehicle id never returns the earlier
  /// owner's rows.
  pub created_at: i64,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode
  {
  Read,
  Write,
  Command,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant
  {
  Owner,
  Admin,
  PublicRead,
  }

/// How a caller reaches one vehicle (SPEC §8.4). `Grant` is returned only
/// for a sign-in session principal (`Principal::User`, the cookie or a JWT),
/// never for an API key, and only for an active, unexpired grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access
  {
  Owner,
  Admin,
  Grant(GrantRef),
  None,
  }

/// The active grant a sign-in session reaches a vehicle through. The fields
/// are what `vehicles.list` and `vehicle.get` carry in their `grant` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRef
  {
  pub id: String,
  /// `read` or `read,command`.
  pub perms: String,
  pub expires_at: i64,
  /// The vehicle's owner, the canonical username.
  pub owner: String,
  pub grantee_id: i64,
  }

#[derive(Default)]
struct Cache
  {
  users: HashMap<i64, CachedUser>,
  by_name: HashMap<String, i64>,
  vehicles: HashMap<String, CachedVehicle>,
  /// Credential key → expiry in unix milliseconds. Expired rows are ignored.
  revoked: HashMap<String, i64>,
  /// Stage 5 / SPEC §8.4 "Registry": the active grants, keyed by their id,
  /// with the two indexes the checks read. Expiry is applied by the sweeper
  /// (`Registry::expire_grants`); until it runs, a past-`expires_at` row
  /// stays in the cache, and a check may treat `expires_at <= now` as ended.
  grants: HashMap<String, StoredGrant>,
  grants_by_vehicle: HashMap<String, Vec<String>>,
  grants_by_grantee: HashMap<i64, Vec<String>>,
  }

#[derive(Clone, Debug)]
pub enum CatalogEvent
  {
  User(String),
  Vehicle(String),
  /// A grant of this grantee changed: created, revoked, expired, or removed
  /// with its vehicle. A grantee's `vehicles.list` and `me.grants.list`
  /// subscriptions wake on it (SPEC §8.4 "Lists").
  Grant(i64),
  /// SPEC §8.4, decision D22: the admin flag was removed from this user. A
  /// WebSocket whose caller is this user re-runs its access sweep at once, so
  /// a foreign subscription ends without waiting for the interval.
  AdminLost(String),
  }

#[derive(Clone)]
pub struct Registry
  {
  store: CoreStore,
  cache: std::sync::Arc<RwLock<Cache>>,
  live: LiveStore,
  hubs: crate::hub::Hubs,
  persist: crate::persist::Persist,
  limits: std::sync::Arc<ArcSwap<CoreLimits>>,
  catalog: tokio::sync::broadcast::Sender<CatalogEvent>,
  /// SPEC §30 E3 (review CON-5): the push-registration gate is a striped
  /// set keyed by the vehicle id's hash, so one vehicle's `save_push` never
  /// serialises another's. A fixed stripe count cannot grow.
  push_gates: std::sync::Arc<Vec<tokio::sync::Mutex<()>>>,
  /// SPEC §9.2 (decision 19 G5): the sign-in times not yet written, the
  /// latest per account. The writer task of SPEC §7.6 flushes them.
  logins: std::sync::Arc<RwLock<HashMap<String, i64>>>,
  /// Test hook (R2-12): when held, `create_vehicle` parks after the store
  /// commit and before the owner re-check, so a test can run a removal
  /// inside that window.
  create_hold: std::sync::Arc<VehicleHold>,
  }

/// The R2-12 vehicle-create hold: the flag the waiter polls and the notify
/// that wakes it.
struct VehicleHold
  {
  on: std::sync::atomic::AtomicBool,
  release: tokio::sync::Notify,
  }

impl Registry
  {
  /// Load the cache from the store: users, vehicles, revoked families, active grants.
  pub async fn load(store: CoreStore, live: LiveStore, hubs: crate::hub::Hubs, persist: crate::persist::Persist, limits: std::sync::Arc<ArcSwap<CoreLimits>>) -> Result<Self, CoreError>
    {
    let (catalog, _) = tokio::sync::broadcast::channel(256);
    let registry = Self
      {
      store,
      cache: std::sync::Arc::new(RwLock::new(Cache::default())),
      live,
      hubs,
      persist,
      limits,
      catalog,
      push_gates: std::sync::Arc::new((0..PUSH_GATES).map(|_| tokio::sync::Mutex::new(())).collect()),
      logins: std::sync::Arc::new(RwLock::new(HashMap::new())),
      create_hold: std::sync::Arc::new(VehicleHold
        {
        on: std::sync::atomic::AtomicBool::new(false),
        release: tokio::sync::Notify::new(),
        }),
      };
    registry.reload().await?;
    Ok(registry)
    }

  /// Test hook (R2-12): while held, `create_vehicle` parks between the store
  /// commit and the owner re-check.
  pub fn hold_vehicle_create(&self, hold: bool)
    {
    self.create_hold.on.store(hold, std::sync::atomic::Ordering::Release);
    }

  /// Releases the vehicle creates parked by `hold_vehicle_create`.
  pub fn release_vehicle_create(&self)
    {
    self.create_hold.on.store(false, std::sync::atomic::Ordering::Release);
    self.create_hold.release.notify_waiters();
    }

  /// Rebuild the whole cache from the store (startup, and a reload).
  pub async fn reload(&self) -> Result<(), CoreError>
    {
    let users = self.store.list_users().await?;
    let vehicles = self.store.list_vehicles().await?;
    let families = self.store.list_revoked_families().await?;
    let grants = self.store.active_grants().await?;
    let mut cache = Cache::default();
    for user in users
      {
      cache.insert_user(&user);
      }
    for vehicle in vehicles
      {
      let owner = cache.users.get(&vehicle.owner_id).map(|user| user.username.clone()).unwrap_or_default();
      cache.insert_vehicle(&vehicle, &owner);
      }
    for family in families
      {
      cache.revoked.insert(credential_key("refresh", &family), i64::MAX);
      }
    for grant in grants
      {
      cache.insert_grant(grant);
      }
    *self.cache.write() = cache;
    Ok(())
    }

  /// A user by username, case-insensitive.
  pub fn user(&self, username: &str) -> Option<CachedUser>
    {
    let cache = self.cache.read();
    let id = *cache.by_name.get(&username.to_lowercase())?;
    cache.users.get(&id).cloned()
    }

  /// SPEC §9.2: the JWT check resolves `sub`, the user id, in the registry.
  pub fn user_by_id(&self, id: i64) -> Option<CachedUser>
    {
    self.cache.read().users.get(&id).cloned()
    }

  /// A vehicle by id, case-insensitive.
  pub fn vehicle(&self, vehicle_id: &str) -> Option<CachedVehicle>
    {
    self.cache.read().vehicles.get(&vehicle_id.to_ascii_lowercase()).cloned()
    }

  /// R2-3: one read of the directory lock that answers whether the login's
  /// user, and its vehicle when it has one, are both still known. A seat
  /// inserted while a removal cascade runs is not among the sessions
  /// `close_user` visits (SPEC §9.1 step 4), so every seat insert re-checks
  /// through here right after it inserts. An empty `vehicle_id` checks the
  /// user alone.
  pub fn session_alive(&self, username: &str, vehicle_id: &str) -> bool
    {
    let cache = self.cache.read();
    let user = cache.by_name.get(&username.to_lowercase()).is_some_and(|id| cache.users.contains_key(id));
    let vehicle = vehicle_id.is_empty() || cache.vehicles.contains_key(&vehicle_id.to_ascii_lowercase());
    user && vehicle
    }

  /// SPEC §8.4, decision D22: whether `username` may still read `vehicle`.
  /// The owner may, an admin may, and a grantee with a live grant may. A
  /// revoked grant, an expired grant, a disabled vehicle or a removed admin
  /// flag all answer no, so a subscription ends on the next sweep.
  pub fn may_read(&self, username: &str, vehicle_id: &str) -> bool
    {
    let cache = self.cache.read();
    let Some(user_id) = cache.by_name.get(&username.to_lowercase()).copied()
    else
      {
      return false;
      };
    let Some(user) = cache.users.get(&user_id)
    else
      {
      return false;
      };
    if user.disabled
      {
      return false;
      }
    if user.is_admin
      {
      return true;
      }
    let Some(vehicle) = cache.vehicles.get(&vehicle_id.to_ascii_lowercase())
    else
      {
      return false;
      };
    if vehicle.disabled
      {
      return false;
      }
    if vehicle.owner_id == user_id
      {
      return true;
      }
    let now = unix_ms();
    cache.grants_for_grantee(user_id).iter().any(|grant| grant.vehicle_key.eq_ignore_ascii_case(vehicle_id) && grant.revoked_at.is_none() && grant.expires_at > now)
    }

  /// Mark a credential revoked for its standard lifetime (a refresh family,
  /// session or API key).
  pub fn note_revoked(&self, kind: &str, id: &str)
    {
    self.note_until(kind, id, unix_ms().saturating_add(30 * 24 * 60 * 60 * 1000));
    }

  /// Mark a credential revoked until `exp`, bounding the set.
  pub fn note_until(&self, kind: &str, id: &str, exp: i64)
    {
    let mut cache = self.cache.write();
    cache.revoked.insert(credential_key(kind, id), exp);
    if cache.revoked.len() > 4096
      {
      let now = unix_ms();
      cache.revoked.retain(|_, until| *until > now);
      }
    }

  /// Whether a credential sits in the revoked set, alive at its expiry.
  pub fn is_revoked(&self, kind: &str, id: &str) -> bool
    {
    let now = unix_ms();
    self.cache.read().revoked.get(&credential_key(kind, id)).is_some_and(|until| *until > now)
    }

  /// Drops the expired entries of the revoked-credential set. The core sweep
  /// calls it every second: an entry past its `until` is already dead to
  /// `is_revoked`, this only reclaims the memory before the 4096 bound would.
  pub fn sweep_revoked(&self)
    {
    let now = unix_ms();
    self.cache.write().revoked.retain(|_, until| *until > now);
    }

  /// Raise the account's session floor to `at` (UTC milliseconds, the unit
  /// of `CachedUser::session_floor`; SPEC §9.2, D16). Never lowers it, so a
  /// reload that read an older column value cannot undo a live change.
  pub fn raise_session_floor(&self, username: &str, at: i64)
    {
    let mut cache = self.cache.write();
    let Some(id) = cache.by_name.get(&username.to_lowercase()).copied()
    else
      {
      return;
      };
    if let Some(user) = cache.users.get_mut(&id)
      {
      user.session_floor = user.session_floor.max(at);
      }
    }

  /// The cached user and vehicle counts (`server.get`).
  pub fn counts(&self) -> (usize, usize)
    {
    let cache = self.cache.read();
    (cache.users.len(), cache.vehicles.len())
    }

  /// The cached vehicles that `keep` accepts. The metric sampler asks for
  /// the vehicles of one sampling slot (SPEC §33.6), so only those are
  /// cloned.
  pub fn vehicles_where(&self, keep: impl Fn(&CachedVehicle) -> bool) -> Vec<CachedVehicle>
    {
    self.cache.read().vehicles.values().filter(|vehicle| keep(vehicle)).cloned().collect()
    }

  /// SPEC §9.2 (decision 19 G5): one successful sign-in. The time is held
  /// per account until the writer task's next flush, so a burst of sign-ins
  /// writes once. A crash loses at most one flush interval.
  pub fn note_login(&self, username: &str)
    {
    let mut logins = self.logins.write();
    logins.insert(username.to_lowercase(), unix_ms());
    }

  /// The held sign-in times, clearing the set. The key is the store's
  /// `username_key`.
  pub fn take_logins(&self) -> Vec<(String, i64)>
    {
    self.logins.write().drain().collect()
    }

  /// A flush that could not write: the rows join the next run again.
  pub fn remark_logins(&self, rows: Vec<(String, i64)>)
    {
    let mut logins = self.logins.write();
    for (key, at) in rows
      {
      logins.entry(key).and_modify(|held| *held = (*held).max(at)).or_insert(at);
      }
    }

  /// A receiver of the catalog events (SPEC §8.4 "Lists").
  pub fn subscribe_catalog(&self) -> tokio::sync::broadcast::Receiver<CatalogEvent>
    {
    self.catalog.subscribe()
    }

  /// Tell the catalog subscribers; a send with no receiver is fine.
  fn tell(&self, event: CatalogEvent)
    {
    let _ = self.catalog.send(event);
    }

  /// The access check every protocol path uses (SPEC §6): the vehicle, its
  /// owner and the principal must be enabled; a public vehicle reads; a
  /// user, an API key or the vehicle principal is granted per mode.
  pub fn access(&self, principal: &Principal, vehicle_id: &str, mode: AccessMode) -> Result<Grant, CoreError>
    {
    let cache = self.cache.read();
    let Some(vehicle) = cache.vehicles.get(&vehicle_id.to_ascii_lowercase())
    else
      {
      return Err(CoreError::NotFound);
      };
    if vehicle.disabled
      {
      return Err(CoreError::Disabled);
      }
    let owner = cache.users.get(&vehicle.owner_id);
    if owner.is_some_and(|user| user.disabled)
      {
      return Err(CoreError::Disabled);
      }
    if principal_disabled(&cache, principal)
      {
      return Err(CoreError::Disabled);
      }
    if mode == AccessMode::Read && vehicle.is_public
      {
      return Ok(Grant::PublicRead);
      }
    match principal
      {
      Principal::User
        {
        username,
        } => grant_user(&cache, username, vehicle, mode),
      Principal::ApiKey
        {
        username,
        permissions,
        ..
        } =>
        {
        // SPEC §30 D6: a key reaches another user's vehicle only with the
        // `admin` permission, and never through a grant. Its own vehicle
        // still needs the permission the mode asks for.
        if mode == AccessMode::Command && !permissions.iter().any(|item| item == "command")
          {
          return Err(CoreError::Forbidden);
          }
        let Some(id) = cache.by_name.get(&username.to_lowercase())
        else
          {
          return Err(CoreError::NotFound);
          };
        // The auth service strips `admin` from a non-admin's key; the user
        // flag is checked here too, so the registry never trusts the list alone.
        if permissions.iter().any(|item| item == "admin") && cache.users.get(id).is_some_and(|user| user.is_admin)
          {
          return Ok(Grant::Admin);
          }
        if *id == vehicle.owner_id
          {
          return Ok(Grant::Owner);
          }
        Err(CoreError::Forbidden)
        }
      Principal::Vehicle
        {
        vehicle_id: own,
        } =>
        {
        if mode != AccessMode::Read && !own.eq_ignore_ascii_case(&vehicle.vehicle_id)
          {
          return Err(CoreError::Forbidden);
          }
        if own.eq_ignore_ascii_case(&vehicle.vehicle_id)
          {
          Ok(Grant::Owner)
          }
        else
          {
          Err(CoreError::Forbidden)
          }
        }
      }
    }

  /// How a caller reaches one vehicle, from the registry cache only
  /// (SPEC §8.4 "Registry": active grants are checked there, never in the
  /// database). `Access::Grant` is returned only for a sign-in session
  /// principal (`Principal::User`), never for an API key, and only while the
  /// grant is active and unexpired. A disabled vehicle or a disabled owner
  /// answers `None`, as does a caller who cannot reach the vehicle.
  pub fn vehicle_access(&self, principal: &Principal, vehicle_id: &str, now: i64) -> Access
    {
    let cache = self.cache.read();
    let Some(vehicle) = cache.vehicles.get(&vehicle_id.to_ascii_lowercase())
    else
      {
      return Access::None;
      };
    if vehicle.disabled
      {
      return Access::None;
      }
    let owner = cache.users.get(&vehicle.owner_id);
    let Some(username) = principal.username()
    else
      {
      return Access::None;
      };
    let Some(user) = cache.by_name.get(&username.to_lowercase()).and_then(|id| cache.users.get(id))
    else
      {
      return Access::None;
      };
    if user.disabled
      {
      return Access::None;
      }
    // A disabled owner hides the vehicle from everyone but an admin
    // (SPEC section 16: a disabled owner hides the demo car from non-admin
    // viewers; an admin still manages the vehicle). The owner themselves is
    // already refused above, because a disabled caller reaches nothing.
    if owner.is_none_or(|owner| owner.disabled) && !user.is_admin
      {
      return Access::None;
      }
    if user.id == vehicle.owner_id
      {
      return Access::Owner;
      }
    // SPEC §30 D6: an API key gets admin access only with the `admin`
    // permission, and never through a grant. A key without it reaches only
    // its own user's vehicles, answered above.
    if let Principal::ApiKey { permissions, .. } = principal
      {
      return if permissions.iter().any(|item| item == "admin") && user.is_admin
        {
        Access::Admin
        }
      else
        {
        Access::None
        };
      }
    if user.is_admin
      {
      return Access::Admin;
      }
    // An API key never uses a grant (SPEC §8.4 "Sign-in sessions only").
    if !matches!(principal, Principal::User { .. })
      {
      return Access::None;
      }
    let Some(grant) = cache.grants_for_vehicle(&vehicle.vehicle_id).into_iter().find(|grant| grant.grantee_id == user.id)
    else
      {
      return Access::None;
      };
    if grant.revoked_at.is_some() || grant.expires_at <= now
      {
      return Access::None;
      }
    Access::Grant(GrantRef
      {
      id: grant.id,
      perms: grant.perms,
      expires_at: grant.expires_at,
      owner: vehicle.owner_username.clone(),
      grantee_id: grant.grantee_id,
      })
    }

  /// The active, unexpired grants one user holds as grantee, from the cache.
  /// `me.grants.list` reads this; the check never touches the database.
  pub fn active_grants_for_grantee(&self, user_id: i64, now: i64) -> Vec<StoredGrant>
    {
    self.cache.read().grants_for_grantee(user_id).into_iter().filter(|grant| grant.revoked_at.is_none() && grant.expires_at > now).collect()
    }

  /// The grantee user ids of the active grants on one vehicle, from the
  /// cache. A grant change tells each of them, so a grantee's `vehicles.list`
  /// subscription wakes (SPEC §8.4 "Lists").
  pub fn grantee_ids_of(&self, vehicle_id: &str) -> Vec<i64>
    {
    self.cache.read().grants_for_vehicle(vehicle_id).iter().map(|grant| grant.grantee_id).collect()
    }

  /// Write a user through the store and take the row into the cache.
  pub async fn create_user(&self, user: &NewUser) -> Result<User, CoreError>
    {
    let saved = self.store.create_user(user).await?;
    self.cache.write().insert_user(&saved);
    self.tell(CatalogEvent::User(saved.username.clone()));
    Ok(saved)
    }

  /// Update a user through the store and the cache; a lost admin flag or a
  /// disable also raises the catalog events the subscriptions need.
  pub async fn update_user(&self, id: i64, patch: &UserUpdate) -> Result<User, CoreError>
    {
    let saved = self.store.update_user(id, patch).await?;
    let was_admin = self.user_by_id(id).is_some_and(|user| user.is_admin);
    self.cache.write().insert_user(&saved);
    self.tell(CatalogEvent::User(saved.username.clone()));
    // SPEC §8.4, decision D22: removing the admin flag ends a foreign
    // subscription the same way a grant revocation does. The notice lets a
    // live WebSocket re-check at once rather than at the next interval.
    if was_admin && !saved.is_admin
      {
      self.tell(CatalogEvent::AdminLost(saved.username.clone()));
      }
    // SPEC §8.4: disabling a grantee ends the grants they hold. The next
    // request already answers `None` (a disabled user reaches nothing); the
    // cache drop and the catalog event make a live `vehicles.list` drop the
    // rows at once, the same way a deletion does.
    if saved.disabled
      {
      let held = self.drop_grantee_grants(saved.id);
      if !held.is_empty()
        {
        self.tell(CatalogEvent::Grant(saved.id));
        }
      }
    Ok(saved)
    }

  /// Review 2, R2-6 / SPEC §9.1 "Replacing a `$S$` hash": the
  /// compare-and-set write of a checked `$S$` hash. The cache is refreshed
  /// from the store row either way — from the row the write returned, or,
  /// when nothing was written, from a fresh store read — so a concurrent
  /// disable, demotion or password change is never undone in the cache
  /// either. `Ok(None)` says nothing was written.
  pub async fn replace_password_hash(&self, id: i64, expected_old: &str, new_hash: &str, now: i64) -> Result<Option<User>, CoreError>
    {
    let saved = self.store.replace_password_hash(id, expected_old, new_hash, now).await?;
    let row = match &saved
      {
      Some(user) => Some(user.clone()),
      None => self.store.get_user(id).await.ok(),
      };
    if let Some(user) = row
      {
      self.cache.write().insert_user(&user);
      self.tell(CatalogEvent::User(user.username.clone()));
      }
    Ok(saved)
    }

  /// Review S2: the registry wrapper of `set_password_with_token` — the same
  /// cache refresh and catalog event `update_user` puts around a write.
  pub async fn set_password_with_token(&self, id: i64, password_hash: &str, token_hash: &[u8], now: i64) -> Result<User, CoreError>
    {
    let saved = self.store.set_password_with_token(id, password_hash, token_hash, now).await?;
    self.cache.write().insert_user(&saved);
    self.tell(CatalogEvent::User(saved.username.clone()));
    Ok(saved)
    }

  /// Round s3h: the registry wrapper of `set_pending_email` — park an email
  /// change until its confirmation link is used, with the usual cache
  /// refresh and catalog event.
  pub async fn set_pending_email(&self, id: i64, email: &str, now: i64) -> Result<User, CoreError>
    {
    let saved = self.store.set_pending_email(id, email, now).await?;
    self.cache.write().insert_user(&saved);
    self.tell(CatalogEvent::User(saved.username.clone()));
    Ok(saved)
    }

  /// Round s3h: the registry wrapper of `apply_pending_email` — make a
  /// confirmed pending address the account's email. `Ok(None)` when nothing
  /// was pending; the cache and catalog see the change only when one landed.
  pub async fn apply_pending_email(&self, id: i64, now: i64) -> Result<Option<User>, CoreError>
    {
    let saved = self.store.apply_pending_email(id, now).await?;
    if let Some(user) = &saved
      {
      self.cache.write().insert_user(user);
      self.tell(CatalogEvent::User(user.username.clone()));
      }
    Ok(saved)
    }

  /// Stage 5 / SPEC §9.1 "Account flags": set `moderator` and `support` on
  /// one account and refresh the cache, so the change takes effect on the
  /// next request.
  pub async fn set_user_flags(&self, id: i64, moderator: bool, support: bool) -> Result<User, CoreError>
    {
    // The store row is the truth about the old flag; the cache is the
    // fallback for a user the registry has not cached.
    let was_support = match self.store.get_user(id).await
      {
      Ok(user) => user.support,
      Err(_) => self.user_by_id(id).is_some_and(|user| user.support),
      };
    let saved = self.store.set_user_flags(id, moderator, support, unix_ms()).await?;
    self.cache.write().insert_user(&saved);
    self.tell(CatalogEvent::User(saved.username.clone()));
    // SPEC §26.6: a support engineer follows the support queue unless they
    // turn it off. Setting the flag starts the follow; an admin has every
    // flag, so they follow too. A failure here never fails the flag change.
    if support && let Err(err) = self.store.discuss().follow_queue(saved.id, unix_ms()).await
      {
      tracing::warn!(target: "core", "support queue follow failed for {}: {err}", saved.username);
      }
    // SPEC §30 D11 (stage 7 x4a): losing the `support` flag revokes the
    // account's grants that have a `ticket_id` (a system revocation,
    // `revoked_by` NULL, SPEC §8.4) and unassigns its tickets.
    if was_support && !saved.support
      {
      self.end_ticket_grants_of(saved.id, unix_ms()).await;
      }
    Ok(saved)
    }

  /// SPEC §30 D11 (stage 7 x4a): revoke the active ticket grants one account
  /// holds and unassign its tickets. A failure to revoke logs one ERROR line
  /// and never fails the flag change (SPEC §8.4).
  async fn end_ticket_grants_of(&self, user_id: i64, now: i64)
    {
    let held: Vec<StoredGrant> = self.cache.read().grants_for_grantee(user_id).iter()
      .filter(|grant| grant.ticket_id.is_some() && grant.revoked_at.is_none() && grant.expires_at > now)
      .cloned()
      .collect();
    for grant in held
      {
      match self.store.revoke_grant(&grant.id, None, now).await
        {
        Ok(_) =>
          {
          self.cache.write().remove_grant(&grant.id);
          self.tell(CatalogEvent::Grant(user_id));
          }
        Err(err) => tracing::error!(target: "core", "ticket grant revocation failed, grant={}: {err}", grant.id),
        }
      }
    if let Err(err) = self.store.discuss().unassign_tickets_of(user_id).await
      {
      tracing::error!(target: "core", "the tickets of user {user_id} could not be unassigned: {err}");
      }
    }

  /// SPEC §8.4 "Registry": the active grants of one vehicle, from the cache.
  pub fn grants_for_vehicle(&self, vehicle_key: &str) -> Vec<StoredGrant>
    {
    let cache = self.cache.read();
    cache.grants_for_vehicle(vehicle_key)
    }

  /// The active grants one user holds as grantee, from the cache.
  pub fn grants_for_grantee(&self, user_id: i64) -> Vec<StoredGrant>
    {
    self.cache.read().grants_for_grantee(user_id)
    }

  /// Put one grant into the cache. The caller of `create_grant` needs no
  /// second call; this serves a load or a repair that starts from store rows.
  pub fn apply_grant(&self, grant: StoredGrant)
    {
    let grantee = grant.grantee_id;
    self.cache.write().insert_grant(grant);
    self.tell(CatalogEvent::Grant(grantee));
    }

  /// Remove one grant from the cache by id, whatever ended it (revoke,
  /// expiry, vehicle or user deletion).
  pub fn drop_grant(&self, id: &str)
    {
    self.cache.write().remove_grant(id);
    }

  /// Drop every cached grant of one vehicle and return the grantee ids, so
  /// the caller can tell each of them. The store has already ended the rows
  /// (an owner change revokes them, a deletion deletes them).
  pub fn drop_vehicle_grants(&self, vehicle_id: &str) -> Vec<(String, i64)>
    {
    let mut cache = self.cache.write();
    let gone: Vec<(String, i64)> = cache.grants_for_vehicle(vehicle_id).iter().map(|grant| (grant.id.clone(), grant.grantee_id)).collect();
    let grantees: Vec<(String, i64)> = gone.clone();
    for (id, _) in &gone
      {
      cache.remove_grant(id);
      }
    grantees
    }

  /// Drop every cached grant one user holds as grantee and return the
  /// vehicle keys, so the caller can end that grantee's subscriptions. The
  /// store rows stay: a disabled account is not a deletion, and re-enabling
  /// it does not restore the grants (SPEC §8.4, they ended with the disable).
  pub fn drop_grantee_grants(&self, user_id: i64) -> Vec<String>
    {
    let mut cache = self.cache.write();
    let gone: Vec<(String, String)> = cache.grants_for_grantee(user_id).iter().map(|grant| (grant.id.clone(), grant.vehicle_key.clone())).collect();
    let vehicles: Vec<String> = gone.iter().map(|(_, vehicle)| vehicle.clone()).collect();
    for (id, _) in &gone
      {
      cache.remove_grant(id);
      }
    vehicles
    }

  /// Create a grant through the store and take it into the cache. The store
  /// transaction already revoked the earlier active grant of the same
  /// vehicle and grantee; the cache drops that one too.
  pub async fn create_grant(&self, grant: &NewGrant) -> Result<StoredGrant, CoreError>
    {
    let saved = self.store.create_grant(grant).await?;
    {
      let mut cache = self.cache.write();
      let replaced: Vec<String> = cache.grants_for_vehicle(&saved.vehicle_key).iter().filter(|row| row.grantee_id == saved.grantee_id && row.id != saved.id).map(|row| row.id.clone()).collect();
      for id in replaced
        {
        cache.remove_grant(&id);
        }
      cache.insert_grant(saved.clone());
      }
    self.tell(CatalogEvent::Grant(saved.grantee_id));
    Ok(saved)
    }

  /// Revoke a grant through the store and drop it from the cache. Revoking
  /// takes effect on the next request (SPEC §8.4).
  pub async fn revoke_grant(&self, id: &str, by: Option<i64>, at: i64) -> Result<StoredGrant, CoreError>
    {
    let saved = self.store.revoke_grant(id, by, at).await?;
    self.cache.write().remove_grant(id);
    self.tell(CatalogEvent::Grant(saved.grantee_id));
    Ok(saved)
    }

  /// End every grant past its expiry through the store, drop each from the
  /// cache, and return the ended rows so the caller can write the
  /// `grant.expired` access-log rows (SPEC §8.4: expiry has effect within
  /// 60 s, through the sweeper).
  pub async fn expire_grants(&self, now: i64) -> Result<Vec<StoredGrant>, CoreError>
    {
    let ended = self.store.expire_grants(now).await?;
    if !ended.is_empty()
      {
      let mut cache = self.cache.write();
      for grant in &ended
        {
        cache.remove_grant(&grant.id);
        }
      }
    for grant in &ended
      {
      self.tell(CatalogEvent::Grant(grant.grantee_id));
      }
    Ok(ended)
    }

  /// The stripe of the push-registration gate this vehicle hashes into
  /// (SPEC §30 E3). The id is lower-cased first, so `DEMO` and `demo`
  /// share one gate.
  fn push_gate(&self, vehicle_id: &str) -> &tokio::sync::Mutex<()>
    {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    vehicle_id.to_ascii_lowercase().hash(&mut hasher);
    let stripe = hasher.finish() as usize % self.push_gates.len();
    &self.push_gates[stripe]
    }

  /// At most 64 registrations per vehicle (SPEC §14 / `mp-v2` push). The oldest
  /// `(updated_at, id)` is deleted when a new app id would exceed that.
  /// The gate is striped per vehicle (SPEC §30 E3), so the list, delete and
  /// upsert under it never wait on another vehicle's registration.
  pub async fn save_push(&self, push: &NewPush) -> Result<PushRegistration, CoreError>
    {
    const CAP: usize = 64;
    let _gate = self.push_gate(&push.vehicle_id).lock().await;
    let existing = self.store.list_push(&push.vehicle_id).await?;
    let known = existing.iter().any(|row| row.app_id == push.app_id);
    if !known && existing.len() >= CAP
      && let Some(oldest) = existing.iter().min_by_key(|row| (row.updated_at, row.id))
      {
      self.store.delete_push(oldest.id).await?;
      }
    Ok(self.store.upsert_push(push).await?)
    }

  /// The push registrations of one vehicle.
  pub async fn list_push(&self, vehicle_id: &str) -> Result<Vec<PushRegistration>, CoreError>
    {
    Ok(self.store.list_push(vehicle_id).await?)
    }

  /// Remove every registration of one app id on one vehicle.
  pub async fn clear_push(&self, vehicle_id: &str, app_id: &str) -> Result<(), CoreError>
    {
    let existing = self.store.list_push(vehicle_id).await?;
    for row in existing.iter().filter(|row| row.app_id == app_id)
      {
      self.store.delete_push(row.id).await?;
      }
    Ok(())
    }

  /// The plain user delete of the cascade.
  pub async fn delete_user(&self, id: i64) -> Result<DeletedUser, CoreError>
    {
    self.delete_user_as(id, false).await
    }

  /// "Delete as spammer" (SPEC §26.7): the user's forum threads and posts
  /// are deleted first, then the account through the normal removal.
  pub async fn delete_user_as_spammer(&self, id: i64) -> Result<DeletedUser, CoreError>
    {
    self.delete_user_as(id, true).await
    }

  /// The removal, spammer or not: the store transaction, then the cache,
  /// grants, hubs, live state and persisted state follow (SPEC §9.1).
  async fn delete_user_as(&self, id: i64, spammer: bool) -> Result<DeletedUser, CoreError>
    {
    let deleted = if spammer
      {
      self.store.delete_user_as_spammer(id).await?
      }
      else
      {
      self.store.delete_user(id).await?
      };
    {
      let mut cache = self.cache.write();
      if let Some(user) = cache.users.remove(&id)
        {
        cache.by_name.remove(&user.username.to_lowercase());
        }
      cache.vehicles.retain(|_, vehicle| vehicle.owner_id != id);
      // SPEC §9.1: the grants the user held and the grants on the user's
      // vehicles died in the store transaction; the cache follows. The
      // grantees of the grants on the user's vehicles are told, so their
      // `vehicles.list` subscription drops the row (SPEC §8.4 "Lists").
      let vehicle_keys: Vec<String> = deleted.vehicles.iter().map(|vehicle| vehicle.to_ascii_lowercase()).collect();
      let gone: Vec<(String, i64)> = cache.grants.values().filter(|grant| grant.grantee_id == id || vehicle_keys.iter().any(|key| key == &grant.vehicle_key)).map(|grant| (grant.id.clone(), grant.grantee_id)).collect();
      let grantees: Vec<i64> = gone.iter().map(|(_, grantee)| *grantee).filter(|grantee| *grantee != id).collect();
      for (grant_id, _) in &gone
        {
        cache.remove_grant(grant_id);
        }
      drop(cache);
      for grantee in grantees
        {
        self.tell(CatalogEvent::Grant(grantee));
        }
      }
    for vehicle in &deleted.vehicles
      {
      self.hubs.remove(&deleted.username, vehicle);
      self.persist.drop_vehicle(&vehicle.to_ascii_lowercase());
      }
    self.live.purge_user(&deleted.username);
    self.tell(CatalogEvent::User(deleted.username.clone()));
    Ok(deleted)
    }

  /// Create a vehicle through the store and take it into the cache, with
  /// the `vehicles_per_user` cap (SPEC §7.1) and the R2-12 owner re-check.
  pub async fn create_vehicle(&self, vehicle: &NewVehicle) -> Result<Vehicle, CoreError>
    {
    let owner = {
      let cache = self.cache.read();
      let owner = cache.users.get(&vehicle.owner_id).cloned().ok_or(CoreError::NotFound)?;
      if owner.disabled
        {
        return Err(CoreError::Disabled);
        }
      let owned = cache.vehicles.values().filter(|item| item.owner_id == owner.id).count() as u64;
      // SPEC §7.1: `0` means no limit, as in Perl, which had none
      // (reversed 2026-12-17, section 25 decision 18).
      let cap = self.limits.load().vehicles_per_user;
      if cap > 0 && owned >= cap
        {
        return Err(CoreError::Invalid("vehicles_per_user".to_string()));
        }
      owner
      };
    let saved = self.store.create_vehicle(vehicle).await?;
    // Test hook (R2-12): park here so a test can run a removal inside the
    // window between the store commit and the registry write.
    if self.create_hold.on.load(std::sync::atomic::Ordering::Acquire)
      {
      let released = self.create_hold.release.notified();
      if self.create_hold.on.load(std::sync::atomic::Ordering::Acquire)
        {
        released.await;
        }
      }
    // R2-12: the owner check above and the store commit are not one step
    // with a removal. If the owner is gone from the registry now, the
    // vehicle is a ghost: delete the row and refuse. The username and the
    // row creation time must both match, so a re-created id is not mistaken
    // for the deleted owner.
    let alive = self.cache.read().users.get(&owner.id).is_some_and(|user| user.username == owner.username && user.created_at == owner.created_at);
    if !alive
      {
      let _ = self.store.delete_vehicle(&saved.vehicle_id).await;
      return Err(CoreError::NotFound);
      }
    self.cache.write().insert_vehicle(&saved, &owner.username);
    self.tell(CatalogEvent::Vehicle(owner.username));
    Ok(saved)
    }

  /// Update a vehicle through the store and the cache; an owner change
  /// moves the live state and the hub and ends the vehicle's grants
  /// (SPEC §25 decision 22, §9.1 SEC0-6).
  pub async fn update_vehicle(&self, vehicle_id: &str, patch: &VehicleUpdate) -> Result<Vehicle, CoreError>
    {
    let previous = self.vehicle(vehicle_id);
    let saved = self.store.update_vehicle(vehicle_id, patch).await?;
    let owner = self.user_name(saved.owner_id);
    if let Some(ref previous) = previous
      && !previous.owner_username.eq_ignore_ascii_case(&owner)
      {
      // SPEC §25 decision 22: the move keeps the car. The live metrics and
      // records stay; the retained state under `ovms/<old>/<v>/` moves to
      // `ovms/<new>/<v>/` (SPEC §7.1), the hub moves with its persisted
      // half (SPEC §7.6), and the Persist keeps the paranoid slots and the
      // record tokens. The store transaction kept the rows and the state.
      let dropped = self.live.move_vehicle(&previous.owner_username, &previous.vehicle_id, &owner, &self.limits.load());
      if dropped > 0
        {
        tracing::warn!(target: "core", "owner move dropped {dropped} retained topic(s) over the new owner's limits for {}/{}", previous.owner_username, previous.vehicle_id);
        }
      self.hubs.move_vehicle(&previous.owner_username, &previous.vehicle_id, &owner);
      self.tell(CatalogEvent::Vehicle(previous.owner_username.clone()));
      }
    self.cache.write().insert_vehicle(&saved, &owner);
    self.tell(CatalogEvent::Vehicle(owner));
    // SPEC §9.1 (SEC0-6): an owner change revokes every active grant on the
    // vehicle in the same store transaction. The cache follows here, and each
    // grantee is told so a `vehicles.list` subscription drops the row.
    if let Some(previous) = previous
      && previous.owner_id != saved.owner_id
      {
      let ended = self.drop_vehicle_grants(&previous.vehicle_id);
      for (grant_id, grantee) in ended
        {
        self.tell(CatalogEvent::Grant(grantee));
        // SPEC §8.4 "Logs": an owner change revokes every active grant, and
        // that revocation is an INFO line like any other. The store wrote
        // the rows in the same transaction; the cache has just followed.
        let name = self.user_name(grantee);
        crate::handle::Core::grant_event(&previous.vehicle_id, &name, &format!("grant revoked, reason=owner_change, vehicle={}, grant={grant_id}", previous.vehicle_id));
        }
      }
    Ok(saved)
    }

  /// Delete a vehicle through the store and drop the cache, hub, live and
  /// persisted state with it (SPEC §9.1).
  pub async fn delete_vehicle(&self, vehicle_id: &str) -> Result<(), CoreError>
    {
    let previous = self.vehicle(vehicle_id);
    self.store.delete_vehicle(vehicle_id).await?;
    if let Some(previous) = previous
      {
      let key = previous.vehicle_id.to_ascii_lowercase();
      {
      let mut cache = self.cache.write();
      cache.vehicles.remove(&key);
      // SPEC §9.1: the vehicle's grants died in the store transaction; the
      // cache follows.
      let gone: Vec<(String, i64)> = cache.grants_for_vehicle(&key).iter().map(|grant| (grant.id.clone(), grant.grantee_id)).collect();
      let grantees: Vec<i64> = gone.iter().map(|(_, grantee)| *grantee).collect();
      for (grant_id, _) in &gone
        {
        cache.remove_grant(grant_id);
        }
      drop(cache);
      for grantee in grantees
        {
        self.tell(CatalogEvent::Grant(grantee));
        }
      }
      self.hubs.remove(&previous.owner_username, &previous.vehicle_id);
      self.live.purge_vehicle(&previous.owner_username, &previous.vehicle_id);
      self.persist.drop_vehicle(&previous.vehicle_id.to_ascii_lowercase());
      self.tell(CatalogEvent::Vehicle(previous.owner_username));
      }
    Ok(())
    }

  /// A refresh family was revoked; the in-memory set carries it.
  pub async fn revoke_refresh_family(&self, family_id: &str) -> Result<(), CoreError>
    {
    self.store.revoke_refresh_family(family_id).await?;
    self.cache.write().revoked.insert(credential_key("refresh", family_id), unix_ms().saturating_add(30 * 24 * 60 * 60 * 1000));
    Ok(())
    }

  /// A cookie session was deleted (SPEC §9.2).
  pub async fn delete_session(&self, token_hash: &[u8]) -> Result<(), CoreError>
    {
    self.store.delete_session(token_hash).await?;
    self.cache.write().revoked.insert(credential_key("session", &hex(token_hash)), unix_ms().saturating_add(30 * 24 * 60 * 60 * 1000));
    Ok(())
    }

  /// An API key was deleted (SPEC §9.2).
  pub async fn delete_api_key(&self, id: &str) -> Result<(), CoreError>
    {
    self.store.delete_api_key(id).await?;
    self.cache.write().revoked.insert(credential_key("apikey", id), unix_ms().saturating_add(30 * 24 * 60 * 60 * 1000));
    Ok(())
    }

  /// A user id's username; empty when the id is not cached.
  pub fn user_name(&self, id: i64) -> String
    {
    self.cache.read().users.get(&id).map(|user| user.username.clone()).unwrap_or_default()
    }

  /// The CoreStore, for the callers that write what the cache cannot hold:
  /// the persisted-records flush and loader (SPEC §7.6).
  pub fn store(&self) -> &CoreStore
    {
    &self.store
    }
  }

impl Cache
  {
  /// Take a store row into the user cache and the case-insensitive index.
  fn insert_user(&mut self, user: &User)
    {
    // SPEC §9.1: unique without regard to case by Unicode lower-casing, the
    // same key the store's `username_key` uses.
    self.by_name.insert(user.username.to_lowercase(), user.id);
    // SPEC §9.2 (D16): the floor comes from the store row, so a restart
    // keeps a password change's revocation. A reload that raced a password
    // change keeps the higher of the two.
    let floor = self.users.get(&user.id).map(|cached| cached.session_floor).unwrap_or(0).max(user.session_floor);
    self.users.insert(user.id, CachedUser
      {
      id: user.id,
      username: user.username.clone(),
      disabled: user.disabled,
      is_admin: user.is_admin,
      must_change_password: user.must_change_password,
      moderator: user.moderator,
      support: user.support,
      session_floor: floor,
      // Review 2, R2-2: the account's creation instant. SQLite can hand a
      // deleted row's id to a re-created account, so the id alone does not
      // identify the incarnation.
      created_at: user.created_at,
      });
    }

  /// Take a store row into the vehicle cache, keyed by the lower-cased id.
  fn insert_vehicle(&mut self, vehicle: &Vehicle, owner: &str)
    {
    self.vehicles.insert(vehicle.vehicle_id.to_ascii_lowercase(), CachedVehicle
      {
      id: vehicle.id,
      vehicle_id: vehicle.vehicle_id.clone(),
      owner_id: vehicle.owner_id,
      owner_username: owner.to_string(),
      disabled: vehicle.disabled,
      is_public: vehicle.is_public,
      password_nonce: vehicle.password_nonce.clone(),
      password_ciphertext: vehicle.password_ciphertext.clone(),
      created_at: vehicle.created_at,
      });
    }

  /// Index one grant under its vehicle and grantee.
  fn insert_grant(&mut self, grant: StoredGrant)
    {
    self.grants_by_vehicle.entry(grant.vehicle_key.clone()).or_default().push(grant.id.clone());
    self.grants_by_grantee.entry(grant.grantee_id).or_default().push(grant.id.clone());
    self.grants.insert(grant.id.clone(), grant);
    }

  /// Drop one grant and both its index entries.
  fn remove_grant(&mut self, id: &str)
    {
    if let Some(grant) = self.grants.remove(id)
      {
      if let Some(rows) = self.grants_by_vehicle.get_mut(&grant.vehicle_key)
        {
        rows.retain(|row| row != id);
        if rows.is_empty()
          {
          self.grants_by_vehicle.remove(&grant.vehicle_key);
          }
        }
      if let Some(rows) = self.grants_by_grantee.get_mut(&grant.grantee_id)
        {
        rows.retain(|row| row != id);
        if rows.is_empty()
          {
          self.grants_by_grantee.remove(&grant.grantee_id);
          }
        }
      }
    }

  /// The grants indexed on one vehicle, resolved from the id index.
  fn grants_for_vehicle(&self, vehicle_key: &str) -> Vec<StoredGrant>
    {
    self.grants_by_vehicle.get(&vehicle_key.to_ascii_lowercase()).map(|ids|
      {
      ids.iter().filter_map(|id| self.grants.get(id).cloned()).collect()
      }).unwrap_or_default()
    }

  /// The grants indexed on one grantee, resolved from the id index.
  fn grants_for_grantee(&self, user_id: i64) -> Vec<StoredGrant>
    {
    self.grants_by_grantee.get(&user_id).map(|ids|
      {
      ids.iter().filter_map(|id| self.grants.get(id).cloned()).collect()
      }).unwrap_or_default()
    }
  }

/// Whether the principal's user is disabled in the cache.
fn principal_disabled(cache: &Cache, principal: &Principal) -> bool
  {
  let Some(username) = principal.username()
  else
    {
    return false;
    };
  cache.by_name.get(&username.to_lowercase()).and_then(|id| cache.users.get(id)).is_some_and(|user| user.disabled)
  }

/// The access decision for a sign-in session principal (SPEC §6, §8.4):
/// admin, owner, or an active grant with the permission the mode asks for.
fn grant_user(cache: &Cache, username: &str, vehicle: &CachedVehicle, mode: AccessMode) -> Result<Grant, CoreError>
  {
  let Some(id) = cache.by_name.get(&username.to_lowercase())
  else
    {
    return Err(CoreError::NotFound);
    };
  let Some(user) = cache.users.get(id)
  else
    {
    return Err(CoreError::NotFound);
    };
  if user.disabled
    {
    return Err(CoreError::Disabled);
    }
  if user.is_admin
    {
    return Ok(Grant::Admin);
    }
  if user.id == vehicle.owner_id
    {
    return Ok(Grant::Owner);
    }
  // SPEC §8.4: a sign-in session reaches a vehicle through an active grant
  // too. An API key never does — that principal is `Principal::ApiKey`, and
  // this function is only reached for `Principal::User`. `read,command` is
  // what a command needs; a read grant is not enough.
  if matches!(mode, AccessMode::Read | AccessMode::Command)
    {
    let now = unix_ms();
    if let Some(grant) = cache.grants_for_vehicle(&vehicle.vehicle_id).into_iter().find(|grant| grant.grantee_id == user.id && grant.revoked_at.is_none() && grant.expires_at > now)
      {
      let command = grant.perms.split(',').any(|item| item.trim() == "command");
      if mode == AccessMode::Read || command
        {
        return Ok(Grant::Owner);
        }
      }
    }
  Err(CoreError::Forbidden)
  }

/// The revoked-credential map key, `<kind>:<id>`.
pub fn credential_key(kind: &str, id: &str) -> String
  {
  format!("{kind}:{id}")
  }

/// Lower-case hex, the form the store hashes carry.
fn hex(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }
