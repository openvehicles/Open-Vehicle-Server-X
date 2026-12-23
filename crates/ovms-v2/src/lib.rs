// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! MP codec, crypto, and metric tables. Sockets arrive in a later round.

mod crypto;
mod error;
mod frame;
mod io;
mod message;
mod metrics;

pub use crypto::
  {
  digest_b64,
  ct_eq,
  digest_matches,
  format_app_welcome,
  hmac_md5,
  parse_app_login,
  server_hello,
  server_token,
  session_key,
  verify_client,
  AppLogin,
  ClientTokens,
  Rc4,
  Scheme0,
  SessionKey,
  MIN_CLIENT_TOKEN,
  };
pub use error::V2Error;
pub use io::write_all_timeout;
pub use frame::
  {
  classify,
  parse_scheme0,
  Channel,
  ClientHello,
  FirstKind,
  Frame,
  LineBuffer,
  Scheme,
  MAX_LINE,
  };
pub use message::
  {
  code_stored,
  encode,
  free_text_ok,
  group_count_ok,
  group_message_ok,
  history_day,
  history_since,
  history_stamp,
  history_window,
  server_owned,
  notify_type,
  parse,
  parse_fanout,
  CommandReply,
  HistoryRecord,
  Message,
  PushRegistration,
  GROUP_MESSAGE_MAX,
  GROUPS_PER_VEHICLE,
  };
pub use metrics::
  {
  default_wheels,
  code_for_metric,
  codes_for_metric,
  login_order,
  render,
  render_metrics,
  render_metrics_in,
  unpack,
  Section,
  Tyres,
  Unit,
  Unpacked,
  };
