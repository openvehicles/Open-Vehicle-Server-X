// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The simulated car: state and physics, without I/O. Time is passed in, in
//! unix milliseconds, so tests do not wait. SPEC §16.
//!
//! Everybody shares the car. What a visitor changes returns to normal by
//! itself, each item on its own deadline, and delays the routine only so
//! long: nobody can freeze the car for the others.

use ovms_core::NotifyKind;

use crate::route::
  {
  metres,
  Route,
  Spot,
  };
use crate::settings::Settings;

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;
/// Hong Kong time, which has no summer time.
pub const ZONE: i64 = 8 * HOUR;

/// Usable energy, in kWh. Small on purpose: 1 % takes about two minutes.
pub const CAPACITY: f64 = 24.0;
pub const CELLS: usize = 96;
pub const SENSORS: usize = 16;
/// What the car uses on average, in kWh per km.
pub const USUAL_USE: f64 = 0.15;
pub const EFFICIENCY: f64 = 0.9;
const GRID_VOLT: f64 = 230.0;
const LEAST_TO_DRIVE: f64 = 25.0;
/// What the routine charges to when a visitor's limit or timer left less.
const RESERVE: f64 = 50.0;

/// How long a change by a visitor lasts.
const KEEP: i64 = 30 * MINUTE;
const KEEP_DOOR: i64 = 10 * MINUTE;
const KEEP_ALARM: i64 = 2 * MINUTE;
const AWAKE: i64 = 10 * MINUTE;
const STAY: i64 = 40 * MINUTE;
const COURTESY: i64 = 15 * MINUTE;
const LONGEST_DELAY: i64 = 30 * MINUTE;

pub const DOORS: [&str; 6] = ["fl", "fr", "rl", "rr", "hood", "trunk"];
pub const WHEELS: [&str; 4] = ["fl", "fr", "rl", "rr"];
pub const HOOD: usize = 4;
pub const TRUNK: usize = 5;
pub const DAYS: [(&str, &str); 7] = [("sun", "Sunday"), ("mon", "Monday"), ("tue", "Tuesday"), ("wed", "Wednesday"), ("thu", "Thursday"), ("fri", "Friday"), ("sat", "Saturday")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge
  {
  /// Driving or unplugged.
  Off,
  /// `over`: past the limit, towards 100 %. `timer`: the charge timer started it.
  Charging
    {
    over: bool,
    timer: bool,
    },
  Done,
  /// A visitor stopped it. It starts again at `until`.
  Stopped
    {
    until: i64,
    },
  Waiting,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Climate
  {
  Off,
  Until(i64),
  /// On for as long as the car drives.
  Driving,
  }

#[derive(Debug, Clone, Copy)]
pub struct Drive
  {
  pub visitor: bool,
  pub to_office: bool,
  }

#[derive(Debug, Clone, Copy)]
pub struct Valet
  {
  pub lat: f64,
  pub lon: f64,
  until: i64,
  alerted: bool,
  }

#[derive(Debug, Clone)]
pub struct Note
  {
  pub kind: NotifyKind,
  pub subtype: &'static str,
  pub text: String,
  }

/// What the last run left in the live store.
#[derive(Debug, Clone, Copy, Default)]
pub struct Saved
  {
  pub soc: Option<f64>,
  pub odometer: Option<f64>,
  pub grid_total: Option<f64>,
  }

/// The sums of the current or last drive.
#[derive(Debug, Clone, Copy, Default)]
pub struct Trip
  {
  pub km: f64,
  pub seconds: f64,
  pub used: f64,
  pub recovered: f64,
  pub used_ah: f64,
  pub recovered_ah: f64,
  pub soc: f64,
  pub range: f64,
  }

/// The sums of the current or last charge.
#[derive(Debug, Clone, Copy, Default)]
pub struct Session
  {
  pub kwh: f64,
  pub grid: f64,
  pub seconds: f64,
  pub ended: i64,
  visitor: bool,
  /// The routine charges for its next drive, whatever the limit or timer.
  reserve: bool,
  }

/// The weekly climate timers of one day, as the module keeps them.
#[derive(Debug, Clone)]
pub struct DayTimers
  {
  /// Minute of the day and, if given, for how many minutes.
  pub times: Vec<(i64, Option<i64>)>,
  changed: i64,
  }

pub struct Sim
  {
  pub now: i64,
  pub started: i64,
  pub route: Route,
  pub settings: Settings,
  pub timers: [Option<DayTimers>; 7],
  /// Metres from Home.
  pub at: f64,
  pub drive: Option<Drive>,
  pub trip: Trip,
  pub energy: f64,
  pub odometer: f64,
  pub grid_total: f64,
  /// m/s and m/s².
  pub speed: f64,
  pub acceleration: f64,
  /// Of the motor in kW: positive drives, negative recovers.
  pub motor: f64,
  /// Out of the battery, in kW.
  pub battery: f64,
  pub charge: Charge,
  pub session: Session,
  /// What a visitor chose, and until when.
  mode: (&'static str, i64),
  amps: (i64, i64),
  /// The charge timer: seconds after midnight UTC, and when it fires.
  pub timer: Option<(i64, i64)>,
  unplugged_until: Option<i64>,
  cooling_until: i64,
  pub climate: Climate,
  unlocked_until: Option<i64>,
  pub valet: Option<Valet>,
  alarm_until: i64,
  doors: [i64; 6],
  awake_until: i64,
  low_12v_until: i64,
  /// A pressure that a visitor gave to a sensor, and until when.
  tyres: [(f64, i64); 4],
  profile: (i64, i64),
  pub ambient: f64,
  pub ambient_at: i64,
  pub cabin: f64,
  pub pack: f64,
  pub inverter: f64,
  pub motor_temp: f64,
  pub charger: f64,
  pub tyre_temp: f64,
  pub parked_at: i64,
  /// When the routine drives on, and the latest it can be delayed to.
  depart: i64,
  latest: i64,
  /// Until then changes are published at once.
  pub busy_until: i64,
  low_soc_told: bool,
  /// When a visitor may set a very low charge again.
  low_again: i64,
  tyre_level: u8,
  minute: i64,
  notes: Vec<Note>,
  logs: Vec<(i64, String)>,
  /// The record of the start of this drive.
  departed: Option<(i64, String)>,
  }

impl Sim
  {
  /// A car at Home, plugged in, with what the last run left.
  pub fn new(now: i64, saved: Saved) -> Self
    {
    let soc = saved.soc.filter(|soc| (1.0..=100.0).contains(soc)).unwrap_or(60.0);
    let mut sim = Self
      {
      now,
      started: now,
      route: Route::new(),
      settings: Settings::default(),
      timers: Default::default(),
      at: 0.0,
      drive: None,
      trip: Trip::default(),
      energy: soc / 100.0 * CAPACITY,
      odometer: saved.odometer.filter(|km| km.is_finite() && *km > 0.0).unwrap_or(12_345.6),
      grid_total: saved.grid_total.filter(|kwh| kwh.is_finite() && *kwh > 0.0).unwrap_or(2_250.0),
      speed: 0.0,
      acceleration: 0.0,
      motor: 0.0,
      battery: 0.0,
      charge: Charge::Off,
      session: Session
        {
        ended: now,
        ..Session::default()
        },
      mode: ("standard", 0),
      amps: (32, 0),
      timer: None,
      unplugged_until: None,
      cooling_until: 0,
      climate: Climate::Off,
      unlocked_until: None,
      valet: None,
      alarm_until: 0,
      doors: [0; 6],
      awake_until: 0,
      low_12v_until: 0,
      tyres: [(0.0, 0); 4],
      profile: (0, 0),
      ambient: 25.0,
      ambient_at: 0,
      cabin: 26.0,
      pack: 27.0,
      inverter: 26.0,
      motor_temp: 26.0,
      charger: 26.0,
      tyre_temp: 26.0,
      parked_at: now,
      depart: now + STAY,
      latest: now + STAY + LONGEST_DELAY,
      busy_until: 0,
      low_soc_told: false,
      low_again: 0,
      tyre_level: 0,
      minute: now.div_euclid(MINUTE),
      notes: Vec::new(),
      logs: Vec::new(),
      departed: None,
      };
    sim.plug_in();
    sim
    }

  // ---- what the car is like

  pub fn soc(&self) -> f64
    {
    self.energy / CAPACITY * 100.0
    }

  pub fn range(&self) -> f64
    {
    self.energy / USUAL_USE
    }

  pub fn spot(&self) -> Spot
    {
    let mut spot = self.route.spot(self.at);
    if self.drive.map_or(self.at < 1.0, |drive| !drive.to_office)
      {
      spot.heading = (spot.heading + 180.0).rem_euclid(360.0);
      }
    spot
    }

  /// The name of the place the car is at.
  pub fn place(&self) -> Option<&'static str>
    {
    if self.at < 100.0
      {
      Some("Home")
      }
    else if self.at > self.route.length() - 100.0
      {
      Some("Office")
      }
    else
      {
      None
      }
    }

  pub fn plugged(&self) -> bool
    {
    self.drive.is_none() && self.unplugged_until.is_none()
    }

  pub fn charging(&self) -> bool
    {
    matches!(self.charge, Charge::Charging { .. })
    }

  pub fn locked(&self) -> bool
    {
    self.unlocked_until.is_none()
    }

  pub fn alarm(&self) -> bool
    {
    self.alarm_until > self.now
    }

  pub fn door(&self, index: usize) -> bool
    {
    self.doors[index] > self.now
    }

  pub fn awake(&self) -> bool
    {
    self.drive.is_some() || self.charging() || self.climate != Climate::Off || self.awake_until > self.now
    }

  pub fn cooling(&self) -> bool
    {
    self.cooling_until > self.now
    }

  pub fn profile(&self) -> i64
    {
    if self.profile.1 > self.now { self.profile.0 } else { 0 }
    }

  /// The 12 V battery: volts and amperes, positive while it is charged.
  pub fn aux(&self) -> (f64, f64)
    {
    if self.low_12v_until > self.now
      {
      (11.2, -0.4)
      }
    else if self.drive.is_some() || self.charging() || self.climate != Climate::Off
      {
      (13.9, 2.1)
      }
    else if self.awake()
      {
      (12.5, -1.2)
      }
    else
      {
      (12.7, -0.1)
      }
    }

  pub fn mode(&self) -> &'static str
    {
    if self.mode.1 > self.now { self.mode.0 } else { "standard" }
    }

  /// The charge current, in A.
  pub fn amps(&self) -> i64
    {
    if self.amps.1 > self.now { self.amps.0 } else { 32 }
    }

  /// The limit in percent; 100 without one.
  pub fn limit(&self) -> f64
    {
    let limit = self.settings.number("xdemo", "suffsoc");
    if limit > 0.0 { limit } else { 100.0 }
    }

  fn at_limit(&self) -> bool
    {
    let range = self.settings.number("xdemo", "suffrange");
    self.soc() >= self.limit() || (range > 0.0 && self.range() >= range)
    }

  /// The current at a charge level: less above 90 %.
  fn amps_at(&self, soc: f64) -> f64
    {
    let part = if soc > 90.0 { 1.0 - (soc - 90.0) * 0.075 } else { 1.0 };
    self.amps() as f64 * part
    }

  /// Volts, amperes and kW from the grid.
  pub fn grid(&self) -> (f64, f64, f64)
    {
    if !self.charging()
      {
      return (0.0, 0.0, 0.0);
      }
    let amps = self.amps_at(self.soc());
    (GRID_VOLT, amps, GRID_VOLT * amps / 1000.0)
    }

  /// Into the battery while it charges, in kW and negative. The grid runs the
  /// comfort first.
  fn charge_power(&self) -> f64
    {
    -(self.grid().2 * EFFICIENCY - self.comfort()).max(0.0)
    }

  /// What the climate control and the battery cooling use, in kW.
  fn comfort(&self) -> f64
    {
    let climate = if self.climate == Climate::Off { 0.0 } else { 0.4 + ((self.cabin - self.target()).abs() * 0.25).min(1.4) };
    climate + if self.cooling() { 0.5 } else { 0.0 }
    }

  /// The cabin temperature that is asked for.
  pub fn target(&self) -> f64
    {
    self.settings.number("xdemo", "cabintemp")
    }

  /// Minutes of charging to a level, or 0 when it is reached.
  pub fn minutes_to(&self, soc: f64) -> i64
    {
    let (mut level, mut hours) = (self.soc(), 0.0);
    while level < soc.min(100.0)
      {
      let step = (soc.min(100.0) - level).min(1.0);
      let kw = (GRID_VOLT * self.amps_at(level) / 1000.0 * EFFICIENCY - self.comfort()).max(0.2);
      hours += step / 100.0 * CAPACITY / kw;
      level += step;
      }
    (hours * 60.0).ceil() as i64
    }

  /// The no-load voltage of the pack.
  pub fn pack_volts(&self) -> f64
    {
    let rest = CELLS as f64 * (3.4 + 0.75 * self.soc() / 100.0);
    rest - self.battery * 1000.0 / rest * 0.08
    }

  /// kPa at a wheel, °C, and the alert level 0 to 2.
  pub fn tyre(&self, wheel: usize) -> (f64, f64, u8)
    {
    let sensor = (self.settings.number("vehicle", &format!("tpms.{}", WHEELS[wheel])) as usize).min(3);
    let front = self.settings.number("xdemo", "tpms.front.pressure");
    let rear = self.settings.number("xdemo", "tpms.rear.pressure");
    let usual = if sensor < 2 { 230.0 } else { 240.0 };
    let temp = self.tyre_temp + [0.0, 0.4, -0.3, 0.2][sensor];
    let pressure = if self.tyres[sensor].1 > self.now { self.tyres[sensor].0 } else { usual + (temp - 25.0) * 0.8 };
    let off = (pressure - if wheel < 2 { front } else { rear }).abs();
    let level = if !self.settings.yes("xdemo", "tpms.alert.enable")
      {
      0
      }
    else if off >= self.settings.number("xdemo", "tpms.value.alert")
      {
      2
      }
    else
      {
      u8::from(off >= self.settings.number("xdemo", "tpms.value.warn"))
      };
    (pressure, temp, level)
    }

  pub fn take_notes(&mut self) -> Vec<Note>
    {
    std::mem::take(&mut self.notes)
    }

  /// The trip log: a time and the data of a `*-LOG-Trip` record.
  pub fn take_logs(&mut self) -> Vec<(i64, String)>
    {
    std::mem::take(&mut self.logs)
    }

  /// Changes whenever a state does that a client should see at once.
  pub fn stamp(&self) -> String
    {
    format!("{:?} {:?} {} {} {} {} {} {:?} {}", self.charge, self.climate, self.drive.is_some(), self.plugged(), self.locked(), self.valet.is_some(), self.alarm(), self.doors.map(|until| until > self.now), self.cooling())
    }

  // ---- time

  /// Brings the car to `now`. After a long pause it only lives one minute
  /// of it: the past is not caught up.
  pub fn step(&mut self, now: i64)
    {
    let whole = (now - self.now) / 1000;
    if whole < -60
      {
      // The clock was set back: go on from there, with the next drive as
      // after an arrival.
      self.now = now;
      self.depart = self.depart.min(now + STAY);
      self.latest = self.depart + LONGEST_DELAY;
      return;
      }
    // A part of a second stays for the next step.
    let seconds = whole.clamp(0, 60);
    let first = if whole > 60 { now - seconds * 1000 } else { self.now };
    for second in 1..=seconds
      {
      self.now = first + second * 1000;
      self.second();
      }
    }

  fn second(&mut self)
    {
    self.expire();
    self.weekly();
    if self.drive.is_some()
      {
      self.drive_on();
      }
    else
      {
      self.park_on();
      }
    self.warm();
    self.watch();
    }

  /// Ends what has lasted long enough.
  fn expire(&mut self)
    {
    let now = self.now;
    self.settings.expire(now);
    for timers in &mut self.timers
      {
      if timers.as_ref().is_some_and(|timers| now - timers.changed >= 7 * DAY)
        {
        *timers = None;
        }
      }
    if self.unlocked_until.is_some_and(|until| until <= now)
      {
      self.unlocked_until = None;
      }
    if self.valet.is_some_and(|valet| valet.until <= now)
      {
      self.valet = None;
      }
    if matches!(self.climate, Climate::Until(until) if until <= now)
      {
      self.climate = Climate::Off;
      }
    if self.unplugged_until.is_some_and(|until| until <= now)
      {
      self.unplugged_until = None;
      self.plug_in();
      }
    if matches!(self.charge, Charge::Stopped { until } if until <= now)
      {
      self.plug_in();
      }
    }

  /// Starts the weekly climate timers, once per minute.
  fn weekly(&mut self)
    {
    let minute = self.now.div_euclid(MINUTE);
    if minute == self.minute
      {
      return;
      }
    self.minute = minute;
    if self.drive.is_some() || !self.settings.yes("vehicle", "climate.precondition")
      {
      return;
      }
    let (day, of_day) = self.local();
    let found = self.timers[day].as_ref().and_then(|timers| timers.times.iter().find(|(at, _)| *at == of_day).copied());
    if let Some((_, minutes)) = found
      {
      self.climate = Climate::Until(self.now + minutes.unwrap_or(10) * MINUTE);
      self.note(NotifyKind::Info, "climatecontrol.schedule", "Scheduled precondition started");
      }
    }

  /// The weekday, from Sunday, and the minute of the day in Hong Kong.
  pub fn local(&self) -> (usize, i64)
    {
    let local = self.now + ZONE;
    // 1970-01-01 was a Thursday.
    ((local.div_euclid(DAY) + 4).rem_euclid(7) as usize, local.rem_euclid(DAY) / MINUTE)
    }

  fn drive_on(&mut self)
    {
    let Some(drive) = self.drive
    else
      {
      return;
      };
    let length = self.route.length();
    let left = if drive.to_office { length - self.at } else { self.at };
    let wanted = self.route.spot(self.at).speed.min((2.4 * left).sqrt());
    let before = self.speed;
    self.speed = wanted.clamp(before - 2.0, before + 1.5).max(0.5);
    self.acceleration = self.speed - before;
    let metres = self.speed.min(left);
    self.at += if drive.to_office { metres } else { -metres };
    self.odometer += metres / 1000.0;
    // Mass, rolling and air resistance.
    let force = 1_800.0 * self.acceleration + 265.0 + 0.45 * self.speed * self.speed;
    let shaft = force * self.speed / 1000.0;
    self.motor = if shaft > 0.0 { shaft / 0.9 } else { shaft * 0.7 };
    self.battery = self.motor + 0.3 + self.comfort();
    let kwh = self.battery / 3600.0;
    let ah = kwh * 1000.0 / self.pack_volts();
    self.energy = (self.energy - kwh).clamp(0.0, CAPACITY);
    self.trip.km += metres / 1000.0;
    self.trip.seconds += 1.0;
    if kwh > 0.0
      {
      self.trip.used += kwh;
      self.trip.used_ah += ah;
      }
    else
      {
      self.trip.recovered -= kwh;
      self.trip.recovered_ah -= ah;
      }
    if left <= metres + 1.0
      {
      self.arrive();
      }
    }

  fn park_on(&mut self)
    {
    self.speed = 0.0;
    self.acceleration = 0.0;
    self.motor = 0.0;
    if let Some((_, fires)) = self.timer
      && fires <= self.now
      && self.plugged()
      {
      self.timer = None;
      self.session.reserve = false;
      if self.at_limit() && !self.charging()
        {
        self.charge = Charge::Done;
        }
      else if !self.charging()
        {
        self.begin(true, true);
        }
      }
    // Past the limit, and then the limit was raised: it counts again.
    if let Charge::Charging { over: true, timer } = self.charge
      && !self.session.reserve
      && !self.at_limit()
      {
      self.charge = Charge::Charging
        {
        over: false,
        timer,
        };
      }
    // The limit was raised, or the charge was used.
    if self.charge == Charge::Done && self.soc() < self.limit() - 1.0 && !self.at_limit()
      {
      self.begin(false, false);
      }
    // Time to drive, and too little charge for it: no limit and no timer of a
    // visitor keeps the car here.
    if self.now >= self.depart && self.soc() < LEAST_TO_DRIVE && matches!(self.charge, Charge::Done | Charge::Waiting)
      {
      self.begin(false, false);
      self.session.reserve = true;
      }
    let (_, _, grid) = self.grid();
    if self.charging()
      {
      self.battery = self.charge_power();
      self.session.seconds += 1.0;
      self.session.grid += grid / 3600.0;
      self.session.kwh -= self.battery / 3600.0;
      self.grid_total += grid / 3600.0;
      }
    else
      {
      // While plugged in, the grid runs the climate control.
      self.battery = if self.plugged() { 0.0 } else { self.comfort() };
      }
    self.energy = (self.energy - self.battery / 3600.0).clamp(0.0, CAPACITY);
    if let Charge::Charging { over, timer } = self.charge
      {
      if self.soc() >= 99.99
        {
        self.energy = CAPACITY;
        self.finish();
        }
      else if self.session.reserve
        {
        if self.soc() >= RESERVE
          {
          self.session.reserve = false;
          self.cut(Charge::Done);
          self.plug_in();
          }
        }
      else if !over && self.at_limit()
        {
        if self.settings.yes("xdemo", "autostop")
          {
          self.finish();
          }
        else
          {
          self.charge = Charge::Charging
            {
            over: true,
            timer,
            };
          self.charge_note("charge.toppingoff");
          }
        }
      }
    if self.now >= self.depart && self.soc() >= LEAST_TO_DRIVE && !self.session.reserve
      {
      self.leave(false);
      }
    }

  /// The temperatures move towards what they would become.
  fn warm(&mut self)
    {
    let driving = self.drive.is_some();
    let charging = self.charging();
    let (cabin, pace) = if self.climate == Climate::Off { (self.ambient + 2.0, 1_200.0) } else { (self.target(), 200.0) };
    self.cabin += (cabin - self.cabin) / pace;
    let pack = self.ambient + if self.cooling() { -4.0 } else if driving { 8.0 } else if charging { 6.0 } else { 2.0 };
    self.pack += (pack - self.pack) / if self.cooling() { 900.0 } else { 3_000.0 };
    let works = |on: bool, warmer: f64| self.ambient + if on { warmer } else { 1.0 };
    let (inverter, motor, charger, tyre) = (works(driving, 22.0), works(driving, 35.0), works(charging, 18.0), works(driving, 12.0));
    self.inverter += (inverter - self.inverter) / 400.0;
    self.motor_temp += (motor - self.motor_temp) / 500.0;
    self.charger += (charger - self.charger) / 400.0;
    self.tyre_temp += (tyre - self.tyre_temp) / 600.0;
    }

  /// The alerts that a module watches for.
  fn watch(&mut self)
    {
    if let Some(mut valet) = self.valet
      {
      let bounds = self.settings.number("vehicle", "valet.alarmdistance");
      if !valet.alerted && bounds > 0.0 && self.valet_metres() > bounds
        {
        valet.alerted = true;
        self.valet = Some(valet);
        let spot = self.spot();
        self.note(NotifyKind::Alert, "valet.bounds", &format!("Vehicle has moved out of area while being valeted (@{:.6},{:.6})", spot.lat, spot.lon));
        }
      }
    let least = self.settings.number("vehicle", "minsoc");
    let low = least > 0.0 && self.soc() <= least;
    if low && !self.low_soc_told
      {
      self.note(NotifyKind::Alert, "batt.soc.alert", &format!("Battery SOC critical: {:.1}% (alert<={least:.0}%)", self.soc()));
      }
    self.low_soc_told = low;
    let tyres: [(f64, f64, u8); 4] = std::array::from_fn(|wheel| self.tyre(wheel));
    let level = tyres.iter().map(|tyre| tyre.2).max().unwrap_or(0);
    if level > self.tyre_level
      {
      let mut text = format!("TPMS {}:\n", if level == 1 { "INFO" } else { "ALERT" });
      for (wheel, (pressure, temp, level)) in tyres.into_iter().enumerate().filter(|(_, tyre)| tyre.2 > 0)
        {
        text.push_str(&format!("{} wheel {}: Pressure={pressure:.1}kPa Temp={temp:.1}C\n", WHEELS[wheel].to_uppercase(), if level == 1 { "WARNING" } else { "ALERT" }));
        }
      let (kind, subtype) = if level == 1 { (NotifyKind::Info, "tpms.warning") } else { (NotifyKind::Alert, "tpms.alert") };
      self.note(kind, subtype, &text);
      }
    self.tyre_level = level;
    }

  /// Metres from where valet mode was switched on.
  pub fn valet_metres(&self) -> f64
    {
    let spot = self.spot();
    self.valet.map_or(0.0, |valet| metres((valet.lat, valet.lon), (spot.lat, spot.lon)))
    }

  // ---- what happens to the car

  fn note(&mut self, kind: NotifyKind, subtype: &'static str, text: &str)
    {
    self.notes.push(Note
      {
      kind,
      subtype,
      text: text.to_string(),
      });
    }

  /// A charge notification has the text of `stat`. Only for a charge that a
  /// visitor started or stopped: the routine tells nobody.
  fn charge_note(&mut self, subtype: &'static str)
    {
    if self.session.visitor
      {
      let text = crate::report::stat(self);
      self.note(NotifyKind::Info, subtype, &text);
      }
    }

  /// A visitor changed something: the car is awake, shows it at once, and
  /// does not drive off right away.
  fn acted(&mut self)
    {
    self.busy_until = self.now + 2 * MINUTE;
    self.awake_until = self.now + AWAKE;
    self.depart = self.depart.max(self.now + COURTESY).min(self.latest);
    }

  /// Keeps the charge too low for a drive. Once in two hours, or the car would
  /// never have enough for one.
  fn hold_low(&mut self) -> Result<(), &'static str>
    {
    if self.low_again > self.now
      {
      return Err("The car needs 25% for its next drive, and was kept below it in the last two hours");
      }
    self.low_again = self.now + 2 * HOUR;
    Ok(())
    }

  /// The cable goes in: charge, wait for the timer, or nothing to do.
  fn plug_in(&mut self)
    {
    if self.timer.is_some()
      {
      self.charge = Charge::Waiting;
      }
    else if self.at_limit()
      {
      self.charge = Charge::Done;
      }
    else
      {
      self.begin(false, false);
      }
    }

  fn begin(&mut self, timer: bool, visitor: bool)
    {
    self.charge = Charge::Charging
      {
      over: self.at_limit(),
      timer,
      };
    self.session = Session
      {
      ended: self.session.ended,
      visitor,
      ..Session::default()
      };
    // At once, for the text of the notification and the first reading.
    self.battery = self.charge_power();
    self.charge_note("charge.started");
    }

  /// Charging has reached its end.
  fn finish(&mut self)
    {
    self.session.reserve = false;
    self.charge = Charge::Done;
    self.battery = 0.0;
    self.session.ended = self.now;
    self.charge_note("charge.done");
    }

  /// Charging ends before it is done.
  fn cut(&mut self, next: Charge)
    {
    if self.charging()
      {
      self.session.ended = self.now;
      }
    self.session.reserve = false;
    self.battery = 0.0;
    self.charge = next;
    }

  fn leave(&mut self, visitor: bool)
    {
    self.cut(Charge::Off);
    self.unplugged_until = None;
    self.doors = [0; 6];
    self.unlocked_until = None;
    self.climate = Climate::Driving;
    self.trip = Trip
      {
      soc: self.soc(),
      range: self.range(),
      ..Trip::default()
      };
    self.drive = Some(Drive
      {
      visitor,
      to_office: self.at < self.route.length() / 2.0,
      });
    self.departed = Some((self.now, crate::report::trip_log(self)));
    }

  fn arrive(&mut self)
    {
    let Some(drive) = self.drive.take()
    else
      {
      return;
      };
    self.at = if drive.to_office { self.route.length() } else { 0.0 };
    self.speed = 0.0;
    self.acceleration = 0.0;
    self.motor = 0.0;
    self.battery = 0.0;
    self.climate = Climate::Off;
    self.parked_at = self.now;
    self.depart = self.now + STAY;
    self.latest = self.depart + LONGEST_DELAY;
    self.log_trip();
    if drive.visitor
      {
      let text = crate::report::trip(self);
      self.note(NotifyKind::Info, "drive.trip.report", &text);
      }
    self.plug_in();
    }

  /// The module writes a record when the car is switched on and one after the
  /// trip. Here both wait until it was a trip, so that starting and ending a
  /// drive again and again leaves nothing.
  fn log_trip(&mut self)
    {
    let departed = self.departed.take();
    if self.settings.number("notify", "log.trip.storetime") > 0.0 && self.trip.km >= 0.5
      {
      self.logs.extend(departed);
      let data = crate::report::trip_log(self);
      self.logs.push((self.now, data));
      }
    }

  // ---- what a visitor can do; the error says why not

  pub fn charge_start(&mut self) -> Result<(), &'static str>
    {
    if self.drive.is_some()
      {
      return Err("The car is driving");
      }
    if !self.plugged()
      {
      return Err("The charge cable is not connected");
      }
    if self.soc() >= 99.9 && !self.charging()
      {
      return Err("The battery is full");
      }
    self.acted();
    if self.charging()
      {
      return Ok(());
      }
    self.begin(false, true);
    Ok(())
    }

  pub fn charge_stop(&mut self) -> Result<(), &'static str>
    {
    if !self.charging()
      {
      return Err("The car is not charging");
      }
    if self.soc() < LEAST_TO_DRIVE
      {
      self.hold_low()?;
      }
    self.acted();
    self.cut(Charge::Stopped
      {
      until: self.now + KEEP,
      });
    self.session.visitor = true;
    self.charge_note("charge.stopped");
    Ok(())
    }

  pub fn set_mode(&mut self, mode: &str) -> Result<&'static str, &'static str>
    {
    let (mode, limit) = match mode
      {
      "standard" | "0" => ("standard", "80"),
      "storage" | "1" => ("storage", "50"),
      "range" | "3" => ("range", "100"),
      "performance" | "4" => ("performance", "90"),
      _ => return Err("The mode is standard, storage, range or performance"),
      };
    self.acted();
    // As long as its limit, which is a setting.
    self.mode = (mode, self.now + DAY);
    self.settings.set("xdemo", "suffsoc", limit, self.now)?;
    Ok(mode)
    }

  pub fn set_amps(&mut self, amps: &str) -> Result<i64, &'static str>
    {
    let amps = whole(amps, 6, 32).ok_or("The current is 6 to 32 A")?;
    self.acted();
    self.amps = (amps, keep(self.amps.1, self.now, KEEP));
    Ok(amps)
    }

  /// The charge timer: seconds after midnight UTC, or off.
  pub fn set_timer(&mut self, start: Option<i64>) -> Result<(), &'static str>
    {
    self.acted();
    match start
      {
      Some(start) =>
        {
        if !(0..86_400).contains(&start)
          {
          return Err("The start is 0 to 86399 seconds after midnight UTC");
          }
        let wait = (start * 1000 - self.now.rem_euclid(DAY)).rem_euclid(DAY);
        self.timer = Some((start, self.now + if wait == 0 { DAY } else { wait }));
        if self.plugged() && !self.charging()
          {
          self.charge = Charge::Waiting;
          }
        }
      None =>
        {
        self.timer = None;
        if self.charge == Charge::Waiting
          {
          self.charge = Charge::Stopped
            {
            until: self.now + KEEP,
            };
          }
        }
      }
    Ok(())
    }

  pub fn cool_down(&mut self)
    {
    self.acted();
    self.cooling_until = self.now + 10 * MINUTE;
    }

  pub fn climate_on(&mut self, minutes: i64)
    {
    self.acted();
    self.climate = if self.drive.is_some() { Climate::Driving } else { Climate::Until(self.now + minutes * MINUTE) };
    }

  pub fn climate_off(&mut self)
    {
    self.acted();
    self.climate = Climate::Off;
    }

  pub fn lock(&mut self, locked: bool)
    {
    self.acted();
    self.unlocked_until = if locked { None } else { Some(keep(self.unlocked_until.unwrap_or(0), self.now, KEEP)) };
    }

  pub fn set_valet(&mut self, on: bool)
    {
    self.acted();
    if on == self.valet.is_some()
      {
      return;
      }
    if on
      {
      let spot = self.spot();
      self.valet = Some(Valet
        {
        lat: spot.lat,
        lon: spot.lon,
        until: self.now + KEEP,
        alerted: false,
        });
      self.note(NotifyKind::Info, "valet.enabled", "Valet mode enabled");
      }
    else
      {
      self.valet = None;
      self.note(NotifyKind::Info, "valet.disabled", "Valet mode disabled");
      }
    }

  pub fn wake(&mut self)
    {
    self.acted();
    }

  pub fn set_profile(&mut self, profile: i64)
    {
    self.acted();
    self.profile = (profile, self.now + KEEP);
    }

  pub fn set_door(&mut self, door: usize, open: bool) -> Result<(), &'static str>
    {
    if !open
      {
      self.acted();
      self.doors[door] = 0;
      return Ok(());
      }
    if self.drive.is_some()
      {
      return Err("The car is driving");
      }
    if self.locked()
      {
      return Err("The car is locked. Unlock it first");
      }
    self.acted();
    let was = self.door(door);
    self.doors[door] = keep(self.doors[door], self.now, KEEP_DOOR);
    if self.valet.is_some() && !was
      {
      match door
        {
        HOOD => self.note(NotifyKind::Alert, "valet.hood", "Vehicle hood opened while in valet mode"),
        TRUNK => self.note(NotifyKind::Alert, "valet.trunk", "Vehicle trunk opened while in valet mode"),
        _ =>
          {
          }
        }
      }
    Ok(())
    }

  pub fn set_alarm(&mut self, on: bool)
    {
    self.acted();
    if on != self.alarm()
      {
      let (subtype, text) = if on { ("alarm.sounding", "Vehicle alarm is sounding") } else { ("alarm.stopped", "Vehicle alarm has stopped") };
      self.note(NotifyKind::Alert, subtype, text);
      }
    self.alarm_until = if on { keep(self.alarm_until, self.now, KEEP_ALARM) } else { 0 };
    }

  /// Gives the sensor that is shown at a wheel a pressure, in kPa.
  pub fn set_tyre(&mut self, wheel: usize, pressure: i64)
    {
    self.acted();
    let sensor = (self.settings.number("vehicle", &format!("tpms.{}", WHEELS[wheel])) as usize).min(3);
    self.tyres[sensor] = (pressure as f64, self.now + KEEP);
    }

  pub fn set_12v(&mut self, low: bool)
    {
    self.acted();
    let was = self.low_12v_until > self.now;
    self.low_12v_until = if low { keep(self.low_12v_until, self.now, KEEP_DOOR) } else { 0 };
    if low != was
      {
      let (subtype, word) = if low { ("batt.12v.alert", "critical") } else { ("batt.12v.recovered", "restored") };
      self.note(NotifyKind::Alert, subtype, &format!("12V Battery {word}: {:.1}V (ref=12.6V)", self.aux().0));
      }
    }

  pub fn set_soc(&mut self, soc: f64) -> Result<(), &'static str>
    {
    if self.drive.is_some()
      {
      return Err("The car is driving");
      }
    if soc < LEAST_TO_DRIVE
      {
      self.hold_low()?;
      }
    else if self.soc() < LEAST_TO_DRIVE
      {
      // It may drive now: leave a moment to look.
      self.depart = self.depart.max(self.now + 2 * MINUTE);
      self.latest = self.latest.max(self.depart);
      }
    self.acted();
    self.energy = soc / 100.0 * CAPACITY;
    if self.charge == Charge::Done && !self.at_limit()
      {
      self.begin(false, true);
      }
    Ok(())
    }

  pub fn drive_now(&mut self) -> Result<(), &'static str>
    {
    if self.drive.is_some()
      {
      return Err("The car is driving already");
      }
    if self.soc() < LEAST_TO_DRIVE
      {
      return Err("The battery is too low. Charge to 25% first");
      }
    self.acted();
    self.leave(true);
    Ok(())
    }

  /// Ends the drive at once, at its destination.
  pub fn park_now(&mut self) -> Result<(), &'static str>
    {
    if self.drive.is_none()
      {
      return Err("The car is parked already");
      }
    self.acted();
    self.arrive();
    Ok(())
    }

  pub fn set_plug(&mut self, plugged: bool) -> Result<(), &'static str>
    {
    if self.drive.is_some()
      {
      return Err("The car is driving");
      }
    if !plugged && self.unplugged_until.is_none() && self.soc() < LEAST_TO_DRIVE
      {
      self.hold_low()?;
      }
    self.acted();
    if plugged && self.unplugged_until.is_some()
      {
      self.unplugged_until = None;
      self.plug_in();
      }
    else if !plugged && self.unplugged_until.is_none()
      {
      self.cut(Charge::Off);
      self.unplugged_until = Some(self.now + KEEP);
      }
    Ok(())
    }

  /// Everything as it was at the start; the odometer and the sums go on.
  pub fn reset(&mut self)
    {
    let (ambient, ambient_at, started, low_again) = (self.ambient, self.ambient_at, self.started, self.low_again);
    // A reset in the middle of a drive leaves time to look at the car.
    let depart = if self.drive.is_some() { self.now + COURTESY } else { self.depart };
    let latest = self.latest.max(depart);
    *self = Self::new(self.now, Saved
      {
      soc: None,
      odometer: Some(self.odometer),
      grid_total: Some(self.grid_total),
      });
    self.ambient = ambient;
    self.ambient_at = ambient_at;
    self.started = started;
    self.low_again = low_again;
    // The next drive is not put off, or a reset now and then would keep the
    // car at Home.
    self.depart = depart;
    self.latest = latest;
    self.acted();
    }

  /// A setting changed: it can change what the car does.
  pub fn configured(&mut self)
    {
    self.acted();
    }

  pub fn set_timers(&mut self, day: usize, times: Option<Vec<(i64, Option<i64>)>>)
    {
    self.acted();
    self.timers[day] = times.map(|times| DayTimers
      {
      times,
      changed: self.now,
      });
    }

  pub fn set_ambient(&mut self, temp: i32, now: i64)
    {
    self.ambient = f64::from(temp);
    self.ambient_at = now;
    }
  }

/// The end of a change by a visitor. Repeating it does not prolong it, or one
/// visitor could keep it for ever.
fn keep(until: i64, now: i64, time: i64) -> i64
  {
  if until > now { until } else { now + time }
  }

/// A whole number in range, and nothing else.
pub fn whole(text: &str, min: i64, max: i64) -> Option<i64>
  {
  if text.is_empty() || text.len() > 6 || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
    return None;
    }
  text.parse().ok().filter(|number| (min..=max).contains(number))
  }
