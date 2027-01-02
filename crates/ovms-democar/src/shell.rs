// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The commands of the demo car: the numbered ones of the MP protocol and
//! the text commands, with the answers of the firmware, which the apps
//! parse. An answer never repeats what the visitor typed.

use ovms_core::
  {
  CommandBody,
  CommandReply,
  NotifyKind,
  };

use crate::report::
  {
  map,
  metrics,
  stat,
  trip,
  unit,
  wait,
  VERSION,
  };
use crate::settings::PARAMS;
use crate::sim::
  {
  whole,
  Climate,
  Note,
  Sim,
  DAYS,
  DOORS,
  MINUTE,
  WHEELS,
  };

const UNKNOWN: &str = "Unrecognised command";
const LIST: u32 = 32;

const HELP: &str = "\
Commands of the demo car:
demo drive | park: start a drive, end it at once
demo plug | unplug: the charge cable
demo soc <10-100>: set the charge, for example 79.7
demo timer <1-1440> | off: start charging in so many minutes
demo climate <5-30>: climate control for so many minutes
demo door fl|fr|rl|rr|hood|trunk open|close
demo tyre fl|fr|rl|rr <50-400>: pressure in kPa
demo 12v low | ok
demo alarm on | off
demo reset: everything back to normal
Also: stat, stat trip, charge, climatecontrol, lock, unlock, valet, unvalet, homelink, wakeup, metrics list, config, tpms, location, ota status, xrt cfg load <0-3>
Everybody shares this car. What you change returns to normal by itself.";

/// Runs one command.
pub fn run(sim: &mut Sim, body: &CommandBody) -> Answer
  {
  match body
    {
    CommandBody::Text(text) | CommandBody::Code { code: 7, params: text } =>
      {
      let output = shell(sim, text).unwrap_or_else(|text| text);
      Answer::lines(vec![reply(7, 0, &output)])
      }
    CommandBody::Code { code, params } => numbered(sim, *code, params),
    }
  }

pub struct Answer
  {
  pub lines: Vec<CommandReply>,
  /// The answer to code 6 is a notification.
  pub note: Option<Note>,
  }

impl Answer
  {
  fn lines(lines: Vec<CommandReply>) -> Self
    {
    Self
      {
      lines,
      note: None,
      }
    }
  }

fn reply(code: u32, result: u8, output: &str) -> CommandReply
  {
  CommandReply
    {
    id: None,
    code,
    result,
    output: output.to_string(),
    line: None,
    }
  }

/// The numbered commands. Success is silent, a refusal says why.
fn numbered(sim: &mut Sim, code: u32, params: &str) -> Answer
  {
  let fields: Vec<&str> = params.split(',').map(str::trim).collect();
  let first = fields[0];
  let second = fields.get(1).copied().unwrap_or("");
  let done: Result<(), &str> = match code
    {
    1 | 3 =>
      {
      let lines = (0..LIST).map(|index|
        {
        let value = if code == 3 { String::new() } else { feature(sim, index) };
        CommandReply
          {
          line: Some((index, LIST)),
          ..reply(code, 0, &value)
          }
        }).collect();
      return Answer::lines(lines);
      }
    2 => match (first, second)
      {
      ("8", value) => set(sim, "vehicle", "stream", value),
      ("9", value) => set(sim, "vehicle", "minsoc", value),
      ("14", value) => set(sim, "vehicle", "carbits", value),
      ("15", "1") => Ok(()),
      _ => Err("Feature not supported by vehicle"),
      },
    4 => Err("Parameter key not supported"),
    // The server completes a restart itself. The car stays online: one
    // visitor must not take it away from the others.
    5 =>
      {
      sim.started = sim.now;
      return Answer::lines(Vec::new());
      }
    6 =>
      {
      return Answer
        {
        lines: vec![reply(6, 0, "")],
        note: Some(Note
          {
          kind: NotifyKind::Info,
          subtype: "charge.status",
          text: stat(sim),
          }),
        };
      }
    10 => if first.parse::<u8>().is_ok() { sim.set_mode(first).map(drop) } else { Err("The mode is 0, 1, 3 or 4") },
    11 => sim.charge_start(),
    12 => sim.charge_stop(),
    15 => sim.set_amps(first).map(drop),
    // Both or neither.
    16 =>
      {
      if !matches!(first, "0" | "1" | "3" | "4")
        {
        Err("The mode is 0, 1, 3 or 4")
        }
      else
        {
        sim.set_amps(second).and_then(|_| sim.set_mode(first)).map(drop)
        }
      }
    17 => match first
      {
      "0" => sim.set_timer(None),
      "1" => whole(second, 0, 86_399).ok_or("The start is 0 to 86399 seconds after midnight UTC").and_then(|start| sim.set_timer(Some(start))),
      _ => Err("The timer is 0 or 1"),
      },
    18 | 19 =>
      {
      sim.wake();
      Ok(())
      }
    20 | 22 =>
      {
      sim.lock(code == 20);
      Ok(())
      }
    21 | 23 =>
      {
      sim.set_valet(code == 21);
      Ok(())
      }
    24 if matches!(first, "" | "0" | "1" | "2") =>
      {
      sim.wake();
      Ok(())
      }
    24 => Err("The HomeLink button is 0, 1 or 2"),
    25 =>
      {
      sim.cool_down();
      Ok(())
      }
    26 => match first
      {
      "1" =>
        {
        sim.climate_on(10);
        Ok(())
        }
      "0" =>
        {
        sim.climate_off();
        Ok(())
        }
      _ => Err("Climate control is 0 or 1"),
      },
    41 | 49 => Err("No modem"),
    _ => return Answer::lines(vec![reply(code, 2, "")]),
    };
  Answer::lines(vec![match done
    {
    Ok(()) => reply(code, 0, ""),
    Err(why) => reply(code, 1, why),
    }])
  }

fn feature(sim: &Sim, index: u32) -> String
  {
  match index
    {
    8 => sim.settings.get("vehicle", "stream").to_string(),
    9 => sim.settings.get("vehicle", "minsoc").to_string(),
    14 => sim.settings.get("vehicle", "carbits").to_string(),
    15 => "1".to_string(),
    _ => "0".to_string(),
    }
  }

fn set(sim: &mut Sim, param: &str, key: &str, value: &str) -> Result<(), &'static str>
  {
  sim.settings.set(param, key, value, sim.now)?;
  sim.configured();
  Ok(())
  }

/// A text command. `Err` is an answer too: the module has no other way to
/// say that a text command failed.
fn shell(sim: &mut Sim, text: &str) -> Result<String, String>
  {
  let lower = text.to_ascii_lowercase().replace(['"', '\''], "");
  let words: Vec<&str> = lower.split_whitespace().collect();
  let error = |why: &str| format!("Error: {why}");
  let fine = |text: &str| Ok(text.to_string());
  match words.as_slice()
    {
    ["help"] | ["?"] | ["demo"] | ["demo", "help"] => fine(HELP),
    ["stat"] => Ok(stat(sim)),
    ["stat", "trip"] => Ok(trip(sim)),
    ["charge", "start"] => sim.charge_start().map(|()| "Charge has been started".to_string()).map_err(|why| format!("Error: Could not start charge. {why}.")),
    ["charge", "stop"] => sim.charge_stop().map(|()| "Charge has been stopped".to_string()).map_err(|why| format!("Error: Could not stop charge. {why}.")),
    ["charge", "mode", mode] => if mode.len() > 1 { sim.set_mode(mode) } else { Err("The mode is standard, storage, range or performance") }.map(|mode| format!("Charge mode '{mode}' set")).map_err(error),
    ["charge", "current", amps] => sim.set_amps(amps).map(|amps| format!("Charge current limit set to {amps}A")).map_err(error),
    ["charge", "cooldown"] =>
      {
      sim.cool_down();
      fine("Cooldown has been started")
      }
    ["lock"] | ["lock", _] =>
      {
      sim.lock(true);
      fine("Vehicle locked")
      }
    ["unlock"] | ["unlock", _] =>
      {
      sim.lock(false);
      fine("Vehicle unlocked")
      }
    ["valet"] | ["valet", _] =>
      {
      sim.set_valet(true);
      fine("Vehicle valet mode activated")
      }
    ["unvalet"] | ["unvalet", _] =>
      {
      sim.set_valet(false);
      fine("Vehicle valet mode deactivated")
      }
    ["wakeup"] =>
      {
      sim.wake();
      fine("Vehicle has been woken")
      }
    ["homelink", button] | ["homelink", button, _] => match whole(button, 1, 3)
      {
      Some(button) =>
        {
        sim.wake();
        Ok(format!("Homelink #{button} activated"))
        }
      None => Err(error("Homelink button should be in range 1..3")),
      },
    ["climatecontrol", "on"] =>
      {
      sim.climate_on(10);
      fine("Climate Control on")
      }
    ["climatecontrol", "off"] =>
      {
      sim.climate_off();
      fine("Climate Control off")
      }
    ["climatecontrol", "schedule", rest @ ..] => schedule(sim, rest),
    ["xrt", "cfg", "load", profile] => match whole(profile, 0, 3)
      {
      Some(profile) =>
        {
        sim.set_profile(profile);
        Ok(format!("CFG LOAD #{profile}: OK, tuning changed"))
        }
      None => Err(error("The profile is 0 to 3")),
      },
    ["metrics", "list" | "get", rest @ ..] => metric_list(sim, rest),
    ["config", rest @ ..] => config(sim, rest),
    ["tpms", rest @ ..] => tpms(sim, rest),
    ["location", "status"] => Ok(location(sim)),
    ["location", "list"] =>
      {
      let end = sim.route.spot(sim.route.length());
      let home = sim.route.spot(0.0);
      let mark = |name: &str| if sim.place() == Some(name) { "*" } else { "" };
      Ok(format!("{}Home: {:.6},{:.6},100\n{}Office: {:.6},{:.6},100", mark("Home"), home.lat, home.lon, mark("Office"), end.lat, end.lon))
      }
    ["ota", "status"] => Ok(format!("{}\nServer Available:  {VERSION} (no update required)", ota())),
    ["ota", "status", "nocheck"] => Ok(ota()),
    ["module", "reset"] =>
      {
      sim.started = sim.now;
      fine("Resetting system...")
      }
    ["demo", rest @ ..] => tester(sim, rest),
    _ => fine(UNKNOWN),
    }
  }

fn ota() -> String
  {
  format!("Firmware:          {VERSION}\nPartition type:    v3-35\nRunning partition: ota_0\nBoot partition:    ota_0\nOTA_O image:       {VERSION}")
  }

fn location(sim: &Sim) -> String
  {
  let spot = sim.spot();
  let mut out = format!("Currently at {:.6},{:.6} (GPS lock, 12 satellites, reliable)\n", spot.lat, spot.lon);
  if sim.drive.is_none()
    {
    out.push_str(&format!("Vehicle is parked at {:.6},{:.6}\n", spot.lat, spot.lon));
    }
  out.push_str("There are 2 locations defined\n");
  match sim.place()
    {
    Some(place) => out.push_str(&format!("Active locations: {place}")),
    None => out.push_str("No active locations"),
    }
  out
  }

/// One metric per line, as the module prints them.
fn metric_list(sim: &Sim, words: &[&str]) -> Result<String, String>
  {
  let wanted = words.iter().find(|word| !word.starts_with('-')).copied().unwrap_or("");
  let lines: Vec<String> = metrics(sim).iter()
    .filter(|(name, _)| !name.starts_with("v2.") && !name.ends_with(".valid") && name.contains(wanted))
    .map(|(name, value)| format!("{name:<40.40} {value}{}", unit(name)))
    .collect();
  if lines.is_empty() { Err("Unrecognised metric name".to_string()) } else { Ok(lines.join("\n")) }
  }

fn config(sim: &mut Sim, words: &[&str]) -> Result<String, String>
  {
  match words
    {
    ["list"] => Ok(PARAMS.iter().map(|(name, title)| format!("{name:<20} {title}")).collect::<Vec<_>>().join("\n")),
    ["list", param] =>
      {
      let Some((name, _)) = PARAMS.iter().find(|(name, _)| name == param)
      else
        {
        return Err("Error: parameter not found".to_string());
        };
      let mut out = format!("{name} (readable writeable)");
      for (key, value) in sim.settings.list(name)
        {
        out.push_str(&format!("\n  {key}: {value}"));
        }
      if *name == "vehicle"
        {
        for (day, (short, _)) in DAYS.iter().enumerate()
          {
          if let Some(times) = day_text(sim, day)
            {
            out.push_str(&format!("\n  climate.schedule.{short}: {times}"));
            }
          }
        }
      Ok(out)
      }
    ["set", param, key, value] => set(sim, param, key, value).map(|()| "Parameter has been set.".to_string()).map_err(|why| format!("Error: {why}")),
    ["rm", param, key] =>
      {
      if !sim.settings.remove(param, key)
        {
        return Err("Error: parameter not found".to_string());
        }
      sim.configured();
      Ok(format!("Instance {key} has been removed."))
      }
    _ => Err(UNKNOWN.to_string()),
    }
  }

fn tpms(sim: &mut Sim, words: &[&str]) -> Result<String, String>
  {
  match words
    {
    ["status"] =>
      {
      let lines: Vec<String> = WHEELS.iter().enumerate().map(|(wheel, name)|
        {
        let (pressure, temp, level) = sim.tyre(wheel);
        format!("{}: {pressure:.1}kPa {temp:.1}°C {}", name.to_uppercase(), ["OK", "WARNING", "ALERT"][usize::from(level.min(2))])
        }).collect();
      Ok(lines.join("\n"))
      }
    ["map", "get"] =>
      {
      let all = metrics(sim);
      let read = |name: &str| all.get(name).cloned().unwrap_or_default();
      Ok(format!("4,FL,FR,RL,RR,4,{},1,4,{},1,4,{},1,4,{},1,4,{},1", read("v.t.pressure"), read("v.t.temp"), read("v.t.health"), read("v.t.alert"), map(sim)))
      }
    ["map", "set", pairs @ ..] if !pairs.is_empty() =>
      {
      let mut found = Vec::new();
      for pair in pairs
        {
        let (to, from) = pair.split_once('=').ok_or("Error: Invalid argument (expected format: wheel=wheel)")?;
        let index = |name: &str| WHEELS.iter().position(|wheel| *wheel == name);
        let (Some(to), Some(from)) = (index(to), index(from))
        else
          {
          return Err("Error: Unknown wheel. Use fl, fr, rl and rr".to_string());
          };
        found.push((to, from));
        }
      for (to, from) in found
        {
        set(sim, "vehicle", &format!("tpms.{}", WHEELS[to]), &from.to_string())?;
        }
      Ok("Mapping saved successfully".to_string())
      }
    ["map", "reset"] =>
      {
      for wheel in WHEELS
        {
        sim.settings.remove("vehicle", &format!("tpms.{wheel}"));
        }
      sim.configured();
      Ok("TPMS mapping reset to default".to_string())
      }
    _ => Err(UNKNOWN.to_string()),
    }
  }

fn day_of(name: &str) -> Option<usize>
  {
  DAYS.iter().position(|(short, _)| *short == name)
  }

/// `07:30/10,17:00`, or nothing for a day without timers.
fn day_text(sim: &Sim, day: usize) -> Option<String>
  {
  let timers = sim.timers[day].as_ref()?;
  let times: Vec<String> = timers.times.iter().map(|(at, minutes)|
    {
    let clock = format!("{:02}:{:02}", at / 60, at % 60);
    minutes.map_or(clock.clone(), |minutes| format!("{clock}/{minutes}"))
    }).collect();
  Some(times.join(","))
  }

/// The weekly climate timers (`climatecontrol schedule`).
fn schedule(sim: &mut Sim, words: &[&str]) -> Result<String, String>
  {
  const BAD_DAY: &str = "ERROR: Invalid day. Use: mon, tue, wed, thu, fri, sat, sun";
  match words
    {
    ["list"] => Ok(schedule_list(sim)),
    ["status"] =>
      {
      if sim.settings.yes("vehicle", "climate.precondition")
        {
        Ok(format!("Scheduled precondition: ENABLED\n{}", schedule_list(sim)))
        }
      else
        {
        Ok("Scheduled precondition: DISABLED\n\nSchedule is disabled. No automatic precondition will be triggered.\nUse 'climatecontrol schedule enable' to activate.".to_string())
        }
      }
    ["enable"] => set(sim, "vehicle", "climate.precondition", "yes").map(|()| "Scheduled precondition enabled".to_string()).map_err(str::to_string),
    ["disable"] => set(sim, "vehicle", "climate.precondition", "no").map(|()| "Scheduled precondition disabled".to_string()).map_err(str::to_string),
    ["set", day, times @ ..] if !times.is_empty() =>
      {
      let day = day_of(day).ok_or(BAD_DAY)?;
      let mut found = Vec::new();
      for part in times.concat().split(',')
        {
        found.push(timer(part).ok_or("ERROR: Invalid time. Use HH:MM or HH:MM/minutes, with 5 to 30 minutes")?);
        }
      if found.len() > 8
        {
        return Err("ERROR: At most 8 times a day".to_string());
        }
      sim.set_timers(day, Some(found));
      Ok(format!("Climate control schedule set for {}: {}", DAYS[day].0, day_text(sim, day).unwrap_or_default()))
      }
    ["clear", "all"] =>
      {
      for day in 0..7
        {
        sim.set_timers(day, None);
        }
      Ok("All climate control schedules cleared".to_string())
      }
    ["clear", day] =>
      {
      let day = day_of(day).ok_or(BAD_DAY)?;
      sim.set_timers(day, None);
      Ok(format!("Climate control schedule cleared for {}", DAYS[day].0))
      }
    ["copy", from, to @ ..] if !to.is_empty() =>
      {
      let from = day_of(from).ok_or(BAD_DAY)?;
      let Some(times) = sim.timers[from].as_ref().map(|timers| timers.times.clone())
      else
        {
        return Err("ERROR: No schedule for that day".to_string());
        };
      let text = day_text(sim, from).unwrap_or_default();
      let mut days = Vec::new();
      for part in to.join(",").split(',')
        {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last) = (day_of(first).ok_or(BAD_DAY)?, day_of(last).ok_or(BAD_DAY)?);
        days.extend((0..=(last + 7 - first) % 7).map(|step| (first + step) % 7).filter(|day| *day != from));
        }
      let mut out = format!("Schedule '{text}' copied from {} to {} day(s):", DAYS[from].0, days.len());
      for day in days
        {
        sim.set_timers(day, Some(times.clone()));
        out.push_str(&format!("\n  {}", DAYS[day].0));
        }
      Ok(out)
      }
    _ => Err(UNKNOWN.to_string()),
    }
  }

/// `H:MM`, or with `/minutes`.
fn timer(text: &str) -> Option<(i64, Option<i64>)>
  {
  let (clock, minutes) = text.split_once('/').map_or((text, None), |(clock, minutes)| (clock, Some(minutes)));
  let (hour, minute) = clock.split_once(':')?;
  let at = whole(hour, 0, 23)? * 60 + whole(minute, 0, 59)?;
  match minutes
    {
    Some(minutes) => Some((at, Some(whole(minutes, 5, 30)?))),
    None => Some((at, None)),
    }
  }

fn schedule_list(sim: &Sim) -> String
  {
  let mut out = "Climate control schedules:\n==========================".to_string();
  for (day, (_, name)) in DAYS.iter().enumerate()
    {
    if let Some(times) = day_text(sim, day)
      {
      out.push_str(&format!("\n{name:<10}: {times}"));
      }
    }
  let (today, now) = sim.local();
  let next = (0..=7).flat_map(|step| sim.timers[(today + step) % 7].iter().flat_map(move |timers| timers.times.iter().map(move |(at, minutes)| (step as i64 * 1440 + at, *minutes))))
    .filter(|(at, _)| *at > now).min_by_key(|(at, _)| *at);
  match next
    {
    None => out.push_str("\nNo schedules configured."),
    Some((at, minutes)) =>
      {
      let day = DAYS[(today + (at / 1440) as usize) % 7].1;
      let (hour, minute) = (at % 1440 / 60, at % 60);
      out.push_str(&format!("\n\nNext scheduled: {day} at {hour:02}:{minute:02}"));
      if let Some(minutes) = minutes
        {
        out.push_str(&format!(" ({minutes} min)"));
        }
      }
    }
  out
  }

/// The commands that only the demo car has: what its driver would do.
fn tester(sim: &mut Sim, words: &[&str]) -> Result<String, String>
  {
  let done: Result<String, &str> = match words
    {
    ["drive"] => sim.drive_now().map(|()| format!("The car drives to {}", if sim.drive.is_some_and(|drive| drive.to_office) { "the Office" } else { "Home" })),
    ["park"] => sim.park_now().map(|()| format!("The car is parked at {}", sim.place().unwrap_or("Home"))),
    ["plug"] => sim.set_plug(true).map(|()| "The charge cable is connected".to_string()),
    ["unplug"] => sim.set_plug(false).map(|()| "The charge cable is disconnected".to_string()),
    ["soc", soc] => match soc.parse::<f64>().ok().filter(|number| soc.len() <= 5 && (10.0..=100.0).contains(number))
      {
      Some(soc) => sim.set_soc(soc).map(|()| format!("The charge is {soc:.1}%")),
      None => Err("The charge is 10 to 100"),
      },
    ["door", door, how @ ("open" | "close")] => match DOORS.iter().position(|name| name == door)
      {
      Some(index) =>
        {
        let name = ["Front left door", "Front right door", "Rear left door", "Rear right door", "Hood", "Trunk"][index];
        sim.set_door(index, *how == "open").map(|()| format!("{name} {}", if *how == "open" { "open" } else { "closed" }))
        }
      None => Err("The door is fl, fr, rl, rr, hood or trunk"),
      },
    ["alarm", how @ ("on" | "off")] =>
      {
      sim.set_alarm(*how == "on");
      Ok(format!("Alarm {}", if *how == "on" { "on" } else { "off" }))
      }
    ["tyre", wheel, pressure] => match (WHEELS.iter().position(|name| name == wheel), whole(pressure, 50, 400))
      {
      (Some(index), Some(pressure)) =>
        {
        sim.set_tyre(index, pressure);
        Ok(format!("Tyre {} has {pressure} kPa", WHEELS[index].to_uppercase()))
        }
      _ => Err("Use a wheel, fl, fr, rl or rr, and 50 to 400 kPa"),
      },
    ["12v", how @ ("low" | "ok")] =>
      {
      sim.set_12v(*how == "low");
      Ok(format!("12 V battery {}", if *how == "low" { "low" } else { "ok" }))
      }
    ["climate", minutes] => match whole(minutes, 5, 30)
      {
      Some(minutes) =>
        {
        sim.climate_on(minutes);
        Ok(if sim.climate == Climate::Driving { "Climate Control on while driving".to_string() } else { format!("Climate Control on for {minutes} min") })
        }
      None => Err("The time is 5 to 30 minutes"),
      },
    ["timer", "off"] => sim.set_timer(None).map(|()| "Charge timer off".to_string()),
    ["timer", minutes] => match whole(minutes, 1, 1440)
      {
      Some(minutes) =>
        {
        let start = ((sim.now + minutes * MINUTE) / 1000).rem_euclid(86_400);
        sim.set_timer(Some(start)).map(|()| format!("Charging starts in {}", sim.timer.map_or(String::new(), |(_, at)| wait(sim, at))))
        }
      None => Err("The time is 1 to 1440 minutes"),
      },
    ["reset"] =>
      {
      sim.reset();
      Ok("The demo car is back to normal".to_string())
      }
    _ => return Err(format!("{UNKNOWN}. Try: demo help")),
    };
  done.map_err(|why| format!("Error: {why}"))
  }
