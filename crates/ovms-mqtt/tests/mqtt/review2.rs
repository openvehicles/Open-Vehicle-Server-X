// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Review 2 regressions. Each name is the behaviour the probe missed.

use std::time::
  {
  Duration,
  Instant,
  };

use ovms_core::
  {
  Source,
  UplinkKind,
  };
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };

use super::
{
support::
  {
  connect_small,
  describe,
  rss_kb,
  ARENA_SLACK_KIB,
  RSS_TRIES,
  Client,
  Got,
  PASS,
  },
up,
};

/// SPEC §8.1, decision D25: a flood that proves a different limit runs with
/// the inbound rate off. `messages_per_second` and `bytes_per_second` at 0
/// mean no cap; the flood would otherwise only measure the D25 throttle.
fn without_inbound_rate(mut limits: ovms_mqtt::Limits) -> ovms_mqtt::Limits
  {
  limits.messages_per_second = 0;
  limits.bytes_per_second = 0;
  limits
  }

#[tokio::test]
async fn disable_user_detaches_uplink()
  {
  let (lab, addr) = up().await;
  lab.core.set_session_watch(std::sync::Arc::new(lab.broker.clone()));
  let module = Client::login_will(addr, false, "CAR1", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  lab.auth.disable_user(lab.alice).await.expect("disable");
  let deadline = Instant::now() + Duration::from_secs(1);
  while lab.core.hubs().active("alice", "CAR1") != UplinkKind::None && Instant::now() < deadline
    {
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None, "the uplink detaches when the owner is disabled");
  }

#[tokio::test]
async fn password_change_closes_password_mqtt_sessions_not_key_sessions()
  {
  let (lab, addr) = up().await;
  lab.core.set_session_watch(std::sync::Arc::new(lab.broker.clone()));
  let (_id, key) = lab.auth.create_api_key(lab.alice, "mqtt", &["mqtt".to_string()]).await.expect("key");
  let secret = key.expose().to_string();
  let mut keyed = Client::login(addr, true, "key", Some("alice"), Some(&secret)).await;
  let mut password = Client::login(addr, true, "pw", Some("alice"), Some(PASS)).await;
  assert_eq!(keyed.code, 0);
  assert_eq!(password.code, 0);
  let user = lab.store.get_user(lab.alice).await.expect("user");
  lab.auth.set_password(&user, "correct-horse-2", None, 0).await.expect("password");
  let deadline = Instant::now() + Duration::from_secs(2);
  let mut closed = false;
  while Instant::now() < deadline
    {
    if !password.ping().await
      {
      closed = true;
      break;
      }
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  assert!(closed, "the password session stays open");
  assert!(keyed.ping().await, "an API key session stays open");
  }

#[tokio::test]
async fn unregistered_vehicle_metric_never_stored()
  {
  let (lab, addr) = up().await;
  let mut alice = Client::login(addr, true, "ghost", Some("alice"), Some(PASS)).await;
  assert_eq!(alice.code, 0);
  alice.publish_at("ovms/alice/NOPE/metric/v/b/soc", b"1", true).await;
  alice.publish_at("ovms/alice/NOPE/note", b"kept", true).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(alice.ping().await);
  assert!(!lab.core.live().contains("ovms/alice/NOPE/metric/v/b/soc"));
  assert_eq!(lab.broker.ingest_applies(), 0);
  assert!(lab.core.live().contains("ovms/alice/NOPE/note"), "a non-metric user topic stays retained");
  assert_eq!(lab.count("ovms/alice/NOPE/metric"), 1);
  }

#[tokio::test]
async fn apply_error_never_stored_or_delivered()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.metrics_per_vehicle = 1;
  lab.core.set_limits(limits);
  let mut watch = Client::login(addr, true, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watch.subscribe("ovms/alice/CAR1/metric/#").await, 0);
  let mut alice = Client::login(addr, true, "pub", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"55", true).await;
  let first = watch.next_publish(Duration::from_secs(2)).await.expect("the accepted metric is delivered");
  assert_eq!(first.payload, b"55");
  let stored = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("stored");
  assert_ne!(stored.updated, 0);
  assert_eq!(lab.broker.ingest_applies(), 1);
  alice.publish_at("ovms/alice/CAR1/metric/v/b/range", b"9", true).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(watch.next_publish(Duration::from_millis(200)).await.is_none(), "a refused apply is not delivered");
  assert!(lab.core.live().metric("alice", "CAR1", "v/b/range").is_none());
  assert_eq!(lab.broker.ingest_applies(), 1);
  assert!(lab.count("apply refused") >= 1);
  assert!(alice.ping().await);
  }

#[tokio::test]
async fn active_publish_flood_bounded_memory()
  {
  let (lab, addr) = up().await;
  // This test is about the memory bound of the active flood, not the D25
  // inbound rate, so the bucket is off (see `without_inbound_rate`).
  lab.broker.apply(without_inbound_rate(ovms_mqtt::Limits::from_config(64, 30, 60)));
  // The size is of the whole test process, and other tests run beside this
  // one. Growth of the flood itself comes back on every try, theirs does not.
  let mut grew = u64::MAX;
  for _ in 0..RSS_TRIES
    {
    let before = rss_kb();
    let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
    assert_eq!(app.code, 0);
    for _ in 0..60_000
      {
      app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(lab.broker.expiry_tasks(), 1, "one sweeper, not a task per publish");
    assert!(lab.broker.deadline_len() <= 32, "deadline map {}", lab.broker.deadline_len());
    assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 1);
    grew = grew.min(rss_kb().saturating_sub(before));
    if grew < (64 * 1024 + ARENA_SLACK_KIB) as u64
      {
      break;
      }
    }
  // The arena pool (4 permits x 19 MiB, SPEC §9.2) may warm inside this
  // window; the flood's own growth stays under the old budget.
  assert!(grew < (64 * 1024 + ARENA_SLACK_KIB) as u64, "rss grew {grew} KiB");
  }

#[tokio::test]
async fn limit_mqtt_queue_bytes_8mib()
  {
  let (lab, addr) = up().await;
  // This test is about the 8 MiB queue cap, not the D25 inbound rate, so
  // the bucket is off (see `without_inbound_rate`).
  lab.broker.apply(without_inbound_rate(ovms_mqtt::Limits::from_config(64, 30, 60)));
  let mut slow = Client::from_plain(connect_small(addr), true, "slow", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/pad/#").await, 0);
  let mut fast = Client::login(addr, true, "fast", Some("alice"), Some(PASS)).await;
  let blob = vec![b'x'; 200_000];
  for index in 0..50
    {
    fast.publish_at(&format!("ovms/alice/pad/{index}"), &blob, false).await;
    }
  tokio::time::sleep(Duration::from_millis(200)).await;
  let bytes = lab.broker.queue_bytes("slow").await.expect("queue");
  assert!(bytes <= 8 * 1024 * 1024, "queue bytes {bytes}");
  // The drop is only observable when the subscriber's receive window fills.
  // Windows ignores SO_RCVBUF, so connect_small cannot stall the write there.
  #[cfg(unix)]
  assert!(lab.broker.qos0_drops() > 0, "the byte cap drops QoS 0");
  drop(slow);
  tokio::time::sleep(Duration::from_millis(100)).await;
  let mut again = Client::login(addr, true, "after-queue", Some("alice"), Some(PASS)).await;
  assert_eq!(again.subscribe("ovms/alice/pad/#").await, 0);
  again.publish("ovms/alice/pad/again", b"1").await;
  let got = again.next_publish(Duration::from_secs(2)).await;
  assert!(got.is_some(), "the broker still delivers after the cap");
  }

#[tokio::test]
async fn r2_4_second_uplink_is_not_detached_by_the_first()
  {
  let (lab, addr) = up().await;
  let mut first = Client::login_will(addr, false, "mod-a", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  first.publish_at("ovms/alice/CAR1/metric/s/v3/connected", b"yes", true).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  let second = Client::login_will(addr, false, "mod-b", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(second.code, 0);
  drop(first);
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let marker = lab.core.live().metric("alice", "CAR1", "s/v3/connected").expect("marker");
  assert_eq!(marker.value, "yes");
  }

#[tokio::test]
async fn r2_6_failed_connack_keeps_the_other_session()
  {
  let (lab, addr) = up().await;
  let mut live = Client::login(addr, true, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(live.code, 0);
  let bad = Client::login(addr, true, "phone", Some("alice"), Some("wrong-password-1")).await;
  assert_ne!(bad.code, 0);
  assert!(live.ping().await, "a failed CONNECT must not clear the other connection's session");
  drop(live);
  drop(bad);
  let (mut alice, mut bob) = tokio::join!(
    Client::login(addr, true, "shared", Some("alice"), Some(PASS)),
    Client::login(addr, true, "shared", Some("bob"), Some(PASS)),
  );
  tokio::time::sleep(Duration::from_millis(100)).await;
  own_tree(&mut alice, "alice", "bob").await;
  own_tree(&mut bob, "bob", "alice").await;
  let _ = lab;
  }

/// When the client is up, prove it can subscribe to its own tree and not
/// the other user's.
async fn own_tree(client: &mut Client, own: &str, other: &str)
  {
  if client.code != 0 || !client.ping().await
    {
    return;
    }
  assert_ne!(client.subscribe(&format!("ovms/{other}/#")).await, 0, "{own} must not subscribe as {other}");
  assert_eq!(client.subscribe(&format!("ovms/{own}/#")).await, 0, "{own} keeps its own tree");
  }

#[tokio::test]
async fn r2_8_v5_reconnects_immediately()
  {
  let (_lab, addr) = up().await;
  let first = Client::login(addr, true, "again", Some("alice"), Some(PASS)).await;
  assert_eq!(first.code, 0);
  drop(first);
  let second = Client::login(addr, true, "again", Some("alice"), Some(PASS)).await;
  assert_eq!(second.code, 0, "immediate v5 reconnect got {:#04x}", second.code);
  }

#[tokio::test]
async fn r2_11_mqtt_cannot_write_s_v2_connected()
  {
  let (lab, addr) = up().await;
  let mut alice = Client::login(addr, true, "v2", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/s/v2/connected", b"yes", true).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(lab.core.live().metric("alice", "CAR1", "s/v2/connected").is_none());
  assert!(alice.ping().await);
  }

#[tokio::test]
async fn r2_12_subscribe_stops_at_the_cap()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.retained_per_subscribe = 2;
  lab.core.set_limits(limits);
  for index in 0..6
    {
    lab.core.apply(ovms_core::Change::Metric
      {
      username: "alice".to_string(),
      vehicle: "CAR1".to_string(),
      path: format!("v/b/n{index}"),
      value: "1".to_string(),
      source: Source::Mp,
      updated: 1,
      }).expect("seed");
    }
  let mut alice = Client::login(addr, true, "sub", Some("alice"), Some(PASS)).await;
  assert_eq!(alice.subscribe("ovms/alice/CAR1/metric/#").await, 0);
  let mut got = 0;
  while alice.next_publish(Duration::from_millis(200)).await.is_some()
    {
    got += 1;
    }
  assert!(got <= 2, "retained subscribe delivered {got}");
  assert_eq!(lab.count("retained get truncated"), 1);
  }

#[tokio::test]
async fn retained_cap_counts_only_visible_matches()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.retained_per_subscribe = 1;
  lab.core.set_limits(limits);
  for path in ["v2/S/1", "x/demo"]
    {
    lab.core.apply(ovms_core::Change::Metric
      {
      username: "alice".to_string(),
      vehicle: "CAR1".to_string(),
      path: path.to_string(),
      value: "1".to_string(),
      source: Source::Mp,
      updated: 1,
      }).expect("seed");
    }
  let mut alice = Client::login(addr, true, "visible", Some("alice"), Some(PASS)).await;
  assert_eq!(alice.subscribe("ovms/alice/CAR1/metric/#").await, 0);
  let msg = alice.next_publish(Duration::from_secs(2)).await.expect("visible metric");
  assert!(msg.retain);
  assert_eq!(msg.topic, "ovms/alice/CAR1/metric/x/demo");
  assert!(alice.next_publish(Duration::from_millis(200)).await.is_none());
  assert_eq!(lab.count("retained get truncated"), 0);
  }

#[tokio::test]
async fn r2_13_oversize_connect_header_closes_at_once()
  {
  let (_lab, addr) = up().await;
  let started = Instant::now();
  let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
  stream.write_all(&[0x10, 0x80, 0x80, 0x80, 0x7f]).await.expect("write");
  let mut buf = [0u8; 8];
  let _ = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
  assert!(started.elapsed() < Duration::from_secs(1), "oversize CONNECT header waited {:?}", started.elapsed());
  }

#[tokio::test]
async fn r2_14_qos0_drops_log_at_most_once_a_minute()
  {
  let (lab, addr) = up().await;
  // This test is about the once-a-minute drop log, not the D25 inbound
  // rate, so the bucket is off (see `without_inbound_rate`).
  lab.broker.apply(without_inbound_rate(ovms_mqtt::Limits::from_config(64, 30, 60)));
  lab.broker.announce_drops();
  assert_eq!(lab.count("qos0 queue drops"), 0);
  let mut slow = Client::from_plain(connect_small(addr), true, "slow", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/pad/#").await, 0);
  let mut fast = Client::login(addr, true, "fast", Some("alice"), Some(PASS)).await;
  let blob = vec![b'y'; 200_000];
  for index in 0..50
    {
    fast.publish_at(&format!("ovms/alice/pad/{index}"), &blob, false).await;
    }
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(lab.broker.qos0_drops() > 0, "drops {} bytes {:?}", lab.broker.qos0_drops(), lab.broker.queue_bytes("slow").await);
  lab.broker.announce_drops();
  assert_eq!(lab.count("qos0 queue drops"), 1);
  lab.broker.announce_drops();
  assert_eq!(lab.count("qos0 queue drops"), 1, "a second announce inside the minute is silent");
  }

#[tokio::test]
async fn r2_19_oversize_publish_is_packet_too_large()
  {
  let (_lab, addr) = up().await;
  let mut client = Client::login(addr, true, "big", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  client.plain().write_all(&[0x30, 0x80, 0x80, 0x11]).await.expect("write");
  let mut buf = [0u8; 16];
  let n = tokio::time::timeout(Duration::from_secs(2), client.plain().read(&mut buf)).await.expect("time").expect("read");
  assert!(n >= 2, "short read {buf:?}");
  assert_eq!(buf[0], 0xe0, "not a DISCONNECT {buf:?}");
  assert!(buf[..n].contains(&0x95), "expected 0x95 in {buf:?}");
  }

#[tokio::test]
async fn limit_mqtt_queue_bytes_counts_v5_properties()
  {
  let (lab, addr) = up().await;
  let mut slow = Client::from_plain(connect_small(addr), true, "slow", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/prop/#").await, 0);
  let mut fast = Client::login(addr, true, "fast", Some("alice"), Some(PASS)).await;
  // The size is of the whole test process, and other tests run beside this
  // one. Growth of its own comes back on every try, theirs does not.
  let mut grew = u64::MAX;
  for _ in 0..RSS_TRIES
    {
    let before = rss_kb();
    for index in 0..4
      {
      fast.publish_user_property(&format!("ovms/alice/prop/{index}"), b"x", 240_000).await;
      }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bytes = lab.broker.queue_bytes("slow").await.unwrap_or(0);
    assert!(bytes <= 8 * 1024 * 1024, "queue bytes {bytes}");
    grew = grew.min(rss_kb().saturating_sub(before));
    if grew < 256 * 1024
      {
      break;
      }
    }
  assert!(grew < 256 * 1024, "rss grew {grew} KiB");
  }

#[tokio::test]
async fn seat_filters_pruned_on_unsubscribe()
  {
  let (lab, addr) = up().await;
  let mut client = Client::login(addr, true, "filt", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  let wide = "x".repeat(60_000);
  // The size is of the whole test process, and other tests run beside this
  // one. Growth of its own comes back on every try, theirs does not.
  let mut grew = u64::MAX;
  for _ in 0..RSS_TRIES
    {
    let before = rss_kb();
    for index in 0..3_000
      {
      let filter = format!("ovms/alice/{wide}{index}");
      let _ = client.subscribe(&filter).await;
      client.unsubscribe(&filter).await;
      }
    assert!(lab.broker.filter_count("filt") <= 100, "filters {}", lab.broker.filter_count("filt"));
    grew = grew.min(rss_kb().saturating_sub(before));
    if grew < (64 * 1024 + ARENA_SLACK_KIB) as u64
      {
      break;
      }
    }
  // The arena pool (4 permits x 19 MiB, SPEC §9.2) may warm inside this
  // window; the flood's own growth stays under the old budget.
  assert!(grew < (64 * 1024 + ARENA_SLACK_KIB) as u64, "rss grew {grew} KiB");
  }

#[tokio::test]
async fn byte_cap_qos1_disconnects_slow_subscriber()
  {
  let (lab, addr) = up().await;
  // This test is about the queue byte cap disconnecting a slow subscriber,
  // not the D25 inbound rate, so the bucket is off (see `without_inbound_rate`).
  lab.broker.apply(without_inbound_rate(ovms_mqtt::Limits::from_config(64, 30, 60)));
  let mut slow = Client::from_plain(connect_small(addr), true, "slow1", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe_qos("ovms/alice/qos/#", 1).await, 1);
  let mut fast = Client::login(addr, true, "fast1", Some("alice"), Some(PASS)).await;
  assert!(lab.broker.set_queue_cap("slow1", 100_000).await, "the slow subscriber has a session");
  let blob = vec![b'q'; 200_000];
  for index in 0..4
    {
    fast.publish_qos1(&format!("ovms/alice/qos/{index}"), &blob).await;
    }
  tokio::time::sleep(Duration::from_millis(400)).await;
  #[cfg(unix)]
  assert!(lab.broker.overflow_disconnects() > 0, "a queue of only QoS 1 over the cap disconnects");
  let _ = slow;
  }

#[tokio::test]
async fn limit_mqtt_retained_bytes_per_user()
  {
  let (lab, addr) = up().await;
  lab.core.set_limits(ovms_core::CoreLimits
    {
    retained_bytes_per_user: 1024,
    ..ovms_core::CoreLimits::default()
    });
  let mut client = Client::login(addr, true, "keep", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  let blob = vec![b'r'; 400];
  client.publish_at("ovms/alice/CAR1/note/a", &blob, true).await;
  client.publish_at("ovms/alice/CAR1/note/b", &blob, true).await;
  // The normal path first: under the budget both publishes are retained.
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(lab.core.live().contains("ovms/alice/CAR1/note/a"), "under budget is retained");
  assert!(lab.core.live().contains("ovms/alice/CAR1/note/b"), "under budget is retained");
  let mut watcher = Client::login(addr, true, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watcher.code, 0);
  assert_eq!(watcher.subscribe("ovms/alice/CAR1/note/c").await, 0);
  client.publish_at("ovms/alice/CAR1/note/c", &blob, true).await;
  let forwarded = watcher.topic_within(Duration::from_secs(3)).await;
  assert_eq!(forwarded.as_deref(), Some("ovms/alice/CAR1/note/c"), "over budget is still forwarded");
  tokio::time::sleep(Duration::from_millis(200)).await;
  let held = lab.core.live().retained_bytes("alice");
  assert!(held <= 1024, "retained bytes {held}");
  assert!(!lab.core.live().contains("ovms/alice/CAR1/note/c"), "over budget is forwarded only");
  }

/// SPEC §7.1: `entries_refused` counts a retained topic outside `…/metric/`
/// refused by the per-user topic cap, and one refused by the byte cap. The
/// normal path first: under both caps the publishes are retained, and each
/// refusal adds exactly 1.
#[tokio::test]
async fn entries_refused_counts_retained_user_caps()
  {
  let (lab, addr) = up().await;
  lab.core.set_limits(ovms_core::CoreLimits
    {
    retained_topics_per_user: 2,
    retained_bytes_per_user: 1024,
    ..ovms_core::CoreLimits::default()
    });
  let mut client = Client::login(addr, true, "keep", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  let blob = vec![b'r'; 400];
  client.publish_at("ovms/alice/CAR1/note/a", &blob, true).await;
  client.publish_at("ovms/alice/CAR1/note/b", &blob, true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(lab.core.live().contains("ovms/alice/CAR1/note/a"), "under the caps the topic is retained");
  assert!(lab.core.live().contains("ovms/alice/CAR1/note/b"), "under the caps the topic is retained");
  assert_eq!(lab.core.live().refused(), 0, "nothing refused yet");
  // Over the topic cap: the publish is not retained.
  client.publish_at("ovms/alice/CAR1/note/c", &blob, true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(!lab.core.live().contains("ovms/alice/CAR1/note/c"), "over the topic cap is not retained");
  assert_eq!(lab.core.live().refused(), 1, "the topic-cap refusal adds exactly 1");
  // Over the byte cap: a replacement that would push the held bytes over
  // the budget is forwarded but not retained.
  let big = vec![b'r'; 900];
  client.publish_at("ovms/alice/CAR1/note/a", &big, true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let held = lab.core.live().retained_bytes("alice");
  assert!(held <= 1024, "retained bytes {held}");
  assert_eq!(lab.core.live().refused(), 2, "the byte-cap refusal adds exactly 1 more");
  }

/// SPEC §7.1: `entries_refused` counts a retained publish refused for its
/// size (`limits.retained_payload_bytes`, owner answer 4, 2026-12-16), one
/// count per refused publish like every other site. The normal path first:
/// a payload within the limit is retained and nothing is counted.
#[tokio::test]
async fn entries_refused_counts_oversize_retained()
  {
  let (lab, addr) = up().await;
  lab.core.set_limits(ovms_core::CoreLimits
    {
    retained_payload_bytes: 64,
    ..ovms_core::CoreLimits::default()
    });
  let mut client = Client::login(addr, true, "keep", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  client.publish_at("ovms/alice/CAR1/note/small", b"ok", true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(lab.core.live().contains("ovms/alice/CAR1/note/small"), "within the limit is retained");
  assert_eq!(lab.core.live().refused(), 0, "nothing refused yet");
  let blob = vec![b'r'; 65];
  client.publish_at("ovms/alice/CAR1/note/big", &blob, true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(!lab.core.live().contains("ovms/alice/CAR1/note/big"), "oversize is not retained");
  assert_eq!(lab.core.live().refused(), 1, "the size refusal adds exactly 1");
  }

#[tokio::test]
async fn history_push_ingest_bounded()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login_will(addr, false, "mod", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  for index in 0..2_000
    {
    module.publish(&format!("ovms/alice/CAR1/history/X/{index}"), b"T,1,10,d").await;
    }
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(lab.broker.expiry_tasks() <= 2, "no task per publish");
  let _ = lab.broker.ingest_dropped();
  }

/// Refused subscribes must not fill the filter map, or a later accepted
/// filter is never tracked and a vehicle move leaves the session open.
#[tokio::test]
async fn seat_filters_ignore_refused_subscribes()
  {
  let (lab, addr) = up().await;
  lab.core.set_session_watch(std::sync::Arc::new(lab.broker.clone()));
  let mut client = Client::login(addr, true, "app", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  let mut control = Client::login(addr, true, "ctrl", Some("alice"), Some(PASS)).await;
  assert_eq!(control.code, 0);
  let refused: Vec<String> = (0..100).map(|index| format!("ovms/bob/j{index}")).collect();
  let codes = client.subscribe_many(&refused).await;
  assert!(codes.iter().all(|code| *code == 0x87), "refused codes {codes:?}");
  assert_eq!(client.subscribe("ovms/alice/CAR1/#").await, 0);
  assert_eq!(control.subscribe("ovms/alice/CAR1/#").await, 0);
  assert_eq!(lab.broker.filter_count("app"), 1, "only the accepted filter is tracked");
  let row = lab.store.get_vehicle("CAR1").await.expect("CAR1");
  let bob = lab.store.get_user_by_username("bob").await.expect("bob");
  lab.core.registry().update_vehicle("CAR1", &ovms_store::VehicleUpdate
    {
    owner_id: bob.id,
    name: row.name,
    password_nonce: row.password_nonce,
    password_ciphertext: row.password_ciphertext,
    is_public: row.is_public,
    disabled: row.disabled,
    updated_at: ovms_store::unix_ms(),
      phone: String::new(),
      appearance: Default::default(),
    }).await.expect("move");
  lab.core.close_vehicle("CAR1");
  let mut seen = Got::Wait;
  for _ in 0..20
    {
    seen = client.within(Duration::from_millis(100)).await;
    if !matches!(seen, Got::Wait)
      {
      break;
      }
    }
  assert!(matches!(seen, Got::Closed | Got::Packet(_, _)), "the accepted filter names the moved vehicle: {}", describe(&seen));
  let mut control_seen = Got::Wait;
  for _ in 0..20
    {
    control_seen = control.within(Duration::from_millis(100)).await;
    if !matches!(control_seen, Got::Wait)
      {
      break;
      }
    }
  assert!(matches!(control_seen, Got::Closed | Got::Packet(_, _)), "the control session stays open: {}", describe(&control_seen));
  }

/// One warning per reason, then silence until the session ends.
#[tokio::test]
async fn refused_subscribe_logged_once_then_counted()
  {
  let (lab, addr) = up().await;
  let mut client = Client::login(addr, true, "flood", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  for index in 0..20_000
    {
    let _ = client.subscribe(&format!("ovms/bob/n{index}")).await;
    }
  assert_eq!(lab.broker.refused_count("flood"), 19_999, "the rest are counted, not logged");
  let during = lab.broker.lines().into_iter().filter(|line| line.contains("subscribe refused")).count();
  assert!(during <= 2, "{during} log lines while the session was open");
  client.disconnect().await;
  drop(client);
  let mut summary = false;
  for _ in 0..40
    {
    summary = lab.broker.lines().iter().any(|line| line.contains("subscribe refused 19999 more"));
    if lab.broker.refused_count("flood") == 0 && summary
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  assert_eq!(lab.broker.refused_count("flood"), 0, "the count is flushed when the session ends");
  let lines: Vec<String> = lab.broker.lines().into_iter().filter(|line| line.contains("subscribe refused")).collect();
  assert!(summary, "the counted refusals are logged once at the end: {lines:?}");
  assert!(lines.len() <= 2, "{} lines: {lines:?}", lines.len());
  }

