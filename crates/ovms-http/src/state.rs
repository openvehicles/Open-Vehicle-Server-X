// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Services the HTTP handlers call. The reload hook is installed after the
//! server `Arc` exists, and it holds only a weak reference, so the server
//! can shut down.

use std::sync::
  {
  atomic::
    {
    AtomicU16,
    AtomicUsize,
    },
  Arc,
  Mutex,
  };

use ovms_auth::Auth;
use ovms_core::Core;
use ovms_store::
  {
  CoreStore,
  HistoryStore,
  };

use crate::gate::
  {
  HourGate,
  MinuteGate,
  };
use crate::mqtt_ws::MqttHand;
use crate::v1::V1Sessions;

type ReloadFn = dyn Fn() -> Result<(), String> + Send + Sync;

#[derive(Clone)]
pub struct ReloadHook
  {
  inner: Arc<Mutex<Option<Arc<ReloadFn>>>>,
  }

impl Default for ReloadHook
  {
  /// A hook with nothing installed.
  fn default() -> Self
    {
    Self::new()
    }
  }

impl ReloadHook
  {
  /// A hook with nothing installed; `call` refuses until `install`.
  pub fn new() -> Self
    {
    Self
      {
      inner: Arc::new(Mutex::new(None)),
      }
    }

  /// Installs the server's `server.reload` closure (SPEC §12). A later
  /// call replaces the previous one.
  pub fn install<F>(&self, reload: F)
  where
    F: Fn() -> Result<(), String> + Send + Sync + 'static,
    {
    if let Ok(mut guard) = self.inner.lock()
      {
      *guard = Some(Arc::new(reload));
      }
    }

  /// Runs the installed reload closure; an error when nothing is
  /// installed yet.
  pub fn call(&self) -> Result<(), String>
    {
    let hooked = self.inner.lock().ok().and_then(|guard| guard.clone());
    match hooked
      {
      Some(hooked) => hooked(),
      None => Err("reload refused: not ready".to_string()),
      }
    }
  }

#[derive(Clone)]
pub struct HttpServices
  {
  pub kernel: Core,
  pub auth: Auth,
  pub store: CoreStore,
  pub history: HistoryStore,
  /// Outgoing mail for registration, password reset and the mail push channel.
  pub mail: ovms_mail::Mailer,
  /// The push workers. `None` until the server starts them; the handlers
  /// answer `unavailable` until then.
  pub push: ovms_push::PushHandle,
  /// SPEC §14: `limits.push_deliveries_per_minute`, per API key.
  pub push_gate: MinuteGate,
  /// SPEC §14: `limits.registration_per_hour`, per source address.
  pub registration_gate: HourGate,
  /// SPEC §14: `limits.password_reset_per_hour`, per account identifier.
  pub reset_gate: HourGate,
  /// SPEC §14: `limits.totp_per_minute`, per account.
  pub totp_gate: MinuteGate,
  /// SPEC §14: `vehicle.notify.send`, per vehicle per minute.
  pub notify_gate: MinuteGate,
  /// Review S4: ceremony starts per source address. The budget follows the
  /// per-address login limit (SPEC §14 names none for these starts).
  pub ceremony_gate: MinuteGate,
  /// SPEC §25 decision 21: `vehicle.push.resend` is 3 per hour per target,
  /// keyed on the vehicle and the address (stage 5 SEC0-3). The same gate
  /// holds the per-user confirmation budget, keyed `confirm:<username>`, so
  /// `vehicle.push.create`, the resend and the MP/MQTT path spend one hour
  /// without a field of its own (stage 5 SEC0-3).
  pub push_resend_gate: HourGate,
  /// SPEC §33.1: `limits.push_registrations_per_minute_per_user`, per user.
  pub push_register_gate: MinuteGate,
  pub reload: ReloadHook,
  pub version: String,
  pub boot: String,
  pub started_at: i64,
  pub mp: Arc<AtomicUsize>,
  pub mqtt: Arc<AtomicUsize>,
  pub http: Arc<AtomicUsize>,
  pub ws: Arc<AtomicUsize>,
  pub mqtt_hand: MqttHand,
  pub ws_board: crate::board::WsBoard,
  /// Ports the MQTT listeners actually bound (0 when that listener is off).
  /// Listeners bind once at start, so `server.get` reads them as set.
  pub mqtt_port: Arc<AtomicU16>,
  pub mqtt_tls_port: Arc<AtomicU16>,
  /// The v1 cookie store, shared by both routers so a cookie set on HTTP
  /// resumes on HTTPS, and reachable from the disable path (review 3, S1, S5).
  pub v1_sessions: V1Sessions,
  }
