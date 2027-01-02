// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The settings of the demo car: what `config list` shows and `config set`
//! takes. Everybody shares them, so a value is one of a few words or a
//! number in range, never free text, and each returns to its usual value a
//! day after its last change.

use std::collections::BTreeMap;

use Kind::
  {
  Fixed,
  Number,
  Whole,
  YesNo,
  };

const DAY: i64 = 86_400_000;

pub const PARAMS: &[(&str, &str)] =
  &[
  ("auto", "Auto start configuration"),
  ("notify", "Notification filters"),
  ("ota", "OTA setup and status"),
  ("vehicle", "Vehicle"),
  ("xdemo", "Demo car"),
  ];

#[derive(Debug, Clone, Copy)]
enum Kind
  {
  YesNo,
  Number(f64, f64),
  Whole(f64, f64),
  Fixed,
  }

struct Setting
  {
  param: &'static str,
  key: &'static str,
  usual: &'static str,
  kind: Kind,
  }

const fn setting(param: &'static str, key: &'static str, usual: &'static str, kind: Kind) -> Setting
  {
  Setting
    {
    param,
    key,
    usual,
    kind,
    }
  }

const SETTINGS: &[Setting] =
  &[
  setting("auto", "ota", "no", YesNo),
  setting("auto", "vehicle.type", "DEMO", Fixed),
  setting("notify", "log.trip.storetime", "30", Whole(0.0, 365.0)),
  setting("ota", "auto.allow.modem", "no", YesNo),
  setting("ota", "auto.hour", "2", Whole(0.0, 23.0)),
  setting("ota", "tag", "main", Fixed),
  setting("vehicle", "carbits", "0", Whole(0.0, 255.0)),
  setting("vehicle", "climate.precondition", "yes", YesNo),
  setting("vehicle", "id", "DEMO", Fixed),
  setting("vehicle", "minsoc", "0", Whole(0.0, 100.0)),
  setting("vehicle", "stream", "0", Whole(0.0, 60.0)),
  setting("vehicle", "timezone", "HKT-8", Fixed),
  setting("vehicle", "tpms.fl", "0", Whole(0.0, 3.0)),
  setting("vehicle", "tpms.fr", "1", Whole(0.0, 3.0)),
  setting("vehicle", "tpms.rl", "2", Whole(0.0, 3.0)),
  setting("vehicle", "tpms.rr", "3", Whole(0.0, 3.0)),
  setting("vehicle", "valet.alarmdistance", "200", Number(0.0, 10000.0)),
  setting("xdemo", "autostop", "yes", YesNo),
  setting("xdemo", "cabintemp", "22", Number(16.0, 30.0)),
  setting("xdemo", "suffrange", "0", Number(0.0, 1000.0)),
  setting("xdemo", "suffsoc", "80", Number(0.0, 100.0)),
  setting("xdemo", "tpms.alert.enable", "yes", YesNo),
  setting("xdemo", "tpms.front.pressure", "230", Number(170.0, 350.0)),
  setting("xdemo", "tpms.rear.pressure", "240", Number(170.0, 350.0)),
  setting("xdemo", "tpms.value.alert", "70", Number(30.0, 120.0)),
  setting("xdemo", "tpms.value.warn", "40", Number(10.0, 60.0)),
  ];

#[derive(Default)]
pub struct Settings
  {
  changed: BTreeMap<(&'static str, &'static str), (String, i64)>,
  }

impl Settings
  {
  /// The value of a setting; empty for one that does not exist.
  pub fn get(&self, param: &str, key: &str) -> &str
    {
    let Some(found) = find(param, key)
    else
      {
      return "";
      };
    self.changed.get(&(found.param, found.key)).map_or(found.usual, |(value, _)| value.as_str())
    }

  pub fn number(&self, param: &str, key: &str) -> f64
    {
    self.get(param, key).parse().unwrap_or(0.0)
    }

  pub fn yes(&self, param: &str, key: &str) -> bool
    {
    self.get(param, key) == "yes"
    }

  /// Every setting of a parameter with its value.
  pub fn list(&self, param: &str) -> Vec<(&'static str, String)>
    {
    SETTINGS.iter().filter(|item| item.param == param).map(|item| (item.key, self.get(item.param, item.key).to_string())).collect()
    }

  /// Checks and stores one value. The answer on a refusal never repeats it.
  pub fn set(&mut self, param: &str, key: &str, value: &str, now: i64) -> Result<(), &'static str>
    {
    let found = find(param, key).ok_or("parameter not found")?;
    let value = match found.kind
      {
      Fixed => return Err("parameter is not writeable"),
      YesNo => match value
        {
        "yes" | "true" | "on" | "1" => "yes".to_string(),
        "no" | "false" | "off" | "0" => "no".to_string(),
        _ => return Err("value not allowed, use yes or no"),
        },
      Number(min, max) | Whole(min, max) =>
        {
        let plain = value.len() <= 8 && value.bytes().all(|byte| byte.is_ascii_digit() || (byte == b'.' && matches!(found.kind, Number(..))));
        let number = value.parse::<f64>().ok().filter(|number| plain && (min..=max).contains(number)).ok_or("value not allowed")?;
        number.to_string()
        }
      };
    self.changed.insert((found.param, found.key), (value, now));
    Ok(())
    }

  /// Back to the usual value. `false` when there is no such setting.
  pub fn remove(&mut self, param: &str, key: &str) -> bool
    {
    find(param, key).is_some_and(|found|
      {
      self.changed.remove(&(found.param, found.key));
      true
      })
    }

  /// Forgets what was changed more than a day ago.
  pub fn expire(&mut self, now: i64)
    {
    self.changed.retain(|_, (_, at)| now - *at < DAY);
    }
  }

fn find(param: &str, key: &str) -> Option<&'static Setting>
  {
  SETTINGS.iter().find(|item| item.param == param && item.key == key)
  }
