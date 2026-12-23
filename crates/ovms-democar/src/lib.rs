// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-process demo car. SPEC §16.
//!
//! The wire source is `demo` (`Source::Democar`). The contract lists that
//! string in the metric `source` description. The Rust variant name is
//! `Democar`. Presence is `mp` with no peer: SPEC §7.2 and the connection
//! object only have `none`, `mp`, and `mqtt`.

mod car;
mod drive;
mod route;
mod weather;

use std::collections::VecDeque;
use std::sync::
  {
  Arc,
  Mutex,
  };

pub use drive::
  {
  start,
  Demo,
  Options,
  Replies,
  };

/// Where the ambient temperature comes from. Tests pass [`Ambient::Fixed`] or
/// [`Ambient::Script`] so the Observatory is never contacted.
#[derive(Clone)]
pub enum Ambient
  {
  Observatory,
  Fixed(i32),
  Script(Arc<tokio::sync::Mutex<VecDeque<Result<i32, String>>>>),
  }

static TEST_AMBIENT: Mutex<Option<i32>> = Mutex::new(None);

/// Integration tests set this before the server starts. `None` uses the Observatory.
pub fn set_test_ambient(temp: Option<i32>)
  {
  *TEST_AMBIENT.lock().expect("ambient") = temp;
  }

/// The ambient override installed by [`set_test_ambient`], if any.
pub fn test_ambient() -> Option<i32>
  {
  *TEST_AMBIENT.lock().expect("ambient")
  }

#[cfg(test)]
mod tests
  {
  use std::collections::VecDeque;
  use std::sync::Arc;
  use std::time::Duration;

  use ovms_core::
    {
    metric_name_to_path,
    CommandBody,
    CommandRequest,
    CommandState,
    Core,
    Interface,
    LiveWrite,
    Principal,
    Source,
    SubmitResult,
    UplinkKind,
    };
  use ovms_store::
    {
    unix_ms,
    CoreStore,
    Engine,
    HistoryStore,
    NewUser,
    NewVehicle,
    };

  use super::
    {
    set_test_ambient,
    start,
    Ambient,
    Options,
    Replies,
    };

  /// Open a throwaway SQLite-backed kernel with default limits, one per
  /// test so the store files never collide.
  async fn kernel() -> Core
    {
    use std::sync::atomic::
      {
      AtomicU64,
      Ordering,
      };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("ovms-democar-{}-{n}.db", std::process::id()));
    let url = format!("sqlite:{}", path.display());
    let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("store");
    let history = HistoryStore::none();
    Core::open(store, history, ovms_core::CoreLimits::default()).await.expect("core")
    }

  /// Create the `demo` user and `DEMO` vehicle every test drives.
  async fn provision(kernel: &Core)
    {
    let user = kernel.registry().create_user(&NewUser
      {
      username: "demo".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      // The server creates the demo owner, so the unverified purge never
      // reaches it.
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("user");
    kernel.registry().create_vehicle(&NewVehicle
      {
      vehicle_id: "DEMO".to_string(),
      owner_id: user.id,
      name: Some("Demo car".to_string()),
      password_nonce: vec![0; 24],
      password_ciphertext: vec![1; 16],
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
      phone: String::new(),
      }).await.expect("vehicle");
    }

  /// Read one live metric for the demo vehicle, with the source that set it.
  fn metric(kernel: &Core, name: &str) -> Option<(String, Source)>
    {
    let path = metric_name_to_path(name)?;
    let suffix = format!("/metric/{path}");
    for item in kernel.live().metrics("demo", "DEMO")
      {
      if item.topic.ends_with(&suffix)
        && let LiveWrite::Metric(entry) = item.entry
        {
        return Some((entry.value, entry.source));
        }
      }
    None
    }

  /// Submit a command as the HTTP v2 interface and wait for the car to
  /// finish it, panicking if it never queues.
  async fn command(kernel: &Core, body: CommandBody) -> ovms_core::CommandDone
    {
    let (result, ticket) = kernel.submit_command(CommandRequest
      {
      username: "demo".to_string(),
      vehicle_id: "DEMO".to_string(),
      principal: Principal::Vehicle
        {
        vehicle_id: "DEMO".to_string(),
        },
      interface: Interface::HttpV2,
      body,
      }).await.expect("submit");
    let SubmitResult::Queued(_) = result
    else
      {
      panic!("command was not queued");
      };
    ticket.expect("ticket").done.await.expect("done")
    }

  #[tokio::test]
  async fn ticks_advance_the_route_and_switch_charge()
    {
    let kernel = kernel().await;
    provision(&kernel).await;
    tokio::time::pause();
    let demo = start(Options
      {
      kernel: kernel.clone(),
      vehicle: "DEMO".to_string(),
      seed: Some(1),
      ambient: Ambient::Fixed(27),
      replies: Replies::none(),
      }).expect("start");
    let presence = kernel.hubs().presence("demo", "DEMO");
    assert_eq!(presence.uplink, UplinkKind::Mp);
    assert!(presence.mp.as_ref().is_some_and(|link| link.peer.is_none()));
    let (soc, source) = metric(&kernel, "v.b.soc").expect("soc");
    assert_eq!(soc, "30");
    assert_eq!(source, Source::Democar);
    let start_lat = metric(&kernel, "v.p.latitude").expect("lat").0;
    assert_eq!(metric(&kernel, "v.e.temp").expect("temp").0, "27");
    let mut moved = start_lat.clone();
    for _ in 0..5
      {
      tokio::time::sleep(Duration::from_secs(60)).await;
      moved = metric(&kernel, "v.p.latitude").expect("lat").0;
      if moved != start_lat
        {
        break;
        }
      }
    assert_ne!(moved, start_lat);
    assert_eq!(metric(&kernel, "v.c.state").expect("state").0, "charging");
    let charged = metric(&kernel, "v.b.soc").expect("soc").0.parse::<i32>().expect("soc");
    assert!(charged < 40, "charge should start from below 30%, soc {charged}");
    let mut driving = false;
    for _ in 0..80
      {
      tokio::time::sleep(Duration::from_secs(60)).await;
      let state = metric(&kernel, "v.c.state").expect("state").0;
      let soc = metric(&kernel, "v.b.soc").expect("soc").0.parse::<i32>().expect("soc");
      if state == "done" && soc > 95
        {
        driving = true;
        break;
        }
      }
    assert!(driving, "did not resume driving above 95%");
    let parked = metric(&kernel, "v.p.latitude").expect("lat").0;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_ne!(metric(&kernel, "v.p.latitude").expect("lat").0, parked);
    drop(demo);
    let presence = kernel.hubs().presence("demo", "DEMO");
    assert_eq!(presence.uplink, UplinkKind::None);
    }

  #[tokio::test]
  async fn commands_complete_through_the_router()
    {
    let kernel = kernel().await;
    provision(&kernel).await;
    let _demo = start(Options
      {
      kernel: kernel.clone(),
      vehicle: "DEMO".to_string(),
      seed: Some(1),
      ambient: Ambient::Fixed(27),
      replies: Replies::none(),
      }).expect("start");
    let stat = command(&kernel, CommandBody::Text("stat".to_string())).await;
    assert_eq!(stat.state, CommandState::Completed);
    assert!(stat.output.contains("SOC:"), "{}", stat.output);
    let listed = command(&kernel, CommandBody::Code
      {
      code: 1,
      params: String::new(),
      }).await;
    assert_eq!(listed.state, CommandState::Completed);
    assert!(listed.output.contains('\n'), "{}", listed.output);
    let started = command(&kernel, CommandBody::Text("charge start".to_string())).await;
    assert_eq!(started.state, CommandState::Completed);
    assert!(started.output.contains("Charge started"), "{}", started.output);
    assert_eq!(metric(&kernel, "v.c.state").expect("state").0, "charging");
    let missing = command(&kernel, CommandBody::Code
      {
      code: 6,
      params: String::new(),
      }).await;
    assert_eq!(missing.state, CommandState::Failed);
    assert!(missing.output.contains("unimplemented"), "{}", missing.output);
    }

  #[tokio::test]
  async fn a_failed_observatory_read_keeps_the_last_temperature()
    {
    let kernel = kernel().await;
    provision(&kernel).await;
    tokio::time::pause();
    let script = Arc::new(tokio::sync::Mutex::new(VecDeque::from([
      Ok(21),
      Err("down".to_string()),
    ])));
    let _demo = start(Options
      {
      kernel: kernel.clone(),
      vehicle: "DEMO".to_string(),
      seed: Some(1),
      ambient: Ambient::Script(script.clone()),
      replies: Replies::none(),
      }).expect("start");
    for _ in 0..20
      {
      if metric(&kernel, "v.e.temp").is_some_and(|(value, _)| value == "21")
        {
        break;
        }
      tokio::task::yield_now().await;
      }
    assert_eq!(metric(&kernel, "v.e.temp").expect("temp").0, "21");
    for _ in 0..60
      {
      tokio::time::sleep(Duration::from_secs(60)).await;
      }
    assert!(script.lock().await.is_empty(), "the hourly weather poll did not run");
    assert_eq!(metric(&kernel, "v.e.temp").expect("temp").0, "21");
    set_test_ambient(None);
    }
  }
