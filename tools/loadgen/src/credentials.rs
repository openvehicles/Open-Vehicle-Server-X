// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The credentials file `<state>/credentials.json`, mode 0600. Never
//! printed, never written anywhere else.

use serde::
  {
  Deserialize,
  Serialize,
  };
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserCred
  {
  pub username: String,
  pub password: String,
  /// The per-user v2 API key `setup` created (`me.keys.create`,
  /// permission `read`), for WS subscribers. `None` until the user has
  /// been logged in once by a setup that needed it.
  #[serde(default)]
  pub key: Option<String>,
  }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VehicleCred
  {
  pub id: String,
  pub username: String,
  pub password: String,
  }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials
  {
  pub admin_username: String,
  pub admin_password: String,
  #[serde(default)]
  pub api_key: Option<String>,
  pub users: Vec<UserCred>,
  pub vehicles: Vec<VehicleCred>,
  }

impl Credentials
  {
  pub fn admin(username: &str, password: String) -> Self
    {
    Credentials
      {
      admin_username: username.to_string(),
      admin_password: password,
      api_key: None,
      users: Vec::new(),
      vehicles: Vec::new(),
      }
    }

  pub fn user_password(&self, username: &str) -> Option<&str>
    {
    self.users.iter().find(|user| user.username == username).map(|user| user.password.as_str())
    }

  pub fn user_key(&self, username: &str) -> Option<&str>
    {
    self.users.iter().find(|user| user.username == username).and_then(|user| user.key.as_deref())
    }

  pub fn vehicle_password(&self, id: &str) -> Option<&str>
    {
    self.vehicles.iter().find(|vehicle| vehicle.id == id).map(|vehicle| vehicle.password.as_str())
    }

  pub fn set_user_password(&mut self, username: &str, password: String)
    {
    match self.users.iter_mut().find(|user| user.username == username)
      {
      Some(user) => user.password = password,
      None => self.users.push(UserCred
        {
        username: username.to_string(),
        password,
        key: None,
        }),
      }
    }

  pub fn set_user_key(&mut self, username: &str, key: String)
    {
    match self.users.iter_mut().find(|user| user.username == username)
      {
      Some(user) => user.key = Some(key),
      None => self.users.push(UserCred
        {
        username: username.to_string(),
        password: String::new(),
        key: Some(key),
        }),
      }
    }

  pub fn set_vehicle_password(&mut self, id: &str, username: &str, password: String)
    {
    match self.vehicles.iter_mut().find(|vehicle| vehicle.id == id)
      {
      Some(vehicle) =>
        {
        vehicle.password = password;
        vehicle.username = username.to_string();
        }
      None => self.vehicles.push(VehicleCred
        {
        id: id.to_string(),
        username: username.to_string(),
        password,
        }),
      }
    }

  pub fn load(dir: &Path) -> Option<Self>
    {
    let path = dir.join("credentials.json");
    let text = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str(&text)
      {
      Ok(creds) => Some(creds),
      Err(err) =>
        {
        eprintln!("loadgen: {}: {err}", path.display());
        None
        }
      }
    }

  /// Written with mode 0600 so only the operator reads it.
  pub fn save(&self, dir: &Path) -> Result<(), String>
    {
    std::fs::create_dir_all(dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    let path = dir.join("credentials.json");
    let text = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
    #[cfg(unix)]
    write_private(&path, text.as_bytes())?;
    #[cfg(not(unix))]
    std::fs::write(&path, text).map_err(|err| format!("write {}: {err}", path.display()))?;
    Ok(())
    }
  }

/// Unix: create the file with mode 0600 from the start, never looser.
#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String>
  {
  use std::io::Write;
  use std::os::unix::fs::OpenOptionsExt;
  let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).map_err(|err| format!("write {}: {err}", path.display()))?;
  file.write_all(bytes).map_err(|err| format!("write {}: {err}", path.display()))?;
  Ok(())
  }

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String>
  {
  std::fs::write(path, bytes).map_err(|err| format!("write {}: {err}", path.display()))
  }

/// A password for a loadgen user or the admin account: at least 10
/// characters, not equal to the username, no reserved `ovk_` prefix
/// (SPEC section 9.1).
pub fn generate_password() -> String
  {
  use rand::
    {
    distributions::Alphanumeric,
    Rng,
    };
  let rng = rand::thread_rng();
  const LEN: usize = 24;
  "lg-".to_string() + &rng.sample_iter(Alphanumeric).take(LEN).map(char::from).collect::<String>()
  }
