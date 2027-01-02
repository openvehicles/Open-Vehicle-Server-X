// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Registry, apply, and the command router against a temporary SQLite store.

use std::path::PathBuf;
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  Mutex,
  };
use std::time::Duration;

use ovms_core::
  {
  Access,
  AccessMode,
  Change,
  CommandBody,
  CommandReply,
  CommandRequest,
  CommandState,
  Core,
  CoreLimits,
  Event,
  Grant,
  Interface,
  ModuleUplink,
  NotifyKind,
  Outbound,
  PeerRole,
  Principal,
  Recv,
  Source,
  SubmitResult,
  UplinkKind,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryStore,
  NewAudit,
  NewGrant,
  NewHistory,
  NewUser,
  NewVehicle,
  UserUpdate,
  VehicleUpdate,
  };

const T0: i64 = 1_700_000_000_000;

struct Sent
  {
  ids: Mutex<Vec<uuid::Uuid>>,
  }

impl ModuleUplink for Sent
  {
  /// The fake module uplink: record the command ids it was handed.
  fn deliver(&self, command: &Outbound)
    {
    self.ids.lock().expect("sent").push(command.id);
    }
  }

/// The lab: a core over a temporary SQLite store, removed on drop.
struct Lab
  {
  core: Core,
  store: CoreStore,
  dir: PathBuf,
  }

impl Drop for Lab
  {
  /// Remove the lab's temporary directory.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

/// The default lab: no history backend.
async fn lab(limits: CoreLimits) -> Lab
  {
  lab_history(limits, false).await
  }

/// `history` opens a SQLite history store, so the notification history is
/// written (SPEC §26.14). The default lab has none.
async fn lab_history(limits: CoreLimits, history: bool) -> Lab
  {
  let dir = std::env::temp_dir().join(format!("ovms-core-{}-{}", std::process::id(), stamp()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = if history
    {
    let (history, _) = HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("history.db").display()), "").await.expect("history");
    history
    }
  else
    {
    HistoryStore::none()
    };
  let core = Core::open(store.clone(), history, limits).await.expect("core");
  Lab
    {
    core,
    store,
    dir,
    }
  }

/// The test limits: generous rates, a 30 s command timeout, ten vehicles per user.
fn limits() -> CoreLimits
  {
  CoreLimits
    {
    command_timeout: Duration::from_secs(30),
    commands_per_minute_per_vehicle: 30,
    commands_per_minute_per_principal: 30,
    vehicles_per_user: 10,
    notification_sends_per_minute_per_vehicle: 100,
    ..CoreLimits::default()
    }
  }

/// A unique per-test suffix for the temporary directory name.
fn stamp() -> u64
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  NEXT.fetch_add(1, Ordering::Relaxed)
  }

/// A user row the tests create; `hash` stands in for a real Argon2 hash.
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

/// A vehicle row the tests create; the password blobs are opaque.
fn vehicle(id: &str, owner: i64, public: bool) -> NewVehicle
  {
  NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: vec![7; 24],
    password_ciphertext: vec![1, 2, 3],
    is_public: public,
    phone: String::new(),
    disabled: false,
    created_at: T0,
    }
  }

/// The lab's admin `Alice` and her vehicle `DEMO`, created once per test.
async fn account(lab: &Lab) -> (i64, String)
  {
  let alice = lab.core.registry().create_user(&user("Alice", true)).await.expect("alice");
  lab.core.registry().create_vehicle(&vehicle("DEMO", alice.id, false)).await.expect("demo");
  (alice.id, alice.username)
  }

/// An MP command request from `Alice` on `DEMO`.
fn request(body: CommandBody) -> CommandRequest
  {
  CommandRequest
    {
    username: "Alice".to_string(),
    vehicle_id: "DEMO".to_string(),
    principal: Principal::User
      {
      username: "Alice".to_string(),
      },
    interface: Interface::Mp,
    body,
    }
  }

#[tokio::test]
async fn registry_write_through_and_disabled_refusal()
  {
  let lab = lab(limits()).await;
  let alice = lab.core.registry().create_user(&user("Alice", true)).await.expect("alice");
  let cached = lab.core.registry().user("ALICE").expect("cache");
  let stored = lab.store.get_user(alice.id).await.expect("db");
  assert_eq!(cached.username, stored.username);
  assert_eq!(cached.is_admin, stored.is_admin);
  let saved = lab.core.registry().create_vehicle(&vehicle("DEMO", alice.id, true)).await.expect("vehicle");
  let cached_vehicle = lab.core.registry().vehicle("demo").expect("vehicle cache");
  assert_eq!(cached_vehicle.vehicle_id, saved.vehicle_id);
  assert_eq!(cached_vehicle.owner_username, "Alice");
  let bob = lab.core.registry().create_user(&user("Bob", false)).await.expect("bob");
  assert_eq!(lab.core.registry().access(&Principal::User
    {
    username: "Bob".to_string(),
    }, "DEMO", AccessMode::Read).expect("public"), Grant::PublicRead);
  assert!(lab.core.registry().access(&Principal::User
    {
    username: "Bob".to_string(),
    }, "DEMO", AccessMode::Command).is_err());
  let patch = UserUpdate
    {
    email: None,
    email_verified: false,
    email_proven: None,
    password_hash: None,
    must_change_password: false,
    disabled: true,
    is_admin: false,
    updated_at: T0 + 1,
    last_login_at: None,
    };
  let updated = lab.core.registry().update_user(bob.id, &patch).await.expect("disable bob");
  assert!(lab.core.registry().user("bob").expect("bob cache").disabled);
  assert!(lab.store.get_user(updated.id).await.expect("bob db").disabled);
  assert!(matches!(lab.core.registry().access(&Principal::User
    {
    username: "Bob".to_string(),
    }, "DEMO", AccessMode::Read), Err(ovms_core::CoreError::Disabled)));
  lab.core.registry().update_vehicle("DEMO", &VehicleUpdate
    {
    owner_id: alice.id,
    name: None,
    password_nonce: vec![7; 24],
    password_ciphertext: vec![1, 2, 3],
    is_public: false,
    disabled: true,
    updated_at: T0 + 2,
    phone: String::new(),
    appearance: Default::default(),
    }).await.expect("disable vehicle");
  assert!(lab.core.registry().vehicle("DEMO").expect("still cached").disabled);
  assert!(lab.core.apply(Change::Metric
    {
    username: "Alice".to_string(),
    vehicle: "DEMO".to_string(),
    path: "v/b/soc".to_string(),
    value: "10".to_string(),
    source: Source::Mp,
    updated: T0,
    }).is_err());
  lab.core.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::App, "1.1.1.1", T0);
  assert!(lab.core.hubs().exists("Alice", "DEMO"));
  lab.core.registry().delete_vehicle("DEMO").await.expect("delete vehicle");
  assert!(lab.core.registry().vehicle("DEMO").is_none());
  assert!(!lab.core.hubs().exists("Alice", "DEMO"));
  assert!(lab.core.live().metrics("Alice", "DEMO").is_empty());
  }

#[tokio::test]
async fn disabled_owner_blocks_its_vehicle()
  {
  let lab = lab(limits()).await;
  let carol = lab.core.registry().create_user(&user("Carol", false)).await.expect("carol");
  lab.core.registry().create_vehicle(&vehicle("CAR1", carol.id, false)).await.expect("car");
  lab.core.registry().update_user(carol.id, &UserUpdate
    {
    email: None,
    email_verified: false,
    email_proven: None,
    password_hash: None,
    must_change_password: false,
    disabled: true,
    is_admin: false,
    updated_at: T0 + 1,
    last_login_at: None,
    }).await.expect("disable");
  assert!(matches!(lab.core.registry().access(&Principal::User
    {
    username: "Carol".to_string(),
    }, "CAR1", AccessMode::Read), Err(ovms_core::CoreError::Disabled)));
  assert!(lab.core.apply(Change::Metric
    {
    username: "Carol".to_string(),
    vehicle: "CAR1".to_string(),
    path: "v/b/soc".to_string(),
    value: "10".to_string(),
    source: Source::Mp,
    updated: T0,
    }).is_err());
  assert!(matches!(lab.core.registry().create_vehicle(&vehicle("CAR2", carol.id, false)).await, Err(ovms_core::CoreError::Disabled)));
  }

#[tokio::test]
async fn apply_emits_one_event_and_cuts_a_long_value()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let mut sub = lab.core.subscribe("Alice", "DEMO");
  let long = format!("{}€", "a".repeat(4096));
  assert!(lab.core.apply(Change::Metric
    {
    username: "alice".to_string(),
    vehicle: "demo".to_string(),
    path: "v/b/soc".to_string(),
    value: long,
    source: Source::Mp,
    updated: T0,
    }).expect("apply"));
  match sub.recv().await
    {
    Recv::Event(Event::Metrics
      {
      set,
      del,
      ..
      }) =>
      {
      assert!(del.is_empty());
      assert_eq!(set.len(), 1);
      assert!(set[0].entry.value.len() <= 4096);
      assert_eq!(lab.core.live().truncated(), 1);
      }
    other => panic!("one event, got {other:?}"),
    }
  let pending = tokio::time::timeout(Duration::from_millis(30), sub.recv()).await;
  assert!(pending.is_err(), "a second event was announced");
  }

#[tokio::test]
async fn command_fifo_multiline_error_and_queue_cap()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, Some("10.0.0.8".to_string()), T0, sent.clone());
  let first = lab.core.submit_command(request(CommandBody::Code
    {
    code: 1,
    params: "list".to_string(),
    })).await.expect("first");
  assert!(matches!(first.0, SubmitResult::Queued(_)));
  assert_eq!(sent.ids.lock().expect("ids").len(), 1);
  let second = lab.core.submit_command(request(CommandBody::Text("stat".to_string()))).await.expect("second");
  assert_eq!(sent.ids.lock().expect("ids").len(), 1);
  assert!(matches!(lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 1,
    result: 0,
    output: "line".to_string(),
    line: Some((0, 3)),
    }).await.expect("hold"), ovms_core::ReplyFate::Held { .. }));
  let ovms_core::ReplyFate::Done(done) = lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 1,
    result: 0,
    output: "last".to_string(),
    line: Some((2, 3)),
    }).await.expect("last")
  else
    {
    panic!("the last line did not finish the head");
    };
  assert_eq!(done.done.state, CommandState::Completed);
  // The number and the count stay with each value, as on the MP wire.
  assert_eq!(done.done.output, "0,3,line\n2,3,last");
  assert_eq!(sent.ids.lock().expect("ids").len(), 2);
  let _ = second;
  assert!(matches!(lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 7,
    result: 0,
    output: "ok".to_string(),
    line: None,
    }).await.expect("stat"), ovms_core::ReplyFate::Done(_)));
  let third = lab.core.submit_command(request(CommandBody::Code
    {
    code: 1,
    params: "again".to_string(),
    })).await.expect("third");
  let queued = lab.core.submit_command(request(CommandBody::Text("next".to_string()))).await.expect("queued");
  let before = sent.ids.lock().expect("ids").len();
  let ovms_core::ReplyFate::Done(failed) = lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 1,
    result: 1,
    output: "bad".to_string(),
    line: Some((0, 4)),
    }).await.expect("error")
  else
    {
    panic!("an error line did not remove the head");
    };
  assert_eq!(failed.done.state, CommandState::Failed);
  assert_eq!(sent.ids.lock().expect("ids").len(), before + 1);
  let _ = (third, queued);
  for index in 0..8
    {
    let result = lab.core.submit_command(request(CommandBody::Text(format!("w{index}")))).await.expect("wait");
    assert!(matches!(result.0, SubmitResult::Queued(_)), "{index}");
    }
  let full = lab.core.submit_command(request(CommandBody::Text("overflow".to_string()))).await.expect("full");
  assert!(matches!(full.0, SubmitResult::QueueFull));
  }

/// A long reply (`module summary` is several KB) is kept whole in the live
/// command log and in the stored audit row; only the 65,000-byte output cap
/// applies, not the 512-character text cap (owner, 2026-12-19).
#[tokio::test]
async fn long_command_output_is_kept_whole()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, Some("10.0.0.8".to_string()), T0, sent.clone());
  let (queued, _) = lab.core.submit_command(request(CommandBody::Text("module summary".to_string()))).await.expect("submit");
  assert!(matches!(queued, SubmitResult::Queued(_)));
  let summary: String = (0..200).map(|line| format!("line {line:03}: some module facts\n")).collect();
  assert!(summary.len() > 5_000);
  assert!(matches!(lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 7,
    result: 0,
    output: summary.clone(),
    line: None,
    }).await.expect("reply"), ovms_core::ReplyFate::Done(_)));
  let live = lab.core.commands().commands_for("DEMO");
  assert_eq!(live.last().map(|view| view.output.len()), Some(summary.len()), "the live log keeps it whole");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    let listed = lab.core.commands().listed("DEMO").await.expect("listed");
    if listed.iter().any(|view| view.output == summary)
      {
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "the stored row lost text: {:?}", listed.iter().map(|view| view.output.len()).collect::<Vec<_>>());
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

/// A 70 KB `module summary` answer is cut to the 65,000-byte cap on a
/// character boundary and still stored (review RC-2): the pending output is
/// capped, and the captured text is truncated before the insert that refuses
/// anything over the cap.
#[tokio::test]
async fn summary_over_cap_is_stored_truncated()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, Some("10.0.0.8".to_string()), T0, sent.clone());
  let (queued, _) = lab.core.submit_command(request(CommandBody::Text("module summary".to_string()))).await.expect("submit");
  assert!(matches!(queued, SubmitResult::Queued(_)), "the normal path ran");
  let huge = format!("OVMS MODULE SUMMARY\nVersion: 3.3.002\n{}", "é".repeat(36_000));
  assert!(huge.len() > 70_000, "the answer is over 70 KB");
  assert!(matches!(lab.core.command_reply("DEMO", CommandReply
    {
    id: None,
    code: 7,
    result: 0,
    output: huge,
    line: None,
    }).await.expect("reply"), ovms_core::ReplyFate::Done(_)));
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  let stored = loop
    {
    let rows = lab.store.list_summaries("DEMO").await.expect("list");
    if let Some(row) = rows.into_iter().next()
      {
      break row;
      }
    assert!(tokio::time::Instant::now() < deadline, "the over-cap summary was not stored");
    tokio::time::sleep(Duration::from_millis(20)).await;
    };
  assert!(stored.output.len() <= 65_000, "stored over the cap: {}", stored.output.len());
  assert!(stored.output.len() > 65_000 - 4, "cut far short of the cap: {}", stored.output.len());
  assert!(stored.output.is_char_boundary(stored.output.len()));
  assert!(stored.output.starts_with("OVMS MODULE SUMMARY\n"), "the head survived the cut");
  }

#[tokio::test]
async fn command_offline_drop_timeout_and_redaction()
  {
  let lab = lab(CoreLimits
    {
    command_timeout: Duration::from_secs(5),
    ..limits()
    }).await;
  account(&lab).await;
  let offline = lab.core.submit_command(request(CommandBody::Text("ping".to_string()))).await.expect("offline");
  assert!(matches!(offline.0, SubmitResult::Offline));
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, None, T0, sent);
  tokio::time::pause();
  let (queued, ticket) = lab.core.submit_command(request(CommandBody::Text("lock doors".to_string()))).await.expect("lock");
  assert!(matches!(queued, SubmitResult::Queued(_)));
  lab.core.detach_uplink("DEMO", UplinkKind::Mp);
  let mut ticket = ticket.expect("ticket");
  assert!(ticket.done.try_recv().is_err());
  tokio::time::advance(Duration::from_secs(5)).await;
  tokio::time::resume();
  lab.core.sweep(|_| true).await;
  let done = ticket.done.await.expect("expired");
  assert_eq!(done.state, CommandState::Expired);
  let rows = lab.store.list_audit("DEMO").await.expect("audit");
  assert!(rows.iter().any(|row| row.output.as_deref() == Some("offline")));
  assert!(rows.iter().any(|row| row.text == "lock ***" && row.output.as_deref() == Some("expired")));
  let secret = lab.core.submit_command(request(CommandBody::Code
    {
    code: 4,
    params: "12,secret-pin".to_string(),
    })).await.expect("code");
  assert!(matches!(secret.0, SubmitResult::Offline));
  let rows = lab.store.list_audit("DEMO").await.expect("audit again");
  assert!(rows.iter().any(|row| row.params.as_deref() == Some("12,***") && row.code == Some(4)));
  assert!(rows.iter().all(|row| !row.params.as_deref().unwrap_or("").contains("secret-pin")));
  }

#[tokio::test]
async fn limit_commands_per_minute_per_vehicle()
  {
  let lab = lab(CoreLimits
    {
    commands_per_minute_per_vehicle: 2,
    commands_per_minute_per_principal: 100,
    ..limits()
    }).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, None, T0, sent);
  tokio::time::pause();
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("a".to_string()))).await.unwrap().0, SubmitResult::Queued(_)));
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("b".to_string()))).await.unwrap().0, SubmitResult::Queued(_)));
  tokio::time::resume();
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("c".to_string()))).await.unwrap().0, SubmitResult::RateLimited));
  tokio::time::pause();
  tokio::time::advance(Duration::from_secs(60)).await;
  tokio::time::resume();
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("d".to_string()))).await.unwrap().0, SubmitResult::Queued(_)));
  }

/// SPEC §16: the running demo car has a limit for each address and one for
/// all of them, no audit rows, and changes nothing for other vehicles.
#[tokio::test]
async fn limit_commands_of_the_demo_car()
  {
  let lab = lab(CoreLimits
    {
    commands_per_minute_per_vehicle: 2,
    commands_per_minute_per_principal: 2,
    demo_commands_per_minute: 7,
    ..limits()
    }).await;
  account(&lab).await;
  let commands = lab.core.commands();
  let taken = |source: &str| (0..10).filter(|_| commands.demo_source("demo", source)).count();
  assert_eq!((taken("10.0.0.1"), taken("10.0.0.2")), (4, 4), "one address does not use up another");
  assert!((0..10).all(|_| commands.demo_source("OTHER", "10.0.0.1")));
  let charged = |vehicle: &str, key: &str| (0..10).filter(|_| commands.charge(vehicle, key)).count();
  assert_eq!(charged("DEMO", "vehicle:DEMO"), 7, "all app users together");
  assert_eq!(charged("OTHER", "user:bob"), 2);
  let refused = lab.core.submit_command(request(CommandBody::Text("stat".to_string()))).await.expect("submit");
  assert!(matches!(refused.0, SubmitResult::RateLimited));
  assert!(lab.store.list_audit("DEMO").await.expect("audit").is_empty());
  lab.core.set_limits(CoreLimits
    {
    demo_commands_per_minute: 0,
    ..lab.core.limits()
    });
  assert!((0..10).all(|_| lab.core.commands().demo_source("DEMO", "10.0.0.1")), "without a demo car");
  assert_eq!(charged("DEMO", "vehicle:DEMO"), 2);
  }

#[tokio::test]
async fn limit_commands_per_minute_per_principal()
  {
  let lab = lab(CoreLimits
    {
    commands_per_minute_per_vehicle: 100,
    commands_per_minute_per_principal: 1,
    ..limits()
    }).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, None, T0, sent);
  tokio::time::pause();
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("a".to_string()))).await.unwrap().0, SubmitResult::Queued(_)));
  tokio::time::resume();
  assert!(matches!(lab.core.submit_command(request(CommandBody::Text("b".to_string()))).await.unwrap().0, SubmitResult::RateLimited));
  }

#[tokio::test]
async fn limit_command_timeout_seconds()
  {
  let lab = lab(CoreLimits
    {
    command_timeout: Duration::from_secs(30),
    ..limits()
    }).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, None, T0, sent);
  tokio::time::pause();
  let (_, ticket) = lab.core.submit_command(request(CommandBody::Text("wait".to_string()))).await.expect("queued");
  let mut ticket = ticket.expect("ticket");
  tokio::time::advance(Duration::from_secs(29)).await;
  lab.core.sweep(|_| true).await;
  assert!(ticket.done.try_recv().is_err());
  tokio::time::advance(Duration::from_secs(1)).await;
  tokio::time::resume();
  lab.core.sweep(|_| true).await;
  assert_eq!(ticket.done.try_recv().expect("ready").state, CommandState::Expired);
  }

#[tokio::test]
async fn history_none_drops_and_sqlite_keeps()
  {
  let lab = lab(limits()).await;
  let dropped = lab.core.record_history(&NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "trip".to_string(),
    record_number: 1,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "a".to_string(),
    subtype: None,
    }).await.expect("none");
  assert!(dropped.is_none());
  let url = format!("sqlite:{}", lab.dir.join("history.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &format!("sqlite:{}", lab.dir.join("core2.db").display()), "").await.expect("core2");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &url, "").await.expect("history");
  let core = Core::open(store, history, limits()).await.expect("with history");
  // R2-4: the inline path only keeps records of vehicles the registry
  // knows, so the second core needs its own DEMO first.
  let owner = core.registry().create_user(&user("driver", false)).await.expect("user");
  core.registry().create_vehicle(&vehicle("DEMO", owner.id, false)).await.expect("vehicle");
  let kept = core.record_history(&NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "trip".to_string(),
    record_number: 1,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "a".to_string(),
    subtype: None,
    }).await.expect("kept");
  assert!(kept.is_some());
  }

/// R2-4: the inline history path drops a record for a vehicle the registry
/// no longer knows, and does not count it: a removal voided the record, so
/// it is neither a refusal nor a lost record (SPEC §7.1). The normal path
/// first: a record for a known vehicle is kept.
#[tokio::test]
async fn inline_history_for_removed_vehicle_is_dropped()
  {
  let lab = lab(limits()).await;
  let (store, _) = CoreStore::connect(Engine::Sqlite, &format!("sqlite:{}", lab.dir.join("core2.db").display()), "").await.expect("core2");
  let (history, _) = HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", lab.dir.join("history.db").display()), "").await.expect("history");
  let core = Core::open(store, history, limits()).await.expect("with history");
  let owner = core.registry().create_user(&user("driver", false)).await.expect("user");
  core.registry().create_vehicle(&vehicle("DEMO", owner.id, false)).await.expect("vehicle");
  let record = |number: i64| NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "trip".to_string(),
    record_number: number,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "a".to_string(),
    subtype: None,
    };
  let kept = core.record_history(&record(1)).await.expect("kept");
  assert!(kept.is_some(), "a known vehicle keeps its record");
  core.remove_user("driver", "test").await.expect("removed");
  let dropped = core.record_history(&record(2)).await.expect("dropped");
  assert!(dropped.is_none(), "a removed vehicle's record is dropped");
  assert_eq!(core.history_dropped(), 0, "the removal drop is not counted");
  }

/// R2-12: `create_vehicle` re-checks the owner in the registry after the
/// store commit. A create whose owner a removal deletes inside the window
/// rolls back: no row in the store, no entry in the registry, and the
/// create is refused. The normal path first: without the removal the
/// vehicle is created and stays.
#[tokio::test]
async fn create_vehicle_for_removed_owner_rolls_back()
  {
  let lab = lab(limits()).await;
  let owner = lab.core.registry().create_user(&user("driver", false)).await.expect("user");
  let saved = lab.core.registry().create_vehicle(&vehicle("CAR1", owner.id, false)).await.expect("vehicle");
  assert!(lab.core.registry().vehicle("CAR1").is_some(), "the normal path keeps the vehicle");
  assert_eq!(saved.vehicle_id, "CAR1");
  // Park a second create after its store commit, remove the owner under
  // it, then release.
  lab.core.registry().hold_vehicle_create(true);
  let registry = lab.core.registry().clone();
  let second = vehicle("CAR2", owner.id, false);
  let task = tokio::spawn(async move
    {
    registry.create_vehicle(&second).await
    });
  let deadline = std::time::Instant::now() + Duration::from_secs(5);
  loop
    {
    if lab.store.get_vehicle("CAR2").await.is_ok()
      {
      break;
      }
    assert!(std::time::Instant::now() < deadline, "the store commit never happened");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  lab.core.remove_user("driver", "test").await.expect("removed");
  lab.core.registry().release_vehicle_create();
  let outcome = task.await.expect("join");
  assert!(matches!(outcome, Err(ovms_core::CoreError::NotFound)), "{outcome:?}");
  assert!(lab.core.registry().vehicle("CAR2").is_none(), "no ghost in the registry");
  assert!(lab.store.get_vehicle("CAR2").await.is_err(), "no ghost row in the store");
  assert!(lab.core.registry().vehicle("CAR1").is_none(), "the cascade removed the first vehicle too");
  }

#[tokio::test]
async fn notification_reaches_the_subscriber_and_z_excludes_batch()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  lab.core.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::App, "1.1.1.1", T0);
  lab.core.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::Batch, "2.2.2.2", T0);
  assert_eq!(lab.core.app_peer_count("Alice", "DEMO"), 1);
  let mut sub = lab.core.subscribe("Alice", "DEMO");
  assert!(lab.core.notify("DEMO", NotifyKind::Error, "", "RT,1,255", T0, Source::Mp).expect("note").is_some());
  match sub.recv().await
    {
    Recv::Event(Event::Notification
      {
      note,
      ..
      }) => assert_eq!(note.text, "Vehicle Alert Code: RT/1 (000000ff)"),
    other => panic!("{other:?}"),
    }
  assert!(lab.core.notify("DEMO", NotifyKind::Error, "", "trace: DMC: x", T0, Source::Mp).expect("drop").is_none());
  }

#[tokio::test]
async fn notify_ring_bounded()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  for n in 0..51
    {
    assert!(lab.core.notify("DEMO", NotifyKind::Info, "n", &n.to_string(), T0 + n, Source::Mp).expect("note").is_some());
    }
  let notes = lab.core.hubs().notifications("Alice", "DEMO");
  assert_eq!(notes.len(), 50);
  assert_eq!(notes[0].text, "1");
  assert_eq!(notes[49].text, "50");
  }

#[tokio::test]
async fn notify_text_length_cap()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let long = "y".repeat(ovms_core::TEXT_MAX + 25);
  assert!(lab.core.notify("DEMO", NotifyKind::Alert, "door", &long, T0, Source::Mp).expect("note").is_some());
  let notes = lab.core.hubs().notifications("Alice", "DEMO");
  assert_eq!(notes.len(), 1);
  assert_eq!(notes[0].text.chars().count(), ovms_core::TEXT_MAX);
  assert!(notes[0].text.chars().all(|ch| ch == 'y'));
  }

#[tokio::test]
async fn deleting_a_vehicle_fails_its_commands()
  {
  let lab = lab(limits()).await;
  account(&lab).await;
  let sent = Arc::new(Sent
    {
    ids: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("DEMO", UplinkKind::Mp, None, T0, sent);
  let (_, ticket) = lab.core.submit_command(request(CommandBody::Text("stat".to_string()))).await.expect("queued");
  let mut ticket = ticket.expect("ticket");
  lab.core.delete_vehicle("DEMO").await.expect("delete");
  let done = ticket.done.try_recv().expect("ready");
  assert_eq!(done.state, CommandState::Failed);
  assert_eq!(done.output, "vehicle deleted");
  let rows = lab.store.list_audit("DEMO").await.expect("audit");
  assert!(rows.iter().any(|row| row.output.as_deref() == Some("vehicle deleted")));
  }

#[tokio::test]
async fn vehicles_per_user_is_enforced()
  {
  let mut capped = limits();
  capped.vehicles_per_user = 1;
  let lab = lab(capped).await;
  let alice = lab.core.registry().create_user(&user("Alice", true)).await.expect("alice");
  lab.core.registry().create_vehicle(&vehicle("ONE", alice.id, false)).await.expect("one");
  let err = lab.core.registry().create_vehicle(&vehicle("TWO", alice.id, false)).await.expect_err("cap");
  match err
    {
    ovms_core::CoreError::Invalid(message) => assert_eq!(message, "vehicles_per_user"),
    other => panic!("{other}"),
    }
  }

/// SPEC §7.1 (reversed 2026-12-17, section 25 decision 18): the default of
/// `limits.vehicles_per_user` is `0` — no limit, as in Perl, which had
/// none. A positive value still applies; `0` never refuses.
#[tokio::test]
async fn vehicles_per_user_default_unlimited()
  {
  assert_eq!(ovms_core::CoreLimits::default().vehicles_per_user, 0, "the default is no limit");
  let lab = lab(ovms_core::CoreLimits::default()).await;
  let alice = lab.core.registry().create_user(&user("Unlimited", true)).await.expect("alice");
  // Well past the old default of 10, with the default limit of 0.
  for index in 0..15
    {
    let id = format!("CAR{index:02}");
    lab.core.registry().create_vehicle(&vehicle(&id, alice.id, false)).await.unwrap_or_else(|err| panic!("{id}: {err}"));
    }
  assert_eq!(lab.store.list_vehicles_by_owner(alice.id).await.expect("owned").len(), 15);
  }

/// Seed `count` metric names, change one, and return the writes, the cloned
/// entries and the event size — the cost of one change at that scale.
async fn metric_change_cost(count: usize) -> (u64, u64, usize)
  {
  let mut capped = limits();
  capped.metrics_per_vehicle = 4_096;
  let lab = lab(capped).await;
  let owner = lab.core.registry().create_user(&user("load", false)).await.expect("user");
  lab.core.registry().create_vehicle(&vehicle("LOAD", owner.id, false)).await.expect("vehicle");
  let cached = lab.core.registry().vehicle("LOAD").expect("cache");
  for index in 0..count
    {
    lab.core.apply(Change::Metric
      {
      username: cached.owner_username.clone(),
      vehicle: cached.vehicle_id.clone(),
      path: format!("n/{index}"),
      value: "0".to_string(),
      source: Source::Server,
      updated: T0,
      }).expect("seed");
    }
  let mut sub = lab.core.subscribe(&cached.owner_username, &cached.vehicle_id);
  let live = lab.core.live();
  let writes = live.writes();
  let copied = live.copied_entries();
  lab.core.apply(Change::Metric
    {
    username: cached.owner_username.clone(),
    vehicle: cached.vehicle_id.clone(),
    path: "n/0".to_string(),
    value: "1".to_string(),
    source: Source::Server,
    updated: T0 + 1,
    }).expect("change");
  let entries = match sub.recv().await
    {
    Recv::Event(Event::Metrics
      {
      set,
      ..
      }) => set.len(),
    other => panic!("expected one metrics event, got {other:?}"),
    };
  (live.writes() - writes, live.copied_entries() - copied, entries)
  }

#[tokio::test]
async fn one_metric_change_costs_one_write()
  {
  let small = metric_change_cost(10).await;
  let large = metric_change_cost(2_000).await;
  assert_eq!(small, (1, 0, 1));
  assert_eq!(large, small);
  }

/// SPEC §7.1: `entries_refused` counts a new metric name refused by
/// `metrics_per_vehicle`. The normal path first: storing and updating
/// existing names is never a refusal. Each refusal adds exactly 1 to the
/// counter `server.get` exports.
#[tokio::test]
async fn entries_refused_counts_metric_name_limit()
  {
  let mut capped = limits();
  capped.metrics_per_vehicle = 2;
  let lab = lab(capped).await;
  let owner = lab.core.registry().create_user(&user("capper", false)).await.expect("user");
  lab.core.registry().create_vehicle(&vehicle("CAP", owner.id, false)).await.expect("vehicle");
  let cached = lab.core.registry().vehicle("CAP").expect("cache");
  let change = |path: &str, value: &str| Change::Metric
    {
    username: cached.owner_username.clone(),
    vehicle: cached.vehicle_id.clone(),
    path: path.to_string(),
    value: value.to_string(),
    source: Source::Server,
    updated: T0,
    };
  // The normal path: two names are stored, and updating one is not a refusal.
  lab.core.apply(change("m/one", "0")).expect("first name");
  lab.core.apply(change("m/two", "0")).expect("second name");
  assert_eq!(lab.core.live().refused(), 0, "nothing refused yet");
  lab.core.apply(change("m/one", "1")).expect("update");
  assert_eq!(lab.core.live().refused(), 0, "an update to an existing name is never counted");
  assert!(lab.core.apply(change("m/three", "0")).is_err(), "the third name is refused");
  assert_eq!(lab.core.live().refused(), 1, "one refusal adds exactly 1");
  }

/// SPEC §7.1: `entries_refused` counts a new entry refused by
/// `live_entries_total`, metric or retained alike. The normal path first:
/// the store takes entries up to the cap.
#[tokio::test]
async fn entries_refused_counts_live_entries_total()
  {
  let mut capped = limits();
  capped.live_entries_total = 2;
  let lab = lab(capped).await;
  let owner = lab.core.registry().create_user(&user("totaler", false)).await.expect("user");
  lab.core.registry().create_vehicle(&vehicle("TOTAL", owner.id, false)).await.expect("vehicle");
  let cached = lab.core.registry().vehicle("TOTAL").expect("cache");
  let change = |path: &str| Change::Metric
    {
    username: cached.owner_username.clone(),
    vehicle: cached.vehicle_id.clone(),
    path: path.to_string(),
    value: "0".to_string(),
    source: Source::Server,
    updated: T0,
    };
  lab.core.apply(change("m/one")).expect("first entry");
  lab.core.apply(change("m/two")).expect("second entry");
  assert_eq!(lab.core.live().refused(), 0, "nothing refused yet");
  assert!(lab.core.apply(change("m/three")).is_err(), "the third entry is refused");
  assert_eq!(lab.core.live().refused(), 1, "one refusal adds exactly 1");
  lab.core.apply(change("m/one")).expect("an update is not a refusal");
  assert_eq!(lab.core.live().refused(), 1, "the update did not count");
  }

/// Review S2: the 7-day purge goes through `Registry::delete_user`, so the
/// cache, the live state and the session die with the account. A raw store
/// delete left all three holding the purged user.
#[tokio::test]
async fn purge_goes_through_registry()
  {
  let lab = lab(limits()).await;
  let day = 24 * 60 * 60 * 1000;
  let old = T0 - 8 * day;
  let user = lab.core.registry().create_user(&NewUser
    {
    username: "squatter".to_string(),
    email: Some("squatter@example.test".to_string()),
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: true,
    registration_address: None,
    created_at: old,
    }).await.expect("squatter");
  lab.core.registry().create_vehicle(&vehicle("SQUAT", user.id, false)).await.expect("vehicle");
  assert!(lab.core.apply(Change::Metric
    {
    username: "squatter".to_string(),
    vehicle: "SQUAT".to_string(),
    path: "v/b/soc".to_string(),
    value: "10".to_string(),
    source: Source::Mp,
    updated: T0,
    }).is_ok());
  let token = vec![9u8; 32];
  lab.store.create_session(&ovms_store::NewSession
    {
    user_id: user.id,
    token_hash: token.clone(),
    created_at: T0,
    expires_at: T0 + day,
    auth_time: None,
    client_address: String::new(),
    user_agent: String::new(),
    }).await.expect("session");
  assert!(lab.core.registry().user("squatter").is_some(), "the account is cached");
  assert!(!lab.core.live().metrics("squatter", "SQUAT").is_empty(), "the live metric is held");
  // The sweep lists the account; the registry path removes it.
  let counts = lab.store.sweep(T0).await.expect("sweep");
  assert!(counts.unverified_user_ids.contains(&user.id));
  for id in &counts.unverified_user_ids
    {
    lab.core.delete_user(*id, "sweeper").await.expect("registry delete");
    }
  assert!(lab.core.registry().user("squatter").is_none(), "the cache dropped the account");
  assert!(lab.core.registry().vehicle("SQUAT").is_none(), "the cache dropped the vehicle");
  assert!(lab.core.live().metrics("squatter", "SQUAT").is_empty(), "the live state died with the account");
  assert!(matches!(lab.store.get_session(&token).await, Err(ovms_store::StoreError::NotFound)), "the session died with the account");
  assert!(matches!(lab.store.get_user(user.id).await, Err(ovms_store::StoreError::NotFound)));
  }

/// SPEC §9.2: after `me.sessions.delete` the family's `sid` joins the
/// in-memory revocation set and leaves it when its lifetime is over. The
/// test uses a short lifetime in the caller's hands; production computes
/// the 15-minute access-token lifetime (`Auth::revoke_family_access`). The
/// core sweep prunes the expired entries; until then `is_revoked` already
/// treats them as dead.
#[tokio::test]
async fn sessions_revocation_set_prunes_after_token_lifetime()
  {
  let lab = lab(limits()).await;
  let registry = lab.core.registry();
  let now = ovms_store::unix_ms();
  // The normal path first: a fresh `sid` is refused at once.
  registry.note_until("sid", "family-a", now + 60);
  assert!(registry.is_revoked("sid", "family-a"), "the fresh sid is revoked");
  // An entry past its lifetime is already dead, and the sweep drops it.
  registry.note_until("sid", "family-b", now - 1);
  assert!(!registry.is_revoked("sid", "family-b"), "an expired sid is dead");
  lab.core.sweep(|_| true).await;
  assert!(registry.is_revoked("sid", "family-a"), "the live sid survives the sweep");
  // After the lifetime the sid has left the set.
  tokio::time::sleep(Duration::from_millis(70)).await;
  lab.core.sweep(|_| true).await;
  assert!(!registry.is_revoked("sid", "family-a"), "the sid leaves the set after its lifetime");
  assert!(!registry.is_revoked("sid", "family-b"));
  }

/// SEC0-5: the write queue carries a byte budget (`[history] queue_bytes`,
/// `history_queue_bytes` in the core limits). The normal path first: small
/// records are queued and the writer side takes them, releasing their
/// bytes; a record that would pass the budget is dropped and counted in
/// `records_dropped`, the same way as one a full queue cannot take, and
/// after the writer releases the bytes the queue takes records again.
#[tokio::test]
async fn limit_queue_bytes()
  {
  let lab = lab(CoreLimits
    {
    history_queue: 8,
    history_queue_bytes: 128,
    ..CoreLimits::default()
    }).await;
  let record = |number: i64, data: &str| NewHistory
    {
    vehicle_id: "DEMO".to_string(),
    record_type: "trip".to_string(),
    record_number: number,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: data.to_string(),
    subtype: None,
    };
  // The normal path: a small record is queued and its bytes are held.
  lab.core.queue_history(&record(1, "small")).expect("queued");
  assert_eq!(lab.core.history_dropped(), 0, "nothing dropped yet");
  assert!(lab.core.history_queue_bytes_held() > 0, "the record's bytes are held against the budget");
  // A record over the budget is dropped and counted, and never queued.
  lab.core.queue_history(&record(2, &"x".repeat(500))).expect("the drop is not an error");
  assert_eq!(lab.core.history_dropped(), 1, "the over-budget record counts in records_dropped");
  // The writer side takes the record and releases its bytes.
  let mut inbox = lab.core.take_history_inbox().expect("inbox");
  let first = inbox.recv().await.expect("the writer takes the record");
  assert_eq!(first.record_number, 1, "the small record reached the writer");
  lab.core.release_history_record(&first);
  assert_eq!(lab.core.history_queue_bytes_held(), 0, "the bytes are released when the writer takes the record");
  // The dropped record never entered the queue.
  assert!(inbox.try_recv().is_err(), "the over-budget record was never queued");
  // With the budget free again, a small record is queued once more.
  lab.core.queue_history(&record(3, "small")).expect("queued");
  assert_eq!(lab.core.history_dropped(), 1, "still only the one drop");
  let second = inbox.recv().await.expect("the writer takes the second record");
  assert_eq!(second.record_number, 3);
  lab.core.release_history_record(&second);
  assert_eq!(lab.core.history_queue_bytes_held(), 0);
  }

/// SPEC §7.5, §26.14: a delivered notification joins the bounded history
/// queue as a `*-Log-Notification` record, and the publish path does not
/// wait for the writer. The normal path first: the record carries the
/// letter, the prepared text and the 30-day lifetime. Then the negative
/// path: a `DMC:` error is dropped and nothing is queued for it.
#[tokio::test]
async fn notification_written_to_history()
  {
  let lab = lab_history(limits(), true).await;
  account(&lab).await;
  let mut inbox = lab.core.take_history_inbox().expect("the writer is not running");
  assert!(lab.core.notify("DEMO", NotifyKind::Alert, "door", "open", T0, Source::Mp).expect("delivered").is_some());
  let record = inbox.try_recv().expect("queued without waiting");
  assert_eq!(record.record_type, ovms_core::LOG_NOTIFICATION);
  assert_eq!(record.data, "A,open");
  assert_eq!(record.timestamp, T0);
  assert_eq!(record.lifetime, 30 * 86_400);
  assert_eq!(record.expires_at, T0 + 30 * 86_400 * 1000);
  // The subtype is not stored (SPEC §26.14).
  assert!(!record.data.contains("door"));
  assert!(inbox.try_recv().is_err(), "one notification, one record");
  }

/// SPEC §7.3, §26.14: a notification the `DMC:` rule drops is not delivered
/// and not stored. The normal path runs first, so the queue is proven to
/// take a record before the drop is checked.
#[tokio::test]
async fn notification_dmc_error_not_stored()
  {
  let lab = lab_history(limits(), true).await;
  account(&lab).await;
  let mut inbox = lab.core.take_history_inbox().expect("the writer is not running");
  assert!(lab.core.notify("DEMO", NotifyKind::Info, "", "kept", T0, Source::Mp).expect("delivered").is_some());
  assert!(inbox.try_recv().is_ok(), "the normal path queues a record");
  assert!(lab.core.notify("DEMO", NotifyKind::Error, "", "boot: DMC: dropped", T0, Source::Mp).expect("dropped").is_none());
  assert!(inbox.try_recv().is_err(), "a DMC drop stores nothing");
  assert!(lab.core.hubs().notifications("Alice", "DEMO").iter().all(|note| !note.text.contains("DMC")));
  }

/// SPEC §26.14: the record number runs 0 to 65535 and wraps (Perl,
/// `Push.pm:81-82`). The counter is per process and the other tests spend
/// numbers, so this one holds a lock, sets the counter to 65535 and checks
/// the next record is 0.
#[tokio::test]
async fn notification_record_number_wraps()
  {
  static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  let _hold = GATE.lock().await;
  let lab = lab_history(limits(), true).await;
  account(&lab).await;
  let mut inbox = lab.core.take_history_inbox().expect("the writer is not running");
  ovms_core::notification_record_set(65_535);
  assert!(lab.core.notify("DEMO", NotifyKind::Info, "", "last", T0, Source::Mp).expect("delivered").is_some());
  let last = inbox.try_recv().expect("queued");
  assert_eq!(last.record_number, 65_535, "the counter reaches 65535");
  assert!(lab.core.notify("DEMO", NotifyKind::Info, "", "wrapped", T0, Source::Mp).expect("delivered").is_some());
  let wrapped = inbox.try_recv().expect("queued");
  assert_eq!(wrapped.record_number, 0, "65535 wraps to 0");
  }

/// SPEC §7.5, §12: `notification_days` is the lifetime, read at use time.
/// The normal path first: 30 days stores a row that expires 30 days on.
/// Then 0 stores nothing, while the live delivery still happens.
#[tokio::test]
async fn limit_notification_days()
  {
  let lab = lab_history(limits(), true).await;
  account(&lab).await;
  let mut inbox = lab.core.take_history_inbox().expect("the writer is not running");
  assert!(lab.core.notify("DEMO", NotifyKind::Error, "", "fault", T0, Source::Mp).expect("delivered").is_some());
  let record = inbox.try_recv().expect("the normal path queues a record");
  assert_eq!(record.lifetime, 30 * 86_400);
  assert_eq!(record.data, "E,fault");
  let mut off = lab.core.limits();
  off.notification_days = 0;
  lab.core.set_limits(off);
  assert!(lab.core.notify("DEMO", NotifyKind::Alert, "", "still live", T0, Source::Mp).expect("delivered").is_some());
  assert!(inbox.try_recv().is_err(), "0 writes nothing");
  let notes = lab.core.hubs().notifications("Alice", "DEMO");
  assert!(notes.iter().any(|note| note.text == "still live"), "live delivery is unaffected: {notes:?}");
  }

/// SPEC §30 D2, §31 N2, L13: a vehicle id reused by another user shows none
/// of the earlier owner's command audit. The admin audit keeps every row.
#[tokio::test]
async fn reused_vehicle_id_hides_old_commands()
  {
  let lab = lab(limits()).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  let old = lab.core.registry().create_vehicle(&vehicle("REUSE", alice.id, false)).await.expect("old");
  let command = uuid::Uuid::now_v7().to_string();
  lab.store.append_audit(&NewAudit
    {
    created_at: old.created_at - 1,
    vehicle_id: "REUSE".to_string(),
    username: Some("Alice".to_string()),
    interface: "http".to_string(),
    text: "old command".to_string(),
    code: None,
    params: None,
    result: None,
    output: None,
    command_id: Some(command.clone()),
    }).await.expect("audit");

  // The normal path first: the owner sees their own command.
  let own = lab.store.append_audit(&NewAudit
    {
    created_at: old.created_at,
    vehicle_id: "REUSE".to_string(),
    username: Some("Alice".to_string()),
    interface: "http".to_string(),
    text: "own command".to_string(),
    code: None,
    params: None,
    result: None,
    output: None,
    command_id: Some(uuid::Uuid::now_v7().to_string()),
    }).await.expect("own");
  let seen = lab.core.commands().listed_since("REUSE", Some(old.created_at)).await.expect("list");
  assert!(seen.iter().any(|view| view.text.as_deref() == Some("own command")), "the owner sees their command: {seen:?}");
  assert!(seen.iter().all(|view| view.text.as_deref() != Some("old command")), "a row before the floor is hidden: {seen:?}");
  let _ = own;

  // The id is deleted and re-registered by another user.
  lab.core.registry().delete_vehicle("REUSE").await.expect("delete");
  let bob = lab.core.registry().create_user(&user("Bob", false)).await.expect("bob");
  let fresh = lab.core.registry().create_vehicle(&NewVehicle
    {
    created_at: old.created_at + 1_000,
    ..vehicle("REUSE", bob.id, false)
    }).await.expect("fresh");
  let seen = lab.core.commands().listed_since("REUSE", Some(fresh.created_at)).await.expect("list");
  assert!(seen.is_empty(), "the new owner sees none of the old commands: {seen:?}");
  let by_id = lab.core.commands().load_since(uuid::Uuid::parse_str(&command).expect("uuid"), Some(fresh.created_at)).await.expect("load");
  assert!(by_id.is_none(), "the old command id answers nothing");

  // The admin audit keeps every row.
  let audit = lab.store.list_audit("REUSE").await.expect("audit");
  assert!(audit.iter().any(|row| row.text == "old command"), "the admin audit keeps the old row: {audit:?}");
  assert!(audit.iter().any(|row| row.text == "own command"), "the admin audit keeps the later row");
  }

/// SPEC §30 D2: a reused vehicle id hides the earlier owner's history.
#[tokio::test]
async fn reused_vehicle_id_hides_old_history()
  {
  let lab = lab_history(limits(), true).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  let old = lab.core.registry().create_vehicle(&vehicle("REUSE", alice.id, false)).await.expect("old");
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "S".to_string(),
    record_number: 1,
    timestamp: old.created_at - 1,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "old history".to_string(),
    subtype: None,
    }).await.expect("old");

  // The normal path first: a row at the floor is returned.
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "S".to_string(),
    record_number: 2,
    timestamp: old.created_at,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "own history".to_string(),
    subtype: None,
    }).await.expect("own");
  let seen = lab.core.history().query_newest_first(&history_filter("REUSE", Some(old.created_at))).await.expect("query");
  assert!(seen.iter().any(|row| row.data == "own history"), "the owner sees their row: {seen:?}");
  assert!(seen.iter().all(|row| row.data != "old history"), "a row before the floor is hidden");

  lab.core.registry().delete_vehicle("REUSE").await.expect("delete");
  // Written after the delete: the delete purges the vehicle's history, and
  // the 90-day retention is what leaves these rows behind in production.
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "S".to_string(),
    record_number: 1,
    timestamp: old.created_at - 1,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "old history".to_string(),
    subtype: None,
    }).await.expect("retained");
  let bob = lab.core.registry().create_user(&user("Bob", false)).await.expect("bob");
  let fresh = lab.core.registry().create_vehicle(&NewVehicle
    {
    created_at: old.created_at + 1_000,
    ..vehicle("REUSE", bob.id, false)
    }).await.expect("fresh");
  let seen = lab.core.history().query_newest_first(&history_filter("REUSE", Some(fresh.created_at))).await.expect("query");
  assert!(seen.is_empty(), "the new owner sees none of the old history: {seen:?}");
  let summary = lab.core.history().summary_since("REUSE", fresh.created_at + 1, Some(fresh.created_at)).await.expect("summary");
  assert!(summary.is_empty(), "the summary hides the old rows: {summary:?}");

  // The admin read keeps every row.
  let all = lab.core.history().query_newest_first(&history_filter("REUSE", None)).await.expect("admin");
  assert!(all.iter().any(|row| row.data == "old history"), "the admin read keeps the old row: {all:?}");
  }

/// SPEC §30 D2, §31 L13: the stored notifications follow the same floor.
#[tokio::test]
async fn reused_vehicle_id_hides_old_notifications()
  {
  let lab = lab_history(limits(), true).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  let old = lab.core.registry().create_vehicle(&vehicle("REUSE", alice.id, false)).await.expect("old");
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "*-Log-Notification".to_string(),
    record_number: 1,
    timestamp: old.created_at - 1,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "I,old note".to_string(),
    subtype: None,
    }).await.expect("old");
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "*-Log-Notification".to_string(),
    record_number: 2,
    timestamp: old.created_at,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "I,own note".to_string(),
    subtype: None,
    }).await.expect("own");

  // The normal path first: the owner sees their own notification.
  let mut filter = history_filter("REUSE", Some(old.created_at));
  filter.record_type = Some("*-Log-Notification".to_string());
  let seen = lab.core.history().query_newest_first(&filter).await.expect("query");
  assert!(seen.iter().any(|row| row.data == "I,own note"), "the owner sees their note: {seen:?}");
  assert!(seen.iter().all(|row| row.data != "I,old note"), "a note before the floor is hidden");

  lab.core.registry().delete_vehicle("REUSE").await.expect("delete");
  lab.core.history().append(&NewHistory
    {
    vehicle_id: "REUSE".to_string(),
    record_type: "*-Log-Notification".to_string(),
    record_number: 1,
    timestamp: old.created_at - 1,
    lifetime: 86_400_000,
    expires_at: old.created_at + 86_400_000,
    data: "I,old note".to_string(),
    subtype: None,
    }).await.expect("retained");
  let bob = lab.core.registry().create_user(&user("Bob", false)).await.expect("bob");
  let fresh = lab.core.registry().create_vehicle(&NewVehicle
    {
    created_at: old.created_at + 1_000,
    ..vehicle("REUSE", bob.id, false)
    }).await.expect("fresh");
  let mut filter = history_filter("REUSE", Some(fresh.created_at));
  filter.record_type = Some("*-Log-Notification".to_string());
  let seen = lab.core.history().query_newest_first(&filter).await.expect("query");
  assert!(seen.is_empty(), "the new owner sees none of the old notifications: {seen:?}");
  }

/// The history query the reuse tests issue, with the optional `since` floor.
fn history_filter(vehicle_id: &str, since: Option<i64>) -> ovms_store::HistoryFilter
  {
  ovms_store::HistoryFilter
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: None,
    from: None,
    to: None,
    now: T0 + 1,
    limit: 100,
    after: None,
    data_contains: None,
    data_letter: None,
    since,
    }
  }

/// SPEC §30 D6: an API key gets admin access to another user's vehicle only
/// with the `admin` permission, and never through a grant.
#[tokio::test]
async fn api_key_never_uses_grant()
  {
  let lab = lab(limits()).await;
  let alice = lab.core.registry().create_user(&user("Alice", true)).await.expect("alice");
  let bob = lab.core.registry().create_user(&user("Bob", false)).await.expect("bob");
  lab.core.registry().create_vehicle(&vehicle("DEMO", alice.id, false)).await.expect("demo");
  lab.core.registry().create_grant(&NewGrant
    {
    id: uuid::Uuid::now_v7().to_string(),
    vehicle_key: "demo".to_string(),
    grantee_id: bob.id,
    perms: "read".to_string(),
    created_by: Some(alice.id),
    created_at: T0,
    expires_at: T0 + 86_400_000,
    ticket_id: None,
    note: None,
    }).await.expect("grant");

  // The normal path first: Bob's sign-in session uses the grant.
  let session = Principal::User { username: "Bob".to_string() };
  assert!(matches!(lab.core.registry().vehicle_access(&session, "DEMO", T0), Access::Grant(_)), "a sign-in session uses the grant");

  // Bob's API key does not, with or without `read`.
  for permissions in [vec!["read".to_string()], vec!["read".to_string(), "admin".to_string()]]
    {
    let key = Principal::ApiKey { id: "k".to_string(), username: "Bob".to_string(), permissions: permissions.clone() };
    // Bob is not an admin: an `admin` entry on his key (the auth service
    // strips it; the registry checks the user flag too) reaches nothing.
    assert!(lab.core.registry().access(&key, "DEMO", AccessMode::Read).is_err(), "Bob's key does not use the grant ({permissions:?})");
    assert_eq!(lab.core.registry().vehicle_access(&key, "DEMO", T0), Access::None, "{permissions:?}");
    }

  // An admin's key reaches another user's vehicle only with `admin`.
  lab.core.registry().create_user(&user("Carol", true)).await.expect("carol");
  let admin_key = Principal::ApiKey { id: "c".to_string(), username: "Carol".to_string(), permissions: vec!["read".to_string(), "admin".to_string()] };
  assert!(matches!(lab.core.registry().access(&admin_key, "DEMO", AccessMode::Read).expect("admin"), Grant::Admin), "an admin's admin key reaches the vehicle");
  assert_eq!(lab.core.registry().vehicle_access(&admin_key, "DEMO", T0), Access::Admin);
  let read_key = Principal::ApiKey { id: "d".to_string(), username: "Carol".to_string(), permissions: vec!["read".to_string()] };
  assert!(lab.core.registry().access(&read_key, "DEMO", AccessMode::Read).is_err(), "an admin's read key without admin does not reach it");
  assert_eq!(lab.core.registry().vehicle_access(&read_key, "DEMO", T0), Access::None);
  }

/// SPEC §7.5, decision D25: the per-vehicle share of the write queue. The
/// normal path first: a vehicle under its share has every record queued and
/// nothing is dropped. Then one vehicle over its share loses only its own
/// records, counted per vehicle and in the total, while the other vehicle's
/// records all stay queued.
#[tokio::test]
async fn per_vehicle_history_share()
  {
  let lab = lab(CoreLimits
    {
    history_queue: 64,
    history_queue_per_vehicle: 2,
    ..CoreLimits::default()
    }).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  lab.core.registry().create_vehicle(&vehicle("HOT", alice.id, false)).await.expect("hot");
  lab.core.registry().create_vehicle(&vehicle("QUIET", alice.id, false)).await.expect("quiet");
  let record = |vehicle_id: &str, number: i64| NewHistory
    {
    vehicle_id: vehicle_id.to_string(),
    record_type: "trip".to_string(),
    record_number: number,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "ok".to_string(),
    subtype: None,
    };
  // The normal path: under the share, both records are queued and nothing
  // is dropped.
  lab.core.queue_history(&record("QUIET", 1)).expect("queued");
  lab.core.queue_history(&record("QUIET", 2)).expect("queued");
  assert_eq!(lab.core.history_dropped(), 0, "under the share nothing is dropped");
  assert_eq!(lab.core.history_vehicle_share("QUIET"), (0, 2));
  // Over the share: HOT loses only its own records.
  lab.core.queue_history(&record("HOT", 1)).expect("queued");
  lab.core.queue_history(&record("HOT", 2)).expect("queued");
  lab.core.queue_history(&record("HOT", 3)).expect("the drop is not an error");
  lab.core.queue_history(&record("HOT", 4)).expect("the drop is not an error");
  assert_eq!(lab.core.history_vehicle_share("HOT").0, 2, "only HOT's extra records are counted");
  assert_eq!(lab.core.history_vehicle_share("HOT").1, 2, "HOT keeps its share queued");
  assert_eq!(lab.core.history_dropped(), 2, "the total counts exactly HOT's drops");
  // The other vehicle is unaffected: its records are still all queued.
  assert_eq!(lab.core.history_vehicle_share("QUIET"), (0, 2), "QUIET lost nothing");
  lab.core.queue_history(&record("QUIET", 3)).expect("the drop is not an error");
  assert_eq!(lab.core.history_vehicle_share("QUIET").0, 1);
  assert_eq!(lab.core.history_vehicle_share("HOT").0, 2, "QUIET's drop does not touch HOT's count");
  }

/// Stage 8 (owner 2026-12-22): the oversized-admit floor leaves the
/// per-vehicle drop accounting alone. The normal path first: under the
/// share nothing is dropped. Then the real drops still count in
/// `records_dropped` exactly as before, and a record that fits is never
/// refused because of the earlier overspend: once the writer has taken the
/// vehicle's queued records, its balance is back at 0 (never negative) and
/// the next records that fit are queued again.
#[tokio::test]
async fn records_dropped_count_unchanged_by_floor()
  {
  let lab = lab(CoreLimits
    {
    history_queue: 64,
    history_queue_per_vehicle: 2,
    ..CoreLimits::default()
    }).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  lab.core.registry().create_vehicle(&vehicle("HOT", alice.id, false)).await.expect("hot");
  let record = |number: i64| NewHistory
    {
    vehicle_id: "HOT".to_string(),
    record_type: "trip".to_string(),
    record_number: number,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "ok".to_string(),
    subtype: None,
    };
  // The normal path: under the share, both records are queued.
  lab.core.queue_history(&record(1)).expect("queued");
  lab.core.queue_history(&record(2)).expect("queued");
  assert_eq!(lab.core.history_dropped(), 0, "under the share nothing is dropped");
  // Over the share: the two extra records are really dropped and counted,
  // exactly as before the floor.
  lab.core.queue_history(&record(3)).expect("the drop is not an error");
  lab.core.queue_history(&record(4)).expect("the drop is not an error");
  assert_eq!(lab.core.history_dropped(), 2, "the real drops count exactly");
  assert_eq!(lab.core.history_vehicle_share("HOT"), (2, 2), "the drops are counted and the share stays queued");
  // The writer takes the two queued records; the balance returns to 0, not
  // below it.
  let mut inbox = lab.core.take_history_inbox().expect("inbox");
  let first = inbox.recv().await.expect("the writer takes the first record");
  lab.core.release_history_record(&first);
  let second = inbox.recv().await.expect("the writer takes the second record");
  lab.core.release_history_record(&second);
  assert_eq!(lab.core.history_vehicle_share("HOT"), (2, 0), "the balance is back at 0, never negative");
  // A record that fits is never refused because of the earlier overspend.
  lab.core.queue_history(&record(5)).expect("queued");
  lab.core.queue_history(&record(6)).expect("queued");
  assert_eq!(lab.core.history_vehicle_share("HOT"), (2, 2), "the fitting records are queued again");
  assert_eq!(lab.core.history_dropped(), 2, "still exactly the two real drops");
  }

/// SPEC §7.5, §12, decision D25 (stage 8 x5): the per-vehicle share is read
/// once at startup, like the queue; a reload that changes the key is
/// refused and the enforcement keeps the startup share. The normal path
/// first: the startup share of 2 queues two records and drops the third.
#[tokio::test]
async fn queue_share_still_read_at_startup_only()
  {
  let lab = lab(CoreLimits
    {
    history_queue: 64,
    history_queue_per_vehicle: 2,
    ..CoreLimits::default()
    }).await;
  let alice = lab.core.registry().create_user(&user("Alice", false)).await.expect("alice");
  lab.core.registry().create_vehicle(&vehicle("HOT", alice.id, false)).await.expect("hot");
  let record = |number: i64| NewHistory
    {
    vehicle_id: "HOT".to_string(),
    record_type: "trip".to_string(),
    record_number: number,
    timestamp: T0,
    lifetime: 10,
    expires_at: T0 + 10,
    data: "ok".to_string(),
    subtype: None,
    };
  // The normal path: the startup share of 2 queues two records and drops
  // the third.
  lab.core.queue_history(&record(1)).expect("queued");
  lab.core.queue_history(&record(2)).expect("queued");
  lab.core.queue_history(&record(3)).expect("the drop is not an error");
  assert_eq!(lab.core.history_dropped(), 1, "the startup share is enforced");
  assert_eq!(lab.core.history_vehicle_share("HOT"), (1, 2));
  // A reload that changes the key changes nothing: the share the queue was
  // created with stays in force (the config reload refuses the change,
  // `queue_share_reload_change_refused` in ovms-server-x).
  lab.core.set_limits(CoreLimits
    {
    history_queue_per_vehicle: 8,
    ..lab.core.limits()
    });
  lab.core.queue_history(&record(4)).expect("the drop is not an error");
  lab.core.queue_history(&record(5)).expect("the drop is not an error");
  lab.core.queue_history(&record(6)).expect("the drop is not an error");
  lab.core.queue_history(&record(7)).expect("the drop is not an error");
  assert_eq!(lab.core.history_dropped(), 5, "the startup share of 2 still drops every extra record");
  assert_eq!(lab.core.history_vehicle_share("HOT"), (5, 2), "the startup share is still in force");
  }
