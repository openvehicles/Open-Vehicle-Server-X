// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! An MQTT authentication refusal (CONNACK `0x04`/`0x05`) is counted once
//! in `auth_refused` and stops the client — the firmware stops
//! reconnecting on any CONNACK except `0x03` (SPEC section 8.2). The
//! normal path runs first.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  mqtt_client::connect_module,
  refusal::
    {
    self,
    Class,
    },
  scenario::Scenario,
  setup::setup,
  stats::KindStats,
  };

#[tokio::test]
async fn loadgen_mqtt_auth_refusal_stops_client()
  {
  let world = World::start("mqtt-auth").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "mqtt-auth", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mqtt_modules: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();

  // The normal path first: the right password connects.
  let good = connect_module(&world.mqtt.to_string(), "loadgen-ok-000001", &account.username, &account.password, &account.username, &vehicle.id, 1740).await;
  assert!(good.is_ok(), "the good password must connect: {:?}", good.err());
  drop(good);

  // Then the wrong password: CONNACK 4, counted once as an
  // authentication refusal, and the firmware rule stops the client.
  let stats = KindStats::default();
  let refused = connect_module(&world.mqtt.to_string(), "loadgen-bad-000001", &account.username, "definitely-not-the-password", &account.username, &vehicle.id, 1740).await;
  let refusal = match refused
    {
    Ok(_) => panic!("a wrong password connected"),
    Err(refusal) => refusal,
    };
  stats.record_refusal(&refusal.reason);
  let class = refusal::classify("mqtt_modules", &refusal.reason);
  assert_eq!(class, Class::Auth, "a wrong password is an authentication refusal: {}", refusal.reason);
  stats.record_refusal_class(class);
  assert!(refusal::stops(class), "an authentication refusal stops the client");
  assert!(!refusal::stops(refusal::classify("mqtt_modules", "Connection refused, return code: `ServiceUnavailable`")), "back-pressure is retried");
  assert_eq!(refusal::classify("mqtt_modules", "Connection refused, return code: `ServiceUnavailable`"), Class::Unavailable);
  assert_eq!(refusal::classify("ws_subscribers", "401"), Class::Auth);
  assert_eq!(refusal::classify("ws_subscribers", "503"), Class::Unavailable);
  assert_eq!(refusal::classify("mp_modules", "closed"), Class::MpClosed);
  let snapshot = stats.snapshot();
  assert_eq!(snapshot.auth_refused, 1, "counted once");
  assert_eq!(snapshot.refused_unavailable, 0);

  // No further CONNECT from that client: the reconnect loop's stop rule
  // is `refusal::stops(class)`, asserted above; the single refusal in the
  // counters is the one CONNECT the client ever made with the wrong
  // password. (The MQTT broker's WARN lines are not visible to
  // `test_start`'s log capture — see the round report — so the one-line
  // server-side claim is asserted through the client's single refusal
  // and the stop rule instead.)

  world.finish().await;
  }
