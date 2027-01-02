// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-process uplink. Metrics go through `Core::apply` with source `Democar`
//! (wire name `demo`). Presence is `mp` with no peer address: SPEC §7.2 has
//! no third uplink kind, and an in-process car has no socket.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::
  {
  Duration,
  SystemTime,
  UNIX_EPOCH,
  };

use ovms_core::
  {
  metric_name_to_path,
  metric_path_to_name,
  Change,
  Core,
  LiveWrite,
  ModuleUplink,
  Outbound,
  Source,
  UplinkKind,
  };
use ovms_store::NewHistory;
use parking_lot::Mutex;
use tokio::sync::mpsc::
  {
  Receiver,
  Sender,
  };
use tokio::task::AbortHandle;
use tokio::time::
  {
  interval,
  interval_at,
  Instant,
  MissedTickBehavior,
  };

use crate::report::
  {
  metrics,
  Metrics,
  };
use crate::shell::
  {
  run,
  Answer,
  };
use crate::sim::
  {
  Note,
  Saved,
  Sim,
  };
use crate::weather::
  {
  fetch_ambient,
  warn_weather,
  };
use crate::Ambient;

/// A step of the car. Its metrics go out with it while it drives and after a
/// command, and otherwise when a state changed or after `QUIET`.
const TICK: Duration = Duration::from_secs(10);
const WEATHER: Duration = Duration::from_secs(3_600);
const QUIET: i64 = 60_000;
const FRESH: i64 = 300_000;

/// One metric of each MP record: a change of one sends the whole record.
const KEEP_FRESH: &[&str] = &["v.b.soc", "v.p.latitude", "v.d.fl", "m.version", "v.tp.fl.p", "v.t.pressure", "v.g.generating"];

/// Configuration for a demo car run: the kernel to feed, the vehicle id to
/// impersonate, and where ambient weather comes from.
pub struct Options
  {
  pub kernel: Core,
  pub vehicle: String,
  pub ambient: Ambient,
  /// Notifications an hour that also go to the phones; 0 for none.
  pub pushes_per_hour: u32,
  }

/// A running demo car; dropping it aborts the drive task and detaches the
/// in-process uplink from the vehicle.
pub struct Demo
  {
  abort: AbortHandle,
  kernel: Core,
  vehicle: String,
  }

impl Drop for Demo
  {
  /// Stop the car when the handle goes away, so no drive task outlives it.
  fn drop(&mut self)
    {
    self.abort.abort();
    self.kernel.detach_uplink(&self.vehicle, UplinkKind::Mp);
    tracing::info!(target: "democar", "stopped");
    }
  }

/// Start a demo car on `options.vehicle`: register the in-process MP uplink,
/// publish its status, and spawn the loop. Returns `None` if the vehicle is
/// not registered in the kernel.
pub fn start(options: Options) -> Option<Demo>
  {
  let Some(cached) = options.kernel.registry().vehicle(&options.vehicle)
  else
    {
    tracing::error!(target: "democar", "vehicle {} is not registered", options.vehicle);
    return None;
    };
  let owner = cached.owner_username;
  let vehicle = cached.vehicle_id;
  let kernel = options.kernel;
  let now = unix_ms();
  // What the last run left: some of it goes on, and a metric that this car
  // does not have is removed.
  let old = stored(&kernel, &owner, &vehicle);
  let read = |name: &str| old.get(name).and_then(|value| value.parse().ok());
  let mut sim = Sim::new(now, Saved
    {
    soc: read("v.b.soc"),
    odometer: read("v.p.odometer"),
    grid_total: read("v.c.kwh.grid.total"),
    });
  if let Ambient::Fixed(temp) = &options.ambient
    {
    sim.set_ambient(*temp, now);
    }
  let (weather_tx, weather_rx) = tokio::sync::mpsc::channel(4);
  let link = Arc::new(Link
    {
    state: Mutex::new(State
      {
      stamp: sim.stamp(),
      sim,
      told: Metrics::new(),
      told_at: 0,
      fresh_at: now,
      alive: BTreeMap::new(),
      pushed: Allowance::per_hour(options.pushes_per_hour, now),
      }),
    kernel: kernel.clone(),
    owner,
    vehicle: vehicle.clone(),
    request: weather_request(weather_tx, options.ambient),
    });
  kernel.attach_uplink(&vehicle, UplinkKind::Mp, None, now, link.clone());
  let has = metrics(&link.state.lock().sim);
  for name in old.keys().filter(|name| !has.contains_key(*name))
    {
    link.apply(name, "", now);
    }
  link.with(true, |_| ());
  let task = tokio::spawn(live(link, weather_rx));
  tracing::info!(target: "democar", "started");
  Some(Demo
    {
    abort: task.abort_handle(),
    kernel,
    vehicle,
    })
  }

struct Link
  {
  state: Mutex<State>,
  kernel: Core,
  owner: String,
  vehicle: String,
  request: Arc<dyn Fn() + Send + Sync>,
  }

/// The car and what the server was last told about it. One lock covers both
/// and the writes, so an older reading never replaces a newer one.
struct State
  {
  sim: Sim,
  told: Metrics,
  told_at: i64,
  fresh_at: i64,
  stamp: String,
  /// Of each kind of notification, so that one kind cannot use up another.
  alive: BTreeMap<&'static str, Allowance>,
  pushed: Allowance,
  }

/// What the car wants to say besides its metrics, sent without the lock.
#[derive(Default)]
struct Letters
  {
  notes: Vec<(Note, bool)>,
  logs: Vec<(i64, String)>,
  log_days: i64,
  }

/// How many notifications may still go out: `most` at once, and one more
/// after each `every` milliseconds.
struct Allowance
  {
  most: i64,
  every: i64,
  left: i64,
  since: i64,
  }

impl Allowance
  {
  fn new(most: i64, every: i64, now: i64) -> Self
    {
    Self
      {
      most,
      every,
      left: most,
      since: now,
      }
    }

  fn per_hour(most: u32, now: i64) -> Self
    {
    let most = i64::from(most.min(3600));
    Self::new(most, 3_600_000 / most.max(1), now)
    }

  fn take(&mut self, now: i64) -> bool
    {
    let more = (now - self.since).max(0) / self.every;
    self.since += more * self.every;
    self.left = (self.left + more).min(self.most);
    if self.left == 0
      {
      return false;
      }
    self.left -= 1;
    true
    }
  }

impl State
  {
  /// Whether one more notification of this kind may go to the apps.
  fn admit(&mut self, subtype: &'static str, now: i64) -> bool
    {
    self.alive.entry(subtype).or_insert_with(|| Allowance::new(5, 60_000, now)).take(now)
    }
  }

impl Link
  {
  /// Brings the car to now, lets `change` act on it, and tells the server.
  /// `now` forces the metrics out; otherwise they wait for their turn.
  fn with<T>(&self, force: bool, change: impl FnOnce(&mut Sim) -> T) -> T
    {
    let at = unix_ms();
    let mut state = self.state.lock();
    state.sim.step(at);
    let out = change(&mut state.sim);
    let stamp = state.sim.stamp();
    let lively = state.sim.drive.is_some() || state.sim.busy_until > at;
    if force || lively || stamp != state.stamp || at - state.told_at >= QUIET
      {
      state.stamp = stamp;
      self.tell(&mut state, at);
      }
    let letters = letters(&mut state, at);
    drop(state);
    self.post(letters, at);
    out
    }

  /// Sends what changed. Every few minutes one metric of each record goes
  /// again, so that an app does not take the readings for old.
  fn tell(&self, state: &mut State, at: i64)
    {
    let now = metrics(&state.sim);
    let again = at - state.fresh_at >= FRESH;
    for (name, value) in &now
      {
      let due = state.told.get(name) != Some(value) || (again && KEEP_FRESH.contains(&name.as_str()));
      if due && !self.apply(name, value, at)
        {
        // The vehicle is disabled or gone. Later everything goes again.
        state.told.clear();
        state.told_at = at;
        return;
        }
      }
    for name in state.told.keys().filter(|name| !now.contains_key(*name))
      {
      self.apply(name, "", at);
      }
    state.told = now;
    state.told_at = at;
    if again
      {
      state.fresh_at = at;
      }
    }

  /// One metric; an empty value removes it. `false`: the server refused it.
  fn apply(&self, name: &str, value: &str, at: i64) -> bool
    {
    let Some(path) = metric_name_to_path(name)
    else
      {
      return true;
      };
    if let Err(err) = self.kernel.apply(Change::Metric
      {
      username: self.owner.clone(),
      vehicle: self.vehicle.clone(),
      path,
      value: value.to_string(),
      source: Source::Democar,
      updated: at,
      })
      {
      tracing::warn!(target: "democar", "metric: {err}");
      return false;
      }
    true
    }

  /// Notifications and trips.
  fn post(&self, letters: Letters, at: i64)
    {
    for (note, push) in letters.notes
      {
      self.send(&note, push, at);
      }
    for (when, data) in letters.logs
      {
      let lifetime = letters.log_days * 86_400;
      let _ = self.kernel.queue_history(&NewHistory
        {
        vehicle_id: self.vehicle.clone(),
        record_type: "*-LOG-Trip".to_string(),
        record_number: 1,
        timestamp: when,
        lifetime,
        expires_at: when + lifetime * 1000,
        data,
        subtype: None,
        });
      }
    }

  /// A notification to the connected apps, and with `push` also to the
  /// phones and the stored list. Every phone that ever looked at the demo
  /// car gets a push, so there are none unless the config allows some
  /// (SPEC §16).
  fn send(&self, note: &Note, push: bool, at: i64)
    {
    let sent = if push
      {
      self.kernel.notify(&self.vehicle, note.kind, note.subtype, &note.text, at, Source::Democar).map(drop)
      }
    else if let Some(notification) = self.kernel.prepare(note.kind, note.subtype, &note.text, at)
      {
      self.kernel.apply(Change::Notification
        {
        username: self.owner.clone(),
        vehicle: self.vehicle.clone(),
        notification,
        source: Source::Democar,
        }).map(drop)
      }
    else
      {
      Ok(())
      };
    if let Err(err) = sent
      {
      tracing::warn!(target: "democar", "notification: {err}");
      }
    }
  }

fn letters(state: &mut State, at: i64) -> Letters
  {
  let mut out = Letters
    {
    logs: state.sim.take_logs(),
    log_days: state.sim.settings.number("notify", "log.trip.storetime") as i64,
    ..Letters::default()
    };
  for note in state.sim.take_notes()
    {
    if state.admit(note.subtype, at)
      {
      let push = state.pushed.take(at);
      out.notes.push((note, push));
      }
    }
  out
  }

impl ModuleUplink for Link
  {
  /// Runs a command. The metrics it changed are out before its answer, so a
  /// client that reads again after the answer sees them.
  fn deliver(&self, command: &Outbound)
    {
    let Answer
      {
      lines,
      note,
      } = self.with(false, |sim| run(sim, &command.body));
    if let Some(note) = note
      {
      let at = unix_ms();
      if self.state.lock().admit(note.subtype, at)
        {
        self.send(&note, false, at);
        }
      }
    if lines.is_empty()
      {
      return;
      }
    let (kernel, vehicle) = (self.kernel.clone(), self.vehicle.clone());
    tokio::spawn(async move
      {
      for reply in lines
        {
        let _ = kernel.command_reply(&vehicle, reply).await;
        }
      });
    }
  }

/// The simulation loop, and the weather once an hour.
async fn live(link: Arc<Link>, mut weather: Receiver<Result<i32, String>>)
  {
  let mut tick = interval(TICK);
  tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
  let mut hour = interval_at(Instant::now() + WEATHER, WEATHER);
  hour.set_missed_tick_behavior(MissedTickBehavior::Skip);
  (link.request)();
  loop
    {
    tokio::select!
      {
      _ = tick.tick() => link.with(false, |_| ()),
      _ = hour.tick() => (link.request)(),
      temp = weather.recv() => match temp
        {
        Some(Ok(temp)) =>
          {
          link.with(true, |sim| sim.set_ambient(temp, unix_ms()));
          tracing::info!(target: "democar", "ambient temperature is {temp} C");
          }
        Some(Err(err)) => warn_weather(&err),
        None => return,
        }
      }
    }
  }

/// The metrics the live store still has of the car.
fn stored(kernel: &Core, owner: &str, vehicle: &str) -> Metrics
  {
  let start = format!("ovms/{owner}/{vehicle}/metric/");
  kernel.live().metrics(owner, vehicle).into_iter().filter_map(|item|
    {
    let name = metric_path_to_name(item.topic.strip_prefix(&start)?)?;
    match item.entry
      {
      LiveWrite::Metric(entry) => Some((name, entry.value)),
      _ => None,
      }
    }).collect()
  }

/// The closure that asks for a fresh weather reading on demand (a no-op for
/// `Ambient::Fixed`), sending the result over `tx` for the drive loop.
fn weather_request(tx: Sender<Result<i32, String>>, ambient: Ambient) -> Arc<dyn Fn() + Send + Sync>
  {
  Arc::new(move ||
    {
    if matches!(ambient, Ambient::Fixed(_))
      {
      return;
      }
    let tx = tx.clone();
    let ambient = ambient.clone();
    tokio::spawn(async move
      {
      let _ = tx.send(pull(&ambient).await).await;
      });
    })
  }

/// One ambient temperature reading from the configured weather source.
async fn pull(ambient: &Ambient) -> Result<i32, String>
  {
  match ambient
    {
    Ambient::Observatory => fetch_ambient().await,
    Ambient::Fixed(temp) => Ok(*temp),
    Ambient::Script(queue) => queue.lock().await.pop_front().unwrap_or_else(|| Err("no scripted weather".to_string())),
    }
  }

/// Milliseconds since the Unix epoch, or 0 if the clock is before it.
fn unix_ms() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }

#[cfg(test)]
mod allowance_tests
  {
  use super::Allowance;

  const HOUR: i64 = 3_600_000;

  #[test]
  fn no_pushes_unless_allowed()
    {
    let mut none = Allowance::per_hour(0, 0);
    assert!((0..100).all(|hour| !none.take(hour * HOUR)));
    let mut four = Allowance::per_hour(4, 0);
    assert_eq!((0..10).filter(|_| four.take(0)).count(), 4);
    assert!(!four.take(HOUR / 4 - 1));
    assert!(four.take(HOUR / 4));
    assert_eq!((0..10).filter(|_| four.take(9 * HOUR)).count(), 4);
    }
  }
