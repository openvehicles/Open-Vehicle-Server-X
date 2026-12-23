// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// /forum/following (SPEC §26.6, §26.14): the caller's followed threads —
// the `view=following` list, unread first as the server orders it — and
// the followed categories with their new-thread counts. Signed in; a
// signed-out visitor gets the sign-in card with `return_to`. At a wide
// viewport the rows' links name this list (`from=following`), so the
// split view of §26.10 keeps it on the left. The page shows the index tab
// bar with Following active (S3, round x11), so the reader can switch
// back to the lists.

import { useEffect, useMemo, useState } from "react";
import { UserMinus } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { SearchBox } from "@/components/search-box";
import { PageHeader } from "@/components/page-header";
import { FriendlyTime } from "@/components/friendly-time";
import { errorDetail } from "../../rpc";
import { href, type ForumView, type Place } from "../../router";
import { listCategories, listThreads, unfollowCategory, type Category, type Thread, type ThreadList } from "./api";
import { forumPlace, ForumError, ForumLoading, ForumPage, ForumPager, SignInCard, threadPlace, threadPlaceWithFrom, UnreadBadge, AuthorName, useNoIndex } from "./common";
import { ListTabs } from "./tabs";
import { useWide } from "./split";

// The new-thread count of a followed category (SPEC §26.14): the server
// caps it at 99, and the value 99 reads "99+".
export function NewThreadsBadge({ count }: { count: number })
  {
  return (
    <Badge variant="secondary" aria-label={`${count} new topics`} data-new-threads>
      {count >= 99 ? "99+" : count}
    </Badge>
    );
  }

// One row of the Threads table: the title links to the first unread
// post, so the reader lands on what is new (SPEC §26.14). `from`
// (SPEC 26.10): at a wide viewport the link names this list.
function FollowingThreadRow({ thread, admin, from }: { thread: Thread; admin: boolean; from: string })
  {
  const post = thread.firstUnreadPostId ?? undefined;
  return (
    <TableRow data-thread-row={thread.id}>
      <TableCell className="min-w-0 max-w-[42ch] sm:max-w-[64ch]">
        <span className="flex min-w-0 flex-wrap items-center gap-1.5">
          <a href={href(from === "" ? threadPlace(thread, post) : threadPlaceWithFrom(thread, from, post))} className="min-w-0 truncate font-medium hover:underline">
            {thread.title}
          </a>
          <UnreadBadge unread={thread.unread} />
        </span>
      </TableCell>
      <TableCell className="text-muted-foreground">{thread.category.title}</TableCell>
      <TableCell className="text-muted-foreground">
        <AuthorName name={thread.authorName} author={thread.author} admin={admin} />
      </TableCell>
      <TableCell className="text-muted-foreground">
        <FriendlyTime at={thread.lastPostAt} />
      </TableCell>
    </TableRow>
    );
  }

// The Threads card: the followed threads with the search box over the
// loaded rows and the pager.
function FollowingThreadsCard({ list, admin, from, query, onQuery, onPage }: {
  list: ThreadList;
  admin: boolean;
  from: string;
  query: string;
  onQuery: (query: string) => void;
  onPage: (page: number) => void;
  })
  {
  // The search box over the loaded rows (rule 6): a case-insensitive
  // match on the title and the category name.
  const text = query.trim().toLowerCase();
  const rows = useMemo(() =>
    text === ""
      ? list.items
      : list.items.filter((thread) =>
          thread.title.toLowerCase().includes(text) || thread.category.title.toLowerCase().includes(text)),
    [list, text]);
  return (
    <>
      <Card data-following-threads>
        <CardHeader>
          <CardTitle>Threads</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <SearchBox
          value={query}
          onChange={onQuery}
          placeholder="Search these threads…"
          label="Search your followed threads"
          title="Title and category"
          count={text === "" ? undefined : { shown: rows.length, total: list.items.length }}
          />
          {list.items.length === 0 ? (
            <p className="text-sm text-muted-foreground" data-no-threads>
              You are not following any threads yet. Follow one from its page.
            </p>
            ) : rows.length === 0 ? (
            <p className="text-sm text-muted-foreground" data-no-threads>
              No followed threads match.
            </p>
            ) : (
            <Table data-thread-list>
              <TableHeader>
                <TableRow>
                  <TableHead>Topic</TableHead>
                  <TableHead>Category</TableHead>
                  <TableHead>Author</TableHead>
                  <TableHead>Last post</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {rows.map((thread) => (
                  <FollowingThreadRow key={thread.id} thread={thread} admin={admin} from={from} />
                  ))}
              </TableBody>
            </Table>
            )}
        </CardContent>
      </Card>
      {list.items.length === 0 ? null : (
        <ForumPager
        page={list.page}
        pageSize={list.pageSize || 50}
        total={list.total}
        shown={list.items.length}
        onPage={onPage}
        />
        )}
    </>
    );
  }

// The Categories card: every followed category with its new-thread
// badge and an Unfollow button.
function FollowingCategoriesCard({ categories, onUnfollow }: { categories: Category[]; onUnfollow: (category: Category) => void })
  {
  return (
    <Card data-following-categories>
      <CardHeader>
        <CardTitle>Categories</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col divide-y">
        {categories.length === 0 ? (
          <p className="text-sm text-muted-foreground" data-no-categories>
            You are not following any categories yet. Follow one from its page.
          </p>
          ) : (
          categories.map((category) =>
            (
            <div key={category.slug} className="flex min-w-0 items-center gap-2 py-2 first:pt-0 last:pb-0" data-following-category={category.slug}>
              <a href={href(forumPlace({ view: "category", slug: category.slug, tab: "latest" }))} className="min-w-0 truncate text-sm font-medium hover:underline">
                {category.title}
              </a>
              {category.newThreadCount === null || category.newThreadCount <= 0 ? null : (
                <NewThreadsBadge count={category.newThreadCount} />
                )}
              <Button
              variant="ghost"
              size="icon-sm"
              className="ml-auto text-muted-foreground hover:text-foreground"
              aria-label={`Unfollow ${category.title}`}
              data-unfollow
              onClick={() => onUnfollow(category)}
              >
                <UserMinus aria-hidden />
              </Button>
            </div>
            ))
          )}
      </CardContent>
    </Card>
    );
  }

// The Following page: loads the followed threads and categories once
// signed in, shows the sign-in card otherwise.
export function FollowingPage({ at, signedIn, admin, go }: {
  at: Extract<ForumView, { view: "following" }>;
  signedIn: boolean;
  admin: boolean;
  go: (place: Place) => void;
  })
  {
  useNoIndex();
  const page = at.page ?? 1;
  // SPEC 26.10: at a wide viewport the rows' links carry `from=`,
  // so the split view keeps this list on the left.
  const wide = useWide();
  const from = wide ? "following" : "";
  const [threads, setThreads] = useState<ThreadList | null>(null);
  const [categories, setCategories] = useState<Category[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [query, setQuery] = useState("");

  useEffect(() =>
    {
    if (!signedIn)
      {
      return;
      }
    let gone = false;
    setError(null);
    setQuery("");
    Promise.all([listThreads({ view: "following", page }), listCategories()])
      .then(([list, rows]) =>
        {
        if (gone)
          {
          return;
          }
        setThreads(list);
        setCategories(rows.filter((row) => row.following === true));
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "Your followed threads could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [page, attempt, signedIn]);

  if (!signedIn)
    {
    return (
      <ForumPage>
        <PageHeader title="Following" />
        <ListTabs current="following" signedIn={signedIn} onSelect={(tab) => go(forumPlace({ view: "index", tab }))} />
        <SignInCard
        returnPath="/forum/following"
        title="Sign in to see what you follow"
        hint="Your followed threads and categories are yours alone."
        />
      </ForumPage>
      );
    }

  // Unfollow one category and drop it from the card in place.
  async function unfollow(category: Category)
    {
    setError(null);
    try
      {
      await unfollowCategory(category.id);
      setCategories((rows) => (rows ?? []).filter((row) => row.id !== category.id));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The category was not unfollowed."));
      }
    }

  // Page the followed list through the address.
  function onPage(next: number)
    {
    go(forumPlace({ view: "following", page: next > 1 ? next : undefined }));
    }

  return (
    <ForumPage>
      <PageHeader title="Following" />
      <ListTabs current="following" signedIn={signedIn} onSelect={(tab) => go(forumPlace({ view: "index", tab }))} />
      {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
      {error !== null ? null : threads === null || categories === null ? <ForumLoading rows={3} /> : (
        <div className="flex flex-col gap-4">
          <FollowingThreadsCard list={threads} admin={admin} from={from} query={query} onQuery={setQuery} onPage={onPage} />
          <FollowingCategoriesCard categories={categories} onUnfollow={(category) => void unfollow(category)} />
        </div>
        )}
    </ForumPage>
    );
  }
