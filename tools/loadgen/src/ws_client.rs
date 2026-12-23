// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! WS v2 subscribers (`docs/api/ws-v2.asyncapi.yaml`): RFC 6455 upgrade of
//! `GET /api/v2/ws` with subprotocol `ovms.jsonrpc.v1` and
//! `Authorization: Bearer <API key>`, then `session.hello {api_version: 1}`
//! and `subscription.create` on `vehicle.metrics.list`. Updates arrive as
//! `subscription.update` notifications; every one is acknowledged with
//! `subscription.ack {subscription, version}`, which is cumulative credit
//! (YAML: credit default 4, maximum 64 — the subscriber asks for 64 and
//! acks every update). A `reset` change is a snapshot, not an event, and
//! yields no latency sample; `add`/`replace` rows named `v.b.soc` do.

use crate::client::Refusal;
use serde_json::
  {
  json,
  Value,
  };
use std::time::Duration;
use tokio_tungstenite::tungstenite::
  {
  client::IntoClientRequest,
  Message,
  };

pub const SUBPROTOCOL: &str = "ovms.jsonrpc.v1";

pub struct Subscriber
  {
  stream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
  next_id: u64,
  subscription: Option<String>,
  }

/// The upgrade plus `session.hello` plus `subscription.create`. The
/// subscriber is established when this returns; the second element is the
/// subscription's snapshot.
pub async fn open_subscriber(http_address: &str, key: &str, vehicle: &str) -> Result<(Subscriber, Value), Refusal>
  {
  let refused = |reason: String| Refusal
    {
    reason,
    };
  let mut request = format!("ws://{http_address}/api/v2/ws").into_client_request().map_err(|err| refused(format!("upgrade: {err}")))?;
  request.headers_mut().insert("authorization", format!("Bearer {key}").parse().expect("header value"));
  request.headers_mut().insert("sec-websocket-protocol", SUBPROTOCOL.parse().expect("header value"));
  let (stream, _response) = tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(request)).await.map_err(|_| refused("upgrade timeout".to_string()))?.map_err(|err| refused(ws_reason(&err)))?;
  let mut subscriber = Subscriber
    {
    stream,
    next_id: 0,
    subscription: None,
    };
  let hello = subscriber.call("session.hello", json!({"api_version": 1})).await.map_err(refused)?.0;
  if hello.get("api_version").and_then(Value::as_i64) != Some(1)
    {
    return Err(refused(format!("unexpected hello result: {hello}")));
    }
  let (result, _) = subscriber.call("subscription.create", json!(
    {
    "method": "vehicle.metrics.list",
    "params": {"vehicle_id": vehicle},
    "credit": 64,
    "min_interval_ms": 50,
    })).await.map_err(refused)?;
  let subscription = result.get("subscription").and_then(Value::as_str).map(str::to_string).ok_or_else(|| refused(format!("subscription.create returned no subscription: {result}")))?;
  subscriber.subscription = Some(subscription);
  Ok((subscriber, result.get("snapshot").cloned().unwrap_or(Value::Null)))
  }

fn ws_reason(err: &tokio_tungstenite::tungstenite::Error) -> String
  {
  match err
    {
    tokio_tungstenite::tungstenite::Error::Http(response) => format!("{}", response.status().as_u16()),
    other => format!("{other}"),
    }
  }

impl Subscriber
  {
  /// One JSON-RPC call: the first response carrying this id. Updates that
  /// arrive meanwhile are returned as `Some` notifications for the
  /// caller's statistics.
  pub async fn call(&mut self, method: &str, params: Value) -> Result<(Value, Vec<Value>), String>
    {
    self.next_id += 1;
    let id = format!("lg-{}", self.next_id);
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    self.send_text(request.to_string()).await?;
    let mut updates = Vec::new();
    loop
      {
      let Some(message) = self.next_message(Duration::from_secs(20)).await?
      else
        {
        return Err("socket closed".to_string());
        };
      if message.get("id").and_then(Value::as_str) == Some(id.as_str())
        {
        if let Some(error) = message.get("error")
          {
          return Err(format!("{method}: {error}"));
          }
        return Ok((message.get("result").cloned().unwrap_or(Value::Null), updates));
        }
      if message.get("method").and_then(Value::as_str) == Some("subscription.update")
        {
        updates.push(message.get("params").cloned().unwrap_or(Value::Null));
        }
      }
    }

  async fn send_text(&mut self, text: String) -> Result<(), String>
    {
    use futures_util::SinkExt;
    self.stream.send(Message::Text(text.into())).await.map_err(|err| format!("send: {err}"))
    }

  /// The next JSON document, or `None` on close. Pongs are answered here
  /// so a quiet subscriber is not closed after 60 s.
  pub async fn next_message(&mut self, limit: Duration) -> Result<Option<Value>, String>
    {
    use futures_util::StreamExt;
    match tokio::time::timeout(limit, self.stream.next()).await
      {
      Ok(Some(Ok(Message::Text(text)))) => Some(serde_json::from_str(&text).map_err(|err| format!("frame: {err}"))).transpose(),
      Ok(Some(Ok(Message::Ping(payload)))) =>
        {
        use futures_util::SinkExt;
        self.stream.send(Message::Pong(payload)).await.map_err(|err| format!("pong: {err}"))?;
        Box::pin(self.next_message(limit)).await
        }
      Ok(Some(Ok(_))) => Box::pin(self.next_message(limit)).await,
      Ok(Some(Err(err))) => Err(format!("socket: {err}")),
      // The socket is closed by the peer: that is a lost session, not a
      // quiet moment.
      Ok(None) => Err("socket closed".to_string()),
      Err(_) => Ok(None),
      }
    }

  /// Acknowledge every update up to `version` (cumulative credit).
  pub async fn ack(&mut self, version: u64) -> Result<(), String>
    {
    let Some(subscription) = self.subscription.clone()
    else
      {
      return Ok(());
      };
    let note = json!({"jsonrpc": "2.0", "method": "subscription.ack", "params": {"subscription": subscription, "version": version}});
    self.send_text(note.to_string()).await
    }

  pub async fn next_update(&mut self, limit: Duration) -> Result<Option<Value>, String>
    {
    match self.next_message(limit).await?
      {
      Some(message) if message.get("method").and_then(Value::as_str) == Some("subscription.update") => Ok(Some(message.get("params").cloned().unwrap_or(Value::Null))),
      Some(_) => Ok(None),
      None => Ok(None),
      }
    }
  }

/// The `v.b.soc` value of an update's changes, when one carries it. A
/// `reset` yields `None` (it is a snapshot, not an event).
pub fn marker_of_update(params: &Value) -> Option<u64>
  {
  let changes = params.get("changes")?.as_array()?;
  for change in changes
    {
    if change.get("reset").is_some()
      {
      return None;
      }
    for kind in ["add", "replace"]
      {
      let Some(entry) = change.get(kind)
      else
        {
        continue;
        };
      let Some(row) = entry.get("row")
      else
        {
        continue;
        };
      let name = row.get("name").and_then(Value::as_str).or_else(|| entry.get("key").and_then(Value::as_str));
      if name == Some("v.b.soc")
        {
        return row.get("value").and_then(Value::as_str).and_then(|value| value.parse().ok());
        }
      }
    }
  None
  }
