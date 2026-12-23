// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MP code → console text for an MQTT module. SPEC §7.4.
//!
//! The cells match the translation table in `docs/api/mp-v2.asyncapi.yaml`
//! (`commandToModule`). A code with no verified text is not published.
//! Code 5 is published and then completed here: the firmware reboots
//! without a `c5` (`v2.cpp:523-527`).

use crate::command::CommandBody;

/// What an MQTT uplink does with one command body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MqttWire
  {
  /// Console text. The module's reply completes the command.
  Send(String),
  /// Console text, then the server completes the command itself.
  SendThen(String),
  /// Answer now. Nothing is published to the module.
  Now
    {
    result: u8,
    output: String,
    },
  /// Codes 30–32. The server answers them. Nothing is published.
  Server,
  }

/// Console-text cell for one table row, exactly as written in the contract.
pub fn console_cell(code: u32) -> Option<&'static str>
  {
  CELLS.iter().find(|(row, _)| *row == code).map(|(_, cell)| *cell)
  }

/// The codes with a table row, for the tests that check each one.
pub fn console_codes() -> impl Iterator<Item = u32>
  {
  CELLS.iter().map(|(code, _)| *code)
  }

/// What the MQTT uplink does with one command body (SPEC §7.4).
pub fn mqtt_wire(body: &CommandBody) -> MqttWire
  {
  match body
    {
    CommandBody::Text(text) => MqttWire::Send(text.clone()),
    CommandBody::Code
      {
      code,
      params,
      } => code_wire(*code, params),
    }
  }

/// Code 5 completes itself on either uplink, after the module has been told.
pub fn completes_itself(body: &CommandBody) -> bool
  {
  matches!(body, CommandBody::Code { code: 5, .. })
  }

/// The console text of one MP code; an untabled code answers `3` at once.
fn code_wire(code: u32, params: &str) -> MqttWire
  {
  match code
    {
    30..=32 => MqttWire::Server,
    5 => MqttWire::SendThen("module reset".to_string()),
    6 => MqttWire::Send("notify raise command info charge.stopped stat".to_string()),
    7 => MqttWire::Send(params.to_string()),
    10 => charge_mode(params),
    11 => MqttWire::Send("charge start".to_string()),
    12 => MqttWire::Send("charge stop".to_string()),
    15 => MqttWire::Send(format!("charge current {params}")),
    18 | 19 => MqttWire::Send("wakeup".to_string()),
    20 => MqttWire::Send(format!("lock {params}")),
    21 => MqttWire::Send(format!("valet {params}")),
    22 => MqttWire::Send(format!("unlock {params}")),
    23 => MqttWire::Send(format!("unvalet {params}")),
    24 => homelink(params),
    25 => MqttWire::Send("charge cooldown".to_string()),
    26 => climate(params),
    49 => MqttWire::Send(format!("cellular cmd {params}")),
    _ => now(3),
    }
  }

/// Code 10: the mode name, or `1` when the mode is not one of the four.
fn charge_mode(params: &str) -> MqttWire
  {
  let mode = params.split(',').next().unwrap_or("").trim();
  let text = match mode
    {
    "0" => "charge mode standard",
    "1" => "charge mode storage",
    "3" => "charge mode range",
    "4" => "charge mode performance",
    _ => return now(1),
    };
  MqttWire::Send(text.to_string())
  }

/// Code 26: on or off, `1` when the value is not a number.
fn climate(params: &str) -> MqttWire
  {
  let value = params.split(',').next().unwrap_or("").trim();
  if value.parse::<i64>().is_err()
    {
    return now(1);
    }
  if value == "0"
    {
    MqttWire::Send("climatecontrol off".to_string())
    }
  else
    {
    MqttWire::Send("climatecontrol on".to_string())
    }
  }

/// Code 24: button 1–3 becomes `homelink 1–3`, `3` for anything else.
fn homelink(params: &str) -> MqttWire
  {
  let value = params.split(',').next().unwrap_or("").trim();
  let Ok(index) = value.parse::<u32>()
  else
    {
    return now(3);
    };
  if index > 2
    {
    return now(3);
    }
  MqttWire::Send(format!("homelink {}", index + 1))
  }

/// Answer at once with an empty output and the given result code.
fn now(result: u8) -> MqttWire
  {
  MqttWire::Now
    {
    result,
    output: String::new(),
    }
  }

const CELLS: &[(u32, &str)] =
  &[
  (1, "**unverified**"),
  (2, "**unverified**"),
  (3, "**unverified**"),
  (4, "**unverified**"),
  (5, "`module reset`"),
  (6, "`notify raise command info charge.stopped stat`"),
  (7, "`{0}`"),
  (8, "**unverified**"),
  (10, "`charge mode standard`, `storage`, `range`, or `performance`"),
  (11, "`charge start`"),
  (12, "`charge stop`"),
  (15, "`charge current {0}`"),
  (16, "**unverified**"),
  (17, "**unverified**"),
  (18, "`wakeup`"),
  (19, "`wakeup`"),
  (20, "`lock {0}`"),
  (21, "`valet {0}`"),
  (22, "`unlock {0}`"),
  (23, "`unvalet {0}`"),
  (24, "`homelink {0+1}`"),
  (25, "`charge cooldown`"),
  (26, "`climatecontrol off` or `climatecontrol on`"),
  (40, "**unverified**"),
  (41, "**unverified**"),
  (49, "`cellular cmd {0}`"),
  ];
