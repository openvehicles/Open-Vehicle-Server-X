// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Command topics on the one router. SPEC §7.4 and §8.2.
//!
//! The system publishes `client/ovms-server-x/command/<id>` at QoS 1, not
//! retained. The uplink session's `client/ovms-server-x/response/<id>`
//! completes it. An app's `client/<cid>/command/<id>` is audited. On an
//! MQTT uplink the module answers it, and the rate limit still applies
//! (SPEC §6, §14). On an MP uplink the router runs `C7,<text>` and the
//! system publishes the result.

use std::sync::Arc;

use ovms_core::
  {
  command_log_line,
  AppCommand,
  AppGate,
  CommandBody,
  CommandDone,
  CommandReply,
  CommandRequest,
  CommandState,
  Interface,
  Principal,
  SubmitResult,
  Topic,
  };
use rmqtt::types::QoS;
use rmqtt::hook::ReturnType;
use rmqtt::session::Session;
use rmqtt::types::Publish;

use crate::broker::Inner;
use crate::project::
  {
  send,
  system_from,
  };
use ovms_core::parse_topic;

const SERVER: &str = "ovms-server-x";

/// The ACL of a publish on a command topic: the server id, a response of a
/// real uplink session, or an app command — gated, audited, and answered on
/// the app's response topic. `None` lets the publish through.
pub fn observe(inner: &Arc<Inner>, session: &Session, publish: &Publish, principal: &str, topic: &str) -> Option<ReturnType>
  {
  let client_id = session.id.client_id.to_string();
  let parsed = match client_topic(topic)?
    {
    Ok(parsed) => parsed,
    Err(bad) =>
      {
      if bad.command && bad.answer
        {
        let who = session_principal(inner, &client_id, principal);
        let _ = inner.kernel.commands().charge_principal(&who.rate_key());
        error_to(inner, principal, &bad.vehicle, &bad.cid, &bad.id, "ERROR: invalid id");
        }
      return Some(drop_publish(inner, &client_id, topic));
      }
    };
  if parsed.cid == SERVER
    {
    return server_topic(inner, session, topic, &parsed, &publish.payload);
    }
  if parsed.kind == Kind::Response
    {
    if !uplink_session(inner, &client_id, &parsed.vehicle)
      {
      inner.log_once(&session.id.client_id, "command-spoof", &format!("command response ignored {}", cut(topic)));
      return Some(drop_publish(inner, &client_id, topic));
      }
    let output = String::from_utf8_lossy(&publish.payload).into_owned();
    let held = inner.clone();
    let vehicle = parsed.vehicle.clone();
    let cid = parsed.cid.clone();
    let id = parsed.id.clone();
    tokio::spawn(async move
      {
      let _ = held.kernel.commands().finish_app_output(&vehicle, &cid, &id, &output).await;
      });
    return None;
    }
  let who = session_principal(inner, &client_id, principal);
  let gate = inner.kernel.commands().gate_app(&who, &parsed.vehicle, &parsed.cid, &parsed.id);
  let request = app_request(&who, &parsed, &publish.payload);
  match gate
    {
    AppGate::Mqtt(cancel) =>
      {
      inner.note_info(&command_log_line(&request.body));
      let held = inner.clone();
      let command = app_command(&who, &parsed, &publish.payload);
      let timeout = inner.kernel.limits().command_timeout;
      tokio::spawn(async move
        {
        if let Err(err) = held.kernel.commands().audit_reserved_app(&command).await
          {
          tracing::warn!(target: "mqtt", "command audit: {err}");
          held.kernel.commands().release_app(&command.vehicle_id, &command.cid, &command.correlation);
          return;
          }
        tokio::select!
          {
          _ = tokio::time::sleep(timeout) =>
            {
            match held.kernel.commands().expire_unanswered_app(&command.vehicle_id, &command.cid, &command.correlation).await
              {
              Ok(true) => reply_to(&held, &command.username, &command.vehicle_id, &command.cid, &command.correlation, "ERROR: expired").await,
              Ok(false) => {}
              Err(err) => tracing::warn!(target: "mqtt", "command audit: {err}"),
              }
            }
          _ = cancel => {}
          }
        });
      None
      }
    AppGate::Mp =>
      {
      let mut request = request;
      if let CommandBody::Text(text) = request.body
        {
        request.body = CommandBody::Code
          {
          code: 7,
          params: text,
          };
        }
      inner.note_info(&command_log_line(&request.body));
      let held = inner.clone();
      let user = principal.to_string();
      let vehicle = parsed.vehicle.clone();
      let cid = parsed.cid.clone();
      let id = parsed.id.clone();
      tokio::spawn(async move
        {
        let outcome = held.kernel.submit_command(request).await;
        let payload = match outcome
          {
          Ok((SubmitResult::Queued(_), Some(ticket))) => waiter(ticket).await,
          Ok((SubmitResult::Answered(done), _)) => app_payload(&done),
          Ok((SubmitResult::Offline, _)) => "ERROR: vehicle offline".to_string(),
          Ok((SubmitResult::QueueFull, _)) => "ERROR: queue full".to_string(),
          Ok((SubmitResult::RateLimited, _)) => "ERROR: rate limited".to_string(),
          Ok((SubmitResult::Rejected, _)) | Err(_) => "ERROR: failed".to_string(),
          Ok((SubmitResult::Queued(_), None)) => "ERROR: failed".to_string(),
          };
        reply_to(&held, &user, &vehicle, &cid, &id, &payload).await;
        });
      Some(drop_publish(inner, &client_id, topic))
      }
    AppGate::Offline =>
      {
      audit_refusal(inner, request, "offline");
      let held = inner.clone();
      let user = principal.to_string();
      let vehicle = parsed.vehicle.clone();
      let cid = parsed.cid;
      let id = parsed.id;
      tokio::spawn(async move
        {
        reply_to(&held, &user, &vehicle, &cid, &id, "ERROR: vehicle offline").await;
        });
      Some(drop_publish(inner, &client_id, topic))
      }
    AppGate::QueueFull =>
      {
      audit_refusal(inner, request, "queue full");
      error_to(inner, principal, &parsed.vehicle, &parsed.cid, &parsed.id, "ERROR: queue full");
      Some(drop_publish(inner, &client_id, topic))
      }
    AppGate::RateLimited =>
      {
      inner.kernel.commands().note_limited(&request.principal.rate_key());
      error_to(inner, principal, &parsed.vehicle, &parsed.cid, &parsed.id, "ERROR: rate limited");
      Some(drop_publish(inner, &client_id, topic))
      }
    AppGate::Rejected =>
      {
      refuse(inner, request, "forbidden");
      error_to(inner, principal, &parsed.vehicle, &parsed.cid, &parsed.id, "ERROR: forbidden");
      Some(drop_publish(inner, &client_id, topic))
      }
    AppGate::Duplicate =>
      {
      error_to(inner, principal, &parsed.vehicle, &parsed.cid, &parsed.id, "ERROR: duplicate id");
      Some(drop_publish(inner, &client_id, topic))
      }
    }
  }

/// The `client/ovms-server-x/response/<id>` of an MP uplink: the router's
/// command reply. Anything else on the server id is dropped.
fn server_topic(inner: &Arc<Inner>, session: &Session, topic: &str, parsed: &ClientTopic, payload: &[u8]) -> Option<ReturnType>
  {
  let client_id = session.id.client_id.to_string();
  if parsed.kind == Kind::Command
    {
    return Some(drop_publish(inner, &client_id, topic));
    }
  if !uplink_session(inner, &client_id, &parsed.vehicle)
    {
    inner.log_once(&session.id.client_id, "command-spoof", &format!("command response ignored {}", cut(topic)));
    return Some(drop_publish(inner, &client_id, topic));
    }
  let Ok(id) = uuid::Uuid::parse_str(&parsed.id)
  else
    {
    return None;
    };
  let output = String::from_utf8_lossy(payload).into_owned();
  let kernel = inner.kernel.clone();
  let vehicle = parsed.vehicle.clone();
  tokio::spawn(async move
    {
    let _ = kernel.command_reply(&vehicle, CommandReply
      {
      id: Some(id),
      code: 0,
      result: 0,
      output,
      line: None,
      }).await;
    });
  None
  }

/// Wait for an MP-queued command to finish and turn the outcome into the
/// app's response payload.
async fn waiter(ticket: ovms_core::CommandTicket) -> String
  {
  match ticket.done.await
    {
    Ok(done) => app_payload(&done),
    Err(_) => "ERROR: failed".to_string(),
    }
  }

/// The response text of a finished command: the output, or `ERROR: …`.
fn app_payload(done: &CommandDone) -> String
  {
  if done.state == CommandState::Expired
    {
    return "ERROR: expired".to_string();
    }
  if done.result == Some(0)
    {
    return done.output.clone();
    }
  if done.output.is_empty()
    {
    "ERROR: failed".to_string()
    }
  else
    {
    format!("ERROR: {}", done.output)
    }
  }

/// Record a refused command in the command store (async, off the hook).
fn refuse(inner: &Inner, request: CommandRequest, output: &'static str)
  {
  let kernel = inner.kernel.clone();
  tokio::spawn(async move
    {
    let _ = kernel.commands().note_refused(&request, output).await;
    });
  }

/// Record a refused command in the audit log (async, off the hook).
fn audit_refusal(inner: &Inner, request: CommandRequest, output: &'static str)
  {
  let kernel = inner.kernel.clone();
  tokio::spawn(async move
    {
    let _ = kernel.commands().audit_refusal(&request, output).await;
    });
  }

/// Send an `ERROR: …` response on the app's response topic (async, off the
/// hook).
fn error_to(inner: &Arc<Inner>, user: &str, vehicle: &str, cid: &str, id: &str, payload: &'static str)
  {
  let held = Arc::clone(inner);
  let user = user.to_string();
  let vehicle = vehicle.to_string();
  let cid = cid.to_string();
  let id = id.to_string();
  let payload = payload.to_string();
  tokio::spawn(async move
    {
    reply_to(&held, &user, &vehicle, &cid, &id, &payload).await;
    });
  }

/// The principal the session was authenticated as; the connection's user
/// name as the fallback.
fn session_principal(inner: &Inner, client_id: &str, user: &str) -> Principal
  {
  inner.seats.lock().get(client_id).map(|seat| seat.principal.clone()).unwrap_or(Principal::User
    {
    username: user.to_string(),
    })
  }

/// Publish the response on the app's own topic, QoS 1, not retained.
async fn reply_to(inner: &Inner, user: &str, vehicle: &str, cid: &str, id: &str, payload: &str)
  {
  let topic = format!("ovms/{user}/{vehicle}/client/{cid}/response/{id}");
  let from = system_from(&inner.scx);
  let _ = send(&inner.scx, &from, &topic, payload.as_bytes(), QoS::AtLeastOnce, false).await;
  }

/// The request row an app command builds, for the gate and the audit.
fn app_request(principal: &Principal, parsed: &ClientTopic, payload: &[u8]) -> CommandRequest
  {
  CommandRequest
    {
    username: principal.username().unwrap_or("").to_string(),
    vehicle_id: parsed.vehicle.clone(),
    principal: principal.clone(),
    interface: Interface::Mqtt,
    body: CommandBody::Text(String::from_utf8_lossy(payload).into_owned()),
    }
  }

/// The audited form of one app command on an MQTT uplink.
fn app_command(principal: &Principal, parsed: &ClientTopic, payload: &[u8]) -> AppCommand
  {
  AppCommand
    {
    username: principal.username().unwrap_or("").to_string(),
    vehicle_id: parsed.vehicle.clone(),
    principal: principal.clone(),
    cid: parsed.cid.clone(),
    correlation: parsed.id.clone(),
    text: String::from_utf8_lossy(payload).into_owned(),
    }
  }

/// Whether this session is the vehicle's live MQTT uplink: the seat claims
/// it and the token still matches the kernel's.
pub(crate) fn uplink_session(inner: &Inner, client_id: &str, vehicle: &str) -> bool
  {
  let token =
    {
    let seats = inner.seats.lock();
    let Some(seat) = seats.get(client_id)
    else
      {
      return false;
      };
    if seat.uplink.as_deref() != Some(vehicle)
      {
      return false;
      }
    seat.token
    };
  inner.kernel.uplink_token(vehicle) == Some(token)
  }

/// Swallow a publish in the ACL, remembering it for the test seam.
pub(crate) fn drop_publish(inner: &Inner, client_id: &str, topic: &str) -> ReturnType
  {
  inner.command_dropped.lock().insert(client_id.to_string(), topic.to_string());
  (true, None)
  }

/// Parse `ovms/<user>/<vehicle>/client/<cid>/(command|response)/<id>`.
/// `None` when the topic is not a client topic at all; the inner result is
/// `Err` for a well-shaped topic with an out-of-bounds id or cid, which the
/// caller answers with an error rather than ignoring.
fn client_topic(topic: &str) -> Option<std::result::Result<ClientTopic, Malformed>>
  {
  let Topic::Vehicle
    {
    vehicle,
    suffix,
    ..
    } = parse_topic(topic).ok()?
  else
    {
    return None;
    };
  let mut parts = suffix.split('/');
  if parts.next() != Some("client")
    {
    return None;
    }
  let cid = parts.next()?;
  let kind = match parts.next()
    {
    Some("command") => Kind::Command,
    Some("response") => Kind::Response,
    _ => return None,
    };
  let id = parts.next()?;
  if parts.next().is_some()
    {
    return None;
    }
  if token_ok(cid, CID_MAX) && token_ok(id, ID_MAX)
    {
    return Some(Ok(ClientTopic
      {
      vehicle,
      cid: cid.to_string(),
      kind,
      id: id.to_string(),
      }));
    }
  Some(Err(Malformed
    {
    vehicle,
    cid: cid.to_string(),
    id: id.to_string(),
    command: kind == Kind::Command,
    answer: reply_segment(cid) && reply_segment(id),
    }))
  }

/// Contract bounds: cid 1–128, correlation id 1–64 (`mqtt-v3.asyncapi.yaml`).
const CID_MAX: usize = 128;
const ID_MAX: usize = 64;

/// Whether a topic segment could be a cid or correlation id at all: no
/// wildcard, no white space, no NUL.
fn reply_segment(text: &str) -> bool
  {
  !text.is_empty() && !text.chars().any(|ch| matches!(ch, '+' | '#' | '\0') || ch.is_whitespace())
  }

/// A valid cid or correlation id: alphanumeric plus `.`, `_`, `-`, within
/// the contract bound.
fn token_ok(text: &str, max: usize) -> bool
  {
  !text.is_empty()
    && text.len() <= max
    && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
  }

/// A topic for a log line, cut to 160 characters (SPEC §13).
fn cut(topic: &str) -> String
  {
  topic.chars().take(160).collect()
  }

struct ClientTopic
  {
  vehicle: String,
  cid: String,
  kind: Kind,
  id: String,
  }

struct Malformed
  {
  vehicle: String,
  cid: String,
  id: String,
  command: bool,
  answer: bool,
  }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind
  {
  Command,
  Response,
  }

/// Send a command from the server to the uplink module
/// (`client/ovms-server-x/command/<id>`, QoS 1, not retained).
pub fn publish_command(inner: &Arc<Inner>, user: &str, vehicle: &str, id: uuid::Uuid, text: String)
  {
  let topic = format!("ovms/{user}/{vehicle}/client/{SERVER}/command/{id}");
  let held = inner.clone();
  tokio::spawn(async move
    {
    let from = system_from(&held.scx);
    let _ = send(&held.scx, &from, &topic, text.as_bytes(), QoS::AtLeastOnce, false).await;
    });
  }
