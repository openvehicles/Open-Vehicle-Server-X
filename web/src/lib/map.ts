// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The `map` member of `api.get` (docs/api/http-v2.openapi.yaml, SPEC §15
// decision 20): the tile URL and attribution of the location card. `null`,
// or a member the server omits, means the map is off and the card shows
// the coordinates and the links as before.

export type MapView =
  {
  tileUrl: string;
  attribution: string;
  };

// The `map` member of an api.get answer as a MapView, or null when the map
// is off (no member, not an object, or no tile URL).
export function readMap(body: unknown): MapView | null
  {
  if (!body || typeof body !== "object" || Array.isArray(body))
    {
    return null;
    }
  const map = (body as Record<string, unknown>).map;
  if (!map || typeof map !== "object" || Array.isArray(map))
    {
    return null;
    }
  const row = map as Record<string, unknown>;
  const tileUrl = typeof row.tile_url === "string" ? row.tile_url : "";
  if (tileUrl === "")
    {
    return null;
    }
  return {
    tileUrl,
    attribution: typeof row.attribution === "string" ? row.attribution : "",
    };
  }
