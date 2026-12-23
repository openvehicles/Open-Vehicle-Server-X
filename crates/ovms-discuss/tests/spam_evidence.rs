// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! D12 (SPEC §30): the StopForumSpam evidence of "Delete as spammer"
//! carries no moderator name.

#[test]
fn sfs_evidence_has_no_moderator_name()
  {
  let evidence = ovms_discuss::api_forum::spam_evidence();
  assert!(evidence.contains("spammer"), "the evidence says what happened: {evidence}");
  // No interpolated name, no "by <moderator>".
  assert!(!evidence.contains('{'), "no format placeholder in the evidence: {evidence}");
  assert!(!evidence.contains(" by "), "no moderator name in the evidence: {evidence}");
  }
