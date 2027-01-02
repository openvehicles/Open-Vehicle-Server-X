// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The demo car: its physics, every ability of the catalogue entry `DEMO`,
//! the texts that OVMS-X parses, and the uplink.

use std::collections::
  {
  BTreeSet,
  VecDeque,
  };
use std::sync::Arc;
use std::time::Duration;

use ovms_core::
  {
  metric_name_to_path,
  Change,
  CommandBody,
  CommandRequest,
  CommandState,
  Core,
  Interface,
  LiveWrite,
  Principal,
  Source,
  SubmitResult,
  UplinkKind,
  };
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  NewVehicle,
  };
use ovms_v2::render_metrics;

use crate::report::metrics;
use crate::shell::run;
use crate::sim::
  {
  Charge,
  Saved,
  Sim,
  DAY,
  MINUTE,
  };
use crate::
  {
  start,
  Ambient,
  Options,
  };

/// Monday 2027-01-04, 08:00 in Hong Kong and midnight UTC.
const MONDAY: i64 = 1_799_020_800_000;

fn car(soc: f64) -> Sim
  {
  Sim::new(MONDAY, Saved
    {
    soc: Some(soc),
    ..Saved::default()
    })
  }

/// Lets time pass in the steps of the uplink.
fn pass(sim: &mut Sim, time: i64)
  {
  let end = sim.now + time;
  while sim.now < end
    {
    sim.step((sim.now + 10_000).min(end));
    }
  }

fn say(sim: &mut Sim, text: &str) -> String
  {
  let answer = run(sim, &CommandBody::Text(text.to_string()));
  assert_eq!(answer.lines.len(), 1, "{text}");
  assert_eq!((answer.lines[0].code, answer.lines[0].result), (7, 0), "{text}");
  answer.lines[0].output.clone()
  }

/// A numbered command as its result and text.
fn code(sim: &mut Sim, code: u32, params: &str) -> (u8, String)
  {
  let answer = run(sim, &CommandBody::Code
    {
    code,
    params: params.to_string(),
    });
  let line = answer.lines.last().expect("an answer");
  assert_eq!(line.code, code);
  (line.result, line.output.clone())
  }

fn read(sim: &Sim, name: &str) -> String
  {
  metrics(sim).remove(name).unwrap_or_default()
  }

fn number(sim: &Sim, name: &str) -> f64
  {
  read(sim, name).parse().unwrap_or_else(|_| panic!("{name} is {:?}", read(sim, name)))
  }

fn ok() -> (u8, String)
  {
  (0, String::new())
  }

#[test]
fn stop_stops_and_start_starts()
  {
  let mut sim = car(50.0);
  assert_eq!(read(&sim, "v.c.state"), "charging");
  pass(&mut sim, 5 * MINUTE);
  assert!(number(&sim, "v.b.soc") > 51.5, "1 % takes about two minutes: {}", sim.soc());
  assert!(number(&sim, "v.b.power") < 0.0);
  assert_eq!(code(&mut sim, 12, ""), ok());
  for (name, value) in [("v.c.state", "stopped"), ("v.c.substate", "onrequest"), ("v.c.charging", "no"), ("v.c.current", "0.0"), ("v.c.power", "0.00"), ("v.b.power", "0.00"), ("v.c.pilot", "yes"), ("v.c.duration.full", "0")]
    {
    assert_eq!(read(&sim, name), value, "{name}");
    }
  let level = sim.soc();
  pass(&mut sim, 20 * MINUTE);
  assert_eq!(sim.soc(), level, "a stopped charge stays stopped");
  assert_eq!(code(&mut sim, 12, ""), (1, "The car is not charging".to_string()));
  assert_eq!(say(&mut sim, "charge start"), "Charge has been started");
  assert!(say(&mut sim, "stat").contains("/32.0A 44.2km/h"), "the charge speed shows at once");
  pass(&mut sim, MINUTE);
  assert!(sim.soc() > level);
  assert_eq!(say(&mut sim, "charge stop"), "Charge has been stopped");
  assert!(say(&mut sim, "charge stop").starts_with("Error: "));
  let said: Vec<&str> = sim.take_notes().iter().map(|note| note.subtype).collect();
  assert_eq!(said, ["charge.stopped", "charge.started", "charge.stopped"], "one each, and none for the routine");
  }

#[test]
fn charging_ends_at_the_limit_and_the_sums_agree()
  {
  let mut sim = car(70.0);
  let expected = sim.minutes_to(80.0);
  let (energy, begun) = (sim.energy, sim.now);
  while sim.charging()
    {
    pass(&mut sim, 10_000);
    }
  assert_eq!((read(&sim, "v.c.state"), read(&sim, "v.c.substate")), ("done".to_string(), "scheduledstop".to_string()));
  assert!((sim.soc() - 80.0).abs() < 0.1, "{}", sim.soc());
  assert!(((sim.now - begun) / MINUTE - expected).abs() <= 1, "the estimate of {expected} min was right");
  assert!((sim.energy - energy - sim.session.kwh).abs() < 0.01, "what went in is what was counted");
  assert!((sim.session.kwh / sim.session.grid - 0.9).abs() < 0.001);
  assert!(sim.take_notes().is_empty(), "the routine tells nobody");
  // Start at the limit goes on to 100 %.
  assert_eq!(code(&mut sim, 11, ""), ok());
  assert_eq!(read(&sim, "v.c.state"), "topoff");
  assert_eq!(read(&sim, "v.c.duration.soc"), "0");
  assert!(say(&mut sim, "demo soc 99.9").starts_with("The charge is"));
  pass(&mut sim, 5 * MINUTE);
  assert_eq!((read(&sim, "v.c.state"), read(&sim, "v.b.soc")), ("done".to_string(), "100.0".to_string()));
  assert_eq!(code(&mut sim, 11, ""), (1, "The battery is full".to_string()));
  }

#[test]
fn mode_current_and_limits()
  {
  let mut sim = car(60.0);
  for (mode, name, limit) in [("1", "storage", "50"), ("3", "range", "100"), ("4", "performance", "90"), ("0", "standard", "80")]
    {
    assert_eq!(code(&mut sim, 10, mode), ok());
    assert_eq!((read(&sim, "v.c.mode"), read(&sim, "v.c.limit.soc")), (name.to_string(), limit.to_string()));
    assert!(say(&mut sim, "config list xdemo").contains(&format!("\n  suffsoc: {limit}")), "the page and the car agree");
    }
  assert_eq!(code(&mut sim, 10, "2").0, 1);
  assert_eq!(code(&mut sim, 15, "16"), ok());
  assert_eq!((read(&sim, "v.c.climit"), read(&sim, "v.c.current")), ("16".to_string(), "16.0".to_string()));
  for bad in ["5", "33", "", "x", "-8", "99999999999"]
    {
    assert_eq!(code(&mut sim, 15, bad), (1, "The current is 6 to 32 A".to_string()), "{bad}");
    }
  assert_eq!(code(&mut sim, 16, "3,40").0, 1);
  assert_eq!(code(&mut sim, 16, "7,20").0, 1);
  assert_eq!((read(&sim, "v.c.mode"), read(&sim, "v.c.climit")), ("standard".to_string(), "16".to_string()), "both or neither");
  assert_eq!(code(&mut sim, 16, "3,20"), ok());
  assert_eq!(say(&mut sim, "charge mode storage"), "Charge mode 'storage' set");
  assert_eq!(say(&mut sim, "charge current 24"), "Charge current limit set to 24A");
  // No limit, a limit in km, and only a message at the limit.
  assert_eq!(say(&mut sim, "config set xdemo suffsoc 0"), "Parameter has been set.");
  assert_eq!(read(&sim, "v.c.limit.soc"), "100");
  say(&mut sim, "charge start");
  say(&mut sim, "config set xdemo suffrange 97");
  pass(&mut sim, 5 * MINUTE);
  assert_eq!(sim.charge, Charge::Done, "{}", sim.range());
  say(&mut sim, "config set xdemo suffrange 0");
  say(&mut sim, "config set xdemo suffsoc 62");
  say(&mut sim, "config set xdemo autostop no");
  say(&mut sim, "demo soc 60");
  say(&mut sim, "charge start");
  pass(&mut sim, 9 * MINUTE);
  assert_eq!(read(&sim, "v.c.state"), "topoff");
  }

#[test]
fn the_charge_timer_fires_when_it_should()
  {
  let mut sim = car(50.0);
  say(&mut sim, "charge stop");
  // Midnight UTC now, so two hours ahead is 7200.
  assert_eq!(code(&mut sim, 17, "1,7200"), ok());
  assert_eq!((read(&sim, "v.c.state"), read(&sim, "v.c.substate"), read(&sim, "v.c.timermode"), read(&sim, "v.c.timerstart")), ("timerwait".into(), "timerwait".into(), "yes".into(), "7200".into()));
  pass(&mut sim, 30 * MINUTE);
  assert_eq!(sim.charge, Charge::Waiting);
  // The routine drives in between; the timer outlives that.
  pass(&mut sim, 85 * MINUTE);
  assert!(sim.timer.is_some());
  pass(&mut sim, 35 * MINUTE);
  assert_eq!(read(&sim, "v.c.timermode"), "no");
  assert!(sim.charging() || sim.drive.is_some(), "{:?}", sim.charge);
  let mut sim = car(50.0);
  code(&mut sim, 17, "1,60");
  assert!(sim.charging(), "arming does not stop a charge");
  say(&mut sim, "demo timer off");
  assert!(sim.charging());
  say(&mut sim, "charge stop");
  assert_eq!(say(&mut sim, "demo timer 5"), "Charging starts in 0:05h");
  pass(&mut sim, 4 * MINUTE);
  assert!(!sim.charging());
  pass(&mut sim, MINUTE + 1_000);
  assert_eq!((read(&sim, "v.c.state"), read(&sim, "v.c.substate")), ("charging".to_string(), "scheduledstart".to_string()));
  say(&mut sim, "charge stop");
  assert!(say(&mut sim, "demo timer 1440").starts_with("Charging starts in 2"));
  assert_eq!(code(&mut sim, 17, "0,0"), ok());
  assert_eq!(read(&sim, "v.c.state"), "stopped");
  assert_eq!(code(&mut sim, 17, "1,86400").0, 1);
  }

#[test]
fn locks_doors_valet_and_alarm()
  {
  let mut sim = car(80.0);
  assert_eq!((read(&sim, "v.e.locked"), read(&sim, "v2.D.2")), ("yes".to_string(), "4".to_string()));
  assert!(say(&mut sim, "demo door fl open").starts_with("Error: The car is locked"));
  assert_eq!(code(&mut sim, 22, "1234"), ok());
  assert_eq!((read(&sim, "v.e.locked"), read(&sim, "v2.D.2")), ("no".to_string(), "5".to_string()));
  for (door, metric) in [("fl", "v.d.fl"), ("fr", "v.d.fr"), ("rl", "v.d.rl"), ("rr", "v.d.rr"), ("hood", "v.d.hood"), ("trunk", "v.d.trunk")]
    {
    say(&mut sim, &format!("demo door {door} open"));
    assert_eq!(read(&sim, metric), "yes");
    say(&mut sim, &format!("demo door {door} close"));
    assert_eq!(read(&sim, metric), "no");
    }
  assert!(sim.take_notes().is_empty(), "the hood matters only in valet mode");
  assert_eq!(say(&mut sim, "lock"), "Vehicle locked");
  assert_eq!(say(&mut sim, "unlock 1234"), "Vehicle unlocked");
  assert_eq!(code(&mut sim, 21, "1234"), ok());
  assert_eq!(read(&sim, "v.e.valet"), "yes");
  assert_eq!(read(&sim, "v.p.valet.distance"), "0");
  say(&mut sim, "demo door hood open");
  say(&mut sim, "demo door trunk open");
  say(&mut sim, "demo drive");
  pass(&mut sim, 3 * MINUTE);
  assert!(number(&sim, "v.p.valet.distance") > 200.0);
  assert_eq!(code(&mut sim, 23, "1234"), ok());
  assert_eq!((read(&sim, "v.e.valet"), read(&sim, "v.p.valet.distance")), ("no".to_string(), String::new()));
  say(&mut sim, "demo alarm on");
  assert_eq!(read(&sim, "v.e.alarm"), "yes");
  pass(&mut sim, 2 * MINUTE);
  assert_eq!(read(&sim, "v.e.alarm"), "no");
  let said: Vec<&str> = sim.take_notes().iter().map(|note| note.subtype).collect();
  assert_eq!(said, ["valet.enabled", "valet.hood", "valet.trunk", "valet.bounds", "valet.disabled", "alarm.sounding"]);
  }

#[test]
fn climate_wake_homelink_cooldown_and_profile()
  {
  let mut sim = car(80.0);
  sim.set_ambient(33, MONDAY);
  pass(&mut sim, 30 * MINUTE);
  let warm = number(&sim, "v.e.cabintemp");
  assert_eq!(code(&mut sim, 26, "1"), ok());
  assert_eq!(read(&sim, "v.e.hvac"), "yes");
  pass(&mut sim, 9 * MINUTE);
  assert!(number(&sim, "v.e.cabintemp") < warm - 5.0, "{warm} to {}", sim.cabin);
  pass(&mut sim, MINUTE);
  assert_eq!(read(&sim, "v.e.hvac"), "no", "ten minutes");
  assert_eq!(say(&mut sim, "demo climate 30"), "Climate Control on for 30 min");
  say(&mut sim, "config set xdemo cabintemp 18");
  assert_eq!(read(&sim, "v.e.cabinsetpoint"), "18.0");
  pass(&mut sim, 20 * MINUTE);
  assert!((number(&sim, "v.e.cabintemp") - 18.0).abs() < 0.3);
  assert_eq!(say(&mut sim, "climatecontrol off"), "Climate Control off");
  assert_eq!(read(&sim, "v.e.hvac"), "no");
  assert_eq!(code(&mut sim, 26, "2").0, 1);
  assert_eq!(code(&mut sim, 25, ""), ok());
  assert_eq!(read(&sim, "v.e.cooling"), "yes");
  pass(&mut sim, 10 * MINUTE);
  assert_eq!(read(&sim, "v.e.cooling"), "no");
  let mut sim = car(80.0);
  assert_eq!(read(&sim, "v.e.awake"), "no");
  assert_eq!(code(&mut sim, 18, ""), ok());
  assert_eq!(read(&sim, "v.e.awake"), "yes");
  for button in ["0", "1", "2", ""]
    {
    assert_eq!(code(&mut sim, 24, button), ok());
    }
  assert_eq!(code(&mut sim, 24, "3").0, 1);
  assert_eq!(say(&mut sim, "homelink 3"), "Homelink #3 activated");
  assert_eq!(say(&mut sim, "homelink 0"), "Error: Homelink button should be in range 1..3");
  assert_eq!(say(&mut sim, "xrt cfg load 2"), "CFG LOAD #2: OK, tuning changed");
  assert_eq!(read(&sim, "v.e.drivemode"), "2");
  }

#[test]
fn weekly_climate_timers()
  {
  let mut sim = car(80.0);
  assert_eq!(say(&mut sim, "climatecontrol schedule list"), "Climate control schedules:\n==========================\nNo schedules configured.");
  // It is Monday 08:00 in Hong Kong.
  assert_eq!(say(&mut sim, "climatecontrol schedule set mon 8:20/15,17:00"), "Climate control schedule set for mon: 08:20/15,17:00");
  assert_eq!(say(&mut sim, "climatecontrol schedule list"), "Climate control schedules:\n==========================\nMonday    : 08:20/15,17:00\n\nNext scheduled: Monday at 08:20 (15 min)");
  assert!(say(&mut sim, "climatecontrol schedule status").starts_with("Scheduled precondition: ENABLED\nClimate control schedules:"));
  assert_eq!(say(&mut sim, "climatecontrol schedule copy mon tue-thu"), "Schedule '08:20/15,17:00' copied from mon to 3 day(s):\n  tue\n  wed\n  thu");
  assert_eq!(say(&mut sim, "climatecontrol schedule clear wed"), "Climate control schedule cleared for wed");
  assert!(!say(&mut sim, "climatecontrol schedule list").contains("Wednesday"));
  for bad in ["climatecontrol schedule set foo 08:00", "climatecontrol schedule set mon 25:00", "climatecontrol schedule set mon 08:00/90", "climatecontrol schedule copy sun mon"]
    {
    assert!(say(&mut sim, bad).starts_with("ERROR: "), "{bad}");
    }
  pass(&mut sim, 20 * MINUTE);
  assert_eq!(read(&sim, "v.e.hvac"), "yes");
  assert_eq!(sim.take_notes()[0].text, "Scheduled precondition started");
  pass(&mut sim, 15 * MINUTE);
  assert_eq!(read(&sim, "v.e.hvac"), "no");
  say(&mut sim, "climatecontrol schedule disable");
  assert!(say(&mut sim, "climatecontrol schedule status").starts_with("Scheduled precondition: DISABLED"));
  say(&mut sim, "climatecontrol schedule clear all");
  assert!(say(&mut sim, "climatecontrol schedule list").ends_with("No schedules configured."));
  }

#[test]
fn a_drive_uses_energy_and_ends_plugged_in()
  {
  let mut sim = car(80.0);
  let (energy, odometer) = (sim.energy, sim.odometer);
  assert_eq!(say(&mut sim, "demo drive"), "The car drives to the Office");
  pass(&mut sim, 5 * MINUTE);
  for (name, value) in [("v.e.on", "yes"), ("v.e.gear", "1"), ("v.c.state", "stopped"), ("v.c.substate", ""), ("v.c.pilot", "no"), ("v.d.cp", "no"), ("v.e.hvac", "yes"), ("v.p.location", "")]
    {
    assert_eq!(read(&sim, name), value, "{name}");
    }
  assert!(number(&sim, "v.p.speed") > 5.0);
  assert_eq!(code(&mut sim, 11, ""), (1, "The car is driving".to_string()));
  assert!(say(&mut sim, "demo plug").starts_with("Error"));
  assert!(say(&mut sim, "demo door fl open").starts_with("Error"));
  let mut minutes = 5;
  while sim.drive.is_some()
    {
    pass(&mut sim, MINUTE);
    minutes += 1;
    assert!(minutes < 40, "the drive does not end");
    }
  assert!((15..=30).contains(&minutes), "{minutes} min");
  assert!((sim.trip.km - 19.0).abs() < 1.0, "{} km", sim.trip.km);
  assert!((sim.odometer - odometer - sim.trip.km).abs() < 0.001);
  let used = sim.trip.used - sim.trip.recovered;
  assert!((energy - (sim.energy - sim.session.kwh) - used).abs() < 0.02, "the battery gave what was counted");
  let per_km = used * 1000.0 / sim.trip.km;
  assert!((110.0..190.0).contains(&per_km), "{per_km} Wh/km");
  assert!(sim.trip.recovered > 0.0);
  assert_eq!((read(&sim, "v.p.location"), read(&sim, "v.e.on"), read(&sim, "v.d.cp")), ("Office".into(), "no".into(), "yes".into()));
  assert_eq!(read(&sim, "v.c.state"), "charging");
  let report = sim.take_notes();
  assert_eq!(report[0].subtype, "drive.trip.report");
  assert!(report[0].text.starts_with("Trip 1"), "{}", report[0].text);
  // OVMS-X reads the odometer, the trip, the charge and the energy.
  let logs = sim.take_logs();
  assert_eq!(logs.len(), 2);
  let columns: Vec<&str> = logs[1].1.split(',').collect();
  assert_eq!(columns.len(), 36);
  assert!((columns[5].parse::<f64>().unwrap() - logs[0].1.split(',').nth(5).unwrap().parse::<f64>().unwrap() - columns[6].parse::<f64>().unwrap()).abs() < 0.2);
  assert!(columns[13].parse::<f64>().unwrap() > 2.0);
  assert_eq!(say(&mut sim, "demo drive"), "The car drives to Home");
  assert_eq!(say(&mut sim, "demo park"), "The car is parked at Home");
  }

/// Every column that the old apps read as a whole number is one.
fn whole_columns(sim: &Sim, state: &str)
  {
  let whole: &[(u8, &[usize])] =
    &[
    (b'S', &[6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 41]),
    (b'D', &[0, 1, 2, 6, 7, 9, 11, 12, 13, 15, 17]),
    (b'L', &[2, 3, 4, 5, 7, 15, 18]),
    (b'F', &[2, 3, 6, 7]),
    (b'W', &[8]),
    ];
  let all = metrics(sim);
  for (record, columns) in whole
    {
    let line = render_metrics(*record, |name| all.get(name).cloned());
    let fields: Vec<&str> = line.split(',').collect();
    for column in *columns
      {
      assert!(fields[*column].parse::<i64>().is_ok(), "{state}: {} {column} is {:?} in {line}", *record as char, fields[*column]);
      }
    }
  }

/// A day of routine: it drives about every hour, never runs empty, and
/// every old record can be read by the apps in every state.
#[test]
fn a_day_of_routine_and_whole_numbers_for_the_old_apps()
  {
  let mut sim = car(60.0);
  sim.set_ambient(25, MONDAY);
  let (mut drives, mut was, mut lowest) = (0, false, 100.0f64);
  for minute in 0..24 * 60
    {
    pass(&mut sim, MINUTE);
    let on = sim.drive.is_some();
    drives += i32::from(on && !was);
    was = on;
    lowest = lowest.min(sim.soc());
    if minute % 7 == 0
      {
      whole_columns(&sim, "routine");
      }
    }
  assert!((18..=26).contains(&drives), "{drives} drives a day");
  assert!(lowest > 20.0, "{lowest}");
  assert!(sim.take_notes().is_empty());
  }

#[test]
fn nobody_can_freeze_the_car()
  {
  let mut sim = car(80.0);
  let mut driven = false;
  for _ in 0..30
    {
    say(&mut sim, "unlock");
    say(&mut sim, "wakeup");
    pass(&mut sim, 5 * MINUTE);
    driven |= sim.drive.is_some();
    }
  assert!(driven, "commands every five minutes stop the routine");
  let mut sim = car(80.0);
  say(&mut sim, "valet");
  say(&mut sim, "unlock");
  say(&mut sim, "demo door trunk open");
  say(&mut sim, "demo tyre fl 120");
  say(&mut sim, "demo 12v low");
  say(&mut sim, "config set xdemo cabintemp 28");
  assert_eq!(read(&sim, "v.b.12v.voltage.alert"), "yes");
  assert_eq!((read(&sim, "v.tp.fl.p"), read(&sim, "v.t.alert")), ("120.0".to_string(), "2,0,0,0".to_string()));
  for _ in 0..7
    {
    // Other changes do not prolong these.
    pass(&mut sim, 5 * MINUTE);
    say(&mut sim, "wakeup");
    }
  assert_eq!((read(&sim, "v.e.valet"), read(&sim, "v.e.locked"), read(&sim, "v.d.trunk")), ("no".into(), "yes".into(), "no".into()));
  assert_eq!((read(&sim, "v.t.alert"), read(&sim, "v.b.12v.voltage.alert")), ("0,0,0,0".to_string(), "no".to_string()));
  assert_eq!(read(&sim, "v.e.cabinsetpoint"), "28.0");
  pass(&mut sim, DAY);
  assert_eq!(read(&sim, "v.e.cabinsetpoint"), "22.0");
  }

#[test]
fn tyre_sensors_can_be_mapped()
  {
  let mut sim = car(80.0);
  say(&mut sim, "demo tyre fl 200");
  assert_eq!(say(&mut sim, "tpms map set fl=fr fr=fl"), "Mapping saved successfully");
  assert_eq!((read(&sim, "v.tp.fr.p"), read(&sim, "v.t.map")), ("200.0".to_string(), "1,0,2,3".to_string()));
  assert!(read(&sim, "v.t.pressure").split(',').nth(1) == Some("200.0"));
  let text = say(&mut sim, "tpms map get");
  let fields: Vec<&str> = text.split(',').collect();
  assert_eq!((fields.len(), &fields[..6], &fields[fields.len() - 6..]), (35, &["4", "FL", "FR", "RL", "RR", "4"][..], &["4", "1", "0", "2", "3", "1"][..]), "{text}");
  assert!(say(&mut sim, "tpms map set fl=xx").starts_with("Error"));
  say(&mut sim, "tpms map reset");
  assert_eq!(read(&sim, "v.tp.fl.p"), "200.0");
  }

#[test]
fn lists_and_texts_for_the_apps()
  {
  let mut sim = car(50.0);
  let features = run(&mut sim, &CommandBody::Code { code: 1, params: String::new() }).lines;
  let parameters = run(&mut sim, &CommandBody::Code { code: 3, params: String::new() }).lines;
  assert_eq!((features.len(), parameters.len()), (32, 32));
  assert_eq!((features[15].line, features[15].output.as_str()), (Some((15, 32)), "1"));
  assert!(parameters.iter().all(|line| line.output.is_empty()));
  assert_eq!(code(&mut sim, 2, "9,55"), ok());
  pass(&mut sim, 1_000);
  assert_eq!(sim.take_notes()[0].subtype, "batt.soc.alert");
  assert_eq!(code(&mut sim, 2, "3,1").0, 1);
  assert_eq!(code(&mut sim, 4, "0,hello").0, 1);
  assert_eq!(code(&mut sim, 41, "*100#").0, 1);
  assert_eq!(code(&mut sim, 203, "").0, 2);
  assert!(run(&mut sim, &CommandBody::Code { code: 5, params: String::new() }).lines.is_empty());
  assert!(run(&mut sim, &CommandBody::Code { code: 6, params: String::new() }).note.expect("note").text.contains("Charging"));
  let status = say(&mut sim, "stat");
  assert!(status.starts_with("Standard - Charging\n230.0V/32.0A "), "{status}");
  assert!(status.contains("\nSOC: 50.") && status.contains("\nFull: "), "{status}");
  let all = say(&mut sim, "metrics list");
  assert!(all.lines().count() > 195, "{}", all.lines().count());
  assert!(all.contains(&format!("{:<40} 50.0%", "v.b.soc")), "{all}");
  assert!(all.lines().all(|line| !line.starts_with("v2.")));
  assert_eq!(say(&mut sim, "metrics list m.net.type"), format!("{:<40} wifi", "m.net.type"));
  let cells = say(&mut sim, "metrics list -m v.b.c.voltage");
  assert_eq!(cells.lines().find(|line| line.starts_with("v.b.c.voltage ")).expect("cells").split(',').count(), 96);
  assert_eq!(say(&mut sim, "metrics list nothing"), "Unrecognised metric name");
  assert!(say(&mut sim, "ota status").contains("\nServer Available:  3.3.006 (no update required)"));
  assert!(!say(&mut sim, "ota status nocheck").contains("Server"));
  assert!(say(&mut sim, "config list").contains("xdemo                Demo car"));
  assert!(say(&mut sim, "config list ota").starts_with("ota (readable writeable)\n  auto.allow.modem: no"));
  assert_eq!(say(&mut sim, "config rm xdemo cabintemp"), "Instance cabintemp has been removed.");
  assert!(say(&mut sim, "location status").contains("Active locations: Home"));
  assert_eq!(say(&mut sim, "module factory reset"), "Unrecognised command");
  assert!(say(&mut sim, "demo reset").contains("back to normal"));
  }

/// What a visitor types never comes back, and nothing makes the car fail.
#[test]
fn free_text_is_never_repeated()
  {
  let mut sim = car(60.0);
  let word = "zqx<b>";
  let commands = "demo soc @;demo soc nan;demo soc inf;demo door @ open;demo tyre @ 200;demo tyre fl @;demo climate @;demo timer @;demo @;@;config set @ a b;config set xdemo @ 1;config set xdemo suffsoc @;config set xdemo suffsoc 1e1;config set vehicle id @;config list @;config rm @ x;metrics list @;metrics list é;tpms map set @=fl;tpms map set @;climatecontrol schedule set @ 08:00;climatecontrol schedule set mon @;climatecontrol schedule set mon ,,;climatecontrol schedule copy mon @;climatecontrol schedule clear @;xrt cfg load @;homelink @;charge mode @;charge current @;lock @;valet @;stat @;charge mode é;charge mode";
  for command in commands.split(';')
    {
    let answer = say(&mut sim, &command.replace('@', word));
    assert!(!answer.contains("zqx"), "{command}: {answer}");
    }
  for number in 0..60
    {
    for params in ["", "zqx", "1", "-1", "zqx,zqx", "1,zqx", "99999999999999999999", ",,,,"]
      {
      let answer = run(&mut sim, &CommandBody::Code { code: number, params: params.to_string() });
      assert!(answer.lines.iter().all(|line| !line.output.contains("zqx")), "{number},{params}");
      }
    }
  assert!(metrics(&sim).values().all(|value| !value.contains("zqx") && !value.is_empty()));
  }

/// Every metric of the contract has a value in some state, and the car has
/// none that the contract does not know.
#[test]
fn every_metric_of_the_contract()
  {
  let file: serde_json::Value = serde_json::from_str(include_str!("../../../docs/api/metrics.json")).expect("json");
  let known: BTreeSet<String> = file["metrics"].as_array().expect("metrics").iter().map(|row| row["name"].as_str().expect("name").to_string()).collect();
  let mut sim = car(60.0);
  say(&mut sim, "valet");
  let mut seen: BTreeSet<String> = metrics(&sim).into_keys().collect();
  say(&mut sim, "demo drive");
  pass(&mut sim, MINUTE);
  seen.extend(metrics(&sim).into_keys());
  assert_eq!(known.difference(&seen).collect::<Vec<_>>(), Vec::<&String>::new(), "missing");
  let extra: Vec<&String> = seen.difference(&known).filter(|name| !name.starts_with("v2.") && !name.ends_with(".valid") && !matches!(name.as_str(), "v.t.names" | "v.t.map")).collect();
  assert!(extra.is_empty(), "{extra:?}");
  }

/// Open a throwaway SQLite-backed kernel with default limits, one per
/// test so the store files never collide.
async fn kernel() -> Core
  {
  use std::sync::atomic::
    {
    AtomicU64,
    Ordering,
    };
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir().join(format!("ovms-democar-{}-{n}.db", std::process::id()));
  let url = format!("sqlite:{}", path.display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("store");
  let history = HistoryStore::none();
  Core::open(store, history, ovms_core::CoreLimits::default()).await.expect("core")
  }

/// Create the `demo` user and `DEMO` vehicle every test drives.
async fn provision(kernel: &Core)
  {
  let user = kernel.registry().create_user(&NewUser
    {
    username: "demo".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    // The server creates the demo owner, so the unverified purge never
    // reaches it.
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  kernel.registry().create_vehicle(&NewVehicle
    {
    vehicle_id: "DEMO".to_string(),
    owner_id: user.id,
    name: Some("Demo car".to_string()),
    password_nonce: vec![0; 24],
    password_ciphertext: vec![1; 16],
    is_public: false,
    disabled: false,
    created_at: unix_ms(),
    phone: String::new(),
    }).await.expect("vehicle");
  }

/// Read one live metric for the demo vehicle, with the source that set it.
fn metric(kernel: &Core, name: &str) -> Option<(String, Source)>
  {
  let path = metric_name_to_path(name)?;
  let suffix = format!("/metric/{path}");
  for item in kernel.live().metrics("demo", "DEMO")
    {
    if item.topic.ends_with(&suffix)
      && let LiveWrite::Metric(entry) = item.entry
      {
      return Some((entry.value, entry.source));
      }
    }
  None
  }

/// Submit a command as the HTTP v2 interface and wait for the car to
/// finish it, panicking if it never queues.
async fn command(kernel: &Core, body: CommandBody) -> ovms_core::CommandDone
  {
  let (result, ticket) = kernel.submit_command(CommandRequest
    {
    username: "demo".to_string(),
    vehicle_id: "DEMO".to_string(),
    principal: Principal::Vehicle
      {
      vehicle_id: "DEMO".to_string(),
      },
    interface: Interface::HttpV2,
    body,
    }).await.expect("submit");
  let SubmitResult::Queued(_) = result
  else
    {
    panic!("command was not queued");
    };
  ticket.expect("ticket").done.await.expect("done")
  }

fn options(kernel: &Core) -> Options
  {
  Options
    {
    kernel: kernel.clone(),
    vehicle: "DEMO".to_string(),
    ambient: Ambient::Fixed(27),
    pushes_per_hour: 0,
    }
  }

fn text(words: &str) -> CommandBody
  {
  CommandBody::Text(words.to_string())
  }

#[tokio::test]
async fn commands_through_the_router_show_at_once()
  {
  let kernel = kernel().await;
  provision(&kernel).await;
  let demo = start(options(&kernel)).expect("start");
  let presence = kernel.hubs().presence("demo", "DEMO");
  assert_eq!(presence.uplink, UplinkKind::Mp);
  assert!(presence.mp.as_ref().is_some_and(|link| link.peer.is_none()));
  assert_eq!(metric(&kernel, "v.type").expect("type"), ("DEMO".to_string(), Source::Democar));
  assert_eq!(metric(&kernel, "v.c.state").expect("state").0, "charging");
  let stopped = command(&kernel, text("charge stop")).await;
  assert_eq!((stopped.state, stopped.output.as_str()), (CommandState::Completed, "Charge has been stopped"));
  assert_eq!(metric(&kernel, "v.c.state").expect("state").0, "stopped", "before the answer");
  let refused = command(&kernel, CommandBody::Code { code: 12, params: String::new() }).await;
  assert_eq!((refused.state, refused.output.as_str()), (CommandState::Failed, "The car is not charging"));
  let listed = command(&kernel, CommandBody::Code { code: 1, params: String::new() }).await;
  assert_eq!(listed.output.lines().count(), 32);
  assert_eq!(listed.output.lines().nth(15), Some("15,32,1"));
  assert!(command(&kernel, text("metrics list")).await.output.lines().count() > 195);
  drop(demo);
  assert_eq!(kernel.hubs().presence("demo", "DEMO").uplink, UplinkKind::None);
  }

#[tokio::test]
async fn a_restart_goes_on_and_removes_what_is_gone()
  {
  let kernel = kernel().await;
  provision(&kernel).await;
  for (name, value) in [("v.p.odometer", "54321.5"), ("v.b.soc", "41.5"), ("v.c.kwh.grid.total", "777.25"), ("v.old.metric", "1"), ("v.p.valet.latitude", "22.1")]
    {
    kernel.apply(Change::Metric
      {
      username: "demo".to_string(),
      vehicle: "DEMO".to_string(),
      path: metric_name_to_path(name).expect("path"),
      value: value.to_string(),
      source: Source::Democar,
      updated: unix_ms(),
      }).expect("seed");
    }
  let _demo = start(options(&kernel)).expect("start");
  assert_eq!(metric(&kernel, "v.p.odometer").expect("odometer").0, "54321.5");
  assert_eq!(metric(&kernel, "v.b.soc").expect("soc").0, "41.5");
  assert_eq!(metric(&kernel, "v.c.kwh.grid.total").expect("total").0, "777.25");
  assert!(metric(&kernel, "v.old.metric").is_none());
  assert!(metric(&kernel, "v.p.valet.latitude").is_none());
  }

/// Many clients at once: the last state is the one that is shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_at_the_same_time_leave_one_truth()
  {
  let kernel = kernel().await;
  provision(&kernel).await;
  let _demo = start(options(&kernel)).expect("start");
  let mut tasks = Vec::new();
  for index in 0..8
    {
    let kernel = kernel.clone();
    tasks.push(tokio::spawn(async move
      {
      command(&kernel, text(if index % 2 == 0 { "lock" } else { "unlock" })).await
      }));
    }
  for task in tasks
    {
    assert_eq!(task.await.expect("task").state, CommandState::Completed);
    }
  let listed = command(&kernel, text("metrics list v.e.locked")).await.output;
  let shown = metric(&kernel, "v.e.locked").expect("locked").0;
  assert!(listed.ends_with(&format!(" {shown}")), "{listed} and {shown}");
  }

#[tokio::test]
async fn a_failed_observatory_read_keeps_the_last_temperature()
  {
  let kernel = kernel().await;
  provision(&kernel).await;
  tokio::time::pause();
  let script = Arc::new(tokio::sync::Mutex::new(VecDeque::from([
    Ok(21),
    Err("down".to_string()),
  ])));
  let _demo = start(Options
    {
    kernel: kernel.clone(),
    vehicle: "DEMO".to_string(),
    ambient: Ambient::Script(script.clone()),
    pushes_per_hour: 0,
    }).expect("start");
  for _ in 0..500
    {
    if metric(&kernel, "v.e.temp").is_some_and(|(value, _)| value == "21.0")
      {
      break;
      }
    tokio::task::yield_now().await;
    }
  assert_eq!(metric(&kernel, "v.e.temp").expect("temp").0, "21.0");
  for _ in 0..60
    {
    tokio::time::sleep(Duration::from_secs(60)).await;
    }
  assert!(script.lock().await.is_empty(), "the hourly weather poll did not run");
  assert_eq!(metric(&kernel, "v.e.temp").expect("temp").0, "21.0");
  }

/// One command of a visitor never stops the routine for the others.
#[test]
fn the_routine_outlives_every_setting()
  {
  let drives = |sim: &mut Sim, hours: i64, again: &str, every: i64|
    {
    let (mut count, mut was) = (0, false);
    for minute in 0..hours * 60
      {
      if !again.is_empty() && minute % every == 0
        {
        say(sim, again);
        }
      pass(sim, MINUTE);
      count += i32::from(sim.drive.is_some() && !was);
      was = sim.drive.is_some();
      }
    count
    };
  for (command, least) in [("demo timer 1440", 12), ("config set xdemo suffsoc 1", 12), ("config set xdemo suffrange 1", 12), ("charge mode storage", 16), ("charge current 6", 16), ("demo soc 10", 16), ("demo unplug", 16)]
    {
    let mut sim = car(60.0);
    say(&mut sim, command);
    let count = drives(&mut sim, 24, "", 1);
    assert!(count >= least, "{command}: {count} drives a day");
    }
  for command in ["demo reset", "demo unplug", "demo soc 10", "unlock", "charge stop", "demo climate 30"]
    {
    let mut sim = car(60.0);
    let count = drives(&mut sim, 24, command, 20);
    assert!(count >= 8, "{command} every 20 min: {count} drives a day");
    }
  }

#[test]
fn current_mode_and_timers_end()
  {
  let mut sim = car(40.0);
  say(&mut sim, "charge current 6");
  say(&mut sim, "charge mode storage");
  say(&mut sim, "climatecontrol schedule set fri 07:30");
  pass(&mut sim, 31 * MINUTE);
  assert_eq!((read(&sim, "v.c.climit"), read(&sim, "v.c.mode")), ("32".to_string(), "storage".to_string()));
  pass(&mut sim, DAY);
  assert_eq!((read(&sim, "v.c.mode"), read(&sim, "v.c.limit.soc")), ("standard".to_string(), "80".to_string()));
  assert!(say(&mut sim, "climatecontrol schedule list").contains("Friday"), "a weekly timer lasts a week");
  pass(&mut sim, 7 * DAY);
  assert!(!say(&mut sim, "climatecontrol schedule list").contains("Friday"));
  }

#[test]
fn charge_to_just_below_the_limit_shows_done()
  {
  let mut sim = car(80.0);
  assert_eq!(read(&sim, "v.c.state"), "done");
  say(&mut sim, "demo soc 79.7");
  assert_eq!(read(&sim, "v.c.state"), "charging");
  pass(&mut sim, MINUTE);
  assert_eq!(read(&sim, "v.c.state"), "done");
  let said: Vec<&str> = sim.take_notes().iter().map(|note| note.subtype).collect();
  assert_eq!(said, ["charge.started", "charge.done"]);
  }

#[test]
fn odd_moments()
  {
  // A reset while it drives.
  let mut sim = car(80.0);
  say(&mut sim, "demo drive");
  pass(&mut sim, 5 * MINUTE);
  let odometer = sim.odometer;
  say(&mut sim, "demo reset");
  assert_eq!((read(&sim, "v.e.on"), read(&sim, "v.p.location"), sim.odometer), ("no".to_string(), "Home".to_string(), odometer));
  // Starting and ending drives leaves no trips.
  for _ in 0..20
    {
    say(&mut sim, "demo drive");
    pass(&mut sim, 5_000);
    say(&mut sim, "demo park");
    }
  assert!(sim.take_logs().is_empty());
  // The clock is set back an hour, and the car goes on.
  let mut sim = car(50.0);
  sim.step(MONDAY - 3_600_000);
  let level = sim.soc();
  pass(&mut sim, MINUTE);
  assert!(sim.soc() > level);
  // Steps of less than two seconds do not lose time.
  let mut sim = car(50.0);
  for step in 1..=100
    {
    sim.step(MONDAY + step * 1_900);
    }
  assert_eq!(sim.now, MONDAY + 190_000);
  assert!((sim.session.seconds - 190.0).abs() < 0.1);
  // Climate and cooling at the lowest current never drain it on the cable.
  let mut sim = car(50.0);
  sim.set_ambient(36, MONDAY);
  for command in ["charge current 6", "demo climate 30", "charge cooldown"]
    {
    say(&mut sim, command);
    }
  pass(&mut sim, 5 * MINUTE);
  assert!(sim.soc() >= 50.0 && !say(&mut sim, "stat").contains("A -"));
  assert!(say(&mut sim, "config set vehicle tpms.fl 0.5").starts_with("Error"));
  }

/// The columns that the old apps read as whole numbers, in the states that
/// only a visitor makes.
#[test]
fn whole_numbers_in_every_state()
  {
  let prepare: [(&str, &[&str]); 7] = [("stopped", &["charge stop"]), ("timer", &["charge stop", "demo timer 90"]), ("unplugged", &["demo unplug"]), ("topoff", &["config set xdemo suffsoc 40", "charge start"]), ("cooling", &["charge cooldown", "config set xdemo suffrange 120.5"]), ("driving", &["demo drive"]), ("settings", &["config set xdemo suffsoc 77.5", "climatecontrol on", "demo tyre fl 100"])];
  for (state, commands) in prepare
    {
    let mut sim = car(60.0);
    for command in commands
      {
      assert!(!say(&mut sim, command).starts_with("Error"), "{command}");
      }
    pass(&mut sim, 90_000);
    whole_columns(&sim, state);
    }
  }

/// A change takes at most half of what the hub holds for a slow client.
#[test]
fn a_step_publishes_few_metrics()
  {
  let mut sim = car(60.0);
  say(&mut sim, "demo drive");
  pass(&mut sim, MINUTE);
  let before = metrics(&sim);
  pass(&mut sim, 10_000);
  let changed = metrics(&sim).iter().filter(|(name, value)| before.get(*name) != Some(value)).count();
  assert!(changed < 90, "{changed}");
  }

/// The same against visitors that never stop.
#[test]
fn the_routine_outlives_a_stubborn_visitor()
  {
  for (commands, seconds, least) in [("wakeup", 60, 12), ("charge stop;demo soc 24", 60, 5), ("demo unplug;demo soc 24", 60, 5), ("charge current 6", 1_500, 12), ("demo soc 10;charge stop", 1_500, 5)]
    {
    let mut sim = car(20.0);
    let (mut count, mut was) = (0, false);
    for _ in 0..DAY / 1000 / seconds
      {
      for command in commands.split(';')
        {
        say(&mut sim, command);
        }
      pass(&mut sim, seconds * 1000);
      count += i32::from(sim.drive.is_some() && !was);
      was = sim.drive.is_some();
      }
    assert!(count >= least, "{commands} every {seconds} s: {count} drives a day");
    }
  // Full while it charges for its next drive.
  let mut sim = car(30.0);
  say(&mut sim, "config set xdemo suffsoc 1");
  say(&mut sim, "demo soc 15");
  pass(&mut sim, MINUTE);
  assert!(!sim.charging(), "over the limit");
  let mut waited = 0;
  while !sim.charging()
    {
    pass(&mut sim, MINUTE);
    waited += 1;
    assert!(waited < 90, "no charge for the next drive");
    }
  say(&mut sim, "demo soc 100");
  // A visitor just acted: that gives 15 minutes.
  pass(&mut sim, 16 * MINUTE);
  assert!(sim.drive.is_some());
  }
