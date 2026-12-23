// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Classifying a refusal the way acceptance 3 needs: "server unavailable"
//! back-pressure is expected and retryable; an authentication refusal to
//! a device is a failure and stops the client, as the firmware does
//! (SPEC section 8.2: it stops reconnecting on any CONNACK except `0x03`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class
  {
  /// MQTT CONNACK `0x03`, HTTP/WS `503`.
  Unavailable,
  /// MQTT CONNACK `0x04`/`0x05`, HTTP/WS `401`.
  Auth,
  /// MP cannot tell a bad digest from overload on the wire: both are a
  /// close before the server's welcome line. Counted separately and
  /// named honestly in the report.
  MpClosed,
  /// Any other refusal code.
  Other,
  }

/// `kind` is the scenario client kind (`mp_modules`, `mqtt_modules`, …);
/// `reason` is the refusal reason the client recorded.
pub fn classify(kind: &str, reason: &str) -> Class
  {
  if kind.starts_with("mqtt")
    {
    // rumqttc reports a refused CONNACK as `Connection refused, return
    // code: `ServiceUnavailable`` (Debug of `ConnectReturnCode`:
    // Success/RefusedProtocolVersion/BadClientId/ServiceUnavailable/
    // BadUserNamePassword/NotAuthorized = 0x00..0x05).
    if reason.contains("ServiceUnavailable")
      {
      Class::Unavailable
      }
    else if reason.contains("BadUserNamePassword") || reason.contains("NotAuthorized")
      {
      Class::Auth
      }
    else
      {
      Class::Other
      }
    }
  else if kind == "ws_subscribers" || kind == "v1_pollers"
    {
    let text = reason.trim_start();
    if text.starts_with("401")
      {
      Class::Auth
      }
    else if text.starts_with("503")
      {
      Class::Unavailable
      }
    else
      {
      Class::Other
      }
    }
  else
    {
    // MP kinds: a close before the welcome line; the wire cannot tell
    // "server unavailable" from a bad digest (the server just closes).
    Class::MpClosed
    }
  }

/// Whether the reconnect loop stops the client for good on this class.
pub fn stops(class: Class) -> bool
  {
  matches!(class, Class::Auth)
  }
