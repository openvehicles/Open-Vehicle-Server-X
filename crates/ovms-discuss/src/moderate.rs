// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! "Delete as spammer" (SPEC section 26.7): a moderator or an admin deletes
//! the user's forum threads and posts first, then the account through the
//! normal removal. Refused for an admin target and for oneself.

/// Why "Delete as spammer" was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum SpammerRefusal
  {
  /// The actor is not a moderator and not an admin.
  NotModerator,
  /// The target is an admin.
  AdminTarget,
  /// The target is a moderator.
  ModeratorTarget,
  /// The actor is the target.
  SelfTarget,
  }

/// Whether the actor may delete the target as a spammer. The check is pure
/// so the route and the tests share it: a moderator or an admin, never a
/// moderator or an admin target, never oneself.
pub fn may_delete_as_spammer(actor_id: i64, actor_moderator: bool, actor_admin: bool, target_id: i64, target_moderator: bool, target_admin: bool) -> Result<(), SpammerRefusal>
  {
  if actor_id == target_id
    {
    return Err(SpammerRefusal::SelfTarget);
    }
  if target_admin
    {
    return Err(SpammerRefusal::AdminTarget);
    }
  if target_moderator
    {
    return Err(SpammerRefusal::ModeratorTarget);
    }
  if !actor_moderator && !actor_admin
    {
    return Err(SpammerRefusal::NotModerator);
    }
  Ok(())
  }
