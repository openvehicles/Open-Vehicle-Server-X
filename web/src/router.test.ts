// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { expect, it } from "vitest";
import { href, parsePath, placeAfterSignIn } from "./router";

it("the sessions route", () =>
  {
  expect(parsePath("/account/sessions")).toEqual({ name: "account", tab: "sessions" });
  // The plain account route stays itself.
  expect(parsePath("/account")).toEqual({ name: "account", tab: "profile" });
  expect(parsePath("/account/security")).toEqual({ name: "account", tab: "security" });
  expect(parsePath("/account/keys")).toEqual({ name: "account", tab: "keys" });
  // Any other account path is still the one account page.
  expect(parsePath("/account/other")).toEqual({ name: "account", tab: "profile" });
  expect(href({ name: "account", tab: "sessions" })).toBe("/account/sessions");
  expect(href({ name: "account", tab: "security" })).toBe("/account/security");
  expect(href({ name: "account", tab: "keys" })).toBe("/account/keys");
  expect(href({ name: "account", tab: "profile" })).toBe("/account");
  });

it("the verify-target route is public", () =>
  {
  expect(parsePath("/verify-target")).toEqual({ name: "verify-target" });
  expect(parsePath("/verify-target?token=abc")).toEqual({ name: "verify-target" });
  expect(href({ name: "verify-target" })).toBe("/verify-target");
  expect(placeAfterSignIn({ name: "verify-target" }, false)).toEqual({ name: "vehicles" });
  });

it("parsePath survives bad escape", () =>
  {
  expect(() => parsePath("/vehicles/%E0%A4%A")).not.toThrow();
  const place = parsePath("/vehicles/%E0%A4%A");
  expect(place.name).toBe("vehicle");
  if (place.name === "vehicle")
    {
    expect(place.id).toBe("%E0%A4%A");
    expect(place.tab).toBe("status");
    }
  expect(parsePath("/vehicles/DEMO/shell")).toEqual({ name: "vehicle", id: "DEMO", tab: "shell" });
  expect(parsePath("/vehicles/DEMO/history")).toEqual({ name: "vehicle", id: "DEMO", tab: "history" });
  });

it("the old tab names keep working as aliases", () =>
  {
  // `notify` is now `notifications`, `vehicle` (the settings tab) is now
  // `settings`.
  expect(parsePath("/vehicles/DEMO/notify")).toEqual({ name: "vehicle", id: "DEMO", tab: "notifications" });
  expect(parsePath("/vehicles/DEMO/vehicle")).toEqual({ name: "vehicle", id: "DEMO", tab: "settings" });
  expect(parsePath("/vehicles/DEMO/notifications")).toEqual({ name: "vehicle", id: "DEMO", tab: "notifications" });
  expect(parsePath("/vehicles/DEMO/settings")).toEqual({ name: "vehicle", id: "DEMO", tab: "settings" });
  expect(href({ name: "vehicle", id: "DEMO", tab: "notifications" })).toBe("/vehicles/DEMO/notifications");
  expect(href({ name: "vehicle", id: "DEMO", tab: "settings" })).toBe("/vehicles/DEMO/settings");
  });

// The Summaries tab's address is the query form the ticket posts link to
// (SPEC §26.13: `/vehicles/{id}?tab=summaries&summary={sid}`), with the
// path form reading the same; the selected summary rides beside the tab.
it("the summaries tab rides in the query with the selected summary", () =>
  {
  expect(parsePath("/vehicles/DEMO?tab=summaries&summary=12")).toEqual({ name: "vehicle", id: "DEMO", tab: "summaries", summary: "12" });
  expect(parsePath("/vehicles/DEMO?tab=summaries")).toEqual({ name: "vehicle", id: "DEMO", tab: "summaries" });
  // The path form of the same tab, without a selection.
  expect(parsePath("/vehicles/DEMO/summaries")).toEqual({ name: "vehicle", id: "DEMO", tab: "summaries" });
  // Another `?tab=` value is ignored; the path part decides.
  expect(parsePath("/vehicles/DEMO?tab=metrics")).toEqual({ name: "vehicle", id: "DEMO", tab: "status" });
  expect(parsePath("/vehicles/DEMO/history?tab=summaries&summary=3")).toEqual({ name: "vehicle", id: "DEMO", tab: "history" });
  // Round trip: the link the first ticket post carries opens the exact
  // summary.
  expect(href({ name: "vehicle", id: "DEMO", tab: "summaries" })).toBe("/vehicles/DEMO?tab=summaries");
  expect(href({ name: "vehicle", id: "DEMO", tab: "summaries", summary: "12" })).toBe("/vehicles/DEMO?tab=summaries&summary=12");
  // The selection never leaks onto another tab's address.
  expect(href({ name: "vehicle", id: "DEMO", tab: "shell" })).toBe("/vehicles/DEMO/shell");
  });

it("admin sections are route-backed", () =>
  {
  expect(parsePath("/admin")).toEqual({ name: "admin", section: "users" });
  expect(parsePath("/admin/users")).toEqual({ name: "admin", section: "users" });
  expect(parsePath("/admin/vehicles")).toEqual({ name: "admin", section: "vehicles" });
  expect(parsePath("/admin/server")).toEqual({ name: "admin", section: "server" });
  // SPEC §33.12: the broadcast section.
  expect(parsePath("/admin/broadcast")).toEqual({ name: "admin", section: "broadcast" });
  expect(parsePath("/admin/users/bob")).toEqual({ name: "admin", section: "users", user: "bob" });
  // An unknown admin path falls back to the users section.
  expect(parsePath("/admin/nonsense")).toEqual({ name: "admin", section: "users" });
  });

it("the admin search text rides in the URL", () =>
  {
  expect(parsePath("/admin/users?q=demo")).toEqual({ name: "admin", section: "users", q: "demo" });
  expect(parsePath("/admin/vehicles?q=DEMO%20car")).toEqual({ name: "admin", section: "vehicles", q: "DEMO car" });
  expect(parsePath("/admin/users/bob?q=x")).toEqual({ name: "admin", section: "users", user: "bob", q: "x" });
  expect(parsePath("/admin/users")).toEqual({ name: "admin", section: "users" });
  expect(href({ name: "admin", section: "users" })).toBe("/admin/users");
  expect(href({ name: "admin", section: "users", user: "bob" })).toBe("/admin/users/bob");
  expect(href({ name: "admin", section: "vehicles", q: "DEMO car" })).toBe("/admin/vehicles?q=DEMO%20car");
  expect(href({ name: "admin", section: "server" })).toBe("/admin/server");
  expect(href({ name: "admin", section: "broadcast" })).toBe("/admin/broadcast");
  });

it("the forum admin page is a forum view at /forum/admin", () =>
  {
  expect(parsePath("/forum/admin")).toEqual({ name: "forum", at: { view: "admin" } });
  expect(href({ name: "forum", at: { view: "admin" } })).toBe("/forum/admin");
  // The My OVMS admin section is untouched.
  expect(parsePath("/admin")).toEqual({ name: "admin", section: "users" });
  });

it("usernames survive percent-encoding on the user route", () =>
  {
  expect(href({ name: "admin", section: "users", user: "a/b" })).toBe("/admin/users/a%2Fb");
  expect(parsePath("/admin/users/a%2Fb")).toEqual({ name: "admin", section: "users", user: "a/b" });
  });

it("deep link survives sign-in", () =>
  {
  const asked = parsePath("/vehicles/DEMO/shell");
  expect(placeAfterSignIn(asked, false)).toEqual(asked);
  expect(placeAfterSignIn(asked, true)).toEqual({ name: "password" });
  expect(placeAfterSignIn({ name: "sign-in" }, false)).toEqual({ name: "vehicles" });
  });
