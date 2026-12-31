// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! LiveStore, vehicle hubs, the registry cache, and the command router.
//! Protocol crates call [`Core`]. They do not write SQL and they do not talk to rmqtt.

mod access;
mod bucket;
mod cidr;
mod client_ref;
mod command;
mod error;
mod groups;
mod handle;
mod hub;
mod limits;
mod live;
mod model;
mod names;
mod notify;
mod persist;
mod prefixed;
mod project;
mod registry;
mod text;
mod topic;
mod translate;
mod utilisation;
mod vece;

pub use access::
  {
  AccessActor,
  AccessLog,
  };
pub use cidr::Cidr;
pub use client_ref::
  {
  ClientRefs,
  Reservation,
  Reserve,
  };
pub use prefixed::PrefixedIo;
pub use text::
  {
  escape_controls,
  escape_log_message,
  escape_peer_text,
  redact_command,
  redact_command_params,
  redact_command_text,
  redact_header,
  redact_query,
  redact_value,
  truncate_peer_text,
  user_agent_client,
  REDACTED,
  };
pub use command::
  {
  command_log_line,
  mp_field,
  mp_result_line,
  AppCommand,
  AppGate,
  CapturedSummary,
  is_module_summary,
  summary_lines,
  CommandBody,
  CommandReply,
  CommandRequest,
  CommandRouter,
  CommandView,
  CommandTicket,
  Finished,
  ModuleUplink,
  ReplyFate,
  Outbound,
  SubmitResult,
  };
pub use translate::
  {
  console_cell,
  console_codes,
  mqtt_wire,
  MqttWire,
  };
pub use error::CoreError;
pub use groups::
  {
  group_id_ok,
  Groups,
  };
pub use bucket::
  {
  InboundRate,
  TokenBucket,
  };
pub use handle::
  {
  Core,
  PushJob,
  SessionWatch,
  HISTORY_QUEUE,
  HISTORY_QUEUE_BYTES,
  HISTORY_PER_VEHICLE,
  HISTORY_WRITE_BATCH,
  history_record_bytes,
  };
pub use hub::
  {
  Hubs,
  ProjectNote,
  Recv,
  Resync,
  Subscription,
  UplinkChange,
  APPS_PER_VEHICLE,
  };
pub use limits::
  {
  CoreLimits,
  LiveLimit,
  clamp_history_lifetime_days,
  };
pub use live::
  {
  LiveError,
  LiveItem,
  LiveStore,
  LiveWrite,
  MetricEntry,
  RetainedEntry,
  SetEffect,
  Source,
  };
pub use model::
  {
  AppPeer,
  Change,
  CommandDone,
  CommandState,
  Event,
  GroupMessage,
  Interface,
  MetricView,
  ModuleLink,
  Notification,
  NotifyKind,
  PeerKind,
  PeerRole,
  PeerEnd,
  Presence,
  Principal,
  UplinkKind,
  };
pub use notify::
  {
  notification_record,
  notification_record_next,
  notification_record_set,
  prepare_notification,
  LOG_NOTIFICATION,
  SUBTYPE_MAX,
  TEXT_MAX,
  };
pub use persist::
  {
  Persist,
  PersistRecord,
  };
pub use utilisation::
  {
  utilisation_window,
  ClientKind,
  Utilisation,
  UTILISATION_TYPE,
  };
pub use vece::Vece;
pub use names::
  {
  cut_value,
  metric_name_to_path,
  metric_path_to_name,
  parse_v2_name,
  segment_ok,
  username_ok,
  v2_indexed,
  v2_raw,
  vehicle_id_ok,
  DEMO_VEHICLE,
  V2Name,
  VALUE_MAX,
  };
pub use registry::
  {
  AccessMode,
  Access,
  CatalogEvent,
  CachedUser,
  CachedVehicle,
  Grant,
  GrantRef,
  Registry,
  };
pub use topic::
  {
  parse_filter,
  parse_topic,
  topic_user_decode,
  topic_user_encode,
  Topic,
  TopicFilter,
  };
