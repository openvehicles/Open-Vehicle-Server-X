// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useState } from "react";
import type { ReactNode } from "react";
import { ArrowDown, ArrowUp, ArrowUpDown } from "lucide-react";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { cn } from "cn";

// The shared data table of the web console: columns, sorting (in the
// browser or reported to the server), the sticky header, the empty row
// and the caption, on top of the shadcn `ui/table`.

export type DataTableColumn<T> =
  {
  key: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  align?: "left" | "right";
  className?: string;
  sortable?: boolean;
  sortValue?: (row: T) => string | number;
  };

export type DataTableSort =
  {
  key: string;
  dir: "asc" | "desc";
  };

type Sort =
  {
  key: string;
  dir: "asc" | "desc";
  };

// Rule 4: the data table. Thin row dividers and zebra rows live here (the
// shadcn `ui/table` stays untouched), the header is sticky, numbers are
// right-aligned with tabular figures, sortable headers set `aria-sort`,
// and an empty table shows the caller's empty row.
export function DataTable<T>({ columns, rows, rowKey, empty, caption, className, rowProps, sort, onSortChange }: {
  columns: DataTableColumn<T>[];
  rows: T[];
  rowKey: (row: T) => string;
  empty: ReactNode;
  caption?: ReactNode;
  className?: string;
  // Extra attributes for the row element (`data-*`, `className`). Callers
  // used to hide these inside a cell so tests could find the row.
  rowProps?: (row: T) => Record<string, unknown>;
  // With `onSortChange` the sorting happens on the server: the header
  // click only reports the column's key, the rows arrive in the given
  // order, and `sort` names the active column and direction. Without it
  // the table sorts itself in the browser as before.
  sort?: DataTableSort | null;
  onSortChange?: (key: string) => void;
  })
  {
  const serverSort = onSortChange !== undefined;
  const [sortState, setSortState] = useState<Sort | null>(null);
  const active = serverSort ? sort ?? null : sortState;
  const sorted = !serverSort && active !== null ? [...rows].sort((left, right) =>
    {
    const column = columns.find((item) => item.key === active.key);
    if (!column)
      {
      return 0;
      }
    const read = column.sortValue ?? ((row: T) => (row as Record<string, unknown>)[column.key]);
    const a = read(left);
    const b = read(right);
    const order = typeof a === "number" && typeof b === "number"
      ? a - b
      : String(a).localeCompare(String(b), undefined, { numeric: true });
    return active.dir === "asc" ? order : -order;
    })
    : rows;
  // One header click: asc, then desc, then no sort (or a bare report to
  // the server when the sort lives there).
  function toggle(column: DataTableColumn<T>): void
    {
    if (serverSort)
      {
      onSortChange!(column.key);
      return;
      }
    setSortState((current) =>
      {
      if (current === null || current.key !== column.key)
        {
        return { key: column.key, dir: "asc" };
        }
      if (current.dir === "asc")
        {
        return { key: column.key, dir: "desc" };
        }
      return null;
      });
    }
  return (
    <Table className={cn("text-sm", className)}>
      {caption === undefined ? null : <TableCaption>{caption}</TableCaption>}
      <TableHeader className="sticky top-0 z-10 bg-table-header">
        <TableRow>
          {columns.map((column) =>
            {
            const isActive = active !== null && active.key === column.key;
            return (
              <TableHead
                key={column.key}
                aria-sort={isActive ? (active!.dir === "asc" ? "ascending" : "descending") : undefined}
                className={cn(column.align === "right" && "text-right", column.className)}
              >
                {column.sortable ? (
                  <button
                    type="button"
                    className="inline-flex items-center gap-1 hover:opacity-80"
                    onClick={() => toggle(column)}
                  >
                    {column.header}
                    {isActive
                      ? (active!.dir === "asc" ? <ArrowUp className="size-3" /> : <ArrowDown className="size-3" />)
                      : <ArrowUpDown className="size-3 text-table-sort-indicator/70" />}
                  </button>
                  )
                  : column.header}
              </TableHead>
              );
            })}
        </TableRow>
      </TableHeader>
      <TableBody>
        {sorted.length === 0 ? (
          <TableRow className="even:bg-transparent">
            {/* W7 rule 8: an empty table is one muted line, left-aligned,
                at the top of the body — never a centred block. */}
            <TableCell colSpan={columns.length} className="py-2 text-left text-sm text-muted-foreground">
              {empty}
            </TableCell>
          </TableRow>
          )
          : sorted.map((row) =>
            {
            const extra = rowProps?.(row) ?? {};
            const rowClass = typeof extra.className === "string" ? extra.className : undefined;
            const { className: _rowClass, ...rowAttrs } = extra;
            return (
              <TableRow key={rowKey(row)} className={cn("even:bg-table-row-alt", rowClass)} {...rowAttrs}>
                {columns.map((column) => (
                  <TableCell
                    key={column.key}
                    className={cn(column.align === "right" && "text-right tabular-nums", column.className)}
                  >
                    {column.cell(row)}
                  </TableCell>
                ))}
              </TableRow>
              );
            })}
      </TableBody>
    </Table>
    );
  }
