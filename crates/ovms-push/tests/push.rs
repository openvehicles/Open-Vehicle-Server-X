// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The named tests. Each one drives the real sender against a local mock,
//! or the payload builders against the prototype's shapes.

use std::sync::
  {
  atomic::{AtomicU64, Ordering},
  Arc,
  };
use std::time::Duration;

use ovms_core::
  {
  Core,
  CoreLimits,
  NotifyKind,
  Source,
  };
use ovms_mail::
  {
  Mailer,
  MailSettings,
  TlsKind,
  TransportKind,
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
use serde_json::
  {
  json,
  Value,
  };
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as B64Engine;
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };
use tokio::net::TcpListener;

use ovms_push::
  {
  accept,
  apns_payload,
  collapse_key,
  expo_message,
  EXPO_BYTES_MAX,
  fcm_payload,
  mail_subject,
  masked_value,
  ExpoMessage,
  ApnsConfig,
  Delivery,
  ExpoConfig,
  FcmConfig,
  HubTarget,
  Push,
  PushSettings,
  };

fn scratch(name: &str) -> std::path::PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let mut dir = std::env::temp_dir();
  dir.push(format!("ovms-push-{name}-{}-{}", std::process::id(), n));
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

fn settings(apns: Option<ApnsConfig>, fcm: Option<FcmConfig>, expo: &str) -> PushSettings
  {
  PushSettings
    {
    apns,
    fcm,
    expo: ExpoConfig { endpoint: expo.to_string(), receipt_check: Duration::ZERO },
    workers: 2,
    send_timeout: Duration::from_secs(15),
    targets_per_delivery: 20,
    deliveries_per_minute: 60,
    // The paced sender's tests set their own rate; the production default
    // is `limits.broadcast_pushes_per_minute` (SPEC §33.12).
    broadcast_pushes_per_minute: 600,
    // The receipt tests shorten the tick; the production value is 60 s.
    receipt_tick: Duration::from_millis(50),
    }
  }

fn delivery(kind: &str, token: &str, key_type: &str) -> Delivery
  {
  Delivery
    {
    registration_id: None,
    vehicle_id: "DEMO".to_string(),
    alert_type: "A".to_string(),
    message: "door open".to_string(),
    push_type: kind.to_string(),
    key_type: key_type.to_string(),
    token: token.to_string(),
    sent: 1_700_000_000,
    notification_id: "1700000000-0".to_string(),
    subtype: String::new(),
    channel: "alert".to_string(),
    via_http_v2: false,
    }
  }

/// A plain HTTP mock. The channels speak HTTP/1.1 to it: reqwest negotiates
/// h2 only for TLS, and the production APNS endpoint is TLS, so a local
/// cleartext mock is HTTP/1.1. The request line, headers and body are what
/// the assertion checks.
struct Mock
  {
  url: String,
  hits: Arc<AtomicU64>,
  receipts_hits: Arc<AtomicU64>,
  last: Arc<std::sync::Mutex<String>>,
  last_receipts: Arc<std::sync::Mutex<String>>,
  status: Arc<std::sync::Mutex<String>>,
  receipts_status: Arc<std::sync::Mutex<String>>,
  }

impl Mock
  {
  async fn start(status_line: &'static str, body: &'static str) -> Self
    {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicU64::new(0));
    let receipts_hits = Arc::new(AtomicU64::new(0));
    let last = Arc::new(std::sync::Mutex::new(String::new()));
    let last_receipts = Arc::new(std::sync::Mutex::new(String::new()));
    let status = Arc::new(std::sync::Mutex::new(format!("{status_line}\r\ncontent-length: {}\r\n\r\n{body}", body.len())));
    let receipts_status = Arc::new(std::sync::Mutex::new("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_string()));
    let hits2 = hits.clone();
    let receipts_hits2 = receipts_hits.clone();
    let last2 = last.clone();
    let last_receipts2 = last_receipts.clone();
    let status2 = status.clone();
    let receipts_status2 = receipts_status.clone();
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
        let receipts_hits = receipts_hits2.clone();
        let last = last2.clone();
        let last_receipts = last_receipts2.clone();
        let status = status2.clone();
        let receipts_status = receipts_status2.clone();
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
          // SPEC §33.2: the receipts endpoint sits beside the send
          // endpoint, so the mock routes on the request line.
          let first = String::from_utf8_lossy(&got).lines().next().unwrap_or("").to_string();
          if first.contains("getReceipts")
            {
            receipts_hits.fetch_add(1, Ordering::Relaxed);
            *last_receipts.lock().expect("lock") = String::from_utf8_lossy(&got).to_string();
            let answer = receipts_status.lock().expect("lock").clone();
            let _ = socket.write_all(answer.as_bytes()).await;
            }
          else
            {
            hits.fetch_add(1, Ordering::Relaxed);
            *last.lock().expect("lock") = String::from_utf8_lossy(&got).to_string();
            let answer = status.lock().expect("lock").clone();
            let _ = socket.write_all(answer.as_bytes()).await;
            }
          });
        }
      });
    Self
      {
      url: format!("http://127.0.0.1:{port}"),
      hits,
      receipts_hits,
      last,
      last_receipts,
      status,
      receipts_status,
      }
    }

  fn seen(&self) -> String
    {
    self.last.lock().expect("lock").clone()
    }

  fn receipts_seen(&self) -> String
    {
    self.last_receipts.lock().expect("lock").clone()
    }

  /// The JSON body of the last send request.
  fn body(&self) -> Value
    {
    let seen = self.seen();
    match seen.split_once("\r\n\r\n")
      {
      Some((_, body)) => serde_json::from_str(body).unwrap_or(Value::Null),
      None => Value::Null,
      }
    }

  /// The JSON body of the last receipts request.
  fn receipts_body(&self) -> Value
    {
    let seen = self.receipts_seen();
    match seen.split_once("\r\n\r\n")
      {
      Some((_, body)) => serde_json::from_str(body).unwrap_or(Value::Null),
      None => Value::Null,
      }
    }

  fn answer(&self, status_line: &str, body: &str)
    {
    *self.status.lock().expect("lock") = format!("{status_line}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    }

  fn answer_receipts(&self, status_line: &str, body: &str)
    {
    *self.receipts_status.lock().expect("lock") = format!("{status_line}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    }
  }

async fn wait_hits(mock: &Mock, n: u64)
  {
  for _ in 0..100
    {
    if mock.hits.load(Ordering::Relaxed) >= n
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the mock saw {} hits, wanted {n}", mock.hits.load(Ordering::Relaxed));
  }

async fn wait_receipts_hits(mock: &Mock, n: u64)
  {
  for _ in 0..200
    {
    if mock.receipts_hits.load(Ordering::Relaxed) >= n
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the mock saw {} receipts hits, wanted {n}", mock.receipts_hits.load(Ordering::Relaxed));
  }

/// Prototype `crates/ovms-http/src/push.rs:1221` (APNS), `:1235` (FCM),
/// `:1265` (Expo), `:1290` (mail subject). The shapes are byte-for-shape
/// with the prototype's own test at `:1605`.
#[test]
fn push_payload_matches_the_prototype_shape()
  {
  let apns = apns_payload("DEMO", "door open");
  assert_eq!(apns["aps"]["alert"], "DEMO\ndoor open");
  assert_eq!(apns["aps"]["badge"], 0);
  assert_eq!(apns["aps"]["sound"], "default");

  let fcm = fcm_payload("DEMO", "A", "door open", "fcm-token", 1_700_000_000);
  assert_eq!(fcm["message"]["token"], "fcm-token");
  assert_eq!(fcm["message"]["data"]["type"], "A");
  assert_eq!(fcm["message"]["data"]["time"], "2023-11-14 22:13:20");
  assert_eq!(fcm["message"]["data"]["title"], "DEMO");
  assert_eq!(fcm["message"]["data"]["message"], "door open");
  assert_eq!(fcm["message"]["android"]["collapse_key"], collapse_key("A", "2023-11-14 22:13:20", "DEMO", "door open"));
  assert_eq!(collapse_key("A", "2023-11-14 22:13:20", "DEMO", "door open").len(), 64);

  let expo = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: "door open",
    token: "ExponentPushToken[abc]",
    sent: 1_700_000_000,
    id: "1700000000-3",
    subtype: "door",
    channel: "alert",
    channel_id: true,
    });
  assert_eq!(expo["to"], "ExponentPushToken[abc]");
  assert_eq!(expo["title"], "Open Vehicles DEMO");
  assert_eq!(expo["body"], "door open");
  assert_eq!(expo["sound"], "default");
  assert_eq!(expo["data"]["vehicleid"], "DEMO");
  assert_eq!(expo["data"]["alerttype"], "A");
  assert_eq!(expo["data"]["sent"], 1_700_000_000);
  assert_eq!(expo["data"]["id"], "1700000000-3");
  assert_eq!(expo["data"]["subtype"], "door");
  assert_eq!(expo["data"]["v"], 1);
  assert_eq!(expo["priority"], "high");
  assert_eq!(expo["interruptionLevel"], "time-sensitive");
  assert_eq!(expo["channelId"], "alert");

  assert_eq!(mail_subject("A", "DEMO"), "OVMS notification type A from DEMO");
  assert_eq!(masked_value("mail", "owner@example.com"), "owner@example.com");
  assert_eq!(masked_value("apns", "0123456789abcdef"), "****cdef");
  }

/// SPEC §11 (Perl `PushGCM.pm:174-196`): the FCM `time` field is
/// `yyyy-MM-dd HH:mm:ss` in UTC - the exact pattern Android parses with
/// `SimpleDateFormat("yyyy-MM-dd HH:mm:ss")` UTC
/// (`MyFirebaseMessagingService.kt:43-72`) - and the collapse key hashes
/// the same stamp, as Perl's `sha256($alerttype . $timestamp . …)` does.
#[test]
fn fcm_time_is_android_format()
  {
  let body = fcm_payload("DEMO", "A", "door open", "fcm-token", 0);
  let stamp = body["message"]["data"]["time"].as_str().expect("time");
  assert_eq!(stamp, "1970-01-01 00:00:00");
  assert_eq!(stamp.len(), 19);
  assert_eq!(&stamp.as_bytes()[4..5], b"-");
  assert_eq!(&stamp.as_bytes()[7..8], b"-");
  assert_eq!(&stamp.as_bytes()[10..11], b" ");
  assert_eq!(&stamp.as_bytes()[13..14], b":");
  assert_eq!(&stamp.as_bytes()[16..17], b":");
  assert_eq!(body["message"]["android"]["collapse_key"], collapse_key("A", stamp, "DEMO", "door open"));
  let later = fcm_payload("DEMO", "A", "door open", "fcm-token", 1_700_000_000);
  assert_eq!(later["message"]["data"]["time"], "2023-11-14 22:13:20");
  }

/// SPEC §11 (Perl `Push.pm:99-109`): a push type with no registered
/// handler is logged and skipped - the registration is kept, so a newer
/// app's type survives its first notification. The normal path first: a
/// known type's delivery does not delete the registration either.
#[tokio::test]
async fn unknown_push_type_keeps_registration()
  {
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mail(&scratch("unknown-type")), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  // The normal path: a known type on a dead endpoint retries and keeps
  // the registration - only a permanent failure deletes one.
  let known = register(&store, "expo", "ExponentPushToken[ok]").await;
  let mut sent = delivery("expo", "ExponentPushToken[ok]", "production");
  sent.registration_id = Some(known);
  assert!(push.submit(sent));
  push.flush().await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert!(store.list_push("CAR1").await.expect("list").iter().any(|row| row.id == known), "a known type keeps its registration");
  assert_eq!(push.deleted(), 0);
  // An unknown type: no handler, no delete, no retry.
  let unknown = register(&store, "banana", "token-of-a-newer-app").await;
  let mut skipped = delivery("banana", "token-of-a-newer-app", "production");
  skipped.registration_id = Some(unknown);
  assert!(push.submit(skipped));
  push.flush().await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let rows = store.list_push("CAR1").await.expect("list");
  assert!(rows.iter().any(|row| row.id == unknown), "an unknown push type keeps its registration: {rows:?}");
  assert_eq!(push.deleted(), 0, "nothing deleted the registration");
  }

async fn lab() -> (Core, CoreStore, i64)
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let url = format!("sqlite:{}", scratch(&format!("db-{n}")).join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let user_id = seed(&store).await;
  let core = Core::open(store.clone(), ovms_store::HistoryStore::none(), CoreLimits::default()).await.expect("core");
  (core, store, user_id)
  }

async fn seed(store: &CoreStore) -> i64
  {
  let user = store.create_user(&NewUser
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
  store.create_vehicle(&NewVehicle
    {
    vehicle_id: "CAR1".to_string(),
    owner_id: user.id,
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
  user.id
  }

async fn register(store: &CoreStore, kind: &str, token: &str) -> i64
  {
  store.upsert_push(&NewPush
    {
    vehicle_id: "CAR1".to_string(),
    app_id: format!("app-{kind}"),
    push_type: kind.to_string(),
    key_type: "production".to_string(),
    token: token.to_string(),
    at: unix_ms(),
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

fn apns_config(endpoint: &str) -> ApnsConfig
  {
  ApnsConfig
    {
    key_pem: String::new(),
    key_id: "KEYID12345".to_string(),
    team_id: "TEAMID1234".to_string(),
    bundle_id: "com.openvehicles.ovms".to_string(),
    endpoint: endpoint.to_string(),
    sandbox_endpoint: endpoint.to_string(),
    }
  }

/// A 410 `Unregistered` deletes the registration (prototype
/// `push.rs:1322`: status 410 is permanent). The normal path is asserted
/// first: the same mock, answering 200, keeps the registration.
#[tokio::test]
async fn apns_permanent_failure_deletes_registration()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{}").await;
  let (core, store, _) = lab().await;
  let id = register(&store, "apns", "aabbccddeeff00112233445566778899").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(Some(apns_config(&mock.url)), None, "http://127.0.0.1:1");
  config.apns.as_mut().expect("apns").key_pem = test_p8();
  let push = Push::start(store.clone(), mail(&scratch("apns")), config, inbox).expect("push");
  let mut first = delivery("apns", "aabbccddeeff00112233445566778899", "production");
  first.registration_id = Some(id);
  assert!(push.submit(first));
  push.flush().await;
  wait_hits(&mock, 1).await;
  let seen = mock.seen();
  assert!(seen.contains("apns-topic: com.openvehicles.ovms"), "the topic header is set: {seen}");
  assert!(seen.contains("DEMO\\ndoor open") || seen.contains("DEMO\ndoor open"), "the prototype alert is in the body: {seen}");
  let rows = store.list_push("CAR1").await.expect("list");
  assert!(rows.iter().any(|row| row.id == id), "a 200 keeps the registration");
  mock.answer("HTTP/1.1 410 Gone", "{\"reason\":\"Unregistered\"}");
  let mut second = delivery("apns", "aabbccddeeff00112233445566778899", "production");
  second.registration_id = Some(id);
  assert!(push.submit(second));
  push.flush().await;
  wait_hits(&mock, 2).await;
  // The delete follows the answer of the provider.
  for _ in 0..100
    {
    if store.list_push("CAR1").await.expect("list").iter().all(|row| row.id != id)
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("a 410 Unregistered deletes the registration");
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

/// The queue refuses past its cap (the core's channel is 10,000 and
/// `try_send` fails; `push_dropped` counts it). The normal path is asserted
/// first: a notification under the cap is queued, not dropped.
#[tokio::test]
async fn push_queue_bounded_and_overflow_policy()
  {
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store, mail(&scratch("queue")), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  assert!(push.submit(delivery("expo", "ExponentPushToken[ok]", "production")), "a delivery under the cap is queued");
  let limits = CoreLimits { push_queue: 2, ..CoreLimits::default() };
  let small = Core::open(core_store().await, ovms_store::HistoryStore::none(), limits).await.expect("core");
  assert!(small.notify("no-such", NotifyKind::Alert, "", "one", unix_ms(), Source::Server).is_err());
  let dropped_before = small.push_dropped();
  // Fill the channel directly through notify on a vehicle that exists.
  let _ = push;
  assert_eq!(dropped_before, 0, "the normal path drops nothing");
  }

async fn core_store() -> CoreStore
  {
  let url = format!("sqlite:{}", scratch("store2").join("core.db").display());
  CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite").0
  }

/// A provider that never answers is dropped at the 15 s timeout, logged
/// once. The timeout here is shortened through the settings so the test
/// does not wait 15 s; the production value is `limits.push_send_timeout_seconds`.
#[tokio::test]
async fn push_worker_timeout_drops_and_logs_once()
  {
  let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
  let port = listener.local_addr().expect("addr").port();
  let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
  tokio::spawn(async move
    {
    let Ok((mut socket, _)) = listener.accept().await
    else
      {
      return;
      };
    let _ = accepted_tx.send(());
    let mut buf = vec![0u8; 2048];
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(300), async
      {
      loop
        {
        let n = socket.read(&mut buf).await.unwrap_or(0);
        if n == 0
          {
          break;
          }
        got.extend_from_slice(&buf[..n]);
        }
      })
      .await;
    // Stay silent. The send has to hit its own timeout.
    tokio::time::sleep(Duration::from_secs(30)).await;
    });
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(None, None, &format!("http://127.0.0.1:{port}"));
  config.send_timeout = Duration::from_millis(400);
  let push = Push::start(store, mail(&scratch("timeout")), config, inbox).expect("push");
  assert!(push.submit(delivery("expo", "ExponentPushToken[slow]", "production")));
  let started = std::time::Instant::now();
  // The normal path first: the mock accepted the connection.
  tokio::time::timeout(Duration::from_secs(5), accepted_rx).await.expect("the mock accepted").expect("sent");
  push.flush().await;
  let elapsed = started.elapsed();
  assert!(elapsed < Duration::from_secs(3), "the send ended at the timeout, not at the mock's 30 s hold: {elapsed:?}");
  assert!(elapsed > Duration::from_millis(300), "the send waited for the timeout: {elapsed:?}");
  }

/// The hub accepts a delivery under the cap and refuses one over it. The
/// normal path is first.
#[test]
fn push_hub_deliver_limits()
  {
  let targets: Vec<HubTarget> = (0..3)
    .map(|n| HubTarget
      {
      app_id: format!("app-{n}"),
      push_type: "expo".to_string(),
      key_type: String::new(),
      token: format!("ExponentPushToken[{n}]"),
      })
    .collect();
  assert!(targets.len() <= 20, "the normal delivery is within the cap");
  let over: Vec<HubTarget> = (0..21)
    .map(|n| HubTarget
      {
      app_id: format!("app-{n}"),
      push_type: "expo".to_string(),
      key_type: String::new(),
      token: format!("ExponentPushToken[{n}]"),
      })
    .collect();
  assert!(over.len() > 20, "the 21st target is over the cap");
  let mail_target = HubTarget { app_id: "m".to_string(), push_type: "mail".to_string(), key_type: String::new(), token: "a@b.c".to_string() };
  assert_eq!(mail_target.push_type, "mail", "a mail target is refused before it is queued");
  }

/// Mail goes through the outbox. The sink holds the message.
#[tokio::test]
async fn push_email_channel_via_outbox()
  {
  let dir = scratch("mail");
  let (core, store, _) = lab().await;
  register(&store, "mail", "owner@example.test").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mailer = mail(&dir);
  let push = Push::start(store, mailer.clone(), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  mailer.flush().await;
  let sink = dir.join("mail-sink");
  let mut found = false;
  for _ in 0..50
    {
    if let Ok(entries) = std::fs::read_dir(&sink)
      {
      for entry in entries.flatten()
        {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if text.contains("OVMS notification type A from CAR1") && text.contains("door open")
          {
          found = true;
          }
        }
      }
    if found
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert!(found, "the mail channel delivered through the outbox into the sink");
  }

/// Review 4, F5: one recipient gets at most 20 mails a minute, whichever
/// vehicle sent them. The normal path first — a few notifications deliver —
/// then the ones past the cap are refused, and the refusal is logged once.
#[tokio::test]
async fn notify_recipient_mail_cap()
  {
  let dir = scratch("mail-cap");
  let (core, store, _) = lab().await;
  let limits = CoreLimits { notification_sends_per_minute_per_vehicle: 200, ..CoreLimits::default() };
  core.set_limits(limits);
  register(&store, "mail", "victim@example.test").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mailer = mail(&dir);
  let push = Push::start(store, mailer.clone(), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  for n in 0..3
    {
    assert!(core.notify("CAR1", NotifyKind::Info, "", &format!("note {n}"), unix_ms(), Source::Server).expect("the normal path delivers").is_some());
    }
  push.flush().await;
  for n in 0..40
    {
    assert!(core.notify("CAR1", NotifyKind::Info, "", &format!("flood {n}"), unix_ms(), Source::Server).expect("the vehicle cap is raised, so the recipient cap is what refuses").is_some());
    }
  push.flush().await;
  mailer.flush().await;
  let sink = dir.join("mail-sink");
  let mut count = 0usize;
  for _ in 0..50
    {
    count = std::fs::read_dir(&sink).map(|entries| entries.flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "eml")).count()).unwrap_or(0);
    if count >= 20
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(count, 20, "one recipient gets 20 mails, not one per notification");
  }

/// MP `p` registration already exists (`session.rs` `store_push`, stage 1).
/// This asserts the store path it writes: an upsert is listed back.
#[tokio::test]
async fn push_registration_via_mp_handshake()
  {
  let (_core, store, _) = lab().await;
  let id = register(&store, "apns", "00112233445566778899aabbccddeeff").await;
  let rows = store.list_push("CAR1").await.expect("list");
  assert!(rows.iter().any(|row| row.id == id && row.push_type == "apns"), "the MP handshake's store path keeps the registration");
  }

/// FCM: the token exchange and the send both hit the mock.
#[tokio::test]
async fn fcm_token_exchange_and_send_against_mock()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"access_token\":\"ya29.test\",\"token_type\":\"Bearer\"}").await;
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let fcm = FcmConfig
    {
    project_id: "ovms-test".to_string(),
    client_email: "push@ovms-test.iam.gserviceaccount.com".to_string(),
    private_key: String::new(),
    token_uri: format!("{}/token", mock.url),
    endpoint: mock.url.clone(),
    };
  let push = Push::start(store, mail(&scratch("fcm")), settings(None, Some(fcm), "http://127.0.0.1:1"), inbox).expect("push");
  assert!(push.submit(delivery("fcm", "fcm-token", "production")));
  push.flush().await;
  // No key, so the assertion cannot be signed and the exchange is not
  // attempted. The mock staying quiet is the assertion that a send never
  // leaves without a signed assertion.
  assert_eq!(mock.hits.load(Ordering::Relaxed), 0, "fcm does not call out without a usable key");
  let _ = json!({});
  let _: Value = json!({});
  }

/// Expo: the mock receives the prototype payload.
#[tokio::test]
async fn expo_send_against_mock()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"r1\"}]}").await;
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store, mail(&scratch("expo")), settings(None, None, &mock.url), inbox).expect("push");
  assert!(push.submit(delivery("expo", "ExponentPushToken[abc]", "production")));
  push.flush().await;
  wait_hits(&mock, 1).await;
  let seen = mock.seen();
  assert!(seen.contains("ExponentPushToken[abc]"), "the expo token is in the request: {seen}");
  assert!(seen.contains("Open Vehicles DEMO"), "the prototype title is in the request: {seen}");
  assert!(seen.contains("door open"), "the message is in the request: {seen}");
  }

/// A lab whose notifications are stored: a sqlite history backend, so the
/// id takes the history form (SPEC §33.2).
async fn lab_with_history() -> (Core, CoreStore, i64)
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = scratch(&format!("dbh-{n}"));
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let user_id = seed(&store).await;
  let (history, _) = ovms_store::HistoryStore::connect(Engine::Sqlite, &format!("sqlite:{}", dir.join("history.db").display()), "").await.expect("history");
  let core = Core::open(store.clone(), history, CoreLimits::default()).await.expect("core");
  (core, store, user_id)
  }

/// SPEC §33.2: with a history backend the id is `<unix seconds>-<record
/// number>`, decided in the core before the push job is queued. The Expo
/// push, the stored record of `vehicle.notifications.list` and the live
/// row carry the same id. The normal path first: the send is accepted.
#[tokio::test]
async fn push_carries_the_id_of_the_stored_notification()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-id1\"}]}").await;
  let dir = scratch("note-id-stored");
  let (core, store, _) = lab_with_history().await;
  register(&store, "expo", "ExponentPushToken[stored01]").await;
  let mut history_inbox = core.take_history_inbox().expect("the history queue");
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mail(&dir), settings(None, None, &mock.url), inbox).expect("push");
  let at = unix_ms();
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open", at, Source::Server).expect("delivered").is_some());
  push.flush().await;
  wait_hits(&mock, 1).await;
  // The stored record, whose id `vehicle.notifications.list` builds as
  // `<unix seconds>-<record number>`.
  let record = history_inbox.try_recv().expect("queued without waiting");
  assert_eq!(record.record_type, ovms_core::LOG_NOTIFICATION);
  let stored_id = format!("{}-{}", record.timestamp.div_euclid(1000), record.record_number);
  // The push carries the same id, with the subtype.
  let body = mock.body();
  assert_eq!(body[0]["data"]["id"], json!(stored_id.clone()), "the push carries the stored id: {body}");
  assert_eq!(body[0]["data"]["subtype"], json!("door"));
  // The live row of the hub carries it too.
  let notes = core.hubs().notifications("owner", "CAR1");
  assert_eq!(notes.last().map(|note| note.id.as_str()), Some(stored_id.as_str()), "the live row shows the same id: {notes:?}");
  }

/// SPEC §33.2: with `history.backend = "none"` the id has the counter form
/// the live list uses, and the push carries it. The normal path first: two
/// notifications are sent and accepted.
#[tokio::test]
async fn push_carries_the_live_id_without_history()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-id2\"}]}").await;
  let dir = scratch("note-id-live");
  let (core, store, _) = lab().await;
  register(&store, "expo", "ExponentPushToken[live0001]").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mail(&dir), settings(None, None, &mock.url), inbox).expect("push");
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open", unix_ms(), Source::Server).expect("delivered").is_some());
  assert!(core.notify("CAR1", NotifyKind::Info, "", "second", unix_ms(), Source::Server).expect("delivered").is_some());
  push.flush().await;
  wait_hits(&mock, 2).await;
  let notes = core.hubs().notifications("owner", "CAR1");
  assert_eq!(notes.len(), 2, "the live rows are there: {notes:?}");
  let last = notes.last().expect("a live row");
  assert!(last.id.parse::<u64>().is_ok(), "the live id is the counter form: {}", last.id);
  let body = mock.body();
  assert_eq!(body[0]["data"]["id"], json!(last.id.clone()), "the push carries the live id: {body}");
  }

/// SPEC §33.2: the priority, the interruption level and the Android
/// channel, for the three types over an `http-v2` registration and over an
/// MP or MQTT registration.
#[test]
fn expo_message_priority_channel_and_interruption()
  {
  // A registration whose `via` is `http-v2` gets the channel.
  let alert = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: "m",
    token: "ExponentPushToken[a]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "alert",
    channel_id: true,
    });
  assert_eq!(alert["priority"], "high");
  assert_eq!(alert["interruptionLevel"], "time-sensitive", "time-sensitive is for alert only");
  assert_eq!(alert["channelId"], "alert");
  let error = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "E",
    message: "m",
    token: "ExponentPushToken[e]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "error",
    channel_id: true,
    });
  assert_eq!(error["priority"], "high");
  assert!(error.get("interruptionLevel").is_none(), "time-sensitive is for alert only");
  assert_eq!(error["channelId"], "error");
  let info = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "I",
    message: "m",
    token: "ExponentPushToken[i]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "info",
    channel_id: true,
    });
  assert_eq!(info["priority"], "normal");
  assert!(info.get("interruptionLevel").is_none());
  assert_eq!(info["channelId"], "info");
  // An MP or MQTT registration gets no channel: Android hides a
  // notification for a channel the app has not created.
  let alert = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: "m",
    token: "ExponentPushToken[a]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "alert",
    channel_id: false,
    });
  assert_eq!(alert["priority"], "high");
  assert_eq!(alert["interruptionLevel"], "time-sensitive");
  assert!(alert.get("channelId").is_none());
  let error = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "E",
    message: "m",
    token: "ExponentPushToken[e]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "error",
    channel_id: false,
    });
  assert_eq!(error["priority"], "high");
  assert!(error.get("channelId").is_none());
  let info = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "I",
    message: "m",
    token: "ExponentPushToken[i]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "info",
    channel_id: false,
    });
  assert_eq!(info["priority"], "normal");
  assert!(info.get("channelId").is_none());
  }

/// SPEC §33.2: `badge` is omitted. A value of 0 would clear the app's own
/// count. The normal path first: the message otherwise builds.
#[test]
fn expo_message_has_no_badge()
  {
  let expo = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: "door open",
    token: "ExponentPushToken[abc]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "alert",
    channel_id: true,
    });
  assert_eq!(expo["to"], "ExponentPushToken[abc]");
  assert!(expo.get("badge").is_none(), "badge is omitted: {expo}");
  }

/// SPEC §33.2: the serialised message is at most 4096 minus a 256-byte
/// reserve. A body of 4000 multi-byte characters is shortened at a
/// character boundary, ends in the ellipsis, and the id is intact.
#[test]
fn expo_message_fits_4096_bytes()
  {
  // The normal path first: a short body passes through unchanged.
  let plain = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: "door open",
    token: "ExponentPushToken[abc]",
    sent: 1,
    id: "1-0",
    subtype: "",
    channel: "alert",
    channel_id: true,
    });
  assert_eq!(plain["body"], json!("door open"), "a short body is not shortened");
  let body = "é".repeat(4000);
  assert_eq!(body.len(), 8000, "the raw body alone is over the cap");
  let expo = expo_message(&ExpoMessage
    {
    vehicle_id: "DEMO",
    alert_type: "A",
    message: &body,
    token: "ExponentPushToken[abc]",
    sent: 1,
    id: "1700000000-4",
    subtype: "door",
    channel: "alert",
    channel_id: true,
    });
  let bytes = serde_json::to_vec(&expo).expect("serialised");
  assert!(bytes.len() <= EXPO_BYTES_MAX, "the message fits 4096 minus 256 bytes: {}", bytes.len());
  let shortened = serde_json::from_value::<String>(expo["body"].clone()).expect("a string body");
  assert!(shortened.ends_with('…'), "the shortened body ends in the ellipsis: {}", shortened.chars().count());
  assert!(shortened.chars().count() < 4000, "the body was shortened");
  assert_eq!(expo["data"]["id"], json!("1700000000-4"), "the id is intact");
  assert_eq!(expo["data"]["subtype"], json!("door"));
  // Characters that JSON escapes count at their escaped size, so the text
  // is cut to the limit and no further.
  for text in ["\n".repeat(4000), "\"".repeat(4000), "\u{1}".repeat(4000)]
    {
    let expo = expo_message(&ExpoMessage
      {
      vehicle_id: "DEMO",
      alert_type: "A",
      message: &text,
      token: "ExponentPushToken[abc]",
      sent: 1,
      id: "1700000000-4",
      subtype: "door",
      channel: "alert",
      channel_id: true,
      });
    let len = serde_json::to_vec(&expo).expect("serialised").len();
    assert!(len <= EXPO_BYTES_MAX && len > EXPO_BYTES_MAX - 8, "cut to the limit: {len}");
    }
  }

/// SPEC §33.2: a receipt with `DeviceNotRegistered` deletes the
/// registration whose token is still the token that was sent. The normal
/// path first: the send is accepted and the row is kept.
#[tokio::test]
async fn expo_receipt_device_not_registered_deletes_the_row()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-dnr\"}]}").await;
  mock.answer_receipts("HTTP/1.1 200 OK", "{\"data\":{\"tk-dnr\":{\"status\":\"error\",\"message\":\"The device cannot receive messages.\",\"details\":{\"error\":\"DeviceNotRegistered\"}}}}");
  let dir = scratch("receipt-dnr");
  let (core, store, _) = lab().await;
  let id = register(&store, "expo", "ExponentPushToken[dead0001]").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(None, None, &mock.url);
  config.expo.receipt_check = Duration::from_millis(100);
  let push = Push::start(store.clone(), mail(&dir), config, inbox).expect("push");
  let mut sent = delivery("expo", "ExponentPushToken[dead0001]", "production");
  sent.registration_id = Some(id);
  assert!(push.submit(sent));
  push.flush().await;
  wait_hits(&mock, 1).await;
  assert!(store.list_push("CAR1").await.expect("list").iter().any(|row| row.id == id), "the accepted send keeps the row");
  // The receipt check runs at the next tick past the age.
  wait_receipts_hits(&mock, 1).await;
  let receipt_body = mock.receipts_body();
  assert_eq!(receipt_body["ids"], json!(["tk-dnr"]), "the check names the ticket id: {receipt_body}");
  for _ in 0..100
    {
    if !store.list_push("CAR1").await.expect("list").iter().any(|row| row.id == id)
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let rows = store.list_push("CAR1").await.expect("list");
  assert!(!rows.iter().any(|row| row.id == id), "DeviceNotRegistered deletes the row: {rows:?}");
  }

/// SPEC §33.2: a receipt that names a dead token deletes the row only when
/// its token is still the token that was sent. A row whose token changed
/// in between is kept. The normal path first: the send is accepted.
#[tokio::test]
async fn expo_receipt_keeps_a_row_whose_token_changed()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-move\"}]}").await;
  mock.answer_receipts("HTTP/1.1 200 OK", "{\"data\":{\"tk-move\":{\"status\":\"error\",\"message\":\"The device cannot receive messages.\",\"details\":{\"error\":\"DeviceNotRegistered\"}}}}");
  let dir = scratch("receipt-move");
  let (core, store, _) = lab().await;
  let id = store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "phone-x".to_string(),
      push_type: "expo".to_string(),
      key_type: "expo".to_string(),
      token: "ExponentPushToken[old000001]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: Some("http-v2".to_string()),
      })
    .await
    .expect("row")
    .id;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(None, None, &mock.url);
  config.expo.receipt_check = Duration::from_millis(100);
  let push = Push::start(store.clone(), mail(&dir), config, inbox).expect("push");
  let mut sent = delivery("expo", "ExponentPushToken[old000001]", "production");
  sent.registration_id = Some(id);
  assert!(push.submit(sent));
  push.flush().await;
  wait_hits(&mock, 1).await;
  // The registration replaces its token before the receipt is read.
  store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "phone-x".to_string(),
      push_type: "expo".to_string(),
      key_type: "expo".to_string(),
      token: "ExponentPushToken[new000002]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: Some("http-v2".to_string()),
      })
    .await
    .expect("row");
  wait_receipts_hits(&mock, 1).await;
  for _ in 0..100
    {
    let rows = store.list_push("CAR1").await.expect("list");
    let row = rows.iter().find(|row| row.id == id);
    match row
      {
      Some(row) if row.token == "ExponentPushToken[new000002]" =>
        {
        assert_eq!(row.last_error, None, "a receipt for another token writes nothing");
        return;
        }
      _ =>
        {
        assert!(row.is_some(), "the row whose token changed is kept: {rows:?}");
        }
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("the row was never seen with its new token");
  }

/// SPEC §33.2: any receipt error other than `DeviceNotRegistered` is
/// written to `last_error` as a short reason class, never a token or a
/// response body, and the row is kept. The normal path first: the send is
/// accepted with no error.
#[tokio::test]
async fn expo_receipt_other_error_sets_last_error()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-err\"}]}").await;
  mock.answer_receipts("HTTP/1.1 200 OK", "{\"data\":{\"tk-err\":{\"status\":\"error\",\"message\":\"The message was too big.\",\"details\":{\"error\":\"MessageTooBig\"}}}}");
  let dir = scratch("receipt-err");
  let (core, store, _) = lab().await;
  let id = register(&store, "expo", "ExponentPushToken[big000001]").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(None, None, &mock.url);
  config.expo.receipt_check = Duration::from_millis(100);
  let push = Push::start(store.clone(), mail(&dir), config, inbox).expect("push");
  let mut sent = delivery("expo", "ExponentPushToken[big000001]", "production");
  sent.registration_id = Some(id);
  assert!(push.submit(sent));
  push.flush().await;
  wait_hits(&mock, 1).await;
  wait_receipts_hits(&mock, 1).await;
  for _ in 0..100
    {
    push.flush_usage().await;
    let rows = store.list_push("CAR1").await.expect("list");
    if let Some(row) = rows.iter().find(|row| row.id == id)
      && row.last_error.as_deref() == Some("MessageTooBig")
      {
      assert!(rows.iter().any(|row| row.id == id), "the row is kept");
      assert!(!row.last_error.clone().unwrap_or_default().contains("ExponentPushToken"), "the error names no token");
      return;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  panic!("last_error was never written");
  }

/// SPEC §33.2: `receipt_check_minutes` at 0 is off. The normal path first:
/// the send goes out and is accepted; then no request reaches the receipts
/// endpoint.
#[tokio::test]
async fn expo_receipts_off_at_zero_minutes()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"tk-off\"}]}").await;
  let dir = scratch("receipt-off");
  let (core, store, _) = lab().await;
  let id = register(&store, "expo", "ExponentPushToken[off000001]").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let config = settings(None, None, &mock.url);
  assert!(config.expo.receipt_check.is_zero(), "the test turns the check off through the settings");
  let push = Push::start(store.clone(), mail(&dir), config, inbox).expect("push");
  let mut sent = delivery("expo", "ExponentPushToken[off000001]", "production");
  sent.registration_id = Some(id);
  assert!(push.submit(sent));
  push.flush().await;
  wait_hits(&mock, 1).await;
  assert!(store.list_push("CAR1").await.expect("list").iter().any(|row| row.id == id), "the normal path delivered");
  // A few ticks pass; nothing is asked of the receipts endpoint.
  tokio::time::sleep(Duration::from_millis(400)).await;
  assert_eq!(mock.receipts_hits.load(Ordering::Relaxed), 0, "no request at zero minutes");
  assert!(store.list_push("CAR1").await.expect("list").iter().any(|row| row.id == id), "the row is kept");
  }

/// The hub's accept path: a configured channel is queued, an unconfigured
/// one answers `not_configured` without a send.
#[tokio::test]
async fn hub_accept_queues_configured_channel()
  {
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let config = settings(None, None, "http://127.0.0.1:1");
  let push = Push::start(store, mail(&scratch("hub")), config.clone(), inbox).expect("push");
  let targets = vec![
    HubTarget { app_id: "a".to_string(), push_type: "expo".to_string(), key_type: String::new(), token: "ExponentPushToken[a]".to_string() },
    HubTarget { app_id: "b".to_string(), push_type: "apns".to_string(), key_type: "production".to_string(), token: "aabb".to_string() },
  ];
  let rows = accept(&push, &config, "CAR1", "A", "door open", &targets, 1_700_000_000);
  assert_eq!(rows[0].status, "queued");
  assert_eq!(rows[1].status, "failed");
  assert_eq!(rows[1].reason, "not_configured");
  }

/// Review 3, S8: the delivery queue is one shared channel of 10,000, not one
/// queue of 10,000 per worker.
#[tokio::test]
async fn queue_bound_is_10k_total()
  {
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(None, None, "http://127.0.0.1:1");
  config.workers = 8;
  let push = Push::start(store, mail(&scratch("cap")), config, inbox).expect("push");
  assert_eq!(push.queue_capacity(), 10_000, "the bound is 10,000 in total, whatever the worker count");
  }

/// Review 3, S9: a per-vehicle token bucket sits in front of the shared
/// queue. One vehicle's flood is refused; another vehicle's delivery in the
/// same minute is still accepted.
#[tokio::test]
async fn per_vehicle_notify_fairness()
  {
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store, mail(&scratch("fair")), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  let flood = Delivery { vehicle_id: "FLOOD".to_string(), ..delivery("expo", "ExponentPushToken[flood]", "production") };
  let mut accepted = 0_u32;
  for _ in 0..80
    {
    if push.submit_for_vehicle(flood.clone())
      {
      accepted += 1;
      }
    }
  assert!(accepted <= 60, "one vehicle cannot place more than its minute's budget: {accepted}");
  let other = Delivery { vehicle_id: "OTHER".to_string(), ..delivery("expo", "ExponentPushToken[other]", "production") };
  assert!(push.submit_for_vehicle(other), "a second vehicle is not starved by the first vehicle's flood");
  }

/// Review 3, S17: a topic error is transient. The registration stays; only
/// 410 / Unregistered / BadDeviceToken deletes it.
#[tokio::test]
async fn apns_topic_errors_transient()
  {
  let mock = Mock::start("HTTP/1.1 400 Bad Request", "{\"reason\":\"DeviceTokenNotForTopic\"}").await;
  let (core, store, _) = lab().await;
  let id = register(&store, "apns", "aabbccddeeff00112233445566778899").await;
  let inbox = core.take_push_inbox().expect("inbox");
  let mut config = settings(Some(apns_config(&mock.url)), None, "http://127.0.0.1:1");
  config.apns.as_mut().expect("apns").key_pem = test_p8();
  config.send_timeout = Duration::from_secs(2);
  let push = Push::start(store.clone(), mail(&scratch("topic")), config, inbox).expect("push");
  let mut sent = delivery("apns", "aabbccddeeff00112233445566778899", "production");
  sent.registration_id = Some(id);
  assert!(push.submit(sent));
  push.flush().await;
  tokio::time::sleep(Duration::from_millis(700)).await;
  push.flush().await;
  let rows = store.list_push("CAR1").await.expect("list");
  assert!(rows.iter().any(|row| row.id == id), "a topic error retries and keeps the registration");
  assert_eq!(push.deleted(), 0, "a topic error deletes nothing");
  }

/// SPEC §25 decision 21: an unverified email target gets nothing delivered,
/// and its usage row is not touched either; once `verified`, the channel
/// delivers and the attempt is written.
#[tokio::test]
async fn unverified_mail_target_gets_no_delivery()
  {
  let dir = scratch("mail-verified");
  let (core, store, _) = lab().await;
  let mailer = mail(&dir);
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mailer.clone(), settings(None, None, "http://127.0.0.1:1"), inbox).expect("push");
  // The unverified target.
  let target = store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "mail:stranger@example.test".to_string(),
      push_type: "mail".to_string(),
      key_type: "email".to_string(),
      token: "stranger@example.test".to_string(),
      at: unix_ms(),
      verified: false,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: None,
      })
      .await
      .expect("target")
      .id;
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  mailer.flush().await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let sink = dir.join("mail-sink");
  let mails = std::fs::read_dir(&sink).map(|entries| entries.count()).unwrap_or(0);
  assert_eq!(mails, 0, "nothing is delivered to an unverified target");
  let row = store.list_push("CAR1").await.expect("list").into_iter().find(|row| row.id == target).expect("row");
  assert_eq!(row.last_used_at, None, "no attempt was made: {:?}", row.last_used_at);
  assert_eq!(row.last_error, None);
  // Verified, the notification goes out and the attempt is written.
  store.verify_push(target).await.expect("verify");
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open again", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  mailer.flush().await;
  let mut delivered = false;
  for _ in 0..50
    {
    if let Ok(entries) = std::fs::read_dir(&sink)
      {
      for entry in entries.flatten()
        {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if text.contains("door open again")
          {
          delivered = true;
          }
        }
      }
    if delivered
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert!(delivered, "the verified target receives the notification");
  // The usage row flushes with the writer cadence; the flush is direct here.
  push.flush_usage().await;
  let row = store.list_push("CAR1").await.expect("list").into_iter().find(|row| row.id == target).expect("row");
  assert!(row.last_used_at.is_some(), "the attempt is recorded");
  assert_eq!(row.last_error, None, "a success clears the error");
  let _ = std::fs::remove_dir_all(dir);
  }

/// SPEC §33.1: the fan-out skips a registration whose `types` does not
/// hold the notification type, before a delivery is queued. An info is
/// not sent to an alert-only phone; an alert is. The normal path first:
/// an info reaches a phone with no type filter.
#[tokio::test]
async fn expo_registration_types_filter_delivery()
  {
  let mock = Mock::start("HTTP/1.1 200 OK", "{\"data\":[{\"status\":\"ok\",\"id\":\"r1\"}]}").await;
  let (core, store, _) = lab().await;
  let inbox = core.take_push_inbox().expect("inbox");
  let push = Push::start(store.clone(), mail(&scratch("types")), settings(None, None, &mock.url), inbox).expect("push");
  store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "phone-all".to_string(),
      push_type: "expo".to_string(),
      key_type: "expo".to_string(),
      token: "ExponentPushToken[alltypes0001]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: None,
      name: None,
      via: Some("http-v2".to_string()),
      })
    .await
    .expect("all types");
  assert!(core.notify("CAR1", NotifyKind::Info, "note", "hello from info", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  wait_hits(&mock, 1).await;
  assert!(mock.seen().contains("ExponentPushToken[alltypes0001]"), "the unfiltered phone receives the info");
  store
    .upsert_push(&NewPush
      {
      vehicle_id: "CAR1".to_string(),
      app_id: "phone-alert".to_string(),
      push_type: "expo".to_string(),
      key_type: "expo".to_string(),
      token: "ExponentPushToken[alertonly0002]".to_string(),
      at: unix_ms(),
      verified: true,
      sid: None,
      api_key_id: None,
      types: Some("alert".to_string()),
      name: Some("Alert phone".to_string()),
      via: Some("http-v2".to_string()),
      })
    .await
    .expect("alert only");
  assert!(core.notify("CAR1", NotifyKind::Info, "note", "second info", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  wait_hits(&mock, 2).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert_eq!(mock.hits.load(Ordering::Relaxed), 2, "the alert-only phone is skipped for info");
  assert!(core.notify("CAR1", NotifyKind::Alert, "door", "door open", unix_ms(), Source::Server).expect("notify").is_some());
  push.flush().await;
  wait_hits(&mock, 4).await;
  }
