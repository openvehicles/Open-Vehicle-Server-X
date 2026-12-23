// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 11: the last few notifications, compact, with the link to the
// full Notifications tab.

import { Bell } from "lucide-react";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import type { Row } from "../../../rpc";
import { rowsOf } from "../../../rows";
import { href, navClick, type Place } from "../../../router";
import { useSession } from "../../../session";
import type { SubState } from "../../../use-subscription";

const LIMIT = 5;

// Newest first over the notification rows: by `at`, then by id, the same
// order the notifications card uses. Local copy so the widget does not
// lean on another round's file.
function newerThan(left: Row, right: Row): number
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
  return String(right.id ?? "").localeCompare(String(left.id ?? ""));
  }

// The compact notifications list with the link to the full Notifications
// tab.
export function RecentNotesCard({ notes, id, className }: { notes: SubState; id: string; className?: string })
  {
  const { go } = useSession();
  const rows = rowsOf(notes.data).sort(newerThan).slice(0, LIMIT);
  const place: Place = { name: "vehicle", id, tab: "notifications" };
  return (
    <SectionCard
      title="Notifications"
      icon={<Bell />}
      className={className}
      action=
        {<a href={href(place)} onClick={navClick(go, place)} className="text-sm text-link underline-offset-4 hover:underline">All notifications</a>}
      >
      {notes.error ? <p className="text-sm text-status-error">{notes.error}</p> : null}
      {rows.length === 0 ? <p className="text-sm text-muted-foreground">No notifications.</p> : null}
      <ul className="flex flex-col divide-y">
        {rows.map((row) =>
          {
          const type = typeof row.type === "string" ? row.type : "info";
          const subtype = typeof row.subtype === "string" ? row.subtype : "";
          const text = typeof row.text === "string" ? row.text : "";
          return (
            <li key={String(row.id ?? row.at ?? text)} className="py-2 first:pt-0 last:pb-0">
              <p className="flex items-center gap-2 text-xs text-muted-foreground">
                <span>{subtype === "" ? type : `${type} ${subtype}`}</span>
                <RelativeTime at={typeof row.at === "string" ? row.at : null} />
              </p>
              <p className="text-sm">{text}</p>
            </li>
            );
          })}
      </ul>
    </SectionCard>
    );
  }
