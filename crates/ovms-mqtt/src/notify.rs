// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Uplink notifications, history records, and push registrations.
//!
//! `notify/{info,error,alert}/<subtype>` from the uplink session is one
//! notification: `prepare_notification` once, then the module publish is
//! rewritten to that text so an MQTT subscriber sees it once. An app publish
//! on the same topic is forwarded and is not a notification. A DMC error is
//! dropped on every path.
//!
//! `notify/data/<subtype>/<id>/<age>` from the uplink is a history record.
//! `client/<cid>/push` stores a registration and delivers nothing.

use std::time::
  {
  SystemTime,
  UNIX_EPOCH,
  };

use bytes::Bytes;
use ovms_core::
  {
  parse_topic,
  NotifyKind,
  Source,
  Topic,
  };
use ovms_store::NewPush;
use rmqtt::hook::
  {
  HookResult,
  ReturnType,
  };
use rmqtt::session::Session;
use rmqtt::types::Publish;

use crate::broker::Inner;
use crate::commands::
  {
  drop_publish,
  uplink_session,
  };

/// The ACL of a notify/history/push publish from a client. A notification
/// of the uplink session is prepared, stored and rewritten; an app's is
/// just forwarded. `None` when the topic is none of these.
pub(crate) fn observe(inner: &Inner, session: &Session, publish: &Publish, topic: &str) -> Option<ReturnType>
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
  let client_id = session.id.client_id.to_string();
  if let Some(note) = notify_of(&suffix)
    {
    return Some(on_notify(inner, &client_id, topic, publish, &vehicle, note));
    }
  if let Some(record) = history_of(&suffix)
    {
    on_history(inner, &client_id, topic, &publish.payload, &vehicle, record);
    return None;
    }
  if let Some(cid) = push_of(&suffix)
    {
    on_push(inner, &vehicle, cid, &publish.payload);
    return None;
    }
  None
  }

struct NoteTopic
  {
  kind: NotifyKind,
  subtype: String,
  }

struct HistoryTopic
  {
  age: i64,
  }

/// The `notify/<kind>/<subtype>` suffix, or `None`.
fn notify_of(suffix: &str) -> Option<NoteTopic>
  {
  let mut parts = suffix.split('/');
  if parts.next() != Some("notify")
    {
    return None;
    }
  let kind = match parts.next()
    {
    Some("info") => NotifyKind::Info,
    Some("error") => NotifyKind::Error,
    Some("alert") => NotifyKind::Alert,
    _ => return None,
    };
  let subtype = parts.next()?.to_string();
  if parts.next().is_some() || subtype.is_empty()
    {
    return None;
    }
  Some(NoteTopic
    {
    kind,
    subtype,
    })
  }

/// The `notify/data/<subtype>/<id>/<age>` suffix, or `None`.
fn history_of(suffix: &str) -> Option<HistoryTopic>
  {
  let mut parts = suffix.split('/');
  if parts.next() != Some("notify") || parts.next() != Some("data")
    {
    return None;
    }
  let _subtype = parts.next()?;
  let _id = parts.next()?;
  let age = parts.next()?.parse().ok()?;
  if parts.next().is_some()
    {
    return None;
    }
  Some(HistoryTopic
    {
    age,
    })
  }

/// The `client/<cid>/push` suffix, or `None` when the cid is out of
/// contract bounds.
fn push_of(suffix: &str) -> Option<String>
  {
  let mut parts = suffix.split('/');
  if parts.next() != Some("client")
    {
    return None;
    }
  let cid = parts.next()?.to_string();
  if parts.next() != Some("push") || parts.next().is_some() || cid.is_empty() || cid.len() > 128
    {
    return None;
    }
  Some(cid)
  }

/// One notification: prepare once (SPEC §7.3), store, and rewrite the
/// module publish to the prepared text so a subscriber sees it once.
fn on_notify(inner: &Inner, client_id: &str, topic: &str, publish: &Publish, vehicle: &str, note: NoteTopic) -> ReturnType
  {
  if !uplink_session(inner, client_id, vehicle)
    {
    return forward(publish);
    }
  let text = String::from_utf8_lossy(&publish.payload);
  // SPEC §7.3: the one preparation, with the server's VECE tables, so the
  // module publish carries the expanded text like every other fan-out.
  let Some(prepared) = inner.kernel.prepare(note.kind, &note.subtype, &text, now_ms())
    else
    {
    tracing::debug!(target: "mqtt", "notification dropped");
    return drop_publish(inner, client_id, topic);
    };
  let kept = inner.kernel.notify(vehicle, note.kind, &note.subtype, &text, prepared.at, Source::Mqtt);
  if !matches!(kept, Ok(Some(_)))
    {
    return drop_publish(inner, client_id, topic);
    }
  let mut next = publish.clone();
  next.retain = false;
  next.payload = Bytes::from(prepared.text.into_bytes());
  (false, Some(HookResult::Publish(next)))
  }

/// One history record: the `<type>,<number>,<lifetime>,<data>` line parsed
/// and handed to the ingest worker; a full ingest drops and counts it.
fn on_history(inner: &Inner, client_id: &str, topic: &str, payload: &[u8], vehicle: &str, record: HistoryTopic)
  {
  if !uplink_session(inner, client_id, vehicle)
    {
    return;
    }
  let text = String::from_utf8_lossy(payload);
  let text = text.split('\n').next().unwrap_or("");
  let text = text.trim_end_matches('\r');
  let mut parts = text.splitn(4, ',');
  let Some(record_type) = parts.next()
  else
    {
    return;
    };
  let Some(record_number) = parts.next().and_then(|part| part.parse::<i64>().ok())
  else
    {
    tracing::info!(target: "mqtt", "history record dropped {}", cut(topic));
    return;
    };
  let Some(lifetime) = parts.next().and_then(|part| part.parse::<i64>().ok())
  else
    {
    tracing::info!(target: "mqtt", "history record dropped {}", cut(topic));
    return;
    };
  let Some(data) = parts.next()
  else
    {
    tracing::info!(target: "mqtt", "history record dropped {}", cut(topic));
    return;
    };
  if record_type.is_empty()
    {
    tracing::info!(target: "mqtt", "history record dropped {}", cut(topic));
    return;
    }
  let data = data.to_string();
  let job = crate::broker::Ingest::History
    {
    vehicle: vehicle.to_string(),
    record_type: record_type.to_string(),
    record_number,
    lifetime,
    age: record.age,
    data,
    };
  if inner.ingest.try_send(job).is_err()
    {
    inner.ingest_dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(target: "mqtt", "history record dropped: ingest full");
    }
  }

/// One push registration body, handed to the ingest worker; a full ingest
/// drops and counts it.
fn on_push(inner: &Inner, vehicle: &str, cid: String, payload: &[u8])
  {
  let text = String::from_utf8_lossy(payload);
  let text = text.trim();
  let body = text.to_string();
  let job = crate::broker::Ingest::Push
    {
    vehicle: vehicle.to_string(),
    cid,
    body,
    };
  if inner.ingest.try_send(job).is_err()
    {
    inner.ingest_dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(target: "mqtt", "push registration dropped: ingest full");
    }
  }

/// Store one push registration from the ingest worker: the body is
/// `<type>,<keytype>,<token>`, `0`/`-`/empty clears it, and a mail
/// registration triggers its confirmation mail (stage 5 SEC0-2).
pub(crate) async fn apply_push(inner: &Inner, vehicle: String, cid: String, body: &str)
  {
  let kernel = &inner.kernel;
  if body.is_empty() || body == "0" || body == "-"
    {
    if let Err(err) = kernel.registry().clear_push(&vehicle, &cid).await
      {
      tracing::info!(target: "mqtt", "push registration dropped: {err}");
      }
    return;
    }
  let mut parts = body.splitn(3, ',');
  let Some(push_type) = parts.next()
  else
    {
    return;
    };
  let Some(key_type) = parts.next()
  else
    {
    tracing::info!(target: "mqtt", "push registration dropped");
    return;
    };
  let Some(token) = parts.next()
  else
    {
    tracing::info!(target: "mqtt", "push registration dropped");
    return;
    };
  if push_type.is_empty() || key_type.is_empty() || token.is_empty()
    {
    tracing::info!(target: "mqtt", "push registration dropped");
    return;
    }
  if let Err(err) = kernel.registry().save_push(&NewPush
    {
    vehicle_id: vehicle.clone(),
    app_id: cid.clone(),
    push_type: push_type.to_string(),
    key_type: key_type.to_string(),
    token: token.to_string(),
    at: now_ms(),
    // Stage 5 SEC0-2: a mail registration waits for its confirmation link,
    // exactly as `vehicle.push.create` does. Every other type carries none.
    verified: !push_type.eq_ignore_ascii_case("mail"),
    // SPEC §33.1: MQTT registration of the same app_id clears the HTTP
    // fields (`sid`, `api_key_id`, `types`, `name`, `via`).
    sid: None,
    api_key_id: None,
    types: None,
    name: None,
    via: None,
    }).await
    {
    tracing::info!(target: "mqtt", "push registration dropped: {err}");
    return;
    }
  if push_type.eq_ignore_ascii_case("mail")
    {
    confirm_mail(inner, &vehicle, &cid).await;
    }
  }

/// Stage 5 SEC0-2: the confirmation mail of an MQTT mail registration, the
/// same one `vehicle.push.create` sends. A broker without mail, a missing
/// `public_url`, a spent budget or a refused send keeps the registration
/// unverified and logs one line.
async fn confirm_mail(inner: &Inner, vehicle_id: &str, app_id: &str)
  {
  let Some(confirm) = inner.mail_confirm.lock().clone()
  else
    {
    return;
    };
  let public_url = inner.public_url.lock().clone();
  if public_url.trim().is_empty()
    {
    tracing::warn!(target: "mqtt", "push confirmation not sent for vehicle {vehicle_id}: no public url");
    return;
    }
  let Some(saved) = inner.kernel.registry().list_push(vehicle_id).await.ok().and_then(|rows| rows.into_iter().find(|row| row.app_id == app_id))
  else
    {
    return;
    };
  let owner = inner.kernel.registry().user_by_id(saved.user_id).map(|user| user.username).unwrap_or_default();
  let public_name = inner.public_name.lock().clone();
  if let Err(err) = ovms_push::send_confirmation(&inner.auth, &confirm.store, &confirm.mail, &confirm.budget, &public_url, &public_name, &owner, vehicle_id, &saved, &saved.token).await
    {
    match err
      {
      ovms_push::ConfirmError::RateLimited { .. } => tracing::warn!(target: "mqtt", "push confirmation rate limited for vehicle {vehicle_id}"),
      other => tracing::warn!(target: "mqtt", "push confirmation not sent for vehicle {vehicle_id}: {other}"),
      }
    }
  }

/// Forward a publish unchanged, dropping its retain flag.
fn forward(publish: &Publish) -> ReturnType
  {
  let mut next = publish.clone();
  next.retain = false;
  (false, Some(HookResult::Publish(next)))
  }

/// Unix milliseconds for notification and push timestamps.
fn now_ms() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }

/// A topic for a log line, cut to 128 characters (SPEC §13).
fn cut(topic: &str) -> String
  {
  topic.chars().take(128).collect()
  }
