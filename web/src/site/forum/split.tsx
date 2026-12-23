// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useCallback, useEffect, useState } from "react";
import type { KeyboardEvent } from "react";
import { Skeleton } from "@/components/ui/skeleton";
import { href, navClick, type ForumView, type Place } from "../../router";
import { listThreads, type Thread, type ThreadList, type ThreadQuery } from "./api";
import { threadPlaceWithFrom, UnreadBadge, type ForumIdentity } from "./common";
import { FriendlyTime } from "@/components/friendly-time";
import { ThreadPage } from "./thread";

// The split view of SPEC 26.10: at a viewport of 1100 px or wider a
// thread page shares one layout with the list the reader came from —
// the list on the left (about 40 %), the thread on the right. Below
// that width the forum behaves as before: a list page, then a thread
// page. The address carries the thread as before plus `from=` naming
// the list (`latest`, `unanswered`, `following`, `c/{category-slug}`),
// so a reload and Back rebuild both panes. Without `from` the left pane
// shows the thread's category.

export const SPLIT_MIN = 1100;

// True at a viewport of 1100 px or wider, live with window resizes.
export function useWide(): boolean
  {
  const [wide, setWide] = useState(() => window.innerWidth >= SPLIT_MIN);
  useEffect(() =>
    {
    const onResize = () => setWide(window.innerWidth >= SPLIT_MIN);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
    }, []);
  return wide;
  }

// The `from` value of a list place (SPEC 26.10): names the list the
// reader is on, so its rows can link to the split view. Empty for the
// places the SPEC leaves out (the Categories index, search, permalinks).
export function listFrom(at: ForumView): string
  {
  if (at.view === "index")
    {
    return at.tab === "categories" ? "" : at.tab;
    }
  if (at.view === "category")
    {
    return `c/${at.slug}`;
    }
  if (at.view === "following")
    {
    return "following";
    }
  return "";
  }

// The query of forum.threads.list for one `from` value, page 1: the
// list is the split view's starting point, paged later only in its own
// page.
function listQuery(from: string): ThreadQuery
  {
  if (from.startsWith("c/"))
    {
    return { category: from.slice(2) };
    }
  if (from === "following")
    {
    return { view: "following" };
    }
  if (from === "unread")
    {
    return { view: "unread" };
    }
  if (from === "unanswered")
    {
    return { view: "unanswered" };
    }
  if (from === "new")
    {
    return { sort: "new" };
    }
  return {};
  }

// The left pane (SPEC 26.10): the list the reader came from as compact
// rows — title over category · last post · unread — with the open
// thread highlighted. It refetches only when `from` changes: moving
// between threads keeps the list, its scroll and its loaded page.
// Keyboard: j/k move the selection, Enter opens it.
export function SplitListPane({ from, activeId, go }: {
  from: string;
  activeId: number;
  go: (place: Place) => void;
  })
  {
  const [list, setList] = useState<ThreadList | null>(null);
  const [cursor, setCursor] = useState(0);

  useEffect(() =>
    {
    if (from === "")
      {
      return;
      }
    let gone = false;
    setList(null);
    listThreads(listQuery(from))
      .then((next) =>
        {
        if (!gone)
          {
          setList(next);
          }
        })
      .catch(() =>
        {
        if (!gone)
          {
          setList({ items: [], page: 1, pageSize: 0, total: 0 });
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [from]);

  const rows = list?.items ?? [];
  // The selection follows the open thread; a list that arrives or
  // changes puts it back on the open thread's row.
  useEffect(() =>
    {
    setCursor(Math.max(0, rows.findIndex((thread) => thread.id === activeId)));
    // `rows` is the list's items; the list only changes with `from`.
    }, [activeId, list]);

  // j/k move the selection, Enter opens the selected thread.
  function onKeyDown(event: KeyboardEvent<HTMLDivElement>)
    {
    if (event.key === "j" && cursor < rows.length - 1)
      {
      event.preventDefault();
      setCursor(cursor + 1);
      }
    else if (event.key === "k" && cursor > 0)
      {
      event.preventDefault();
      setCursor(cursor - 1);
      }
    else if (event.key === "Enter")
      {
      const thread = rows[cursor];
      if (thread !== undefined)
        {
        event.preventDefault();
        go(threadPlaceWithFrom(thread, from, thread.firstUnreadPostId ?? undefined));
        }
      }
    }

  if (from === "")
    {
    // No `from` in the address and the thread's category not known
    // yet: a quiet skeleton until the thread pane reports it.
    return (
      <div className="flex flex-col gap-2" aria-hidden>
        <Skeleton className="h-10 w-full" />
        <Skeleton className="h-10 w-5/6" />
        <Skeleton className="h-10 w-4/6" />
      </div>
      );
    }
  return (
    <div
    tabIndex={0}
    data-split-list-pane
    aria-label="Thread list"
    onKeyDown={onKeyDown}
    className="flex flex-col gap-0.5 rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      {list === null ? (
        <>
          <Skeleton className="h-12 w-full" />
          <Skeleton className="h-12 w-full" />
          <Skeleton className="h-12 w-5/6" />
        </>
        ) : rows.length === 0 ? (
        <p className="text-sm text-muted-foreground" data-no-threads>
          No threads here yet.
        </p>
        ) : (
        rows.map((thread, index) =>
          {
          const post = thread.firstUnreadPostId ?? undefined;
          const place = threadPlaceWithFrom(thread, from, post);
          const selected = thread.id === activeId;
          return (
            <a
            key={thread.id}
            href={href(place)}
            onClick={navClick(go, place)}
            aria-current={selected ? "page" : undefined}
            data-split-row={thread.id}
            data-cursor={index === cursor ? "true" : undefined}
            className={`block rounded-md px-2 py-1.5 ${selected ? "bg-muted" : "hover:bg-muted/50"} ${index === cursor ? "ring-1 ring-ring" : ""}`}
            >
              <span className="block truncate text-sm font-medium">{thread.title}</span>
              <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
                <span className="min-w-0 truncate">{thread.category.title}</span>
                <span aria-hidden="true">·</span>
                <FriendlyTime at={thread.lastPostAt} className="shrink-0" />
                <UnreadBadge unread={thread.unread} />
              </span>
            </a>
            );
          })
        )}
    </div>
    );
  }

// The split view of a thread page (SPEC 26.10): the list on the left,
// the thread on the right. The right pane is the thread page itself;
// the address carries `from`, so a reload rebuilds both panes. Without
// `from` the left pane shows the thread's category, known once the
// thread pane has loaded.
export function ForumSplit({ at, signedIn, admin, identity, go }: {
  at: Extract<ForumView, { view: "thread" }>;
  signedIn: boolean;
  admin: boolean;
  identity: ForumIdentity;
  go: (place: Place) => void;
  })
  {
  const [fallback, setFallback] = useState<string | null>(null);
  const onThread = useCallback((thread: Thread) => setFallback(thread.category.slug), []);
  const from = at.from ?? (fallback === null ? "" : `c/${fallback}`);
  return (
    <div className="mx-auto flex w-full max-w-6xl items-start gap-6 px-4 py-6" data-split-view>
      <div className="w-[40%] shrink-0" data-split-list>
        <SplitListPane from={from} activeId={at.id} go={go} />
      </div>
      <div className="min-w-0 flex-1" data-split-thread>
        <ThreadPage at={at} signedIn={signedIn} admin={admin} identity={identity} go={go} embedded from={at.from ?? ""} onThread={onThread} />
      </div>
    </div>
    );
  }
