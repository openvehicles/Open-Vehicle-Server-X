// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { href, type ForumTab } from "../../router";
import { followingCount } from "./api";
import { forumPlace } from "./common";

// The forum index tab bar (SPEC §26.12, round x11): Categories | Latest |
// New topics | Unread (signed in) | Following (signed in, last), with a
// one-line hint on hover. Shared by the index pages, the category pages
// and the Following page, so the reader can always switch back.

// The header count (SPEC §26.6, §26.14): the sum of
// `forum.following.count` — the followed threads with unread posts plus
// the followed categories with new threads — the badge the top bar carried
// until round x11 (S3). Fetched for a signed-in user, on every navigation
// to a forum page (the tab bar remounts with the page), and every five
// minutes while the tab is visible. Null while unknown and for a
// signed-out frame.
export function useFollowingCount(signedIn: boolean): number | null
  {
  const [count, setCount] = useState<number | null>(null);
  useEffect(() =>
    {
    if (!signedIn)
      {
      setCount(null);
      return;
      }
    let gone = false;
    const refresh = () =>
      {
      void followingCount()
        .then((value) =>
          {
          if (!gone)
            {
            setCount(value.threads + value.categories);
            }
          })
        .catch(() =>
          {
          if (!gone)
            {
            setCount(null);
            }
          });
      };
    refresh();
    const timer = setInterval(() =>
      {
      // The five-minute tick counts only while the tab is visible.
      if (document.visibilityState !== "hidden")
        {
        refresh();
        }
      }, 5 * 60 * 1000);
    return () =>
      {
      gone = true;
      clearInterval(timer);
      };
    }, [signedIn]);
  return count;
  }

// The tabs of the index and the category pages (SPEC §26.12 "Forum
// index"): Categories is the tree; Latest, New topics, Unread and
// Unanswered are the thread lists.
const TAB_DEFS: { key: ForumTab; label: string; hint: string }[] =
  [
  { key: "categories", label: "Categories", hint: "All categories and their sub-forums." },
  { key: "latest", label: "Latest", hint: "Threads by their most recent post." },
  { key: "new", label: "New topics", hint: "Threads by when they were started." },
  { key: "unread", label: "Unread", hint: "Threads with posts you have not read yet." },
  { key: "unanswered", label: "Unanswered", hint: "Threads nobody has replied to yet." },
  ];

// The last tab (S3, round x11): `/forum/following`, signed in only, with
// the unread count of `forum.following.count` beside the label — the badge
// the top bar carried.
function FollowingTab({ current, count }: { current: boolean; count: number | null })
  {
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger
        render={
          <a
          href={href(forumPlace({ view: "following" }))}
          aria-pressed={current}
          data-forum-tab="following"
          data-hint="The threads and categories you follow."
          className={`inline-flex h-8 items-center gap-1 rounded-md border px-2.5 text-xs ${current ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
          />
          }
        >
          Following
        </TooltipTrigger>
        <TooltipContent>The threads and categories you follow.</TooltipContent>
      </Tooltip>
      {count !== null && count > 0 ? (
        <Badge className="ml-1" data-following-count aria-label={`${count} followed threads and categories with new posts`}>
          {count > 99 ? "99+" : count}
        </Badge>
        ) : null}
    </TooltipProvider>
    );
  }

// The tab bar of the forum lists. `current` is one of the index tabs, or
// "following" on the Following page. The other tabs go through `onSelect`
// (the caller navigates); Following is a plain link to `/forum/following`.
export function ListTabs({ current, onSelect, signedIn }: { current: ForumTab | "following"; onSelect: (tab: ForumTab) => void; signedIn: boolean })
  {
  const followingCount = useFollowingCount(signedIn);
  return (
    <div role="group" aria-label="Thread views" className="flex flex-wrap items-center gap-1" data-forum-tabs>
      {TAB_DEFS.filter((tab) => tab.key !== "unread" || signedIn).map((tab) =>
        (
        <TooltipProvider key={tab.key}>
          <Tooltip>
            <TooltipTrigger
            render={
              <button
              type="button"
              aria-pressed={current === tab.key}
              data-forum-tab={tab.key}
              data-hint={tab.hint}
              className={`h-8 rounded-md border px-2.5 text-xs ${current === tab.key ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
              onClick={() => onSelect(tab.key)}
              />
              }
            >
              {tab.label}
            </TooltipTrigger>
            <TooltipContent>{tab.hint}</TooltipContent>
          </Tooltip>
        </TooltipProvider>
        ))}
      {signedIn ? <FollowingTab current={current === "following"} count={followingCount} /> : null}
    </div>
    );
  }
