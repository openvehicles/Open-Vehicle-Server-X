// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The vehicle page's Metrics tab: the live metric rows as a searchable,
// prefix-filtered table with friendly labels, units and relative update
// times (labels.json and units.json carry the names; rounds W4 and ui7).

import { useMemo, useState } from "react";
import { ListTree } from "lucide-react";
import labels from "@/metrics/labels.json";
import { CopyButton } from "@/components/copy-button";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { Toolbar } from "@/components/toolbar";
import { Switch } from "@/components/ui/switch";
import { Label } from "@/components/ui/label";
import { EmptyState } from "@/components/empty-state";
import { matches } from "@/lib/use-filter";
import { RelativeTime } from "@/components/relative-time";
import type { Row } from "./rpc";
export { rowsOf } from "./rows";

const names = labels as Record<string, string>;

// A metric's friendly label, or the raw name when labels.json has none.
export function labelOf(name: string): string
  {
  return names[name] ?? name;
  }

// The compact age of an update ("45s", "3m", "2h"), "" for an unparsable stamp.
export function ageOf(updated: string, now: number): string
  {
  const then = Date.parse(updated);
  if (Number.isNaN(then))
    {
    return "";
    }
  const seconds = Math.max(0, Math.floor((now - then) / 1000));
  if (seconds < 60)
    {
    return `${seconds}s`;
    }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60)
    {
    return `${minutes}m`;
    }
  return `${Math.floor(minutes / 60)}h`;
  }

// The unit table is round W4's file (`metrics/units.json`). Until it
// exists the glob matches nothing and every metric shows an empty unit;
// once W4 commits the file the same code picks it up with no change here.
const unitFiles = import.meta.glob("./metrics/units.json", { eager: true }) as Record<string, unknown>;
const UNITS: Record<string, string> = (() =>
  {
  const mod = unitFiles["./metrics/units.json"];
  if (!mod || typeof mod !== "object")
    {
    return {};
    }
  const table = (mod as { default?: unknown }).default ?? mod;
  return table !== null && typeof table === "object" && !Array.isArray(table) ? table as Record<string, string> : {};
  })();

// A metric's unit from the units table, "" when none is known.
function unitOf(name: string): string
  {
  return UNITS[name] ?? "";
  }

// The prefix chips (rule 11): a client-side grouping on the name. `x*`
// means every name that starts with `x` — the vehicle's own extensions.
const PREFIXES = ["v.b", "v.c", "v.e", "v.p", "v.t", "x*", "m", "s"] as const;

// Whether a name belongs under a prefix chip.
function prefixMatch(prefix: string, name: string): boolean
  {
  if (prefix === "x*")
    {
    return name.startsWith("x");
    }
  return name.startsWith(`${prefix}.`) || name === prefix;
  }

// Whether a value reads as a number (decides the value column's alignment).
function numeric(value: string): boolean
  {
  return value !== "" && Number.isFinite(Number(value));
  }

export function MetricsTable({ items, admin = false }: { items: Row[]; admin?: boolean })
  {
  const [query, setQuery] = useState("");
  const [prefix, setPrefix] = useState<string | null>(null);
  const [hideStale, setHideStale] = useState(false);
  const filtered = useMemo(() =>
    {
    return items
      .filter((row) => prefix === null || prefixMatch(prefix, String(row.name ?? "")))
      .filter((row) => !hideStale || row.stale !== true)
      .filter((row) =>
        matches(query,
        [
        String(row.name ?? ""),
        labelOf(String(row.name ?? "")),
        String(row.value ?? ""),
        admin && typeof row.source === "string" ? row.source : "",
        ]))
      .sort((left, right) => String(left.name).localeCompare(String(right.name)));
    }, [items, query, prefix, hideStale, admin]);
  const allNumeric = filtered.length > 0 && filtered.every((row) => numeric(String(row.value ?? "")));
  const columns: DataTableColumn<Row>[] =
    [
    {
    key: "label",
    header: "Label",
    // A label (or an unlabeled raw name) wraps at its spaces (round ui7,
    // item 3); it never pushes the table sideways.
    className: "whitespace-normal",
    cell: (row) => <span className="break-words">{labelOf(String(row.name ?? ""))}</span>,
    },
    {
    key: "name",
    header: "Name",
    // Round ui7, item 3: a long dotted name wraps (at the dots or
    // anywhere it must) instead of pushing the table sideways.
    className: "max-w-64 whitespace-normal",
    cell: (row) =>
      {
      const name = String(row.name ?? "");
      return (
        <span className="flex items-start gap-1">
          <span className="min-w-0 font-mono text-xs [overflow-wrap:anywhere]">{name}</span>
          <CopyButton value={name} label="metric name" />
        </span>
        );
      },
    sortable: true,
    sortValue: (row) => String(row.name ?? ""),
    },
    {
    key: "value",
    header: "Value",
    // The value wraps too (round ui7, item 3): a long string value never
    // forces a horizontal scroll.
    className: "max-w-80 whitespace-normal",
    align: allNumeric ? "right" : "left",
    cell: (row) => <span className="[overflow-wrap:anywhere]">{String(row.value ?? "")}</span>,
    },
    { key: "unit", header: "Unit", cell: (row) => unitOf(String(row.name ?? "")) },
    {
    key: "updated",
    header: "Updated",
    cell: (row) =>
      {
      const updated = String(row.updated ?? "");
      return (
        <span className="flex items-center gap-1">
          <RelativeTime at={updated} style="ago" empty="—" />
          {row.stale === true ? <StaleBadge /> : null}
        </span>
        );
      },
    sortable: true,
    sortValue: (row) => String(row.updated ?? ""),
    },
    ...(admin
      ? [{ key: "source", header: "Source", cell: (row: Row) => typeof row.source === "string" ? row.source : "—" }]
      : []),
    ];
  if (items.length === 0)
    {
    return <EmptyState icon={<ListTree />} title="No metrics yet." hint="The metrics appear when the module first reports." />;
    }
  return (
    <div className="flex min-w-0 flex-col gap-2" data-metrics-table>
      <Toolbar
        search=
          {{
          value: query,
          onChange: setQuery,
          placeholder: "Search…",
          label: "Search metrics",
          title: "Searches the name, label, value and source",
          count: { shown: filtered.length, total: items.length },
          }}
        chipLabel="Metric groups"
        chips=
          {[
          { key: "all", label: "All", pressed: prefix === null, onClick: () => setPrefix(null) },
          ...PREFIXES.map((candidate) => ({ key: candidate, label: candidate, pressed: prefix === candidate, onClick: () => setPrefix(candidate) })),
          ]}
        actions=
          {(
            <span className="flex items-center gap-2">
              <Switch id="metrics-hide-stale" checked={hideStale} onCheckedChange={(value) => setHideStale(value === true)} />
              <Label htmlFor="metrics-hide-stale">Hide stale</Label>
            </span>
          )}
      />
      <DataTable
        columns={columns}
        rows={filtered}
        rowKey={(row) => String(row.name ?? "")}
        empty={query === "" && prefix === null && !hideStale ? "No metrics." : "No metric matches the filter."}
      />
    </div>
    );
  }

// The stale badge of the Updated column: a word and a colour, never only a
// colour (rule 5). The shared StatusBadge is a label here, so this stays a
// plain badge with the token tone.
function StaleBadge()
  {
  return <span className="rounded-md border border-transparent bg-status-warn-soft px-1 text-xs text-status-warn" data-stale-badge>stale</span>;
  }
