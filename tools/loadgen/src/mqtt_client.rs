// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MQTT clients over plain TCP with `rumqttc` (MQTT 3.1.1), the firmware's
//! shape (`docs/api/mqtt-v3.asyncapi.yaml`): CONNECT with the account's
//! username and password, the keepalive from the scenario (the firmware's
//! `updatetime.keepalive`, 29 min by default; the server refuses keepalive 0
//! and anything under 30 s), client id unique per client. A module's will
//! is `ovms/<u>/<v>/metric/s/v3/connected` = `no`, retained, QoS 0; after
//! the CONNACK it publishes that topic as `yes`, retained. Metrics go out
//! as `ovms/<u>/<v>/metric/<path>` (dots are slashes), QoS 0, retained.

use rumqttc::
  {
  AsyncClient,
  Event,
  LastWill,
  MqttOptions,
  Packet,
  QoS,
  };
use std::time::Duration;
use tokio::time::timeout;

/// Why a connect did not become a session: the CONNACK return code or the
/// transport error text.
#[derive(Debug, Clone)]
pub struct Refusal
  {
  pub reason: String,
  }

pub struct MqttLink
  {
  pub client: AsyncClient,
  eventloop: rumqttc::EventLoop,
  }

/// A connected session; the CONNACK (code 0) has arrived. The keepalive
/// is the scenario's `mqtt_keepalive_seconds` (the firmware's
/// `updatetime.keepalive`, 29 min by default).
pub async fn connect(mqtt_address: &str, client_id: &str, username: &str, password: &str, will_topic: Option<&str>, keepalive_seconds: u64) -> Result<MqttLink, Refusal>
  {
  let refused = |reason: String| Refusal
    {
    reason,
    };
  let (host, port) = split_address(mqtt_address)?;
  let mut options = MqttOptions::new(client_id, host, port);
  options.set_credentials(username.to_string(), password.to_string());
  options.set_keep_alive(Duration::from_secs(keepalive_seconds.max(1)));
  if let Some(topic) = will_topic
    {
    options.set_last_will(LastWill
      {
      topic: topic.to_string(),
      message: "no".to_string().into(),
      qos: QoS::AtMostOnce,
      retain: true,
      });
    }
  let (client, mut eventloop) = AsyncClient::new(options, 64);
  loop
    {
    match timeout(Duration::from_secs(20), eventloop.poll()).await
      {
      Ok(Ok(Event::Incoming(Packet::ConnAck(connack)))) =>
        {
        if connack.code != rumqttc::ConnectReturnCode::Success
          {
          return Err(refused(format!("connack {:?}", connack.code)));
          }
        return Ok(MqttLink
          {
          client,
          eventloop,
          });
        }
      Ok(Ok(_)) =>
        {
        }
      Ok(Err(err)) => return Err(refused(format!("{err}"))),
      Err(_) => return Err(refused("connack timeout".to_string())),
      }
    }
  }

/// A module uplink: the will names `metric/s/v3/connected`.
pub async fn connect_module(mqtt_address: &str, client_id: &str, username: &str, password: &str, username_topic: &str, vehicle: &str, keepalive_seconds: u64) -> Result<MqttLink, Refusal>
  {
  let will = format!("ovms/{username_topic}/{vehicle}/metric/s/v3/connected");
  connect(mqtt_address, client_id, username, password, Some(&will), keepalive_seconds).await
  }

/// An app session: no will, no uplink.
pub async fn connect_app(mqtt_address: &str, client_id: &str, username: &str, password: &str, keepalive_seconds: u64) -> Result<MqttLink, Refusal>
  {
  connect(mqtt_address, client_id, username, password, None, keepalive_seconds).await
  }

impl MqttLink
  {
  /// Split into the publish handle and the polling loop. The loop must
  /// be polled (in its own task, typically) or nothing is sent; dropping
  /// the loop closes the TCP connection without a DISCONNECT, which is
  /// how a lost module publishes its will.
  pub fn split(self) -> (AsyncClient, rumqttc::EventLoop)
    {
    (self.client, self.eventloop)
    }

  /// Poll the session. `Err` means the connection is gone; the error text
  /// (which carries the CONNACK code, if that was the refusal) is what
  /// the counters record.
  pub async fn poll(&mut self) -> Result<Event, String>
    {
    self.eventloop.poll().await.map_err(|err| err.to_string())
    }

  /// Publish a metric, QoS 0, retained. `&mut self` keeps the future
  /// `Send`: `EventLoop` owns a `dyn AsyncReadWrite`, which is `Send`
  /// but not `Sync`.
  pub async fn publish_metric(&mut self, topic: &str, payload: &str) -> Result<(), String>
    {
    self.client.publish(topic, QoS::AtMostOnce, true, payload).await.map_err(|err| format!("publish: {err}"))
    }

  /// Publish one metric of a long burst: the enqueue races against the
  /// event loop's polls, so a burst longer than the client queue (64)
  /// cannot block forever.
  pub async fn publish_metric_draining(&mut self, topic: &str, payload: &str) -> Result<(), String>
    {
    let client = self.client.clone();
    let mut enqueue = Box::pin(client.publish(topic, QoS::AtMostOnce, true, payload));
    loop
      {
      tokio::select!
        {
        sent = &mut enqueue => return sent.map_err(|err| format!("publish: {err}")),
        event = self.poll() =>
          {
          event?;
          }
        }
      }
    }

  pub async fn subscribe(&mut self, filter: &str) -> Result<(), String>
    {
    self.client.subscribe(filter, QoS::AtMostOnce).await.map_err(|err| format!("subscribe: {err}"))
    }
  }

/// `ovms/<u>/<v>/metric/<path>`.
pub fn metric_topic(username: &str, vehicle: &str, metric: &str) -> String
  {
  format!("ovms/{username}/{vehicle}/metric/{}", metric.replace('.', "/"))
  }

/// The metric name of a delivered topic, `v/b/soc` becomes `v.b.soc`.
pub fn metric_of_topic(topic: &str) -> Option<String>
  {
  let rest = topic.splitn(4, '/').nth(3)?;
  let (_prefix, path) = rest.split_once("metric/")?;
  Some(path.replace('/', "."))
  }

fn split_address(address: &str) -> Result<(String, u16), Refusal>
  {
  let refused = |reason: String| Refusal
    {
    reason,
    };
  let (host, port) = address.rsplit_once(':').ok_or_else(|| refused(format!("mqtt address {address} has no port")))?;
  let port = port.parse::<u16>().map_err(|err| refused(format!("mqtt address {address}: {err}")))?;
  Ok((host.to_string(), port))
  }
