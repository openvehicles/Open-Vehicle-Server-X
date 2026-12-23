// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One MQTT module and one MQTT app against the real broker: the retained
//! `s/v3/connected` = `yes` and the marker reach the app; a live publish
//! arrives unretained; dropping the module's TCP connection without
//! DISCONNECT publishes the will `no`.

mod common;

use common::
  {
  Shape,
  World,
  write_scenario,
  };
use ovms_loadgen::
  {
  mqtt_client::
    {
    connect_app,
    connect_module,
    metric_of_topic,
    metric_topic,
    },
  scenario::Scenario,
  setup::setup,
  };
use rumqttc::
  {
  Event,
  Packet,
  QoS,
  };
use std::time::Duration;

#[tokio::test]
async fn loadgen_mqtt_module_will_and_marker()
  {
  let world = World::start("mqtt-will").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "mqtt-will", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
    {
    mqtt_modules: 1,
    mqtt_apps: 1,
    ..Default::default()
    });
  let scenario = Scenario::load(&scenario_path).expect("scenario");
  let (creds, _) = setup(&scenario, &world.dir.join("state"), None).await.expect("setup");
  let vehicle = creds.vehicles[0].clone();
  let account = creds.users.iter().find(|user| user.username == vehicle.username).expect("owner").clone();

  let mut module = connect_module(&world.mqtt.to_string(), "loadgen-mod-000001", &account.username, &account.password, &account.username, &vehicle.id, 1740).await.expect("module connect");
  module.publish_metric(&metric_topic(&account.username, &vehicle.id, "s.v3.connected"), "yes").await.expect("connected publish");
  module.publish_metric(&metric_topic(&account.username, &vehicle.id, "v.b.soc"), "123456").await.expect("marker publish");
  // The module's session only moves when its loop is polled.
  let (module_client, mut module_loop) = module.split();
  let module_drain = tokio::spawn(async move
    {
    loop
      {
      if module_loop.poll().await.is_err()
        {
        break;
        }
      }
    });
  let module_client = &module_client;

  let mut app = connect_app(&world.mqtt.to_string(), "loadgen-app-000001", &account.username, &account.password, 1740).await.expect("app connect");
  app.subscribe(&format!("ovms/{}/{}/metric/#", account.username, vehicle.id)).await.expect("subscribe");

  // The retained values: `connected` = `yes` and the marker, unchanged.
  let mut saw_yes = false;
  let mut saw_marker = false;
  for _ in 0..50
    {
    match tokio::time::timeout(Duration::from_secs(2), app.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::Publish(publish)))) =>
        {
        let payload = String::from_utf8_lossy(&publish.payload).into_owned();
        match metric_of_topic(&publish.topic).as_deref()
          {
          Some("s.v3.connected") if payload == "yes" => saw_yes = true,
          Some("v.b.soc") if payload == "123456" => saw_marker = true,
          _ =>
            {
            }
          }
        }
      Ok(Ok(_)) =>
        {
        }
      Ok(Err(err)) => panic!("app connection died: {err}"),
      Err(_) =>
        {
        }
      }
    if saw_yes && saw_marker
      {
      break;
      }
    }
  assert!(saw_yes, "the app did not see s/v3/connected = yes");
  assert!(saw_marker, "the app did not see the marker 123456 unchanged");

  // A live publish arrives unretained.
  module_client.publish(&metric_topic(&account.username, &vehicle.id, "v.b.soc"), QoS::AtMostOnce, true, "234567").await.expect("live publish");
  let mut live = None;
  for _ in 0..50
    {
    match tokio::time::timeout(Duration::from_secs(2), app.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::Publish(publish)))) =>
        {
        if metric_of_topic(&publish.topic).as_deref() == Some("v.b.soc")
          {
          live = Some((publish.retain, String::from_utf8_lossy(&publish.payload).into_owned()));
          if !publish.retain
            {
            break;
            }
          }
        }
      Ok(Ok(_)) =>
        {
        }
      Ok(Err(err)) => panic!("app connection died: {err}"),
      Err(_) =>
        {
        }
      }
    }
  assert_eq!(live, Some((false, "234567".to_string())), "the live publish must arrive unretained");

  // Drop the module's TCP connection without DISCONNECT: the will fires.
  module_drain.abort();
  let mut will = None;
  for _ in 0..50
    {
    match tokio::time::timeout(Duration::from_secs(2), app.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::Publish(publish)))) =>
        {
        if metric_of_topic(&publish.topic).as_deref() == Some("s.v3.connected")
          {
          will = Some(String::from_utf8_lossy(&publish.payload).into_owned());
          if will.as_deref() == Some("no")
            {
            break;
            }
          }
        }
      Ok(Ok(_)) =>
        {
        }
      Ok(Err(err)) => panic!("app connection died: {err}"),
      Err(_) =>
        {
        }
      }
    }
  assert_eq!(will.as_deref(), Some("no"), "the will did not publish `no`");
  drop(app);
  world.finish().await;
  }
