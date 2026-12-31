// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The standard-metric names file (SPEC §7.1, §33.10). The web UI imports
//! `docs/api/metrics.json` at build time, so the file must keep the shape
//! the generator promises: one `metrics` member, every standard metric
//! once, sorted by name, with a known type and a non-empty label.

use serde_json::Value;

/// The type words of SPEC §33.10, taken from the firmware metric classes.
const TYPES: [&str; 6] = ["bool", "int", "float", "string", "vector", "set"];

#[test]
fn metrics_file_lists_every_standard_metric()
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/metrics.json");
  let text = std::fs::read_to_string(&path).expect("read docs/api/metrics.json");
  let document: Value = serde_json::from_str(&text).expect("parse docs/api/metrics.json");

  // One object with one member: the metrics array.
  let object = document.as_object().expect("metrics.json holds one object");
  assert_eq!(object.len(), 1, "metrics.json holds only the metrics member, got {:?}", object.keys().collect::<Vec<_>>());
  let metrics = object["metrics"].as_array().expect("metrics is an array");

  // All 207 standard metrics, each exactly once and sorted by name.
  assert_eq!(metrics.len(), 207, "metrics.json lists {} metrics, need 207", metrics.len());
  let mut names: Vec<&str> = Vec::with_capacity(metrics.len());
  for metric in metrics
    {
    let row = metric.as_object().expect("one object per metric");
    // No member but the four of section 33.10.
    let members: std::collections::BTreeSet<&String> = row.keys().collect();
    let expected: std::collections::BTreeSet<&str> = ["name", "type", "unit", "label"].into_iter().collect();
    assert_eq!(members.len(), 4, "metric holds the four members, got {:?}", members);
    for member in members
      {
      assert!(expected.contains(member.as_str()), "unexpected member {} in a metric", member);
      }

    let name = row["name"].as_str().expect("name is a string");
    assert!(!name.is_empty(), "empty metric name");

    let kind = row["type"].as_str().expect("type is a string");
    assert!(TYPES.contains(&kind), "unknown type {} for {}", kind, name);

    // The unit is null or a non-empty unit text.
    match row.get("unit")
      {
      None | Some(Value::Null) =>
        {
        }
      Some(unit) =>
        {
        let unit = unit.as_str().unwrap_or_else(|| panic!("unit of {} is not a string or null", name));
        assert!(!unit.is_empty(), "empty unit text for {}", name);
        }
      }

    let label = row["label"].as_str().unwrap_or_else(|| panic!("label of {} is not a string", name));
    assert!(!label.trim().is_empty(), "empty label for {}", name);

    names.push(name);
    }
  let mut sorted = names.clone();
  sorted.sort();
  assert_eq!(names, sorted, "metric names are not sorted by name");
  }
