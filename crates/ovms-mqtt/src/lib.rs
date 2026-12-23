// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Embedded rmqtt. This crate accepts streams the server has already capped,
//! proxied, and unwrapped. It does not open rmqtt's own listeners.
//!
//! A will whose topic [`access::publish`] would not allow is refused at
//! CONNECT with `NotAuthorized`: MQTT 5 CONNACK `0x87`, MQTT 3.1 and 3.1.1
//! CONNACK `0x05`. A retained will is accepted: `LiveStoreRetain::enable`
//! is true before any listener starts.
//!
//! Builder limits are copied for each new connection, so
//! `limits.mqtt_connections`, `limits.mqtt_connect_seconds`,
//! `[mqtt] message_expiry_interval`, and `max_session_expiry_interval`
//! apply on reload without a restart.
//! Packet size, in-flight, queue length, subscriptions, topic aliases,
//! and the 30 s keepalive floor are the SPEC §14 constants. Listen
//! addresses stay on the reload refusal list. The `ServerContext` worker
//! count is fixed when the process starts and is not a config key.

mod access;
mod broker;
mod commands;
mod hooks;
mod notify;
mod presence;
mod project;
mod retain;

pub use access::
  {
  client_id,
  publish,
  subscribe,
  Publish,
  VehicleHit,
  };
pub use broker::
  {
  Broker,
  Limits,
  MqttSlot,
  };
