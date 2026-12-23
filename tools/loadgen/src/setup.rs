// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms-loadgen setup`: provision users, vehicles and API keys over the
//! public v2 REST API, idempotently. A second `setup` against the same
//! server (and the same state directory) creates nothing and re-reads the
//! credentials.
//!
//! Only a vehicle's owner can read its module password
//! (`vehicle.password.reveal`), so setup logs in once per user it still
//! needs something from: a password reveal, or the user's v2 API key for
//! WS subscribers. How fast that may happen is the scenario key
//! `setup_logins_per_minute`; the default 9 stays under the server's
//! default login throttle (SPEC section 14).

use crate::
  {
  credentials::
    {
    generate_password,
    Credentials,
    },
  rest::Rest,
  scenario::
    {
    user_name,
    vehicle_name,
    Scenario,
    },
  };
use std::
  {
  collections::HashSet,
  path::
    {
    Path,
    PathBuf,
    },
  sync::Arc,
  time::
    {
    Duration,
    Instant,
    },
  };
use tokio::sync::Semaphore;

pub struct SetupOutcome
  {
  pub users_created: u32,
  pub users_kept: u32,
  pub vehicles_created: u32,
  pub vehicles_kept: u32,
  pub keys_created: u32,
  }

pub async fn setup(scenario: &Scenario, state_dir: &Path, admin_password_file: Option<&Path>) -> Result<(Credentials, SetupOutcome), String>
  {
  scenario.validate()?;
  let mut creds = Credentials::load(state_dir).unwrap_or_else(|| Credentials::admin("admin", String::new()));
  let initial_path: PathBuf = admin_password_file.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(&scenario.initial_admin_password_file));
  let initial = std::fs::read_to_string(&initial_path).map_err(|err| format!("read {}: {err}", initial_path.display()))?.trim().to_string();
  let rest = Rest::new(&scenario.http)?;
  let pacer = Pacer::new(scenario.setup_logins_per_minute);
  let token = login_admin(&rest, &mut creds, &initial, &pacer).await?;
  let outcome = provision(&rest, &token, scenario, &mut creds, pacer).await?;
  // Deterministic order: vehicle index i is `creds.vehicles[i]`.
  creds.users.sort_by(|left, right| left.username.cmp(&right.username));
  creds.vehicles.sort_by(|left, right| left.id.cmp(&right.id));
  creds.save(state_dir)?;
  Ok((creds, outcome))
  }

/// Client-side pacing for the server's login throttle: at most `rate`
/// login attempts in any rolling 60 s window. The default 9 stays under
/// the server's default 10/min (SPEC section 14); a load server that
/// raised `login_per_minute` gets its setup correspondingly faster.
/// Shared and cloned so parallel owner logins pace together.
#[derive(Clone)]
struct Pacer
  {
  hits: Arc<tokio::sync::Mutex<Vec<Instant>>>,
  rate: u32,
  }

impl Pacer
  {
  fn new(rate: u32) -> Self
    {
    Pacer
      {
      hits: Arc::new(tokio::sync::Mutex::new(Vec::new())),
      rate: rate.max(1),
      }
    }

  async fn login(&self, rest: &Rest, username: &str, password: &str) -> Result<String, String>
    {
    loop
      {
      let wait =
        {
        let mut hits = self.hits.lock().await;
        let now = Instant::now();
        hits.retain(|at| now.duration_since(*at) < Duration::from_secs(60));
        if (hits.len() as u32) < self.rate
          {
          hits.push(now);
          None
          }
        else
          {
          Some(Duration::from_secs(60).saturating_sub(now.duration_since(hits[0])))
          }
        };
      match wait
        {
        None => break,
        Some(wait) => tokio::time::sleep(wait.max(Duration::from_millis(100))).await,
        }
      }
    rest.login(username, password).await
    }
  }

/// Log in as `admin`, handling the forced password change the way
/// `checks/e2e/gate.py` does: log in with the initial password, then
/// `me.password.set` with it as the current password. The new password is
/// the one already in the credentials file, or a fresh one.
async fn login_admin(rest: &Rest, creds: &mut Credentials, initial: &str, pacer: &Pacer) -> Result<String, String>
  {
  let stored = creds.admin_password.clone();
  if !stored.is_empty()
    && let Ok(token) = pacer.login(rest, &creds.admin_username, &stored).await
    {
    return Ok(token);
    }
  let token = pacer.login(rest, &creds.admin_username, initial).await?;
  let target = if stored.is_empty()
    {
    let fresh = generate_password();
    creds.admin_password = fresh.clone();
    fresh
    }
  else
    {
    stored
    };
  // Make `target` the current password. A refusal is tolerable only when
  // the account was rotated to something else behind our back, and then
  // the re-login below fails loudly.
  let _ = rest.set_own_password(&token, initial, &target).await;
  pacer.login(rest, &creds.admin_username, &target).await
  }

async fn provision(rest: &Rest, token: &str, scenario: &Scenario, creds: &mut Credentials, pacer: Pacer) -> Result<SetupOutcome, String>
  {
  let vehicles = scenario.vehicle_count();
  let users = scenario.user_count();
  let mut outcome = SetupOutcome
    {
    users_created: 0,
    users_kept: 0,
    vehicles_created: 0,
    vehicles_kept: 0,
    keys_created: 0,
    };
  if vehicles == 0
    {
    return Ok(outcome);
    }
  if scenario.mp_apps > 0 && scenario.mp_modules == 0
    {
    return Err("mp_apps > 0 needs mp_modules > 0: every MP app logs in to an MP module vehicle".to_string());
    }
  let semaphore = Arc::new(Semaphore::new(scenario.setup_concurrency as usize));
  let existing_users: HashSet<String> = rest.list_users(token).await?.into_iter().map(|name| name.to_ascii_lowercase()).collect();

  // Users. Existing accounts are kept; one the credentials file does not
  // know gets a known password through the admin path.
  let mut user_tasks: Vec<PasswordTask> = Vec::new();
  for index in 0..users
    {
    let name = user_name(index);
    if existing_users.contains(&name.to_ascii_lowercase())
      {
      outcome.users_kept += 1;
      if creds.user_password(&name).is_some()
        {
        continue;
        }
      let password = generate_password();
      let rest = rest.clone();
      let token = token.to_string();
      let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
      user_tasks.push(tokio::spawn(async move
        {
        let _permit = permit;
        rest.set_user_password(&token, &name, &password).await.map(|_| (name, password))
        }));
      continue;
      }
    let password = generate_password();
    let rest = rest.clone();
    let token = token.to_string();
    let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
    user_tasks.push(tokio::spawn(async move
      {
      let _permit = permit;
      rest.create_user(&token, &name, &password).await.map(|_| (name, password))
      }));
    outcome.users_created += 1;
    }
  for task in user_tasks
    {
    let (name, password) = task.await.map_err(|err| format!("user task: {err}"))??;
    creds.set_user_password(&name, password);
    }
  let users_listed: HashSet<String> = rest.list_users(token).await?.into_iter().map(|name| name.to_ascii_lowercase()).collect();

  // Vehicles. Existing ones are kept; a missing one is created under its
  // owner by the administrator. Indexes 0..mp_modules are the MP modules'
  // vehicles, mp_modules.. are the MQTT modules'.
  let existing_vehicles: HashSet<String> = rest.list_vehicles(token).await?.into_iter().map(|(id, _)| id.to_ascii_lowercase()).collect();
  let mut vehicle_tasks: Vec<VehicleTask> = Vec::new();
  for index in 0..vehicles
    {
    let id = vehicle_name(index);
    let owner = user_name(index / scenario.vehicles_per_user);
    if !users_listed.contains(&owner.to_ascii_lowercase())
      {
      return Err(format!("user {owner} is missing on the server"));
      }
    if existing_vehicles.contains(&id.to_ascii_lowercase())
      {
      outcome.vehicles_kept += 1;
      continue;
      }
    let rest = rest.clone();
    let token = token.to_string();
    let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
    vehicle_tasks.push(tokio::spawn(async move
      {
      let _permit = permit;
      rest.create_vehicle(&token, &id, &owner).await
      }));
    outcome.vehicles_created += 1;
    }
  for task in vehicle_tasks
    {
    task.await.map_err(|err| format!("vehicle task: {err}"))??;
    }

  // What only an owner can do, one paced login per user that still needs
  // it: the module passwords of its vehicles (`vehicle.password.reveal`)
  // and its v2 API key for WS subscribers (`me.keys.create`). The logins
  // run with bounded concurrency; the reveals follow, one task per
  // vehicle, sharing the user's token.
  struct OwnerJob
    {
    name: String,
    password: String,
    needs_key: bool,
    }
  let mut owner_jobs: Vec<OwnerJob> = Vec::new();
  for index in 0..users
    {
    let name = user_name(index);
    let first = index * scenario.vehicles_per_user;
    let last = first + scenario.vehicles_per_user;
    let missing: Vec<String> = (first..last.min(vehicles)).map(vehicle_name).filter(|id| creds.vehicle_password(id).is_none()).collect();
    let needs_key = creds.user_key(&name).is_none();
    if missing.is_empty() && !needs_key
      {
      continue;
      }
    let Some(password) = creds.user_password(&name).map(str::to_string)
    else
      {
      return Err(format!("user {name} has no known password to log in with"));
      };
      owner_jobs.push(OwnerJob
      {
      name,
      password,
      needs_key,
      });
    }
  let pacer = Arc::new(tokio::sync::Mutex::new(pacer));
  let mut login_tasks: Vec<LoginTask> = Vec::new();
  for job in owner_jobs
    {
    let rest = rest.clone();
    let pacer = pacer.clone();
    let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
    login_tasks.push(tokio::spawn(async move
      {
      let _permit = permit;
      let user_token = pacer.lock().await.login(&rest, &job.name, &job.password).await?;
      let key = if job.needs_key
        {
        Some(rest.create_key(&user_token, "loadgen").await?)
        }
      else
        {
        None
        };
      Ok((job.name, key, user_token))
      }));
    }
  let mut tokens: std::collections::HashMap<String, String> = std::collections::HashMap::new();
  for task in login_tasks
    {
    let (name, key, user_token) = task.await.map_err(|err| format!("owner login task: {err}"))??;
    if let Some(key) = key
      {
      creds.set_user_key(&name, key);
      outcome.keys_created += 1;
      }
    tokens.insert(name, user_token);
    }
  let mut reveal_tasks: Vec<RevealTask> = Vec::new();
  for index in 0..users
    {
    let name = user_name(index);
    let first = index * scenario.vehicles_per_user;
    let last = first + scenario.vehicles_per_user;
    let missing: Vec<String> = (first..last.min(vehicles)).map(vehicle_name).filter(|id| creds.vehicle_password(id).is_none()).collect();
    let Some(user_token) = tokens.get(&name)
    else
      {
      continue;
      };
    for id in missing
      {
      let rest = rest.clone();
      let user_token = user_token.clone();
      let owner = name.clone();
      let permit = semaphore.clone().acquire_owned().await.expect("semaphore");
      reveal_tasks.push(tokio::spawn(async move
        {
        let _permit = permit;
        rest.reveal_vehicle_password(&user_token, &id).await.map(|password| (id, owner, password))
        }));
      }
    }
  for task in reveal_tasks
    {
    let (id, name, password) = task.await.map_err(|err| format!("reveal task: {err}"))??;
    creds.set_vehicle_password(&id, &name, password);
    }
  if creds.api_key.is_none()
    {
    creds.api_key = Some(rest.create_key(token, "loadgen").await?);
    }
  Ok(outcome)
  }

type PasswordTask = tokio::task::JoinHandle<Result<(String, String), String>>;
type LoginTask = tokio::task::JoinHandle<Result<(String, Option<String>, String), String>>;
type VehicleTask = tokio::task::JoinHandle<Result<(), String>>;
type RevealTask = tokio::task::JoinHandle<Result<(String, String, String), String>>;
