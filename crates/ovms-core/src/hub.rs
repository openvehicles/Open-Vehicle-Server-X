// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Vehicle hub: presence, the last 50 notifications, and a broadcast of 128.
//! Created on the first uplink, app peer, or subscriber. Dropped when none
//! of those remain and the vehicle's metrics have been forgotten. SPEC §6, §7.2.

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use parking_lot::Mutex;
use tokio::sync::broadcast;

use crate::text::escape_peer_text;

use crate::live::LiveStore;
use crate::model::
  {
  AppPeer,
  Event,
  Interface,
  ModuleLink,
  Notification,
  PeerKind,
  PeerRole,
  PeerEnd,
  Presence,
  UplinkKind,
  };

const BROADCAST: usize = 128;
const NOTES: usize = 50;

/// SPEC §14 has no app-peers-per-vehicle row. SPEC §8.4 caps subscriptions
/// on one WebSocket at 32, and SPEC §14 forbids a map that grows with client
/// input. The peer table uses that 32.
pub const APPS_PER_VEHICLE: usize = 32;

struct Hub
  {
  presence: Presence,
  notes: VecDeque<Notification>,
  /// SPEC §33.2: the counter behind the live form of the notification id.
  /// It rises within the vehicle; a restart loses it with the hub's memory.
  note_seq: u64,
  tx: broadcast::Sender<Event>,
  peers: HashMap<u64, AppPeer>,
  next_peer: u64,
  subscribers: u64,
  mp_ignore_logged: bool,
  mp_ignored: u64,
  /// Last metric time, in wall-clock UTC ms (SPEC §7.6 `last_update`). The
  /// persisted load sets it, so the MP `T` record shows the real age after
  /// a restart.
  last_update: Option<i64>,
  /// Generation of the current MQTT uplink. Detach is a no-op unless it matches.
  mqtt_token: u64,
  /// Last module message time, kept after the uplink goes down so
  /// `Uplink.last_message_at` is present while the vehicle is offline.
  last_offline_at: Option<i64>,
  /// SPEC §25 decision 19 (G2): when the last module session ended. `None`
  /// while connected and for a vehicle that never connected.
  disconnected_at: Option<i64>,
  }

#[derive(Clone)]
pub struct Hubs
  {
  inner: std::sync::Arc<Mutex<HashMap<(String, String), Hub>>>,
  presence_gen: std::sync::Arc<AtomicU64>,
  /// SPEC §8.2, decision D24: the dirty set the MQTT projector drains. A
  /// burst marks a vehicle once; nothing is queued per event and nothing is
  /// dropped.
  projector: crate::project::Projector,
  }

/// One core change offered to the MQTT adapter. The projector builds these
/// from the dirty set; a burst never queues one per event (SPEC §8.2, D24).
#[derive(Debug, Clone)]
pub struct ProjectNote
  {
  pub username: String,
  pub vehicle: String,
  pub event: Event,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UplinkChange
  {
  pub presence: Presence,
  /// `Some` when `metric/s/v2/connected` must change. `true` is `yes`.
  pub v2_connected: Option<bool>,
  pub went_offline: bool,
  }

impl Hubs
  {
  /// No hubs yet.
  pub fn new() -> Self
    {
    Self
      {
      inner: std::sync::Arc::new(Mutex::new(HashMap::new())),
      presence_gen: std::sync::Arc::new(AtomicU64::new(0)),
      projector: crate::project::Projector::new(),
      }
    }

  /// A module uplink attached: the presence link is stored, MQTT takes a
  /// generation token, and the change (v2-connected, went-offline) is
  /// returned for the caller to announce.
  pub fn attach(&self, username: &str, vehicle: &str, kind: UplinkKind, peer: Option<String>, at: i64) -> (UplinkChange, u64)
    {
    let mut guard = self.inner.lock();
    let hub = guard.entry(key(username, vehicle)).or_insert_with(Hub::new);
    let was = hub.presence.uplink;
    let link = ModuleLink
      {
      peer,
      connected_at: at,
      last_message_at: at,
      };
    let token = match kind
      {
      UplinkKind::Mp =>
        {
        hub.presence.mp = Some(link);
        0
        }
      UplinkKind::Mqtt =>
        {
        hub.presence.mqtt = Some(link);
        hub.mp_ignore_logged = false;
        hub.mqtt_token = hub.mqtt_token.wrapping_add(1).max(1);
        hub.mqtt_token
        }
      UplinkKind::None => 0,
      };
    // SPEC §7.6, decision 19: a new module session clears the stored end of
    // the last one.
    hub.disconnected_at = None;
    hub.presence.uplink = active(&hub.presence);
    let change = change_of(was, &hub.presence);
    let presence = hub.presence.clone();
    drop(guard);
    self.presence_gen.fetch_add(1, Ordering::Relaxed);
    (UplinkChange
      {
      presence,
      v2_connected: change.0,
      went_offline: change.1,
      }, token)
    }

  /// `Some(token)` while an MQTT uplink is current.
  pub fn mqtt_token(&self, username: &str, vehicle: &str) -> Option<u64>
    {
    let guard = self.inner.lock();
    let hub = guard.get(&key(username, vehicle))?;
    hub.presence.mqtt.as_ref()?;
    Some(hub.mqtt_token)
    }

  /// Detach only when `token` is still the MQTT uplink this call attached.
  pub fn detach_mqtt_token(&self, username: &str, vehicle: &str, token: u64) -> Option<UplinkChange>
    {
    let current = self.mqtt_token(username, vehicle);
    if current != Some(token)
      {
      return None;
      }
    self.detach(username, vehicle, UplinkKind::Mqtt)
    }

  /// An uplink of one kind dropped. `went_offline` is true when no module
  /// link remains, and the end of the module session is recorded.
  pub fn detach(&self, username: &str, vehicle: &str, kind: UplinkKind) -> Option<UplinkChange>
    {
    self.detach_keep(username, vehicle, kind, true)
    }

  /// `keep_last` holds the last-message time after the uplink goes down, so
  /// `Uplink.last_message_at` is present while the vehicle is offline.
  pub fn detach_keep(&self, username: &str, vehicle: &str, kind: UplinkKind, keep_last: bool) -> Option<UplinkChange>
    {
    let mut guard = self.inner.lock();
    let hub = guard.get_mut(&key(username, vehicle))?;
    let was = hub.presence.uplink;
    let last = match kind
      {
      UplinkKind::Mp => hub.presence.mp.as_ref().map(|link| link.last_message_at),
      UplinkKind::Mqtt => hub.presence.mqtt.as_ref().map(|link| link.last_message_at),
      UplinkKind::None => None,
      };
    match kind
      {
      UplinkKind::Mp => hub.presence.mp = None,
      UplinkKind::Mqtt =>
        {
        hub.presence.mqtt = None;
        hub.mp_ignore_logged = false;
        }
      UplinkKind::None => {}
      }
    if keep_last && let Some(at) = last
      {
      hub.last_offline_at = Some(at);
      }
    // SPEC §7.6, decision 19: the end of the last module session. Written
    // only when the uplink really went down, so an MP handover to MQTT
    // leaves the value `None`, and so a detach of an uplink that was never
    // attached (a close of a vehicle that was already offline, or after a
    // decision 22 owner move) never overwrites the kept value. The check
    // uses the recomputed uplink, so a single MP or MQTT detach records the
    // end; a second, belt-and-braces detach of the same hub sees `was`
    // `None` and keeps the recorded value.
    let now_uplink = active(&hub.presence);
    if was != UplinkKind::None && now_uplink == UplinkKind::None
      {
      hub.disconnected_at = Some(now_ms());
      }
    hub.presence.uplink = now_uplink;
    let change = change_of(was, &hub.presence);
    let presence = hub.presence.clone();
    drop(guard);
    self.presence_gen.fetch_add(1, Ordering::Relaxed);
    Some(UplinkChange
      {
      presence,
      v2_connected: change.0,
      went_offline: change.1,
      })
    }

  /// A module message arrived: `last_update`, the offline mark and the
  /// uplink's `last_message_at` move.
  pub fn touch_uplink(&self, username: &str, vehicle: &str, at: i64)
    {
    let mut guard = self.inner.lock();
    let Some(hub) = guard.get_mut(&key(username, vehicle))
    else
      {
      return;
      };
    hub.last_update = Some(at);
    hub.last_offline_at = None;
    match hub.presence.uplink
      {
      UplinkKind::Mp =>
        {
        if let Some(link) = &mut hub.presence.mp
          {
          link.last_message_at = at;
          }
        }
      UplinkKind::Mqtt =>
        {
        if let Some(link) = &mut hub.presence.mqtt
          {
          link.last_message_at = at;
          }
        }
      UplinkKind::None => {}
      }
    }

  /// The last-message time kept from the uplink that went down.
  pub fn last_offline_at(&self, username: &str, vehicle: &str) -> Option<i64>
    {
    self.inner.lock().get(&key(username, vehicle)).and_then(|hub| hub.last_offline_at)
    }

  /// SPEC §25 decision 19 (G2): when the last module session ended. `None`
  /// while connected and for a vehicle that never connected.
  pub fn disconnected_at(&self, username: &str, vehicle: &str) -> Option<i64>
    {
    self.inner.lock().get(&key(username, vehicle)).and_then(|hub| hub.disconnected_at)
    }

  /// SPEC §7.6, decision 19: at shutdown a vehicle whose module is still
  /// connected gets the shutdown time as the end of its session. The
  /// vehicle keys are returned, so the caller marks them dirty for the
  /// shutdown flush.
  pub fn shutdown_connected(&self, at: i64) -> Vec<String>
    {
    let mut guard = self.inner.lock();
    let mut dirty = Vec::new();
    for ((_, vehicle), hub) in guard.iter_mut()
      {
      if hub.presence.uplink != UplinkKind::None
        {
        hub.disconnected_at = Some(at);
        dirty.push(vehicle.clone());
        }
      }
    dirty
    }

  /// SPEC §7.6, loading: the persisted end of the last module session. The
  /// stored value may be older than the real end after a crash, so the
  /// loader passes the later of `disconnected_at` and `last_update`. A
  /// vehicle that never connected (`None`) touches nothing. The next module
  /// attach clears the value.
  pub fn seed_disconnected_at(&self, username: &str, vehicle: &str, at: Option<i64>)
    {
    if at.is_none()
      {
      return;
      }
    self.inner.lock().entry(key(username, vehicle)).or_insert_with(Hub::new).disconnected_at = at;
    }

  /// Seconds since the last metric, for the MP `T` record. `None` if no hub
  /// or no record has arrived (SPEC §7.6: the persisted `last_update` counts).
  pub fn seconds_since_update(&self, username: &str, vehicle: &str) -> Option<u64>
    {
    let at = self.inner.lock().get(&key(username, vehicle))?.last_update?;
    let now = now_ms();
    Some(u64::try_from(now.saturating_sub(at) / 1000).unwrap_or(0))
    }

  /// SPEC §7.6: the persisted `last_update` of a loaded vehicle. Creates the
  /// hub when absent, so a login burst after a restart sees the real age.
  pub fn set_last_update(&self, username: &str, vehicle: &str, at: i64)
    {
    let mut guard = self.inner.lock();
    guard.entry(key(username, vehicle)).or_insert_with(Hub::new).last_update = Some(at);
    }

  /// The effective uplink of the vehicle: MQTT over MP.
  pub fn active(&self, username: &str, vehicle: &str) -> UplinkKind
    {
    self.presence(username, vehicle).uplink
    }

  /// The presence snapshot of the vehicle, empty when no hub exists.
  pub fn presence(&self, username: &str, vehicle: &str) -> Presence
    {
    self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.presence.clone()).unwrap_or(Presence
      {
      uplink: UplinkKind::None,
      mp: None,
      mqtt: None,
      })
    }

  /// MQTT is the uplink, so an MP metric is ignored. Logged at most once per MQTT session.
  pub fn suppress_mp(&self, username: &str, vehicle: &str) -> bool
    {
    let mut guard = self.inner.lock();
    let Some(hub) = guard.get_mut(&key(username, vehicle))
    else
      {
      return false;
      };
    if hub.presence.uplink != UplinkKind::Mqtt
      {
      return false;
      }
    hub.mp_ignored += 1;
    if !hub.mp_ignore_logged
      {
      hub.mp_ignore_logged = true;
      tracing::info!(target: "core", "mp metrics ignored while mqtt uplink is up for {username}/{vehicle}");
      }
    true
    }

  /// How many MP metrics the MQTT uplink has suppressed.
  pub fn mp_ignored(&self, username: &str, vehicle: &str) -> u64
    {
    self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.mp_ignored).unwrap_or(0)
    }

  /// An app peer with the default identity: the address is both the peer
  /// address and the client id.
  pub fn add_peer(&self, username: &str, vehicle: &str, interface: Interface, role: PeerRole, address: &str, at: i64) -> u64
    {
    self.add_peer_full(username, vehicle, interface, role, PeerKind::App, PeerEnd { address: address.to_string(), client_id: address.to_string() }, "", "", "", at)
    }

  /// `end.client_id` is the identifier the client chose: the MQTT
  /// `client/<cid>/active` cid, or the socket peer address where the
  /// interface has no separate client id.
  pub fn add_peer_client(&self, username: &str, vehicle: &str, interface: Interface, role: PeerRole, end: PeerEnd, at: i64) -> u64
    {
    let name = Self::mqtt_client_name(&end.client_id);
    let version = Self::mqtt_client_version(&end.client_id);
    self.add_peer_full(username, vehicle, interface, role, PeerKind::App, end, &name, &version, "", at)
    }

/// SPEC §7.2 (decision 19): the MQTT client id's prefix is the client name,
/// its numeric remainder the version — `OVMS-3.2.1` names `OVMS` at `3.2.1`.
/// Anything that does not split that way leaves both empty.
  fn mqtt_client_name(client_id: &str) -> String
  {
  client_id.split(['-', '_', '.', ':', '/']).next().unwrap_or("").to_string()
  }

  /// The MQTT client id's numeric remainder when it starts with a digit.
  fn mqtt_client_version(client_id: &str) -> String
  {
  let rest = client_id.split_once(['-', '_', ':', '/']).map(|(_, rest)| rest).unwrap_or("");
  if rest.bytes().next().is_some_and(|byte| byte.is_ascii_digit())
    {
    rest.to_string()
    }
  else
    {
    String::new()
    }
  }

  /// Everything an app peer carries (SPEC §7.2, decisions 19 and 20):
  /// `kind` (`app` or `web`), the client name and version when the protocol
  /// carried them, and for a `ws-v2` peer the `User-Agent` cut at 256
  /// characters. The texts are cut to 128 characters like any peer text.
  #[allow(clippy::too_many_arguments)]
  pub fn add_peer_full(&self, username: &str, vehicle: &str, interface: Interface, role: PeerRole, kind: PeerKind, end: PeerEnd, client_name: &str, client_version: &str, user_agent: &str, at: i64) -> u64
    {
    if interface == Interface::HttpV2
      {
      return 0;
      }
    let mut guard = self.inner.lock();
    let hub = guard.entry(key(username, vehicle)).or_insert_with(Hub::new);
    if hub.peers.len() >= APPS_PER_VEHICLE
      {
      return 0;
      }
    hub.next_peer += 1;
    let id = hub.next_peer;
    hub.peers.insert(id, AppPeer
      {
      id,
      interface,
      role,
      kind,
      address: end.address,
      connected_at: at,
      last_message_at: at,
      client_id: end.client_id,
      client_name: escape_peer_text(client_name),
      client_version: escape_peer_text(client_version),
      user_agent: escape_peer_text(user_agent),
      });
    drop(guard);
    self.emit(username, vehicle, Event::Peers);
    id
    }

  /// Names a peer that did not name itself: an MP app's login line carries no
  /// client name, but its push registration says which platform it is
  /// (SPEC §7.2, owner 2026-12-19). A name the client sent is never replaced.
  pub fn name_peer(&self, username: &str, vehicle: &str, id: u64, client_name: &str) -> bool
    {
    let mut guard = self.inner.lock();
    let Some(peer) = guard.get_mut(&key(username, vehicle)).and_then(|hub| hub.peers.get_mut(&id))
    else
      {
      return false;
      };
    let name = escape_peer_text(client_name);
    if !peer.client_name.is_empty() || name.is_empty()
      {
      return false;
      }
    peer.client_name = name;
    drop(guard);
    self.emit(username, vehicle, Event::Peers);
    true
    }

  /// A message arrived from an app peer; nothing is announced for it.
  pub fn touch_peer(&self, username: &str, vehicle: &str, id: u64, at: i64) -> bool
    {
    let mut guard = self.inner.lock();
    let Some(hub) = guard.get_mut(&key(username, vehicle))
    else
      {
      return false;
      };
    let Some(peer) = hub.peers.get_mut(&id)
    else
      {
      return false;
      };
    peer.last_message_at = at;
    true
    }

  /// App peers other than MQTT. These are the peers that make a v3 module
  /// publish quickly (SPEC §7.2).
  pub fn non_mqtt_apps(&self, username: &str, vehicle: &str) -> bool
    {
    self.inner.lock().get(&key(username, vehicle)).is_some_and(|hub| hub.peers.values().any(|peer| peer.role == PeerRole::App && peer.interface != Interface::Mqtt && peer.interface != Interface::HttpV2))
    }

  /// Every hub key as `(username, vehicle)`.
  pub fn vehicles(&self) -> Vec<(String, String)>
    {
    self.inner.lock().keys().cloned().collect()
    }

  /// An app peer went away; the `Peers` event wakes the subscribers.
  pub fn remove_peer(&self, username: &str, vehicle: &str, id: u64)
    {
    let mut guard = self.inner.lock();
    if let Some(hub) = guard.get_mut(&key(username, vehicle))
      {
      hub.peers.remove(&id);
      drop(guard);
      self.emit(username, vehicle, Event::Peers);
      }
    }

  /// Bumped on every presence change, so a reconnecting subscriber can tell
  /// whether the presence it shows is still current.
  pub fn presence_generation(&self) -> u64
    {
    self.presence_gen.load(Ordering::Relaxed)
    }

  /// App peers on every interface. Batch clients are excluded. SPEC §7.2 `Z<n>`.
  pub fn app_peer_count(&self, username: &str, vehicle: &str) -> u64
    {
    self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.peers.values().filter(|peer| peer.role == PeerRole::App && peer.interface != Interface::HttpV2).count() as u64).unwrap_or(0)
    }

  /// Every stored peer of one vehicle, in id order as the map holds them.
  pub fn peers(&self, username: &str, vehicle: &str) -> Vec<AppPeer>
    {
    self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.peers.values().cloned().collect()).unwrap_or_default()
    }

  /// Keep the newest `NOTES` notifications for the resync (SPEC §8.1, E6).
  pub fn push_notification(&self, username: &str, vehicle: &str, note: Notification)
    {
    let mut guard = self.inner.lock();
    let hub = guard.entry(key(username, vehicle)).or_insert_with(Hub::new);
    hub.notes.push_back(note);
    while hub.notes.len() > NOTES
      {
      hub.notes.pop_front();
      }
    }

  /// SPEC §33.2: the next live-form notification id of the vehicle, the
  /// counter the live list shows. Called in `Core::notify` before the push
  /// job is queued, so the push and the live row carry the same id.
  pub fn next_note_id(&self, username: &str, vehicle: &str) -> String
    {
    let mut guard = self.inner.lock();
    let hub = guard.entry(key(username, vehicle)).or_insert_with(Hub::new);
    hub.note_seq += 1;
    hub.note_seq.to_string()
    }

  /// The notifications the hub kept, oldest first.
  pub fn notifications(&self, username: &str, vehicle: &str) -> Vec<Notification>
    {
    self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.notes.iter().cloned().collect()).unwrap_or_default()
    }

  /// Announce one event on the hub's broadcast and mark the vehicle dirty
  /// for the MQTT projector (SPEC §8.2, D24).
  pub fn emit(&self, username: &str, vehicle: &str, event: Event)
    {
    let tx = self.inner.lock().get(&key(username, vehicle)).map(|hub| hub.tx.clone());
    if let Some(tx) = tx
      {
      let _ = tx.send(event.clone());
      }
    // SPEC §8.2, D24: mark the vehicle dirty. O(1), never blocks, never
    // drops — the projector drains the set.
    self.projector.mark(username, vehicle, &event);
    }

  /// The dirty set the MQTT projector drains (SPEC §8.2, D24).
  pub fn projector(&self) -> &crate::project::Projector
    {
    &self.projector
    }

  /// Vehicles waiting in the projection dirty set.
  pub fn project_depth(&self) -> usize
    {
    usize::try_from(self.projector.dirty_size()).unwrap_or(usize::MAX)
    }

  /// The most vehicles the dirty set has held is not tracked: the set holds
  /// one entry per vehicle, so the depth is the bound. Kept so the adapter
  /// gauge reads the same number.
  pub fn project_high(&self) -> usize
    {
    self.project_depth()
    }

  /// Subscribe: snapshot the metrics first, then join the broadcast, so
  /// nothing between the two is missed.
  pub fn subscribe(&self, username: &str, vehicle: &str, live: LiveStore) -> Subscription
    {
    let mut guard = self.inner.lock();
    let hub = guard.entry(key(username, vehicle)).or_insert_with(Hub::new);
    hub.subscribers += 1;
    let rx = hub.tx.subscribe();
    drop(guard);
    let snapshot = live.metrics(username, vehicle);
    Subscription
      {
      username: username.to_string(),
      vehicle: vehicle.to_string(),
      live,
      hubs: self.clone(),
      rx,
      snapshot,
      pending: None,
      }
    }

  /// The hub is gone (the vehicle was deleted, the user removed).
  pub fn remove(&self, username: &str, vehicle: &str)
    {
    self.inner.lock().remove(&key(username, vehicle));
    }

  /// SPEC §7.1 (decision 22): the vehicle's hub moves to the new owner's
  /// key with everything the move keeps: the notifications, `last_update`,
  /// `disconnected_at` and the offline marks. The module's and the old
  /// owner's sessions are closing, so the app peers and the subscriber
  /// count go; the module and MQTT links are left for the close path to
  /// detach, which records the real end of the module session.
  pub fn move_vehicle(&self, old: &str, vehicle: &str, new: &str)
    {
    let mut guard = self.inner.lock();
    if let Some(hub) = guard.remove(&key(old, vehicle))
      {
      guard.insert(key(new, vehicle), Hub
        {
        presence: hub.presence.clone(),
        notes: hub.notes,
        note_seq: hub.note_seq,
        tx: hub.tx,
        peers: HashMap::new(),
        next_peer: hub.next_peer,
        subscribers: 0,
        mp_ignore_logged: false,
        mp_ignored: hub.mp_ignored,
        last_update: hub.last_update,
        mqtt_token: hub.mqtt_token,
        last_offline_at: hub.last_offline_at,
        disconnected_at: hub.disconnected_at,
        });
      }
    }

  /// Drop the hub when nothing holds it: no uplink, no peer, no subscriber,
  /// and no metric left to show.
  pub fn drop_if_idle(&self, username: &str, vehicle: &str, metrics_left: usize)
    {
    if metrics_left > 0
      {
      return;
      }
    let mut guard = self.inner.lock();
    let Some(hub) = guard.get(&key(username, vehicle))
    else
      {
      return;
      };
    let idle = hub.presence.uplink == UplinkKind::None && hub.presence.mp.is_none() && hub.presence.mqtt.is_none() && hub.peers.is_empty() && hub.subscribers == 0;
    if idle
      {
      guard.remove(&key(username, vehicle));
      }
    }

  /// Whether the vehicle's hub exists.
  pub fn exists(&self, username: &str, vehicle: &str) -> bool
    {
    self.inner.lock().contains_key(&key(username, vehicle))
    }

  /// One subscription ended; the hub may now be droppable.
  fn end_subscriber(&self, username: &str, vehicle: &str)
    {
    let mut guard = self.inner.lock();
    if let Some(hub) = guard.get_mut(&key(username, vehicle))
      {
      hub.subscribers = hub.subscribers.saturating_sub(1);
      }
    }
  }

impl Default for Hubs
  {
  /// The empty hub map.
  fn default() -> Self
    {
    Self::new()
    }
  }

/// The hub map key.
fn key(username: &str, vehicle: &str) -> (String, String)
  {
  (username.to_string(), vehicle.to_string())
  }

/// The effective uplink from the stored links: MQTT over MP.
fn active(presence: &Presence) -> UplinkKind
  {
  if presence.mqtt.is_some()
    {
    UplinkKind::Mqtt
    }
  else if presence.mp.is_some()
    {
    UplinkKind::Mp
    }
  else
    {
    UplinkKind::None
    }
  }

/// `(v2_connected change, went_offline)`.
fn change_of(was: UplinkKind, presence: &Presence) -> (Option<bool>, bool)
  {
  let now = presence.uplink;
  let connected = match (was, now)
    {
    (UplinkKind::Mp, UplinkKind::Mp) => None,
    (_, UplinkKind::Mp) => Some(true),
    (UplinkKind::Mp, _) => Some(false),
    _ => None,
    };
  let went_offline = now == UplinkKind::None && was != UplinkKind::None;
  (connected, went_offline)
  }

impl Hub
  {
  /// An empty hub with its broadcast channel.
  fn new() -> Self
    {
    let (tx, _) = broadcast::channel(BROADCAST);
    Self
      {
      presence: Presence
        {
        uplink: UplinkKind::None,
        mp: None,
        mqtt: None,
        },
      notes: VecDeque::new(),
      note_seq: 0,
      tx,
      peers: HashMap::new(),
      next_peer: 0,
      subscribers: 0,
      mp_ignore_logged: false,
      mp_ignored: 0,
      last_update: None,
      mqtt_token: 0,
      last_offline_at: None,
      disconnected_at: None,
      }
    }
  }

/// Wall-clock UTC ms. The hub's `last_update` is a wall time so the loaded
/// persisted state and the live records share one clock (SPEC §7.6).
pub(crate) fn now_ms() -> i64
  {
  i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_millis()).unwrap_or(0)).unwrap_or(i64::MAX)
  }

/// Snapshot, then the broadcast. `Lagged` takes a fresh snapshot.
pub struct Subscription
  {
  username: String,
  vehicle: String,
  live: LiveStore,
  hubs: Hubs,
  rx: broadcast::Receiver<Event>,
  snapshot: Vec<crate::live::LiveItem>,
  pending: Option<Event>,
  }

impl Subscription
  {
  /// The snapshot the subscription started with, or the last lag replaced it with.
  pub fn snapshot(&self) -> &[crate::live::LiveItem]
    {
    &self.snapshot
    }

  /// The next item: an event, a resync after a lag, or `Closed` when the hub
  /// went away.
  pub async fn recv(&mut self) -> Recv
    {
    if let Some(event) = self.pending.take()
      {
      return self.coalesce(event);
      }
    match self.rx.recv().await
      {
      Ok(event) => self.coalesce(event),
      Err(broadcast::error::RecvError::Lagged(_)) =>
        {
        let resync = self.fresh();
        self.snapshot = resync.items.clone();
        Recv::Resync(resync)
        }
      Err(broadcast::error::RecvError::Closed) => Recv::Closed,
      }
    }

  /// The snapshot a lag takes: fresh metrics, the presence at the resync,
  /// and the notifications the hub kept through the gap (SPEC §8.1, E6).
  fn fresh(&self) -> Resync
    {
    Resync
      {
      items: self.live.metrics(&self.username, &self.vehicle),
      uplink: self.hubs.presence(&self.username, &self.vehicle).uplink,
      notes: self.hubs.notifications(&self.username, &self.vehicle),
      }
    }

  /// Fold consecutive `Metrics` events into one, so a burst of updates is
  /// one wake; an event that cannot merge waits in `pending`.
  fn coalesce(&mut self, mut event: Event) -> Recv
    {
    if !matches!(event, Event::Metrics { .. })
      {
      return Recv::Event(event);
      }
    loop
      {
      match self.rx.try_recv()
        {
        Ok(next) =>
          {
          if let Some(merged) = merge_metrics(&event, &next)
            {
            event = merged;
            }
          else
            {
            self.pending = Some(next);
            break;
            }
          }
        Err(broadcast::error::TryRecvError::Empty) => break,
        Err(broadcast::error::TryRecvError::Lagged(_)) =>
          {
          let resync = self.fresh();
          self.snapshot = resync.items.clone();
          return Recv::Resync(resync);
          }
        Err(broadcast::error::TryRecvError::Closed) => break,
        }
      }
    Recv::Event(event)
    }
  }

/// Merge two `Metrics` events of the same source; `None` when they cannot
/// merge (different sources, or not both metric events).
fn merge_metrics(left: &Event, right: &Event) -> Option<Event>
  {
  let (
    Event::Metrics
      {
      set,
      del,
      source,
      },
    Event::Metrics
      {
      set: more_set,
      del: more_del,
      source: more,
      },
  ) = (left, right)
  else
    {
    return None;
    };
  let mut set = set.clone();
  let mut del = del.clone();
  for path in more_del
    {
    set.retain(|view| &view.path != path);
    if !del.iter().any(|item| item == path)
      {
      del.push(path.clone());
      }
    }
  for view in more_set
    {
    del.retain(|item| item != &view.path);
    set.retain(|old| old.path != view.path);
    set.push(view.clone());
    }
  if source != more
    {
    return None;
    }
  Some(Event::Metrics
    {
    set,
    del,
    source: *source,
    })
  }

impl Drop for Subscription
  {
  /// Return the subscriber slot, so an idle hub can be dropped.
  fn drop(&mut self)
    {
    // The count, not the channel: the broadcast receiver cleans itself up.
    self.hubs.end_subscriber(&self.username, &self.vehicle);
    }
  }

/// What a lagged subscriber gets (SPEC §8.1, E6): a fresh metrics snapshot,
/// the presence at the resync (the module link or its absence), and the
/// notifications the hub still keeps in memory — the newest ones, at most
/// `NOTES`. Nothing is persisted for this; the hub's memory is all there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resync
  {
  pub items: Vec<crate::live::LiveItem>,
  pub uplink: UplinkKind,
  pub notes: Vec<Notification>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recv
  {
  Event(Event),
  Resync(Resync),
  Closed,
  }

#[cfg(test)]
mod tests
  {
  use super::*;
  use crate::limits::CoreLimits;
  use crate::live::
    {
    LiveWrite,
    MetricEntry,
    Source,
    };

  #[test]
  fn name_peer_fills_an_empty_client_name_only()
    {
    let hubs = Hubs::new();
    let id = hubs.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::App, "1.2.3.4", 1);
    assert!(hubs.name_peer("Alice", "DEMO", id, "iOS app (apns)"));
    assert!(!hubs.name_peer("Alice", "DEMO", id, "Android app (fcm)"));
    assert!(!hubs.name_peer("Alice", "DEMO", id + 99, "iOS app (apns)"));
    let peers = hubs.peers("Alice", "DEMO");
    assert_eq!(peers[0].client_name, "iOS app (apns)");
    }

  #[test]
  fn z_count_excludes_batch_and_hub_drops_when_idle()
    {
    let hubs = Hubs::new();
    let live = LiveStore::new();
    hubs.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::App, "1.2.3.4", 1);
    hubs.add_peer("Alice", "DEMO", Interface::Mqtt, PeerRole::App, "5.6.7.8", 1);
    hubs.add_peer("Alice", "DEMO", Interface::Mp, PeerRole::Batch, "9.9.9.9", 1);
    assert_eq!(hubs.add_peer("Alice", "DEMO", Interface::HttpV2, PeerRole::App, "8.8.8.8", 1), 0);
    assert_eq!(hubs.app_peer_count("Alice", "DEMO"), 2);
    hubs.drop_if_idle("Alice", "DEMO", 0);
    assert!(hubs.exists("Alice", "DEMO"));
    let peers = hubs.peers("Alice", "DEMO");
    for peer in peers
      {
      hubs.remove_peer("Alice", "DEMO", peer.id);
      }
    hubs.drop_if_idle("Alice", "DEMO", 1);
    assert!(hubs.exists("Alice", "DEMO"));
    hubs.drop_if_idle("Alice", "DEMO", 0);
    assert!(!hubs.exists("Alice", "DEMO"));
    let _ = live;
    }

  #[test]
  fn dual_uplink_mqtt_wins_then_mp_returns()
    {
    let hubs = Hubs::new();
    let (up, _) = hubs.attach("Alice", "DEMO", UplinkKind::Mp, Some("10.0.0.1".to_string()), 1);
    assert_eq!(up.presence.uplink, UplinkKind::Mp);
    assert_eq!(up.v2_connected, Some(true));
    let (over, _) = hubs.attach("Alice", "DEMO", UplinkKind::Mqtt, None, 2);
    assert_eq!(over.presence.uplink, UplinkKind::Mqtt);
    assert_eq!(over.v2_connected, Some(false));
    assert!(over.presence.mp.is_some());
    assert!(hubs.suppress_mp("Alice", "DEMO"));
    assert!(hubs.suppress_mp("Alice", "DEMO"));
    assert_eq!(hubs.mp_ignored("Alice", "DEMO"), 2);
    let back = hubs.detach("Alice", "DEMO", UplinkKind::Mqtt).expect("detach");
    assert_eq!(back.presence.uplink, UplinkKind::Mp);
    assert_eq!(back.v2_connected, Some(true));
    assert!(!back.went_offline);
    }

  #[tokio::test]
  async fn lagged_subscription_takes_a_new_snapshot()
    {
    let hubs = Hubs::new();
    let live = LiveStore::new();
    let limits = CoreLimits::default();
    let mut sub = hubs.subscribe("Alice", "DEMO", live.clone());
    assert!(sub.snapshot().is_empty());
    for index in 0..BROADCAST + 8
      {
      live.set("ovms/Alice/DEMO/metric/v/b/soc", Some(LiveWrite::Metric(MetricEntry
        {
        value: index.to_string(),
        updated: index as i64,
        source: Source::Server,
        stale: false,
        })), &limits).unwrap();
      hubs.emit("Alice", "DEMO", Event::Metrics
        {
        set: Vec::new(),
        del: Vec::new(),
        source: Source::Server,
        });
      }
    match sub.recv().await
      {
      Recv::Resync(resync) =>
        {
        let LiveWrite::Metric(entry) = &resync.items[0].entry
        else
          {
          panic!("metric");
          };
        assert_eq!(entry.value, (BROADCAST + 7).to_string());
        }
      other => panic!("expected resync, got {other:?}"),
      }
    }
  }
