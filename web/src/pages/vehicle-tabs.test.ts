// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { describe, expect, it } from "vitest";
import { accessView, grantAllowsCommand, vehicleTabs } from "./vehicle-tabs";
import type { Row } from "../rpc";

// SPEC §15: one function decides the tab set. The owner and admin get the
// full page with Access; a grantee gets Status, Metrics and History, with
// Shell only under the `command` permission.
describe("vehicleTabs", () =>
  {
  it("vehicleTabs owner admin grant read grant command", () =>
    {
    expect(vehicleTabs({ access: "owner", canCommand: true })).toEqual(
      ["status", "metrics", "shell", "summaries", "history", "apps", "notifications", "access", "settings"],
      );
    expect(vehicleTabs({ access: "admin", canCommand: true })).toEqual(
      ["status", "metrics", "shell", "summaries", "history", "apps", "notifications", "access", "settings"],
      );
    expect(vehicleTabs({ access: "grant", canCommand: false })).toEqual(
      ["status", "metrics", "history", "summaries"],
      );
    expect(vehicleTabs({ access: "grant", canCommand: true })).toEqual(
      ["status", "metrics", "shell", "summaries", "history"],
      );
    });

  it("the access view comes from Vehicle.access and falls back on an old server", () =>
    {
    const owner: Row = { id: "DEMO", username: "alice" };
    const granted: Row =
      {
      id: "DEMO",
      username: "alice",
      access: "grant",
      grant: { id: "g1", perms: "read", expires_at: "2026-12-19T08:30:00Z", owner: "alice" },
      };
    expect(accessView(owner, { username: "alice", admin: false })).toEqual({ access: "owner", canCommand: true });
    expect(accessView(owner, { username: "bob", admin: true })).toEqual({ access: "admin", canCommand: true });
    expect(accessView(granted, { username: "helper", admin: false })).toEqual({ access: "grant", canCommand: false });
    // An old server sends neither member: the owner is read from username.
    const legacy: Row = { id: "DEMO", username: "alice" };
    expect(accessView(legacy, { username: "helper", admin: false })).toEqual({ access: "viewer", canCommand: false });
    expect(accessView(null, null)).toEqual({ access: "viewer", canCommand: false });
    // A denied command hides the Shell and Settings tabs of an owner, the
    // way the command denial always has (SPEC §7.4). The Summaries tab
    // stays: reading it needs no command right (SPEC §8.6).
    expect(vehicleTabs({ access: "owner", canCommand: false })).toEqual(
      ["status", "metrics", "summaries", "history", "apps", "notifications", "access"],
      );
    });

  it("grant perms read and read,command", () =>
    {
    expect(grantAllowsCommand({ perms: "read" })).toBe(false);
    expect(grantAllowsCommand({ perms: "read,command" })).toBe(true);
    expect(grantAllowsCommand(undefined)).toBe(false);
    expect(grantAllowsCommand({ perms: "read, command" })).toBe(true);
    });

  // SPEC §8.6: the summaries are read by the owner, admins and a grantee
  // with an active grant. The legacy viewer (an old server's read-only
  // reach) keeps the old tabs; an old server has no summaries either.
  it("vehicleTabs keeps the summaries tab from a legacy viewer", () =>
    {
    expect(vehicleTabs({ access: "viewer", canCommand: false })).toEqual(
      ["status", "metrics", "history", "apps", "notifications"],
      );
    });
  });
