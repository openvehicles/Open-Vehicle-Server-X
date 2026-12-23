// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Narrowing helpers over the JSON the RPC calls return: a single object
// row and the item list of a collection answer.

import type { Json, Row } from "./rpc";

// The value as an object row, or null when it is not one.
export function asRow(value: Json | null): Row | null
  {
  if (!value || typeof value !== "object" || Array.isArray(value))
    {
    return null;
    }
  return value;
  }

// The `items` of a list answer as object rows; anything else is an empty list.
export function rowsOf(data: Json | null): Row[]
  {
  if (!data || typeof data !== "object" || Array.isArray(data) || !Array.isArray(data.items))
    {
    return [];
    }
  return data.items.filter((item): item is Row => typeof item === "object" && item !== null && !Array.isArray(item));
  }
