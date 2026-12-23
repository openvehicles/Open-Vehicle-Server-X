// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Module uplink and `client/<cid>/active` peers. SPEC §7.2 and §8.2.
//!
//! A session is the uplink when its CONNECT will topic is
//! `ovms/<u>/<v>/metric/s/v3/connected` and `<v>` belongs to `<u>`.
//! Connecting does not create an app peer. SPEC §8.2 calls every other
//! session an app, and the ingest rule records a peer only for
//! `client/<cid>/active`.

use std::sync::
  {
  atomic::Ordering,
  Arc,
  };
use std::time::
  {
  Duration,
  Instant,
  };

use bytes::Bytes;
use ovms_core::
  {
  command_log_line,
  Change,
  Interface,
  ModuleUplink,
  MqttWire,
  Outbound,
  PeerRole,
  PeerEnd,
  Source,
  topic_user_decode,
  UplinkKind,
  mqtt_wire,
  };
use rmqtt::hook::
  {
  HookResult,
  ReturnType,
  };
use rmqtt::types::Reason;
use rmqtt::session::Session;

use crate::broker::
  {
  HeldPeer,
  Inner,
  };

const MARKER: &str = "s/v3/connected";
const SERVER_ID: &str = "ovms-server-x";

struct MqttLink
  {
  inner: Arc<Inner>,
  user: String,
  vehicle: String,
  }

impl ModuleUplink for MqttLink
  {
  /// Deliver an outbound module command as `client/ovms-server-x/command/<id>`
  /// (SPEC §7.2); a wire form without a text payload is not a publish.
  fn deliver(&self, command: &Outbound)
    {
    let text = match mqtt_wire(&command.body)
      {
      MqttWire::Send(text) | MqttWire::SendThen(text) => text,
      MqttWire::Now { .. } | MqttWire::Server => return,
      };
    self.inner.note_info(&command_log_line(&command.body));
    crate::commands::publish_command(&self.inner, &self.user, &self.vehicle, command.id, text);
    }
  }

/// Claim uplink or peers for a session that just connected: the will topic
/// makes it the vehicle's MQTT uplink, else an app session. A previous
/// uplink of a replaced client id is detached.
pub async fn claim(inner: &Arc<Inner>, session: &Session, client_id: &str, user: &str, previous: Option<String>, previous_token: u64)
  {
  let claimed = will_vehicle(session, user, inner).await;
  if let Some(vehicle) = claimed
    {
    let addr = session.id.remote_addr.map(|addr| addr.to_string());
    let token = inner.kernel.attach_uplink(&vehicle, UplinkKind::Mqtt, addr, now_ms(), Arc::new(MqttLink
      {
      inner: Arc::clone(inner),
      user: user.to_string(),
      vehicle: vehicle.clone(),
      }));
    if let Some(seat) = inner.seats.lock().get_mut(client_id)
      {
      seat.uplink = Some(vehicle);
      seat.token = token;
      }
    }
  else if let Some(vehicle) = previous
    {
    inner.kernel.detach_uplink_token(&vehicle, previous_token);
    }
  }

/// The session ended: remove its seat, release its peers and uplink, and
/// publish the offline will as the clean-disconnect handling demands.
/// A kicked uplink is torn down after a short grace so a takeover reconnect
/// does not flap (review 2, R2-4).
pub async fn on_disconnect(inner: &Arc<Inner>, session: &Session, reason: &Reason)
  {
  let client_id = session.id.client_id.to_string();
  let mut seats = inner.seats.lock();
  let Some(seat) = seats.get_mut(&client_id)
  else
    {
    return;
    };
  if seat.rmqtt_id != session.id
    {
    return;
    }
  if contains_reason(reason, is_kicked)
    {
    let old = seat.rmqtt_id.clone();
    let vehicle = seat.uplink.clone();
    let token = seat.token;
    let peers = std::mem::take(&mut seat.peers);
    let user = seat.user.clone();
    if vehicle.is_none()
      {
      seats.remove(&client_id);
      drop(seats);
      inner.logged.lock().remove(&client_id);
      forget_client(inner, &client_id);
      release_peers(inner, &user, &peers);
      inner.note_info("disconnected duration_ms=0");
      return;
      }
    drop(seats);
    release_peers(inner, &user, &peers);
    let held = inner.clone();
    let id = client_id.clone();
    tokio::spawn(async move
      {
      tokio::time::sleep(Duration::from_millis(400)).await;
      let mut seats = held.seats.lock();
      let still = seats.get(&id).is_some_and(|seat| seat.rmqtt_id == old);
      if !still
        {
        return;
        }
      let seat = seats.remove(&id);
      drop(seats);
      held.logged.lock().remove(&id);
      forget_client(&held, &id);
      if let Some(seat) = seat
        {
        release_peers(&held, &seat.user, &seat.peers);
        }
      if let Some(vehicle) = vehicle
        && held.kernel.uplink_token(&vehicle) == Some(token)
        {
        held.kernel.detach_uplink_token(&vehicle, token);
        }
      held.note_info("disconnected duration_ms=0");
      });
    return;
    }
  let seat = seats.remove(&client_id).expect("seat");
  drop(seats);
  inner.logged.lock().remove(&client_id);
  forget_client(inner, &client_id);
  release_peers(inner, &seat.user, &seat.peers);
  let ms = seat.started.elapsed().as_millis();
  if let Some(vehicle) = seat.uplink
    && inner.kernel.uplink_token(&vehicle) == Some(seat.token)
    {
    inner.kernel.detach_uplink_token(&vehicle, seat.token);
    if contains_reason(reason, is_keepalive)
      {
      write_no(inner, &vehicle);
      }
    }
  inner.note_info(&format!("disconnected duration_ms={ms}"));
  }

/// `Some` replaces the hook result. `None` means store the metric normally.
pub fn marker(inner: &Inner, session: &Session, from: &rmqtt::types::From, publish: &rmqtt::types::Publish, vehicle: &str) -> Option<ReturnType>
  {
  let client_id = session.id.client_id.to_string();
  let token = inner.seats.lock().get(&client_id).filter(|seat| seat.uplink.as_deref() == Some(vehicle) && seat.rmqtt_id == session.id).map(|seat| seat.token);
  let owns = token.is_some_and(|token| inner.kernel.uplink_token(vehicle) == Some(token));
  let replacing =
    {
    let pending = inner.pending.lock();
    pending.iter().any(|(addr, item)| item.client_id == client_id && session.id.remote_addr != Some(*addr))
    };
  let lastwill = from.typ().as_str() == "lastwill";
  if lastwill && (!owns || replacing)
    {
    let owner = inner.kernel.registry().vehicle(vehicle).map(|row| row.owner_username).unwrap_or_default();
    let current = inner.kernel.live().metric(&owner, vehicle, MARKER).map(|entry| entry.value).unwrap_or_else(|| "yes".to_string());
    let mut next = publish.clone();
    next.retain = true;
    next.payload = Bytes::from(current);
    return Some((false, Some(HookResult::Publish(next))));
    }
  if !owns
    {
    return Some((true, None));
    }
  // Disconnect detaches and, on keepalive, writes the server marker.
  // Detaching here would consume the token first, so that write never lands.
  None
  }

/// Whether this session may write a connected marker: the server's own
/// `s/v2/connected` marker is never writable by a client, and a vehicle
/// marker only by its live uplink session.
pub fn blocked_marker(inner: &Inner, id: &rmqtt::types::Id, topic: &str) -> bool
  {
  if server_marker(topic)
    {
    return true;
    }
  let Some(vehicle) = marker_vehicle(topic)
  else
    {
    return false;
    };
  let client_id = id.client_id.to_string();
  let token = inner.seats.lock().get(&client_id).filter(|seat| seat.uplink.as_deref() == Some(vehicle.as_str()) && seat.rmqtt_id == *id).map(|seat| seat.token);
  !token.is_some_and(|token| inner.kernel.uplink_token(&vehicle) == Some(token))
  }

/// An app's `client/<cid>/active` publish: add, refresh, or remove the
/// peer row in the kernel and schedule its TTL expiry (SPEC §8.2). The
/// server's own cid is ignored.
pub fn on_active(inner: &Arc<Inner>, session: &Session, vehicle: &str, cid: &str, payload: &[u8])
  {
  if cid == SERVER_ID
    {
    return;
    }
  let client_id = session.id.client_id.to_string();
  let user = {
    let seats = inner.seats.lock();
    let Some(seat) = seats.get(&client_id)
    else
      {
      return;
      };
    seat.user.clone()
    };
  let Some(row) = inner.kernel.registry().vehicle(vehicle)
  else
    {
    return;
    };
  if row.owner_username != user
    {
    return;
    }
  let vehicle = row.vehicle_id;
  let text = String::from_utf8_lossy(payload);
  let off = text.is_empty() || text == "0";
  if off
    {
    let removed = {
      let mut seats = inner.seats.lock();
      let Some(seat) = seats.get_mut(&client_id)
      else
        {
        return;
        };
      let Some(pos) = seat.peers.iter().position(|peer| peer.vehicle == vehicle && peer.cid == cid)
      else
        {
        return;
        };
      seat.peers.remove(pos)
      };
    inner.kernel.remove_peer(&user, &vehicle, removed.id);
    let mut deadlines = inner.deadlines.lock();
    deadlines.remove(&(client_id, vehicle, cid.to_string()));
    return;
    }
  let address = session.id.remote_addr.map(|addr| addr.to_string()).unwrap_or_default();
  let existing = {
    let seats = inner.seats.lock();
    seats.get(&client_id).and_then(|seat| seat.peers.iter().find(|peer| peer.vehicle == vehicle && peer.cid == cid).map(|peer| (peer.id, peer.generation)))
    };
  if let Some((id, generation)) = existing
    {
    let _ = inner.kernel.hubs().touch_peer(&user, &vehicle, id, now_ms());
    let next = generation.wrapping_add(1);
    if let Some(seat) = inner.seats.lock().get_mut(&client_id)
      && let Some(peer) = seat.peers.iter_mut().find(|peer| peer.id == id)
      {
      peer.generation = next;
      }
    schedule_expiry(inner, &client_id, &user, &vehicle, cid, next, id);
    return;
    }
  let id = inner.kernel.add_peer_client(&user, &vehicle, Interface::Mqtt, PeerRole::App, PeerEnd { address: address.clone(), client_id: cid.to_string() }, now_ms());
  if id == 0
    {
    inner.log_once(&session.id.client_id, "app-peers", &format!("app peers dropped {vehicle}"));
    return;
    }
  let generation = 1u64;
  if let Some(seat) = inner.seats.lock().get_mut(&client_id)
    {
    seat.peers.push(HeldPeer
      {
      vehicle: vehicle.clone(),
      cid: cid.to_string(),
      id,
      generation,
      });
    }
  schedule_expiry(inner, &client_id, &user, &vehicle, cid, generation, id);
  }

/// The `ovms/<user>/<vehicle>/client/<cid>/active` topic pair, or `None`
/// when the shape or the cid is out of contract bounds.
pub fn active_of(topic: &str) -> Option<(String, String)>
  {
  let mut parts = topic.split('/');
  if parts.next() != Some("ovms")
    {
    return None;
    }
  let _user = parts.next()?;
  let vehicle = parts.next()?.to_string();
  if parts.next() != Some("client")
    {
    return None;
    }
  let cid = parts.next()?.to_string();
  if parts.next() != Some("active") || parts.next().is_some()
    {
    return None;
    }
  if cid.is_empty() || cid.len() > 128 || !cid.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
    return None;
    }
  Some((vehicle, cid))
  }

/// Release the peers a seat held; called from the broker on session teardown.
pub fn drop_held(inner: &Inner, user: &str, peers: &[HeldPeer])
  {
  release_peers(inner, user, peers);
  }

/// Remove each held peer row from the kernel.
fn release_peers(inner: &Inner, user: &str, peers: &[HeldPeer])
  {
  for peer in peers
    {
    inner.kernel.remove_peer(user, &peer.vehicle, peer.id);
    }
  }

/// Start the one expiry sweep task for the process; later callers are
/// no-ops (the broker holds a single `Inner`).
pub fn start_expiry(inner: Arc<Inner>)
  {
  if inner.expiry_tasks.fetch_add(1, Ordering::Relaxed) != 0
    {
    inner.expiry_tasks.fetch_sub(1, Ordering::Relaxed);
    return;
    }
  tokio::spawn(async move
    {
    loop
      {
      let next = inner.deadlines.lock().values().map(|item| item.at).min();
      tokio::select!
        {
        _ = inner.deadline_notify.notified() => {}
        _ = wait_until(next) => {}
        }
      sweep(&inner);
      }
    });
  }

/// Sleep until the next deadline, forever when there is none.
async fn wait_until(at: Option<Instant>)
  {
  match at
    {
    Some(at) => tokio::time::sleep(at.saturating_duration_since(Instant::now())).await,
    None => std::future::pending::<()>().await,
    }
  }

/// Remove the peers whose TTL expired and whose generation still matches,
/// so a refresh of the same peer is never swept.
fn sweep(inner: &Inner)
  {
  let now = Instant::now();
  let due: Vec<((String, String, String), crate::broker::PeerDeadline)> =
    {
    let mut deadlines = inner.deadlines.lock();
    let keys: Vec<(String, String, String)> = deadlines.iter().filter(|(_, item)| item.at <= now).map(|(key, _)| key.clone()).collect();
    keys.into_iter().filter_map(|key| deadlines.remove(&key).map(|item| (key, item))).collect()
    };
  for ((client_id, vehicle, cid), item) in due
    {
    let removed =
      {
      let mut seats = inner.seats.lock();
      let Some(seat) = seats.get_mut(&client_id)
      else
        {
        continue;
        };
      let Some(pos) = seat.peers.iter().position(|peer| peer.vehicle == vehicle && peer.cid == cid && peer.generation == item.generation)
      else
        {
        continue;
        };
      seat.peers.remove(pos)
      };
    if removed.id != item.id
      {
      continue;
      }
    inner.kernel.remove_peer(&item.user, &vehicle, removed.id);
    }
  }

/// Set the peer's expiry deadline and wake the sweep task.
fn schedule_expiry(inner: &Inner, client_id: &str, user: &str, vehicle: &str, cid: &str, generation: u64, id: u64)
  {
  let ttl = Duration::from_millis(inner.peer_ttl_ms.load(Ordering::Relaxed).max(1));
  inner.deadlines.lock().insert((client_id.to_string(), vehicle.to_string(), cid.to_string()), crate::broker::PeerDeadline
    {
    at: Instant::now() + ttl,
    user: user.to_string(),
    generation,
    id,
    });
  inner.deadline_notify.notify_one();
  }

/// Forget everything a session holds: its deadlines and its inbound bucket
/// (SPEC §8.1, D25 — the map only holds connected clients).
pub fn forget_client(inner: &Inner, client_id: &str)
  {
  inner.deadlines.lock().retain(|(id, _, _), _| id != client_id);
  // SPEC §8.1, D25: the inbound bucket goes with the seat, so the map holds
  // only connected clients (client ids of apps change on every connect).
  inner.inbound.lock().remove(client_id);
  }

/// Record one canonical filter of a session, within the
/// subscriptions-per-client cap; a repeat is ignored.
pub fn note_filter(inner: &Inner, client_id: &str, filter: &str, cap: usize)
  {
  let mut seats = inner.seats.lock();
  let Some(seat) = seats.get_mut(client_id)
  else
    {
    return;
    };
  if seat.filters.iter().any(|have| have == filter)
    {
    return;
    }
  if seat.filters.len() >= cap
    {
    return;
    }
  seat.filters.push(filter.to_string());
  }

/// Drop one canonical filter from the session's seat (unsubscribe).
pub fn forget_filter(inner: &Inner, client_id: &str, filter: &str)
  {
  if let Some(seat) = inner.seats.lock().get_mut(client_id)
    {
    seat.filters.retain(|have| have != filter);
    }
  }

/// Remember a subscribe filter whose spelling is not the canonical one.
/// A later subscribe of the same canonical filter replaces the spelling.
pub fn note_spelling(inner: &Inner, client_id: &str, original: &str, canonical: &str)
  {
  let mut seats = inner.seats.lock();
  let Some(seat) = seats.get_mut(client_id)
  else
    {
    return;
    };
  seat.spellings.retain(|(_, stored)| stored != canonical);
  if original != canonical
    {
    seat.spellings.push((original.to_string(), canonical.to_string()));
    }
  }

/// Drop one spelling pair from the seat (unsubscribe).
pub fn forget_spelling(inner: &Inner, client_id: &str, original: &str, canonical: &str)
  {
  if let Some(seat) = inner.seats.lock().get_mut(client_id)
    {
    seat.spellings.retain(|(stored_original, stored_canonical)| stored_original != original && stored_canonical != canonical);
    }
  }

/// The original spellings a session subscribed with, for `access::restore`.
pub fn spellings(inner: &Inner, client_id: &str) -> Vec<String>
  {
  inner.seats.lock().get(client_id).map(|seat| seat.spellings.iter().map(|(original, _)| original.clone()).collect()).unwrap_or_default()
  }

/// Whether the filter covers this vehicle: a wildcard at the user or
/// vehicle level, or the vehicle named.
pub fn filter_covers(filter: &str, vehicle: &str) -> bool
  {
  let parts: Vec<&str> = filter.split('/').collect();
  if parts.first().copied() != Some("ovms")
    {
    return false;
    }
  if parts.len() == 2 && (parts[1] == "#" || parts[1] == "+")
    {
    return true;
    }
  parts.len() >= 3 && (parts[2] == vehicle || parts[2] == "+" || parts[2] == "#")
  }

/// A filter that names this vehicle, not one that covers every vehicle.
pub fn filter_names(filter: &str, vehicle: &str) -> bool
  {
  let parts: Vec<&str> = filter.split('/').collect();
  parts.first().copied() == Some("ovms") && parts.len() >= 3 && parts[2] == vehicle
  }

/// The server-kick reason.
fn is_kicked(reason: &Reason) -> bool
  {
  matches!(reason, Reason::ConnectKicked(_))
  }

/// The keepalive-timeout reason: an unclean module loss.
fn is_keepalive(reason: &Reason) -> bool
  {
  matches!(reason, Reason::ConnectKeepaliveTimeout)
  }

/// Whether a reason, or any of its nested reasons, matches.
fn contains_reason(reason: &Reason, pred: fn(&Reason) -> bool) -> bool
  {
  if pred(reason)
    {
    return true;
    }
  match reason
    {
    Reason::Reasons(list) => list.iter().any(|item| contains_reason(item, pred)),
    _ => false,
    }
  }

/// Write the server's `s/v3/connected=no` on a keepalive loss of the
/// uplink (SPEC §7.2).
fn write_no(inner: &Inner, vehicle: &str)
  {
  let Some(row) = inner.kernel.registry().vehicle(vehicle)
  else
    {
    return;
    };
  let _ = inner.kernel.apply(Change::Metric
    {
    username: row.owner_username,
    vehicle: row.vehicle_id,
    path: MARKER.to_string(),
    value: "no".to_string(),
    source: Source::Server,
    updated: now_ms(),
    });
  }

/// The vehicle a session's will topic claims, when the CONNECT will names
/// `…/metric/s/v3/connected` under the user's own, enabled vehicle.
async fn will_vehicle(session: &Session, user: &str, inner: &Inner) -> Option<String>
  {
  let info = session.connect_info().await.ok()?;
  let will = info.last_will()?;
  let topic = will.to_json().get("topic")?.as_str()?.to_string();
  // SPEC §7.1: the username segment arrives possibly `%2B`-encoded.
  let rest = topic_user_decode(&topic).strip_prefix("ovms/")?.to_string();
  let (owner, rest) = rest.split_once('/')?;
  if !owner.eq_ignore_ascii_case(user)
    {
    return None;
    }
  let (vehicle, path) = rest.split_once("/metric/")?;
  if path != MARKER
    {
    return None;
    }
  let row = inner.kernel.registry().vehicle(vehicle)?;
  if row.owner_username != user || row.disabled
    {
    return None;
    }
  Some(row.vehicle_id)
  }

/// Whether the topic is the server's own `s/v2/connected` marker.
fn server_marker(topic: &str) -> bool
  {
  let rest = topic.strip_prefix("ovms/").unwrap_or("");
  let Some((_owner, rest)) = rest.split_once('/')
  else
    {
    return false;
    };
  let Some((_vehicle, path)) = rest.split_once("/metric/")
  else
    {
    return false;
    };
  path == "s/v2/connected"
  }

/// The vehicle a topic's `s/v3/connected` marker names, or `None`.
fn marker_vehicle(topic: &str) -> Option<String>
  {
  let rest = topic.strip_prefix("ovms/")?;
  let (_owner, rest) = rest.split_once('/')?;
  let (vehicle, path) = rest.split_once("/metric/")?;
  if path != MARKER
    {
    return None;
    }
  Some(vehicle.to_string())
  }

/// Unix milliseconds for presence timestamps.
fn now_ms() -> i64
  {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }
