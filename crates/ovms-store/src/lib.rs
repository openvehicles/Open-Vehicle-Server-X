// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! CoreStore and HistoryStore for SQLite and MySQL.
//!
//! Usernames and vehicle ids keep the spelling they were created with. A
//! lowercased `*_key` column is unique, so the same spelling differs only by
//! case on SQLite and on MariaDB/MySQL. Protocol crates do not write SQL.

mod appdata;
mod core;
mod discuss;
mod error;
mod history;
mod model;
mod open;
mod row;

pub use core::CoreStore;
pub use core::VEHICLE_FLUSH_BATCH;
pub use discuss::
  {
  DiscussStore,
  Attachment,
  Category,
  CategoryMail,
  CategoryPatch,
  CategoryStats,
  ForumListFilter,
  ForumPage,
  ForumSort,
  ForumView,
  LatestPost,
  NewAttachment,
  NewCategory,
  NewPost,
  NewSettings,
  NewThread,
  Post,
  PostKind,
  ReportRow,
  ReviewItem,
  SearchHit,
  Settings,
  QueuedThread,
  SpamCounts,
  PostCursor,
  SupportAccess,
  TicketCursor,
  TicketFilter,
  TicketStatus,
  Thread,
  ThreadKind,
  DeleteOutcome,
  PostRevision,
  PurgedContent,
  };
pub use error::StoreError;
pub use history::
  {
  HistoryStore,
  HISTORY_CAP_BATCH,
  is_deadlock,
  };
pub use open::
  {
  pool_max,
  CORE_HISTORY_BOUNDARY,
  };
pub use model::
  {
  unix_ms,
  AccessCursor,
  AccessLogRow,
  ApiKey,
  ApiKeyUpdate,
  Appearance,
  AuditRecord,
  AddData,
  DeletedUser,
  EmailPurpose,
  EmailToken,
  Engine,
  HistoryFilter,
  HistoryRecord,
  HistoryTypeSummary,
  title_chars_ok,
  Identity,
  KeyFormat,
  ListOrder,
  Grant,
  ModuleSummary,
  NewApiKey,
  NewAudit,
  NewEmailToken,
  NewGrant,
  NewHistory,
  NewIdentity,
  NewModuleSummary,
  NewPasskey,
  NewPush,
  NewRefresh,
  NewSession,
  NewUser,
  NewVehicle,
  NewVehicleRecord,
  Passkey,
  PushRegistration,
  PushUsage,
  RotatedRefresh,
  Session,
  SqlitePragmas,
  StoreInfo,
  SweepCounts,
  Totp,
  UnusedDecision,
  UnusedLimits,
  UnusedRegistration,
  User,
  UserFilter,
  UserPage,
  UserQuery,
  UserSession,
  UserSort,
  VehicleFlush,
  UserUpdate,
  Vehicle,
  VehiclePage,
  VehicleQuery,
  VehicleRecordRow,
  VehicleSort,
  VehicleStatus,
  VehicleUpdate,
  AUDIT_RETENTION_MS,
  DAY_MS,
  HASH_LEN,
  NONCE_LEN,
  UNVERIFIED_ACCOUNT_TTL_MS,
  REGISTRATION_ADDRESS_TTL_MS,
  AppData,
  NewAppData,
  appdata_key_ok,
  phone_ok,
  unused_registration_decision,
  username_ok,
  vehicle_id_ok,
  };
