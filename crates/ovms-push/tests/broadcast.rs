// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The named broadcast tests (SPEC §33.12). Each one drives the real
//! sender against a local mock, through the one shared paced sender.

use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use ovms_core::
  {
  Core,
  CoreLimits,
  };
use ovms_mail::
  {
  Mailer,
  MailSettings,
  TlsKind,
  TransportKind,
  };
use ovms_push::
  {
  ApnsConfig,
  BroadcastKind,
  ExpoConfig,
  FcmConfig,
  Push,
  PushSettings,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  NewPush,
  NewUser,
  NewVehicle,
  unix_ms,
  };
use serde_json::Value;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as B64Engine;
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpListener;

fn scratch(name: &str) -> std::path::PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let mut dir = std::env::temp_dir();
  dir.push(format!("ovms-broadcast-{name}-{}-{}", std::process::id(), n));
  std::fs::create_dir_all(&dir).expect("scratch");
  dir
  }

fn mail(dir: &std::path::Path) -> Mailer
  {
  Mailer::open(&MailSettings
    {
    from: "OVMS <ovms@ovms.test>".to_string(),
    transport: TransportKind::Sink,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: TlsKind::None,
    username: String::new(),
    password_file: String::new(),
    sink_dir: dir.join("mail-sink"),
    max_per_minute: 60,
    })
    .expect("mail")
  }

/// The Expo answer: a ticket the provider accepted, or a dead-token error
/// for a body that names a dead token, so one mock serves both.
const OK_BODY: &str = "{\"data\":[{\"status\":\"ok\",\"id\":\"ticket-1\"}]}";
const DEAD_BODY: &str = "{\"data\":[{\"status\":\"error\",\"message\":\"DeviceNotRegistered\",\"details\":{\"error\":\"DeviceNotRegistered\"}}]}";

/// A plain HTTP mock. A request body that names a dead token is answered
/// with the dead-token error, every other one with an accepted ticket; the
/// request line and the body are what the assertions read.
struct Mock
  {
  url: String,
  hits: Arc<AtomicU64>,
  bodies: Arc<std::sync::Mutex<Vec<String>>>,
  }

impl Mock
  {
  async fn start() -> Self
    {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicU64::new(0));
    let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hits2 = hits.clone();
    let bodies2 = bodies.clone();
    tokio::spawn(async move
      {
      loop
        {
        let Ok((mut socket, _)) = listener.accept().await
          else
          {
          return;
          };
        let hits = hits2.clone();
        let bodies = bodies2.clone();
        tokio::spawn(async move
          {
          let mut buf = vec![0u8; 8192];
          let mut got = Vec::new();
          loop
            {
            let n = socket.read(&mut buf).await.unwrap_or(0);
            if n == 0
              {
              break;
              }
            got.extend_from_slice(&buf[..n]);
            if got.windows(4).any(|window| window == b"\r\n\r\n")
              {
              break;
              }
            }
          hits.fetch_add(1, Ordering::Relaxed);
          let text = String::from_utf8_lossy(&got).to_string();
          let body = text.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).unwrap_or_default();
          let dead = body.contains("dead");
          bodies.lock().expect("lock").push(text);
          let answer_body = if dead
            {
            DEAD_BODY
            }
          else
            {
            OK_BODY
            };
          let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{answer_body}", answer_body.len());
          let _ = socket.write_all(answer.as_bytes()).await;
          });
        }
      });
    Self
      {
      url: format!("http://127.0.0.1:{port}"),
      hits,
      bodies,
      }
    }

  fn seen(&self) -> u64
    {
    self.hits.load(Ordering::Relaxed)
    }

  fn sent_bodies(&self) -> Vec<Value>
    {
    self
      .bodies
      .lock()
      .expect("lock")
      .iter()
      .filter_map(|text|
        {
        let body = text.split_once("\r\n\r\n")?.1;
        // The Expo channel sends an array of one message; the others send
        // the message itself.
        match serde_json::from_str::<Value>(body)
          {
          Ok(Value::Array(rows)) => rows.into_iter().next(),
          Ok(value) => Some(value),
          Err(_) => None,
          }
        })
      .collect()
    }
  }

async fn wait_hits(mock: &Mock, n: u64)
  {
  for _ in 0..300
    {
    if mock.seen() >= n
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the mock saw {} hits, wanted {n}", mock.seen());
  }

/// Waits until the running broadcast has finished, and returns the progress.
async fn wait_done(push: &Push) -> ovms_push::Progress
  {
  for _ in 0..600
    {
    if let Some(progress) = push.broadcast_last()
      && progress.finished_at.is_some()
      {
      return progress;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the broadcast did not finish: {:?}", push.broadcast_last());
  }

fn settings(apns: Option<ApnsConfig>, fcm: Option<FcmConfig>, expo: &str, rate: u64) -> PushSettings
  {
  PushSettings
    {
    apns,
    fcm,
    expo: ExpoConfig
      {
      endpoint: expo.to_string(),
      receipt_check: Duration::ZERO,
      },
    workers: 2,
    send_timeout: Duration::from_secs(15),
    targets_per_delivery: 20,
    deliveries_per_minute: 60,
    // `0` = no pacing; the pacing test sets its own rate.
    broadcast_pushes_per_minute: rate,
    receipt_tick: Duration::from_millis(50),
    }
  }

fn apns_config(endpoint: &str) -> ApnsConfig
  {
  ApnsConfig
    {
    key_pem: test_p8(),
    key_id: "KEYID12345".to_string(),
    team_id: "TEAMID1234".to_string(),
    bundle_id: "com.openvehicles.ovms".to_string(),
    endpoint: endpoint.to_string(),
    sandbox_endpoint: endpoint.to_string(),
    }
  }

/// An ES256 .p8 the tests sign with. Generated in the test so no key is
/// stored in the tree.
fn test_p8() -> String
  {
  let rng = ring::rand::SystemRandom::new();
  let document = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).expect("key");
  let body = B64.encode(document.as_ref());
  format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n")
  }

/// The lab: one enabled owner with the vehicles named, plus one disabled
/// owner with one vehicle. Returns the store.
async fn lab(name: &str) -> (Core, CoreStore, i64)
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let url = format!("sqlite:{}", scratch(&format!("db-{name}-{n}")).join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let owner = store
    .create_user(&NewUser
      {
      username: "owner".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      })
    .await
    .expect("user");
  for vehicle in ["CAR1", "CAR2", "CAR3"]
    {
    store
      .create_vehicle(&NewVehicle
        {
        vehicle_id: vehicle.to_string(),
        owner_id: owner.id,
        name: None,
        password_nonce: vec![0u8; 24],
        password_ciphertext: vec![1, 2, 3, 4],
        is_public: false,
        disabled: false,
        created_at: unix_ms(),
        phone: String::new(),
        })
      .await
      .expect("vehicle");
    }
  let off_owner = store
    .create_user(&NewUser
      {
      username: "offowner".to_string(),
      email: None,
      email_verified: false,
      password_hash: None,
      must_change_password: false,
      disabled: true,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      })
    .await
    .expect("off owner");
  store
    .create_vehicle(&NewVehicle
      {
      vehicle_id: "OFF".to_string(),
      owner_id: off_owner.id,
      name: None,
      password_nonce: vec![0u8; 24],
      password_ciphertext: vec![1, 2, 3, 4],
      is_public: false,
      disabled: false,
      created_at: unix_ms(),
      phone: String::new(),
      })
    .await
    .expect("off vehicle");
  let core = Core::open(store.clone(), ovms_store::HistoryStore::none(), CoreLimits::default()).await.expect("core");
  (core, store, owner.id)
  }

async fn register(store: &CoreStore, vehicle: &str, app_id: &str, kind: &str, token: &str, at: i64) -> i64
  {
  store
    .upsert_push(&NewPush
      {
      vehicle_id: vehicle.to_string(),
      app_id: app_id.to_string(),
      push_type: kind.to_string(),
      key_type: "production".to_string(),
      token: token.to_string(),
      at,
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
    .await
    .expect("push")
    .id
  }

async fn start_push(core: &Core, store: &CoreStore, config: PushSettings) -> Push
  {
  let inbox = core.take_push_inbox().expect("inbox");
  Push::start(store.clone(), mail(&scratch("push")), config, inbox).expect("push")
  }

/// SPEC §33.12: three cars, one token — the phone receives once, with the
/// car whose registration was renewed last. The second phone rides another
/// channel, so the mix is delivered too.
#[tokio::test]
async fn broadcast_reaches_each_phone_once()
  {
  let expo = Mock::start().await;
  let apns = Mock::start().await;
  let (core, store, _) = lab("once").await;
  let one = "ExponentPushToken[one]";
    // One token on three cars; the newest renewal names CAR3.
  register(&store, "CAR1", "app-a", "expo", one, unix_ms()).await;
  register(&store, "CAR2", "app-b", "expo", one, unix_ms() + 1).await;
  register(&store, "CAR3", "app-c", "expo", one, unix_ms() + 2).await;
  // The other phone on another channel.
  register(&store, "CAR1", "app-d", "apns", "aabbccddeeff00112233445566778899", unix_ms()).await;
  let push = start_push(&core, &store, settings(Some(apns_config(&apns.url)), None, &expo.url, 0)).await;
  let ovms_push::Started { phones, .. } = push
    .broadcast_start(BroadcastKind::Info, "check your car".to_string(), "admin")
    .await
    .expect("start");
  assert_eq!((phones.total, phones.expo, phones.apns, phones.fcm, phones.not_configured), (2, 1, 1, 0, 0), "{phones:?}");
  let progress = wait_done(&push).await;
  assert_eq!((progress.sent, progress.failed), (2, 0), "{progress:?}");
  // The phone with three registrations received exactly one message.
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(expo.seen(), 1, "one token on three cars is one phone");
  let bodies = expo.sent_bodies();
  assert_eq!(bodies.len(), 1, "{bodies:?}");
  assert_eq!(bodies[0]["to"], one);
  assert_eq!(bodies[0]["data"]["vehicleid"], "CAR3", "the newest renewal names the car: {}", bodies[0]);
  // The broadcast message carries no notification id (SPEC §33.12).
  assert_eq!(bodies[0]["data"].get("id"), None);
  assert_eq!(bodies[0]["body"], "check your car");
  // The other phone got its channel's message.
  wait_hits(&apns, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(apns.seen(), 1);
  }

/// SPEC §33.12: a mail target, a disabled vehicle, a disabled owner and an
/// inactive row are not reached. The normal path first: the reachable
/// phone on the same server is delivered.
#[tokio::test]
async fn broadcast_skips_mail_disabled_and_inactive()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("skips").await;
  register(&store, "CAR1", "app-good", "expo", "ExponentPushToken[good]", unix_ms()).await;
  let mail_row = register(&store, "CAR1", "app-mail", "mail", "owner@example.test", unix_ms()).await;
  let off_vehicle = register(&store, "OFF", "app-off", "expo", "ExponentPushToken[off]", unix_ms()).await;
  let inactive = register(&store, "CAR2", "app-inactive", "expo", "ExponentPushToken[inactive]", unix_ms()).await;
  store.set_push_active(inactive, false).await.expect("deactivate");
  // A disabled vehicle of the enabled owner: CAR3 stays enabled, so turn
  // one off through the vehicle update the admin API writes.
  store
    .update_vehicle("CAR3", &ovms_store::VehicleUpdate
      {
      owner_id: store.get_vehicle("CAR3").await.expect("car3").owner_id,
      name: None,
      password_nonce: vec![0u8; 24],
      password_ciphertext: vec![1, 2, 3, 4],
      is_public: false,
      disabled: true,
      updated_at: unix_ms(),
      phone: String::new(),
      appearance: Default::default(),
      })
    .await
    .expect("disable car3");
  // The same phone on a second car: one push, and both cars are named. An
  // iOS phone is not reached here, because APNs is not configured.
  register(&store, "CAR2", "app-good", "expo", "ExponentPushToken[good]", unix_ms()).await;
  register(&store, "CAR1", "app-ios", "apns", "aabbccddeeff", unix_ms()).await;
  let push = start_push(&core, &store, settings(None, None, &expo.url, 0)).await;
  let ovms_push::Started { phones, vehicles, .. } = push
    .broadcast_start(BroadcastKind::Alert, "maintenance tonight".to_string(), "admin")
    .await
    .expect("start");
  assert_eq!((phones.total, phones.expo, phones.not_configured), (1, 1, 1), "{phones:?}");
  assert_eq!(vehicles, ["CAR1", "CAR2"], "the cars that list the message");
  let progress = wait_done(&push).await;
  assert_eq!((progress.sent, progress.failed), (1, 0), "{progress:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(expo.seen(), 1, "only the reachable phone was sent to");
  // None of the skipped rows was deleted or touched.
  assert!(store.list_push("CAR1").await.expect("car1").iter().any(|row| row.id == mail_row));
  assert!(store.list_push("OFF").await.expect("off").iter().any(|row| row.id == off_vehicle));
  let kept = store.list_push("CAR2").await.expect("car2").into_iter().find(|row| row.id == inactive).expect("row");
  assert!(!kept.active, "the inactive row stays inactive");
  }

/// SPEC §33.12: the shared paced sender sends at
/// `limits.broadcast_pushes_per_minute`, and an alert sent meanwhile is not
/// delayed by it.
#[tokio::test]
async fn limit_broadcast_pushes_per_minute()
  {
  let expo = Mock::start().await;
  let apns = Mock::start().await;
  let (core, store, _) = lab("paced").await;
  for (index, vehicle) in ["CAR1", "CAR2", "CAR3"].iter().enumerate()
    {
    register(&store, vehicle, &format!("app-{index}"), "expo", &format!("ExponentPushToken[p{index}]"), unix_ms() + index as i64).await;
    }
  // 60 per minute: one send each second, so the broadcast of three phones
  // is still running while the alert goes out.
  let push = start_push(&core, &store, settings(Some(apns_config(&apns.url)), None, &expo.url, 60)).await;
  push
    .broadcast_start(BroadcastKind::Alert, "paced message".to_string(), "admin")
    .await
    .expect("start");
  // The alert rides the normal vehicle path: its own budget, not the
  // paced sender's.
  let alert = ovms_push::Delivery
    {
    registration_id: None,
    vehicle_id: "CAR1".to_string(),
    alert_type: "A".to_string(),
    message: "door open".to_string(),
    push_type: "apns".to_string(),
    key_type: "production".to_string(),
    token: "aabbccddeeff00112233445566778899".to_string(),
    sent: unix_ms() / 1000,
    notification_id: "1700000000-0".to_string(),
    subtype: String::new(),
    channel: "alert".to_string(),
    via_http_v2: false,
    };
  assert!(push.submit_for_vehicle(alert), "the alert entered the shared queue");
  // The alert is delivered long before the paced broadcast finishes.
  wait_hits(&apns, 1).await;
  assert!(expo.seen() < 3, "the paced broadcast is still running: {}", expo.seen());
  // The progress moves while the broadcast runs, and a second one is refused.
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let running = push.broadcast_last().expect("running");
  assert!(running.sent >= 1 && running.finished_at.is_none(), "{running:?}");
  assert!(matches!(push.broadcast_start(BroadcastKind::Info, "again".to_string(), "admin").await, Err(ovms_push::BroadcastError::Running)));
  // The normal path: the broadcast completes.
  let progress = wait_done(&push).await;
  assert_eq!((progress.sent, progress.failed), (3, 0), "{progress:?}");
  wait_hits(&expo, 3).await;
  }

/// SPEC §33.12: a dead token is failed and removed, as for any other push.
/// The normal path first: the healthy phone on the same server is sent.
#[tokio::test]
async fn broadcast_deletes_dead_tokens()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("dead").await;
  let good = register(&store, "CAR1", "app-good", "expo", "ExponentPushToken[good]", unix_ms()).await;
  register(&store, "CAR2", "app-dead", "expo", "ExponentPushToken[dead]", unix_ms()).await;
  let push = start_push(&core, &store, settings(None, None, &expo.url, 0)).await;
  let ovms_push::Started { phones, .. } = push
    .broadcast_start(BroadcastKind::Info, "hello phones".to_string(), "admin")
    .await
    .expect("start");
  assert_eq!(phones.total, 2, "{phones:?}");
  let progress = wait_done(&push).await;
  // The channel accepted one message and refused the dead token.
  assert_eq!((progress.sent, progress.failed), (1, 1), "{progress:?}");
  wait_hits(&expo, 2).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let rows = store.list_push("CAR1").await.expect("car1");
  assert!(rows.iter().any(|row| row.id == good), "the healthy registration stays");
  assert!(store.list_push("CAR2").await.expect("car2").is_empty(), "the dead token's registration was removed");
  }

/// SPEC §33.12: the progress counts sent, failed, and `finished_at`.
#[tokio::test]
async fn broadcast_progress_counts()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("progress").await;
  register(&store, "CAR1", "app-good", "expo", "ExponentPushToken[good]", unix_ms()).await;
  register(&store, "CAR2", "app-dead", "expo", "ExponentPushToken[dead]", unix_ms()).await;
  let push = start_push(&core, &store, settings(None, None, &expo.url, 0)).await;
  // Before the first broadcast of this process there is no `last`.
  assert!(push.broadcast_last().is_none());
  let ovms_push::Started { phones, progress: start, .. } = push
    .broadcast_start(BroadcastKind::Alert, "progress check".to_string(), "boss")
    .await
    .expect("start");
  assert_eq!(phones.total, 2);
  // The state taken at the start: nothing sent yet, not finished.
  assert_eq!((start.total, start.sent, start.failed), (2, 0, 0));
  assert_eq!(start.finished_at, None);
  assert_eq!(start.by, "boss");
  assert_eq!(start.kind, "alert");
  let progress = wait_done(&push).await;
  assert_eq!((progress.total, progress.sent, progress.failed), (2, 1, 1), "{progress:?}");
  assert_eq!(progress.started_at, start.started_at);
  let finished = progress.finished_at.expect("finished");
  assert!(finished >= progress.started_at, "{progress:?}");
  assert_eq!(progress.by, "boss");
  assert_eq!(progress.kind, "alert");
  }

/// SPEC §33.12: the end of a broadcast follows its deliveries, not a clock.
/// A slow rate takes longer than any send timeout, and an alert to the same
/// registration is not counted as a result of the broadcast.
#[tokio::test]
async fn broadcast_runs_until_every_phone_has_answered()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("slow").await;
  let mut ids = Vec::new();
  for index in 0..4
    {
    ids.push(register(&store, "CAR1", &format!("app-{index}"), "expo", &format!("ExponentPushToken[s{index}]"), unix_ms() + index).await);
    }
  let mut config = settings(None, None, &expo.url, 60);
  config.send_timeout = Duration::from_millis(300);
  let push = start_push(&core, &store, config).await;
  push.broadcast_start(BroadcastKind::Info, "slow".to_string(), "admin").await.expect("start");
  // An alert to the last phone, answered before its broadcast message.
  assert!(push.submit(ovms_push::Delivery
    {
    registration_id: Some(ids[3]),
    vehicle_id: "CAR1".to_string(),
    alert_type: "A".to_string(),
    message: "door open".to_string(),
    push_type: "expo".to_string(),
    key_type: String::new(),
    token: "ExponentPushToken[s3]".to_string(),
    sent: unix_ms() / 1000,
    notification_id: String::new(),
    subtype: String::new(),
    channel: "alert".to_string(),
    via_http_v2: false,
    }));
  let progress = wait_done(&push).await;
  assert_eq!((progress.sent, progress.failed), (4, 0), "{progress:?}");
  assert_eq!(expo.seen(), 5, "four broadcast messages and the alert");
  assert!(progress.finished_at.expect("finished") - progress.started_at >= 3500, "one message each second: {progress:?}");
  }

/// A phone that registered again with a new token while its message waited
/// keeps its registration when the old token turns out to be dead.
#[tokio::test]
async fn broadcast_keeps_a_registration_whose_token_changed()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("renewed").await;
  let id = register(&store, "CAR1", "app-1", "expo", "ExponentPushToken[dead]", unix_ms()).await;
  let push = start_push(&core, &store, settings(None, None, &expo.url, 60)).await;
  push.broadcast_start(BroadcastKind::Info, "hello".to_string(), "admin").await.expect("start");
  assert_eq!(register(&store, "CAR1", "app-1", "expo", "ExponentPushToken[fresh]", unix_ms()).await, id);
  let progress = wait_done(&push).await;
  assert_eq!((progress.sent, progress.failed), (0, 1), "{progress:?}");
  assert_eq!(store.list_push("CAR1").await.expect("rows")[0].token, "ExponentPushToken[fresh]");
  }

/// SPEC §33.12: a push service that does not answer holds at most half of
/// the workers, so an alert of a vehicle is delivered at once.
#[tokio::test]
async fn broadcast_to_a_hung_service_does_not_delay_alerts()
  {
  // Accepts connections and never answers.
  let hung = TcpListener::bind("127.0.0.1:0").await.expect("bind");
  let url = format!("http://{}", hung.local_addr().expect("addr"));
  let connections = Arc::new(AtomicU64::new(0));
  let seen = connections.clone();
  tokio::spawn(async move
    {
    let mut held = Vec::new();
    while let Ok((socket, _)) = hung.accept().await
      {
      seen.fetch_add(1, Ordering::Relaxed);
      held.push(socket);
      }
    });
  let apns = Mock::start().await;
  let (core, store, _) = lab("hung").await;
  for index in 0..30
    {
    register(&store, "CAR1", &format!("app-{index}"), "expo", &format!("ExponentPushToken[h{index}]"), unix_ms()).await;
    }
  let mut config = settings(Some(apns_config(&apns.url)), None, &url, 0);
  config.workers = 4;
  config.send_timeout = Duration::from_secs(30);
  let push = start_push(&core, &store, config).await;
  push.broadcast_start(BroadcastKind::Info, "hello".to_string(), "admin").await.expect("start");
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(connections.load(Ordering::Relaxed), 2, "half of the workers");
  assert!(push.submit_for_vehicle(ovms_push::Delivery
    {
    registration_id: None,
    vehicle_id: "CAR1".to_string(),
    alert_type: "A".to_string(),
    message: "door open".to_string(),
    push_type: "apns".to_string(),
    key_type: "production".to_string(),
    token: "aabbccddeeff00112233445566778899".to_string(),
    sent: unix_ms() / 1000,
    notification_id: String::new(),
    subtype: String::new(),
    channel: "alert".to_string(),
    via_http_v2: false,
    }));
  tokio::time::timeout(Duration::from_secs(2), wait_hits(&apns, 1)).await.expect("the alert is not held up");
  }

/// A start that is cancelled, by a client that goes away or the handler
/// timeout, leaves the next broadcast free to start.
#[tokio::test]
async fn broadcast_cancelled_start_does_not_block_the_next()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("cancelled").await;
  register(&store, "CAR1", "app-1", "expo", "ExponentPushToken[good]", unix_ms()).await;
  let push = start_push(&core, &store, settings(None, None, &expo.url, 0)).await;
  // One poll reaches the query of the phones, and then the start is dropped.
  // With few processors the store can answer within that poll. That start was
  // not cancelled, so the test tries again.
  let mut cancelled = false;
  for _ in 0..200
    {
    let mut start = Box::pin(push.broadcast_start(BroadcastKind::Info, "one".to_string(), "admin"));
    cancelled = std::future::poll_fn(|cx| std::task::Poll::Ready(start.as_mut().poll(cx).is_pending())).await;
    if cancelled
      {
      break;
      }
    drop(start);
    wait_done(&push).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert!(cancelled, "the start waits for the store when it is dropped");
  push.broadcast_start(BroadcastKind::Info, "two".to_string(), "admin").await.expect("the next one starts");
  assert_eq!(wait_done(&push).await.sent, 1);
  }
