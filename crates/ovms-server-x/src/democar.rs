// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Start and stop the in-process demo car. SPEC §12 reloads it. SPEC §16.

use std::sync::Arc;

use arc_swap::ArcSwap;
use ovms_auth::Auth;
use ovms_core::
  {
  username_ok,
  DEMO_VEHICLE,
  };
use ovms_democar::
  {
  start,
  test_ambient,
  Ambient,
  Demo,
  Options,
  Replies,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  NewUser,
  NewVehicle,
  UserUpdate,
  VehicleUpdate,
  };
use tokio::sync::Mutex;

use crate::config::Config;
use crate::session::Directory;
use ovms_core::Core;

/// Wiring the demo car needs to reach the running server: config, kernel,
/// auth, core store, the session directory for replies, and its own run slot.
pub(crate) struct Hooks
  {
  pub config: Arc<ArcSwap<Config>>,
  pub kernel: Core,
  pub auth: Auth,
  pub core: CoreStore,
  pub sessions: Directory,
  pub demo: Arc<Mutex<Option<Demo>>>,
  }

/// Spawns `apply` under the democar log scope; called at startup and after
/// each reload (SPEC §12).
pub(crate) fn schedule(hooks: Hooks, local: crate::log::LogLocal)
  {
  tokio::spawn(async move
    {
    crate::log::scope(local, apply(hooks)).await;
    });
  }

/// Applies the current config: drops the demo car when disabled, otherwise
/// ensures the owner and DEMO vehicle exist and starts the in-process
/// simulated DEMO module.
pub(crate) async fn apply(hooks: Hooks)
  {
  let mut slot = hooks.demo.lock().await;
  let config = hooks.config.load_full();
  if !config.democar.enabled
    {
    slot.take();
    return;
    }
  if let Err(err) = ensure(&hooks, &config).await
    {
    tracing::error!(target: "democar", "{err}");
    return;
    }
  if slot.is_some()
    {
    return;
    }
  let ambient = match test_ambient()
    {
    Some(temp) => Ambient::Fixed(temp),
    None => Ambient::Observatory,
    };
  let sessions = hooks.sessions.clone();
  let replies = Replies::new(Arc::new(move |id, line|
    {
    sessions.send_reply(id, line);
    }));
  match start(Options
    {
    kernel: hooks.kernel.clone(),
    vehicle: DEMO_VEHICLE.to_string(),
    seed: None,
    ambient,
    replies,
    })
    {
    Some(demo) =>
      {
      *slot = Some(demo);
      }
    None => tracing::error!(target: "democar", "DEMO is not registered"),
    }
  }

/// Creates or reconciles the demo owner (password-less, login-disabled) and the
/// DEMO vehicle to match the config; an error here stops the demo car.
async fn ensure(hooks: &Hooks, config: &Config) -> Result<(), String>
  {
  let owner_name = config.democar.owner.trim();
  if !username_ok(owner_name)
    {
    return Err("democar.owner is invalid".to_string());
    }
  let owner = match hooks.kernel.registry().user(owner_name)
    {
    Some(cached) =>
      {
      let row = hooks.core.get_user(cached.id).await.map_err(|err| format!("owner: {err}"))?;
      let has_password = row.password_hash.as_ref().is_some_and(|hash| !hash.is_empty());
      if has_password
        {
        return Err(format!("democar.owner {} has a password; the demo car did not start", row.username));
        }
      if row.disabled
        {
        let saved = hooks.kernel.registry().update_user(row.id, &UserUpdate
          {
          email: row.email.clone(),
          email_verified: row.email_verified,
          email_proven: None,
          password_hash: None,
          must_change_password: false,
          disabled: false,
          is_admin: row.is_admin,
          updated_at: unix_ms(),
          last_login_at: row.last_login_at,
          }).await.map_err(|err| format!("owner: {err}"))?;
        tracing::info!(target: "democar", "re-enabled owner {} with login disabled", saved.username);
        }
      hooks.kernel.registry().user(&row.username).ok_or_else(|| "owner disappeared".to_string())?
      }
    None =>
      {
      let created = hooks.kernel.registry().create_user(&NewUser
        {
        username: owner_name.to_string(),
        email: None,
        email_verified: false,
        password_hash: None,
        must_change_password: false,
        disabled: false,
        is_admin: false,
        self_registered: false,
        registration_address: None,
        created_at: unix_ms(),
        }).await.map_err(|err| format!("owner: {err}"))?;
      tracing::info!(target: "democar", "created owner {} with login disabled", created.username);
      hooks.kernel.registry().user(&created.username).ok_or_else(|| "owner disappeared".to_string())?
      }
    };
  match hooks.kernel.registry().vehicle(DEMO_VEHICLE)
    {
    Some(vehicle) =>
      {
      if !vehicle.owner_username.eq_ignore_ascii_case(&owner.username)
        {
        tracing::warn!(target: "democar", "DEMO is owned by {}; democar.owner is {}", vehicle.owner_username, owner.username);
        }
      if vehicle.disabled
        {
        return Err("DEMO is disabled".to_string());
        }
      if vehicle.is_public != config.democar.public
        {
        let row = hooks.core.get_vehicle(&vehicle.vehicle_id).await.map_err(|err| format!("vehicle: {err}"))?;
        hooks.kernel.registry().update_vehicle(&row.vehicle_id, &VehicleUpdate
          {
          owner_id: row.owner_id,
          name: row.name,
          password_nonce: row.password_nonce,
          password_ciphertext: row.password_ciphertext,
          is_public: config.democar.public,
          disabled: row.disabled,
          updated_at: unix_ms(),
          phone: row.phone,
          appearance: row.appearance,
          }).await.map_err(|err| format!("vehicle: {err}"))?;
        tracing::info!(target: "democar", "DEMO public = {}", config.democar.public);
        }
      }
    None =>
      {
      let secret = Auth::generate_vehicle_password();
      let (nonce, ciphertext) = hooks.auth.seal_vehicle_password(DEMO_VEHICLE, secret.expose()).map_err(|err| format!("vehicle password: {err}"))?;
      hooks.kernel.registry().create_vehicle(&NewVehicle
        {
        vehicle_id: DEMO_VEHICLE.to_string(),
        owner_id: owner.id,
        name: Some("Demo car".to_string()),
        password_nonce: nonce.to_vec(),
        password_ciphertext: ciphertext,
        is_public: config.democar.public,
        disabled: false,
        created_at: unix_ms(),
        phone: String::new(),
        }).await.map_err(|err| format!("vehicle: {err}"))?;
      tracing::info!(target: "democar", "created vehicle DEMO");
      }
    }
  Ok(())
  }

#[cfg(test)]
mod tests
  {
  use std::time::Duration;

  use ovms_core::UplinkKind;
  use ovms_democar::set_test_ambient;
  use ovms_store::
    {
    unix_ms,
    NewUser,
    };

  use crate::config::
    {
    Config,
    ENV_LOCK,
    };
  use crate::server::test_start_file;

  #[tokio::test]
  #[allow(clippy::await_holding_lock)]
  async fn reload_starts_and_stops_the_demo_car()
    {
    let _guard = ENV_LOCK.lock().unwrap();
    set_test_ambient(Some(27));
    let dir = std::env::temp_dir().join(format!("ovms-democar-reload-{}-{}", std::process::id(), ovms_store::unix_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen = "127.0.0.1:0".to_string();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen.clear();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    config.democar.enabled = true;
    config.democar.public = false;
    let path = dir.join("ovms-server-x.toml");
    std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    let server = test_start_file(path.clone()).await.expect("start");
    wait_until(|| online(&server), true).await;
    let text = std::fs::read_to_string(&path).unwrap().replace("[democar]\nenabled = true", "[democar]\nenabled = false");
    std::fs::write(&path, &text).unwrap();
    server.handle.reload().expect("stop");
    wait_until(|| online(&server), false).await;
    let text = text.replace("[democar]\nenabled = false", "[democar]\nenabled = true").replace("public = false", "public = true");
    std::fs::write(&path, text).unwrap();
    server.handle.reload().expect("start again");
    wait_until(|| online(&server), true).await;
    let vehicle = server.handle.kernel().registry().vehicle("DEMO").expect("vehicle");
    assert!(vehicle.is_public);
    assert!(!server.handle.kernel().registry().user("demo").expect("owner").disabled);
    assert_eq!(server.stop().await, 0);
    set_test_ambient(None);
    let _ = std::fs::remove_dir_all(dir);
    }

  #[tokio::test]
  #[allow(clippy::await_holding_lock)]
  async fn an_existing_password_stops_the_demo_car()
    {
    let _guard = ENV_LOCK.lock().unwrap();
    set_test_ambient(Some(27));
    let (dir, path, server) = parked().await;
    let user = server.handle.kernel().registry().create_user(&NewUser
      {
      username: "demo".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("user");
    server.handle.auth().set_password(&user, "already-set-1", None, 0).await.expect("password");
    let before = server.handle.password_hash("demo").await;
    assert!(before.as_ref().is_some_and(|hash| !hash.is_empty()));
    enable(&path);
    server.handle.reload().expect("reload");
    wait_until(|| logged(&server, "democar.owner demo has a password; the demo car did not start") == 1, true).await;
    assert!(!online(&server));
    assert_eq!(server.handle.password_hash("demo").await, before);
    assert_eq!(server.stop().await, 0);
    set_test_ambient(None);
    let _ = std::fs::remove_dir_all(dir);
    }

  #[tokio::test]
  #[allow(clippy::await_holding_lock)]
  async fn an_existing_user_without_a_password_is_reused()
    {
    let _guard = ENV_LOCK.lock().unwrap();
    set_test_ambient(Some(27));
    let (dir, path, server) = parked().await;
    let user = server.handle.kernel().registry().create_user(&NewUser
      {
      username: "demo".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("user");
    enable(&path);
    server.handle.reload().expect("reload");
    wait_until(|| online(&server), true).await;
    let kept = server.handle.kernel().registry().user("demo").expect("owner");
    assert_eq!(kept.id, user.id);
    assert!(server.handle.password_hash("demo").await.as_ref().is_none_or(|hash| hash.is_empty()));
    assert_eq!(logged(&server, "has a password; the demo car did not start"), 0);
    assert_eq!(server.stop().await, 0);
    set_test_ambient(None);
    let _ = std::fs::remove_dir_all(dir);
    }

  /// Starts a democar-disabled temp server and returns (dir, config path, server).
  async fn parked() -> (std::path::PathBuf, std::path::PathBuf, crate::server::Running)
    {
    let dir = std::env::temp_dir().join(format!("ovms-democar-owner-{}-{}", std::process::id(), unix_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen = "127.0.0.1:0".to_string();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen.clear();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    config.democar.enabled = false;
    let path = dir.join("ovms-server-x.toml");
    std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    let server = test_start_file(path.clone()).await.expect("start");
    (dir, path, server)
    }

  /// Flips the config file's `[democar] enabled` to true.
  fn enable(path: &std::path::Path)
    {
    let text = std::fs::read_to_string(path).unwrap().replace("[democar]\nenabled = false", "[democar]\nenabled = true");
    std::fs::write(path, text).unwrap();
    }

  /// Counts democar ERROR log lines containing the needle.
  fn logged(server: &crate::server::Running, needle: &str) -> usize
    {
    server.lines.lock().expect("lines").iter().filter(|line| line.contains("ERROR democar") && line.contains(needle)).count()
    }

  /// True when DEMO shows an MP uplink with no peer — the in-process demo car.
  fn online(server: &crate::server::Running) -> bool
    {
    let presence = server.handle.kernel().hubs().presence("demo", "DEMO");
    presence.uplink == UplinkKind::Mp && presence.mp.as_ref().is_some_and(|link| link.peer.is_none())
    }

  /// Polls `probe` until it equals `want` or the 3 s deadline elapses (asserts).
  async fn wait_until(mut probe: impl FnMut() -> bool, want: bool)
    {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop
      {
      if probe() == want
        {
        return;
        }
      assert!(tokio::time::Instant::now() < deadline, "demo car state stayed {}", !want);
      tokio::time::sleep(Duration::from_millis(20)).await;
      }
    }
  }
