// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { HTMLAttributes, ReactNode } from "react";
import { cn } from "cn";

export type StatTile =
  {
  key: string;
  label: string;
  value: ReactNode;
  // A short qualifier under the value ("5 browsers"). A tile that needs
  // one gets a second line instead of a longer value, so nothing truncates.
  note?: ReactNode;
  // The full text behind a truncated value, shown as a tooltip.
  title?: string;
  };

// Headline numbers in one row of equal-width tiles. The label sits small
// and muted above the value; every tile is the same height. The row wraps
// on a narrow screen.
// `columns` fixes the grid so two strips on one page (the vehicle header
// and the status summary) use the same tile size. Without it the tiles
// share the row equally and wrap on a narrow screen.
export function StatStrip({ tiles, columns, className }: { tiles: StatTile[]; columns?: number; className?: string })
  {
  if (tiles.length === 0)
    {
    return null;
    }
  const grid = columns === undefined
    ? "flex flex-wrap"
    : "grid grid-cols-2 sm:grid-cols-3 xl:grid-cols-6";
  return (
    <div className={cn(grid, "gap-3", className)} data-stat-strip data-columns={columns}>
      {tiles.map((tile) => (
        <div key={tile.key} data-tile={tile.key} className="flex h-[4.75rem] min-w-0 flex-1 flex-col justify-center rounded-lg border bg-card px-3">
          <p className="text-xs text-muted-foreground">{tile.label}</p>
          <p className="truncate text-lg font-semibold tabular-nums" title={tile.title}>{tile.value}</p>
          {/* The note line is reserved on every tile, empty when unused, so
              one tile's qualifier never makes it taller than its neighbours. */}
          <p className="h-4 truncate text-xs text-muted-foreground" data-tile-note>{tile.note ?? ""}</p>
        </div>
        ))}
    </div>
    );
  }

// One row of buttons, left-aligned, outline by default. Used under the
// status stat strip for the vehicle commands.
export function ButtonGroup({ children, className, ...rest }: { children: ReactNode; className?: string } & HTMLAttributes<HTMLDivElement>)
  {
  return (
    <div className={cn("flex flex-wrap items-center gap-2", className)} data-button-group {...rest}>
      {children}
    </div>
    );
  }
