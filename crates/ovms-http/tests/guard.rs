// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The router's operation table is the OpenAPI document.

use std::collections::BTreeSet;

use ovms_http::OPERATIONS;
use serde_json::Value;

/// Operations that the contract describes and the router does not serve
/// yet. A planned operation need not be registered; once it is, it must
/// leave this list.
const PLANNED: [&str; 0] = [];

/// The built feature list (SPEC §17, §26.1). The guard reads it from the
/// `OVMS_BUILT_FEATURES` environment variable at test time: a
/// comma-separated list of the features the binary under test was built
/// with, for example `forum,support`; unset or empty means the default
/// build. `cargo test -p ovms-http` does not see the features of
/// `ovms-server-x` at compile time, so the runner sets the variable to
/// match its `--features` flag.
fn built_features() -> BTreeSet<String>
  {
  std::env::var("OVMS_BUILT_FEATURES").unwrap_or_default().split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_string).collect()
  }

/// An operation with `x-feature: <name>` is expected in the registry only
/// when that feature is built (SPEC §26.1). An operation without the
/// extension is always expected.
fn feature_built(feature: &str, built: &BTreeSet<String>) -> bool
  {
  // The discussion operations (`x-feature` forum, support, or
  // "forum,support") are served by `ovms-discuss` and checked against its
  // own tables there (crates/ovms-discuss/tests/guard.rs); this registry
  // holds only the operations of every build.
  let _ = built;
  feature.is_empty()
  }

/// One operation of the contract: the compared row plus its `x-feature`
/// name, empty when the extension is absent.
#[derive(Debug)]
struct FileOp
  {
  row: Row,
  feature: String,
  }

/// The operations of the OpenAPI document, with their `x-feature` names.
fn file_operations(doc: &Value) -> Vec<FileOp>
  {
  let mut out = Vec::new();
  let Some(paths) = doc["paths"].as_object()
    else
      {
      return out;
      };
  for (path, item) in paths
    {
    let Some(item) = item.as_object()
      else
        {
        continue;
        };
    for (method, op) in item
      {
      let Some(id) = op.get("operationId").and_then(|value| value.as_str())
        else
          {
          continue;
          };
      out.push(FileOp
        {
        row: Row
          {
          id: id.to_string(),
          method: method.to_ascii_uppercase(),
          path: path.clone(),
          websocket: op.get("x-websocket").and_then(|value| value.as_bool()).unwrap_or(false),
          subscribable: op.get("x-subscribable").and_then(|value| value.as_bool()).unwrap_or(false),
          access: op.get("x-access").and_then(|value| value.as_str()).unwrap_or("").to_string(),
          },
        feature: op.get("x-feature").and_then(|value| value.as_str()).unwrap_or("").to_string(),
        });
      }
    }
  out
  }

/// The rows the registry is expected to serve: every operation whose
/// `x-feature` is unset or names a built feature (SPEC §17).
fn expected_rows(ops: &[FileOp], built: &BTreeSet<String>) -> BTreeSet<Row>
  {
  ops.iter().filter(|op| feature_built(&op.feature, built)).map(|op| op.row.clone()).collect()
  }

#[test]
fn operations_match_the_contract()
  {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/http-v2.openapi.yaml");
  let text = std::fs::read_to_string(&path).expect("openapi");
  let doc: Value = serde_norway::from_str(&text).expect("yaml");
  let file_ops = file_operations(&doc);
  let built = built_features();
  let file = expected_rows(&file_ops, &built);
  let mut code = BTreeSet::new();
  for op in OPERATIONS
    {
    code.insert(Row
      {
      id: op.id.to_string(),
      method: op.method.as_str().to_string(),
      path: op.path.to_string(),
      websocket: op.websocket,
      subscribable: op.subscribable,
      access: op.access.to_string(),
      });
    }
  let planned: BTreeSet<&str> = PLANNED.iter().copied().collect();
  let contract_ids: BTreeSet<&str> = file.iter().map(|row| row.id.as_str()).collect();
  let registered_ids: BTreeSet<&str> = code.iter().map(|row| row.id.as_str()).collect();
  let unknown: Vec<_> = planned.difference(&contract_ids).collect();
  assert!(unknown.is_empty(), "PLANNED names operations that are not in the contract: {unknown:?}");
  let implemented: Vec<_> = planned.intersection(&registered_ids).collect();
  assert!(implemented.is_empty(), "implemented: remove it from PLANNED: {implemented:?}");
  let missing: Vec<_> = file.iter().filter(|row| !planned.contains(row.id.as_str()) && !code.contains(*row)).collect();
  let extra: Vec<_> = code.difference(&file).collect();
  assert!(missing.is_empty(), "in the contract, not the registry: {missing:?}");
  assert!(extra.is_empty(), "in the registry, not the contract: {extra:?}");
  }

/// The discussion operations (`x-feature`) are not this registry's: they
/// are left out in every build, and checked by ovms-discuss's guard.
#[test]
fn guard_x_feature_filter()
  {
  let doc: Value = serde_norway::from_str(
    r#"
paths:
  /api/v2/forum/categories:
    get:
      operationId: forum.categories.list
      x-feature: forum
  /api/v2/whoami:
    get:
      operationId: me.whoami
    "#,
    ).expect("yaml");
  let ops = file_operations(&doc);
  // The normal path first: the sample yields both operations.
  assert_eq!(ops.len(), 2, "{ops:?}");
  let mut built = BTreeSet::new();
  built.insert("forum".to_string());
  for features in [BTreeSet::new(), built]
    {
    let kept = expected_rows(&ops, &features);
    assert_eq!(kept.len(), 1, "a feature operation is never this registry's: {kept:?}");
    assert_eq!(kept.iter().next().map(|row| row.id.as_str()), Some("me.whoami"));
    }
  }

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
struct Row
  {
  id: String,
  method: String,
  path: String,
  websocket: bool,
  subscribable: bool,
  access: String,
  }

/// SPEC §30 D5: every operation in `ops.rs` either maps to an API-key
/// permission or is unauthenticated (`Authn::None`) or optional
/// (`Authn::Optional`, where the handler decides). An operation with
/// none of the three refuses every API key (`decide` returns `Forbidden`).
///
/// The check fails on a planted operation. Adding
/// `op("planted.unmapped", Method::GET, "/api/v2/planted", false, false, "read", Authn::Required)`
/// to `OPERATIONS` without a `permission_for` arm makes this test fail with
/// `no API-key mapping and not unauthenticated`.
#[test]
fn every_op_has_key_permission()
  {
  use ovms_auth::permission_for;
  use ovms_http::Authn;
  use ovms_http::INTERACTIVE_ONLY;
  let unmapped: Vec<&str> = OPERATIONS.iter().filter(|op| op.authn == Authn::Required && permission_for(op.id).is_none() && !INTERACTIVE_ONLY.contains(&op.id)).map(|op| op.id).collect();
  assert!(unmapped.is_empty(), "no API-key mapping and not unauthenticated: {unmapped:?}");
  }
