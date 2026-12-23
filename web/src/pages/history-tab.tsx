// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Round ui7, items 4 and 5. SPEC §15 "History": the vehicle's stored
// records. The contract (http-v2.openapi.yaml, tag `history`) lists the
// records newest-first (order=desc) with a keyset cursor and `limit` (1–1000) — no
// total, no offset — so the tab pages through the server instead of
// loading every row of a type:
//
// - One page per fetch, sized to the available height (the rows that fit
//   between the table top and the viewport bottom, at least 10, recomputed
//   on a debounced resize).
// - Next follows the response's `next_cursor`; Previous walks a cursor
//   stack of the pages already shown. Changing the type (or a date range,
//   when the tab grows one) resets to page 1.
// - A shadcn/ui Pagination bar carries Previous / Next, the page number
//   and "Rows X–Y".
//
// The server's order (newest first, order=desc) is the table's order, page for page;
// the tab copy says so.
//
// Neither operation is subscribable (the WS contract's subscription.create
// enum leaves them out), so per SPEC §15 this is a plain fetch per page
// plus an explicit Refresh control — no polling.
//
// Kept from earlier rounds: the summary line (records · types), the type
// search over the grouped chips, the data filter over the loaded page, and
// the copy/expand data cell. Every load takes a sequence number, and a
// response that is no longer the latest is dropped (w7f U2).

import { useEffect, useRef, useState } from "react";
import { PAGER_RESERVE } from "./admin-list";
import { Archive, ChevronsDownUp, ChevronsUpDown, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { CopyButton } from "@/components/copy-button";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EmptyState } from "@/components/empty-state";
import { Toolbar } from "@/components/toolbar";
import { matches } from "@/lib/use-filter";
import { historyTypeGroups, historyTypeName } from "@/lib/history-types";
import { RelativeTime } from "@/components/relative-time";
import {
  Pagination,
  PaginationContent,
  PaginationItem,
  PaginationNext,
  PaginationPrevious,
} from "@/components/ui/pagination";
import { errorDetail, rest, type Row } from "../rpc";

const MIN_ROWS = 10;
// The contract caps `limit` at 1000.
const MAX_ROWS = 1000;
// Row height until the first rendered row can be measured (happy DOM
// reports 0; a browser reports the real row).
const ROW_ESTIMATE = 41;
// Resize is debounced, so dragging the window does not refetch per pixel.
const RESIZE_DEBOUNCE_MS = 150;

// Rows that fit between the table top and the viewport bottom, at least
// MIN_ROWS, at most the contract's `limit` cap.
export function rowsForHeight(availablePx: number, rowHeightPx: number): number
  {
  if (!(rowHeightPx > 0) || !(availablePx > 0))
    {
    return MIN_ROWS;
    }
  return Math.min(MAX_ROWS, Math.max(MIN_ROWS, Math.floor(availablePx / rowHeightPx)));
  }

// The vehicle's history base path.
function historyBase(id: string): string
  {
  return `/api/v2/vehicles/${encodeURIComponent(id)}/history`;
  }

// The body as a row, or an empty one when it is not an object.
function rowOf(body: unknown): Row
  {
  return body && typeof body === "object" && !Array.isArray(body) ? body as Row : {};
  }

// The string member named, or "" when the row does not carry it.
function textOf(row: Row, name: string): string
  {
  const value = row[name];
  return typeof value === "string" ? value : "";
  }

// The contract's `lifetime` is seconds the record is kept.
function lifetimeText(seconds: number): string
  {
  if (seconds % 86400 === 0)
    {
    return `${seconds / 86400} d`;
    }
  if (seconds % 3600 === 0)
    {
    return `${seconds / 3600} h`;
    }
  if (seconds >= 60)
    {
    return `${Math.floor(seconds / 60)} min`;
    }
  return `${seconds} s`;
  }

// The data cell: truncated with the full text in the title, expandable in
// place, with a copy button (rule 8: the label is never the word "Copy").
function DataCell({ row }: { row: Row })
  {
  const data = textOf(row, "data");
  const [open, setOpen] = useState(false);
  if (data === "")
    {
    return <span data-history-data>—</span>;
    }
  return (
    <span className="flex items-start gap-1">
      {open
        ? <span className="break-all whitespace-pre-wrap" data-history-data>{data}</span>
        : <span className="block max-w-72 truncate" title={data} data-history-data>{data}</span>}
      <CopyButton value={data} label="record data" />
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        aria-label={open ? "Collapse the record data" : "Expand the record data"}
        onClick={() => setOpen(!open)}
      >
        {open ? <ChevronsDownUp /> : <ChevronsUpDown />}
      </Button>
    </span>
    );
  }

// The contract's HistorySummary, read defensively: `total` is required by
// the schema; the per-type counts feed the chips.
type HistorySummary =
  {
  total: number | null;
  types: { type: string; count: number | null }[];
  };

// GET history/summary, read defensively so the chips and counts survive a partial answer.
async function fetchSummary(id: string): Promise<HistorySummary>
  {
  const row = rowOf(await rest("GET", `${historyBase(id)}/summary`));
  const total = typeof row.total === "number" ? row.total : null;
  const types: HistorySummary["types"] = [];
  if (Array.isArray(row.types))
    {
    for (const item of row.types)
      {
      if (item && typeof item === "object" && !Array.isArray(item) && typeof item.type === "string")
        {
        types.push({ type: item.type, count: typeof item.count === "number" ? item.count : null });
        }
      }
    }
  return { total, types };
  }

// One page of the list, newest first, `limit` rows at most. The cursor is
// the previous response's `next_cursor` (omitted for page 1).
async function fetchPage(id: string, type: string, cursor: string | null, limit: number): Promise<{ rows: Row[]; next: string | null }>
  {
  const params = new URLSearchParams();
  params.set("limit", String(Math.min(MAX_ROWS, Math.max(1, Math.floor(limit)))));
  // Newest first (owner, 2026-12-19): the tab opens on the latest records.
  params.set("order", "desc");
  if (type !== "")
    {
    params.set("type", type);
    }
  if (cursor !== null)
    {
    params.set("cursor", cursor);
    }
  const row = rowOf(await rest("GET", `${historyBase(id)}?${params.toString()}`));
  const rows: Row[] = [];
  if (Array.isArray(row.items))
    {
    for (const item of row.items)
      {
      if (item && typeof item === "object" && !Array.isArray(item))
        {
        rows.push(item as Row);
        }
      }
    }
  const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
  return { rows, next };
  }

// The History tab page: the summary and type chips over one page of records.
export function HistoryTab({ id }: { id: string })
  {
  const [summary, setSummary] = useState<HistorySummary | null>(null);
  const [typeFilter, setTypeFilter] = useState("");
  const [typeQuery, setTypeQuery] = useState("");
  const [dataQuery, setDataQuery] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The loaded page and where it sits: `pageIndex` counts from 0, and
  // `back` holds the cursor each earlier page was fetched with (the cursor
  // stack Previous pops). `next` is the response's cursor to the page
  // after this one; `null` means there is none.
  const [page, setPage] = useState<{ rows: Row[]; next: string | null } | null>(null);
  const [pageIndex, setPageIndex] = useState(0);
  const [pageCursor, setPageCursor] = useState<string | null>(null);
  const [back, setBack] = useState<(string | null)[]>([]);
  const [pageSize, setPageSize] = useState(MIN_ROWS);
  const tableRef = useRef<HTMLDivElement>(null);
  // The stale-response guard: each load takes the next sequence number and
  // a response is applied only while its number is still the latest.
  const seq = useRef(0);
  // The summary has its own guard: the page loads bump `seq` constantly,
  // and the summary must survive them.
  const summarySeq = useRef(0);

  // The summary feeds the chips and the muted counts; it reloads with the
  // vehicle, and the view resets to page 1 of every type.
  useEffect(() =>
    {
    const ticket = (summarySeq.current += 1);
    setTypeFilter("");
    setPageIndex(0);
    setPageCursor(null);
    setBack([]);
    setDataQuery("");
    setError(null);
    fetchSummary(id).then((next) =>
      {
      if (ticket !== summarySeq.current)
        {
        return;
        }
      setSummary(next);
      }).catch(() =>
      {
      // No summary: the chips and the counts stay away, the list still works.
      if (ticket !== summarySeq.current)
        {
        return;
        }
      setSummary(null);
      });
    }, [id]);

  // One page per cursor, type, page size and vehicle.
  useEffect(() =>
    {
    const ticket = (seq.current += 1);
    setBusy(true);
    setError(null);
    (async () =>
      {
      try
        {
        const fetched = await fetchPage(id, typeFilter, pageCursor, pageSize);
        if (ticket !== seq.current)
          {
          return;
          }
        setPage(fetched);
        }
      catch (caught)
        {
        if (ticket !== seq.current)
          {
          return;
          }
        setPage(null);
        setError(errorDetail(caught, "The history could not be loaded."));
        }
      finally
        {
        if (ticket === seq.current)
          {
          setBusy(false);
          }
        }
      })();
    }, [id, typeFilter, pageCursor, pageSize]);

  // The page size follows the available height: the rows that fit between
  // the table top and the viewport bottom, min 10, recomputed on a
  // debounced resize (round ui7, item 4).
  useEffect(() =>
    {
    let timer: number | undefined;
    const recompute = () =>
      {
      const el = tableRef.current;
      if (!el)
        {
        return;
        }
      const row = el.querySelector("tbody tr");
      const height = row?.getBoundingClientRect().height ?? 0;
      const rowHeight = height > 0 ? height : ROW_ESTIMATE;
      const top = el.getBoundingClientRect().top;
      // Leave room for the pager under the table (the same reserve as the admin lists).
      setPageSize(rowsForHeight(window.innerHeight - top - PAGER_RESERVE, rowHeight));
      };
    const onResize = () =>
      {
      window.clearTimeout(timer);
      timer = window.setTimeout(recompute, RESIZE_DEBOUNCE_MS);
      };
    recompute();
    window.addEventListener("resize", onResize);
    return () =>
      {
      window.removeEventListener("resize", onResize);
      window.clearTimeout(timer);
      };
    }, [page !== null]);

  // Selecting a type chip (or All types) starts a new list.
  function chooseType(next: string)
    {
    if (next === typeFilter || busy)
      {
      return;
      }
    // A type change is a new list: back to page 1.
    setTypeFilter(next);
    setPageIndex(0);
    setPageCursor(null);
    setBack([]);
    }

  // Next: fetch the page the response's cursor points at.
  function goNext()
    {
    if (busy || page === null || page.next === null)
      {
      return;
      }
    setBack([...back, pageCursor]);
    setPageCursor(page.next);
    setPageIndex(pageIndex + 1);
    }

  // Previous: pop the cursor stack and refetch the earlier page.
  function goPrevious()
    {
    if (busy || pageIndex === 0)
      {
      return;
      }
    setPageCursor(back[pageIndex - 1] ?? null);
    setBack(back.slice(0, -1));
    setPageIndex(pageIndex - 1);
    }

  // The toolbar's Refresh: the same page fetched again.
  function refresh()
    {
    // Re-fetch the current page (same cursor, same type).
    const ticket = (seq.current += 1);
    setBusy(true);
    setError(null);
    (async () =>
      {
      try
        {
        const fetched = await fetchPage(id, typeFilter, pageCursor, pageSize);
        if (ticket !== seq.current)
          {
          return;
          }
        setPage(fetched);
        }
      catch (caught)
        {
        if (ticket !== seq.current)
          {
          return;
          }
        setPage(null);
        setError(errorDetail(caught, "The history could not be loaded."));
        }
      finally
        {
        if (ticket === seq.current)
          {
          setBusy(false);
          }
        }
      })();
    }

  // The type search narrows the chips; the data filter narrows the loaded
  // page's rows. Both are client side over what the tab holds.
  const types = (summary?.types ?? []).map((entry) => entry.type);
  const shownTypes = types.filter((type) => matches(typeQuery, [type]));
  const rows = page?.rows ?? [];
  const shown = rows.filter((row) => matches(dataQuery, [textOf(row, "data"), textOf(row, "type")]));
  const first = pageIndex * pageSize;
  const rowsLabel = shown.length === 0 ? null : `Rows ${first + 1}–${first + shown.length}`;

  // The chip picker, grouped and sorted by friendly name (round ui7,
  // item 5). Unknown types show as stored, in the Logs group.
  const groups = historyTypeGroups(shownTypes);
  const chip = (type: string) =>
    {
    const count = summary?.types.find((entry) => entry.type === type)?.count ?? null;
    const name = historyTypeName(type);
    return { key: type, label: count === null ? name : `${name} ${count}`, pressed: typeFilter === type, onClick: () => chooseType(type) };
    };

  const columns: DataTableColumn<Row>[] =
    [
    {
    key: "time",
    header: "Time",
    cell: (row) =>
      {
      const timestamp = textOf(row, "timestamp");
      return <span data-history-time={timestamp}>{timestamp === "" ? "—" : <RelativeTime at={timestamp} style="ago" empty="—" />}</span>;
      },
    sortable: true,
    sortValue: (row) => textOf(row, "timestamp"),
    },
    {
    key: "type",
    header: "Type",
    cell: (row) =>
      {
      const type = textOf(row, "type");
      return <span className="font-mono text-xs" title={type}>{historyTypeName(type)}</span>;
      },
    },
    {
    key: "number",
    header: "Record #",
    align: "right",
    cell: (row) => typeof row.record_number === "number" ? row.record_number : "—",
    sortable: true,
    sortValue: (row) => typeof row.record_number === "number" ? row.record_number : -1,
    },
    { key: "data", header: "Data", cell: (row) => <DataCell row={row} /> },
    {
    key: "lifetime",
    header: "Lifetime",
    align: "right",
    cell: (row) => typeof row.lifetime === "number" ? lifetimeText(row.lifetime) : "—",
    },
    ];

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <p className="text-sm text-muted-foreground" data-page-note>Records the module stored for this vehicle, newest first — page through with the bar under the table.</p>
      <Toolbar
        search=
          {{
          value: dataQuery,
          onChange: setDataQuery,
          placeholder: "Search…",
          label: "Search records",
          title: "Searches the record type and data",
          count: { shown: shown.length, total: rows.length },
          }}
        // One muted summary line instead of four single-number stat cards
        // (round ui6, item 6).
        note={summary === null
          ? undefined
          : <span data-history-summary>{summary.total === null ? "—" : summary.total} {summary.total === 1 ? "record" : "records"} · {summary.types.length} {summary.types.length === 1 ? "type" : "types"}</span>}
        chipLabel="Record type"
        chips={types.length > 1
          ? [{ key: "all", label: "All types", pressed: typeFilter === "", onClick: () => chooseType("") }]
          : undefined}
        chipGroups={types.length > 1
          ? groups.map((group) => ({ label: group.label, chips: group.types.map(chip) }))
          : undefined}
        actions={<Button type="button" variant="outline" disabled={busy} onClick={refresh}><RefreshCw />Refresh</Button>}
      />
      {types.length > 1 ? (
        <div className="sr-only">
          <label>
            Search types
            <input aria-label="Search types" value={typeQuery} onChange={(event) => setTypeQuery(event.target.value)} />
          </label>
        </div>
        ) : null}
      {error !== null ? (
        <div className="flex flex-col gap-2">
          <p className="text-sm text-status-error">{error}</p>
          <Button type="button" variant="outline" className="self-start" disabled={busy} onClick={refresh}>Retry</Button>
        </div>
        ) : page === null ? (
        <p role="status" className="text-sm text-muted-foreground">Loading…</p>
        ) : shown.length === 0 ? (
        <EmptyState
          icon={<Archive />}
          title={dataQuery === "" ? "No history records." : "No loaded record matches the filter."}
        />
        ) : (
        <>
          <div ref={tableRef} className="min-w-0">
            <DataTable
              columns={columns}
              rows={shown}
              rowKey={(row) => `${textOf(row, "timestamp")}-${String(row.record_number ?? "")}-${textOf(row, "type")}`}
              rowProps={(row) => ({ "data-history-data": textOf(row, "data") })}
              empty="No records."
            />
          </div>
          <Pagination className="justify-start" data-history-paging>
            <PaginationContent>
              <PaginationItem>
                <PaginationPrevious aria-disabled={pageIndex === 0 || busy} disabled={pageIndex === 0 || busy} onClick={goPrevious} />
              </PaginationItem>
              <PaginationItem>
                <span className="px-1 text-sm text-muted-foreground" data-history-page>Page {pageIndex + 1}</span>
              </PaginationItem>
              <PaginationItem>
                <PaginationNext aria-disabled={page.next === null || busy} disabled={page.next === null || busy} onClick={goNext} />
              </PaginationItem>
              <PaginationItem>
                <span className="px-1 text-sm text-muted-foreground" data-history-rows>{rowsLabel}</span>
              </PaginationItem>
            </PaginationContent>
          </Pagination>
        </>
        )}
    </div>
    );
  }
