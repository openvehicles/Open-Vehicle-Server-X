// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Owner decision O-1. A case variant of the caller's own username or vehicle
//! id is the canonical spelling on the way in, and the spelling the session
//! subscribed with on the way out.

use std::time::Duration;

use ovms_core::
  {
  Interface,
  PeerRole,
  UplinkKind,
  };
use ovms_store::
  {
  NewUser,
  unix_ms,
  };

use super::
  {
  support::
    {
    code_sub,
    Client,
    Incoming,
    Lab,
    PASS,
    },
  up,
  };

#[tokio::test]
async fn case_variant_username_module_works()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login_will(addr, false, "CAR1", "ALICE", PASS, "ovms/ALICE/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  module.publish_at("ovms/ALICE/CAR1/metric/s/v3/connected", b"yes", true).await;
  module.publish_at("ovms/ALICE/CAR1/metric/v/b/soc", b"61", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let metric = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("canonical metric");
  assert_eq!(metric.value, "61");
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/#").await, 0);
  let mut saw = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = app.next_publish(Duration::from_millis(300)).await
    else
      {
      break;
      };
    if msg.topic == "ovms/alice/CAR1/metric/v/b/soc" && msg.payload == b"61"
      {
      saw = true;
      break;
      }
    }
  assert!(saw, "the canonical subscriber sees the canonical topic");
  }

#[tokio::test]
async fn case_variant_vehicle_id_module_works()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login_will(addr, false, "car1", "alice", PASS, "ovms/alice/car1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  module.publish_at("ovms/alice/car1/metric/v/b/soc", b"62", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let metric = lab.core.live().metric("alice", "CAR1", "v/b/soc").expect("canonical metric");
  assert_eq!(metric.value, "62");
  assert!(!lab.core.live().contains("ovms/alice/car1/metric/v/b/soc"));
  }

#[tokio::test]
async fn case_variant_module_receives_server_publishes_in_its_spelling()
  {
  let (lab, addr) = up().await;
  lab.broker.set_active_every(Duration::from_secs(60));
  let mut module = Client::login_will(addr, false, "car1", "ALICE", PASS, "ovms/ALICE/car1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  assert_eq!(module.subscribe("ovms/ALICE/car1/client/+/active").await, 0);
  assert_eq!(module.subscribe("ovms/ALICE/car1/client/+/request/metric").await, 0);
  module.publish_at("ovms/ALICE/car1/metric/s/v3/connected", b"yes", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  let id = lab.core.add_peer("alice", "CAR1", Interface::Mp, PeerRole::App, "10.0.0.8", 1);
  assert_ne!(id, 0);
  let mut saw_active = false;
  let mut saw_star = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline && !(saw_active && saw_star)
    {
    let Some(msg) = module.next_publish(Duration::from_millis(400)).await
    else
      {
      continue;
      };
    if msg.payload == b"1" && msg.topic == "ovms/ALICE/car1/client/ovms-server-x/active"
      {
      saw_active = true;
      }
    if msg.payload == b"*" && msg.topic == "ovms/ALICE/car1/client/ovms-server-x/request/metric"
      {
      saw_star = true;
      }
    }
  assert!(saw_active && saw_star, "active={saw_active} request={saw_star}");
  }

#[tokio::test]
async fn case_variant_never_reaches_other_user()
  {
  let (lab, addr) = up().await;
  let before = lab.broker.ingest_applies();
  let mut alice = Client::login(addr, true, "cross", Some("alice"), Some(PASS)).await;
  assert_eq!(alice.code, 0);
  for filter in ["ovms/Bob/#", "ovms/BOB/#", "ovms/alice/car2/#"]
    {
    if filter.starts_with("ovms/alice/")
      {
      assert_eq!(alice.subscribe(filter).await, 0, "{filter}");
      }
    else
      {
      assert_eq!(alice.subscribe(filter).await, code_sub(true), "{filter}");
      }
    }
  for topic in ["ovms/Bob/CAR2/metric/v/b/soc", "ovms/BOB/car2/metric/v/b/soc", "ovms/alice/car2/metric/v/b/soc", "ovms/ALICE/CAR2/metric/v/b/soc"]
    {
    alice.publish_at(topic, b"9", true).await;
    }
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(alice.ping().await);
  assert_eq!(lab.broker.ingest_applies(), before);
  assert_eq!(lab.core.live().metric_count("bob", "CAR2"), 0);
  assert!(lab.core.live().metric("alice", "CAR2", "v/b/soc").is_none());
  }

#[tokio::test]
async fn case_variant_subscribe_own_tree()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login(addr, false, "mod", Some("alice"), Some(PASS)).await;
  module.publish_at("ovms/alice/CAR1/metric/v/b/soc", b"63", true).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  let mut app = Client::login(addr, false, "caps", Some("ALICE"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/ALICE/#").await, 0);
  let mut saw = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = app.next_publish(Duration::from_millis(300)).await
    else
      {
      break;
      };
    if msg.payload == b"63"
      {
      assert_eq!(msg.topic, "ovms/ALICE/CAR1/metric/v/b/soc");
      saw = true;
      break;
      }
    }
  assert!(saw);
  let _ = lab;
  }

/// A Drupal-shaped account with one vehicle, the password set the normal way.
async fn add_account(lab: &Lab, username: &str, password: &str, vehicle: &str)
  {
  let user = lab.core.registry().create_user(&NewUser
    {
    username: username.to_string(),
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
  lab.auth.set_password(&user, password, None, 0).await.expect("password");
  let (nonce, ciphertext) = lab.auth.seal_vehicle_password(vehicle, "vehicle-secret").expect("seal");
  lab.core.registry().create_vehicle(&ovms_store::NewVehicle
    {
    vehicle_id: vehicle.to_string(),
    owner_id: user.id,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

/// The next publish whose topic matches, skipping the rest (retained
/// markers travel first).
async fn wait_for(client: &mut Client, topic: &str) -> Option<Incoming>
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  while tokio::time::Instant::now() < deadline
    {
    let msg = client.next_publish(Duration::from_millis(300)).await?;
    if msg.topic == topic
      {
      return Some(msg);
      }
    }
  None
  }

/// SPEC §9.1 and §7.1 (reversed 2026-12-17, gaps G-USERNAME, G-NAME): the
/// MQTT username is the account name, and the Perl server looked Drupal
/// accounts up by name as stored (`AuthDrupal.pm:61-90`), so a name with
/// `@` signs in. In a topic a `+` in a username is written `%2B`, and the
/// server reads it back; a space and `@` travel as they are. The delivered
/// topic carries the encoded spelling whatever the subscription wrote.
#[tokio::test]
async fn mqtt_login_and_topics_with_plus_and_at()
  {
  let (lab, addr) = up().await;
  add_account(&lab, "a@b.c", "at-pass-123", "CARAT").await;
  add_account(&lab, "x+y", "plus-pass-12", "CARPLUS").await;

  // The `@` name signs in as the module's MQTT username, and its topics
  // travel as they are.
  let mut at_module = Client::login_will(addr, false, "CARAT", "a@b.c", "at-pass-123", "ovms/a@b.c/CARAT/metric/s/v3/connected", "no").await;
  assert_eq!(at_module.code, 0, "the `@` username signs in");
  at_module.publish_at("ovms/a@b.c/CARAT/metric/s/v3/connected", b"yes", true).await;
  at_module.publish_at("ovms/a@b.c/CARAT/metric/v/b/soc", b"61", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.hubs().active("a@b.c", "CARAT"), UplinkKind::Mqtt);
  let metric = lab.core.live().metric("a@b.c", "CARAT", "v/b/soc").expect("canonical metric");
  assert_eq!(metric.value, "61");
  let mut at_app = Client::login(addr, false, "at-phone", Some("a@b.c"), Some("at-pass-123")).await;
  assert_eq!(at_app.subscribe("ovms/a@b.c/CARAT/#").await, 0);
  at_module.publish_at("ovms/a@b.c/CARAT/metric/v/b/odometer", b"12", true).await;
  let seen = wait_for(&mut at_app, "ovms/a@b.c/CARAT/metric/v/b/odometer").await.expect("the forward");
  assert_eq!(seen.payload, b"12", "the topic travels as it is");

  // The `+` name signs in; the encoded filter is read back to the
  // canonical name and the metric lands under it.
  let mut plus_module = Client::login_will(addr, false, "CARPLUS", "x+y", "plus-pass-12", "ovms/x%2By/CARPLUS/metric/s/v3/connected", "no").await;
  assert_eq!(plus_module.code, 0, "the `+` username signs in");
  plus_module.publish_at("ovms/x%2By/CARPLUS/metric/s/v3/connected", b"yes", true).await;
  plus_module.publish_at("ovms/x%2By/CARPLUS/metric/v/b/soc", b"50", true).await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  assert_eq!(lab.core.hubs().active("x+y", "CARPLUS"), UplinkKind::Mqtt);
  let metric = lab.core.live().metric("x+y", "CARPLUS", "v/b/soc").expect("canonical metric");
  assert_eq!(metric.value, "50");
  let mut plus = Client::login(addr, false, "plus-phone", Some("x+y"), Some("plus-pass-12")).await;
  assert_eq!(plus.subscribe("ovms/x%2By/CARPLUS/metric/#").await, 0);
  plus_module.publish_at("ovms/x%2By/CARPLUS/metric/v/b/odometer", b"100", true).await;
  let seen = wait_for(&mut plus, "ovms/x%2By/CARPLUS/metric/v/b/odometer").await.expect("the forward");
  assert_eq!(seen.payload, b"100", "the delivered topic is the encoded spelling");

  // A session that subscribed with the raw `+` still receives the encoded
  // wire spelling.
  let mut raw = Client::login(addr, false, "plus-two", Some("x+y"), Some("plus-pass-12")).await;
  assert_eq!(raw.code, 0);
  assert_eq!(raw.subscribe("ovms/x+y/CARPLUS/metric/#").await, 0);
  plus_module.publish_at("ovms/x%2By/CARPLUS/metric/v/b/soc", b"51", true).await;
  // The retained answer for the earlier `50` arrives at subscribe time; the
  // fresh `51` follows it on the same encoded topic.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  let mut seen = None;
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = raw.next_publish(Duration::from_millis(300)).await
      else
      {
      break;
      };
    if msg.topic == "ovms/x%2By/CARPLUS/metric/v/b/soc" && msg.payload == b"51"
      {
      seen = Some(msg);
      break;
      }
    }
  let seen = seen.expect("the forward");
  assert_eq!(seen.topic, "ovms/x%2By/CARPLUS/metric/v/b/soc", "the delivered topic is the encoded spelling");
  let _ = lab;
  }
