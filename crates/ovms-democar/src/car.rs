// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Drive, charge, and command behaviour from the prototype demo car.

use ovms_core::
  {
  CommandBody,
  CommandReply,
  };

use crate::route::
  {
  haversine_km,
  LAT,
  LON,
  };

/// One simulated minute of car activity, as reported by [`Car::step`].
pub struct Minute
  {
  pub travel: bool,
  pub dist: i32,
  pub soc: i32,
  pub weather: bool,
  }

/// The virtual vehicle behind the demo car: charge/drive state machine plus
/// the command shell and numeric command handlers of the Perl prototype.
pub struct Car
  {
  travelling: bool,
  lat: f64,
  lon: f64,
  soc: i32,
  kmideal: i32,
  kmest: i32,
  state: String,
  mode: String,
  volts: i32,
  amps: i32,
  substate: i32,
  state_n: i32,
  mode_n: i32,
  trip: i32,
  odometer: i32,
  chargetime: i32,
  features: [i32; 16],
  parameters: [String; 24],
  ambient: i32,
  next_ambient: i32,
  lock: i32,
  valet: bool,
  rng: u64,
  }

pub struct Answer
  {
  pub lines: Vec<CommandReply>,
  pub refresh: bool,
  pub weather: bool,
  /// The server completes this command itself. The car does not send a `c` line.
  pub silent: bool,
  }

impl Car
  {
  /// A car with a fresh RNG seed, 30% SOC, and already driving the route.
  pub fn new(rng: u64) -> Self
    {
    Self
      {
      travelling: true,
      lat: LAT[0],
      lon: LON[0],
      soc: 30,
      kmideal: 105,
      kmest: 85,
      state: "done".to_string(),
      mode: "standard".to_string(),
      volts: 0,
      amps: 0,
      substate: 7,
      state_n: 13,
      mode_n: 0,
      trip: 0,
      odometer: 0,
      chargetime: 0,
      features: [0; 16],
      parameters: std::array::from_fn(|_| String::new()),
      ambient: 0,
      next_ambient: 60,
      lock: 4,
      valet: false,
      rng: if rng == 0 { 1 } else { rng },
      }
    }

  /// Install the latest observed ambient temperature used in the `D`/`X` messages.
  pub fn set_ambient(&mut self, temp: i32)
    {
    self.ambient = temp;
    }

  /// Advance the simulation one minute: drive (burning range, moving along
  /// the route) or charge (refilling it), flipping between the two at the
  /// prototype's 30%/95% SOC thresholds. Returns what happened this minute.
  pub fn step(&mut self) -> Minute
    {
    let (travel, dist) = if self.travelling
      {
      let places = LAT.len().min(LON.len());
      let index = self.mix() as usize % places.saturating_sub(1).max(1);
      let dist = haversine_km(self.lat, self.lon, LAT[index], LON[index]) as i32;
      self.trip += dist * 10;
      self.odometer += dist * 10;
      self.lat = LAT[index];
      self.lon = LON[index];
      self.kmideal -= dist;
      self.kmest = (self.kmideal as f64 * 0.9) as i32;
      self.soc = 100 * self.kmideal / 350;
      if self.soc < 30
        {
        self.begin_charge();
        }
      (true, dist)
      }
    else
      {
      self.chargetime += 1;
      self.kmideal += 10;
      self.kmest = (self.kmideal as f64 * 0.9) as i32;
      self.soc = 100 * self.kmideal / 350;
      if self.soc > 95
        {
        self.begin_drive();
        }
      self.trip = 0;
      (false, 0)
      };
    self.next_ambient -= 1;
    let weather = self.next_ambient <= 0;
    if weather
      {
      self.next_ambient = 60;
      }
    Minute
      {
      travel,
      dist,
      soc: self.soc,
      weather,
      }
    }

  /// Build the full MP message set (`F`/`S`/`L`/`D`/`W`/`g`/`X`/`Y` lines)
  /// the car pushes to the server, mirroring the Perl car's payloads.
  pub fn messages(&self) -> Vec<(u8, String)>
    {
    let front = self.ambient + 2;
    let back = self.ambient + 6;
    let pem = self.ambient + 10;
    let motor = self.ambient + 20;
    let battery = self.ambient + 5;
    let charger = self.ambient;
    let cabin = self.ambient + 5;
    let cb = if self.travelling { 160 } else { 124 };
    let speed = if self.travelling { 55 } else { 0 };
    let mut doors2 = if self.valet { 16 } else { 0 };
    if self.lock == 4
      {
      doors2 += 8;
      }
    vec![
      (b'F', "1.5.0,VIN123456789012345,5,1,TRDM,DNET,25000,86400,DEMO-HW,Wifi-online".to_string()),
      (
        b'S',
        format!(
          "{soc},K,{volts},{amps},{state},{mode},{kmideal},{kmest},13,{chargetime},0,0,{sub},{state_n},{mode_n},0,0,1,160,0,0,80,80,0,31,60,0,0,0,{kmideal},,7.2,12.0,80,7.2,95,1,0,0,0,0,0",
          soc = self.soc,
          volts = self.volts,
          amps = self.amps,
          state = self.state,
          mode = self.mode,
          kmideal = self.kmideal,
          kmest = self.kmest,
          chargetime = self.chargetime,
          sub = self.substate,
          state_n = self.state_n,
          mode_n = self.mode_n,
        ),
      ),
      (
        b'L',
        format!(
          "{lat},{lon},90,0,1,1,{speed},0,0,0,0,0,0,100,AS,12,2,{speed},100",
          lat = self.lat,
          lon = self.lon,
          speed = speed,
        ),
      ),
      (
        b'D',
        format!(
          "{cb},{doors2},{lock},{pem},{motor},{battery},{trip},{odometer},{speed},0,{ambient},1,1,1,12.0,0,0,{charger},13.5,{cabin}",
          lock = self.lock,
          trip = self.trip,
          odometer = self.odometer,
          ambient = self.ambient,
        ),
      ),
      (b'W', format!("29,{front},40,{back},29,{front},40,{back},1")),
      (b'g', format!("DEMOCARS,{soc},{speed},90,0,1,120,{lat},{lon}", soc = self.soc, lat = self.lat, lon = self.lon)),
      (b'X', format!("0,0,0,3.0,0.0,0.0,,stopped,Service A,booster,no,no,0515,1,6,0,0.0,0.0,1,0.0,0.0,0.0,0,0,0,0,0,0,{ambient},-1", ambient = self.ambient)),
      (b'Y', format!("4,FL,FR,RL,RR,4,200.0,200.0,276.0,276.0,4,{front},{front},{back},{back},1,4,100,100,100,100,1,4,1,1,1,1")),
    ]
    }

  /// Dispatch a command from the server: text commands and code-7 go to the
  /// shell, other numeric codes to the numeric handler.
  pub fn handle(&mut self, body: &CommandBody) -> Answer
    {
    match body
      {
      CommandBody::Text(text) => self.shell(text),
      CommandBody::Code
        {
        code,
        params,
        } if *code == 7 => self.shell(params),
      CommandBody::Code
        {
        code,
        params,
        } => self.numeric(*code, params),
      }
    }

  /// Switch to charging: plugged in at 220 V/13 A until [`Car::begin_drive`].
  fn begin_charge(&mut self)
    {
    self.travelling = false;
    self.volts = 220;
    self.amps = 13;
    self.state = "charging".to_string();
    self.mode = "standard".to_string();
    self.chargetime = 0;
    self.substate = 5;
    self.state_n = 1;
    self.mode_n = 0;
    }

  /// Switch to driving: unplug, zero the charge counters, resume the route.
  fn begin_drive(&mut self)
    {
    self.travelling = true;
    self.volts = 0;
    self.amps = 0;
    self.state = "done".to_string();
    self.mode = "standard".to_string();
    self.chargetime = 0;
    self.substate = 7;
    self.state_n = 13;
    self.mode_n = 0;
    }

  /// xorshift64 step of the car's own RNG, used to pick route waypoints.
  fn mix(&mut self) -> u32
    {
    self.rng ^= self.rng << 13;
    self.rng ^= self.rng >> 7;
    self.rng ^= self.rng << 17;
    self.rng as u32
    }

  /// `charge start` from the shell: begin charging and tick once.
  fn charge_start(&mut self) -> bool
    {
    self.begin_charge();
    self.step().weather
    }

  /// `charge stop` from the shell: resume driving and tick once.
  fn charge_stop(&mut self) -> bool
    {
    self.begin_drive();
    self.step().weather
    }

  /// Run a text command (`stat`, `charge start`, `lock`, ...) as the Perl
  /// car's shell did, answering with code 7 and a refresh flag when the
  /// simulated state changed.
  fn shell(&mut self, text: &str) -> Answer
    {
    let normalized = text.trim().replace(',', " ").to_ascii_lowercase();
    let words = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let (output, refresh, weather) = match words.as_str()
      {
      "stat" => (self.stat_line(), false, false),
      "metrics list" => (self.metrics_line(), false, false),
      "charge start" =>
        {
        let weather = self.charge_start();
        ("Charge started".to_string(), true, weather)
        }
      "charge stop" =>
        {
        let weather = self.charge_stop();
        ("Charge stopped".to_string(), true, weather)
        }
      "lock" =>
        {
        self.lock = 4;
        ("Vehicle locked".to_string(), true, false)
        }
      "unlock" =>
        {
        self.lock = 5;
        ("Vehicle unlocked".to_string(), true, false)
        }
      "valet" | "valet on" =>
        {
        self.valet = true;
        ("Valet mode on".to_string(), true, false)
        }
      "valet off" | "unvalet" =>
        {
        self.valet = false;
        ("Valet mode off".to_string(), true, false)
        }
      "wakeup" => ("Vehicle awake".to_string(), false, false),
      "homelink" | "homelink 1" | "homelink 2" | "homelink 3" => ("Home link requested".to_string(), false, false),
      _ => (format!("Command response for: {words}"), false, false),
      };
    Answer
      {
      lines: vec![reply(7, 0, output, None)],
      refresh,
      weather,
      silent: false,
      }
    }

  /// The one-line human status a `stat` command returns.
  fn stat_line(&self) -> String
    {
    let speed = if self.travelling { 55 } else { 0 };
    let lock = if self.lock == 4 { "locked" } else { "unlocked" };
    let valet = if self.valet { "yes" } else { "no" };
    format!(
      "SOC: {}%; range {} km (ideal {} km); state {}; mode {}; speed {} km/h; position {},{}; ambient {}C; lock {}; valet {}",
      self.soc, self.kmest, self.kmideal, self.state, self.mode, speed, self.lat, self.lon, self.ambient, lock, valet,
    )
    }

  /// The `metrics list` one-liner with the car's core metrics.
  fn metrics_line(&self) -> String
    {
    let speed = if self.travelling { 55 } else { 0 };
    format!(
      "v.b.soc={} v.b.range.est={} v.p.latitude={} v.p.longitude={} v.p.speed={} v.e.temp={} v.c.state={}",
      self.soc, self.kmest, self.lat, self.lon, speed, self.ambient, self.state,
    )
    }

  /// Handle a numbered MP command (features, parameters, charge control,
  /// lock/valet), replying with the same result codes as the prototype.
  fn numeric(&mut self, code: u32, params: &str) -> Answer
    {
    let fields: Vec<&str> = if params.is_empty() { Vec::new() } else { params.split(',').collect() };
    let mut refresh = false;
    let mut weather = false;
    let lines = match code
      {
      1 => (0..16u32).map(|index| reply(1, 0, self.features[index as usize].to_string(), Some((index, 16)))).collect(),
      2 =>
        {
        if let (Some(index), Some(value)) = (fields.first(), fields.get(1))
          && let (Ok(index), Ok(value)) = (index.parse::<usize>(), value.parse::<i32>())
          && let Some(slot) = self.features.get_mut(index)
          {
          *slot = value;
          }
        vec![reply(2, 0, "Feature Set", None)]
        }
      3 => (0..24).map(|index| reply(3, 0, self.parameters[index].clone(), Some((index as u32, 24)))).collect(),
      4 =>
        {
        if let (Some(index), Some(value)) = (fields.first(), fields.get(1))
          && let Ok(index) = index.parse::<usize>()
          && let Some(slot) = self.parameters.get_mut(index)
          {
          *slot = (*value).to_string();
          }
        vec![reply(4, 0, "Parameter Set", None)]
        }
      5 => Vec::new(),
      10 | 15 | 16 => vec![reply(code, 0, "Charge Parameters Set", None)],
      11 =>
        {
        weather = self.charge_start();
        refresh = true;
        vec![reply(11, 0, "Charge Started", None)]
        }
      12 =>
        {
        weather = self.charge_stop();
        refresh = true;
        vec![reply(12, 0, "Charge Stopped", None)]
        }
      18 | 19 => vec![reply(code, 0, "Vehicle Awake", None)],
      20 =>
        {
        self.lock = 4;
        refresh = true;
        vec![reply(20, 0, "Vehicle Locked", None)]
        }
      21 =>
        {
        self.valet = true;
        refresh = true;
        vec![reply(21, 0, "Valet Mode Activated", None)]
        }
      22 =>
        {
        self.lock = 5;
        refresh = true;
        vec![reply(22, 0, "Vehicle Unlocked", None)]
        }
      23 =>
        {
        self.valet = false;
        refresh = true;
        vec![reply(23, 0, "Valet Mode Deactivated", None)]
        }
      24 => vec![reply(24, 0, "Home Link requested", None)],
      _ => vec![reply(code, 3, "Command unimplemented", None)],
      };
    Answer
      {
      lines,
      refresh,
      weather,
      silent: code == 5,
      }
    }
  }

/// Build a `CommandReply` for the car's answer, optionally carrying the
/// paged `now,max` line marker some replies include.
fn reply(code: u32, result: u8, output: impl Into<String>, line: Option<(u32, u32)>) -> CommandReply
  {
  CommandReply
    {
    id: None,
    code,
    result,
    output: output.into(),
    line,
    }
  }

/// Render a reply as its comma-separated MP wire form, with the `now,max`
/// paging fields when present and the output elided when empty.
pub fn wire(reply: &CommandReply) -> String
  {
  if let Some((now, max)) = reply.line
    {
    format!("{},{},{now},{max},{}", reply.code, reply.result, reply.output)
    }
  else if reply.output.is_empty()
    {
    format!("{},{}", reply.code, reply.result)
    }
  else
    {
    format!("{},{},{}", reply.code, reply.result, reply.output)
    }
  }

#[cfg(test)]
mod tests
  {
  use super::Car;
  use crate::route::
    {
    haversine_km,
    LAT,
    LON,
    };
  use ovms_core::CommandBody;

  #[test]
  fn route_and_first_status_match_the_perl_car()
    {
    assert_eq!(LAT.len(), LON.len());
    assert_eq!(haversine_km(22.27, 114.18, 22.27, 114.18) as i32, 0);
    let car = Car::new(1);
    let messages = car.messages();
    assert_eq!(messages[0].0, b'F');
    assert!(messages[1].1.starts_with("30,K,0,0,done,standard,105,85,"), "{}", messages[1].1);
    assert!(messages[2].1.starts_with("22.270553,114.186994,"), "{}", messages[2].1);
    }

  #[test]
  fn charge_command_follows_the_perl_tick()
    {
    let mut car = Car::new(1);
    let answer = car.handle(&CommandBody::Code
      {
      code: 11,
      params: String::new(),
      });
    assert!(answer.refresh);
    assert!(!car.travelling);
    assert_eq!(car.state, "charging");
    assert!(car.soc > 30, "{}", car.soc);
    assert_eq!(answer.lines[0].output, "Charge Started");
    let locked = car.handle(&CommandBody::Code
      {
      code: 20,
      params: String::new(),
      });
    assert!(locked.refresh);
    assert_eq!(locked.lines[0].output, "Vehicle Locked");
    let unknown = car.handle(&CommandBody::Code
      {
      code: 40,
      params: String::new(),
      });
    assert_eq!(unknown.lines[0].result, 3);
    let features = car.handle(&CommandBody::Code
      {
      code: 1,
      params: String::new(),
      });
    assert_eq!(features.lines.len(), 16);
    let missing = car.handle(&CommandBody::Code
      {
      code: 6,
      params: String::new(),
      });
    assert_eq!(missing.lines[0].result, 3);
    }

  #[test]
  fn shell_stat_and_metrics_are_one_line()
    {
    let mut car = Car::new(1);
    car.set_ambient(27);
    let stat = car.handle(&CommandBody::Text("stat".to_string()));
    assert!(stat.lines[0].output.contains("SOC: 30%"), "{}", stat.lines[0].output);
    assert!(!stat.lines[0].output.contains('\n'));
    let listed = car.handle(&CommandBody::Text("metrics list".to_string()));
    assert!(listed.lines[0].output.contains("v.b.soc=30"), "{}", listed.lines[0].output);
    assert!(listed.lines[0].output.contains("v.e.temp=27"), "{}", listed.lines[0].output);
    }
  }
