// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { cn } from "cn";
import { CopyButton } from "@/components/copy-button";

export type FactItem =
  {
  label: string;
  value: ReactNode;
  hide?: boolean;
  // Hosts, ports, ids, topics, versions and UUIDs: mono, so a long value
  // reads as one token rather than a sentence.
  mono?: boolean;
  // When set, a copy icon sits at the right end of the value cell, in the
  // same place on every row.
  copy?: string;
  };

// One pair per row. The label column is a fixed width; the value takes the
// rest and never wraps mid-word. A card that needs more pairs gets taller,
// or is split — pairs are never placed side by side.
export function FactTable({ items, compact, className }: {
  items: FactItem[];
  compact?: boolean;
  className?: string;
  })
  {
  const shown = items.filter((item) =>
    !item.hide && !(item.value === null || item.value === undefined || item.value === "" || item.value === false));
  if (shown.length === 0)
    {
    return null;
    }
  return (
    <dl className={cn("divide-y text-sm", className)} data-fact-table>
      {shown.map((item, index) =>
        {
        const tip = typeof item.value === "string" || typeof item.value === "number" ? String(item.value) : undefined;
        return (
          <div key={`${item.label}-${index}`} className="flex h-9 items-center gap-3">
            <dt className={cn("shrink-0 overflow-hidden whitespace-nowrap text-ellipsis text-muted-foreground", compact ? "w-32" : "w-40")} title={item.label}>{item.label}</dt>
            <dd
              className={cn(
                "min-w-0 flex-1 overflow-hidden font-normal whitespace-nowrap text-ellipsis tabular-nums",
                item.mono ? "font-mono text-sm" : undefined,
                )}
              title={tip}
            >
              {item.value}
            </dd>
            {item.copy !== undefined ? (
              <span className="flex w-7 shrink-0 justify-end">
                <CopyButton value={item.copy} label={item.label} />
              </span>
              ) : null}
          </div>
          );
        })}
    </dl>
    );
  }

// The old name. Every facts layout is a FactTable; this alias keeps a
// caller that has not moved yet on the one-pair-per-row layout.
export function DefList(props: { items: FactItem[]; className?: string })
  {
  return <FactTable items={props.items} />;
  }

export type { FactItem as DefItem };
