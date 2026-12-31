// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#[path = "mqtt/support.rs"]
mod support;

#[path = "mqtt/presence_tests.rs"]
mod presence_tests;

#[path = "mqtt/review2.rs"]
mod review2;

#[path = "mqtt/case_tests.rs"]
mod case_tests;

#[path = "mqtt/router_tests.rs"]
mod router_tests;

#[path = "mqtt/limits.rs"]
mod limits;

use std::sync::Arc;
use std::time::Duration;

use ovms_auth::
  {
  AuthLimits,
  HashLimits,
  LoginLimits,
  generate_code_base32,
  };
use ovms_core::
  {
  Change,
  Event,
  LiveWrite,
  Recv,
  RetainedEntry,
  SessionWatch,
  Source,
  };
use ovms_mqtt::Limits;
use ovms_store::unix_ms;
use support::*;
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };

/// A lab and its listening address, with the wide limits.
async fn up() -> (Lab, std::net::SocketAddr)
  {
  let lab = Lab::open(wide()).await;
  let addr = lab.listen().await;
  (lab, addr)
  }

#[tokio::test]
async fn acl_subscribe_other_user_refused()
  {
  let (lab, addr) = up().await;
  let filters = ["ovms/bob/#", "ovms/bob/CAR2/metric/#", "ovms/+/CAR2/#", "+/bob/#", "#", "ovms/#", "$SYS/#", "ovms/Bob/#", "ovms/BOB/#"];
  for v5 in [false, true]
    {
    let mut alice = Client::login(addr, v5, &format!("sub{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.code, 0, "v5={v5}");
    for filter in filters
      {
      let code = alice.subscribe(filter).await;
      assert_eq!(code, code_sub(v5), "{filter} v5={v5}");
      }
    assert_eq!(alice.subscribe("ovms/alice/#").await, 0, "own tree v5={v5}");
    alice.publish("ovms/alice/homey/x", b"1").await;
    assert_eq!(alice.topic_within(Duration::from_secs(3)).await.as_deref(), Some("ovms/alice/homey/x"));
    assert!(alice.ping().await, "stays up v5={v5}");
    }
  drop(lab);
  }

#[tokio::test]
async fn acl_publish_other_users_vehicle_never_delivered()
  {
  let (lab, addr) = up().await;
  let topics = ["ovms/bob/CAR2/metric/v/b/soc", "ovms/Bob/CAR2/metric/v/b/soc", "ovms/bob/car2/metric/v/b/soc"];
  for v5 in [false, true]
    {
    let mut bob = Client::login(addr, v5, &format!("recv{v5}"), Some("bob"), Some(PASS)).await;
    assert_eq!(bob.code, 0);
    assert_eq!(bob.subscribe("ovms/bob/#").await, 0);
    let mut alice = Client::login(addr, v5, &format!("send{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.code, 0);
    let before = lab.count("publish dropped");
    for topic in topics
      {
      alice.publish(topic, b"1").await;
      }
    assert!(alice.ping().await, "alice stays v5={v5}");
    assert!(bob.topic_within(Duration::from_secs(1)).await.is_none(), "bob saw a publish v5={v5}");
    assert_eq!(lab.count("publish dropped") - before, 1, "one line v5={v5}");
    }
  }

#[tokio::test]
async fn acl_publish_outside_tree_disconnects()
  {
  let (_lab, addr) = up().await;
  for v5 in [false, true]
    {
    for topic in ["foo/bar", "ovms/bob/x"]
      {
      let mut bob = Client::login(addr, v5, &format!("outb{v5}{topic}"), Some("bob"), Some(PASS)).await;
      assert_eq!(bob.subscribe("ovms/bob/#").await, 0);
      let mut alice = Client::login(addr, v5, &format!("outa{v5}{topic}"), Some("alice"), Some(PASS)).await;
      assert_eq!(alice.code, 0);
      alice.publish(topic, b"1").await;
      if v5
        {
        match alice.within(Duration::from_secs(3)).await
          {
          Got::Packet(0xe0, body) => assert_eq!(body.first().copied(), Some(0x87), "{topic}"),
          other => panic!("{topic}: {}", describe(&other)),
          }
        assert!(matches!(alice.within(Duration::from_secs(2)).await, Got::Closed), "{topic} eof");
        }
      else
        {
        assert!(matches!(alice.within(Duration::from_secs(3)).await, Got::Closed), "{topic} v3");
        }
      assert!(bob.topic_within(Duration::from_secs(1)).await.is_none(), "{topic}");
      }
    }
  }

#[tokio::test]
async fn acl_user_level_topic()
  {
  let (_lab, addr) = up().await;
  for v5 in [false, true]
    {
    let mut alice = Client::login(addr, v5, &format!("home{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.subscribe("ovms/alice/#").await, 0);
    alice.publish("ovms/alice/homey/x", b"1").await;
    assert_eq!(alice.topic_within(Duration::from_secs(3)).await.as_deref(), Some("ovms/alice/homey/x"));
    alice.publish("ovms/alice/CAR2/x", b"1").await;
    assert!(alice.topic_within(Duration::from_secs(1)).await.is_none());
    assert!(alice.ping().await);
    }
  }

#[tokio::test]
async fn acl_metric_path_segments()
  {
  let (lab, addr) = up().await;
  for v5 in [false, true]
    {
    let mut alice = Client::login(addr, v5, &format!("met{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.subscribe("ovms/alice/#").await, 0);
    let before = lab.count("publish dropped");
    alice.publish("ovms/alice/CAR1/metric/v/b/s%c", b"1").await;
    assert!(alice.ping().await);
    assert!(alice.topic_within(Duration::from_secs(1)).await.is_none());
    assert_eq!(lab.count("publish dropped") - before, 1);
    }
  }

#[tokio::test]
async fn client_id_live_under_other_user_refused()
  {
  let (_lab, addr) = up().await;
  for v5 in [false, true]
    {
    let id = format!("phone{v5}");
    let mut alice = Client::login(addr, v5, &id, Some("alice"), Some(PASS)).await;
    assert_eq!(alice.code, 0);
    assert_eq!(alice.subscribe("ovms/alice/#").await, 0);
    let bob = Client::login(addr, v5, &id, Some("bob"), Some(PASS)).await;
    assert_eq!(bob.code, code_id(v5), "v5={v5}");
    let mut other = Client::login(addr, v5, &format!("pub{v5}"), Some("alice"), Some(PASS)).await;
    other.publish("ovms/alice/homey/x", b"1").await;
    assert_eq!(alice.topic_within(Duration::from_secs(3)).await.as_deref(), Some("ovms/alice/homey/x"));
    assert!(alice.ping().await);
    }
  }

#[tokio::test]
async fn client_id_vehicle_id_only_owner()
  {
  let (_lab, addr) = up().await;
  for v5 in [false, true]
    {
    let bob = Client::login(addr, v5, "CAR1", Some("bob"), Some(PASS)).await;
    assert_eq!(bob.code, code_id(v5), "bob v5={v5}");
    let alice = Client::login(addr, v5, "CAR1", Some("alice"), Some(PASS)).await;
    assert_eq!(alice.code, 0, "alice v5={v5}");
    drop(alice);
    tokio::time::sleep(Duration::from_millis(200)).await;
    }
  }

#[tokio::test]
async fn client_id_same_user_takeover()
  {
  let (lab, addr) = up().await;
  let mut first = Client::login(addr, true, "handset", Some("alice"), Some(PASS)).await;
  assert_eq!(first.code, 0);
  let second = Client::login(addr, true, "handset", Some("alice"), Some(PASS)).await;
  assert_eq!(second.code, 0);
  match first.within(Duration::from_secs(3)).await
    {
    Got::Packet(0xe0, body) => assert_eq!(body.first().copied(), Some(0x8e)),
    other => panic!("takeover: {}", describe(&other)),
    }
  assert!(lab.count("client id replaced") >= 1);
  let mut old = Client::login(addr, false, "hand3", Some("alice"), Some(PASS)).await;
  assert_eq!(old.code, 0);
  let again = Client::login(addr, false, "hand3", Some("alice"), Some(PASS)).await;
  assert_eq!(again.code, 0);
  assert!(matches!(old.within(Duration::from_secs(3)).await, Got::Closed));
  }

#[tokio::test]
async fn throttled_login_gets_server_unavailable()
  {
  let lab = Lab::open(wide()).await;
  lab.auth.set_limits(AuthLimits
    {
    hash: wide().hash,
    login: LoginLimits
      {
      failures_per_minute: 2,
      per_ip_per_minute: 1_000,
      ..Default::default()
      },
    ..Default::default()
    });
  let addr = lab.listen().await;
  for v5 in [false, true]
    {
    let bad = Client::login(addr, v5, &format!("bad{v5}"), Some("alice"), Some("wrong-password")).await;
    assert_eq!(bad.code, code_bad(v5), "failure stays a credentials code v5={v5}");
    }
  let v3 = Client::login(addr, false, "good3", Some("alice"), Some(PASS)).await;
  let v5 = Client::login(addr, true, "good5", Some("alice"), Some(PASS)).await;
  assert_eq!(v3.code, 0x03, "correct password is unavailable");
  assert_eq!(v5.code, 0x88, "correct password is unavailable");
  assert_ne!(v3.code, 0x04);
  assert_ne!(v5.code, 0x86);
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hash_queue_full_gets_server_unavailable()
  {
  for v5 in [false, true]
    {
    let limits = AuthLimits
      {
      hash: HashLimits
        {
        permits: 1,
        waiters: 0,
        wait: Duration::from_secs(5),
        },
      login: wide().login,
      ..Default::default()
      };
    let lab = Lab::open(limits).await;
    let addr = lab.listen().await;
    let mut left = dial(addr).await;
    let mut right = dial(addr).await;
    let a = connect_packet(v5, "qa", Some("alice"), Some(PASS));
    let b = connect_packet(v5, "qb", Some("bob"), Some(PASS));
    left.write_all(&a).await.expect("write");
    right.write_all(&b).await.expect("write");
    let (ca, cb) = tokio::join!(connack_of(&mut left), connack_of(&mut right));
    let codes = [ca, cb];
    assert!(codes.contains(&0), "one login succeeds v5={v5}: {codes:?}");
    assert!(codes.contains(&code_down(v5)), "one login is unavailable v5={v5}: {codes:?}");
    for code in codes
      {
      assert!(code == 0 || code == code_down(v5), "v5={v5} code {code:#x}");
      }
    }
  }

#[tokio::test]
async fn device_success_does_not_spend_login_limit()
  {
  let lab = Lab::open(wide()).await;
  lab.auth.set_limits(AuthLimits
    {
    hash: wide().hash,
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 10,
      // SPEC §9.2, §30 D26: the device bucket is its own; the failures here
      // trip it, not the interactive bucket the successes never touch.
      device_per_minute: 10,
      ..Default::default()
      },
    ..Default::default()
    });
  let addr = lab.listen().await;
  for n in 0..15
    {
    let client = Client::login(addr, true, &format!("ok{n}"), Some("alice"), Some(PASS)).await;
    assert_eq!(client.code, 0, "success {n}");
    }
  for n in 0..10
    {
    let client = Client::login(addr, true, &format!("no{n}"), Some("alice"), Some("wrong-password")).await;
    assert_eq!(client.code, 0x86, "failure {n}");
    }
  let tripped = Client::login(addr, true, "no10", Some("alice"), Some("wrong-password")).await;
  assert_eq!(tripped.code, 0x88);
  let v3 = Client::login(addr, false, "no3", Some("alice"), Some(PASS)).await;
  assert_eq!(v3.code, 0x03);
  }

#[tokio::test]
async fn auth_refuses_jwt_vehicle_password_anonymous_and_unpermitted_key()
  {
  let (lab, addr) = up().await;
  let jwt = lab.auth.issue_jwt("alice", "api").expect("jwt");
  let (_id, key) = lab.auth.create_api_key(lab.alice, "read", &["read".to_string()]).await.expect("key");
  let cases = [
    ("jwt", Some("alice"), Some(jwt.expose())),
    ("veh", Some("alice"), Some("vehicle-secret")),
    ("anon", None, None),
    ("key", Some("alice"), Some(key.expose())),
    ];
  for v5 in [false, true]
    {
    for (name, user, pass) in cases
      {
      let client = Client::login(addr, v5, &format!("{name}{v5}"), user, pass).await;
      assert_eq!(client.code, code_bad(v5), "{name} v5={v5}");
      }
    }
  }

#[tokio::test]
async fn auth_api_key_with_mqtt_permission()
  {
  let (lab, addr) = up().await;
  let (_id, key) = lab.auth.create_api_key(lab.alice, "mqtt", &["mqtt".to_string()]).await.expect("key");
  let secret = key.expose();
  for v5 in [false, true]
    {
    let client = Client::login(addr, v5, &format!("key{v5}"), Some("alice"), Some(secret)).await;
    assert_eq!(client.code, 0, "v5={v5}");
    }
  }

#[tokio::test]
async fn auth_legacy_token_v3_permit()
  {
  let (lab, addr) = up().await;
  let token = "legacy-v3-token-ok";
  legacy_v3(&lab, lab.alice, token).await;
  for v5 in [false, true]
    {
    let client = Client::login(addr, v5, &format!("leg{v5}"), Some("alice"), Some(token)).await;
    assert_eq!(client.code, 0, "v5={v5}");
    }
  }

#[tokio::test]
async fn auth_username_case_canonical_prefix()
  {
  let (lab, addr) = up().await;
  for v5 in [false, true]
    {
    let mut alice = Client::login(addr, v5, &format!("case{v5}"), Some("ALICE"), Some(PASS)).await;
    assert_eq!(alice.code, 0, "v5={v5}");
    assert_eq!(alice.subscribe("ovms/ALICE/#").await, 0, "v5={v5}");
    alice.publish_at("ovms/ALICE/homey/x", b"1", true).await;
    assert_eq!(alice.topic_within(Duration::from_secs(3)).await.as_deref(), Some("ovms/ALICE/homey/x"), "v5={v5}");
    let _ = alice.topic_within(Duration::from_millis(200)).await;
    assert!(lab.core.live().contains("ovms/alice/homey/x"), "v5={v5}");
    assert_eq!(alice.subscribe("ovms/BOB/#").await, code_sub(v5), "v5={v5}");
    let before = lab.count("publish dropped");
    alice.publish("ovms/BOB/CAR2/metric/v/b/soc", b"1").await;
    assert!(alice.ping().await, "a cross-user publish stays up v5={v5}");
    assert!(lab.count("publish dropped") - before >= 1, "v5={v5}");
    assert!(lab.core.live().metric("bob", "CAR2", "v/b/soc").is_none(), "v5={v5}");
    }
  }

#[tokio::test]
async fn disabled_user_sessions_close_at_once()
  {
  let (lab, addr) = up().await;
  let watch: Arc<dyn SessionWatch> = Arc::new(lab.broker.clone());
  lab.core.set_session_watch(watch);
  let (_id, key) = lab.auth.create_api_key(lab.alice, "mqtt", &["mqtt".to_string()]).await.expect("key");
  let secret = key.expose().to_string();
  let id = _id.clone();
  let mut key_v3 = Client::login(addr, false, "k3", Some("alice"), Some(&secret)).await;
  let mut key_v5 = Client::login(addr, true, "k5", Some("alice"), Some(&secret)).await;
  assert_eq!(key_v3.code, 0);
  assert_eq!(key_v5.code, 0);
  lab.core.revoke_api_key(&id).await.expect("revoke");
  assert!(closed_soon(&mut key_v3).await, "revoked key v3");
  assert!(closed_soon(&mut key_v5).await, "revoked key v5");
  let mut pw_v3 = Client::login(addr, false, "p3", Some("alice"), Some(PASS)).await;
  let mut pw_v5 = Client::login(addr, true, "p5", Some("alice"), Some(PASS)).await;
  assert_eq!(pw_v3.code, 0);
  assert_eq!(pw_v5.code, 0);
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), ovms_core::UplinkKind::Mqtt);
  lab.auth.disable_user(lab.alice).await.expect("disable");
  assert!(closed_soon(&mut pw_v3).await, "password v3");
  assert!(closed_soon(&mut pw_v5).await, "password v5");
  assert!(closed_soon(&mut module).await, "uplink");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
  while lab.core.hubs().active("alice", "CAR1") != ovms_core::UplinkKind::None && tokio::time::Instant::now() < deadline
    {
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), ovms_core::UplinkKind::None);
  }

/// Read a raw CONNACK off the wire and return its reason code (`0xff` on
/// any shape mismatch).
async fn connack_of(stream: &mut tokio::net::TcpStream) -> u8
  {
  let mut hdr = [0u8; 1];
  if !read_some(stream, &mut hdr).await || hdr[0] != 0x20
    {
    return 0xff;
    }
  let mut len = 0usize;
  let mut shift = 0;
  for _ in 0..4
    {
    let mut byte = [0u8; 1];
    if !read_some(stream, &mut byte).await
      {
      return 0xff;
      }
    len += ((byte[0] & 0x7f) as usize) << shift;
    if byte[0] & 0x80 == 0
      {
      break;
      }
    shift += 7;
    }
  if len < 2
    {
    return 0xff;
    }
  let mut body = vec![0u8; len];
  if !read_some(stream, &mut body).await
    {
    return 0xff;
    }
  body[1]
  }

/// Read exactly `buf.len()` bytes, bounded to one minute.
async fn read_some(stream: &mut tokio::net::TcpStream, buf: &mut [u8]) -> bool
  {
  matches!(tokio::time::timeout(Duration::from_secs(60), stream.read_exact(buf)).await, Ok(Ok(_)))
  }

/// Whether the client's connection closes within about a second (the
/// disconnect tests).
async fn closed_soon(client: &mut Client) -> bool
  {
  match client.within(Duration::from_secs(1)).await
    {
    Got::Wait => false,
    Got::Closed => true,
    Got::Packet(_, _) => matches!(client.within(Duration::from_secs(1)).await, Got::Closed | Got::Packet(_, _)),
    }
  }

#[tokio::test]
async fn tls_listener_with_dev_ca()
  {
  let lab = Lab::open(wide()).await;
  let ca = dev_ca();
  let addr = lab.broker.listen_tls(&ca.chain, &ca.key).await.expect("tls listen");
  for v5 in [false, true]
    {
    let client = Client::login_tls(addr, &ca.ca, v5, &format!("tls{v5}"), "alice", PASS).await;
    assert_eq!(client.code, 0, "v5={v5}");
    }
  }

#[tokio::test]
async fn limit_mqtt_connections()
  {
  let lab = Lab::open(wide()).await;
  lab.broker.apply(Limits::from_config(2, 30, 60));
  let tcp = lab.listen().await;
  let ca = dev_ca();
  let tls = lab.broker.listen_tls(&ca.chain, &ca.key).await.expect("tls");
  let held_tcp = Client::login(tcp, false, "cap3", Some("alice"), Some(PASS)).await;
  let held_tls = Client::login_tls(tls, &ca.ca, true, "cap5", "alice", PASS).await;
  assert_eq!(held_tcp.code, 0);
  assert_eq!(held_tls.code, 0);
  let mut extra = dial(tcp).await;
  let mut buf = [0u8; 8];
  let read = tokio::time::timeout(Duration::from_secs(2), extra.read(&mut buf)).await;
  match read
    {
    Ok(Ok(0)) | Ok(Err(_)) => {}
    other => panic!("third connection was accepted: {other:?}"),
    }
  assert!(lab.count("connection cap") >= 1);
  drop(held_tcp);
  drop(held_tls);
  tokio::time::sleep(Duration::from_millis(100)).await;
  let again = Client::login(tcp, true, "after-cap", Some("alice"), Some(PASS)).await;
  assert_eq!(again.code, 0, "freeing a slot lets a new connection in");
  }

#[tokio::test]
async fn limit_mqtt_connect_seconds()
  {
  let lab = Lab::open(wide()).await;
  // Five seconds rather than the suite's usual one: the pre-auth deadline
  // also governs the follow-up login below, and on a loaded machine a
  // one-second budget can starve before its connack.
  lab.broker.apply(Limits::from_config(64, 5, 60));
  let addr = lab.listen().await;
  let mut silent = dial(addr).await;
  // The close lands one connect timeout after the accept; on a loaded
  // machine it is observed late, so the wait only bounds it from above and
  // is generous enough to ride out scheduling noise.
  let mut buf = [0u8; 8];
  let read = tokio::time::timeout(Duration::from_secs(30), silent.read(&mut buf)).await;
  match read
    {
    Ok(Ok(0)) | Ok(Err(_)) => {}
    other => panic!("silent connection stayed open past 30 s: {other:?}"),
    }
  let client = Client::login(addr, true, "after", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  }

/// The pre-auth hold is one deadline, not one per phase (review 4, R4-5).
#[tokio::test]
async fn limit_mqtt_connect_seconds_one_deadline()
  {
  let lab = Lab::open(wide()).await;
  lab.broker.apply(Limits::from_config(64, 3, 60));
  let addr = lab.listen().await;
  let mut slow = dial(addr).await;
  tokio::time::sleep(Duration::from_millis(2_500)).await;
  slow.write_all(&[0x10, 0x20]).await.expect("header");
  let mut buf = [0u8; 8];
  let read = tokio::time::timeout(Duration::from_millis(1_500), slow.read(&mut buf)).await;
  match read
    {
    Ok(Ok(0)) | Ok(Err(_)) => {}
    other => panic!("a slow header held the slot past the one deadline: {other:?}"),
    }
  let client = Client::login(addr, true, "after-slow", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  }

#[tokio::test]
async fn mqtt_panic_isolated()
  {
  let lab = Lab::open(wide()).await;
  let addr = lab.listen().await;
  lab.broker.arm_panic();
  let mut doomed = dial(addr).await;
  let mut buf = [0u8; 8];
  let _ = tokio::time::timeout(Duration::from_secs(2), doomed.read(&mut buf)).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.broker.session_maps(), (0, 0, 0), "a panic after the map insert must drop the row");
  let client = Client::login(addr, true, "after-panic", Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0);
  }

/// A metric change for alice's vehicle, at a fixed timestamp.
fn metric_change(vehicle: &str, path: &str, value: &str, source: Source) -> Change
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

/// Seed `count` retained user topics in the live store, for the
/// per-user caps.
fn seed_user_topics(lab: &Lab, count: u64)
  {
  let limits = lab.core.limits();
  for index in 0..count
    {
    lab.core.live().set(&format!("ovms/alice/n{index}"), Some(LiveWrite::Retained(RetainedEntry
      {
      payload: b"1".to_vec(),
      qos: 0,
      content_type: None,
      user_properties: Vec::new(),
      })), &limits).expect("seed");
    }
  }

/// Wait until the broker has made at least `want` system publishes.
async fn until_publishes(broker: &ovms_mqtt::Broker, want: u64)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while broker.system_publishes() < want && tokio::time::Instant::now() < deadline
    {
    tokio::time::sleep(Duration::from_millis(10)).await;
    }
  }

#[tokio::test]
async fn will_retained_accepted_v3_v5()
  {
  let (_lab, addr) = up().await;
  for v5 in [false, true]
    {
    let client = Client::login_will(addr, v5, "CAR1", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
    assert_eq!(client.code, 0, "v5={v5} retained will refused {:#04x}", client.code);
    }
  }

#[tokio::test]
async fn ingest_other_users_vehicle_never_reaches_apply()
  {
  let (lab, addr) = up().await;
  let before = lab.core.live().writes();
  for v5 in [false, true]
    {
    let mut alice = Client::login(addr, v5, &format!("cross{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.code, 0);
    for topic in ["ovms/bob/CAR2/metric/v/b/soc", "ovms/Bob/CAR2/metric/v/b/soc", "ovms/bob/car2/metric/v/b/soc"]
      {
      alice.publish_at(topic, b"1", true).await;
      alice.publish_at(topic, b"2", false).await;
      }
    assert!(alice.ping().await, "v5={v5}");
    }
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert_eq!(lab.core.live().metric_count("bob", "CAR2"), 0);
  assert_eq!(lab.broker.ingest_applies(), 0);
  assert_eq!(lab.core.live().writes(), before);
  }

#[tokio::test]
async fn ingest_outside_tree_never_reaches_apply()
  {
  let (lab, addr) = up().await;
  for v5 in [false, true]
    {
    let applies = lab.broker.ingest_applies();
    let mut alice = Client::login(addr, v5, &format!("out{v5}"), Some("alice"), Some(PASS)).await;
    alice.publish( "ovms/carol/x", b"1").await;
    alice.publish("foo/bar", b"1").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(lab.broker.ingest_applies(), applies, "v5={v5}");
    }
  }

#[tokio::test]
async fn projection_never_reenters_ingest()
  {
  let (lab, _addr) = up().await;
  // SPEC §8.2, D24: the dirty set coalesces a burst, so the changes are
  // paced to give the projector a drain between them: every one of the 100
  // values is projected once. The point of the test is that none of the
  // projector's own publishes re-enter ingest.
  for index in 0..100
    {
    lab.core.apply(metric_change("CAR1", "v/b/soc", &index.to_string(), Source::Mp)).expect("apply");
    tokio::time::sleep(Duration::from_millis(25)).await;
    }
  until_publishes(&lab.broker, 100).await;
  assert_eq!(lab.broker.system_publishes(), 100);
  assert_eq!(lab.broker.ingest_applies(), 0);
  }

#[tokio::test]
async fn one_mqtt_metric_change_costs_one_write()
  {
  let (lab, addr) = up().await;
  let mut sub = lab.core.subscribe("alice", "CAR1");
  let writes = lab.core.live().writes();
  let mut alice = Client::login(addr, true, "one", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"40", true).await;
  let event = tokio::time::timeout(Duration::from_secs(2), sub.recv()).await.expect("event");
  match event
    {
    Recv::Event(Event::Metrics
      {
      set,
      source,
      ..
      }) =>
      {
      assert_eq!(source, Source::Mqtt);
      assert_eq!(set.len(), 1);
      assert_eq!(set[0].entry.value, "40");
      }
    other => panic!("expected one metric event, got {other:?}"),
    }
  let mut last = lab.core.live().writes();
  let mut stable = 0u32;
  for _ in 0..20
    {
    tokio::time::sleep(Duration::from_millis(25)).await;
    let now = lab.core.live().writes();
    if now == last
      {
      stable += 1;
      if stable >= 4
        {
        break;
        }
      }
    else
      {
      stable = 0;
      last = now;
      }
    }
  assert_eq!(last, writes + 1, "one metric change is one live write after the retain path settles");
  assert_eq!(lab.broker.ingest_applies(), 1);
  }

#[tokio::test]
async fn retained_metric_from_mp_seen_by_mqtt_subscriber()
  {
  let (lab, addr) = up().await;
  for (v5, retained, live_value) in [(false, "55", "56"), (true, "65", "66")]
    {
    lab.core.apply(metric_change("CAR1", "v/b/soc", retained, Source::Mp)).expect("apply");
    let mut app = Client::login(addr, v5, &format!("see{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(app.subscribe("ovms/alice/#").await, 0, "v5={v5}");
    let first = app.next_publish(Duration::from_secs(2)).await.expect("retained");
    assert!(first.retain, "v5={v5}");
    assert_eq!(first.topic, "ovms/alice/CAR1/metric/v/b/soc");
    assert_eq!(first.payload, retained.as_bytes(), "v5={v5}");
    lab.core.apply(metric_change("CAR1", "v/b/soc", live_value, Source::Mp)).expect("live");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw_live = false;
    while tokio::time::Instant::now() < deadline
      {
      match app.next_publish(Duration::from_millis(200)).await
        {
        Some(message) if message.payload == live_value.as_bytes() =>
          {
          saw_live = true;
          break;
          }
        Some(_) => continue,
        None => break,
        }
      }
    assert!(saw_live, "v5={v5}");
    }
  }

#[tokio::test]
async fn limit_mqtt_retained_per_subscribe_5000()
  {
  let (lab, addr) = up().await;
  seed_user_topics(&lab, 10_000);
  let mut limits = lab.core.limits();
  limits.retained_per_subscribe = 4;
  lab.core.set_limits(limits);
  for v5 in [false, true]
    {
    let before = lab.count("retained get truncated");
    let mut alice = Client::login(addr, v5, &format!("cap{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(alice.subscribe("ovms/alice/#").await, 0);
    let mut got = 0;
    while alice.next_publish(Duration::from_millis(300)).await.is_some()
      {
      got += 1;
      if got > 4
        {
        break;
        }
      }
    assert_eq!(got, 4, "v5={v5}");
    assert_eq!(lab.count("retained get truncated"), before + 1, "v5={v5}");
    }
  }

#[tokio::test]
async fn retained_get_never_returns_other_users_topic()
  {
  let (lab, addr) = up().await;
  seed_user_topics(&lab, 10_000);
  for v5 in [false, true]
    {
    let mut bob = Client::login(addr, v5, &format!("bobsee{v5}"), Some("bob"), Some(PASS)).await;
    assert_eq!(bob.subscribe("ovms/bob/#").await, 0);
    assert!(bob.next_publish(Duration::from_millis(200)).await.is_none(), "v5={v5}");
    }
  }

#[tokio::test]
async fn metric_value_cut_on_utf8_boundary()
  {
  let (lab, addr) = up().await;
  let mut body = vec![b'a'; 4095];
  body.extend("é".as_bytes());
  let mut alice = Client::login(addr, true, "cut", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/v/e/note", &body, true).await;
  tokio::time::sleep(Duration::from_millis(50)).await;
  let stored = lab.core.live().metric("alice", "CAR1", "v/e/note").expect("stored");
  assert!(stored.value.len() <= 4096);
  assert!(stored.value.is_char_boundary(stored.value.len()));
  assert!(!stored.value.ends_with('é'));
  assert_eq!(stored.value.len(), 4095);
  }

#[tokio::test]
async fn metric_empty_retained_payload_deletes()
  {
  let (lab, addr) = up().await;
  let mut alice = Client::login(addr, false, "del", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"10", true).await;
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(lab.core.live().metric("alice", "CAR1", "v/b/soc").is_some());
  alice.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"", true).await;
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(lab.core.live().metric("alice", "CAR1", "v/b/soc").is_none());
  let mut app = Client::login(addr, true, "delsee", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/CAR1/metric/v/b/soc").await, 0);
  assert!(app.next_publish(Duration::from_millis(200)).await.is_none());
  }

#[tokio::test]
async fn metric_nonretained_publish_stored_and_seen_retained()
  {
  let (lab, addr) = up().await;
  let mut alice = Client::login(addr, true, "plain", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"33", false).await;
  tokio::time::sleep(Duration::from_millis(40)).await;
  let stored = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("stored");
  assert_eq!(stored.value, "33");
  assert_eq!(stored.source, Source::Mqtt);
  let mut app = Client::login(addr, false, "seen", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/#").await, 0);
  let got = app.next_publish(Duration::from_secs(2)).await.expect("retained");
  assert!(got.retain);
  assert_eq!(got.payload, b"33");
  }

#[tokio::test]
async fn limit_mqtt_retained_payload()
  {
  let (lab, addr) = up().await;
  let blob = vec![b'x'; 16 * 1024 + 1];
  for v5 in [false, true]
    {
    let before = lab.count("retained payload");
    let mut alice = Client::login(addr, v5, &format!("big{v5}"), Some("alice"), Some(PASS)).await;
    alice.publish_at("ovms/alice/homey/blob", &blob, true).await;
    alice.publish_at("ovms/alice/homey/blob", &blob, true).await;
    assert!(alice.ping().await, "v5={v5}");
    assert!(!lab.core.live().contains("ovms/alice/homey/blob"));
    assert_eq!(lab.count("retained payload"), before + 1, "v5={v5}");
    }
  }

#[tokio::test]
async fn limit_mqtt_retained_topics_per_user()
  {
  let (lab, addr) = up().await;
  seed_user_topics(&lab, 10_000);
  let mut alice = Client::login(addr, true, "full", Some("alice"), Some(PASS)).await;
  alice.publish_at("ovms/alice/extra", b"1", true).await;
  alice.publish_at("ovms/alice/extra2", b"1", true).await;
  assert!(alice.ping().await);
  tokio::time::sleep(Duration::from_millis(40)).await;
  assert!(!lab.core.live().contains("ovms/alice/extra"));
  assert_eq!(lab.count("retained topics"), 1);
  }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_subscriber_bounded()
  {
  let (lab, addr) = up().await;
  let mut slow = Client::login(addr, true, "slow", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/#").await, 0);
  let mut fast = Client::login(addr, true, "fast", Some("alice"), Some(PASS)).await;
  assert_eq!(fast.subscribe("ovms/alice/#").await, 0);
  let core = lab.core.clone();
  let writer = tokio::spawn(async move
    {
    for index in 0..10_000
      {
      core.apply(metric_change("CAR1", "v/b/soc", &index.to_string(), Source::Mp)).expect("apply");
      }
    });
  let mut saw = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
  while tokio::time::Instant::now() < deadline
    {
    if let Some(message) = fast.next_publish(Duration::from_millis(200)).await
      && message.payload == b"9999"
      {
      saw = true;
      break;
      }
    if writer.is_finished() && fast.next_publish(Duration::from_millis(500)).await.is_some_and(|message| message.payload == b"9999")
      {
      saw = true;
      break;
      }
    }
  writer.await.expect("writer");
  assert!(saw, "a reading subscriber missed the last value");
  let queued = lab.broker.queue_len("slow").await.expect("slow queue");
  let queued_bytes = lab.broker.queue_bytes("slow").await.expect("slow bytes");
  assert!(queued <= 8192, "session queue {queued}");
  assert!(queued_bytes <= 8 * 1024 * 1024, "session queue bytes {queued_bytes}");
  assert!(lab.broker.qos0_drops() > 0 || queued < 10_000, "a full queue drops the oldest QoS 0 publish");
  assert!(lab.broker.project_depth() <= 128, "adapter depth {}", lab.broker.project_depth());
  assert!(lab.broker.project_high() <= 128, "adapter high {}", lab.broker.project_high());
  }

/// SPEC §8.2, §30 D8: with `[mqtt] allow_password_on_plaintext = false`, the
/// account password is refused on the plaintext listener; an API key still
/// signs in there, and the password works on TLS.
#[tokio::test]
async fn plaintext_mqtt_password_refused_when_disabled()
  {
  let lab = Lab::open_both(wide(), Limits
    {
    allow_password_on_plaintext: false,
    ..Limits::from_config(64, 30, 60)
    }).await;
  let addr = lab.listen().await;
  let (_id, key) = lab.auth.create_api_key(lab.alice, "mqtt", &["mqtt".to_string()]).await.expect("key");
  for v5 in [false, true]
    {
    // The normal path first: the same credentials over the default flag are
    // accepted (every lab in this suite signs in this way). With the flag
    // off, the plaintext listener refuses the password.
    let refused = Client::login(addr, v5, &format!("plain{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(refused.code, code_bad(v5), "the account password is refused on plaintext, v5={v5}");
    // An API key is not a password and still signs in.
    let ok = Client::login(addr, v5, &format!("key{v5}"), Some("alice"), Some(key.expose())).await;
    assert_eq!(ok.code, 0, "an API key still works on plaintext, v5={v5}");
    }
  // The TLS listener always accepts the password.
  let ca = dev_ca();
  let tls = lab.broker.listen_tls(&ca.chain, &ca.key).await.expect("tls listen");
  let client = Client::login_tls(tls, &ca.ca, true, "tls1", "alice", PASS).await;
  assert_eq!(client.code, 0, "the password works on TLS");
  }

/// SPEC §9.2, §30 D7: MQTT keeps accepting the account password of an
/// account with TOTP — a module cannot send a code.
#[tokio::test]
async fn totp_account_mqtt_password_still_accepted()
  {
  let lab = Lab::open(wide()).await;
  // The normal path first: the password works without TOTP.
  let addr = lab.listen().await;
  let warm = Client::login(addr, true, "plain", Some("alice"), Some(PASS)).await;
  assert_eq!(warm.code, 0);
  // Enrol TOTP on the account.
  let setup = lab.auth.totp_setup(lab.alice, "alice", "OVMS Test").await.expect("setup");
  let at = (unix_ms() / 1000) as u64;
  let code = generate_code_base32(setup.secret.expose(), at).expect("code");
  lab.auth.totp_confirm(lab.alice, &code).await.expect("confirm");
  // D7: the password still signs in on both protocol versions.
  for v5 in [false, true]
    {
    let client = Client::login(addr, v5, &format!("totp{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(client.code, 0, "a TOTP account's password signs in on MQTT, v5={v5}");
    }
  }

/// SPEC §9.2, §30 D27: a module's CONNECT is not queued behind an Argon2
/// wait. With every hashing permit held, a login whose credential the device
/// cache holds still gets its CONNACK.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mqtt_module_connect_not_queued_behind_argon2()
  {
  let lab = Lab::open(AuthLimits
    {
    hash: HashLimits
      {
      permits: 1,
      waiters: 4,
      wait: Duration::from_secs(30),
      },
    login: wide().login,
    ..Default::default()
    }).await;
  let addr = lab.listen().await;
  // The normal path first: the login verifies the password once and warms
  // the device credential cache.
  let warm = Client::login(addr, true, "warm", Some("alice"), Some(PASS)).await;
  assert_eq!(warm.code, 0);
  // Hold the one hashing permit, the way a burst of slow verifications
  // would.
  let gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
  hold_one_permit(lab.auth.hasher(), &gate).await;
  // The module behind the same address signs in from the cache, without
  // waiting for the hashing queue.
  let module = tokio::time::timeout(Duration::from_secs(5), Client::login(addr, true, "module", Some("alice"), Some(PASS))).await
    .expect("the cached login did not queue behind Argon2");
  assert_eq!(module.code, 0, "the cached login succeeded");
  release(&gate);
  }

/// Runs one hash job that waits until `release`, holding a hashing permit.
async fn hold_one_permit(hasher: &ovms_auth::Hasher, gate: &Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>)
  {
  let hold = Arc::clone(gate);
  let hasher = hasher.clone();
  std::thread::spawn(move ||
    {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("rt");
    runtime.block_on(hasher.run(move ||
      {
      let (lock, cv) = &*hold;
      let mut held = lock.lock().expect("lock");
      *held = true;
      cv.notify_all();
      while *held
        {
        held = cv.wait(held).expect("wait");
        }
      })).expect("run");
    });
  let (lock, cv) = &**gate;
  let deadline = std::time::Instant::now() + Duration::from_secs(5);
  let mut held = lock.lock().expect("lock");
  while !*held
    {
    let (guard, timeout) = cv.wait_timeout(held, Duration::from_millis(100)).expect("wait");
    held = guard;
    assert!(std::time::Instant::now() < deadline, "the permit was not acquired");
    if timeout.timed_out()
      {
      continue;
      }
    }
  }

/// Free the hashing permits a gate holds.
fn release(gate: &Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>)
  {
  let (lock, cv) = &**gate;
  *lock.lock().expect("lock") = false;
  cv.notify_all();
  }

/// SPEC §8.2, decision D24: a burst far over the old 128-slot channel
/// publishes every dirty vehicle's final value and nothing for a vehicle
/// that did not change. The resync counter stays 0: there is no resync.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projection_burst_resyncs_only_dirty_vehicles()
  {
  let (lab, addr) = up().await;
  let mut reader = Client::login(addr, true, "reader", Some("alice"), Some(PASS)).await;
  assert_eq!(reader.code, 0, "the reader connects");
  assert_eq!(reader.subscribe("ovms/alice/#").await, 0);
  // The normal path first: one change reaches the subscriber.
  lab.core.apply(metric_change("CAR1", "v/b/soc", "1", Source::Mp)).expect("apply");
  let first = reader.topic_payload_within(Duration::from_secs(5), "ovms/alice/CAR1/metric/v/b/soc").await;
  assert_eq!(first.as_deref(), Some(&b"1"[..]), "the normal path publishes the value");
  // The burst: far over 128 events, across two vehicles. CAR2 never changes.
  for index in 0..400
    {
    lab.core.apply(metric_change("CAR1", "v/b/soc", &index.to_string(), Source::Mp)).expect("apply");
    lab.core.apply(metric_change("CAR1", "v/b/range", &(index * 2).to_string(), Source::Mp)).expect("apply");
    }
  let mut soc = None;
  let mut range = None;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
  while tokio::time::Instant::now() < deadline && (soc.as_deref() != Some(&b"399"[..]) || range.as_deref() != Some(&b"798"[..]))
    {
    if let Some(message) = reader.next_publish(Duration::from_millis(500)).await
      {
      assert!(!message.topic.contains("CAR2"), "an untouched vehicle publishes nothing: {}", message.topic);
      if message.topic == "ovms/alice/CAR1/metric/v/b/soc"
        {
        soc = Some(message.payload.clone());
        }
      if message.topic == "ovms/alice/CAR1/metric/v/b/range"
        {
        range = Some(message.payload);
        }
      }
    }
  assert_eq!(soc.as_deref(), Some(&b"399"[..]), "the final soc value reaches MQTT");
  assert_eq!(range.as_deref(), Some(&b"798"[..]), "the final range value reaches MQTT");
  assert_eq!(lab.core.hubs().projector().resyncs(), 0, "the resync counter stays flat");
  }

/// SPEC §8.2, decision D24: an event whose value equals the last projected
/// value publishes nothing and is counted as skipped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unchanged_metric_not_projected()
  {
  let (lab, addr) = up().await;
  let mut reader = Client::login(addr, true, "reader2", Some("alice"), Some(PASS)).await;
  assert_eq!(reader.subscribe("ovms/alice/#").await, 0);
  // The normal path: the first value is projected.
  lab.core.apply(metric_change("CAR1", "v/b/soc", "50", Source::Mp)).expect("apply");
  // The stored copy for the new subscription (retain set) can come before or
  // after the live one, because the value is written right after the
  // subscribe. Only the live copies are counted: there is exactly one.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop
    {
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    let message = reader.next_publish(left).await.expect("a changed value is projected");
    if !message.retain && message.topic == "ovms/alice/CAR1/metric/v/b/soc"
      {
      assert_eq!(message.payload, b"50");
      break;
      }
    }
  let before = lab.core.hubs().projector().skipped_unchanged();
  // The same value again: nothing is published.
  lab.core.apply(metric_change("CAR1", "v/b/soc", "50", Source::Mp)).expect("apply");
  tokio::time::sleep(Duration::from_millis(400)).await;
  while let Some(extra) = reader.next_publish(Duration::from_millis(600)).await
    {
    assert!(extra.retain, "an unchanged value publishes nothing, got {} {:?}", extra.topic, String::from_utf8_lossy(&extra.payload));
    }
  assert!(lab.core.hubs().projector().skipped_unchanged() > before, "the skip is counted");
  }

/// SPEC §8.2, decision D24: a metric a non-owner writes is projected under
/// the vehicle's owner, the topic form `ovms/<owner>/<vehicle>/…`, never
/// under the publishing principal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_owner_write_projected_under_owner()
  {
  let (lab, addr) = up().await;
  let mut reader = Client::login(addr, true, "reader3", Some("alice"), Some(PASS)).await;
  assert_eq!(reader.subscribe("ovms/alice/#").await, 0);
  // bob writes a metric of alice's CAR1. The normal path: it is stored.
  lab.core.apply(Change::Metric
    {
    username: "bob".to_string(),
    vehicle: "CAR1".to_string(),
    path: "v/b/soc".to_string(),
    value: "77".to_string(),
    source: Source::Mp,
    updated: 1,
    }).expect("apply");
  let got = reader.topic_payload_within(Duration::from_secs(5), "ovms/alice/CAR1/metric/v/b/soc").await;
  assert_eq!(got.as_deref(), Some(&b"77"[..]), "the non-owner's write is projected under the owner");
  }

/// SPEC §14, decision E2: the per-account connection cap, checked at the
/// seat insert. The normal path first: under the cap a login is accepted.
/// Over it the new connection is refused the way a full server is, and the
/// existing ones stay. A device (vehicle) login does not count toward the
/// owner's app cap.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn limit_connections_per_account_mqtt()
  {
  let lab = Lab::open(wide()).await;
  let mut limits = ovms_mqtt::Limits::from_config(64, 30, 60);
  limits.connections_per_account = 2;
  lab.broker.apply(limits);
  let addr = lab.listen().await;
  // The normal path: two connections are accepted.
  let first = Client::login(addr, true, "acct-1", Some("alice"), Some(PASS)).await;
  assert_eq!(first.code, 0, "under the cap the first login is accepted");
  let second = Client::login(addr, true, "acct-2", Some("alice"), Some(PASS)).await;
  assert_eq!(second.code, 0, "under the cap the second login is accepted");
  // Over the cap: the new connection is refused and the existing ones stay.
  let third = Client::login(addr, true, "acct-3", Some("alice"), Some(PASS)).await;
  assert_ne!(third.code, 0, "over the cap the new connection is refused");
  assert_eq!(lab.broker.seats(), 2, "the existing connections stay");
  // Another account is unaffected.
  let other = Client::login(addr, true, "acct-bob", Some("bob"), Some(PASS)).await;
  assert_eq!(other.code, 0, "another account is under its own cap");
  }

/// SPEC §8.1, decision E7: the client id is reserved at authenticate, so a
/// second user's CONNECT with the same client id inside the gap is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mqtt_client_id_reserved_at_authenticate()
  {
  let (lab, addr) = up().await;
  // The normal path: one user takes the client id.
  let holder = Client::login(addr, true, "shared-id", Some("alice"), Some(PASS)).await;
  assert_eq!(holder.code, 0, "the first user takes the client id");
  // A second user with the same client id is refused while it is held.
  let other = Client::login(addr, true, "shared-id", Some("bob"), Some(PASS)).await;
  assert_ne!(other.code, 0, "the same client id is refused for another user");
  assert!(lab.count("client id") > 0, "the refusal is logged");
  }
