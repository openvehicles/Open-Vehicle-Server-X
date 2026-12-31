// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Per-subscription rows. A hub event updates the map; it does not re-run the
//! REST handler. SPEC §6.

use std::collections::BTreeMap;

use ovms_core::
  {
  metric_path_to_name,
  Event,
  MetricView,
  Source,
  };
use serde_json::
  {
  json,
  Value,
  };

use crate::time::rfc3339;

/// One subscription row's pending change: an upsert with the new row, or a
/// delete of a row the client already holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pend
  {
  Upsert(Value),
  Delete,
  }

/// Which metrics a `vehicle.metrics.list` subscription keeps (SPEC §33.5):
/// a prefix, or the exact names asked, or every one.
pub(crate) enum MetricFilter
  {
  Prefix(String),
  Names(std::collections::HashSet<String>),
  }

/// Whether a frame fits the subscription's outbound byte budget.
pub(crate) enum Admit
  {
  Take,
  Stop,
  }

/// A frame is admitted while it fits. The first frame may exceed the cap on
/// its own (it is also bounded by the outbound message cap). A later frame
/// that would pass the cap is refused so the queue cannot grow without bound.
pub(crate) fn admit(queued: usize, bytes: usize, cap: usize) -> Admit
  {
  if queued > 0 && queued.saturating_add(bytes) > cap
    {
    Admit::Stop
    }
  else
    {
    Admit::Take
    }
  }

/// Splits a snapshot into per-key rows: a list response keyed by the id
/// field, or a single-resource snapshot keyed on its own name.
pub(crate) fn rows_of(list: bool, key: &str, snapshot: &Value) -> BTreeMap<String, Value>
  {
  let mut rows = BTreeMap::new();
  if list
    {
    if let Some(items) = snapshot.get("items").and_then(Value::as_array)
      {
      for item in items
        {
        if let Some(id) = item.get(key).and_then(Value::as_str)
          {
          rows.insert(id.to_string(), item.clone());
          }
        }
      }
    }
  else
    {
    rows.insert(key.to_string(), snapshot.clone());
    }
  rows
  }

/// Apply one metrics event. Returns how many rows the event touched.
/// The `v2.*` metrics only hold MP record fields that have no v3 metric, to
/// render MP records again (SPEC §7.1). They are of no use to people, so
/// `vehicle.metrics.list` and its stream leave them out (owner, 2026-12-19).
pub(crate) fn internal_metric(name: &str) -> bool
  {
  name == "v2" || name.starts_with("v2.")
  }

/// Folds one hub event into the pending changes: metric upserts and
/// deletes for the subscription's filter, skipping rows that would not
/// change what the client holds. Returns how many rows the event touched.
pub(crate) fn apply_metrics(sent: &BTreeMap<String, Value>, pending: &mut BTreeMap<String, Pend>, event: &Event, filter: Option<&MetricFilter>, admin: bool) -> u64
  {
  let Event::Metrics
    {
    set,
    del,
    ..
    } = event
  else
    {
    return 0;
    };
  let mut touched = 0;
  for view in set
    {
    let Some(name) = metric_path_to_name(&view.path).filter(|name| !internal_metric(name))
      else
      {
      continue;
      };
    if !filter_keeps(filter, &name)
      {
      continue;
      }
    let row = metric_row(&name, view, admin);
    if current(sent, pending, &name).is_some_and(|have| have == &row)
      {
      continue;
      }
    pending.insert(name, Pend::Upsert(row));
    touched += 1;
    }
  for name in del
    {
    let Some(name) = metric_path_to_name(name).filter(|name| !internal_metric(name))
      else
      {
      continue;
      };
    if !filter_keeps(filter, &name)
      {
      continue;
      }
    if current(sent, pending, &name).is_none()
      {
      continue;
      }
    pending.insert(name, Pend::Delete);
    touched += 1;
    }
  touched
  }

/// Whether the subscription's filter keeps the metric: the asked prefix,
/// one of the exact names, or everything when there is no filter.
fn filter_keeps(filter: Option<&MetricFilter>, name: &str) -> bool
  {
  match filter
    {
    Some(MetricFilter::Prefix(prefix)) => name.starts_with(prefix.as_str()),
    Some(MetricFilter::Names(names)) => names.contains(name),
    None => true,
    }
  }

/// The row a client currently holds: the pending change if any, else the
/// last committed row.
fn current<'a>(sent: &'a BTreeMap<String, Value>, pending: &'a BTreeMap<String, Pend>, key: &str) -> Option<&'a Value>
  {
  match pending.get(key)
    {
    Some(Pend::Delete) => None,
    Some(Pend::Upsert(row)) => Some(row),
    None => sent.get(key),
    }
  }

/// One metrics stream row: name, value, update time and staleness, plus
/// the source for an admin (SPEC §7.1).
fn metric_row(name: &str, view: &MetricView, admin: bool) -> Value
  {
  let mut body = json!(
    {
    "name": name,
    "value": view.entry.value,
    "updated": rfc3339(view.entry.updated),
    "stale": view.entry.stale,
    });
  if admin
    {
    body["source"] = json!(source_name(view.entry.source));
    }
  body
  }

/// The stream name of a metric source, as `vehicle.metrics.list` reports it.
fn source_name(source: Source) -> &'static str
  {
  match source
    {
    Source::Mp => "mp",
    Source::Mqtt => "mqtt",
    Source::Democar => "demo",
    Source::Server => "server",
    Source::Store => "store",
    }
  }

/// The stream `changes` frames for the pending rows: `add` for new keys,
/// `replace` and `delete` for rows the client holds.
pub(crate) fn changes_of(sent: &BTreeMap<String, Value>, pending: &BTreeMap<String, Pend>) -> Vec<Value>
  {
  let mut changes = Vec::new();
  for (key, pend) in pending
    {
    match pend
      {
      Pend::Delete =>
        {
        if sent.contains_key(key)
          {
          changes.push(json!({"delete": {"key": key}}));
          }
        }
      Pend::Upsert(row) =>
        {
        if sent.contains_key(key)
          {
          changes.push(json!({"replace": {"key": key, "row": row}}));
          }
        else
          {
          changes.push(json!({"add": {"key": key, "row": row}}));
          }
        }
      }
    }
  changes
  }

/// Moves the pending changes into the sent map, after the frame went out.
pub(crate) fn commit(sent: &mut BTreeMap<String, Value>, pending: &BTreeMap<String, Pend>)
  {
  for (key, pend) in pending
    {
    match pend
      {
      Pend::Delete =>
        {
        sent.remove(key);
        }
      Pend::Upsert(row) =>
        {
        sent.insert(key.clone(), row.clone());
        }
      }
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;
  use ovms_core::
    {
    MetricEntry,
    };

  /// A metric view fixture with a fixed update time and the MP source.
  fn view(path: &str, value: &str) -> MetricView
    {
    MetricView
      {
      path: path.to_string(),
      entry: MetricEntry
        {
        value: value.to_string(),
        updated: 1_700_000_000_000,
        source: Source::Mp,
        stale: false,
        },
      }
    }

  #[test]
  fn queue_never_exceeds_its_cap()
    {
    let cap = 100;
    let mut queued = 0;
    for bytes in [40, 40, 40, 40]
      {
      match admit(queued, bytes, cap)
        {
        Admit::Take => queued += bytes,
        Admit::Stop => {}
        }
      assert!(queued <= cap, "{queued}");
      }
    assert_eq!(queued, 80);
    }

  #[test]
  fn one_metric_change_touches_one_row()
    {
    let mut sent = BTreeMap::new();
    for index in 0..2048
      {
      let name = format!("v.m.{index:04}");
      sent.insert(name.clone(), json!({"name": name, "value": "0", "updated": "1970-01-01T00:00:00Z", "stale": false}));
      }
    let mut pending = BTreeMap::new();
    let event = Event::Metrics
      {
      set: vec![view("v/m/0007", "1")],
      del: Vec::new(),
      source: ovms_core::Source::Server,
      };
    let touched = apply_metrics(&sent, &mut pending, &event, None, false);
    assert_eq!(touched, 1);
    assert_eq!(pending.len(), 1);
    commit(&mut sent, &pending);
    assert_eq!(sent.get("v.m.0007").and_then(|row| row.get("value")).and_then(Value::as_str), Some("1"));
    assert_eq!(sent.len(), 2048);
    }

  #[test]
  fn v2_metrics_never_reach_the_stream()
    {
    let sent = BTreeMap::new();
    let mut pending = BTreeMap::new();
    let event = Event::Metrics
      {
      set: vec![view("v2/S/10", "x"), view("v/b/soc", "80")],
      del: vec!["v2/D/2".to_string()],
      source: ovms_core::Source::Server,
      };
    let touched = apply_metrics(&sent, &mut pending, &event, None, false);
    assert_eq!(touched, 1);
    assert_eq!(pending.keys().cloned().collect::<Vec<_>>(), ["v.b.soc"]);
    assert!(internal_metric("v2.S.1") && internal_metric("v2") && !internal_metric("v2x.a") && !internal_metric("v.b.soc"));
    }
  }
