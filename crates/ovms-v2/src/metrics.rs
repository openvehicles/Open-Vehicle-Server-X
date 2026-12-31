// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MP records to firmware `AsString` metrics, and back.
//!
//! Distances and speeds use the record's units. `D` index 8 (`v.p.speed`) is
//! never converted (`ovms_server_v2.cpp:1852`). Integer miles use
//! `miles * 4023 / 2500` (`ovms_metrics.cpp:255-257`). A float mile or mph
//! value uses `* 1.609347` (`ovms_metrics.cpp:259-261`). Unpacking is always
//! to kilometres; rendering honours the module's own units (`render_metrics`
//! stays kilometres, `render_metrics_in` takes the unit, SPEC §7.1). Login
//! order is `F`, `S`, then the other codes ascending (`DbDBI.pm:271`,
//! `FIELD(m_code,"S","F") DESC, m_code ASC`).

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit
  {
  Km,
  Miles,
  }

impl Unit
  {
  /// `M` is miles, anything else (including `K` and empty) is kilometres.
  pub fn parse(text: &str) -> Self
    {
    if text.eq_ignore_ascii_case("M")
      {
      Self::Miles
      }
    else
      {
      Self::Km
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpacked
  {
  pub code: u8,
  pub metrics: Vec<(String, String)>,
  pub tyres: Option<Tyres>,
  pub dropped: bool,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tyres
  {
  pub names: Vec<String>,
  pub pressure: Section,
  pub temp: Section,
  pub health: Section,
  pub alert: Section,
  pub map: Option<Vec<String>>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section
  {
  pub values: Vec<String>,
  pub valid: String,
  }

#[derive(Clone, Copy)]
/// How one record column maps to a metric name and what conversion applies.
enum Shape
  {
  Text,
  Bool,
  Tenths
    {
    distance: bool,
    },
  Hex,
  Encoded,
  Cooling,
  Substate,
  Fresh,
  Bits(&'static [DoorBit]),
  Keep,
  Psi,
  MilesInt,
  MilesFloat,
  Signal,
  Raw,
  }

#[derive(Clone, Copy)]
/// One flag bit of a door/status bitmask and the metric it feeds.
struct DoorBit
  {
  mask: u8,
  metric: &'static str,
  }

/// One record column: its metric name, or the `v2.<code>.<index>` fallback
/// when the module owns the slot.
struct Slot
  {
  name: &'static str,
  shape: Shape,
  }

const DOORS1: &[DoorBit] =
  &[
  DoorBit { mask: 0x01, metric: "v.d.fl" },
  DoorBit { mask: 0x02, metric: "v.d.fr" },
  DoorBit { mask: 0x04, metric: "v.d.cp" },
  DoorBit { mask: 0x08, metric: "v.c.pilot" },
  DoorBit { mask: 0x10, metric: "v.c.charging" },
  DoorBit { mask: 0x40, metric: "v.e.handbrake" },
  DoorBit { mask: 0x80, metric: "v.e.on" },
  ];

const DOORS2: &[DoorBit] =
  &[
  DoorBit { mask: 0x08, metric: "v.e.locked" },
  DoorBit { mask: 0x10, metric: "v.e.valet" },
  DoorBit { mask: 0x20, metric: "v.e.headlights" },
  DoorBit { mask: 0x40, metric: "v.d.hood" },
  DoorBit { mask: 0x80, metric: "v.d.trunk" },
  ];

const DOORS3: &[DoorBit] =
  &[
  DoorBit { mask: 0x01, metric: "v.e.awake" },
  DoorBit { mask: 0x02, metric: "v.e.cooling" },
  DoorBit { mask: 0x40, metric: "v.e.c.login" },
  DoorBit { mask: 0x80, metric: "v.e.c.config" },
  ];

const DOORS4: &[DoorBit] =
  &[
  DoorBit { mask: 0x02, metric: "v.e.alarm" },
  ];

const DOORS5: &[DoorBit] =
  &[
  DoorBit { mask: 0x01, metric: "v.d.rl" },
  DoorBit { mask: 0x02, metric: "v.d.rr" },
  DoorBit { mask: 0x10, metric: "v.e.charging12v" },
  DoorBit { mask: 0x20, metric: "v.e.aux12v" },
  DoorBit { mask: 0x80, metric: "v.e.hvac" },
  ];

/// A slot with a name and a conversion shape.
fn slot(name: &'static str, shape: Shape) -> Slot
  {
  Slot
    {
    name,
    shape,
    }
  }

/// The `S` record field table, column by column (`ovms_server_v2.cpp`).
fn stat() -> Vec<Slot>
  {
  vec![
    slot("v.b.soc", Shape::Text),
    slot("", Shape::Keep),
    slot("v.c.voltage", Shape::Text),
    slot("v.c.current", Shape::Text),
    slot("v.c.state", Shape::Text),
    slot("v.c.mode", Shape::Text),
    slot("v.b.range.ideal", Shape::MilesInt),
    slot("v.b.range.est", Shape::MilesInt),
    slot("v.c.climit", Shape::Text),
    slot("v.c.time", Shape::Text),
    slot("", Shape::Keep),
    slot("v.c.kwh", Shape::Tenths { distance: false }),
    slot("v.c.substate", Shape::Substate),
    slot("", Shape::Keep),
    slot("", Shape::Keep),
    slot("v.c.timermode", Shape::Bool),
    slot("v.c.timerstart", Shape::Text),
    slot("", Shape::Keep),
    slot("v.b.cac", Shape::Text),
    slot("v.c.duration.full", Shape::Text),
    slot("", Shape::Keep),
    slot("v.c.limit.range", Shape::MilesInt),
    slot("v.c.limit.soc", Shape::Text),
    slot("v.e.cooling", Shape::Cooling),
    slot("", Shape::Keep),
    slot("", Shape::Keep),
    slot("", Shape::Keep),
    slot("v.c.duration.range", Shape::Text),
    slot("v.c.duration.soc", Shape::Text),
    slot("v.b.range.full", Shape::MilesInt),
    slot("", Shape::Keep),
    slot("", Shape::Keep),
    slot("v.b.voltage", Shape::Text),
    slot("v.b.soh", Shape::Text),
    slot("v.c.power", Shape::Text),
    slot("v.c.efficiency", Shape::Text),
    slot("v.b.current", Shape::Text),
    slot("v.b.range.speed", Shape::MilesFloat),
    slot("v.c.kwh.grid", Shape::Text),
    slot("v.c.kwh.grid.total", Shape::Text),
    slot("v.b.capacity", Shape::Text),
    slot("v.c.timestamp", Shape::Text),
  ]
  }

/// The `L` record field table (location and drive data).
fn gps() -> Vec<Slot>
  {
  vec![
    slot("v.p.latitude", Shape::Text),
    slot("v.p.longitude", Shape::Text),
    slot("v.p.direction", Shape::Text),
    slot("v.p.altitude", Shape::Text),
    slot("v.p.gpslock", Shape::Bool),
    slot("v.p.gpsstale", Shape::Fresh),
    slot("v.p.speed", Shape::MilesFloat),
    slot("v.p.trip", Shape::Tenths { distance: true }),
    slot("v.e.drivemode", Shape::Hex),
    slot("v.b.power", Shape::Text),
    slot("v.b.energy.used", Shape::Text),
    slot("v.b.energy.recd", Shape::Text),
    slot("v.i.power", Shape::Text),
    slot("v.i.efficiency", Shape::Text),
    slot("v.p.gpsmode", Shape::Text),
    slot("v.p.satcount", Shape::Text),
    slot("v.p.gpshdop", Shape::Text),
    slot("v.p.gpsspeed", Shape::MilesFloat),
    slot("v.p.gpssq", Shape::Text),
  ]
  }

/// The `D` record field table (environment, doors, and 12 V system).
fn environment() -> Vec<Slot>
  {
  vec![
    slot("", Shape::Bits(DOORS1)),
    slot("", Shape::Bits(DOORS2)),
    slot("", Shape::Keep),
    slot("v.i.temp", Shape::Text),
    slot("v.m.temp", Shape::Text),
    slot("v.b.temp", Shape::Text),
    slot("v.p.trip", Shape::Tenths { distance: true }),
    slot("v.p.odometer", Shape::Tenths { distance: true }),
    slot("v.p.speed", Shape::Raw),
    slot("v.e.parktime", Shape::Text),
    slot("v.e.temp", Shape::Text),
    slot("", Shape::Bits(DOORS3)),
    slot("", Shape::Keep),
    slot("", Shape::Keep),
    slot("v.b.12v.voltage", Shape::Text),
    slot("", Shape::Bits(DOORS4)),
    slot("v.b.12v.voltage.ref", Shape::Text),
    slot("", Shape::Bits(DOORS5)),
    slot("v.c.temp", Shape::Text),
    slot("v.b.12v.current", Shape::Text),
    slot("v.e.cabintemp", Shape::Text),
  ]
  }

/// The `F` record field table (firmware, VIN, and network identity).
fn firmware() -> Vec<Slot>
  {
  vec![
    slot("m.version", Shape::Encoded),
    slot("v.vin", Shape::Encoded),
    slot("m.net.sq", Shape::Signal),
    slot("", Shape::Keep),
    slot("v.type", Shape::Encoded),
    slot("m.net.provider", Shape::Encoded),
    slot("v.e.serv.range", Shape::Text),
    slot("v.e.serv.time", Shape::Text),
    slot("m.hardware", Shape::Encoded),
    slot("m.net.mdm.mode", Shape::Encoded),
    slot("m.net.type", Shape::Encoded),
  ]
  }

/// The `X` record field table (generator / RE generative data).
fn generator() -> Vec<Slot>
  {
  vec![
    slot("v.g.generating", Shape::Bool),
    slot("v.g.pilot", Shape::Bool),
    slot("v.g.voltage", Shape::Text),
    slot("v.g.current", Shape::Text),
    slot("v.g.power", Shape::Text),
    slot("v.g.efficiency", Shape::Text),
    slot("v.g.type", Shape::Text),
    slot("v.g.state", Shape::Text),
    slot("v.g.substate", Shape::Text),
    slot("v.g.mode", Shape::Text),
    slot("v.g.climit", Shape::Text),
    slot("v.g.limit.range", Shape::MilesInt),
    slot("v.g.limit.soc", Shape::Text),
    slot("v.g.kwh", Shape::Text),
    slot("v.g.kwh.grid", Shape::Text),
    slot("v.g.kwh.grid.total", Shape::Text),
    slot("v.g.time", Shape::Text),
    slot("v.g.timermode", Shape::Bool),
    slot("v.g.timerstart", Shape::Text),
    slot("v.g.duration.empty", Shape::Text),
    slot("v.g.duration.range", Shape::Text),
    slot("v.g.duration.soc", Shape::Text),
    slot("v.g.temp", Shape::Text),
    slot("v.g.timestamp", Shape::Text),
  ]
  }

/// The `W` record field table (tyre pressures per corner).
fn tpms() -> Vec<Slot>
  {
  vec![
    slot("v.tp.fr.p", Shape::Psi),
    slot("v.tp.fr.t", Shape::Text),
    slot("v.tp.rr.p", Shape::Psi),
    slot("v.tp.rr.t", Shape::Text),
    slot("v.tp.fl.p", Shape::Psi),
    slot("v.tp.fl.t", Shape::Text),
    slot("v.tp.rl.p", Shape::Psi),
    slot("v.tp.rl.t", Shape::Text),
    slot("", Shape::Keep),
  ]
  }

/// The field table for a record code, or `None` for codes without one.
fn table(code: u8) -> Option<Vec<Slot>>
  {
  match code
    {
    b'S' => Some(stat()),
    b'L' => Some(gps()),
    b'D' => Some(environment()),
    b'F' => Some(firmware()),
    b'X' => Some(generator()),
    b'W' => Some(tpms()),
    _ => None,
    }
  }

const MI_NUM: i64 = 4023;
const MI_DEN: i64 = 2500;
const MI_F: f64 = 1.609347;
const PSI_TO_KPA: f64 = 6.894757293168361;
const KPA_TO_PSI: f64 = 0.14503773773020923;

/// Every record table that contains this metric. `v2.<code>` names belong to that code only.
/// A standard name can sit in more than one table (`v.p.speed` is in `L` and `D`).
pub fn codes_for_metric(name: &str) -> Vec<u8>
  {
  if let Some(rest) = name.strip_prefix("v2.")
    {
    let mut chars = rest.chars();
    let Some(code) = chars.next()
    else
      {
      return Vec::new();
      };
    if !code.is_ascii_alphanumeric()
      {
      return Vec::new();
      }
    let tail: String = chars.collect();
    if tail.is_empty() || (tail.starts_with('.') && tail[1..].chars().all(|item| item.is_ascii_digit()))
      {
      return vec![code as u8];
      }
    return Vec::new();
    }
  let mut found = Vec::new();
  for code in *b"SDLFWX"
    {
    let Some(fields) = table(code)
    else
      {
      continue;
      };
    let hit = fields.iter().any(|field|
      {
      field.name == name || matches!(field.shape, Shape::Bits(bits) if bits.iter().any(|bit| bit.metric == name))
      });
    if hit
      {
      found.push(code);
      }
    }
  if matches!(name, "v.t.pressure" | "v.t.temp" | "v.t.health" | "v.t.alert")
    {
    found.push(b'Y');
    }
  // The two derived `S` columns (`v2.cpp`): `v.e.cooling` is `S` index 23
  // read inverted, `v.c.substate` is `S` index 12 decoded. They are part of
  // the record the way any field-table name is.
  if matches!(name, "v.e.cooling" | "v.c.substate")
    {
    found.push(b'S');
    }
  found
  }

/// Which record owns this metric name. The first table in `SDLFWX` wins when a name is shared.
pub fn code_for_metric(name: &str) -> Option<u8>
  {
  codes_for_metric(name).into_iter().next()
  }

/// `F`, then `S`, then the other codes ascending.
pub fn login_order(codes: &[u8]) -> Vec<u8>
  {
  let mut codes = codes.to_vec();
  codes.sort_by_key(|code|
    {
    let rank = match *code
      {
      b'F' => 0u8,
      b'S' => 1,
      _ => 2,
      };
    (rank, *code)
    });
  codes
  }

/// The four wheel positions a module without a `Y` name list is assumed to use.
pub fn default_wheels() -> [&'static str; 4]
  {
  ["fl", "fr", "rl", "rr"]
  }

/// Unpack one MP record payload into named metrics. Table codes use their
/// field table, `Y` uses the tyre layout, message codes unpack to nothing,
/// and anything else is kept verbatim as `v2.<code>`.
pub fn unpack(code: u8, payload: &str, units: Unit) -> Unpacked
  {
  if !code.is_ascii_alphanumeric()
    {
    return Unpacked
      {
      code,
      metrics: Vec::new(),
      tyres: None,
      dropped: true,
      };
    }
  if code == b'Y'
    {
    return unpack_tyres(payload);
    }
  if let Some(fields) = table(code)
    {
    return unpack_table(code, payload, units, &fields);
    }
  if is_message(code)
    {
    return Unpacked
      {
      code,
      metrics: Vec::new(),
      tyres: None,
      dropped: false,
      };
    }
  Unpacked
    {
    code,
    metrics: vec![(format!("v2.{}", code as char), payload.to_string())],
    tyres: None,
    dropped: false,
    }
  }

/// Codes the session layer consumes as messages, never as opaque metrics.
fn is_message(code: u8) -> bool
  {
  matches!(code, b'P' | b'H' | b'h' | b'g' | b'G' | b'A' | b'a' | b'E' | b'C' | b'c' | b'Z' | b'T' | b'f' | b'p')
  }

/// Split the CSV payload into columns and feed each through its slot.
/// `S` index 1 picks the record's units, and the `performance,,` quirk in
/// older firmwares is normalised away first.
fn unpack_table(code: u8, payload: &str, mut units: Unit, fields: &[Slot]) -> Unpacked
  {
  let fixed = if code == b'S'
    {
    payload.replacen(",performance,,", ",performance,", 1)
    }
  else
    {
    payload.to_string()
    };
  let columns = split_csv(&fixed);
  if code == b'S'
    && let Some(mark) = columns.get(1)
    {
    units = Unit::parse(mark);
    }
  let mut metrics = Vec::new();
  for (index, field) in fields.iter().enumerate()
    {
    let Some(wire) = columns.get(index)
    else
      {
      break;
      };
    metrics.extend(read_field(code, index, field, wire, units));
    }
  Unpacked
    {
    code,
    metrics,
    tyres: None,
    dropped: false,
    }
  }

/// Convert one wire column per its slot's shape; emits one metric, or one
/// per set bit for a bitmask slot.
fn read_field(code: u8, index: usize, field: &Slot, wire: &str, units: Unit) -> Vec<(String, String)>
  {
  let miles = units == Unit::Miles;
  match field.shape
    {
    Shape::Keep => vec![(v2_name(code, index), wire.to_string())],
    Shape::Text => vec![(field.name.to_string(), wire.to_string())],
    Shape::Bool => vec![(field.name.to_string(), yes_no(wire == "1"))],
    Shape::Tenths { distance } => vec![(field.name.to_string(), tenths_in(wire, distance && miles))],
    Shape::Hex => vec![(field.name.to_string(), from_hex(wire))],
    Shape::Encoded => vec![(field.name.to_string(), wire.replace(';', ","))],
    Shape::Cooling => vec![("v.e.cooling".to_string(), yes_no(wire == "0"))],
    Shape::Substate => vec![("v.c.substate".to_string(), substate_word(wire))],
    Shape::Fresh => vec![(field.name.to_string(), yes_no(wire == "0"))],
    Shape::Bits(bits) =>
      {
      let flags = wire.parse::<u32>().unwrap_or(0);
      bits.iter().map(|bit| (bit.metric.to_string(), yes_no(flags & u32::from(bit.mask) != 0))).collect()
      }
    Shape::Psi => vec![(field.name.to_string(), format_f(wire.parse::<f64>().unwrap_or(0.0) * PSI_TO_KPA))],
    Shape::MilesInt => vec![(field.name.to_string(), miles_int(wire, miles))],
    Shape::MilesFloat => vec![(field.name.to_string(), miles_float(wire, miles))],
    Shape::Signal => vec![(field.name.to_string(), signal_dbm(wire))],
    Shape::Raw => vec![(field.name.to_string(), wire.to_string())],
    }
  }

/// Render one unpacked record back to its wire form, in the units it was
/// unpacked with — the inverse of [`unpack`].
pub fn render(record: &Unpacked) -> String
  {
  if let Some(tyres) = &record.tyres
    {
    return render_tyres(tyres);
    }
  let map = record.metrics.iter().cloned().collect::<HashMap<_, _>>();
  render_metrics(record.code, |name| map.get(name).cloned())
  }

/// Render in kilometres, the native store unit (SPEC §7.1). The MP app and
/// v1 paths use [`render_metrics_in`] to honour the module's own units.
pub fn render_metrics(code: u8, get: impl Fn(&str) -> Option<String>) -> String
  {
  render_metrics_in(code, get, Unit::Km)
  }

/// SPEC §7.1 (Perl parity, `ApiV2.pm:1228-1231`): the record is rendered in
/// the module's own units. With `M`, the distance and speed fields that
/// `unpack` converted to km are converted back with the inverse conversion,
/// rounded to the resolution the module sent, and index 1 of `S` is written
/// `M`. `D` index 8 is never converted, as on unpack (`Raw` there).
pub fn render_metrics_in(code: u8, get: impl Fn(&str) -> Option<String>, units: Unit) -> String
  {
  if code == b'Y'
    {
    return render_default_tyres(&get);
    }
  if code == b'V' || table(code).is_none()
    {
    return get(&format!("v2.{}", code as char)).unwrap_or_default();
    }
  let fields = table(code).unwrap_or_default();
  let mut columns = Vec::new();
  for (index, field) in fields.iter().enumerate()
    {
    columns.push(write_field(code, index, field, units, &get));
    }
  columns.join(",")
  }

/// One metric value lookup for the render pass.
fn write_field(code: u8, index: usize, field: &Slot, units: Unit, get: &impl Fn(&str) -> Option<String>) -> String
  {
  let miles = units == Unit::Miles;
  if code == b'S'
    {
    match index
      {
      1 => return if miles { "M".to_string() } else { "K".to_string() },
      13 => return derive_state(get),
      14 => return derive_mode(get),
      20 => return derive_duration(get),
      31 => return derive_power(get),
      _ => {}
      }
    }
  match field.shape
    {
    Shape::Keep => get(&v2_name(code, index)).unwrap_or_else(|| "0".to_string()),
    Shape::Signal => signal_wire(&get(field.name).unwrap_or_default()),
    Shape::Text | Shape::Raw => get(field.name).unwrap_or_else(|| "0".to_string()),
    Shape::Bool =>
      {
      if get(field.name).as_deref() == Some("yes")
        {
        "1".to_string()
        }
      else
        {
        "0".to_string()
        }
      }
    Shape::Tenths { .. } =>
      {
      let raw = get(field.name).unwrap_or_else(|| "0".to_string());
      if matches!(field.shape, Shape::Tenths { distance: true }) && miles
        {
        tenths_miles_out(&raw)
        }
      else
        {
        to_tenths(&raw)
        }
      }
    Shape::Hex => to_hex(&get(field.name).unwrap_or_else(|| "0".to_string())),
    // Text the module does not know is empty on the wire, never `0`: a saved
    // `0` would come back as the VIN or the network of the vehicle.
    Shape::Encoded => get(field.name).unwrap_or_default().replace(',', ";"),
    Shape::Cooling =>
      {
      if get("v.e.cooling").as_deref() == Some("yes")
        {
        "0".to_string()
        }
      else
        {
        "-1".to_string()
        }
      }
    Shape::Substate => substate_key(&get("v.c.substate").unwrap_or_default()),
    Shape::Fresh =>
      {
      if get(field.name).as_deref() == Some("yes")
        {
        "0".to_string()
        }
      else
        {
        "1".to_string()
        }
      }
    Shape::Bits(bits) =>
      {
      let mut flags = 0u32;
      for bit in bits
        {
        if get(bit.metric).as_deref() == Some("yes")
          {
          flags |= u32::from(bit.mask);
          }
        }
      flags.to_string()
      }
    Shape::Psi =>
      {
      let kpa = get(field.name).and_then(|text| text.parse::<f64>().ok()).unwrap_or(0.0);
      format_f(kpa * KPA_TO_PSI)
      }
    Shape::MilesInt | Shape::MilesFloat =>
      {
      let raw = get(field.name).unwrap_or_else(|| "0".to_string());
      if !miles
        {
        return raw;
        }
      if matches!(field.shape, Shape::MilesInt)
        {
        miles_int_out(&raw)
        }
      else
        {
        miles_float_out(&raw)
        }
      }
    }
  }

/// `S` index 13 from `v.c.state`, falling back to the raw stored column.
fn derive_state(get: &impl Fn(&str) -> Option<String>) -> String
  {
  match get("v.c.state")
    {
    Some(state) => chargestate_key(&state),
    None => get("v2.S.13").unwrap_or_else(|| "0".to_string()),
    }
  }

/// `S` index 14 from `v.c.mode`, falling back to the raw stored column.
fn derive_mode(get: &impl Fn(&str) -> Option<String>) -> String
  {
  match get("v.c.mode")
    {
    Some(mode) => chargemode_key(&mode),
    None => get("v2.S.14").unwrap_or_else(|| "0".to_string()),
    }
  }

/// `mins_range >= 0 && mins_range < mins_soc` then range, else soc (`v2.cpp:1248`).
fn derive_duration(get: &impl Fn(&str) -> Option<String>) -> String
  {
  match (get("v.c.duration.range"), get("v.c.duration.soc"))
    {
    (Some(range), Some(soc)) =>
      {
      let range_n = range.parse::<i64>().unwrap_or(i64::MAX);
      let soc_n = soc.parse::<i64>().unwrap_or(0);
      if range_n >= 0 && range_n < soc_n
        {
        range
        }
      else
        {
        soc
        }
      }
    _ => get("v2.S.20").unwrap_or_else(|| "0".to_string()),
    }
  }

/// Negative `v.b.power` while `v.c.charging` is yes, otherwise `0` (`v2.cpp:1270`).
fn derive_power(get: &impl Fn(&str) -> Option<String>) -> String
  {
  if get("v.c.charging").as_deref() != Some("yes")
    {
    return "0".to_string();
    }
  match get("v.b.power").and_then(|text| text.parse::<f64>().ok())
    {
    Some(power) => format_f(-power),
    None => "0".to_string(),
    }
  }

/// Serialise a `Y` tyre record back to its count/name/section wire form.
fn unpack_tyres(payload: &str) -> Unpacked
  {
  let mut parts = split_csv(payload).into_iter();
  let Some(count) = parts.next().and_then(|text| text.parse::<usize>().ok())
  else
    {
    return empty(b'Y');
    };
  let mut names = Vec::new();
  for _ in 0..count
    {
    let Some(name) = parts.next()
    else
      {
      return empty(b'Y');
      };
    names.push(name);
    }
  let Some(pressure) = read_section(&mut parts)
  else
    {
    return empty(b'Y');
    };
  let Some(temp) = read_section(&mut parts)
  else
    {
    return empty(b'Y');
    };
  let health = read_section(&mut parts).unwrap_or(Section { values: Vec::new(), valid: "-1".to_string() });
  let alert = read_section(&mut parts).unwrap_or(Section { values: Vec::new(), valid: "-1".to_string() });
  let map = read_map(&mut parts);
  let tyres = Tyres
    {
    names,
    pressure: pressure.clone(),
    temp: temp.clone(),
    health,
    alert,
    map,
    };
  let mut metrics = vec![
    ("v.t.names".to_string(), tyres.names.join(",")),
    ("v.t.pressure".to_string(), pressure.values.join(",")),
    ("v.t.pressure.valid".to_string(), pressure.valid.clone()),
    ("v.t.temp".to_string(), temp.values.join(",")),
    ("v.t.temp.valid".to_string(), temp.valid.clone()),
    ("v.t.health".to_string(), tyres.health.values.join(",")),
    ("v.t.health.valid".to_string(), tyres.health.valid.clone()),
    ("v.t.alert".to_string(), tyres.alert.values.join(",")),
    ("v.t.alert.valid".to_string(), tyres.alert.valid.clone()),
  ];
  if let Some(indexes) = &tyres.map
    {
    metrics.push(("v.t.map".to_string(), indexes.join(",")));
    }
  Unpacked
    {
    code: b'Y',
    metrics,
    tyres: Some(tyres),
    dropped: false,
    }
  }

/// One `count,values…,valid` section of a `Y` record.
fn read_section(parts: &mut impl Iterator<Item = String>) -> Option<Section>
  {
  let count = parts.next()?.parse::<usize>().ok()?;
  let mut values = Vec::new();
  for _ in 0..count
    {
    values.push(parts.next()?);
    }
  let valid = parts.next()?;
  Some(Section
    {
    values,
    valid,
    })
  }

/// The optional trailing wheel-position map of a `Y` record; `None` when
/// absent (count 0 still consumes the valid byte).
fn read_map(parts: &mut impl Iterator<Item = String>) -> Option<Vec<String>>
  {
  let count = parts.next()?.parse::<usize>().ok()?;
  if count == 0
    {
    let _valid = parts.next();
    return None;
    }
  let mut indexes = Vec::new();
  for _ in 0..count
    {
    indexes.push(parts.next()?);
    }
  let _valid = parts.next();
  Some(indexes)
  }

/// Serialise a parsed `Y` record, map section included when present.
fn render_tyres(tyres: &Tyres) -> String
  {
  let mut columns = Vec::new();
  columns.push(tyres.names.len().to_string());
  columns.extend(tyres.names.iter().cloned());
  push_section(&mut columns, &tyres.pressure);
  push_section(&mut columns, &tyres.temp);
  push_section(&mut columns, &tyres.health);
  push_section(&mut columns, &tyres.alert);
  match &tyres.map
    {
    Some(indexes) =>
      {
      columns.push(indexes.len().to_string());
      columns.extend(indexes.iter().cloned());
      columns.push("1".to_string());
      }
    None =>
      {
      columns.push("0".to_string());
      columns.push("-1".to_string());
      }
    }
  columns.join(",")
  }

/// Append one section as `count,values…,valid` to the render columns.
fn push_section(columns: &mut Vec<String>, section: &Section)
  {
  columns.push(section.values.len().to_string());
  columns.extend(section.values.iter().cloned());
  columns.push(section.valid.clone());
  }

/// Build a `Y` record from stored `v.t.*` metrics alone, defaulting names
/// to the four wheels and validity from presence — what an app sees when
/// the module never sent `Y`.
fn render_default_tyres(get: &impl Fn(&str) -> Option<String>) -> String
  {
  let stored = get("v.t.names").unwrap_or_default();
  let names: Vec<String> = if stored.is_empty()
    {
    default_wheels().iter().map(|name| (*name).to_string()).collect()
    }
  else
    {
    stored.split(',').map(|name| name.to_string()).collect()
    };
  let mut columns = vec![names.len().to_string()];
  columns.extend(names);
  for metric in ["v.t.pressure", "v.t.temp", "v.t.health", "v.t.alert"]
    {
    let values = get(metric).unwrap_or_default();
    let values: Vec<&str> = if values.is_empty()
      {
      Vec::new()
      }
    else
      {
      values.split(',').collect()
      };
    let valid = get(&format!("{metric}.valid")).unwrap_or_else(||
      {
      if values.is_empty()
        {
        "-1".to_string()
        }
      else
        {
        "1".to_string()
        }
      });
    columns.push(values.len().to_string());
    columns.extend(values.iter().map(|item| (*item).to_string()));
    columns.push(valid);
    }
  match get("v.t.map")
    {
    Some(map) if !map.is_empty() =>
      {
      let indexes: Vec<&str> = map.split(',').collect();
      columns.push(indexes.len().to_string());
      columns.extend(indexes.iter().map(|item| (*item).to_string()));
      columns.push("1".to_string());
      }
    _ =>
      {
      columns.push("0".to_string());
      columns.push("-1".to_string());
      }
    }
  columns.join(",")
  }

/// An empty, not-dropped unpack result for a malformed record.
fn empty(code: u8) -> Unpacked
  {
  Unpacked
    {
    code,
    metrics: Vec::new(),
    tyres: None,
    dropped: false,
    }
  }

/// The `v2.<code>.<index>` name for a column the module owns.
fn v2_name(code: u8, index: usize) -> String
  {
  format!("v2.{}.{}", code as char, index)
  }

/// `yes`/`no`, the store's boolean spelling.
fn yes_no(on: bool) -> String
  {
  if on
    {
    "yes".to_string()
    }
  else
    {
    "no".to_string()
    }
  }

/// Tenths-of-units wire value to a decimal string, converting to km first
/// when the module sent miles.
fn tenths_in(wire: &str, miles: bool) -> String
  {
  let decimal = from_tenths(wire);
  if miles
    {
    miles_float(&decimal, true)
    }
  else
    {
    decimal
    }
  }

/// `123` tenths to `12.3`; non-numeric input passes through unchanged.
fn from_tenths(wire: &str) -> String
  {
  let Ok(number) = wire.parse::<i64>()
  else
    {
    return wire.to_string();
    };
  let sign = if number < 0 { "-" } else { "" };
  let number = number.unsigned_abs();
  let whole = number / 10;
  let frac = number % 10;
  if frac == 0
    {
    format!("{sign}{whole}")
    }
  else
    {
    format!("{sign}{whole}.{frac}")
    }
  }

/// A decimal string to tenths (first fractional digit only, truncating);
/// overflow keeps the input unchanged.
fn to_tenths(raw: &str) -> String
  {
  let negative = raw.starts_with('-');
  let value = raw.trim_start_matches('-');
  let (whole, frac) = value.split_once('.').unwrap_or((value, ""));
  let Ok(whole) = whole.parse::<i64>()
  else
    {
    return raw.to_string();
    };
  let digit = frac.chars().next().and_then(|byte| byte.to_digit(10)).unwrap_or(0) as i64;
  let Some(number) = whole.checked_mul(10).and_then(|item| item.checked_add(digit))
  else
    {
    return raw.to_string();
    };
  let number = if negative
    {
    number.checked_neg().unwrap_or(number)
    }
  else
    {
    number
    };
  number.to_string()
  }

/// Hex wire value to decimal; non-hex input passes through.
fn from_hex(wire: &str) -> String
  {
  match u32::from_str_radix(wire, 16)
    {
    Ok(number) => number.to_string(),
    Err(_) => wire.to_string(),
    }
  }

/// Decimal back to lowercase hex; non-numeric input passes through.
fn to_hex(value: &str) -> String
  {
  match value.parse::<u32>()
    {
    Ok(number) => format!("{number:x}"),
    Err(_) => value.to_string(),
    }
  }

/// The 0-31 signal quality of `F` to dBm (`ovms_metrics.cpp`, `sq` to `dbm`).
/// `0` gives an empty value: the module sends it for a signal it does not
/// know and for one stronger than -51 dBm, so it is not -113 dBm. So does a
/// value over 31, which the GSM standard keeps for "not known".
fn signal_dbm(wire: &str) -> String
  {
  match wire.trim().parse::<i32>()
    {
    Ok(sq) if sq != 0 && (-31..=31).contains(&sq) => (2 * sq - 113).to_string(),
    _ => String::new(),
    }
  }

/// The inverse of [`signal_dbm`], as the module does it (`dbm` to `sq`): the
/// phone apps turn the 0-31 value into dBm themselves.
fn signal_wire(dbm: &str) -> String
  {
  match dbm.trim().parse::<f64>()
    {
    Ok(value) if (-175.0..=-51.0).contains(&value) => ((value as i32 + 113) / 2).to_string(),
    _ => "0".to_string(),
    }
  }

/// Whole miles to km with the exact integer factor when the module sent `M`.
fn miles_int(wire: &str, miles: bool) -> String
  {
  if !miles
    {
    return wire.to_string();
    }
  match wire.parse::<i64>()
    {
    Ok(number) => match number.checked_mul(MI_NUM)
      {
      Some(product) => (product / MI_DEN).to_string(),
      None => wire.to_string(),
      },
    Err(_) => wire.to_string(),
    }
  }

/// mph to km/h with the float factor when the module sent `M`.
fn miles_float(wire: &str, miles: bool) -> String
  {
  if !miles
    {
    return wire.to_string();
    }
  match wire.parse::<f64>()
    {
    Ok(number) => format_f(number * MI_F),
    Err(_) => wire.to_string(),
    }
  }

/// The inverse of [`miles_int`] (SPEC §7.1): km back to whole miles, the
/// resolution the module sent, rounded to the nearest mile. The forward
/// conversion floors (`miles * 4023 / 2500`), so a round trip can be one
/// mile low.
fn miles_int_out(km: &str) -> String
  {
  match km.parse::<f64>()
    {
    Ok(number) =>
      {
      let miles = number * (MI_DEN as f64) / (MI_NUM as f64);
      format_f(miles.round())
      }
    Err(_) => km.to_string(),
    }
  }

/// The inverse of [`miles_float`]: km back to mph with the same factor.
fn miles_float_out(km: &str) -> String
  {
  match km.parse::<f64>()
    {
    Ok(number) => format_f(number / MI_F),
    Err(_) => km.to_string(),
    }
  }

/// The inverse of the `Tenths { distance: true }` unpack: km back to miles
/// written as tenths, the resolution the module sent (`v.p.trip`,
/// `v.p.odometer`).
fn tenths_miles_out(km: &str) -> String
  {
  match km.parse::<f64>()
    {
    Ok(number) =>
      {
      let tenths = number / MI_F * 10.0;
      format_f(tenths.round())
      }
    Err(_) => to_tenths(km),
    }
  }

/// Fixed-point-ish float rendering: up to six decimals, trailing zeros and
/// a trailing point trimmed, non-finite values rendered as `0`.
fn format_f(value: f64) -> String
  {
  if !value.is_finite()
    {
    return "0".to_string();
    }
  let text = format!("{value:.6}");
  let negative = text.starts_with('-');
  let text = text.trim_start_matches('-').trim_end_matches('0').trim_end_matches('.');
  if text.is_empty() || text == "0"
    {
    "0".to_string()
    }
  else if negative
    {
    format!("-{text}")
    }
  else
    {
    text.to_string()
    }
  }

/// Charge-state word to the module's numeric key.
fn chargestate_key(code: &str) -> String
  {
  match code
    {
    "charging" => "1",
    "topoff" => "2",
    "done" => "4",
    "prepare" => "13",
    "timerwait" => "14",
    "heating" => "15",
    "stopped" => "21",
    _ => "0",
    }
  .to_string()
  }

/// Charge-mode word to the module's numeric key.
fn chargemode_key(code: &str) -> String
  {
  match code
    {
    "standard" => "0",
    "storage" => "1",
    "range" => "3",
    "performance" => "4",
    _ => "-1",
    }
  .to_string()
  }

/// Charge-substate numeric key to its word; unknown keys render empty.
fn substate_word(wire: &str) -> String
  {
  match wire.parse::<i32>().unwrap_or(0)
    {
    0x01 => "scheduledstop",
    0x02 => "scheduledstart",
    0x03 => "onrequest",
    0x05 => "timerwait",
    0x07 => "powerwait",
    0x0d => "stopped",
    0x0e => "interrupted",
    _ => "",
    }
  .to_string()
  }

/// Charge-substate word back to its numeric key; unknown words pass through.
fn substate_key(word: &str) -> String
  {
  match word
    {
    "scheduledstop" => "1",
    "scheduledstart" => "2",
    "onrequest" => "3",
    "timerwait" => "5",
    "powerwait" => "7",
    "stopped" => "13",
    "interrupted" => "14",
    "" => "0",
    other => other,
    }
  .to_string()
  }

/// Split a record payload on commas; an empty payload has no columns.
fn split_csv(payload: &str) -> Vec<String>
  {
  if payload.is_empty()
    {
    Vec::new()
    }
  else
    {
    payload.split(',').map(str::to_string).collect()
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The value of one metric in an unpacked record, empty when absent.
  fn metric<'a>(record: &'a Unpacked, name: &str) -> &'a str
    {
    record.metrics.iter().find(|(item, _)| item == name).map(|(_, value)| value.as_str()).unwrap_or("")
    }

  #[test]
  fn miles_convert_except_environment_speed()
    {
    let status = unpack(b'S', "80,M,0,0,stopped,standard,100", Unit::Km);
    assert_eq!(metric(&status, "v2.S.1"), "M");
    assert_eq!(metric(&status, "v.b.range.ideal"), "160");
    let location = unpack(b'L', "0,0,0,0,1,1,30.0,10,a", Unit::Miles);
    assert_eq!(metric(&location, "v.p.speed"), "48.28041");
    assert_eq!(metric(&location, "v.e.drivemode"), "10");
    assert_eq!(metric(&location, "v.p.gpsstale"), "no");
    let stale = unpack(b'L', "0,0,0,0,0,0,0,0,0", Unit::Km);
    assert_eq!(metric(&stale, "v.p.gpsstale"), "yes");
    let environment = unpack(b'D', "0,0,0,0,0,0,0,0,30", Unit::Miles);
    assert_eq!(metric(&environment, "v.p.speed"), "30");
    }

  /// `F` carries the signal as 0-31 and the metric is in dBm, both ways.
  #[test]
  fn signal_quality_is_dbm_in_the_metric_and_sq_on_the_wire()
    {
    for (wire, dbm) in [("18", "-77"), ("1", "-111"), ("31", "-51"), ("0", ""), ("99", ""), ("", ""), ("x", "")]
      {
      let record = unpack(b'F', &format!("3.3.005,VIN,{wire},1,DEMO,carrier"), Unit::Km);
      assert_eq!(metric(&record, "m.net.sq"), dbm, "{wire}");
      let back = render(&record);
      let expected = if dbm.is_empty() { "0" } else { wire };
      assert_eq!(back.split(',').nth(2), Some(expected), "{wire}");
      }
    // An MQTT module stores dBm itself, and the apps still get 0-31.
    let line = render_metrics(b'F', |name| (name == "m.net.sq").then(|| "-76".to_string()));
    assert_eq!(line.split(',').nth(2), Some("18"));
    }

  /// A vehicle without a VIN has no VIN after its record was saved and read.
  #[test]
  fn unknown_text_in_f_stays_empty()
    {
    let line = render_metrics(b'F', |name| (name == "m.version").then(|| "3.3.006".to_string()));
    assert_eq!(line, "3.3.006,,0,0,,,0,0,,,");
    let record = unpack(b'F', &line, Unit::Km);
    for name in ["v.vin", "v.type", "m.net.provider", "m.hardware", "m.net.mdm.mode", "m.net.type"]
      {
      assert_eq!(metric(&record, name), "", "{name}");
      }
    }

  #[test]
  fn login_order_is_f_then_s_then_ascending()
    {
    assert_eq!(login_order(b"DSXF"), b"FSDX");
    }

  #[test]
  fn tenths_normal_values_unchanged()
    {
    assert_eq!(from_tenths("123"), "12.3");
    assert_eq!(from_tenths("-5"), "-0.5");
    assert_eq!(from_tenths("0"), "0");
    assert_eq!(from_tenths("40"), "4");
    }

  #[test]
  fn tenths_i64_min_does_not_panic()
    {
    assert_eq!(from_tenths("-9223372036854775808"), "-922337203685477580.8");
    assert_eq!(from_tenths("9223372036854775807"), "922337203685477580.7");
    }

  /// Fuzz crash `f076b1730381fca40ac068ab1b54dd7cbb8d6557`: the `L` trip
  /// field (tenths) carries `i64::MIN`, which used to hit `i64::MIN.abs()`
  /// (negation overflow). The payload is the crash artifact byte for byte:
  /// five leading commas put the value in slot 7 (`v.p.trip`,
  /// `Shape::Tenths`); slot 6 (`v.p.speed`) is `MilesFloat`.
  #[test]
  fn fuzz_regression_metric_unpack_f076b173()
    {
    let payload = ",,,,,0,,-09223372036854775808";
    for unit in [Unit::Km, Unit::Miles]
      {
      let record = unpack(b'L', payload, unit);
      assert!(!record.dropped);
      assert!(!render(&record).is_empty());
      }
    let record = unpack(b'L', payload, Unit::Km);
    assert_eq!(metric(&record, "v.p.trip"), "-922337203685477580.8");
    assert!(render(&record).contains("-922337203685477580.8"));
    }
  }
