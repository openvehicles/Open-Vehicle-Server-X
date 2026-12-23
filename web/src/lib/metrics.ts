// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { Row } from "../rpc";

// A read view over the live `vehicle.metrics.list` rows. Widgets ask by
// metric name and get a typed answer or a clean miss; nothing here talks
// to the network. Metric rows carry `name`, `value`, `updated` and the
// server's `stale` flag.
export type MetricBag =
  {
  num(name: string): number | null;
  str(name: string): string;
  bool(name: string): boolean | null;
  has(name: string): boolean;
  updated(name: string): string;
  stale(name: string): boolean;
  };

// Index the rows by name and return the read view over them; a later row
// for the same name wins.
export function readMetrics(rows: Row[]): MetricBag
  {
  const byName = new Map<string, Row>();
  for (const row of rows)
    {
    const name = typeof row.name === "string" ? row.name : "";
    if (name !== "")
      {
      byName.set(name, row);
      }
    }
  const find = (name: string): Row | undefined => byName.get(name);
  return {
    num(name: string): number | null
      {
      const row = find(name);
      if (!row)
        {
        return null;
        }
      const value = Number(row.value);
      return Number.isFinite(value) ? value : null;
      },
    str(name: string): string
      {
      const row = find(name);
      const value = row?.value;
      return value === null || value === undefined ? "" : String(value);
      },
    bool(name: string): boolean | null
      {
      const row = find(name);
      if (!row)
        {
        return null;
        }
      const value = row.value;
      if (value === true || value === 1 || value === "1" || value === "yes" || value === "true")
        {
        return true;
        }
      if (value === false || value === 0 || value === "0" || value === "no" || value === "false")
        {
        return false;
        }
      return null;
      },
    has(name: string): boolean
      {
      return byName.has(name);
      },
    updated(name: string): string
      {
      const row = find(name);
      return row !== undefined && typeof row.updated === "string" ? row.updated : "";
      },
    stale(name: string): boolean
      {
      return find(name)?.stale === true;
      },
    };
  }

// `withUnit` and `chargeText` lived in `pages/vehicle.tsx`; they are
// re-exported from there so the old imports keep working.
export function withUnit(value: string, unit: string): string
  {
  if (value === "" || value === "—")
    {
    return "—";
    }
  return `${value} ${unit}`;
  }

// The charge state with a different substate in brackets ("Charging (Topping)").
export function chargeText(state: string, substate: string): string
  {
  if (substate !== "" && substate !== "—" && substate !== state)
    {
    return `${state} (${substate})`;
    }
  return state;
  }
