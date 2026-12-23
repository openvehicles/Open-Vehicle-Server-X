// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the client-side list filter: AND of words over OR of fields,
// case- and diacritic-insensitive.

import { expect, it } from "vitest";
import { matches, useFilter } from "./use-filter";

it("matches case-insensitively", () =>
  {
  expect(matches("bob", ["Bob", "bob@example.org"])).toBe(true);
  expect(matches("BOB", ["bob@example.org"])).toBe(true);
  expect(matches("bob", ["alice"])).toBe(false);
  });

it("requires every word (AND of words) in any field (OR of fields)", () =>
  {
  expect(matches("bob demo", ["bob@example.org", "DEMO"])).toBe(true);
  expect(matches("bob demo", ["bob@example.org", "CAR1"])).toBe(false);
  expect(matches("bob   demo ", ["demo", "bob"])).toBe(true);
  });

it("treats null and missing fields as no match, not as a match-all", () =>
  {
  expect(matches("bob", [null, undefined])).toBe(false);
  expect(matches("bob", [null, "bob"])).toBe(true);
  });

it("ignores diacritics", () =>
  {
  expect(matches("bjorn", ["Björn"])).toBe(true);
  expect(matches("bjorn", ["Bjørn"])).toBe(true);
  expect(matches("bjørn", ["Bjorn"])).toBe(true);
  expect(matches("strasse", ["Straße"])).toBe(true);
  expect(matches("børn", ["bjorn"])).toBe(false);
  });

it("an empty query matches everything", () =>
  {
  expect(matches("   ", ["anything"])).toBe(true);
  });

it("useFilter filters a list by the named fields", () =>
  {
  const items =
    [
    { id: "1", name: "Alpha", note: null },
    { id: "2", name: "Beta", note: "demo car" },
    { id: "3", name: "Gamma", note: "parked" },
    ];
  const result = useFilter(items, "demo", (item) => [item.name, item.note]);
  expect(result).toEqual([{ id: "2", name: "Beta", note: "demo car" }]);
  expect(useFilter(items, "", (item) => [item.name, item.note]).length).toBe(3);
  });
