// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The one support page (SPEC §26.13 "One support page"): tabs My tickets |
// Queue | Assigned to me (the last two for support engineers and admins;
// the default tab is Queue for them, My tickets for everyone else), the
// tab in the URL (`?tab=`). The list API still pages with a cursor, so
// the page control is Prev/Next page buttons over the cursor stack
// (reported in the round notes).

import { useEffect, useMemo, useRef, useState } from "react";
import { CirclePlus } from "lucide-react";
import { Button } from "@/components/ui/button";
import { EmptyState } from "@/components/empty-state";
import { Input } from "@/components/ui/input";
import { PageHeader } from "@/components/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Toolbar } from "@/components/toolbar";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { errorDetail } from "../../rpc";
import { href, navClick, type Place } from "../../router";
import { useSession } from "../../session";
import { listTickets, type Ticket, type TicketListCan } from "./api";
import { vehicleLine } from "./format";
import { statusWord, TicketStatusBadge } from "./status";
import { FriendlyTime } from "@/components/friendly-time";
import { AuthorName } from "../forum/common";

// The one support page (SPEC §26.13 "One support page"): tabs My tickets |
// Queue | Assigned to me (the last two for support engineers and admins;
// the default tab is Queue for them, My tickets for everyone else), the
// tab in the URL (`?tab=`). The list API still pages with a cursor, so
// the page control is Prev/Next page buttons over the cursor stack
// (reported in the round notes).

export type ListTab = "mine" | "queue" | "assigned";

export type ListFilters = { tab: ListTab; status: string; assignee: string; opener: string; q: string };

// `tab` of the URL is `mine`, `queue` or `assigned`; `status` is `open`,
// `answered` or `closed`; anything else (nothing, `all`) means all
// statuses.
export function parseListQuery(query: string): ListFilters
  {
  const params = new URLSearchParams(query);
  const tab = params.get("tab");
  const status = params.get("status") ?? "";
  return {
    tab: tab === "queue" || tab === "assigned" || tab === "mine" ? tab : "mine",
    status: status === "open" || status === "answered" || status === "closed" ? status : "",
    assignee: params.get("assignee") ?? "",
    opener: params.get("opener") ?? "",
    q: params.get("q") ?? "",
    };
  }

// The API call's query for one tab and filter set. The queue filters
// `assignee` and `opener` are engineer filters (SPEC §26.5) and `q` is a
// client-side filter of the loaded page, so the server only ever hears
// `status`, `assignee`, `opener`, `limit` and `cursor`.
//
// The tabs map to filters: My tickets is `opener={caller}` for a caller
// the server would show the queue (an engineer's plain list is the
// queue), Queue is no owner filter, Assigned to me is `assignee=me`.
export function listApiQuery(filters: ListFilters, cursor: string | undefined, engineer: boolean, username: string | null): string
  {
  const params = new URLSearchParams();
  if (filters.tab === "assigned" && engineer)
    {
    params.set("assignee", "me");
    }
  else if (filters.tab === "mine" && engineer && username)
    {
    params.set("opener", username);
    }
  if (filters.status !== "")
    {
    params.set("status", filters.status);
    }
  if (filters.tab === "queue" && filters.assignee !== "")
    {
    params.set("assignee", filters.assignee);
    }
  if (filters.tab === "queue" && filters.opener !== "")
    {
    params.set("opener", filters.opener);
    }
  params.set("limit", "50");
  if (cursor !== undefined && cursor !== "")
    {
    params.set("cursor", cursor);
    }
  const query = params.toString();
  return query === "" ? "" : `?${query}`;
  }

// The filter chips use the status words of SPEC §26.13.
function statusChips(engineer: boolean): { key: string; label: string }[]
  {
  return [
  { key: "all", label: "All" },
  { key: "open", label: statusWord("open", engineer) },
  { key: "answered", label: statusWord("answered", engineer) },
  { key: "closed", label: statusWord("closed", engineer) },
  ];
  }

type Page = { cursor: string; next: string | null; items: Ticket[] };

// The pane itself: tabs, filters, the table or compact rows, and the pager.
export function TicketListPane({ query, go, activeId, compact }: {
  query: string;
  go: (place: Place) => void;
  activeId?: number;
  // In the split view's left pane: no description line.
  compact?: boolean;
  })
  {
  const { account } = useSession();
  const filters = useMemo(() => parseListQuery(query), [query]);
  const username = account?.username ?? null;
  // An admin is queue-capable from the session alone; an engineer is one
  // when the server said so (`can` of the list answer).
  const [can, setCan] = useState<TicketListCan | undefined>(undefined);
  const engineer = account?.admin === true || can?.queue === true || can?.engineer === true;
  const [pages, setPages] = useState<Page[]>([]);
  const [page, setPage] = useState(0);
  const [state, setState] = useState<"loading" | "ok" | "error">("loading");
  const [error, setError] = useState("");
  const [moving, setMoving] = useState(false);
  // The tab the URL asked for, resolved: an engineer whose URL carries no
  // tab lands on Queue; the normalised tab rides back into the URL once
  // the server said `can.engineer`.
  const tab: ListTab = filters.tab === "queue" || filters.tab === "assigned"
    ? (engineer ? filters.tab : "mine")
    : engineer ? "queue" : "mine";
  const normalised = useRef(false);

  useEffect(() =>
    {
    let gone = false;
    setState("loading");
    setError("");
    setPages([]);
    setPage(0);
    normalised.current = false;
    listTickets(listApiQuery({ ...filters, tab }, undefined, engineer, username)).then((next) =>
      {
      if (gone)
        {
        return;
        }
      setCan(next.can);
      setPages([{ cursor: "", next: next.next_cursor, items: next.items }]);
      setState("ok");
      }).catch((caught: unknown) =>
      {
      if (gone)
        {
        return;
        }
      setError(errorDetail(caught, "The tickets could not be loaded."));
      setState("error");
      });
    return () =>
      {
      gone = true;
      };
    // The list refetches when the URL's query or the resolved tab moves.
    // `engineer` starts false for a non-admin and flips once `can`
    // arrives; the effect's second run then re-fetches with the engineer
    // filters in place.
    }, [query, tab, engineer, username]);

  // An engineer who arrived without `?tab=` keeps Queue in the address,
  // so reloads and links land on the same tab.
  useEffect(() =>
    {
    // Beside an open ticket (the split view) the list must not move the
    // address: that would close the ticket.
    if (compact || !engineer || normalised.current || filters.tab === tab)
      {
      return;
      }
    normalised.current = true;
    setFilters({ tab });
    }, [compact, engineer, tab, filters.tab]);

  // Write the filters back into the URL and navigate there.
  function setFilters(patch: Partial<ListFilters>)
    {
    const next = { ...filters, ...patch };
    const params = new URLSearchParams();
    // The tab rides in the address except for a plain viewer's My
    // tickets, which is what a bare /support means.
    if (!(next.tab === "mine" && !engineer))
      {
      params.set("tab", next.tab);
      }
    if (next.status !== "")
      {
      params.set("status", next.status);
      }
    if (next.assignee !== "")
      {
      params.set("assignee", next.assignee);
      }
    if (next.opener !== "")
      {
      params.set("opener", next.opener);
      }
    if (next.q !== "")
      {
      params.set("q", next.q);
      }
    const text = params.toString();
    go({ name: "support", at: { view: "list", query: text } });
    }

  // The cursor paging: one page held at a time, Next fetches with the
  // answer's `next_cursor`, Prev refetches with the stored cursor of the
  // page before. The cursors live only in this visit.
  async function turnTo(next: number)
    {
    if (moving || next < 0)
      {
      return;
      }
    const held = pages[next];
    if (held !== undefined)
      {
      setPage(next);
      return;
      }
    const from = pages[page]?.next ?? null;
    if (from === null)
      {
      return;
      }
    setMoving(true);
    try
      {
      const fetched = await listTickets(listApiQuery({ ...filters, tab }, from, engineer, username));
      setPages((prev) => [...prev, { cursor: from, next: fetched.next_cursor, items: fetched.items }]);
      setPage(next);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The tickets could not be loaded."));
      }
    finally
      {
      setMoving(false);
      }
    }

  const shown = pages[page]?.items ?? [];
  // The search box narrows the loaded rows; the contract has no
  // server-side ticket search (round report, spec issue 2).
  const needle = filters.q.trim().toLowerCase();
  const visible = needle === ""
    ? shown
    : shown.filter((ticket) => `${ticket.title} ${ticket.opener_name}`.toLowerCase().includes(needle));

  const newPlace: Place = { name: "support", at: { view: "new" } };
  const tabDefs: { key: ListTab; label: string }[] =
    [
    { key: "mine", label: "My tickets" },
    ...(engineer
      ? [
          { key: "queue" as const, label: "Queue" },
          { key: "assigned" as const, label: "Assigned to me" },
        ]
      : []),
    ];

  return (
    <div className="flex flex-col gap-4" data-ticket-list>
      <PageHeader
        title="Support"
        description={compact ? undefined : "Tickets you opened, the queue, and the tickets assigned to you. Attach logs, link a vehicle, and give the support engineer time-limited access to it."}
        actions={
          <Button size="sm" onClick={() => go(newPlace)}>
            <CirclePlus className="size-4" />
            New ticket
          </Button>
          }
        />
      <div role="group" aria-label="Ticket views" className="flex flex-wrap items-center gap-1" data-support-tabs>
        {tabDefs.map((def) => (
          <button
            key={def.key}
            type="button"
            aria-pressed={tab === def.key}
            data-support-tab={def.key}
            className={`h-8 rounded-md border px-2.5 text-xs ${tab === def.key ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
            onClick={() => setFilters({ tab: def.key })}
            >
            {def.label}
          </button>
          ))}
      </div>
      {error !== "" ? (
        <Alert variant="destructive">
          <AlertTitle>Tickets could not be loaded</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
        ) : null}
      {tab === "queue" && engineer ? (
        <>
        <Toolbar
          search=
            {{
            value: filters.q,
            onChange: (q) => setFilters({ q }),
            placeholder: "Search title or opener",
            label: "Search tickets",
            count: needle === "" ? undefined : { shown: visible.length, total: shown.length },
            }}
          chips={statusChips(true).map((chip) =>
            ({
            key: chip.key,
            label: chip.label,
            pressed: (filters.status === "" ? "all" : filters.status) === chip.key,
            onClick: () => setFilters({ status: chip.key === "all" ? "" : chip.key }),
            }))
            }
          chipLabel="Status"
          actions={compact ? undefined :
            <>
            <Input
              aria-label="Assignee"
              placeholder="Assignee: me, none, or a name"
              value={filters.assignee}
              onChange={(event) => setFilters({ assignee: event.target.value })}
              className="h-9 w-56"
              />
            <Input
              aria-label="Opener"
              placeholder="Opener name"
              value={filters.opener}
              onChange={(event) => setFilters({ opener: event.target.value })}
              className="h-9 w-40"
              />
            </>
            }
          />
        {compact ? (
          // The split view's narrow left column: the opener and assignee
          // filters get their own wrapping row, sized to the column, so
          // nothing overflows at 1280 px (round ui6, item 9).
          <div className="flex flex-wrap gap-2" data-support-filters>
            <Input
              aria-label="Assignee"
              placeholder="Assignee: me, none, or a name"
              value={filters.assignee}
              onChange={(event) => setFilters({ assignee: event.target.value })}
              className="h-9 min-w-0 flex-1 basis-40"
              />
            <Input
              aria-label="Opener"
              placeholder="Opener name"
              value={filters.opener}
              onChange={(event) => setFilters({ opener: event.target.value })}
              className="h-9 min-w-0 flex-1 basis-40"
              />
          </div>
          ) : null}
        </>
        ) : null}
      {state === "loading" ? (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-8 w-full" />
          <Skeleton className="h-8 w-full" />
          <Skeleton className="h-8 w-3/4" />
        </div>
        ) : state === "ok" && visible.length === 0 ? (
        <EmptyState
          title={shown.length === 0 ? "No tickets" : "No tickets match"}
          hint={shown.length === 0
            ? "Open a ticket when something does not work; support picks it up from the queue."
            : "Loosen the filters or clear the search."}
          action={shown.length === 0
            ? (
              <Button size="sm" variant="outline" onClick={() => go(newPlace)}>
                <CirclePlus className="size-4" />
                New ticket
              </Button>
              )
            : (
              <Button size="sm" variant="outline" onClick={() => setFilters({ status: "", assignee: "", opener: "", q: "" })}>
                Clear filters
              </Button>
              )}
          />
        ) : state === "ok" && compact ? (
        // The split pane's compact rows (round sui2, finding 4): the full
        // table clips in the 380 px column, so each ticket is a title line
        // (one line, ellipsis) over a muted `#id · status · opener ·
        // activity` line. The selected ticket is highlighted.
        <>
          <ul className="flex flex-col gap-1" data-ticket-compact-rows>
            {visible.map((ticket) =>
              {
              const place: Place = { name: "support", at: query === "" ? { view: "ticket", id: ticket.id } : { view: "ticket", id: ticket.id, from: query } };
              const selected = ticket.id === activeId;
              return (
                <li key={ticket.id}>
                  <a
                    href={href(place)}
                    onClick={navClick(go, place)}
                    aria-current={selected ? "page" : undefined}
                    data-active={selected ? "true" : undefined}
                    className={`block rounded-md px-2 py-1.5 ${selected ? "bg-muted" : "hover:bg-muted/50"}`}
                    >
                    <span className="block truncate text-sm font-medium">{ticket.title}</span>
                    <span className="mt-0.5 flex items-center gap-1.5 text-xs text-muted-foreground">
                      #{ticket.id}
                      <span aria-hidden="true">·</span>
                      <TicketStatusBadge status={ticket.status} engineer={engineer} small />
                      <span aria-hidden="true">·</span>
                      <span className="truncate">{ticket.opener_name}</span>
                      <span aria-hidden="true">·</span>
                      <FriendlyTime at={ticket.last_post_at} className="shrink-0" />
                    </span>
                  </a>
                </li>
                );
              })
              }
          </ul>
          <CursorPager page={page} moving={moving} hasPrev={page > 0} hasNext={(pages[page]?.next ?? null) !== null} onTurn={(next) => void turnTo(next)} />
          </>
        ) : state === "ok" ? (
        <>
          <div className="overflow-x-auto rounded-lg border" data-ticket-rows>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="w-12">#</TableHead>
                  <TableHead>Ticket</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead>Opener</TableHead>
                  <TableHead>Assignee</TableHead>
                  <TableHead>Vehicle</TableHead>
                  <TableHead className="text-right">Activity</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {visible.map((ticket) =>
                  {
                  const place: Place = { name: "support", at: query === "" ? { view: "ticket", id: ticket.id } : { view: "ticket", id: ticket.id, from: query } };
                  return (
                    <TableRow key={ticket.id} data-active={ticket.id === activeId ? "true" : undefined} className={ticket.id === activeId ? "bg-table-row-selected" : undefined}>
                      <TableCell className="text-muted-foreground">{ticket.id}</TableCell>
                      <TableCell>
                        <span className="flex items-center gap-2">
                          {ticket.unread > 0
                            ? <span aria-label={`${ticket.unread} unread`} title={`${ticket.unread} unread`} className="size-2 shrink-0 rounded-full bg-primary" />
                            : null}
                          <a href={href(place)} onClick={navClick(go, place)} className="font-medium hover:underline">
                            {ticket.title}
                          </a>
                        </span>
                      </TableCell>
                      <TableCell><TicketStatusBadge status={ticket.status} engineer={engineer} /></TableCell>
                      <TableCell><AuthorName name={ticket.opener_name} author={ticket.opener} admin={account?.admin === true} /></TableCell>
                      <TableCell>{ticket.assignee ?? "—"}</TableCell>
                      <TableCell className="text-muted-foreground">{ticket.vehicle ? vehicleLine(ticket.vehicle.id, ticket.vehicle_name ?? ticket.vehicle.name) : "—"}</TableCell>
                      <TableCell className="text-right"><FriendlyTime at={ticket.last_post_at} /></TableCell>
                    </TableRow>
                    );
                  })
                  }
              </TableBody>
            </Table>
          </div>
          <CursorPager page={page} moving={moving} hasPrev={page > 0} hasNext={(pages[page]?.next ?? null) !== null} onTurn={(next) => void turnTo(next)} />
        </>
        ) : null}
    </div>
    );
  }

// The list API still pages with a cursor (contract `support.tickets.list`),
// so the page control is Prev/Next over the cursors this visit collected;
// the page number stands in for `?page=`, which the API does not take.
function CursorPager({ page, moving, hasPrev, hasNext, onTurn }: {
  page: number;
  moving: boolean;
  hasPrev: boolean;
  hasNext: boolean;
  onTurn: (page: number) => void;
  })
  {
  if (!hasPrev && !hasNext)
    {
    return null;
    }
  return (
    <div className="flex items-center gap-2" data-cursor-pager>
      <Button variant="outline" size="sm" disabled={moving || !hasPrev} onClick={() => onTurn(page - 1)}>
        Previous page
      </Button>
      <span className="text-sm text-muted-foreground">Page {page + 1}</span>
      <Button variant="outline" size="sm" disabled={moving || !hasNext} onClick={() => onTurn(page + 1)}>
        Next page
      </Button>
    </div>
    );
  }
