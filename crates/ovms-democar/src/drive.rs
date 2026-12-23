// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-process uplink. Metrics go through `Core::apply` with source `Democar`
//! (wire name `demo`). Presence is `mp` with no peer address: SPEC §7.2 has
//! no third uplink kind, and an in-process car has no socket.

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
  Change,
  CommandReply,
  Core,
  ModuleUplink,
  Outbound,
  Source,
  UplinkKind,
  };
use ovms_v2::
  {
  unpack,
  Unit,
  };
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
  MissedTickBehavior,
  };

use crate::car::
  {
  wire,
  Car,
  };
use crate::weather::
  {
  fetch_ambient,
  warn_weather,
  };
use crate::Ambient;

const TICK: Duration = Duration::from_secs(60);

/// Configuration for a demo car run: the kernel to feed, the vehicle id to
/// impersonate, the RNG seed, and where ambient weather comes from.
pub struct Options
  {
  pub kernel: Core,
  pub vehicle: String,
  pub seed: Option<u64>,
  pub ambient: Ambient,
  pub replies: Replies,
  }

/// Where command replies go. The CLI demo discards them (`none`); the web
/// console forwards them to the browser session that issued the command.
#[derive(Clone)]
pub struct Replies
  {
  sink: Option<Arc<dyn Fn(uuid::Uuid, String) + Send + Sync>>,
  }

impl Replies
  {
  /// A `Replies` that drops every reply.
  pub fn none() -> Self
    {
    Self
      {
      sink: None,
      }
    }

  /// A `Replies` that hands each reply line to `sink(id, line)`.
  pub fn new(sink: Arc<dyn Fn(uuid::Uuid, String) + Send + Sync>) -> Self
    {
    Self
      {
      sink: Some(sink),
      }
    }

  /// Deliver one reply line to the sink, if one is installed.
  fn send(&self, id: uuid::Uuid, line: String)
    {
    if let Some(sink) = &self.sink
      {
      sink(id, line);
      }
    }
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
/// publish an initial status, and spawn the one-minute drive loop. Returns
/// `None` if the vehicle is not registered in the kernel.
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
  let seed = options.seed.unwrap_or_else(random_seed);
  let car = Arc::new(Mutex::new(Car::new(seed)));
  if let Ambient::Fixed(temp) = &options.ambient
    {
    car.lock().set_ambient(*temp);
    }
  let (weather_tx, weather_rx) = tokio::sync::mpsc::channel(4);
  let request = weather_request(weather_tx, options.ambient);
  let kernel = options.kernel.clone();
  let uplink = Arc::new(Link
    {
    car: car.clone(),
    kernel: kernel.clone(),
    owner: owner.clone(),
    vehicle: vehicle.clone(),
    replies: options.replies,
    request: request.clone(),
    });
  kernel.attach_uplink(&vehicle, UplinkKind::Mp, None, unix_ms(), uplink.clone());
  uplink.publish();
  request();
  let drive_kernel = kernel.clone();
  let drive_owner = owner;
  let drive_vehicle = vehicle.clone();
  let task = tokio::spawn(async move
    {
    drive(drive_kernel, drive_owner, drive_vehicle, car, weather_rx, request).await;
    });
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
  car: Arc<Mutex<Car>>,
  kernel: Core,
  owner: String,
  vehicle: String,
  replies: Replies,
  request: Arc<dyn Fn() + Send + Sync>,
  }

impl Link
  {
  /// Re-publish the car's current metrics through the kernel.
  fn publish(&self)
    {
    publish(&self.kernel, &self.owner, &self.vehicle, &self.car);
    }
  }

impl ModuleUplink for Link
  {
  /// Run a command against the car, replying over both the sink and the
  /// kernel, and refresh metrics or weather when the command changed either.
  fn deliver(&self, command: &Outbound)
    {
    let answer =
      {
      let mut car = self.car.lock();
      let answer = car.handle(&command.body);
      drop(car);
      answer
      };
    if answer.refresh
      {
      self.publish();
      }
    if answer.weather
      {
      (self.request)();
      }
    let kernel = self.kernel.clone();
    let vehicle = self.vehicle.clone();
    let replies = self.replies.clone();
    let id = command.id;
    let lines = answer.lines;
    if answer.silent
      {
      return;
      }
    tokio::spawn(async move
      {
      let lines = if lines.is_empty()
        {
        vec![CommandReply
          {
          id: None,
          code: 0,
          result: 3,
          output: "Command unimplemented".to_string(),
          line: None,
          }]
        }
      else
        {
        lines
        };
      for reply in lines
        {
        replies.send(id, wire(&reply));
        let _ = kernel.command_reply(&vehicle, reply).await;
        }
      });
    }
  }

/// The one-minute simulation loop: step the car, publish its metrics, and
/// apply weather answers to the ambient temperature as they arrive.
async fn drive(kernel: Core, owner: String, vehicle: String, car: Arc<Mutex<Car>>, mut weather_rx: Receiver<Result<i32, String>>, request: Arc<dyn Fn() + Send + Sync>)
  {
  let mut tick = interval(TICK);
  tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
  let mut started = false;
  loop
    {
    tokio::select!
      {
      _ = tick.tick() =>
        {
        if !started
          {
          started = true;
          continue;
          }
        let minute =
          {
          let mut car = car.lock();
          car.step()
          };
        publish(&kernel, &owner, &vehicle, &car);
        if minute.travel
          {
          tracing::info!(target: "democar", "travelling {} km, state of charge {}", minute.dist, minute.soc);
          }
        else
          {
          tracing::info!(target: "democar", "charging, state of charge {}", minute.soc);
          }
        if minute.weather
          {
          request();
          }
        }
      temp = weather_rx.recv() =>
        {
        match temp
          {
          Some(Ok(temp)) =>
            {
            car.lock().set_ambient(temp);
            tracing::info!(target: "democar", "ambient temperature is {temp} C");
            publish(&kernel, &owner, &vehicle, &car);
            }
          Some(Err(err)) => warn_weather(&err),
          None => return,
          }
        }
      }
    }
  }

/// Push the car's current message set through the v2 unpacker into the
/// kernel as `Democar`-sourced metric changes.
fn publish(kernel: &Core, owner: &str, vehicle: &str, car: &Mutex<Car>)
  {
  let records = car.lock().messages();
  let at = unix_ms();
  for (code, body) in records
    {
    let unpacked = unpack(code, &body, Unit::Km);
    for (name, value) in unpacked.metrics
      {
      if name.is_empty()
        {
        continue;
        }
      let Some(path) = metric_name_to_path(&name)
      else
        {
        continue;
        };
      if let Err(err) = kernel.apply(Change::Metric
        {
        username: owner.to_string(),
        vehicle: vehicle.to_string(),
        path,
        value,
        source: Source::Democar,
        updated: at,
        })
        {
        tracing::warn!(target: "democar", "metric: {err}");
        }
      }
    }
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

/// A non-zero random seed from the OS entropy pool (0 means "unset").
fn random_seed() -> u64
  {
  let mut bytes = [0u8; 8];
  rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
  let seed = u64::from_le_bytes(bytes);
  if seed == 0 { 1 } else { seed }
  }

/// Milliseconds since the Unix epoch, or 0 if the clock is before it.
fn unix_ms() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }
