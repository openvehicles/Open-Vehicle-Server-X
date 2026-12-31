// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The named unused-registration tests (SPEC §33.13). Each one drives the
//! real sender against a local mock, through the one shared paced sender.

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
  ExpoConfig,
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
  UnusedLimits,
  unix_ms,
  };
use serde_json::Value;
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpListener;

/// One day, in milliseconds (SPEC §33.13).
const DAY_MS: i64 = 86_400_000;

fn scratch(name: &str) -> std::path::PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let mut dir = std::env::temp_dir();
  dir.push(format!("ovms-unused-{name}-{}-{}", std::process::id(), n));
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

/// The Expo answer: a ticket the provider accepted.
const OK_BODY: &str = "{\"data\":[{\"status\":\"ok\",\"id\":\"ticket-1\"}]}";

/// A plain HTTP mock that counts the messages and keeps their bodies.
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
          bodies.lock().expect("lock").push(text);
          let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{OK_BODY}", OK_BODY.len());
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
        // The Expo channel sends an array of one message.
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

fn settings(expo: &str) -> PushSettings
  {
  PushSettings
    {
    apns: None,
    fcm: None,
    expo: ExpoConfig
      {
      endpoint: expo.to_string(),
      receipt_check: Duration::ZERO,
      },
    workers: 2,
    send_timeout: Duration::from_secs(15),
    targets_per_delivery: 20,
    deliveries_per_minute: 60,
    // `0` = no pacing; the reminder is about the timing of the sweep.
    broadcast_pushes_per_minute: 0,
    receipt_tick: Duration::from_millis(50),
    }
  }

/// The lab: one enabled owner with the vehicles named. Returns the store.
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
  let core = Core::open(store.clone(), ovms_store::HistoryStore::none(), CoreLimits::default()).await.expect("core");
  (core, store, owner.id)
  }

/// Register one phone on one car, renewed at `at` — what an import keeps,
/// or what HTTP v2, MP or MQTT write on the app's registration call.
async fn register(store: &CoreStore, vehicle: &str, app_id: &str, kind: &str, token: &str, at: i64, types: Option<&str>) -> i64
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
      types: types.map(|types| types.to_string()),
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

/// The limits under test: remind at 90 days, remove at 100, the gap 10.
fn limits() -> UnusedLimits
  {
  UnusedLimits
    {
    reminder_days: 90,
    remove_days: 100,
    }
  }

/// The first Expo message body the mock holds.
fn first_body(mock: &Mock) -> String
  {
  mock
    .sent_bodies()
    .first()
    .and_then(|message| message["body"].as_str().map(str::to_string))
    .expect("one message body")
  }

/// Wait until the accepted reminder is recorded on the row.
async fn wait_reminded(store: &CoreStore, id: i64)
  {
  for _ in 0..200
    {
    if store.get_push(id).await.expect("row").reminded_at.is_some()
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("registration {id} was not marked as reminded");
  }

/// SPEC §33.13: the first pass reminds; the second pass, with
/// `reminded_at` set, reminds nobody. One reminder per registration, ever.
#[tokio::test]
async fn unused_registration_gets_one_reminder()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("one").await;
  let base = unix_ms();
  let id = register(&store, "CAR1", "app-a", "expo", "ExponentPushToken[a]", base - 90 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "{sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  wait_reminded(&store, id).await;
  assert_eq!(first_body(&expo), "You have not viewed CAR1 in the OVMS app for 90 days. Open the app and view this car to keep its notifications. They stop on 10 April.".replace("10 April", &date_of(base + 10 * DAY_MS)));
  // The second pass: the row has its reminder, so nothing is sent.
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 0, "{sweep:?}");
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(expo.seen(), 1, "one reminder, not two");
  }

/// SPEC §33.13: three cars, one token — one message for the phone, naming
/// the cars, and `reminded_at` set on every row it named. A registration
/// whose `types` list has no `info` is reached too: the reminder is about
/// the registration itself.
#[tokio::test]
async fn unused_registration_one_reminder_per_phone()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("per-phone").await;
  let base = unix_ms();
  let one = "ExponentPushToken[one]";
  let a = register(&store, "CAR1", "app-a", "expo", one, base - 90 * DAY_MS, None).await;
  let b = register(&store, "CAR2", "app-b", "expo", one, base - 95 * DAY_MS, Some("alert")).await;
  let c = register(&store, "CAR3", "app-c", "expo", one, base - 100 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "{sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(expo.seen(), 1, "one phone, one message");
  let body = first_body(&expo);
  assert!(body.starts_with("You have not viewed CAR3, CAR2 and CAR1 in the OVMS app for 90 days."), "{body}");
  for id in [a, b, c]
    {
    let row = store.get_push(id).await.expect("row");
    assert!(row.reminded_at.is_some(), "row {id} was named: {row:?}");
    }
  }

/// SPEC §33.13: the reminder names only the unused cars. A phone with one
/// car in use and two unused cars gets one message about the unused cars;
/// the renewed row keeps `reminded_at` unset.
#[tokio::test]
async fn unused_registration_reminder_names_only_the_unused_cars()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("names").await;
  let base = unix_ms();
  let one = "ExponentPushToken[mixed]";
  let used = register(&store, "CAR1", "app-used", "expo", one, base, None).await;
  let old2 = register(&store, "CAR2", "app-old2", "expo", one, base - 90 * DAY_MS, None).await;
  let old3 = register(&store, "CAR3", "app-old3", "expo", one, base - 95 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "{sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let body = first_body(&expo);
  assert!(body.starts_with("You have not viewed CAR3 and CAR2 in the OVMS app for 90 days."), "{body}");
  assert!(!body.contains("CAR1"), "the car in use is not named: {body}");
  assert_eq!(store.get_push(used).await.expect("used").reminded_at, None, "the renewed row was not named");
  assert!(store.get_push(old2).await.expect("old2").reminded_at.is_some());
  assert!(store.get_push(old3).await.expect("old3").reminded_at.is_some());
  }

/// SPEC §33.13: the removal waits for the gap. A row reminded now is not
/// removed while its reminder is younger than the gap, and goes once the
/// difference has passed.
#[tokio::test]
async fn unused_registration_is_removed_after_the_warning()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("warning").await;
  let base = unix_ms();
  let id = register(&store, "CAR1", "app-a", "expo", "ExponentPushToken[a]", base - 100 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  // The normal path: the reminder is sent and marks the row.
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "{sweep:?}");
  wait_hits(&expo, 1).await;
  wait_reminded(&store, id).await;
  // The gap has not passed: the row stays, whatever its age.
  let sweep = push.unused_sweep(base + 10 * DAY_MS - 2_000, &limits()).await.expect("sweep");
  assert_eq!(sweep.removed, 0, "{sweep:?}");
  assert!(store.get_push(id).await.is_ok(), "the row survives its gap");
  // The gap has passed: the row goes.
  let sweep = push.unused_sweep(base + 10 * DAY_MS + 60_000, &limits()).await.expect("sweep");
  assert_eq!(sweep.removed, 1, "{sweep:?}");
  assert!(store.get_push(id).await.is_err(), "the row was removed");
  }

/// SPEC §33.13: a registration the Perl import brought in with its old
/// date is reminded first, and removed only once the reminder's own gap
/// has passed — never straight away, whatever its age.
#[tokio::test]
async fn imported_old_registration_is_warned_first()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("imported").await;
  let base = unix_ms();
  let id = register(&store, "CAR1", "app-old", "expo", "ExponentPushToken[old]", base - 300 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!((sweep.phones_reminded, sweep.removed), (1, 0), "{sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  wait_reminded(&store, id).await;
  // The gap passes; the imported row goes like any other.
  let sweep = push.unused_sweep(base + 10 * DAY_MS + 60_000, &limits()).await.expect("sweep");
  assert_eq!(sweep.removed, 1, "{sweep:?}");
  assert!(store.get_push(id).await.is_err());
  }

/// SPEC §33.13: mail targets are never reminded and never removed — no app
/// renews them. The normal path first: the expo phone of the same run is
/// reminded.
#[tokio::test]
async fn mail_targets_are_never_reminded_or_removed()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("mail").await;
  let base = unix_ms();
  let good = register(&store, "CAR1", "app-a", "expo", "ExponentPushToken[a]", base - 90 * DAY_MS, None).await;
  let mail = register(&store, "CAR2", "mail", "mail", "owner@example.test", base - 300 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "only the app phone: {sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(expo.seen(), 1);
  let row = store.get_push(mail).await.expect("mail row");
  assert_eq!(row.reminded_at, None, "mail is never reminded");
  let sweep = push.unused_sweep(base + 10 * DAY_MS + 60_000, &limits()).await.expect("sweep");
  // The reminded expo row goes once its gap has passed; the mail target
  // is never removed.
  assert_eq!(sweep.removed, 1, "only the reminded expo row goes: {sweep:?}");
  assert!(store.get_push(mail).await.is_ok(), "the mail target stays");
  assert!(store.get_push(good).await.is_err(), "the reminded row was removed");
  }

/// SPEC §33.13: a registration on a channel that is not configured gets no
/// reminder and is not removed. The normal path first: the configured
/// channel of the same run is reminded.
#[tokio::test]
async fn unconfigured_channel_is_left_alone()
  {
  let expo = Mock::start().await;
  let (core, store, _) = lab("unconfigured").await;
  let base = unix_ms();
  let good = register(&store, "CAR1", "app-a", "expo", "ExponentPushToken[a]", base - 90 * DAY_MS, None).await;
  let apns = register(&store, "CAR2", "app-apns", "apns", "aabbccddeeff00112233445566778899", base - 300 * DAY_MS, None).await;
  // No APNS credentials in the settings: the channel is not configured.
  let push = start_push(&core, &store, settings(&expo.url)).await;
  let sweep = push.unused_sweep(base, &limits()).await.expect("sweep");
  assert_eq!(sweep.phones_reminded, 1, "only the configured channel: {sweep:?}");
  wait_hits(&expo, 1).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let row = store.get_push(apns).await.expect("apns row");
  assert!(row.active, "the row is left alone");
  assert_eq!(row.reminded_at, None, "no reminder without credentials");
  let sweep = push.unused_sweep(base + 10 * DAY_MS + 60_000, &limits()).await.expect("sweep");
  // The reminded expo row goes once its gap has passed; the unconfigured
  // channel's row is neither reminded nor removed.
  assert_eq!(sweep.removed, 1, "only the reminded expo row goes: {sweep:?}");
  assert!(store.get_push(apns).await.is_ok(), "the unconfigured channel's row stays");
  assert!(store.get_push(good).await.is_err(), "the reminded row was removed");
  }

/// The "10 April" form of a moment, as the text writes it (SPEC §33.13).
fn date_of(ms: i64) -> String
  {
  let moment = time::OffsetDateTime::from_unix_timestamp(ms / 1000).expect("date");
  format!("{} {}", moment.day(), moment.month())
  }

/// SPEC §33.13: a reminder that the push service did not accept does not
/// count. The registration is not removed, however old it is, and the next
/// pass sends the reminder again.
#[tokio::test]
async fn failed_reminder_is_sent_again_and_never_leads_to_a_removal()
  {
  // Nothing listens here, so every send fails.
  let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
  let dead = format!("http://{}", closed.local_addr().expect("addr"));
  drop(closed);
  let (core, store, _) = lab("failed").await;
  let base = unix_ms();
  let id = register(&store, "CAR1", "app-a", "expo", "ExponentPushToken[a]", base - 300 * DAY_MS, None).await;
  let push = start_push(&core, &store, settings(&dead)).await;
  assert_eq!(push.unused_sweep(base, &limits()).await.expect("sweep").phones_reminded, 1);
  // While that reminder is on its way, a pass reminds nobody.
  assert_eq!(push.unused_sweep(base, &limits()).await.expect("sweep").phones_reminded, 0);
  // It fails, so a later pass is due again, and nothing was removed.
  // Windows takes seconds to refuse a connection to a closed port.
  let mut again = 0;
  let deadline = std::time::Instant::now() + Duration::from_secs(60);
  while std::time::Instant::now() < deadline
    {
    let sweep = push.unused_sweep(base + 20 * DAY_MS, &limits()).await.expect("sweep");
    assert_eq!(sweep.removed, 0, "never removed without a reminder");
    again += sweep.phones_reminded;
    if again > 0
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(again, 1, "the reminder is due again");
  assert_eq!(store.get_push(id).await.expect("row").reminded_at, None);
  }
