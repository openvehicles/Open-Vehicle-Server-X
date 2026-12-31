// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The Expo receipt check (SPEC §33.2). A ticket that Expo accepted on a
//! send carries an id; the server asks for its receipt later, in batches of
//! at most 1000 ids, and a receipt that names a dead token deletes the
//! registration.
//!
//! One task with one timer does all of it — never a task per message. The
//! queue of ticket ids is in memory, bounded at 10,000; the oldest id is
//! dropped when it is full. A restart loses only a clean-up.

use std::collections::VecDeque;
use std::time::
  {
  Duration,
  Instant,
  };

use parking_lot::Mutex;
use serde_json::
  {
  json,
  Value,
  };

use crate::classify::Class;
use crate::queue::Push;
use crate::settings::TRANSIENT_RETRIES;
use ovms_store::CoreStore;

/// The queue of ticket ids holds at most this many (SPEC §33.2).
pub const RECEIPT_CAP: usize = 10_000;

/// One getReceipts call asks for at most this many ids (SPEC §33.2).
const BATCH: usize = 1000;

/// A ticket id Expo accepted on a send, with what the receipt check needs
/// to act on it.
pub(crate) struct Ticket
  {
  /// The id Expo answered on the send.
  id: String,
  /// The registration the message went to. A hub delivery has none and is
  /// never offered here (SPEC §33.2).
  registration_id: i64,
  /// The token that was sent. A receipt that names a dead token deletes
  /// the row only when the row still carries this token.
  token: String,
  /// How many checks have already seen this ticket. A receipt Expo does
  /// not have yet is asked for once more, then dropped (SPEC §33.2).
  tries: u32,
  queued_at: Instant,
  }

impl Ticket
  {
  pub(crate) fn new(id: &str, registration_id: i64, token: &str) -> Self
    {
    Self
      {
      id: id.to_string(),
      registration_id,
      token: token.to_string(),
      tries: 0,
      queued_at: Instant::now(),
      }
    }
  }

/// The bounded in-memory queue of ticket ids (SPEC §33.2).
pub(crate) struct Queue
  {
  tickets: Mutex<VecDeque<Ticket>>,
  }

impl Queue
  {
  pub(crate) fn new() -> Self
    {
    Self { tickets: Mutex::new(VecDeque::new()) }
    }

  /// Add one ticket. A full queue drops the oldest id (SPEC §33.2).
  pub(crate) fn offer(&self, ticket: Ticket)
    {
    let mut tickets = self.tickets.lock();
    while tickets.len() >= RECEIPT_CAP
      {
      tickets.pop_front();
      }
    tickets.push_back(ticket);
    }

  #[cfg(test)]
  fn len(&self) -> usize
    {
    self.tickets.lock().len()
    }

  /// Take every ticket whose age reached `after`, oldest first.
  fn due(&self, after: Duration) -> Vec<Ticket>
    {
    let now = Instant::now();
    let mut tickets = self.tickets.lock();
    let mut due = Vec::new();
    while tickets.front().is_some_and(|ticket| now.duration_since(ticket.queued_at) >= after)
      {
      if let Some(ticket) = tickets.pop_front()
        {
        due.push(ticket);
        }
      }
    due
    }

  /// Put tickets back; each waits the full age again, which keeps the queue
  /// in time order. A requeue past the bound drops the oldest id, like
  /// `offer`.
  fn requeue(&self, tickets: Vec<Ticket>)
    {
    let mut guard = self.tickets.lock();
    for mut ticket in tickets
      {
      ticket.queued_at = Instant::now();
      while guard.len() >= RECEIPT_CAP
        {
        guard.pop_front();
        }
      guard.push_back(ticket);
      }
    }
  }

/// Start the one receipt task (SPEC §33.2). It stops when the runtime
/// shuts down; a restart loses only a clean-up.
pub(crate) fn spawn(store: CoreStore, push: Push, queue: std::sync::Arc<Queue>)
  {
  tokio::spawn(async move
    {
    loop
      {
      let tick = push.current().receipt_tick.max(Duration::from_secs(1));
      tokio::time::sleep(tick).await;
      check(&store, &push, &queue).await;
      }
    });
  }

/// One pass of the receipt check: the due ids go out in batches of at most
/// 1000, and every receipt is acted on (SPEC §33.2).
pub(crate) async fn check(store: &CoreStore, push: &Push, queue: &Queue)
  {
  let settings = push.current();
  // SPEC §33.2: `receipt_check_minutes` at 0 is off; no request is made.
  if settings.expo.receipt_check.is_zero()
    {
    return;
    }
  let mut due = queue.due(settings.expo.receipt_check);
  if due.is_empty()
    {
    return;
    }
  let endpoint = receipts_endpoint(&settings.expo.endpoint);
  while !due.is_empty()
    {
    let take = BATCH.min(due.len());
    let batch: Vec<Ticket> = due.drain(..take).collect();
    let ids: Vec<&str> = batch.iter().map(|ticket| ticket.id.as_str()).collect();
    let body = serde_json::to_vec(&json!({ "ids": ids })).unwrap_or_default();
    match push.sender().post_json(&settings, &endpoint, &body).await
      {
      Ok(value) => handle_batch(store, push, queue, batch, &value).await,
      Err(_) =>
        {
        // SPEC §11: a ticket error is transient; it is retried at the next
        // check and dropped when the retries run out.
        tracing::warn!(target: "push", "expo receipts request failed");
        let mut retry = batch;
        retry.append(&mut due);
        for ticket in retry.iter_mut()
          {
          ticket.tries += 1;
          }
        let (keep, drop): (Vec<Ticket>, Vec<Ticket>) = retry.into_iter().partition(|ticket| ticket.tries <= TRANSIENT_RETRIES);
        drop_count(drop.len());
        queue.requeue(keep);
        return;
        }
      }
    }
  }

/// Act on one batch's receipts (SPEC §33.2). A receipt Expo does not have
/// yet is asked for once more at the next check, then dropped.
async fn handle_batch(store: &CoreStore, push: &Push, queue: &Queue, batch: Vec<Ticket>, value: &Value)
  {
  let mut waiting = Vec::new();
  for ticket in batch
    {
    let Some(row) = value.get("data").and_then(|data| data.get(&ticket.id))
      else
      {
      let mut ticket = ticket;
      ticket.tries += 1;
      if ticket.tries < 2
        {
        waiting.push(ticket);
        }
      else
        {
        drop_count(1);
        }
      continue;
      };
    match crate::classify::expo_row(row)
      {
      Class::Accepted =>
        {
        }
      Class::Permanent =>
        {
        // DeviceNotRegistered: the row is deleted, but only when its token
        // is still the token that was sent (SPEC §33.2).
        match store.delete_push_token(ticket.registration_id, &ticket.token).await
          {
          Ok(()) => tracing::info!(target: "push", "push registration {} deleted: DeviceNotRegistered", ticket.registration_id),
          Err(ovms_store::StoreError::NotFound) =>
            {
            }
          Err(err) => tracing::info!(target: "push", "push registration {} delete failed: {err}", ticket.registration_id),
          }
        }
      Class::Transient =>
        {
        // Any other receipt error is a short reason class in `last_error`,
        // never a token or a response body (SPEC §33.2). It joins the
        // batched usage write (SPEC §11, decision 19), so a delivery
        // attempt that has not been flushed yet keeps its time.
        let class = receipt_error_class(row);
        push.note_receipt_error(ticket.registration_id, class);
        }
      }
    }
  queue.requeue(waiting);
  }

/// The reason class of a receipt error: the Expo error class when the
/// receipt names one, else a fixed word. Never a token, never a body.
fn receipt_error_class(row: &Value) -> String
  {
  row.pointer("/details/error").and_then(Value::as_str).filter(|text| !text.is_empty()).unwrap_or("receipt_error").to_string()
  }

/// Tickets dropped without a receipt. A WARN per burst is enough; the
/// count itself is not exported.
fn drop_count(count: usize)
  {
  if count > 0
    {
    tracing::debug!(target: "push", "expo receipts: {count} ticket ids dropped");
    }
  }

/// SPEC §33.2: the receipts endpoint sits beside the send endpoint. Expo
/// sends at `…/push/send` and reads receipts at `…/push/getReceipts`.
pub(crate) fn receipts_endpoint(send: &str) -> String
  {
  let trimmed = send.trim_end_matches('/');
  if let Some(base) = trimmed.strip_suffix("/send")
    {
    return format!("{base}/getReceipts");
    }
  if trimmed.ends_with("/getReceipts")
    {
    return trimmed.to_string();
    }
  format!("{trimmed}/getReceipts")
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    Queue,
    Ticket,
    RECEIPT_CAP,
    };
  use std::time::Duration;

  /// SPEC §33.2: the queue of ticket ids is bounded at 10,000; the oldest
  /// id is dropped when it is full. The normal path first: a few tickets
  /// fit and keep their order.
  #[test]
  fn expo_receipt_queue_is_bounded()
    {
    let queue = Queue::new();
    for n in 0..3
      {
      queue.offer(Ticket::new(&format!("t{n}"), n, "ExponentPushToken[x]"));
      }
    assert_eq!(queue.len(), 3, "the normal path keeps every ticket");
    assert_eq!(queue.due(Duration::ZERO).len(), 3, "a zero age takes every ticket at once");
    for n in 0..RECEIPT_CAP
      {
      queue.offer(Ticket::new(&format!("f{n}"), 0, "ExponentPushToken[x]"));
      }
    assert_eq!(queue.len(), RECEIPT_CAP, "the queue never grows past 10,000");
    let due = queue.due(Duration::ZERO);
    assert_eq!(due.len(), RECEIPT_CAP);
    assert_eq!(due[0].id, "f0", "the oldest id is at the front");
    assert!(due.iter().all(|ticket| !ticket.id.starts_with('t')), "the oldest tickets were dropped first");
    }

  /// A ticket that is not yet due is left in the queue.
  #[test]
  fn a_ticket_before_its_age_stays_queued()
    {
    let queue = Queue::new();
    queue.offer(Ticket::new("t0", 1, "ExponentPushToken[x]"));
    assert!(queue.due(Duration::from_secs(60)).is_empty(), "nothing is due before the age");
    assert_eq!(queue.len(), 1);
    }
  }
