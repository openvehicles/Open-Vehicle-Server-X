// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! An MQTT app that subscribes after a marker was published receives the
//! retained value (retain flag set) and records no latency sample for it;
//! the next live publish (retain flag clear) records one.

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
async fn loadgen_mqtt_app_ignores_retained()
  {
  let world = World::start("mqtt-retained").await;
  let scenario_path = write_scenario(&world.dir, &world.password_file(), "mqtt-retained", &world.mp.to_string(), &world.mqtt.to_string(), &world.http.to_string(), &Shape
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
  module.publish_metric(&metric_topic(&account.username, &vehicle.id, "v.b.soc"), "111111").await.expect("first marker");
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

  // The app subscribes after the publish: what it gets is the retained
  // store, and a retained delivery is not a latency sample.
  let mut app = connect_app(&world.mqtt.to_string(), "loadgen-app-000001", &account.username, &account.password, 1740).await.expect("app connect");
  app.subscribe(&format!("ovms/{}/{}/metric/#", account.username, vehicle.id)).await.expect("subscribe");
  let mut samples: Vec<(bool, String)> = Vec::new();
  let mut got_retained = false;
  for _ in 0..50
    {
    match tokio::time::timeout(Duration::from_secs(2), app.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::Publish(publish)))) =>
        {
        if metric_of_topic(&publish.topic).as_deref() == Some("v.b.soc")
          {
          samples.push((publish.retain, String::from_utf8_lossy(&publish.payload).into_owned()));
          if publish.retain
            {
            got_retained = true;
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
  assert!(got_retained, "the app did not receive the retained marker");
  assert_eq!(samples, vec![(true, "111111".to_string())], "the retained delivery must be the only one so far");

  // The next live publish is a sample: retain flag clear.
  module_client.publish(&metric_topic(&account.username, &vehicle.id, "v.b.soc"), QoS::AtMostOnce, true, "222222").await.expect("live marker");
  for _ in 0..50
    {
    match tokio::time::timeout(Duration::from_secs(2), app.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::Publish(publish)))) =>
        {
        if metric_of_topic(&publish.topic).as_deref() == Some("v.b.soc")
          {
          samples.push((publish.retain, String::from_utf8_lossy(&publish.payload).into_owned()));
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
  assert_eq!(samples, vec![(true, "111111".to_string()), (false, "222222".to_string())], "exactly one live sample, the retained one excluded");
  module_drain.abort();
  drop(app);
  world.finish().await;
  }
