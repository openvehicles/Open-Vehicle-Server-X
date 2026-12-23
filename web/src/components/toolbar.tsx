// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { SearchBox } from "@/components/search-box";
import { cn } from "cn";

// The shared toolbar of the list pages: search, count, filter chips and
// actions on one 36 px row under the tabs.

export type ToolbarChip =
  {
  key: string;
  label: ReactNode;
  pressed: boolean;
  onClick: () => void;
  };

export type ToolbarChipGroup =
  {
  label: string;
  chips: ToolbarChip[];
  };

// The one toolbar, directly under the tabs. Left: the search box (always
// w-80), an optional muted summary note, the "N of M shown" count, then the
// filter chips. Right: the tab's actions. Every control is 36 px, and the
// gap under the tabs is the same on every page that has one.
export function Toolbar({ search, note, chips, chipGroups, chipLabel = "Filter", actions, className }: {
  search?: {
    value: string;
    onChange: (query: string) => void;
    placeholder?: string;
    label?: string;
    title?: string;
    count?: { shown: number; total: number };
    // How long typing waits before it reaches `onChange` (the admin
    // lists send the query to the server after 300 ms).
    debounceMs?: number;
    };
  // A muted summary beside the search box ("3 records · 2 types") for
  // facts that used to sit in single-number stat cards (round ui6, item 6).
  note?: ReactNode;
  chips?: ToolbarChip[];
  // Labelled chip groups (round ui7, item 5): each group is one cluster
  // with its name in small muted text before the chips.
  chipGroups?: ToolbarChipGroup[];
  chipLabel?: string;
  actions?: ReactNode;
  className?: string;
  })
  {
  return (
    <div className={cn("flex flex-wrap items-center gap-2", className)} data-toolbar>
      {search ? (
        <SearchBox
          value={search.value}
          onChange={search.onChange}
          placeholder={search.placeholder}
          label={search.label}
          title={search.title}
          count={search.count}
          debounceMs={search.debounceMs}
          className="w-80"
        />
        ) : null}
      {note === undefined || note === null ? null : (
        <span className="text-sm text-muted-foreground" data-toolbar-note>{note}</span>
        )}
      {chips && chips.length > 0 ? (
        <div role="group" aria-label={chipLabel} className="flex flex-wrap gap-1">
          {chips.map((chip) => (
            <button
              key={chip.key}
              type="button"
              aria-pressed={chip.pressed}
              className={`h-9 rounded-md border px-2.5 text-xs ${chip.pressed ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
              onClick={chip.onClick}
            >
              {chip.label}
            </button>
            ))}
        </div>
        ) : null}
      {chipGroups?.map((group) => (
        <div key={group.label} role="group" aria-label={group.label} className="flex flex-wrap items-center gap-1">
          <span className="text-xs text-muted-foreground">{group.label}</span>
          {group.chips.map((chip) => (
            <button
              key={chip.key}
              type="button"
              aria-pressed={chip.pressed}
              className={`h-9 rounded-md border px-2.5 text-xs ${chip.pressed ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
              onClick={chip.onClick}
            >
              {chip.label}
            </button>
            ))}
        </div>
        ))}
      {actions ? <div className="ml-auto flex shrink-0 items-center gap-2">{actions}</div> : null}
    </div>
    );
  }
