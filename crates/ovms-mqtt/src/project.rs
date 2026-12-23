// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Project core changes whose source is not `mqtt`. `forwards` does not
//! re-enter `MessagePublish`. The projector drains a dirty set of vehicles,
//! so a burst cannot overflow and republishes only the vehicles that
//! changed. An event whose value equals the last projected one is skipped.
//! There is no global resync of every metric (SPEC §8.2, decision D24).

use std::collections::HashMap;

/// SPEC §8.2, D24: the last value projected per metric path, per vehicle
/// `(user, vehicle)`, so the stale sweep of one vehicle reads only that
/// vehicle's entries (not every projected metric of the fleet).
type Projected = HashMap<(String, String), HashMap<String, String>>;
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;
use bytestring::ByteString;
use ovms_core::
  {
  Core,
  LiveWrite,
  Source,
  topic_user_encode,
  };
use rmqtt::context::ServerContext;
use rmqtt::session::SessionState;
use rmqtt::types::
  {
  CodecPublish,
  From,
  Id,
  Publish,
  QoS,
  };

use crate::broker::Limits;

const SERVER: &str = "ovms-server-x";

/// The `From` the server's own publishes carry (the system session id).
pub fn system_from(scx: &ServerContext) -> From
  {
  let id = Id::new(scx.node.id(), 0, None, None, ByteString::from_static("ovms-server-x"), None);
  From::from_system(id)
  }

/// Run the projection loop: drain the core's dirty set on every hub wake,
/// and publish the `client/ovms-server-x/active` heartbeats the watches
/// tick (SPEC §8.2, D24).
pub fn spawn(kernel: Core, scx: ServerContext, from: From, limits: Arc<ArcSwap<Limits>>, publishes: Arc<AtomicU64>, active_every_ms: Arc<AtomicU64>)
  {
  tokio::spawn(async move
    {
    let (tick_tx, mut tick_rx) = tokio::sync::mpsc::channel::<Tick>(32);
    let mut board = Board
      {
      publishes,
      every_ms: active_every_ms,
      ticks: tick_tx,
      watches: HashMap::new(),
      next_generation: 1,
      };
    // SPEC §8.2, D24: the last value projected per metric, so an unchanged
    // value publishes nothing. Keyed by the hub key and the metric path.
    let mut projected: Projected = HashMap::new();
    loop
      {
      tokio::select!
        {
        _ = kernel.hubs().projector().wait() =>
          {
          project_dirty(&kernel, &scx, &from, &limits, &mut board, &mut projected).await;
          }
        Some(tick) = tick_rx.recv() =>
          {
          let key = (tick.user.clone(), tick.vehicle.clone());
          if board.watches.get(&key).is_some_and(|watch| watch.generation == tick.generation)
            {
            let topic = format!("ovms/{}/client/{SERVER}/active", topic_of(&tick.user, &tick.vehicle));
            let _ = send(&scx, &from, &topic, b"1", QoS::AtLeastOnce, false).await;
            board.publishes.fetch_add(1, Ordering::Relaxed);
            }
          }
        }
      }
    });
  }

/// Drain the dirty set and publish each vehicle's changes. A vehicle marked
/// again while this runs is drained on the next wake.
async fn project_dirty(kernel: &Core, scx: &ServerContext, from: &From, limits: &ArcSwap<Limits>, board: &mut Board, projected: &mut Projected)
  {
  let dirty = kernel.hubs().projector().drain();
  for (user, vehicle, item) in dirty
    {
    let watch = item.metrics || item.watch || !item.notes.is_empty();
    for note in &item.notes
      {
      project_notification(scx, from, &user, &vehicle, note, board).await;
      }
    if item.metrics
      {
      project_vehicle(kernel, scx, from, limits, (&user, &vehicle), projected, &board.publishes).await;
      }
    if watch
      {
      consider(kernel, scx, from, board, &user, &vehicle).await;
      }
    }
  }

struct Tick
  {
  user: String,
  vehicle: String,
  generation: u64,
  }

struct Watch
  {
  generation: u64,
  stop: tokio::sync::watch::Sender<bool>,
  }

struct Board
  {
  publishes: Arc<AtomicU64>,
  every_ms: Arc<AtomicU64>,
  ticks: tokio::sync::mpsc::Sender<Tick>,
  watches: HashMap<(String, String), Watch>,
  next_generation: u64,
  }

/// Start or stop the MQTT uplink's active watch for one vehicle: the
/// heartbeat tick task while the MQTT uplink has non-MQTT app peers,
/// the `active=0` and the metric request when it starts, the clear when
/// it ends.
async fn consider(kernel: &Core, scx: &ServerContext, from: &From, board: &mut Board, user: &str, vehicle: &str)
  {
  use ovms_core::UplinkKind;
  let want = kernel.hubs().active(user, vehicle) == UplinkKind::Mqtt && kernel.hubs().non_mqtt_apps(user, vehicle);
  let key = (user.to_string(), vehicle.to_string());
  if want
    {
    if board.watches.contains_key(&key)
      {
      return;
      }
    let generation = board.next_generation;
    board.next_generation = board.next_generation.wrapping_add(1);
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    board.watches.insert(key.clone(), Watch
      {
      generation,
      stop,
      });
    let topic = format!("ovms/{user}/{vehicle}/client/{SERVER}/active");
    let _ = send(scx, from, &topic, b"1", QoS::AtLeastOnce, false).await;
    board.publishes.fetch_add(1, Ordering::Relaxed);
    let request = format!("ovms/{user}/{vehicle}/client/{SERVER}/request/metric");
    let _ = send(scx, from, &request, b"*", QoS::AtMostOnce, false).await;
    board.publishes.fetch_add(1, Ordering::Relaxed);
    let tx = board.ticks.clone();
    let every = Duration::from_millis(board.every_ms.load(Ordering::Relaxed).max(1));
    let user = user.to_string();
    let vehicle = vehicle.to_string();
    tokio::spawn(async move
      {
      loop
        {
        tokio::select!
          {
          changed = stopped.changed() =>
            {
            if changed.is_err() || *stopped.borrow()
              {
              break;
              }
            }
          _ = tokio::time::sleep(every) =>
            {
            if tx.send(Tick
              {
              user: user.clone(),
              vehicle: vehicle.clone(),
              generation,
              }).await.is_err()
              {
              break;
              }
            }
          }
        }
      });
    }
  else if let Some(watch) = board.watches.remove(&key)
    {
    let _ = watch.stop.send(true);
    let topic = format!("ovms/{user}/{vehicle}/client/{SERVER}/active");
    let _ = send(scx, from, &topic, b"0", QoS::AtLeastOnce, false).await;
    board.publishes.fetch_add(1, Ordering::Relaxed);
    }
  }

/// The `ovms/<user>/<vehicle>` middle of a topic.
fn topic_of(user: &str, vehicle: &str) -> String
  {
  format!("{user}/{vehicle}")
  }

/// MP `P` has no subtype. The notify topic needs one segment, so an empty
/// subtype or one that is not a single topic segment is published as `-`.
fn topic_subtype(subtype: &str) -> &str
  {
  if subtype.is_empty() || subtype.bytes().any(|byte| matches!(byte, b'/' | b'+' | b'#' | b' '))
    {
    "-"
    }
  else
    {
    subtype
    }
  }

/// One notification the dirty set kept for this vehicle (SPEC §8.2, D24).
async fn project_notification(scx: &ServerContext, from: &From, user: &str, vehicle: &str, note: &ovms_core::Notification, board: &Board)
  {
  let subtype = topic_subtype(&note.subtype);
  let topic = format!("ovms/{user}/{vehicle}/notify/{}/{}", note.kind.as_str(), subtype);
  let _ = send(scx, from, &topic, note.text.as_bytes(), QoS::AtLeastOnce, false).await;
  board.publishes.fetch_add(1, Ordering::Relaxed);
  }

/// The metrics of one dirty vehicle that changed since it was last projected.
/// A value equal to the last projected one is skipped and counted; a metric
/// the store no longer holds is published empty and forgotten.
async fn project_vehicle(kernel: &Core, scx: &ServerContext, from: &From, limits: &ArcSwap<Limits>, (user, vehicle): (&str, &str), projected: &mut Projected, publishes: &AtomicU64)
  {
  let expiry = limits.load().message_expiry;
  let items = kernel.live().metrics(user, vehicle);
  let last = projected.entry((user.to_string(), vehicle.to_string())).or_default();
  let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
  let mut skipped = 0u64;
  for item in &items
    {
    let LiveWrite::Metric(entry) = &item.entry
    else
      {
      continue;
      };
    let Some(path) = metric_path(&item.topic)
    else
      {
      continue;
      };
    if !projected_path(path)
      {
      continue;
      }
    // A metric a module now maintains itself (Source::Mqtt) is forwarded by
    // its own publish, not projected, but it counts as seen: the stale sweep
    // below must not clear a live metric the store still holds.
    seen.insert(path.to_string());
    if entry.source == Source::Mqtt
      {
      continue;
      }
    if last.get(path).is_some_and(|value| value == &entry.value)
      {
      skipped += 1;
      continue;
      }
    let topic = format!("ovms/{user}/{vehicle}/metric/{path}");
    let _ = send_metric(scx, from, &topic, entry.value.as_bytes(), expiry).await;
    publishes.fetch_add(1, Ordering::Relaxed);
    last.insert(path.to_string(), entry.value.clone());
    }
  // A metric the store dropped since the last projection is cleared, so a
  // subscriber does not keep a value the server no longer holds.
  let stale: Vec<String> = last.keys().filter(|path| !seen.contains(*path)).cloned().collect();
  for path in stale
    {
    let topic = format!("ovms/{user}/{vehicle}/metric/{path}");
    let _ = send_metric(scx, from, &topic, b"", expiry).await;
    publishes.fetch_add(1, Ordering::Relaxed);
    last.remove(&path);
    }
  if last.is_empty()
    {
    projected.remove(&(user.to_string(), vehicle.to_string()));
    }
  kernel.hubs().projector().note_skipped(skipped);
  }

/// The metric path of a full metric topic `ovms/<u>/<v>/metric/<path>`.
fn metric_path(topic: &str) -> Option<&str>
  {
  topic.split_once("/metric/").map(|(_, path)| path)
  }

/// Whether a metric path is published to MQTT. The `v2.*` metrics hold MP
/// record fields that have no v3 metric (SPEC §7.1), kept only to render MP
/// records again; no MQTT module publishes them, so MQTT clients do not get
/// them either (owner, 2026-12-19).
fn projected_path(path: &str) -> bool
  {
  path != "v2" && !path.starts_with("v2/")
  }

/// A full metric topic `ovms/<u>/<v>/metric/v2...` (see `projected`).
pub(crate) fn v2_metric_topic(topic: &str) -> bool
  {
  topic.split_once("/metric/").is_some_and(|(_, path)| !projected_path(path))
  }

/// A metric publish: QoS 0, retained, with the message expiry of the
/// broker limits.
async fn send_metric(scx: &ServerContext, from: &From, topic: &str, payload: &[u8], expiry: Duration) -> rmqtt::Result<()>
  {
  send_at(scx, from, topic, payload, QoS::AtMostOnce, true, Some(expiry)).await
  }

/// A server publish without a message expiry.
pub(crate) async fn send(scx: &ServerContext, from: &From, topic: &str, payload: &[u8], qos: QoS, retain: bool) -> rmqtt::Result<()>
  {
  send_at(scx, from, topic, payload, qos, retain, None).await
  }

/// Hand one publish to rmqtt's `forwards` (which never re-enters this
/// crate's ingest hook).
async fn send_at(scx: &ServerContext, from: &From, topic: &str, payload: &[u8], qos: QoS, retain: bool, expiry: Option<Duration>) -> rmqtt::Result<()>
  {
  // SPEC §7.1: the server's own publishes leave in the wire spelling, a
  // `+` in the username written `%2B`; the router holds legal topic names.
  let codec = CodecPublish
    {
    dup: false,
    retain,
    qos,
    topic: ByteString::from(topic_user_encode(topic)),
    packet_id: None,
    payload: Bytes::copy_from_slice(payload),
    properties: None,
    };
  let publish = Publish::new(Box::new(codec), None, None, None);
  SessionState::forwards(scx, from.clone(), publish, false, expiry).await
  }

#[cfg(test)]
mod tests
  {
  #[test]
  fn v2_metrics_are_not_projected()
    {
    assert!(!super::projected_path("v2/S/1"));
    assert!(!super::projected_path("v2/V"));
    assert!(!super::projected_path("v2"));
    assert!(super::projected_path("v/b/soc"));
    assert!(super::projected_path("v2x/abc"));
    assert!(super::v2_metric_topic("ovms/bob/CAR/metric/v2/S/10"));
    assert!(!super::v2_metric_topic("ovms/bob/CAR/metric/v/b/soc"));
    }
  }
