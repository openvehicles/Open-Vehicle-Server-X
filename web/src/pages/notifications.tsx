// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef } from "react";
import { toast } from "sonner";
import type { Row } from "../rpc";
import { useSession } from "../session";
import { useSubscription, type SubState } from "../use-subscription";

// The live core notifications of a vehicle (`vehicle.notifications.list`,
// SPEC §7.3, §26.14). The page subscribes once; the Notifications tab
// shows the notification history (live rows merged over the stored pages),
// and the toasts announce every live one. With a history backend the
// stored rows are `*-Log-Notification` records; without one the hub keeps
// only the last 50 per vehicle, in memory.

// The record's time of day as HH:MM:SSZ, "" when it does not parse.
export function clock(at: string): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  return `${new Date(parsed).toISOString().slice(11, 19)}Z`;
  }

// Newest first by `at`, the id as the tiebreak.
export function newestFirst(rows: Row[]): Row[]
  {
  return [...rows].sort((left, right) =>
    {
    const a = String(right.at ?? "");
    const b = String(left.at ?? "");
    if (a < b)
      {
      return -1;
      }
    if (a > b)
      {
      return 1;
      }
    const leftId = String(left.id ?? "");
    const rightId = String(right.id ?? "");
    if (leftId < rightId)
      {
      return -1;
      }
    if (leftId > rightId)
      {
      return 1;
      }
    return 0;
    });
  }

// The tab's one list: the live subscription rows lead, a stored row the
// subscription already holds is not shown twice (the live `add` row and
// the stored row carry the same id, SPEC §26.14), and the whole list is
// newest first.
export function mergeNotes(live: Row[], history: Row[]): Row[]
  {
  const seen = new Set<string>();
  for (const row of live)
    {
    seen.add(String(row.id ?? ""));
    }
  const merged: Row[] = [...live];
  for (const row of history)
    {
    const key = String(row.id ?? "");
    if (seen.has(key))
      {
      continue;
      }
    seen.add(key);
    merged.push(row);
    }
  return newestFirst(merged);
  }

// The toast for one live notification, toned by its type.
function announce(row: Row): void
  {
  const type = typeof row.type === "string" ? row.type : "info";
  const text = typeof row.text === "string" ? row.text : "";
  const subtype = typeof row.subtype === "string" ? row.subtype : "";
  const description = subtype === "" ? type : `${type} ${subtype}`;
  if (type === "error")
    {
    toast.error(text, { description });
    return;
    }
  if (type === "alert")
    {
    toast.warning(text, { description });
    return;
    }
  toast.message(text, { description });
  }

// The vehicle's live notification subscription; toasts each new row once.
export function useVehicleNotes(id: string): SubState
  {
  const { client } = useSession();
  const notes = useSubscription(client, "vehicle.notifications.list", { vehicle_id: id });
  const toasted = useRef(new Set<string>());
  const idRef = useRef(id);
  idRef.current = id;
  const changes = notes.changes;

  useEffect(() =>
    {
    const current = idRef.current;
    for (const change of changes)
      {
      if (!("add" in change))
        {
        continue;
        }
      const row = change.add.row;
      const key = `${current}:${String(row.id ?? "")}`;
      if (row.id === undefined || toasted.current.has(key))
        {
        continue;
        }
      toasted.current.add(key);
      announce(row);
      }
    }, [changes]);

  return notes;
  }
