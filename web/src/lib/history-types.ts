// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The history record types, named (round ui7, item 5). The single-letter
// codes are the module's v2 messages, stored once per message for a day
// (`[history] log_records_seconds`, the Perl `[log] history` feature;
// SPEC §7.5). The `*-…` types are the server's own bookkeeping; the `*`
// stands for the vehicle id prefix the server writes. Any other type shows
// as it is stored.

const CODES: Record<string, string> =
  {
  S: "Status (S)",
  D: "Environment (D)",
  L: "Location (L)",
  F: "Firmware (F)",
  W: "Tyres, old format (W)",
  Y: "Tyres (Y)",
  X: "Generator (X)",
  };

// Patterns with a leading `*` match any prefix (the vehicle id).
const PATTERNS: [string, string][] =
  [
  ["*-OVM-ServerLogs", "Server log"],
  ["*-OVM-DebugCrash", "Crash reports"],
  ["*-OVM-Utilisation", "Data usage"],
  ["*-LOG-Trip", "Trip log"],
  ["*-LOG-Grid", "Grid log"],
  ["*-Log-Notification", "Notifications"],
  ];

// The friendly name of one type, with the raw code kept in it for the
// module's messages ("Status (S)"); an unknown type passes through.
export function historyTypeName(type: string): string
  {
  if (Object.hasOwn(CODES, type))
    {
    return CODES[type];
    }
  for (const [pattern, name] of PATTERNS)
    {
    if (type.endsWith(pattern.slice(1)))
      {
      return name;
      }
    }
  return type;
  }

// The single-letter codes are the module's messages; everything else is a
// log of some kind. That is the picker's grouping.
export function isVehicleMessageType(type: string): boolean
  {
  return Object.hasOwn(CODES, type);
  }

export type HistoryTypeGroup =
  {
  label: string;
  types: string[];
  };

// The type picker's groups: "Vehicle messages" (the single-letter codes)
// and "Logs" (the rest), each sorted by friendly name. Empty groups are
// left out.
export function historyTypeGroups(types: string[]): HistoryTypeGroup[]
  {
  const byName = (left: string, right: string) => historyTypeName(left).localeCompare(historyTypeName(right));
  const groups: HistoryTypeGroup[] = [];
  const vehicle = types.filter(isVehicleMessageType).sort(byName);
  const logs = types.filter((type) => !isVehicleMessageType(type)).sort(byName);
  if (vehicle.length > 0)
    {
    groups.push({ label: "Vehicle messages", types: vehicle });
    }
  if (logs.length > 0)
    {
    groups.push({ label: "Logs", types: logs });
    }
  return groups;
  }
