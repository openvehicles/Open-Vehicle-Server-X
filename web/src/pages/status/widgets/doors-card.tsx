// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { CarFront } from "lucide-react";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import type { MetricBag } from "../../../lib/metrics";
import { allStale, DOOR_LABELS, doorStates, openDoors, stateChips, WIDGET_METRICS } from "../../../lib/status-model";

// Where each door dot sits on the little top-view car (viewBox 100x60,
// front at the top).
const DOTS: Record<string, { x: number; y: number }> =
  {
  fl: { x: 30, y: 16 },
  fr: { x: 70, y: 16 },
  rl: { x: 30, y: 44 },
  rr: { x: 70, y: 44 },
  hood: { x: 50, y: 10 },
  trunk: { x: 50, y: 50 },
  cp: { x: 18, y: 30 },
  };

// Fill class for a door dot: warn when open, muted when closed, outlined
// when the door state was not reported.
function dotClass(open: boolean | null): string
  {
  if (open === true)
    {
    return "fill-status-warn";
    }
  if (open === false)
    {
    return "fill-muted-foreground/40";
    }
  return "fill-background stroke-border";
  }

// "Yes"/"No" text for a state flag (the chips with boolean values).
function yesNo(on: boolean): string
  {
  return on ? "Yes" : "No";
  }

// Widget 6: the doors as a larger diagram on the left, and a FactTable on
// the right — what is open, then one Yes/No row per flag the vehicle
// reports. Rendered when any door metric or any flag metric exists.
export function DoorsCard({ m, className }: { m: MetricBag; className?: string })
  {
  const doors = doorStates(m);
  const chips = stateChips(m);
  const anyDoor = doors.some((door) => door.open !== null);
  if (!anyDoor && chips.length === 0)
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.doors);
  const open = openDoors(m);
  return (
    <SectionCard
      title="Doors and state"
      icon={<CarFront />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <div className="flex items-start gap-6">
        {anyDoor ? (
          <svg viewBox="0 0 100 60" className="w-56 shrink-0" role="img" aria-label="Doors overview">
            <rect x="14" y="6" width="72" height="48" rx="16" className="fill-muted/40 stroke-border" strokeWidth="1.5" />
            <line x1="28" y1="22" x2="72" y2="22" className="stroke-border" strokeWidth="1" />
            <line x1="28" y1="38" x2="72" y2="38" className="stroke-border" strokeWidth="1" />
            {doors.map((door) =>
              {
              const dot = DOTS[door.door]!;
              return (
                <circle key={door.door} cx={dot.x} cy={dot.y} r="4.5" strokeWidth="1" className={dotClass(door.open)}>
                  <title>{`${DOOR_LABELS[door.door]}${door.open === true ? " open" : door.open === false ? " closed" : " not reported"}`}</title>
                </circle>
                );
              })}
          </svg>
          ) : null}
        <div className="min-w-0 flex-1">
          <FactTable
            items=
              {[
              {
                label: "Open",
                value: anyDoor ? (open.length > 0 ? open.map((door) => DOOR_LABELS[door]).join(", ") : "none") : "",
                },
              ...chips.map((chip) => ({ label: chip.label, value: chip.value ?? yesNo(chip.on) })),
              ]}
            />
        </div>
      </div>
    </SectionCard>
    );
  }
