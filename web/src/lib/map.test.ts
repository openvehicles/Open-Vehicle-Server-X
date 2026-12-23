// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins readMap over api.get's `map` member: the happy read, and the off
// states (null, missing, no tile URL).

import { expect, it } from "vitest";
import { readMap } from "./map";

it("reads the tile URL and the attribution", () =>
  {
  const view = readMap(
    {
    map: { tile_url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png", attribution: "© OpenStreetMap contributors" },
    });
  expect(view).toEqual(
    {
    tileUrl: "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
    attribution: "© OpenStreetMap contributors",
    });
  });

it("a null or missing map means the map is off", () =>
  {
  expect(readMap({ map: null })).toBeNull();
  expect(readMap({})).toBeNull();
  expect(readMap(null)).toBeNull();
  expect(readMap({ map: { attribution: "© OpenStreetMap contributors" } })).toBeNull();
  });
