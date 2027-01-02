// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! What the demo car reports: its metrics, `stat`, and the trip log.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::sim::
  {
  Charge,
  Climate,
  Sim,
  CAPACITY,
  CELLS,
  DOORS,
  EFFICIENCY,
  HOUR,
  MINUTE,
  SENSORS,
  USUAL_USE,
  WHEELS,
  };

pub const VERSION: &str = "3.3.006";
/// Of the pack for the life-time Ah, in volts.
const PACK: f64 = 360.0;

pub type Metrics = BTreeMap<String, String>;

/// The unit that the module prints after the value of each metric.
static UNITS: LazyLock<BTreeMap<String, String>> = LazyLock::new(||
  {
  let file: serde_json::Value = serde_json::from_str(include_str!("../../../docs/api/metrics.json")).unwrap_or_default();
  let rows = file["metrics"].as_array().cloned().unwrap_or_default();
  rows.iter().filter_map(|row|
    {
    let unit = match row["unit"].as_str()?
      {
      "s" => "Sec",
      "min" => "Min",
      other => other,
      };
    Some((row["name"].as_str()?.to_string(), unit.to_string()))
    }).collect()
  });

pub fn unit(name: &str) -> &'static str
  {
  UNITS.get(name).map_or("", String::as_str)
  }

/// A number with a fixed count of decimals, and never `-0`.
fn num(value: f64, decimals: usize) -> String
  {
  let text = format!("{value:.decimals$}");
  if text.bytes().all(|byte| matches!(byte, b'-' | b'0' | b'.')) { text.trim_start_matches('-').to_string() } else { text }
  }

fn join(values: impl Iterator<Item = f64>, decimals: usize) -> String
  {
  values.map(|value| num(value, decimals)).collect::<Vec<_>>().join(",")
  }

/// Cells differ a little, each always in the same way.
fn spread(index: usize) -> f64
  {
  ((index * 37) % 17) as f64 / 8.0 - 1.0
  }

/// Average, lowest, highest and standard deviation.
fn summary(values: &[f64]) -> (f64, f64, f64, f64)
  {
  let count = values.len().max(1) as f64;
  let mean = values.iter().sum::<f64>() / count;
  let off = (values.iter().map(|value| (value - mean).powi(2)).sum::<f64>() / count).sqrt();
  (mean, values.iter().copied().fold(f64::MAX, f64::min), values.iter().copied().fold(f64::MIN, f64::max), off)
  }

/// Every metric with its value now. A metric that is missing here has no
/// value now and is removed. The old apps read many columns as whole
/// numbers, so those have no decimals.
pub fn metrics(sim: &Sim) -> Metrics
  {
  let mut out = Metrics::new();
  let mut text = |name: &str, value: &str| { out.insert(name.to_string(), value.to_string()); };
  let yes = |on: bool| if on { "yes" } else { "no" };
  let driving = sim.drive.is_some();
  let charging = sim.charging();
  let plugged = sim.plugged();
  let climate = sim.climate != Climate::Off;
  let (aux, aux_amps) = sim.aux();
  let spot = sim.spot();
  let volts = sim.pack_volts();
  let (soc, range) = (sim.soc(), sim.range());
  let (grid_volts, grid_amps, grid_kw) = sim.grid();
  let seconds = sim.now / 1000;

  // ---- the module
  for (name, value) in
    [
    ("m.version", VERSION), ("m.hardware", "OVMS WIFI BLE BT cores=2 rev=ESP32/3 MODEM SIM7600"), ("m.serial", "DEMO"), ("m.net.type", "wifi"),
    ("m.net.provider", "Demo Mobile"), ("m.net.wifi.network", "Demo WiFi"), ("m.net.mdm.iccid", "89852000000000000000"),
    ("m.net.mdm.model", "SIM7600"), ("m.net.mdm.mode", "LTE,Online"), ("m.net.mdm.netreg", "RegisteredHome"), ("m.net.mdm.network", "Demo Mobile"),
    ("m.net.connected", "yes"), ("m.net.good.sq", "yes"), ("m.net.ip", "yes"), ("m.obdc2ecu.on", "no"), ("m.egpio.input", "1,3"), ("m.egpio.monitor", "1,3"),
    ("m.egpio.output", "4"), ("m.freeram", "4012345"), ("m.tasks", "28"), ("m.net.sq", "-65"), ("m.net.wifi.sq", "-65.0"), ("m.net.mdm.sq", "-79.0"),
    ("s.v2.connected", "yes"), ("s.v2.peers", "1"), ("s.v3.connected", "no"), ("s.v3.peers", "0"), ("v.type", "DEMO"), ("v.vin", "VIN123456789012345"),
    ]
    {
    text(name, value);
    }
  text("m.monotonic", &((sim.now - sim.started) / 1000).to_string());
  text("m.time.utc", &seconds.to_string());

  // ---- the battery
  let cells: Vec<f64> = (0..CELLS).map(|index| volts / CELLS as f64 + spread(index) * 0.004).collect();
  let temps: Vec<f64> = (0..SENSORS).map(|index| sim.pack + spread(index) * 0.8).collect();
  let (cell, cell_min, cell_max, cell_off) = summary(&cells);
  let (temp, temp_min, temp_max, temp_off) = summary(&temps);
  text("v.b.soc", &num(soc, 1));
  text("v.b.soh", "96");
  text("v.b.health", "Good");
  text("v.b.cac", &num(CAPACITY * 1000.0 / PACK, 1));
  text("v.b.capacity", &num(CAPACITY, 1));
  text("v.b.range.ideal", &num(range, 0));
  text("v.b.range.est", &num(range * 0.9, 0));
  text("v.b.range.full", &num(CAPACITY / USUAL_USE, 0));
  text("v.b.range.speed", &num(if charging { -sim.battery / USUAL_USE } else { 0.0 }, 1));
  text("v.b.voltage", &num(volts, 1));
  text("v.b.current", &num(sim.battery * 1000.0 / volts, 1));
  text("v.b.power", &num(sim.battery, 2));
  text("v.b.temp", &num(sim.pack, 1));
  text("v.b.consumption", &num(if driving && sim.speed > 1.0 { sim.battery * 1000.0 / (sim.speed * 3.6) } else { 0.0 }, 0));
  let trip = &sim.trip;
  text("v.b.energy.used", &num(trip.used, 3));
  text("v.b.energy.recd", &num(trip.recovered, 3));
  text("v.b.coulomb.used", &num(trip.used_ah, 3));
  text("v.b.coulomb.recd", &num(trip.recovered_ah, 3));
  let (used, recovered) = lifetime(sim);
  text("v.b.energy.used.total", &num(used, 1));
  text("v.b.energy.recd.total", &num(recovered, 1));
  text("v.b.coulomb.used.total", &num(used * 1000.0 / PACK, 1));
  text("v.b.coulomb.recd.total", &num(recovered * 1000.0 / PACK, 1));
  text("v.b.c.voltage", &join(cells.iter().copied(), 3));
  text("v.b.c.voltage.min", &join(cells.iter().map(|cell| cell - 0.05), 3));
  text("v.b.c.voltage.max", &join(cells.iter().map(|cell| cell + 0.03), 3));
  text("v.b.c.voltage.dev.max", &join((0..CELLS).map(|index| spread(index) * 0.005), 3));
  text("v.b.c.voltage.alert", &join((0..CELLS).map(|_| 0.0), 0));
  text("v.b.c.temp", &join(temps.iter().copied(), 1));
  text("v.b.c.temp.min", &join(temps.iter().map(|temp| temp - 2.0), 1));
  text("v.b.c.temp.max", &join(temps.iter().map(|temp| temp + 3.0), 1));
  text("v.b.c.temp.dev.max", &join((0..SENSORS).map(spread), 1));
  text("v.b.c.temp.alert", &join((0..SENSORS).map(|_| 0.0), 0));
  text("v.b.p.voltage.avg", &num(cell, 3));
  text("v.b.p.voltage.min", &num(cell_min, 3));
  text("v.b.p.voltage.max", &num(cell_max, 3));
  text("v.b.p.voltage.stddev", &num(cell_off, 4));
  text("v.b.p.voltage.stddev.max", "0.0048");
  text("v.b.p.voltage.grad", "0.0001");
  text("v.b.p.temp.avg", &num(temp, 1));
  text("v.b.p.temp.min", &num(temp_min, 1));
  text("v.b.p.temp.max", &num(temp_max, 1));
  text("v.b.p.temp.stddev", &num(temp_off, 2));
  text("v.b.p.temp.stddev.max", "0.80");
  text("v.b.p.level.avg", &num(soc, 1));
  text("v.b.p.level.min", &num((soc - 0.5).max(0.0), 1));
  text("v.b.p.level.max", &num((soc + 0.5).min(100.0), 1));
  text("v.b.p.level.stddev", "0.30");
  text("v.b.12v.voltage", &num(aux, 1));
  text("v.b.12v.voltage.ref", "12.6");
  text("v.b.12v.voltage.alert", yes(aux < 11.5));
  text("v.b.12v.current", &num(aux_amps, 1));

  // ---- charging
  let limit = sim.limit();
  let range_limit = sim.settings.number("xdemo", "suffrange");
  let (state, substate) = match sim.charge
    {
    Charge::Off => ("stopped", ""),
    Charge::Charging { over, timer } => (if over { "topoff" } else { "charging" }, if timer { "scheduledstart" } else { "onrequest" }),
    Charge::Done => ("done", "scheduledstop"),
    Charge::Stopped { .. } => ("stopped", "onrequest"),
    Charge::Waiting => ("timerwait", "timerwait"),
    };
  text("v.c.state", state);
  if !substate.is_empty()
    {
    text("v.c.substate", substate);
    }
  text("v.c.charging", yes(charging));
  text("v.c.pilot", yes(plugged));
  text("v.d.cp", yes(plugged));
  text("v.c.type", "type2");
  text("v.c.mode", sim.mode());
  text("v.c.voltage", &num(grid_volts, 0));
  text("v.c.current", &num(grid_amps, 1));
  text("v.c.power", &num(grid_kw, 2));
  text("v.c.efficiency", &num(if charging { EFFICIENCY * 100.0 } else { 0.0 }, 0));
  text("v.c.climit", &sim.amps().to_string());
  text("v.c.limit.soc", &num(limit, 0));
  text("v.c.limit.range", &num(range_limit, 0));
  let until = |soc: f64| if charging { sim.minutes_to(soc).to_string() } else { "0".to_string() };
  text("v.c.duration.full", &until(100.0));
  text("v.c.duration.soc", &until(limit));
  text("v.c.duration.range", &until(range_limit * USUAL_USE / CAPACITY * 100.0));
  text("v.c.kwh", &num(sim.session.kwh, 1));
  text("v.c.kwh.grid", &num(sim.session.grid, 2));
  text("v.c.kwh.grid.total", &num(sim.grid_total, 2));
  text("v.c.time", &num(sim.session.seconds, 0));
  text("v.c.timestamp", &(sim.session.ended / 1000).to_string());
  text("v.c.timermode", yes(sim.timer.is_some()));
  text("v.c.timerstart", &sim.timer.map_or(0, |(start, _)| start).to_string());
  text("v.c.temp", &num(sim.charger, 1));
  text("v.c.12v.voltage", &num(if aux > 13.0 { aux } else { 0.0 }, 1));
  text("v.c.12v.current", &num(if aux > 13.0 { 12.0 } else { 0.0 }, 1));
  text("v.c.12v.power", &num(if aux > 13.0 { 12.0 * aux } else { 0.0 }, 0));
  text("v.c.12v.temp", &num(sim.charger + 1.0, 1));

  // ---- doors, comfort and the rest of the car
  for (index, door) in DOORS.iter().enumerate()
    {
    text(&format!("v.d.{door}"), yes(sim.door(index)));
    }
  let heating = climate && sim.cabin < sim.target() - 0.5;
  for (name, on) in
    [
    ("v.e.alarm", sim.alarm()), ("v.e.aux12v", driving || climate), ("v.e.awake", sim.awake()), ("v.e.charging12v", aux > 13.0), ("v.e.c.config", false), ("v.e.c.login", false),
    ("v.e.cooling", sim.cooling()), ("v.e.handbrake", !driving), ("v.e.headlights", driving), ("v.e.heating", heating), ("v.e.hvac", climate),
    ("v.e.locked", sim.locked()), ("v.e.on", driving), ("v.e.regenbrake", sim.motor < -3.0), ("v.e.valet", sim.valet.is_some()),
    ]
    {
    text(name, yes(on));
    }
  text("v.e.cabinfan", if climate { if (sim.cabin - sim.target()).abs() > 2.0 { "80" } else { "40" } } else { "0" });
  text("v.e.cabinintake", if climate && !heating { "recirc" } else { "fresh" });
  text("v.e.cabinvent", if heating { "feet,screen" } else { "face" });
  text("v.e.cabinsetpoint", &num(sim.target(), 1));
  text("v.e.cabintemp", &num(sim.cabin, 1));
  text("v.e.temp", &num(sim.ambient, 1));
  text("v.e.drivemode", &sim.profile().to_string());
  text("v.e.drivetime", &num(if driving { trip.seconds } else { 0.0 }, 0));
  text("v.e.parktime", &(if driving { 0 } else { (sim.now - sim.parked_at) / 1000 }).to_string());
  text("v.e.gear", if driving { "1" } else { "0" });
  text("v.e.throttle", &num((sim.motor * 2.0).clamp(0.0, 100.0), 0));
  text("v.e.footbrake", &num(if sim.acceleration < -1.2 { -sim.acceleration * 15.0 } else { 0.0 }, 0));
  let service = 15_000.0 - sim.odometer.rem_euclid(15_000.0);
  text("v.e.serv.range", &num(service, 0));
  text("v.e.serv.time", &((sim.started / 1000).div_euclid(86_400) * 86_400 + 200 * 86_400).to_string());
  text("v.i.temp", &num(sim.inverter, 1));
  text("v.i.power", &num(sim.motor, 2));
  text("v.i.efficiency", &num(if driving { 93.0 } else { 0.0 }, 0));
  text("v.m.temp", &num(sim.motor_temp, 1));
  text("v.m.rpm", &num(sim.speed * 60.0 / 1.95 * 8.0, 0));

  // ---- position
  let kmh = num(sim.speed * 3.6, 1);
  text("v.p.latitude", &num(spot.lat, 6));
  text("v.p.longitude", &num(spot.lon, 6));
  text("v.p.direction", &num(spot.heading, 0));
  text("v.p.altitude", &num(altitude(sim), 0));
  text("v.p.speed", &kmh);
  text("v.p.gpsspeed", &kmh);
  text("v.p.acceleration", &num(sim.acceleration, 2));
  text("v.p.odometer", &num(sim.odometer, 1));
  text("v.p.trip", &num(trip.km, 1));
  text("v.p.gpslock", "yes");
  text("v.p.gpsstale", "no");
  text("v.p.gpsmode", "AA");
  text("v.p.gpshdop", "0.9");
  text("v.p.gpssq", "90");
  text("v.p.satcount", "12");
  text("v.p.gpstime", &seconds.to_string());
  if let Some(place) = sim.place()
    {
    text("v.p.location", place);
    }
  if let Some(valet) = sim.valet
    {
    text("v.p.valet.latitude", &num(valet.lat, 6));
    text("v.p.valet.longitude", &num(valet.lon, 6));
    text("v.p.valet.distance", &num(sim.valet_metres(), 0));
    }

  // ---- tyres
  let tyres: [(f64, f64, u8); 4] = std::array::from_fn(|wheel| sim.tyre(wheel));
  for (wheel, tyre) in WHEELS.iter().zip(tyres)
    {
    text(&format!("v.tp.{wheel}.p"), &num(tyre.0, 1));
    text(&format!("v.tp.{wheel}.t"), &num(tyre.1, 1));
    }
  text("v.t.pressure", &join(tyres.iter().map(|tyre| tyre.0), 1));
  text("v.t.temp", &join(tyres.iter().map(|tyre| tyre.1), 1));
  text("v.t.health", &join(tyres.iter().map(|tyre| 100.0 - 30.0 * f64::from(tyre.2)), 0));
  text("v.t.alert", &join(tyres.iter().map(|tyre| f64::from(tyre.2)), 0));
  text("v.t.names", "FL,FR,RL,RR");
  text("v.t.map", &map(sim));
  for name in ["pressure", "temp", "health", "alert"]
    {
    text(&format!("v.t.{name}.valid"), "1");
    }

  // ---- the generator side, which a car that only charges leaves idle
  for (name, value) in
    [
    ("climit", "0"), ("current", "0"), ("duration.empty", "0"), ("duration.range", "0"), ("duration.soc", "0"), ("efficiency", "0"), ("generating", "no"), ("kwh", "0"),
    ("kwh.grid", "0"), ("kwh.grid.total", "0"), ("limit.range", "0"), ("limit.soc", "0"), ("mode", "none"), ("pilot", "no"), ("power", "0"), ("state", "stopped"), ("substate", "none"),
    ("temp", "0"), ("time", "0"), ("timermode", "no"), ("timerstart", "0"), ("timestamp", "0"), ("type", "none"), ("voltage", "0"),
    ]
    {
    text(&format!("v.g.{name}"), value);
    }

  // ---- columns of the old records that have no metric: the lock state, and
  // that the temperatures, the weather and the tyres are fresh
  text("v2.D.2", if sim.locked() { "4" } else { "5" });
  text("v2.D.12", "1");
  text("v2.D.13", if sim.now - sim.ambient_at < 3 * HOUR { "1" } else { "0" });
  text("v2.F.3", "1");
  text("v2.W.8", "1");
  for column in ["10", "17", "24", "25", "26", "30"]
    {
    text(&format!("v2.S.{column}"), "0");
    }
  out
  }

/// Life-time kWh used and recovered. The odometer survives a restart, so it
/// tells them.
fn lifetime(sim: &Sim) -> (f64, f64)
  {
  (sim.odometer * (USUAL_USE + 0.02), sim.odometer * 0.02)
  }

fn altitude(sim: &Sim) -> f64
  {
  12.0 + 9.0 * (1.0 - (sim.at / sim.route.length() * std::f64::consts::TAU * 2.0).cos())
  }

/// Which sensor is at each wheel.
pub fn map(sim: &Sim) -> String
  {
  WHEELS.iter().map(|wheel| sim.settings.get("vehicle", &format!("tpms.{wheel}")).to_string()).collect::<Vec<_>>().join(",")
  }

/// `stat`, in the layout of the firmware (`vehicle.cpp`, `CommandStat`).
pub fn stat(sim: &Sim) -> String
  {
  let mut out = String::new();
  let mut line = |text: String| { out.push_str(&text); out.push('\n'); };
  let mut mode = sim.mode().to_string();
  mode[..1].make_ascii_uppercase();
  let state = match sim.charge
    {
    Charge::Off => None,
    Charge::Charging { over: false, .. } => Some("Charging"),
    Charge::Charging { over: true, .. } => Some("Topping off"),
    Charge::Done => Some("Charge Done"),
    Charge::Stopped { .. } => Some("Charge Stopped"),
    Charge::Waiting => Some("Charge Stopped, Timer On"),
    };
  match state
    {
    None => line("Not charging".to_string()),
    Some(state) =>
      {
      line(format!("{mode} - {state}"));
      if sim.charging()
        {
        let (volts, amps, _) = sim.grid();
        line(format!("{volts:.1}V/{amps:.1}A {}km/h", num(-sim.battery / USUAL_USE, 1)));
        let full = sim.minutes_to(100.0);
        line(format!("Full: {}:{:02}h", full / 60, full % 60));
        let limit = sim.minutes_to(sim.limit());
        if limit > 0
          {
          line(format!("{:.0}%: {}:{:02}h", sim.limit(), limit / 60, limit % 60));
          }
        }
      line(format!("Drawn: {:.1}kWh", sim.session.grid));
      line(format!("Charged: {:.1}kWh", sim.session.kwh));
      }
    }
  line(format!("SOC: {:.1}%", sim.soc()));
  line(format!("Ideal range: {:.0}km", sim.range()));
  line(format!("Est. range: {:.0}km", sim.range() * 0.9));
  line(format!("ODO: {:.1}km", sim.odometer));
  line(format!("CAC: {:.1}Ah", CAPACITY * 1000.0 / PACK));
  out.push_str("SOH: 96%");
  out
  }

/// `stat trip`, as the firmware's trip report.
pub fn trip(sim: &Sim) -> String
  {
  let trip = &sim.trip;
  let seconds = trip.seconds as i64;
  let clock = if seconds >= 3600 { format!("{}:{:02}:{:02}", seconds / 3600, seconds % 3600 / 60, seconds % 60) } else { format!("{}:{:02}", seconds / 60, seconds % 60) };
  let average = if trip.seconds > 0.0 { trip.km * 3600.0 / trip.seconds } else { 0.0 };
  let mut out = format!("Trip {:.1}km ({clock}) Avg {average:.0}km/h", trip.km);
  if trip.km > 0.1
    {
    let use_ = (trip.used - trip.recovered) * 1000.0 / trip.km;
    let share = if trip.used > 0.0 { trip.recovered / trip.used * 100.0 } else { 0.0 };
    out.push_str(&format!("\nEnergy {use_:.0}Wh/km, {share:.0}% recd"));
    }
  let soc = sim.soc() - trip.soc;
  let range = (sim.range() - trip.range) * 0.9;
  out.push_str(&format!("\nSOC {soc:+.1}% = {:.1}%\nRange {range:+.1}km = {:.1}km", sim.soc(), sim.range() * 0.9));
  out
  }

/// The data of a `*-LOG-Trip` record, version 1 of the firmware.
pub fn trip_log(sim: &Sim) -> String
  {
  let spot = sim.spot();
  let trip = &sim.trip;
  let (used, recovered) = lifetime(sim);
  let tyres: [(f64, f64, u8); 4] = std::array::from_fn(|wheel| sim.tyre(wheel));
  let (_, temp_min, temp_max, _) = summary(&tyres.map(|tyre| tyre.1));
  let (_, low, high, _) = summary(&tyres.map(|tyre| tyre.0));
  let (_, worst, best, _) = summary(&tyres.map(|tyre| 100.0 - 30.0 * f64::from(tyre.2)));
  [
    "1".to_string(), num(spot.lat, 8), num(spot.lon, 8), num(altitude(sim), 1), sim.place().unwrap_or("").to_string(),
    num(sim.odometer, 1), num(trip.km, 1), num(trip.seconds, 0), sim.profile().to_string(),
    num(sim.soc(), 1), num(sim.range() * 0.9, 1), num(sim.range(), 1), num(CAPACITY / USUAL_USE, 1),
    num(trip.used, 3), num(trip.recovered, 3), num(trip.used_ah, 3), num(trip.recovered_ah, 3),
    "96.000".to_string(), "Good".to_string(), num(CAPACITY * 1000.0 / PACK, 3),
    num(used, 3), num(recovered, 3), num(used * 1000.0 / PACK, 3), num(recovered * 1000.0 / PACK, 3),
    num(sim.ambient, 1), num(sim.cabin, 1), num(sim.pack, 1), num(sim.inverter, 1), num(sim.motor_temp, 1), num(sim.charger + 1.0, 1),
    num(temp_min, 1), num(temp_max, 1), num(low, 1), num(high, 1), num(worst, 1), num(best, 1),
  ].join(",")
  }

/// `1:05h` until a time, for the texts of the commands.
pub fn wait(sim: &Sim, until: i64) -> String
  {
  // Rounded to the nearest: the timer counts in whole seconds.
  let minutes = ((until - sim.now).max(0) + MINUTE / 2) / MINUTE;
  format!("{}:{:02}h", minutes / 60, minutes % 60)
  }
