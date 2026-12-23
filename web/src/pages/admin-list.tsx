// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { Pagination, PaginationContent, PaginationEllipsis, PaginationItem, PaginationLink, PaginationNext, PaginationPrevious } from "@/components/ui/pagination";
import { pushUrlQuery } from "../lib/url-query";
import { formatCount } from "./api";

// Shared by the two admin list screens (round ui8): the URL query
// helpers, the measured page size, and the "Showing X–Y of N" footer with
// the shadcn Pagination control.

// The page size is the rows that fit between the table top and the
// viewport bottom, always within these bounds.
export const MIN_PAGE_SIZE = 10;
export const MAX_PAGE_SIZE = 200;

// Rewrites the address-bar query in place (the page's own state change:
// a page turn, a filter chip, a sorted header).
export function writeParams(edit: (params: URLSearchParams) => void): void
  {
  const params = new URLSearchParams(window.location.search);
  edit(params);
  pushUrlQuery(params);
  }

// Reads a query value that must be a positive integer; anything else is null.
export function readPositiveInt(params: URLSearchParams, key: string): number | null
  {
  const raw = params.get(key);
  if (raw === null || !/^[0-9]+$/.test(raw))
    {
    return null;
    }
  const value = Number(raw);
  return value >= 1 && Number.isSafeInteger(value) ? value : null;
  }

// Reads a query value that must be one of the allowed strings; anything else is null.
export function readOneOf<T extends string>(params: URLSearchParams, key: string, allowed: readonly T[]): T | null
  {
  const raw = params.get(key);
  return allowed.includes(raw as T) ? (raw as T) : null;
  }

// The page numbers between Previous and Next: first, last, and the
// current page with its neighbours, with an ellipsis where numbers are
// skipped.
export function pageItems(current: number, last: number): (number | "gap")[]
  {
  if (last <= 1)
    {
    return [1];
    }
  const wanted = new Set<number>([1, last, current - 1, current, current + 1]);
  const pages = [...wanted].filter((page) => page >= 1 && page <= last).sort((left, right) => left - right);
  const out: (number | "gap")[] = [];
  let previous = 0;
  for (const page of pages)
    {
    if (previous !== 0 && page - previous > 1)
      {
      out.push("gap");
      }
    out.push(page);
    previous = page;
    }
  return out;
  }

// Measures the rows that fit under the table top (min 10, max 200) from
// the rendered table once its rows are there, and again on a resize
// (debounced 200 ms). `onChange` reports each size change so the caller
// can keep the first visible row's offset.
// Height kept free under the table for the pager row and the panel padding.
export const PAGER_RESERVE = 112;

export function usePageSize(tableRef: RefObject<HTMLElement | null>, ready: boolean, onChange?: (limit: number, previous: number) => void): number
  {
  const [limit, setLimit] = useState(MIN_PAGE_SIZE);
  const limitRef = useRef(MIN_PAGE_SIZE);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;

  useEffect(() =>
    {
    let timer: ReturnType<typeof setTimeout> | null = null;
    // Counts the rows that fit under the table top and applies the bounds.
    function measure()
      {
      const node = tableRef.current;
      if (node === null)
        {
        return;
        }
      const row = node.querySelector("tbody tr");
      const head = node.querySelector("thead tr");
      if (row === null || head === null)
        {
        return;
        }
      const rowHeight = row.getBoundingClientRect().height;
      if (rowHeight <= 0)
        {
        return;
        }
      const top = node.getBoundingClientRect().top;
      const headHeight = head.getBoundingClientRect().height;
      // The pager, the "Showing" line and the panel's padding sit under the
      // table and must stay on screen too.
      const fit = Math.floor((window.innerHeight - top - headHeight - PAGER_RESERVE) / rowHeight);
      const next = Math.min(MAX_PAGE_SIZE, Math.max(MIN_PAGE_SIZE, fit));
      if (next === limitRef.current)
        {
        return;
        }
      const previous = limitRef.current;
      limitRef.current = next;
      setLimit(next);
      onChangeRef.current?.(next, previous);
      }
    measure();
    const onResize = () =>
      {
      if (timer !== null)
        {
        clearTimeout(timer);
        }
      timer = setTimeout(measure, 200);
      };
    window.addEventListener("resize", onResize);
    return () =>
      {
      window.removeEventListener("resize", onResize);
      if (timer !== null)
        {
        clearTimeout(timer);
        }
      };
    }, [tableRef, ready]);
  return limit;
  }

// Under the table: "Showing X–Y of N" and, when there is more than one
// page, the Previous / numbers / Next control.
export function ListPager({ offset, shown, total, page, pageSize, onPage }: {
  offset: number;
  shown: number;
  total: number | null;
  page: number;
  pageSize: number;
  onPage: (page: number) => void;
  })
  {
  if (total === null)
    {
    return null;
    }
  const last = Math.max(1, Math.ceil(total / pageSize));
  const from = total === 0 ? 0 : offset + 1;
  const to = offset + shown;
  return (
    <div className="flex flex-col items-center gap-2" data-list-pager>
      <p className="text-sm text-muted-foreground" data-list-showing>
        {total === 0 ? "Showing 0 of 0" : `Showing ${formatCount(from)}–${formatCount(to)} of ${formatCount(total)}`}
      </p>
      {last <= 1 ? null : (
        <Pagination>
          <PaginationContent>
            <PaginationItem>
              <PaginationPrevious disabled={page <= 1} onClick={page <= 1 ? undefined : () => onPage(page - 1)} />
            </PaginationItem>
            {pageItems(page, last).map((item, index) =>
              item === "gap" ? (
                <PaginationItem key={`gap-${index}`}>
                  <PaginationEllipsis />
                </PaginationItem>
                )
                : (
                <PaginationItem key={item}>
                  <PaginationLink active={item === page} aria-label={`Go to page ${item}`} onClick={() => onPage(item)}>
                    {item}
                  </PaginationLink>
                </PaginationItem>
                ))}
            <PaginationItem>
              <PaginationNext disabled={page >= last} onClick={page >= last ? undefined : () => onPage(page + 1)} />
            </PaginationItem>
          </PaginationContent>
        </Pagination>
        )}
    </div>
    );
  }
