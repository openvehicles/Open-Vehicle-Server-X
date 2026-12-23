// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"use client"

// The shadcn table, vendored for the web console and restyled onto the
// house tokens (SPEC §30 ui rules): the plain table anatomy (header,
// body, footer, row, head, cell, caption) that DataTable builds on.

import * as React from "react"
import { cn } from "cn"

// The table inside its horizontally scrolling container.
function Table({ className, ...props }: React.ComponentProps<"table">)
  {
  return (
    <div
      data-slot="table-container"
      className="relative w-full overflow-x-auto"
    >
      <table
        data-slot="table"
        className={cn("w-full caption-bottom text-sm", className)}
        {...props}
      />
    </div>
  )
  }

// The header rows, with the rule under them.
function TableHeader({ className, ...props }: React.ComponentProps<"thead">)
  {
  return (
    <thead
      data-slot="table-header"
      className={cn("[&_tr]:border-b", className)}
      {...props}
    />
  )
  }

// The body rows.
function TableBody({ className, ...props }: React.ComponentProps<"tbody">)
  {
  return (
    <tbody
      data-slot="table-body"
      className={cn("[&_tr:last-child]:border-0", className)}
      {...props}
    />
  )
  }

// The optional footer rows.
function TableFooter({ className, ...props }: React.ComponentProps<"tfoot">)
  {
  return (
    <tfoot
      data-slot="table-footer"
      className={cn(
        "border-t bg-muted/50 font-medium [&>tr]:last:border-b-0",
        className
      )}
      {...props}
    />
  )
  }

// One row, with the hover and selected states.
function TableRow({ className, ...props }: React.ComponentProps<"tr">)
  {
  return (
    <tr
      data-slot="table-row"
      className={cn(
        "border-b transition-colors hover:bg-table-row-hover has-aria-expanded:bg-muted/50 data-[state=selected]:bg-table-row-selected",
        className
      )}
      {...props}
    />
  )
  }

// A header cell.
function TableHead({ className, ...props }: React.ComponentProps<"th">)
  {
  return (
    <th
      data-slot="table-head"
      className={cn(
        "h-10 bg-table-header px-2 text-left align-middle font-medium whitespace-nowrap text-table-header-foreground [&:has([role=checkbox])]:pr-0",
        className
      )}
      {...props}
    />
  )
  }

// A body cell.
function TableCell({ className, ...props }: React.ComponentProps<"td">)
  {
  return (
    <td
      data-slot="table-cell"
      className={cn(
        "p-2 align-middle whitespace-nowrap [&:has([role=checkbox])]:pr-0",
        className
      )}
      {...props}
    />
  )
  }

// The caption under the table.
function TableCaption({
  className,
  ...props
  }: React.ComponentProps<"caption">)
  {
  return (
    <caption
      data-slot="table-caption"
      className={cn("mt-4 text-sm text-muted-foreground", className)}
      {...props}
    />
  )
  }

export {
  Table,
  TableHeader,
  TableBody,
  TableFooter,
  TableHead,
  TableRow,
  TableCell,
  TableCaption,
}
