// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The lag resync of a hub subscription (SPEC §8.1, E6): after a broadcast
//! lag the subscriber gets, beside the metrics snapshot, the presence and
//! the notifications the hub kept in memory.

use ovms_core::
  {
  CoreLimits,
  Event,
  Hubs,
  LiveStore,
  LiveWrite,
  MetricEntry,
  Notification,
  NotifyKind,
  Recv,
  Source,
  UplinkKind,
  };

/// The hub broadcast holds 128 events (`hub.rs`); a subscriber more than a
/// broadcast behind takes the resync. The constant is private, so the flood
/// here spells the number out.
const FLOOD: usize = 128 + 8;

/// The test's alert notification, with the fixed texts the assertions read.
fn note(text: &str) -> Notification
  {
  Notification
    {
    kind: NotifyKind::Alert,
    subtype: "v2.alert".to_string(),
    text: text.to_string(),
    at: 1,
    id: String::new(),
    }
  }

/// A lagged subscriber's resync carries presence and the hub's notifications
/// (SPEC §8.1, E6). The normal path first: a subscriber that keeps up gets
/// its events one by one, no resync.
#[tokio::test]
async fn lag_resync_includes_notifications()
  {
  let hubs = Hubs::new();
  let live = LiveStore::new();
  let limits = CoreLimits::default();
  let mut sub = hubs.subscribe("Alice", "DEMO", live.clone());
  // Normal path first: an event that arrives in time is an Event.
  hubs.emit("Alice", "DEMO", Event::Metrics
    {
    set: Vec::new(),
    del: Vec::new(),
    source: Source::Server,
    });
  match sub.recv().await
    {
    Recv::Event(_) =>
      {
      }
    other => panic!("expected an event, got {other:?}"),
    }
  // Now the lag: the module is connected, an alert sits in the hub's
  // memory, and more than a broadcast of metric events floods the channel.
  hubs.attach("Alice", "DEMO", UplinkKind::Mp, Some("10.0.0.1".to_string()), 2);
  hubs.push_notification("Alice", "DEMO", note("Brake system fault – service now"));
  for index in 0..FLOOD
    {
    live.set("ovms/Alice/DEMO/metric/v/b/soc", Some(LiveWrite::Metric(MetricEntry
      {
      value: index.to_string(),
      updated: index as i64,
      source: Source::Server,
      stale: false,
      })), &limits).unwrap();
    hubs.emit("Alice", "DEMO", Event::Metrics
      {
      set: Vec::new(),
      del: Vec::new(),
      source: Source::Server,
      });
    }
  match sub.recv().await
    {
    Recv::Resync(resync) =>
      {
      // The metrics snapshot comes with the resync.
      assert!(!resync.items.is_empty(), "resync carries a metrics snapshot");
      // Presence: the module is connected.
      assert_eq!(resync.uplink, UplinkKind::Mp, "resync carries the module presence");
      // The notifications the hub kept through the gap.
      assert!(resync.notes.iter().any(|item| item.text == "Brake system fault – service now"), "{:?}", resync.notes);
      }
    other => panic!("expected a resync, got {other:?}"),
    }
  }
