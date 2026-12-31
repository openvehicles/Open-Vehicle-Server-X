// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Principals, presence, notifications, and the vehicle broadcast.

use crate::live::
  {
  MetricEntry,
  Source,
  };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface
  {
  Mp,
  MpWs,
  Mqtt,
  HttpV1,
  /// Command and audit interface only. REST HTTP v2 calls are not app peers;
  /// only `ws-v2` sockets count in `Z` (SPEC §7.2).
  HttpV2,
  WsV2,
  }

impl Interface
  {
  /// The interface's name in `Z<n>` lines, audit rows and access-log rows.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Mp => "mp",
      Self::MpWs => "mp-ws",
      Self::Mqtt => "mqtt",
      Self::HttpV1 => "http-v1",
      Self::HttpV2 => "http-v2",
      Self::WsV2 => "ws-v2",
      }
    }
  }

/// App peer or a batch client. Batch clients are left out of `Z<n>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRole
  {
  App,
  Batch,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal
  {
  User
    {
    username: String,
    },
  Vehicle
    {
    vehicle_id: String,
    },
  ApiKey
    {
    id: String,
    username: String,
    permissions: Vec<String>,
    },
  }

impl Principal
  {
  /// The username of a `User` or `ApiKey` principal; a vehicle principal has none.
  pub fn username(&self) -> Option<&str>
    {
    match self
      {
      Self::User
        {
        username,
        }
      | Self::ApiKey
        {
        username,
        ..
        } => Some(username),
      Self::Vehicle
        {
        ..
        } => None,
      }
    }

  /// The per-principal command rate key (SPEC §14 `commands_per_minute_per_principal`).
  pub fn rate_key(&self) -> String
    {
    match self
      {
      Self::User
        {
        username,
        } => format!("user:{username}"),
      Self::Vehicle
        {
        vehicle_id,
        } => format!("vehicle:{vehicle_id}"),
      Self::ApiKey
        {
        id,
        ..
        } => format!("key:{id}"),
      }
    }
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UplinkKind
  {
  None,
  Mp,
  Mqtt,
  }

/// SPEC §25 decision 20: `app` for every peer but a `ws-v2` socket opened
/// with `?client=web`, which the web UI opens and which is labelled `web`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKind
  {
  App,
  Web,
  }

impl PeerKind
  {
  /// The label `Z<n>` and the peers list carry (SPEC §25 decision 20).
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::App => "app",
      Self::Web => "web",
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleLink
  {
  pub peer: Option<String>,
  pub connected_at: i64,
  pub last_message_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence
  {
  pub uplink: UplinkKind,
  pub mp: Option<ModuleLink>,
  pub mqtt: Option<ModuleLink>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPeer
  {
  pub id: u64,
  pub interface: Interface,
  pub role: PeerRole,
  /// SPEC §25 decision 20: `app`, or `web` for the web UI's socket.
  pub kind: PeerKind,
  pub address: String,
  pub connected_at: i64,
  pub last_message_at: i64,
  /// The client's own identifier: the MQTT `client/<cid>/active` cid, or the
  /// socket peer address for MP, MP-WS, HTTP v1 and WS v2. Empty when the
  /// caller did not give one.
  pub client_id: String,
  /// SPEC §25 decisions 19 and 20: the client name and version when the
  /// protocol carried them (the `User-Agent` product for `ws-v2` and
  /// `http-v1`, the client id prefix for `mqtt`; `OVMS web UI` and the
  /// server version for a `web` peer). Empty when unknown.
  pub client_name: String,
  pub client_version: String,
  /// SPEC §25 decision 20: the `User-Agent` of a `ws-v2` upgrade request,
  /// cut at 256 characters. Empty for the other interfaces.
  pub user_agent: String,
  }

/// Where an app peer connects from: the socket address, and the identifier the
/// client chose. `client_id` is the MQTT `client/<cid>/active` cid; interfaces
/// without one pass the socket address again.
pub struct PeerEnd
  {
  pub address: String,
  pub client_id: String,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind
  {
  Info,
  Error,
  Alert,
  }

impl NotifyKind
  {
  /// The label a notification carries on the wire and in the hub ring.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Info => "info",
      Self::Error => "error",
      Self::Alert => "alert",
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification
  {
  pub kind: NotifyKind,
  pub subtype: String,
  pub text: String,
  pub at: i64,
  /// SPEC §33.2: the notification id, decided once in the core before the
  /// push job is queued. It has the history form `<unix seconds>-<record
  /// number>` when the notification will be stored, else the counter form
  /// the live list uses. The live row, the stored row and the push carry
  /// the same id.
  pub id: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricView
  {
  pub path: String,
  pub entry: MetricEntry,
  }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandState
  {
  Pending,
  Completed,
  Failed,
  Expired,
  }

impl CommandState
  {
  /// The state name the command views and the audit rows carry.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Pending => "pending",
      Self::Completed => "completed",
      Self::Failed => "failed",
      Self::Expired => "expired",
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDone
  {
  pub id: uuid::Uuid,
  pub username: String,
  pub vehicle_id: String,
  pub state: CommandState,
  pub result: Option<u8>,
  pub output: String,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event
  {
  Metrics
    {
    set: Vec<MetricView>,
    del: Vec<String>,
    /// Origin of this change. Projection skips `Source::Mqtt`.
    source: Source,
    },
  Presence(Presence),
  Notification
    {
    note: Notification,
    /// Origin. Projection skips `Source::Mqtt` so a module publish is not sent twice.
    source: Source,
    },
  CommandResult(CommandDone),
  Group(GroupMessage),
  /// App peers changed. The payload is read from the hub, not the event.
  Peers,
  /// The history writer committed stored records of this vehicle. The
  /// payload is read from the store, not the event. Projection and the MP
  /// uplink ignore it; the stored-list subscriptions re-read the store
  /// (SPEC §7.5, §26.14): their wake must follow the commit, because a
  /// delivery event races the writer that lands the row.
  History,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMessage
  {
  pub vehicle_id: String,
  pub group: String,
  pub text: String,
  pub at: i64,
  }

/// A change [`crate::Core::apply`] validates and then announces as one [`Event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change
  {
  Metric
    {
    username: String,
    vehicle: String,
    path: String,
    value: String,
    source: Source,
    updated: i64,
    },
  Presence
    {
    username: String,
    vehicle: String,
    presence: Presence,
    },
  Notification
    {
    username: String,
    vehicle: String,
    notification: Notification,
    source: Source,
    },
  CommandResult
    {
    username: String,
    vehicle: String,
    done: CommandDone,
    },
  Group
    {
    username: String,
    vehicle: String,
    message: GroupMessage,
    },
  }

/// Pair a path with its entry, as the `Metrics` event carries them.
pub fn metric_view(path: &str, entry: MetricEntry) -> MetricView
  {
  MetricView
    {
    path: path.to_string(),
    entry,
    }
  }
