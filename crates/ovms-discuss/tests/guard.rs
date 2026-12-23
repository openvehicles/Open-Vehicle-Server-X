// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The discussion operation tables are the contract's `x-feature`
//! operations (SPEC sections 17, 26.1, 26.3).

use std::collections::BTreeSet;

use ovms_discuss::ops::{DiscussOp, FORUM_OPERATIONS, SHARED_OPERATIONS, SUPPORT_OPERATIONS};
use serde_json::Value;

/// Contracted forum operations not served yet. A served one must leave.
const PLANNED_FORUM: &[&str] = &[
  ];

/// Contracted support operations not served yet.
const PLANNED_SUPPORT: &[&str] = &[
  ];

/// Contracted shared operations (`x-feature: "forum,support"`) not served yet.
const PLANNED_SHARED: &[&str] = &[
  ];

/// (id, METHOD, path) of every contract operation whose `x-feature` is
/// exactly `feature`.
fn contract(feature: &str) -> BTreeSet<(String, String, String)>
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v2.openapi.yaml");
  let text = std::fs::read_to_string(&path).expect("openapi");
  let doc: Value = serde_norway::from_str(&text).expect("yaml");
  let mut out = BTreeSet::new();
  for (path, item) in doc["paths"].as_object().expect("paths")
    {
    for (method, op) in item.as_object().expect("path item")
      {
      if op.get("x-feature").and_then(|value| value.as_str()) == Some(feature)
        && let Some(id) = op.get("operationId").and_then(|value| value.as_str())
        {
        out.insert((id.to_string(), method.to_ascii_uppercase(), path.clone()));
        }
      }
    }
  out
  }

/// The three-way comparison the operation tests share: the served table
/// against the contract, with `planned` the operations allowed to be
/// missing — and any served-but-planned row a failure to remove.
fn check(feature: &str, served: &[DiscussOp], planned: &[&str])
  {
  let file = contract(feature);
  let code: BTreeSet<(String, String, String)> = served.iter().map(|op| (op.id.to_string(), op.method.to_string(), op.path.to_string())).collect();
  let planned: BTreeSet<&str> = planned.iter().copied().collect();
  let ids: BTreeSet<&str> = file.iter().map(|row| row.0.as_str()).collect();
  let unknown: Vec<_> = planned.difference(&ids).collect();
  assert!(unknown.is_empty(), "{feature}: PLANNED names operations not in the contract: {unknown:?}");
  let done: Vec<_> = code.iter().filter(|row| planned.contains(row.0.as_str())).collect();
  assert!(done.is_empty(), "{feature}: served, remove from PLANNED: {done:?}");
  let missing: Vec<_> = file.iter().filter(|row| !planned.contains(row.0.as_str()) && !code.contains(*row)).collect();
  let extra: Vec<_> = code.difference(&file).collect();
  assert!(missing.is_empty(), "{feature}: in the contract, not served: {missing:?}");
  assert!(extra.is_empty(), "{feature}: served, not in the contract: {extra:?}");
  }

/// SPEC §30 D1, §31 N1: a forum handler reads a post or a thread by id only
/// through `forum_post` and `forum_thread`. A direct `store.post(` or
/// `store.thread(` call would return a ticket post to a forum operation.
///
/// The check fails on a planted call. A scratch copy of `src/api_forum.rs`
/// with one added line, `let _ = store.post(post_id).await;`, inside
/// `post_moderate` makes this test fail with
/// `api_forum.rs reads a post or a thread by a non-forum accessor`.
#[test]
fn forum_handlers_use_forum_accessors()
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api_forum.rs");
  let text = std::fs::read_to_string(&path).expect("api_forum.rs");
  let mut direct = Vec::new();
  for (number, line) in text.lines().enumerate()
    {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//")
      {
      continue;
      }
    if line.contains("store.post(") || line.contains("store.thread(") || line.contains(".post(post_id)")
      {
      direct.push(number + 1);
      }
    }
  assert!(direct.is_empty(), "api_forum.rs reads a post or a thread by a non-forum accessor at lines {direct:?}");
  }

#[test]
fn forum_operations_match_the_contract()
  {
  check("forum", FORUM_OPERATIONS, PLANNED_FORUM);
  }

#[test]
fn support_operations_match_the_contract()
  {
  check("support", SUPPORT_OPERATIONS, PLANNED_SUPPORT);
  }

#[test]
fn shared_operations_match_the_contract()
  {
  check("forum,support", SHARED_OPERATIONS, PLANNED_SHARED);
  }
