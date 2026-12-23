// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { Row } from "../rpc";
import type { Tab } from "../router";

// One decision for the whole vehicle page (SPEC §15): which tabs the caller
// sees, and whether the command controls show. The contract's `Vehicle.access`
// is `owner`, `admin` or `grant`, with `grant` holding `{id, perms,
// expires_at, owner}`. A server that predates the member sends neither, so
// the view is derived from the account and the vehicle's owner.
export type VehicleAccess = "owner" | "admin" | "grant" | "viewer";

export type VehicleAccessView =
  {
  access: VehicleAccess;
  canCommand: boolean;
  };

// The owner and admin see everything, the Access tab included; without the
// command right (a denied command, SPEC §7.4) the Shell tab and the Settings
// tab hide, as they always have. A grantee sees the read tabs — Status,
// Metrics, History and the Summaries tab (SPEC §8.6, a grantee with an
// active grant may read the summaries) — and `command` adds the Shell tab
// and the command buttons. The legacy viewer (an old server, a read-only
// reach it cannot name) keeps the old tabs without Shell, Settings or
// Access; an old server has no summaries to read either.
const OWNER_TABS: Tab[] = ["status", "metrics", "shell", "summaries", "history", "apps", "notifications", "access", "settings"];
const OWNER_LIMITED_TABS: Tab[] = ["status", "metrics", "summaries", "history", "apps", "notifications", "access"];
const GRANT_COMMAND_TABS: Tab[] = ["status", "metrics", "shell", "summaries", "history"];
const GRANT_READ_TABS: Tab[] = ["status", "metrics", "history", "summaries"];
const VIEWER_TABS: Tab[] = ["status", "metrics", "history", "apps", "notifications"];

// The value as a row, or null when it is not an object.
function rowOf(value: unknown): Row | null
  {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Row : null;
  }

// The grant's `perms` string, empty when there is no grant.
function grantPerms(grant: unknown): string
  {
  const row = rowOf(grant);
  return row !== null && typeof row.perms === "string" ? row.perms : "";
  }

// `perms` is `read` or `read,command`; anything else reads as read-only.
export function grantAllowsCommand(grant: unknown): boolean
  {
  return grantPerms(grant).split(",").map((item) => item.trim()).includes("command");
  }

// The caller's relation to the vehicle. `access` and `grant` come from the
// server when it sends them; an older server is read from `username` (the
// vehicle's owner) and the account's admin flag.
export function accessView(vehicle: Row | null, account: { username: string; admin: boolean } | null): VehicleAccessView
  {
  if (vehicle === null)
    {
    return { access: "viewer", canCommand: false };
    }
  const grant = rowOf(vehicle.grant);
  if (vehicle.access === "grant" || grant !== null)
    {
    return { access: "grant", canCommand: grantAllowsCommand(grant) };
    }
  if (vehicle.access === "owner" || vehicle.access === "admin")
    {
    return { access: vehicle.access, canCommand: true };
    }
  if (account?.admin)
    {
    return { access: "admin", canCommand: true };
    }
  const owner = typeof vehicle.username === "string" ? vehicle.username.toLowerCase() : "";
  if (owner !== "" && account !== null && owner === account.username.toLowerCase())
    {
    return { access: "owner", canCommand: true };
    }
  return { access: "viewer", canCommand: false };
  }

// The tab set for one vehicle and caller: the owner and admin get the full
// page with Access, minus Shell and Settings while the command right is
// denied; a grantee gets the read view with the Summaries tab (SPEC §8.6),
// and Shell only under the `command` permission.
export function vehicleTabs(view: VehicleAccessView): Tab[]
  {
  if (view.access === "grant")
    {
    return view.canCommand ? GRANT_COMMAND_TABS : GRANT_READ_TABS;
    }
  if (view.access === "viewer")
    {
    return VIEWER_TABS;
    }
  return view.canCommand ? OWNER_TABS : OWNER_LIMITED_TABS;
  }
