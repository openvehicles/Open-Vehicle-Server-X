// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Command router. SPEC §6 "Commands" and §7.4.
//!
//! MP uplinks take one command at a time. Eight more wait, in order.
//! Codes 1 and 3 stay at the head until the last line (`now >= max - 1`),
//! matching Perl `ApiV2.pm:1109-1117` and D §4.1. An error result on those
//! codes removes the head (`ApiV2.pm:1112-1117` keeps it; SPEC does not).
//! MQTT uplinks carry ids and run up to eight in parallel.
//! A pending command survives an uplink drop and expires at its deadline.

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use governor::clock::Clock;
use governor::middleware::NoOpMiddleware;
use governor::state::
  {
  InMemoryState,
  NotKeyed,
  };
use governor::
  {
  Quota,
  RateLimiter,
  };
use parking_lot::Mutex;
use tokio::sync::oneshot;

use ovms_store::
  {
  unix_ms,
  AuditRecord,
  CoreStore,
  NewAudit,
  NewModuleSummary,
  };

use crate::access::AccessLog;
use crate::access::AccessActor;
use crate::client_ref::ClientRefs;
use crate::error::CoreError;
use crate::limits::CoreLimits;
use crate::model::
  {
  CommandDone,
  CommandState,
  Interface,
  Principal,
  UplinkKind,
  };
use crate::translate::
  {
  completes_itself,
  mqtt_wire,
  MqttWire,
  };
use crate::registry::
  {
  Access,
  AccessMode,
  Registry,
  };
use crate::text::
  {
  escape_peer_text,
  redact_command,
  redact_command_params,
  redact_command_text,
  };

const MP_WAITING: usize = 8;
const MQTT_PARALLEL: usize = 8;
const RATE_KEYS: usize = 65_536;
/// A bucket untouched for this long holds no live state, so it can leave
/// without resetting anyone else's window.
const RATE_STALE: Duration = Duration::from_secs(120);

/// One module uplink of a vehicle. The router calls it to hand a command to
/// the MP session or the MQTT module link.
pub trait ModuleUplink: Send + Sync
  {
  /// Deliver one outbound command.
  fn deliver(&self, command: &Outbound);
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outbound
  {
  pub id: uuid::Uuid,
  pub vehicle_id: String,
  pub body: CommandBody,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandBody
  {
  Text(String),
  Code
    {
    code: u32,
    params: String,
    },
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest
  {
  pub username: String,
  pub vehicle_id: String,
  pub principal: Principal,
  pub interface: Interface,
  pub body: CommandBody,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReply
  {
  pub id: Option<uuid::Uuid>,
  pub code: u32,
  pub result: u8,
  pub output: String,
  /// `(now, max)` for the multi-line codes 1 and 3.
  pub line: Option<(u32, u32)>,
  }

pub struct CommandTicket
  {
  pub id: uuid::Uuid,
  pub done: oneshot::Receiver<CommandDone>,
  }

#[derive(Clone, PartialEq, Eq)]
pub enum SubmitResult
  {
  Queued(uuid::Uuid),
  /// The command was finished in the router. Nothing is waiting on the module.
  Answered(CommandDone),
  Offline,
  QueueFull,
  RateLimited,
  Rejected,
  }

/// An app publish of `client/<cid>/command/<id>`. The payload is console text.
pub struct AppCommand
  {
  pub username: String,
  pub vehicle_id: String,
  pub principal: Principal,
  pub cid: String,
  pub correlation: String,
  pub text: String,
  }

pub enum AppGate
  {
  /// The slot is open. Dropping the receiver cancels the expiry sleep.
  Mqtt(oneshot::Receiver<()>),
  Mp,
  Offline,
  QueueFull,
  RateLimited,
  Rejected,
  Duplicate,
  }

struct AppSlot
  {
  row: Option<i64>,
  output: Option<String>,
  command_id: Option<uuid::Uuid>,
  cancel: Option<oneshot::Sender<()>>,
  }

/// What an MP `c` line did. A mismatch or a late line is [`ReplyFate::Dropped`].
pub enum ReplyFate
  {
  Dropped,
  Held
    {
    id: uuid::Uuid,
    },
  Done(Box<Finished>),
  }

/// A module summary the router captured from a completed command (SPEC §8.6).
/// The caller stores it; the router does not write the store itself, so a
/// test can prove the capture without a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedSummary
  {
  pub vehicle_id: String,
  /// `mp` or `mqtt`: the module's uplink when the command was sent.
  pub source: &'static str,
  /// The requester, as the command carried it.
  pub username: String,
  /// The requester's interface, for example `http-v2`, `mp` or `ticket`.
  pub interface: String,
  pub output: String,
  }

pub struct Finished
  {
  pub done: CommandDone,
  pub audit: NewAudit,
  /// A module summary this command captured, when it captured one (SPEC
  /// §8.6). The caller stores it; the router does not write the store.
  pub summary: Option<CapturedSummary>,
  /// The waiter, held back until the caller has stored a captured summary.
  /// [`Finished::release`] tells it; dropping the value tells it the command
  /// ended without a stored summary.
  ticket: Option<oneshot::Sender<CommandDone>>,
  }

impl Finished
  {
  /// Tell the waiter the command is done. Called after a captured summary is
  /// stored, so the waiter finds the row (SPEC §26.13).
  pub fn release(&mut self)
    {
    if let Some(ticket) = self.ticket.take()
      {
      let _ = ticket.send(self.done.clone());
      }
    }
  }

struct Pending
  {
  id: uuid::Uuid,
  request: CommandRequest,
  timeout: Duration,
  deadline: tokio::time::Instant,
  /// The clock starts when the command is delivered, not while it waits.
  armed: bool,
  output: String,
  ticket: oneshot::Sender<CommandDone>,
  /// The module's uplink when the command was delivered. `None` until then,
  /// and for a command that never reached a module.
  uplink: UplinkKind,
  }

struct Lane
  {
  kind: UplinkKind,
  mp: Option<Arc<dyn ModuleUplink>>,
  mqtt_link: Option<Arc<dyn ModuleUplink>>,
  head: Option<Pending>,
  waiting: VecDeque<Pending>,
  mqtt: Vec<Pending>,
  }

type Direct = RateLimiter<NotKeyed, InMemoryState, TokioClock, NoOpMiddleware<Duration>>;

/// A bucket plus when it was last charged, so a full map can drop buckets
/// whose window has expired without resetting the ones still counting.
struct Bucket
  {
  limiter: Direct,
  used: Duration,
  }

struct Rates
  {
  clock: TokioClock,
  vehicle_rate: u32,
  principal_rate: u32,
  vehicles: HashMap<String, Bucket>,
  principals: HashMap<String, Bucket>,
  }

#[derive(Clone, Copy)]
struct TokioClock
  {
  origin: tokio::time::Instant,
  }

impl Clock for TokioClock
  {
  type Instant = Duration;

  /// Milliseconds since the router was built, so the governor buckets read
  /// one monotonic clock.
  fn now(&self) -> Duration
    {
    tokio::time::Instant::now().saturating_duration_since(self.origin)
    }
  }

/// A command the HTTP API can list. Text and parameters are already redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandView
  {
  pub id: uuid::Uuid,
  pub username: String,
  pub vehicle_id: String,
  pub interface: String,
  pub text: Option<String>,
  pub code: Option<u32>,
  pub params: Option<String>,
  pub state: CommandState,
  pub result: Option<u8>,
  pub output: String,
  pub created_at: i64,
  pub updated_at: i64,
  }

pub struct CommandRouter
  {
  store: CoreStore,
  registry: Registry,
  limits: Arc<arc_swap::ArcSwap<CoreLimits>>,
  /// SPEC §8.4 "Access log": a command by a non-owner writes one `command`
  /// row, redacted as `command_audit`.
  access: Arc<AccessLog>,
  lanes: Mutex<HashMap<String, Lane>>,
  rates: Mutex<Rates>,
  /// Completed and pending views, one ring per vehicle. A pending view is not evicted.
  log: Mutex<HashMap<String, VecDeque<CommandView>>>,
  /// App commands the MQTT module answers itself, keyed by vehicle, client id, correlation.
  app_slots: Mutex<HashMap<(String, String, String), AppSlot>>,
  /// Last WARN for a principal whose refusals are past the rate limit.
  refusal_warn: Mutex<HashMap<String, tokio::time::Instant>>,
  /// Safe command retry references, beside the router (SPEC §33.4).
  client_refs: ClientRefs,
  }

impl CommandRouter
  {
  /// Build over a store, registry, live limits and access log.
  pub fn new(store: CoreStore, registry: Registry, limits: Arc<arc_swap::ArcSwap<CoreLimits>>, access: Arc<AccessLog>) -> Self
    {
    let limits_now = limits.load();
    Self
      {
      store,
      registry,
      limits,
      access,
      lanes: Mutex::new(HashMap::new()),
      rates: Mutex::new(Rates
        {
        clock: TokioClock
          {
          origin: tokio::time::Instant::now(),
          },
        vehicle_rate: limits_now.commands_per_minute_per_vehicle,
        principal_rate: limits_now.commands_per_minute_per_principal,
        vehicles: HashMap::new(),
        principals: HashMap::new(),
        }),
      log: Mutex::new(HashMap::new()),
      app_slots: Mutex::new(HashMap::new()),
      refusal_warn: Mutex::new(HashMap::new()),
      client_refs: ClientRefs::default(),
      }
    }

  /// The module uplink came or went: store it on the lane, follow the lane
  /// kind, and hand out anything now deliverable.
  pub fn attach_module(&self, vehicle_id: &str, kind: UplinkKind, uplink: Arc<dyn ModuleUplink>)
    {
    let mut lanes = self.lanes.lock();
    let lane = lanes.entry(vehicle_id.to_string()).or_insert_with(Lane::new);
    match kind
      {
      UplinkKind::Mp => lane.mp = Some(uplink),
      UplinkKind::Mqtt => lane.mqtt_link = Some(uplink),
      UplinkKind::None => {}
      }
    lane.kind = lane_kind(lane);
    let deliver = next_delivery(lane);
    drop(lanes);
    for (uplink, outbound) in deliver
      {
      uplink.deliver(&outbound);
      }
    }

  /// The module uplink of one kind dropped; the lane may change kind and the
  /// waiting MP commands may move onto a remaining MQTT link.
  pub fn detach_module(&self, vehicle_id: &str, kind: UplinkKind)
    {
    let mut lanes = self.lanes.lock();
    let Some(lane) = lanes.get_mut(vehicle_id)
    else
      {
      return;
      };
    match kind
      {
      UplinkKind::Mp => lane.mp = None,
      UplinkKind::Mqtt => lane.mqtt_link = None,
      UplinkKind::None => {}
      }
    lane.kind = lane_kind(lane);
    let deliver = next_delivery(lane);
    drop(lanes);
    for (uplink, outbound) in deliver
      {
      uplink.deliver(&outbound);
      }
    }

  /// SPEC §6: access check, both command rate limits, and the lane
  /// admission. The caller gets the ticket for a queued command; a
  /// delivered command is sent to the module uplink here.
  pub async fn submit(&self, request: CommandRequest) -> Result<(SubmitResult, Option<CommandTicket>), CoreError>
    {
    if self.registry.access(&request.principal, &request.vehicle_id, AccessMode::Command).is_err()
      {
      self.keep_refused(&request, "forbidden").await?;
      return Ok((SubmitResult::Rejected, None));
      }
    if !self.permit(&request)
      {
      self.keep_refused(&request, "rate limited").await?;
      return Ok((SubmitResult::RateLimited, None));
      }
    let timeout = self.limits.load().command_timeout;
    let open = self.app_open(&request.vehicle_id);
    // `access_note` needs the request after `admit` has taken it, so the
    // router keeps its own copy (one small clone per accepted command).
    let admitted = admit(&mut self.lanes.lock(), request.clone(), timeout, open);
    match admitted
      {
      Admit::Audit
        {
        audit,
        result,
        view,
        send,
        } =>
        {
        self.remember(view);
        self.record(&audit).await?;
        // SPEC §8.4 "Commands": a command a non-owner sent writes one
        // `command` row, redacted as `command_audit`. Only a command that
        // was actually sent is logged, not a refusal.
        let sent = matches!(result, SubmitResult::Answered(_));
        self.access_note(&request, sent, audit.command_id.clone()).await;
        if let Some((uplink, outbound)) = send
          {
          uplink.deliver(&outbound);
          }
        Ok((result, None))
        }
      Admit::Queued
        {
        id,
        done,
        send,
        view,
        } =>
        {
        self.remember(view);
        self.access_note(&request, true, Some(id.to_string())).await;
        if let Some((uplink, outbound)) = send
          {
          uplink.deliver(&outbound);
          }
        Ok((SubmitResult::Queued(id), Some(CommandTicket
          {
          id,
          done,
          })))
        }
      }
    }

  /// One command view by id, from the in-memory log.
  pub fn command(&self, id: uuid::Uuid) -> Option<CommandView>
    {
    self.log.lock().values().find_map(|items| items.iter().find(|item| item.id == id).cloned())
    }

  /// The safe command retry references (SPEC §33.4).
  pub fn client_refs(&self) -> &ClientRefs
    {
    &self.client_refs
    }

  /// Every in-memory view of one vehicle, newest last (SPEC §26.13).
  pub fn commands_for(&self, vehicle_id: &str) -> Vec<CommandView>
    {
    self.log.lock().iter().filter(|(key, _)| key.eq_ignore_ascii_case(vehicle_id)).flat_map(|(_, items)| items.iter().cloned()).collect()
    }

  /// In-memory rows win over the audit so a pending command keeps its live state.
  /// The audit is what remains after a restart (SPEC §10, 90 days).
  pub async fn listed(&self, vehicle_id: &str) -> Result<Vec<CommandView>, CoreError>
    {
    self.listed_since(vehicle_id, None).await
    }

  /// As [`Self::listed`], with the D2 floor (SPEC §7.5, §30 D2): `since` is
  /// the current vehicle row's `created_at`, and both the audit rows and the
  /// in-memory views created before it are dropped. `None` keeps everything,
  /// which is what an admin audit read asks for. The floor is applied here,
  /// not in the store-only `list_audit`, so the admin audit still sees the
  /// earlier owner's rows.
  pub async fn listed_since(&self, vehicle_id: &str, since: Option<i64>) -> Result<Vec<CommandView>, CoreError>
    {
    let rows = self.store.list_audit_since(vehicle_id, since).await?;
    let mut by_id = HashMap::new();
    for row in rows
      {
      if let Some(view) = view_from_audit(&row)
        {
        by_id.insert(view.id, view);
        }
      }
    for view in self.commands_for(vehicle_id)
      {
      if since.is_some_and(|since| view.created_at < since)
        {
        continue;
        }
      by_id.insert(view.id, view);
      }
    let mut views: Vec<CommandView> = by_id.into_values().collect();
    views.sort_by(|left, right| right.created_at.cmp(&left.created_at).then(right.id.cmp(&left.id)));
    Ok(views)
    }

  /// One command by id, in-memory log then audit.
  pub async fn load(&self, id: uuid::Uuid) -> Result<Option<CommandView>, CoreError>
    {
    self.load_since(id, None).await
    }

  /// As [`Self::load`], with the D2 floor: a command created before `since`
  /// answers `None` from the live log and from the audit.
  pub async fn load_since(&self, id: uuid::Uuid, since: Option<i64>) -> Result<Option<CommandView>, CoreError>
    {
    if let Some(view) = self.command(id)
      {
      if since.is_some_and(|since| view.created_at < since)
        {
        return Ok(None);
        }
      return Ok(Some(view));
      }
    let row = self.store.audit_by_command_since(&id.to_string(), since).await?;
    Ok(row.as_ref().and_then(view_from_audit))
    }

  /// A refusal counts against the principal's command rate. An unregistered
  /// vehicle name writes no audit row. Past the rate, one WARN per minute
  /// and no further audit row (SPEC §7.4, §13).
  async fn keep_refused(&self, request: &CommandRequest, output: &str) -> Result<(), CoreError>
    {
    let registered = self.registry.vehicle(&request.vehicle_id).is_some();
    let charged = if registered
      {
      self.permit(request)
      }
    else
      {
      self.charge_principal(&request.principal.rate_key())
      };
    if !charged
      {
      self.warn_refusal(&request.principal.rate_key());
      return Ok(());
      }
    if !registered
      {
      return Ok(());
      }
    let (audit, view) = refused(request, output);
    self.remember(view);
    self.record(&audit).await?;
    Ok(())
    }

  /// The principal's rate bucket: `true` when the charge was taken.
  pub fn charge_principal(&self, rate_key: &str) -> bool
    {
    let limits = self.limits.load();
    let mut rates = self.rates.lock();
    if rates.principal_rate != limits.commands_per_minute_per_principal
      {
      rates.principals.clear();
      rates.principal_rate = limits.commands_per_minute_per_principal;
      }
    let clock = rates.clock;
    let principal_rate = rates.principal_rate;
    allow(&mut rates.principals, rate_key, principal_rate, clock)
    }

  /// One WARN per principal per minute (SPEC §13); the map is bounded.
  fn warn_refusal(&self, rate_key: &str)
    {
    let now = tokio::time::Instant::now();
    let mut seen = self.refusal_warn.lock();
    if seen.get(rate_key).is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(60))
      {
      return;
      }
    if seen.len() >= 256 && !seen.contains_key(rate_key)
      {
      seen.clear();
      }
    seen.insert(rate_key.to_string(), now);
    drop(seen);
    tracing::warn!(target: "core", "command refused");
    }

  /// The head this MP reply would complete, without taking it.
  /// The session forwards the raw line before [`Self::reply`] signals the waiter,
  /// so the waiter sees the line and does not also send a synthesized one
  /// (`ApiV2.pm:1104-1128` transmits each `c` line once).
  pub fn mp_head_match(&self, vehicle_id: &str, code: u32) -> Option<uuid::Uuid>
    {
    let lanes = self.lanes.lock();
    let head = lanes.get(vehicle_id)?.head.as_ref()?;
    let head_code = body_code(&head.request.body);
    if code != 0 && code != head_code
      {
      return None;
      }
    Some(head.id)
    }

  /// The head command's id, whatever its code (the HTTP layer matches replies to it).
  pub fn head_id(&self, vehicle_id: &str) -> Option<uuid::Uuid>
    {
    let lanes = self.lanes.lock();
    lanes.get(vehicle_id).and_then(|lane| lane.head.as_ref().map(|head| head.id))
    }

  /// Completes the command the reply names. The summary a completed command
  /// captured rides on the result; the caller stores it before it tells the
  /// waiter, so a caller that reads the stored summary as soon as the command
  /// completes finds it (SPEC §8.6, §26.13). The lane lock stays inside this
  /// function: an `.await` here would hold it across a yield and make the
  /// future `!Send`, which the module uplinks spawn.
  pub fn reply(&self, vehicle_id: &str, reply: CommandReply) -> ReplyFate
    {
    let mut lanes = self.lanes.lock();
    // The lane is keyed by the id the command was submitted with, which the
    // HTTP paths lower-case. A reply arrives with the vehicle's stored id,
    // which keeps its case, so the lookup is case-insensitive like the other
    // lane lookups.
    let key = lanes.keys().find(|key| key.eq_ignore_ascii_case(vehicle_id)).cloned();
    let Some(lane) = key.as_deref().and_then(|key| lanes.get_mut(key))
    else
      {
      tracing::debug!(target: "core", "command reply dropped");
      return ReplyFate::Dropped;
      };
    if let Some(id) = reply.id
      {
      let Some(index) = lane.mqtt.iter().position(|item| item.id == id)
      else
        {
        tracing::debug!(target: "core", "command reply dropped");
        return ReplyFate::Dropped;
        };
      let mut pending = lane.mqtt.remove(index);
      let result = module_result(&pending.request.body, &reply.output);
      let mut reply = reply;
      reply.result = result;
      push_output(&mut pending.output, &reply.output);
      drop(lanes);
      let finished = finish(pending, &reply);
      self.note(&finished.done);
      return ReplyFate::Done(Box::new(finished));
      }
    let Some(head) = lane.head.as_ref()
    else
      {
      tracing::debug!(target: "core", "command reply dropped");
      return ReplyFate::Dropped;
      };
    let head_code = body_code(&head.request.body);
    if reply.code != 0 && reply.code != head_code
      {
      tracing::debug!(target: "core", "command reply dropped");
      return ReplyFate::Dropped;
      }
    let head_id = head.id;
    let text = numbered(&reply);
    if hold_head(&reply)
      {
      let head = lane.head.as_mut().expect("head");
      push_output(&mut head.output, &text);
      return ReplyFate::Held
        {
        id: head_id,
        };
      }
    let mut pending = lane.head.take().expect("head");
    push_output(&mut pending.output, &text);
    let finished = finish(pending, &reply);
    let deliver = next_delivery(lane);
    drop(lanes);
    self.note(&finished.done);
    for (uplink, outbound) in deliver
      {
      uplink.deliver(&outbound);
      }
    ReplyFate::Done(Box::new(finished))
    }

  /// Expire every armed command past its deadline, then hand out whatever
  /// the freed head slots make deliverable. Returns the finished commands.
  pub fn expire(&self) -> Vec<Finished>
    {
    let now = tokio::time::Instant::now();
    let mut lanes = self.lanes.lock();
    let mut done = Vec::new();
    let mut deliver = Vec::new();
    for lane in lanes.values_mut()
      {
      if let Some(head) = lane.head.take()
        {
        if head.armed && head.deadline <= now
          {
          done.push(expire_one(head));
          }
        else
          {
          lane.head = Some(head);
          }
        }
      let mut waiting = VecDeque::new();
      while let Some(item) = lane.waiting.pop_front()
        {
        if item.armed && item.deadline <= now
          {
          done.push(expire_one(item));
          }
        else
          {
          waiting.push_back(item);
          }
        }
      lane.waiting = waiting;
      let mut mqtt = Vec::new();
      for item in lane.mqtt.drain(..)
        {
        if item.armed && item.deadline <= now
          {
          done.push(expire_one(item));
          }
        else
          {
          mqtt.push(item);
          }
        }
      lane.mqtt = mqtt;
      deliver.extend(next_delivery(lane));
      }
    drop(lanes);
    for item in &done
      {
      self.note(&item.done);
      }
    for (uplink, outbound) in deliver
      {
      uplink.deliver(&outbound);
      }
    done
    }

  /// Fail every pending and queued command for this vehicle. The lane is removed.
  pub fn fail_vehicle(&self, vehicle_id: &str) -> Vec<Finished>
    {
    let mut lanes = self.lanes.lock();
    let keys: Vec<String> = lanes.keys().filter(|key| key.eq_ignore_ascii_case(vehicle_id)).cloned().collect();
    let mut done = Vec::new();
    for key in keys
      {
      let Some(mut lane) = lanes.remove(&key)
      else
        {
        continue;
        };
      if let Some(head) = lane.head.take()
        {
        done.push(deleted(head));
        }
      while let Some(item) = lane.waiting.pop_front()
        {
        done.push(deleted(item));
        }
      for item in lane.mqtt.drain(..)
        {
        done.push(deleted(item));
        }
      }
    drop(lanes);
    for item in &done
      {
      self.note(&item.done);
      }
    done
    }

  /// Write one audit row. The caller does the caching and the waiter release.
  pub async fn record(&self, audit: &NewAudit) -> Result<(), CoreError>
    {
    // SPEC §16: anybody can send commands to the demo car, all day long, and a
    // row is kept for 90 days. They are in the log, and not in the audit.
    if self.limits.load().demo_commands_per_minute > 0 && is_demo(&audit.vehicle_id)
      {
      return Ok(());
      }
    self.store.append_audit(audit).await?;
    Ok(())
    }

  /// SPEC §8.4 "Commands": one `command` access-log row when the requester
  /// is not the vehicle's owner. The detail is the command as typed,
  /// redacted with the same functions `command_audit` uses, and the row
  /// carries the command id so `vehicle.command.get` can read it back.
  async fn access_note(&self, request: &CommandRequest, sent: bool, command_id: Option<String>)
    {
    if !sent
      {
      return;
      }
    let Some(vehicle) = self.registry.vehicle(&request.vehicle_id)
      else
        {
        return;
        };
    if request.username.eq_ignore_ascii_case(&vehicle.owner_username)
      {
      return;
      }
    // The row names how the actor reached the vehicle: as a grantee, or as
    // an admin on another user's vehicle. Anything else is not logged.
    let (kind, grant_id) = match self.registry.vehicle_access(&request.principal, &request.vehicle_id, unix_ms())
      {
      Access::Grant(grant) => ("grant", Some(grant.id)),
      Access::Admin => ("admin", None),
      _ => return,
      };
    let actor = AccessActor
      {
      id: self.registry.user(&request.username).map(|user| user.id),
      name: request.username.clone(),
      kind,
      grant_id,
      };
    self.access.record_event(&vehicle.vehicle_id, &actor, "command", unix_ms(), &command_detail(&request.body), command_id.as_deref()).await;
    }

  /// Both rate buckets at once (vehicle and principal), as [`Self::permit`]
  /// charges them.
  pub fn charge(&self, vehicle_id: &str, rate_key: &str) -> bool
    {
    let limits = self.limits.load();
    let mut rates = self.rates.lock();
    if rates.vehicle_rate != limits.commands_per_minute_per_vehicle
      {
      rates.vehicles.clear();
      rates.vehicle_rate = limits.commands_per_minute_per_vehicle;
      }
    if rates.principal_rate != limits.commands_per_minute_per_principal
      {
      rates.principals.clear();
      rates.principal_rate = limits.commands_per_minute_per_principal;
      }
    let clock = rates.clock;
    let vehicle_rate = rates.vehicle_rate;
    let principal_rate = rates.principal_rate;
    // SPEC §16: every app user of the demo car is the principal `vehicle:DEMO`.
    // One bucket for all of them would let one user lock out the others, so
    // each address has a charge of its own (`demo_source`).
    // The rate is part of the key: a reload of it starts a new bucket.
    if limits.demo_commands_per_minute > 0 && is_demo(vehicle_id)
      {
      let rate = limits.demo_commands_per_minute;
      let shared = rate_key.eq_ignore_ascii_case("vehicle:DEMO");
      return allow(&mut rates.vehicles, &format!("DEMO/{rate}"), rate, clock)
        && (shared || allow(&mut rates.principals, rate_key, principal_rate, clock));
      }
    let vehicle_ok = allow(&mut rates.vehicles, vehicle_id, vehicle_rate, clock);
    let principal_ok = allow(&mut rates.principals, rate_key, principal_rate, clock);
    vehicle_ok && principal_ok
    }

  /// SPEC §16: the apps of one address on the running demo car take twice
  /// the principal's charge, because phones and tablets of one home share
  /// it. `true` for every other vehicle.
  pub fn demo_source(&self, vehicle_id: &str, source: &str) -> bool
    {
    let limits = self.limits.load();
    if limits.demo_commands_per_minute == 0 || !is_demo(vehicle_id)
      {
      return true;
      }
    let rate = limits.commands_per_minute_per_principal.saturating_mul(2);
    let mut rates = self.rates.lock();
    let clock = rates.clock;
    allow(&mut rates.principals, &format!("demo/{rate}/{source}"), rate, clock)
    }

  /// The submit-side charge: both limits, on one call.
  fn permit(&self, request: &CommandRequest) -> bool
    {
    self.charge(&request.vehicle_id, &request.principal.rate_key())
    }

  /// The app slots this vehicle has open, against the MQTT parallel cap.
  fn app_open(&self, vehicle: &str) -> usize
    {
    self.app_slots.lock().keys().filter(|(id, _, _)| id == vehicle).count()
    }

  /// Which uplink the vehicle's lane currently serves (`None` when no module).
  pub fn uplink_of(&self, vehicle: &str) -> UplinkKind
    {
    self.lanes.lock().get(vehicle).map(|lane| lane.kind).unwrap_or(UplinkKind::None)
    }

  /// Access, rate and the parallel cap for an app command, before the publish is forwarded.
  /// SPEC §6 and §14: a command counts against both command rate limits, including one
  /// the MQTT module answers directly.
  pub fn gate_app(&self, principal: &Principal, vehicle: &str, cid: &str, correlation: &str) -> AppGate
    {
    if self.registry.access(principal, vehicle, AccessMode::Command).is_err()
      {
      return AppGate::Rejected;
      }
    let kind = self.uplink_of(vehicle);
    if kind == UplinkKind::Mp
      {
      return AppGate::Mp;
      }
    if !self.charge(vehicle, &principal.rate_key())
      {
      return AppGate::RateLimited;
      }
    if kind == UplinkKind::None
      {
      return AppGate::Offline;
      }
    match self.try_reserve_app(vehicle, cid, correlation)
      {
      Reserve::Ready(cancel) => AppGate::Mqtt(cancel),
      Reserve::Duplicate => AppGate::Duplicate,
      Reserve::Full => AppGate::QueueFull,
      }
    }

  /// The refusal path of an app command: access and rate already failed, so
  /// this only writes the audit and the WARN.
  pub async fn note_refused(&self, request: &CommandRequest, output: &str) -> Result<(), CoreError>
    {
    self.keep_refused(request, output).await
    }

  /// The command was already charged. Write the refusal audit without taking another slot.
  pub async fn audit_refusal(&self, request: &CommandRequest, output: &str) -> Result<(), CoreError>
    {
    if self.registry.vehicle(&request.vehicle_id).is_none()
      {
      return Ok(());
      }
    let (audit, view) = refused(request, output);
    self.remember(view);
    self.record(&audit).await?;
    Ok(())
    }

  /// The charge already failed. One warning per minute, no second charge and no audit row.
  pub fn note_limited(&self, rate_key: &str)
    {
    self.warn_refusal(rate_key);
    }

  /// The slot was reserved by [`Self::gate_app`]. Write the audit row.
  pub async fn audit_reserved_app(&self, command: &AppCommand) -> Result<(), CoreError>
    {
    let request = CommandRequest
      {
      username: command.username.clone(),
      vehicle_id: command.vehicle_id.clone(),
      principal: command.principal.clone(),
      interface: Interface::Mqtt,
      body: CommandBody::Text(command.text.clone()),
      };
    let (audit, view) = open_audit(&request);
    let id = view.id;
    self.remember(view);
    self.stamp_app(&command.vehicle_id, &command.cid, &command.correlation, id);
    let row = self.store.append_audit(&audit).await?;
    self.note_app_row(&request.vehicle_id, &command.cid, &command.correlation, row.id).await?;
    Ok(())
    }

  /// Reserve one of the eight parallel MQTT slots for an app command the module answers.
  /// An id that is already open is refused. The returned receiver completes when the slot closes.
  fn try_reserve_app(&self, vehicle: &str, cid: &str, correlation: &str) -> Reserve
    {
    let key = (vehicle.to_string(), cid.to_string(), correlation.to_string());
    let lanes = self.lanes.lock();
    let inflight = lanes.get(vehicle).map(|lane| lane.mqtt.len()).unwrap_or(0);
    drop(lanes);
    let mut slots = self.app_slots.lock();
    if slots.contains_key(&key)
      {
      return Reserve::Duplicate;
      }
    let open = slots.keys().filter(|(id, _, _)| id == vehicle).count();
    if inflight + open >= MQTT_PARALLEL
      {
      return Reserve::Full;
      }
    let (tx, rx) = oneshot::channel();
    slots.insert(key, AppSlot
      {
      row: None,
      output: None,
      command_id: None,
      cancel: Some(tx),
      });
    Reserve::Ready(rx)
    }

  /// Drop the app slot. The expiry task calls it when the waiter went away.
  pub fn release_app(&self, vehicle: &str, cid: &str, correlation: &str)
    {
    if let Some(slot) = self.app_slots.lock().remove(&(vehicle.to_string(), cid.to_string(), correlation.to_string()))
      {
      let _ = slot.cancel;
      }
    }

  /// Drop an app slot that never received a module response and write `expired` on its audit row.
  pub async fn expire_unanswered_app(&self, vehicle: &str, cid: &str, correlation: &str) -> Result<bool, CoreError>
    {
    let key = (vehicle.to_string(), cid.to_string(), correlation.to_string());
    let (row, id) =
      {
      let mut slots = self.app_slots.lock();
      let ready = slots.get(&key).map(|slot| (slot.output.is_some(), slot.row, slot.command_id));
      let Some((answered, row, id)) = ready
      else
        {
        return Ok(false);
        };
      if answered
        {
        return Ok(false);
        }
      if let Some(slot) = slots.remove(&key)
        {
        let _ = slot.cancel;
        }
      (row, id)
      };
    if let Some(row) = row
      {
      self.store.set_audit_output(row, "expired", None).await?;
      }
    if let Some(id) = id
      {
      self.finish_view(id, CommandState::Expired, None, "expired");
      }
    Ok(true)
    }

  /// Result code for an MQTT module reply. Text stays 0. A code command whose
  /// text begins `Error:` is 1. Code 49 is also 1 when the output contains `ERROR`.
  pub fn mqtt_code_result(&self, vehicle: &str, id: uuid::Uuid, output: &str) -> u8
    {
    let lanes = self.lanes.lock();
    let Some(body) = lanes.get(vehicle).and_then(|lane| lane.mqtt.iter().find(|item| item.id == id)).map(|item| item.request.body.clone())
    else
      {
      return 0;
      };
    module_result(&body, output)
    }

  /// Stamp the command id on the app slot, so a module response can find the audit row.
  fn stamp_app(&self, vehicle: &str, cid: &str, correlation: &str, id: uuid::Uuid)
    {
    let key = (vehicle.to_string(), cid.to_string(), correlation.to_string());
    if let Some(slot) = self.app_slots.lock().get_mut(&key)
      {
      slot.command_id = Some(id);
      }
    }

  /// Move one in-memory view to its final state and tell the subscribers.
  fn finish_view(&self, id: uuid::Uuid, state: CommandState, result: Option<u8>, output: &str)
    {
    let Some(view) = self.command(id)
    else
      {
      return;
      };
    self.note(&CommandDone
      {
      id,
      username: view.username,
      vehicle_id: view.vehicle_id,
      state,
      result,
      output: output.to_string(),
      });
    }

  /// The module answered an app command: attach the audit row to the slot
  /// and flush any output that arrived before it.
  async fn note_app_row(&self, vehicle: &str, cid: &str, correlation: &str, row: i64) -> Result<(), CoreError>
    {
    let output =
      {
      let mut slots = self.app_slots.lock();
      let Some(slot) = slots.get_mut(&(vehicle.to_string(), cid.to_string(), correlation.to_string()))
      else
        {
        return Ok(());
        };
      slot.row = Some(row);
      let output = slot.output.clone();
      let id = slot.command_id;
      output.map(|output| (output, id))
      };
    if let Some((output, id)) = output
      {
      self.write_app_output(row, &output).await?;
      if let Some(id) = id
        {
        self.finish_view(id, CommandState::Completed, Some(0), &output);
        }
      self.release_app(vehicle, cid, correlation);
      }
    Ok(())
    }

  /// Store the module's output on the app-command audit row. An unknown id is ignored.
  pub async fn finish_app_output(&self, vehicle: &str, cid: &str, correlation: &str, output: &str) -> Result<bool, CoreError>
    {
    let key = (vehicle.to_string(), cid.to_string(), correlation.to_string());
    let row =
      {
      let mut slots = self.app_slots.lock();
      let ready = slots.get(&key).and_then(|slot| slot.row.map(|row| (row, slot.command_id)));
      if slots.get(&key).is_none()
        {
        return Ok(false);
        }
      if let Some((row, id)) = ready
        {
        if let Some(slot) = slots.remove(&key)
          {
          let _ = slot.cancel;
          }
        Some((row, id))
        }
      else
        {
        slots.get_mut(&key).expect("slot").output = Some(output.to_string());
        None
        }
      };
    if let Some((row, id)) = row
      {
      self.write_app_output(row, output).await?;
      if let Some(id) = id
        {
        self.finish_view(id, CommandState::Completed, Some(0), output);
        }
      }
    Ok(true)
    }

  /// Set the output on the app-command audit row, result `0`.
  async fn write_app_output(&self, row: i64, output: &str) -> Result<(), CoreError>
    {
    self.store.set_audit_output(row, &limit_output(output), Some(0)).await?;
    Ok(())
    }
  }

enum Admit
  {
  Audit
    {
    audit: Box<NewAudit>,
    result: SubmitResult,
    view: CommandView,
    send: Option<(Arc<dyn ModuleUplink>, Outbound)>,
    },
  Queued
    {
    id: uuid::Uuid,
    done: oneshot::Receiver<CommandDone>,
    send: Option<(Arc<dyn ModuleUplink>, Outbound)>,
    view: CommandView,
    },
  }

/// The lane admission: offline, unusable, full, answered-now, or queued.
/// Pure (no awaits, no router state), so it runs under the lane lock.
fn admit(lanes: &mut HashMap<String, Lane>, request: CommandRequest, timeout: Duration, app_open: usize) -> Admit
  {
  let lane = lanes.entry(request.vehicle_id.clone()).or_insert_with(Lane::new);
  if lane.kind == UplinkKind::None || current_uplink(lane).is_none()
    {
    let (audit, view) = refused(&request, "offline");
    return Admit::Audit
      {
      audit: Box::new(audit),
      result: SubmitResult::Offline,
      view,
      send: None,
      };
    }
  if unusable(&request.body)
    {
    return settled_admit(&request, 1, "", None);
    }
  if lane.kind == UplinkKind::Mp && (lane.head.is_some() || !lane.waiting.is_empty()) && lane.waiting.len() >= MP_WAITING
    {
    let (audit, view) = refused(&request, "queue full");
    return Admit::Audit
      {
      audit: Box::new(audit),
      result: SubmitResult::QueueFull,
      view,
      send: None,
      };
    }
  if lane.kind == UplinkKind::Mqtt && lane.mqtt.len() + app_open >= MQTT_PARALLEL
    {
    let (audit, view) = refused(&request, "queue full");
    return Admit::Audit
      {
      audit: Box::new(audit),
      result: SubmitResult::QueueFull,
      view,
      send: None,
      };
    }
  if lane.kind == UplinkKind::Mqtt
    {
    match mqtt_wire(&request.body)
      {
      MqttWire::Now
        {
        result,
        output,
        } => return settled_admit(&request, result, &output, None),
      MqttWire::Server => return settled_admit(&request, 1, "", None),
      MqttWire::SendThen(text) =>
        {
        let _ = text;
        let uplink = current_uplink(lane);
        let id = uuid::Uuid::now_v7();
        let outbound = Outbound
          {
          id,
          vehicle_id: request.vehicle_id.clone(),
          body: request.body.clone(),
          };
        return settled_admit(&request, 0, "", uplink.map(|uplink| (uplink, outbound)));
        }
      MqttWire::Send(_) => {}
      }
    }
  if completes_itself(&request.body)
    {
    let uplink = current_uplink(lane);
    let id = uuid::Uuid::now_v7();
    let outbound = Outbound
      {
      id,
      vehicle_id: request.vehicle_id.clone(),
      body: request.body.clone(),
      };
    return settled_admit(&request, 0, "", uplink.map(|uplink| (uplink, outbound)));
    }
  let id = uuid::Uuid::now_v7();
  let created = unix_ms();
  let view = command_view(&request, id, created);
  let (tx, rx) = oneshot::channel();
  let mut pending = Pending
    {
    id,
    request,
    timeout,
    deadline: tokio::time::Instant::now(),
    armed: false,
    output: String::new(),
    ticket: tx,
    uplink: UplinkKind::None,
    };
  let outbound = outbound_of(&pending);
  let send_now = match lane.kind
    {
    UplinkKind::Mp if lane.head.is_none() && lane.waiting.is_empty() =>
      {
      arm(&mut pending, UplinkKind::Mp);
      lane.head = Some(pending);
      true
      }
    UplinkKind::Mp =>
      {
      lane.waiting.push_back(pending);
      false
      }
    UplinkKind::Mqtt =>
      {
      arm(&mut pending, UplinkKind::Mqtt);
      lane.mqtt.push(pending);
      true
      }
    UplinkKind::None => false,
    };
  let uplink = current_uplink(lane);
  let send = if send_now
    {
    uplink.map(|uplink| (uplink, outbound))
    }
  else
    {
    None
    };
  Admit::Queued
    {
    id,
    done: rx,
    send,
    view,
    }
  }

const LOG_CAP: usize = 1024;

impl CommandRouter
  {
  /// Add a view to the vehicle's ring, evicting the oldest non-pending rows
  /// past the cap. A pending view is never evicted.
  fn remember(&self, view: CommandView)
    {
    let mut logs = self.log.lock();
    let log = logs.entry(view.vehicle_id.clone()).or_default();
    while log.len() >= LOG_CAP
      {
      let Some(index) = log.iter().position(|item| item.state != CommandState::Pending)
      else
        {
        if view.state != CommandState::Pending
          {
          return;
          }
        break;
        };
      log.remove(index);
      }
    log.push_back(view);
    }

  /// SPEC §8.6: a completed `module summary` command stores its output once,
  /// here, so every path that completes a command captures it and no path
  /// captures it twice. A store failure is logged and does not fail the
  /// command: the answer still reaches the requester.
  pub async fn store_summary(&self, captured: &CapturedSummary)
    {
    let keep = i64::try_from(self.limits.load().module_summaries_per_vehicle).unwrap_or(i64::MAX);
    let row = NewModuleSummary
      {
      vehicle_key: captured.vehicle_id.clone(),
      created_at: unix_ms(),
      source: captured.source.to_string(),
      username: Some(captured.username.clone()).filter(|name| !name.is_empty()),
      interface: Some(captured.interface.clone()).filter(|name| !name.is_empty()),
      output: limit_output(&summary_lines(&captured.output)),
      };
    if let Err(err) = self.store.insert_summary(&row, keep).await
      {
      tracing::error!(target: "core", "module summary not stored: {err}");
      }
    }

  /// Fold a finished command into the vehicle's ring view.
  fn note(&self, done: &CommandDone)
    {
    let mut logs = self.log.lock();
    let Some(log) = logs.get_mut(&done.vehicle_id)
    else
      {
      return;
      };
    let Some(item) = log.iter_mut().find(|item| item.id == done.id)
    else
      {
      return;
      };
    item.state = done.state;
    item.result = done.result;
    item.output = limit_output(&done.output);
    item.updated_at = unix_ms();
    }
  }

/// The pending view of a command, with the text and parameters redacted.
fn command_view(request: &CommandRequest, id: uuid::Uuid, at: i64) -> CommandView
  {
  let (text, code, params) = match &request.body
    {
    CommandBody::Text(text) => (Some(limit_chars(&redact_command_text(text))), None, None),
    CommandBody::Code
      {
      code,
      params,
      } => (None, Some(*code), Some(limit_chars(&redact_command_params(*code, params)))),
    };
  CommandView
    {
    id,
    username: request.username.clone(),
    vehicle_id: request.vehicle_id.clone(),
    interface: request.interface.as_str().to_string(),
    text,
    code,
    params,
    state: CommandState::Pending,
    result: None,
    output: String::new(),
    created_at: at,
    updated_at: at,
    }
  }

/// Take one charge from `key`'s bucket; `false` when the rate is exhausted
/// or `0`. A full map drops stale buckets, never clearing the live ones.
fn allow(map: &mut HashMap<String, Bucket>, key: &str, per_minute: u32, clock: TokioClock) -> bool
  {
  let Some(per_minute) = NonZeroU32::new(per_minute)
  else
    {
    return false;
    };
  let now = clock.now();
  if map.len() >= RATE_KEYS && !map.contains_key(key)
    {
    // Drop buckets whose window has expired. Clearing the whole map would
    // hand every principal a fresh minute, so a flood of keys reset the
    // limit for everyone else.
    map.retain(|_, bucket| now.saturating_sub(bucket.used) < RATE_STALE);
    }
  if map.len() >= RATE_KEYS && !map.contains_key(key)
    {
    tracing::warn!(target: "core", "command rate map is full; the new key is refused");
    return false;
    }
  let quota = Quota::per_minute(per_minute);
  let bucket = map.entry(key.to_string()).or_insert_with(|| Bucket
    {
    limiter: RateLimiter::direct_with_clock(quota, clock),
    used: now,
    });
  bucket.used = now;
  bucket.limiter.check().is_ok()
  }

/// A command was handed to a module: the expiry clock starts now.
fn arm(pending: &mut Pending, uplink: UplinkKind)
  {
  pending.armed = true;
  pending.deadline = tokio::time::Instant::now() + pending.timeout;
  pending.uplink = uplink;
  }

/// Whatever the lane can hand to a module now: the promoted MP head, or the
/// MP commands that moved onto a current MQTT link.
fn next_delivery(lane: &mut Lane) -> Vec<(Arc<dyn ModuleUplink>, Outbound)>
  {
  match lane.kind
    {
    UplinkKind::Mp => take_delivery(lane).into_iter().collect(),
    UplinkKind::Mqtt => promote_waiting(lane),
    UplinkKind::None => Vec::new(),
    }
  }

/// Waiting MP commands move onto the MQTT lane when that uplink is current.
fn promote_waiting(lane: &mut Lane) -> Vec<(Arc<dyn ModuleUplink>, Outbound)>
  {
  let Some(uplink) = lane.mqtt_link.clone()
  else
    {
    return Vec::new();
    };
  let mut out = Vec::new();
  while let Some(mut item) = lane.waiting.pop_front()
    {
    arm(&mut item, UplinkKind::Mqtt);
    let outbound = outbound_of(&item);
    lane.mqtt.push(item);
    out.push((uplink.clone(), outbound));
    }
  out
  }

/// Promote the MP head slot to the next waiting command (SPEC §6: one MP
/// command at a time); `None` when a head is already out or no MP link.
fn take_delivery(lane: &mut Lane) -> Option<(Arc<dyn ModuleUplink>, Outbound)>
  {
  if lane.kind != UplinkKind::Mp || lane.head.is_some()
    {
    return None;
    }
  let uplink = lane.mp.clone()?;
  let mut next = lane.waiting.pop_front()?;
  arm(&mut next, UplinkKind::Mp);
  let outbound = outbound_of(&next);
  lane.head = Some(next);
  Some((uplink, outbound))
  }

/// The MP code a reply must match: `7` for a text command.
fn body_code(body: &CommandBody) -> u32
  {
  match body
    {
    CommandBody::Text(_) => 7,
    CommandBody::Code
      {
      code,
      ..
      } => *code,
    }
  }

/// The result code of an MQTT module reply: text stays 0; a code command
/// whose text begins `Error:` is 1; code 49 also reads `ERROR` (SPEC §7.4).
fn module_result(body: &CommandBody, output: &str) -> u8
  {
  match body
    {
    CommandBody::Text(_) => 0,
    CommandBody::Code
      {
      code: 7,
      ..
      } => 0,
    CommandBody::Code
      {
      code: 49,
      ..
      } =>
      {
      if output.trim_start().starts_with("Error:") || output.contains("ERROR")
        {
        1
        }
      else
        {
        0
        }
      }
    CommandBody::Code
      {
      ..
      } =>
      {
      if output.trim_start().starts_with("Error:")
        {
        1
        }
      else
        {
        0
        }
      }
    }
  }

/// A command the router answers without the module: an empty text, or a
/// code the MQTT server answers itself (30–32) or that needs an absent parameter.
fn unusable(body: &CommandBody) -> bool
  {
  match body
    {
    CommandBody::Text(text) => text.trim().is_empty(),
    CommandBody::Code
      {
      code,
      params,
      } => matches!(*code, 30..=32) || (needs_param(*code) && params.trim().is_empty()),
    }
  }

/// Codes that refuse an empty parameter (SPEC §7.4).
fn needs_param(code: u32) -> bool
  {
  matches!(code, 7 | 15 | 20 | 21 | 22 | 23 | 49)
  }

enum Reserve
  {
  Ready(oneshot::Receiver<()>),
  Duplicate,
  Full,
  }

/// Whether the reply is a non-final line of codes 1 and 3 (SPEC §6, §7.4):
/// the head stays until the last line, or until an error result.
fn hold_head(reply: &CommandReply) -> bool
  {
  if reply.code != 1 && reply.code != 3
    {
    return false;
    }
  if reply.result != 0
    {
    return false;
    }
  let Some((now, max)) = reply.line
  else
    {
    return false;
    };
  now < max.saturating_sub(1)
  }

/// The text that one reply line adds to the output. A line of the feature and
/// parameter lists (codes 1 and 3) keeps its number and count, as on the MP
/// wire: `<number>,<count>,<value>`. Without them an empty value would vanish
/// and every later value would seem to belong to another number (SPEC §7.4).
fn numbered(reply: &CommandReply) -> String
  {
  match reply.line
    {
    Some((now, max)) if matches!(reply.code, 1 | 3) && reply.result == 0 => format!("{now},{max},{}", reply.output),
    _ => reply.output.clone(),
    }
  }

/// Whether the vehicle id is the demo car's.
fn is_demo(vehicle_id: &str) -> bool
  {
  vehicle_id.eq_ignore_ascii_case(crate::DEMO_VEHICLE)
  }

/// Append one module line to the pending output, newline-separated.
fn push_output(current: &mut String, extra: &str)
  {
  if extra.is_empty()
    {
    return;
    }
  if !current.is_empty()
    {
    current.push('\n');
    }
  current.push_str(extra);
  // A module answer is held only up to the output cap, cut on a character
  // boundary, so one huge reply cannot grow the pending output without bound
  // (review RC-2). The same cap bounds the stored summary and the audit row.
  if current.len() > OUTPUT_CAP
    {
    *current = limit_output(current);
    }
  }

/// A module reply completed the command.
fn finish(pending: Pending, reply: &CommandReply) -> Finished
  {
  let state = if reply.result == 0
    {
    CommandState::Completed
    }
  else
    {
    CommandState::Failed
    };
  pack(pending, state, Some(reply.result), None)
  }

/// The sweep found the deadline passed.
fn expire_one(pending: Pending) -> Finished
  {
  pack(pending, CommandState::Expired, None, Some("expired"))
  }

/// The vehicle was deleted under the command.
fn deleted(pending: Pending) -> Finished
  {
  pack(pending, CommandState::Failed, None, Some("vehicle deleted"))
  }

/// End a pending command: the `CommandDone`, the audit row, the captured
/// summary, and the ticket held back for the summary store (SPEC §26.13).
fn pack(pending: Pending, state: CommandState, result: Option<u8>, output: Option<&str>) -> Finished
  {
  let output = output.unwrap_or(&pending.output).to_string();
  let done = CommandDone
    {
    id: pending.id,
    username: pending.request.username.clone(),
    vehicle_id: pending.request.vehicle_id.clone(),
    state,
    result,
    output: output.clone(),
    };
  // The waiter is told by the caller, after a captured summary is stored, so
  // it finds the row when the command completes (SPEC §26.13).
  let ticket = pending.ticket;
  let audit = audit_of(&pending.request, pending.id, result.map(i64::from), &output);
  let summary = match state
    {
    CommandState::Completed => captured_summary(&pending.request, pending.uplink, &output),
    _ => None,
    };
  Finished
    {
    done,
    audit,
    summary,
    ticket: Some(ticket),
    }
  }

/// The lane kind: MQTT when a link is attached, else MP, else none.
fn lane_kind(lane: &Lane) -> UplinkKind
  {
  if lane.mqtt_link.is_some()
    {
    UplinkKind::Mqtt
    }
  else if lane.mp.is_some()
    {
    UplinkKind::Mp
    }
  else
    {
    UplinkKind::None
    }
  }

/// The uplink the lane currently serves.
fn current_uplink(lane: &Lane) -> Option<Arc<dyn ModuleUplink>>
  {
  match lane.kind
    {
    UplinkKind::Mqtt => lane.mqtt_link.clone(),
    UplinkKind::Mp => lane.mp.clone(),
    UplinkKind::None => None,
    }
  }

/// What a module uplink receives for one pending command.
fn outbound_of(pending: &Pending) -> Outbound
  {
  Outbound
    {
    id: pending.id,
    vehicle_id: pending.request.vehicle_id.clone(),
    body: pending.request.body.clone(),
    }
  }

/// An admission that finished in the router: the command is completed or
/// failed at once, optionally after the module was handed the outbound.
fn settled_admit(request: &CommandRequest, result: u8, output: &str, send: Option<(Arc<dyn ModuleUplink>, Outbound)>) -> Admit
  {
  let id = send.as_ref().map(|(_, outbound)| outbound.id).unwrap_or_else(uuid::Uuid::now_v7);
  let at = unix_ms();
  let mut view = command_view(request, id, at);
  let state = if result == 0
    {
    CommandState::Completed
    }
  else
    {
    CommandState::Failed
    };
  view.state = state;
  view.result = Some(result);
  view.output = output.to_string();
  let done = CommandDone
    {
    id,
    username: request.username.clone(),
    vehicle_id: request.vehicle_id.clone(),
    state,
    result: Some(result),
    output: output.to_string(),
    };
  Admit::Audit
    {
    audit: Box::new(audit_of(request, id, Some(i64::from(result)), output)),
    result: SubmitResult::Answered(done),
    view,
    send,
    }
  }

/// The audit row and view of a reserved app command, result still open.
fn open_audit(request: &CommandRequest) -> (NewAudit, CommandView)
  {
  let id = uuid::Uuid::now_v7();
  let view = command_view(request, id, unix_ms());
  (audit_of(request, id, None, ""), view)
  }

/// The command as typed, redacted exactly as `command_audit` redacts it
/// (SPEC §7.4, §25 decision 16). A code command keeps its `C<code>` form.
fn command_detail(body: &CommandBody) -> String
  {
  match body
    {
    CommandBody::Text(text) => redact_command_text(text),
    CommandBody::Code
      {
      code,
      params,
      } => format!("C{code},{}", redact_command_params(*code, params)),
    }
  }

/// The redacted command as one INFO-log line (SPEC §8.4 "Logs").
pub fn command_log_line(body: &CommandBody) -> String
  {
  let text = match body
    {
    CommandBody::Text(text) => redact_command(None, text),
    CommandBody::Code
      {
      code,
      params,
      } => format!("C{code},{}", redact_command(Some(*code), params)),
    };
  format!("command {}", escape_peer_text(&text))
  }

/// One field of an MP `c` line. Newlines become CR and commas become
/// semicolons, matching firmware `mp_encode` (`ovms_utils.cpp:157-180`).
pub fn mp_field(text: &str) -> String
  {
  let mut out = String::new();
  let mut cr = false;
  for ch in text.chars()
    {
    if ch == '\n'
      {
      if !cr
        {
        out.push('\r');
        }
      }
    else if ch == ','
      {
      out.push(';');
      }
    else
      {
      out.push(ch);
      }
    cr = ch == '\r';
    }
  out
  }

/// The `c<code>,<result>[,<output>]` line the MP session sends back to the module.
pub fn mp_result_line(code: u32, result: u8, output: &str) -> String
  {
  let output = mp_field(output);
  if output.is_empty()
    {
    format!("{code},{result}")
    }
  else
    {
    format!("{code},{result},{output}")
    }
  }

/// The audit row and failed view of a refused command (offline, full, limited).
fn refused(request: &CommandRequest, output: &str) -> (NewAudit, CommandView)
  {
  let id = uuid::Uuid::now_v7();
  let at = unix_ms();
  let mut view = command_view(request, id, at);
  view.state = CommandState::Failed;
  view.output = output.to_string();
  (audit_of(request, id, None, output), view)
  }

/// Rebuild a command view from an audit row; `None` when the row carries no
/// command id (refusals and offline rows have none).
fn view_from_audit(record: &AuditRecord) -> Option<CommandView>
  {
  let id = uuid::Uuid::parse_str(record.command_id.as_deref()?).ok()?;
  let output = record.output.clone().unwrap_or_default();
  let state = if record.result.is_none() && output == "expired"
    {
    CommandState::Expired
    }
  else if record.result == Some(0)
    {
    CommandState::Completed
    }
  else
    {
    CommandState::Failed
    };
  let (text, code, params) = if record.code.is_some()
    {
    (None, record.code.and_then(|code| u32::try_from(code).ok()), record.params.clone())
    }
  else
    {
    (Some(record.text.clone()), None, None)
    };
  Some(CommandView
    {
    id,
    username: record.username.clone().unwrap_or_default(),
    vehicle_id: record.vehicle_id.clone(),
    interface: record.interface.clone(),
    text,
    code,
    params,
    state,
    result: record.result.and_then(|value| u8::try_from(value).ok()),
    output,
    created_at: record.created_at,
    updated_at: record.created_at,
    })
  }

/// The audit row of a command, redacted as the log and the access log show it.
fn audit_of(request: &CommandRequest, id: uuid::Uuid, result: Option<i64>, output: &str) -> NewAudit
  {
  let (text, code, params) = match &request.body
    {
    CommandBody::Text(text) => (redact_command_text(text), None, None),
    CommandBody::Code
      {
      code,
      params,
      } =>
      {
      let params = redact_command_params(*code, params);
      (limit_chars(&format!("C{code},{params}")), Some(i64::from(*code)), Some(limit_chars(&params)))
      }
    };
  NewAudit
    {
    created_at: unix_ms(),
    vehicle_id: request.vehicle_id.clone(),
    username: Some(request.username.clone()).filter(|name| !name.is_empty()),
    interface: request.interface.as_str().to_string(),
    text: limit_chars(&text),
    code,
    params,
    result,
    output: Some(limit_output(output)),
    command_id: Some(id.to_string()),
    }
  }

/// The command text is cut to 512 characters (SPEC §7.4), on a character boundary.
fn limit_chars(text: &str) -> String
  {
  text.chars().take(512).collect()
  }

/// Module output is kept up to 65,000 bytes (the audit column is a MySQL
/// `TEXT`, 65,535 bytes), cut at a character boundary. Long replies such as
/// `module summary` (several KiB) are kept whole (owner, 2026-12-19).
const OUTPUT_CAP: usize = 65_000;

/// Cut output to [`OUTPUT_CAP`] octets on a character boundary.
fn limit_output(text: &str) -> String
  {
  if text.len() <= OUTPUT_CAP
    {
    return text.to_string();
    }
  let mut end = OUTPUT_CAP;
  while !text.is_char_boundary(end)
    {
    end -= 1;
    }
  text[..end].to_string()
  }

impl Lane
  {
  /// A lane with no uplink and nothing pending.
  fn new() -> Self
    {
    Self
      {
      kind: UplinkKind::None,
      mp: None,
      mqtt_link: None,
      head: None,
      waiting: VecDeque::new(),
      mqtt: Vec::new(),
      }
    }
  }

impl std::fmt::Debug for SubmitResult
  {
  /// `CommandDone` alone is not `Debug`-cheap; the state name is enough.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    match self
      {
      Self::Queued(id) => write!(formatter, "queued {id}"),
      Self::Answered(done) => write!(formatter, "answered {} {:?}", done.id, done.state),
      Self::Offline => write!(formatter, "offline"),
      Self::QueueFull => write!(formatter, "queue full"),
      Self::RateLimited => write!(formatter, "rate limited"),
      Self::Rejected => write!(formatter, "rejected"),
      }
    }
  }

#[cfg(test)]
mod output_cap
  {
  #[test]
  fn long_output_is_kept_and_cut_on_a_char_boundary()
    {
    let summary = "line\n".repeat(2000);
    assert_eq!(super::limit_output(&summary), summary, "10 KB is kept whole");
    let wide = "é".repeat(40_000);
    let cut = super::limit_output(&wide);
    assert!(cut.len() <= super::OUTPUT_CAP && cut.len() > super::OUTPUT_CAP - 2);
    assert!(cut.chars().all(|c| c == 'é'));
    }
  }

/// SPEC §8.6: the command text matches when, trimmed and lower-cased, its
/// words are a prefix of `module` (at least `mo`) and a prefix of `summary`
/// (at least `s`), and nothing else. So `module summary`, `mod sum` and
/// `mo s` match; `module summaries`, `module` and `mod sum x` do not.
pub fn is_module_summary(text: &str) -> bool
  {
  let words: Vec<&str> = text.split_whitespace().collect();
  let [first, second] = words.as_slice()
  else
    {
    return false;
    };
  let first = first.to_ascii_lowercase();
  let second = second.to_ascii_lowercase();
  first.len() >= 2 && "module".starts_with(&first) && !second.is_empty() && "summary".starts_with(&second)
  }

/// The summary a completed command captured, when it captured one (SPEC
/// §8.6). `source` is the module's uplink, `mp` or `mqtt`; an uplink of
/// `None` captures nothing, because the answer did not come from a module.
/// An empty output is not stored. The command text is the one the requester
/// typed: a code 7 command carries it in its parameters.
pub fn captured_summary(request: &CommandRequest, uplink: UplinkKind, output: &str) -> Option<CapturedSummary>
  {
  let source = match uplink
    {
    UplinkKind::Mp => "mp",
    UplinkKind::Mqtt => "mqtt",
    UplinkKind::None => return None,
    };
  if output.is_empty()
    {
    return None;
    }
  let text = match &request.body
    {
    CommandBody::Text(text) => text.as_str(),
    CommandBody::Code { code: 7, params } => params.as_str(),
    CommandBody::Code { .. } => return None,
    };
  if !is_module_summary(text)
    {
    return None;
    }
  Some(CapturedSummary
    {
    vehicle_id: request.vehicle_id.clone(),
    source,
    username: request.username.clone(),
    interface: request.interface.as_str().to_string(),
    output: output.to_string(),
    })
  }

#[cfg(test)]
mod summary_match
  {
  use super::is_module_summary;

  #[test]
  fn module_summary_matches_the_prefixes_and_nothing_else()
    {
    assert!(is_module_summary("module summary"), "the command as typed");
    assert!(is_module_summary("mod sum"), "a shorter prefix of each word");
    assert!(is_module_summary("mo s"), "the shortest prefix of each word");
    assert!(is_module_summary("MODULE SUMMARY"), "case does not matter");
    assert!(is_module_summary("  module   summary  "), "the text is trimmed");
    assert!(!is_module_summary("module summaries"), "summaries is not a prefix of summary");
    assert!(!is_module_summary("module"), "one word is not the command");
    assert!(!is_module_summary("mod sum x"), "a third word is not the command");
    assert!(!is_module_summary("m s"), "the first word needs at least mo");
    assert!(!is_module_summary(""), "an empty command is not the command");
    }
  }

/// A module summary as stored (SPEC §8.6): line ends are `\n`. A module
/// answering over MP ends its lines with a bare `\r` (the MP text encoding),
/// an upload may use `\r\n`.
pub fn summary_lines(output: &str) -> String
  {
  output.replace("\r\n", "\n").replace('\r', "\n")
  }
