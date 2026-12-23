// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

use std::sync::Arc;
use std::time::Duration;

use ovms_core::
  {
  Change,
  Interface,
  ModuleUplink,
  Outbound,
  PeerRole,
  Source,
  UplinkKind,
  APPS_PER_VEHICLE,
  };
use ovms_mqtt::Limits;

use super::
  {
  support::
    {
    Client,
    PASS,
    },
  up,
  };

const WILL: &str = "ovms/alice/CAR1/metric/s/v3/connected";

/// A no-op uplink link, for driving the kernel's outbound path directly.
struct Quiet;

impl ModuleUplink for Quiet
  {
  /// Command delivery is ignored; these tests never send one.
  fn deliver(&self, _command: &Outbound) {}
  }

/// A metric change for alice's vehicle, at a fixed timestamp.
fn metric(vehicle: &str, path: &str, value: &str, source: Source) -> Change
  {
  Change::Metric
    {
    username: "alice".to_string(),
    vehicle: vehicle.to_string(),
    path: path.to_string(),
    value: value.to_string(),
    source,
    updated: 1,
    }
  }

/// Wait up to 2 s for a condition to become true.
async fn settle(mut pred: impl FnMut() -> bool)
  {
  for _ in 0..40
    {
    if pred()
      {
      return;
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }

#[tokio::test]
async fn event_topics_not_retained()
  {
  let (lab, addr) = up().await;
  let mut watch = Client::login(addr, false, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watch.subscribe("ovms/alice/#").await, 0);
  let mut module = Client::login(addr, false, "mod", Some("alice"), Some(PASS)).await;
  module.publish_at("ovms/alice/CAR1/event", b"door.open", true).await;
  module.publish_at("ovms/alice/CAR1/event/vehicle/on", b"", true).await;
  let mut saw = 0;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while saw < 2 && tokio::time::Instant::now() < deadline
    {
    let Some(msg) = watch.next_publish(Duration::from_millis(400)).await
    else
      {
      break;
      };
    if msg.topic.contains("/event")
      {
      assert!(!msg.retain, "{}", msg.topic);
      saw += 1;
      }
    }
  assert_eq!(saw, 2);
  assert!(!lab.core.live().contains("ovms/alice/CAR1/event"));
  assert!(!lab.core.live().contains("ovms/alice/CAR1/event/vehicle/on"));
  let mut later = Client::login(addr, true, "later", Some("alice"), Some(PASS)).await;
  assert_eq!(later.subscribe("ovms/alice/CAR1/event").await, 0);
  assert_eq!(later.subscribe("ovms/alice/CAR1/event/#").await, 0);
  assert!(later.next_publish(Duration::from_millis(300)).await.is_none());
  }

#[tokio::test]
async fn uplink_detected_by_will_topic()
  {
  let (lab, addr) = up().await;
  let module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  assert_eq!(module.code, 0);
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let link = lab.core.hubs().presence("alice", "CAR1").mqtt.expect("link");
  assert!(link.peer.is_some());
  assert!(link.connected_at > 0);
  }

#[tokio::test]
async fn app_session_is_not_uplink()
  {
  let (lab, addr) = up().await;
  let plain = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(plain.code, 0);
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None);
  let other = Client::login_will(addr, true, "phone2", "alice", PASS, "ovms/alice/CAR1/metric/v/b/soc", "1").await;
  assert_eq!(other.code, 0);
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None);
  assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 0);
  }

#[tokio::test]
async fn will_from_other_users_vehicle_never_uplink()
  {
  let (lab, addr) = up().await;
  for v5 in [false, true]
    {
    let client = Client::login_will(addr, v5, &format!("nope{v5}"), "alice", PASS, "ovms/bob/CAR2/metric/s/v3/connected", "no").await;
    assert_ne!(client.code, 0, "v5={v5}");
    assert_eq!(lab.core.hubs().active("bob", "CAR2"), UplinkKind::None);
    }
  }

#[tokio::test]
async fn unclean_loss_publishes_will_and_goes_offline()
  {
  let (lab, addr) = up().await;
  let mut watch = Client::login(addr, false, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watch.subscribe(WILL).await, 0);
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  module.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"40", true).await;
  drop(module);
  let mut saw = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  while tokio::time::Instant::now() < deadline
    {
    if let Some(msg) = watch.next_publish(Duration::from_millis(200)).await
      && msg.payload == b"no"
      {
      saw = true;
      break;
      }
    }
  assert!(saw, "will payload no");
  settle(|| lab.core.hubs().active("alice", "CAR1") == UplinkKind::None).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None);
  let soc = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("soc");
  assert!(soc.stale);
  }

#[tokio::test]
async fn keepalive_timeout_writes_s_v3_connected_no()
  {
  let mut limits = Limits::from_config(64, 30, 60);
  limits.min_keepalive = 1;
  let lab = super::support::Lab::open_both(super::support::wide(), limits).await;
  let addr = lab.listen().await;
  let _module = Client::login_will_keep(addr, true, "CAR1", "alice", PASS, WILL, "no", 1).await;
  assert_eq!(_module.code, 0);
  tokio::time::sleep(Duration::from_secs(6)).await;
  settle(|| lab.core.hubs().active("alice", "CAR1") == UplinkKind::None).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None);
  let mut watch = Client::login(addr, false, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watch.subscribe(WILL).await, 0);
  let marker = lab.core.live().metric("alice", "CAR1", "s/v3/connected").expect("server marker");
  assert_eq!(marker.value, "no");
  assert_eq!(marker.source, Source::Server, "keepalive writes no as the server, not the module will");
  let msg = watch.next_publish(Duration::from_secs(2)).await.expect("retained no");
  assert_eq!(msg.payload, b"no");
  assert!(msg.retain);
  }

#[tokio::test]
async fn clean_disconnect_goes_offline()
  {
  let (lab, addr) = up().await;
  let mut watch = Client::login(addr, false, "watch", Some("alice"), Some(PASS)).await;
  assert_eq!(watch.subscribe(WILL).await, 0);
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  module.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"40", false).await;
  module.publish_at(WILL, b"yes", true).await;
  let _ = watch.next_publish(Duration::from_secs(1)).await;
  module.disconnect().await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  drop(module);
  settle(|| lab.core.hubs().active("alice", "CAR1") == UplinkKind::None).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::None);
  let soc = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("soc");
  assert!(soc.stale);
  if let Some(msg) = watch.next_publish(Duration::from_millis(300)).await
    {
    assert_ne!(msg.payload, b"no", "a clean disconnect does not publish the will");
    }
  }

#[tokio::test]
async fn uplink_takeover_by_same_module_no_flap()
  {
  let (lab, addr) = up().await;
  let mut first = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  first.publish_at(WILL, b"yes", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let second = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  assert_eq!(second.code, 0);
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let marker = lab.core.live().metric("alice", "CAR1", "s/v3/connected").expect("marker");
  assert_eq!(marker.value, "yes");
  }

#[tokio::test]
async fn app_active_counts_in_z_and_connection()
  {
  let (lab, addr) = up().await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
  settle(|| lab.core.app_peer_count("alice", "CAR1") == 1).await;
  assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 1);
  let peers = lab.core.hubs().peers("alice", "CAR1");
  assert!(peers.iter().any(|peer| peer.interface == Interface::Mqtt && peer.role == PeerRole::App));
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 1, "a refresh is the same peer");
  }

#[tokio::test]
async fn app_active_expires_after_120s()
  {
  let (lab, addr) = up().await;
  lab.broker.set_peer_ttl(Duration::from_millis(200));
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
  settle(|| lab.core.app_peer_count("alice", "CAR1") == 1).await;
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 0);
  }

#[tokio::test]
async fn app_session_end_removes_its_peers()
  {
  let (lab, addr) = up().await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"0", false).await;
  settle(|| lab.core.app_peer_count("alice", "CAR1") == 0).await;
  app.publish_at("ovms/alice/CAR1/client/dash/active", b"1", false).await;
  settle(|| lab.core.app_peer_count("alice", "CAR1") == 1).await;
  drop(app);
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert_eq!(lab.core.app_peer_count("alice", "CAR1"), 0);
  }

#[tokio::test]
async fn server_active_published_while_non_mqtt_peer()
  {
  let (lab, addr) = up().await;
  lab.broker.set_active_every(Duration::from_millis(250));
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  assert_eq!(module.subscribe("ovms/alice/CAR1/client/#").await, 0);
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  app.publish_at("ovms/alice/CAR1/client/phone/active", b"1", false).await;
  let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = module.next_publish(Duration::from_millis(200)).await
    else
      {
      break;
      };
    assert!(!msg.topic.contains("ovms-server-x"), "mqtt peers do not raise server active: {}", msg.topic);
    }
  let id = lab.core.add_peer("alice", "CAR1", Interface::Mp, PeerRole::App, "10.0.0.8", 1);
  assert_ne!(id, 0);
  let mut saw_one = false;
  let mut saw_star = false;
  let mut refresh = 0;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline && !(saw_one && saw_star && refresh >= 1)
    {
    let Some(msg) = module.next_publish(Duration::from_millis(400)).await
    else
      {
      continue;
      };
    if msg.topic.ends_with("/client/ovms-server-x/active") && msg.payload == b"1"
      {
      if saw_one
        {
        refresh += 1;
        }
      saw_one = true;
      assert!(!msg.retain);
      }
    if msg.topic.ends_with("/request/metric") && msg.payload == b"*"
      {
      saw_star = true;
      assert!(!msg.retain);
      }
    }
  assert!(saw_one && saw_star && refresh >= 1, "one={saw_one} star={saw_star} refresh={refresh}");
  lab.core.remove_peer("alice", "CAR1", id);
  let mut saw_zero = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = module.next_publish(Duration::from_millis(400)).await
    else
      {
      continue;
      };
    if msg.topic.ends_with("/client/ovms-server-x/active") && msg.payload == b"0"
      {
      saw_zero = true;
      break;
      }
    }
  assert!(saw_zero);
  }

#[tokio::test]
async fn server_active_not_reingested()
  {
  let (lab, addr) = up().await;
  let _module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  let before = lab.broker.ingest_applies();
  let id = lab.core.add_peer("alice", "CAR1", Interface::WsV2, PeerRole::App, "10.0.0.9", 1);
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert_eq!(lab.broker.ingest_applies(), before);
  let peers = lab.core.hubs().peers("alice", "CAR1");
  assert_eq!(peers.len(), 1);
  assert!(peers.iter().all(|peer| peer.interface == Interface::WsV2));
  lab.core.remove_peer("alice", "CAR1", id);
  }

#[tokio::test]
async fn dual_uplink_mp_metrics_ignored_while_mqtt_up()
  {
  let (lab, addr) = up().await;
  let _module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  lab.core.apply(metric("CAR1", "v/b/soc", "40", Source::Mqtt)).expect("seed");
  lab.core.attach_uplink("CAR1", UplinkKind::Mp, Some("10.0.0.2".to_string()), 1, Arc::new(Quiet));
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  lab.core.apply(metric("CAR1", "v/b/soc", "99", Source::Mp)).expect("ignored");
  assert_eq!(lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("soc").value, "40");
  assert!(lab.core.hubs().mp_ignored("alice", "CAR1") >= 1);
  lab.core.apply(metric("CAR1", "v/b/soc", "98", Source::Mp)).expect("ignored again");
  assert_eq!(lab.core.hubs().mp_ignored("alice", "CAR1"), 2);
  }

#[tokio::test]
async fn dual_uplink_mp_takes_over_when_mqtt_drops()
  {
  let (lab, addr) = up().await;
  let module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  lab.core.attach_uplink("CAR1", UplinkKind::Mp, Some("10.0.0.2".to_string()), 1, Arc::new(Quiet));
  lab.core.apply(metric("CAR1", "v/b/soc", "99", Source::Mp)).expect("ignored");
  drop(module);
  settle(|| lab.core.hubs().active("alice", "CAR1") == UplinkKind::Mp).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mp);
  let v2 = lab.core.live().metric("alice", "CAR1", "s/v2/connected").expect("v2");
  assert_eq!(v2.value, "yes");
  lab.core.apply(metric("CAR1", "v/b/soc", "11", Source::Mp)).expect("applies");
  assert_eq!(lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("soc").value, "11");
  }

#[tokio::test]
async fn dual_uplink_mqtt_takes_over_from_mp()
  {
  let (lab, addr) = up().await;
  lab.core.attach_uplink("CAR1", UplinkKind::Mp, Some("10.0.0.2".to_string()), 1, Arc::new(Quiet));
  lab.core.apply(metric("CAR1", "v/b/soc", "10", Source::Mp)).expect("mp");
  assert_eq!(lab.core.live().metric("alice", "CAR1", "s/v2/connected").expect("v2").value, "yes");
  let _module = Client::login_will(addr, true, "CAR1", "alice", PASS, WILL, "no").await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  assert_eq!(lab.core.live().metric("alice", "CAR1", "s/v2/connected").expect("v2").value, "no");
  lab.core.apply(metric("CAR1", "v/b/soc", "99", Source::Mp)).expect("ignored");
  assert_eq!(lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("soc").value, "10");
  }

#[tokio::test]
async fn app_cannot_publish_s_v3_connected()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, WILL, "no").await;
  module.publish_at(WILL, b"yes", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let mut app = Client::login(addr, true, "phone", Some("alice"), Some(PASS)).await;
  let before = lab.count("connected marker");
  app.publish_at(WILL, b"no", true).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(lab.core.live().metric("alice", "CAR1", "s/v3/connected").expect("marker").value, "yes");
  assert_eq!(lab.count("connected marker") - before, 1);
  assert!(app.ping().await);
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  }

#[tokio::test]
async fn limit_mqtt_app_peers_32()
  {
  let (lab, addr) = up().await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  for index in 0..10_000
    {
    let topic = format!("ovms/alice/CAR1/client/c{index}/active");
    app.publish_at(&topic, b"1", false).await;
    }
  settle(|| lab.core.app_peer_count("alice", "CAR1") as usize == APPS_PER_VEHICLE).await;
  assert_eq!(lab.core.app_peer_count("alice", "CAR1") as usize, APPS_PER_VEHICLE);
  assert_eq!(APPS_PER_VEHICLE, 32);
  assert_eq!(lab.count("app peers dropped"), 1);
  assert!(lab.broker.deadline_len() <= APPS_PER_VEHICLE, "expiry map {}", lab.broker.deadline_len());
  assert_eq!(lab.broker.expiry_tasks(), 1);
  }
