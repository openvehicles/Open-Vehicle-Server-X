// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The forum pages (SPEC §26.3, §26.12): the index at `/forum` with its
// tabs (Categories is the index; Latest, New topics, Unread and
// Unanswered are thread lists), a category at `/forum/c/{slug}` with the
// same tabs, a thread, a new thread, search and the post permalinks. The
// lists page (`?page=`) with the site's page control. The entry keeps
// the signature the site frame calls; `admin` and `identity` come from
// the session (the author-name links and the reply reasons of 26.12).

import { useEffect, useMemo, useRef, useState } from "react";
import { BellOff, BellRing, CheckCheck, PlusSquare, Settings2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { SearchBox } from "@/components/search-box";
import { PageHeader } from "@/components/page-header";
import { FriendlyTime } from "@/components/friendly-time";
import { ApiError, errorDetail } from "../../rpc";
import { href, type ForumTab, type ForumView, type Place, type ThreadTab } from "../../router";
import { followCategory, listCategories, listThreads, markAllRead, seeCategory, tabQuery, unfollowCategory, type Category, type Thread, type ThreadList } from "./api";
import { forumPlace, ForumError, ForumLoading, ForumPage, NotFoundCard, PostHtml, ThreadBadges, threadPlace, threadPlaceWithFrom, UnreadBadge, AuthorName, ForumPager, type ForumIdentity } from "./common";
import { ListTabs } from "./tabs";
import { FollowingPage, NewThreadsBadge } from "./following";
import { ForumSettingsPage } from "./settings";
import { NewThreadPage } from "./new-thread";
import { ModerationButton, ModPage, useModCounts } from "./mod";
import { PostPage } from "./post";
import { SearchPage } from "./search";
import { ThreadPage } from "./thread";
import { ForumAdminPage } from "./admin";
import { ForumSplit, listFrom, useWide } from "./split";

// The forum entry the site frame calls: dispatches the view to its page.
export type { ForumIdentity } from "./common";
export function Forum({ at, signedIn, admin = false, moderator = false, identity = null, go }: {
  at: ForumView;
  signedIn: boolean;
  admin?: boolean;
  // A moderator or an admin (SPEC §26.7): the moderation pages and the
  // header's Moderation button. The session's `me.get` `moderator` flag
  // and the admin flag decide it; the server still checks every call.
  moderator?: boolean;
  identity?: ForumIdentity;
  go: (place: Place) => void;
  })
  {
  const wide = useWide();
  if (at.view === "category")
    {
    return <CategoryPage at={at} signedIn={signedIn} admin={admin} go={go} />;
    }
  if (at.view === "thread")
    {
    // SPEC 26.10: at 1100 px and up the thread shares one layout with
    // the list it came from; below that a thread page as before.
    if (wide)
      {
      return <ForumSplit at={at} signedIn={signedIn} admin={admin} identity={identity} go={go} />;
      }
    return <ThreadPage at={at} signedIn={signedIn} admin={admin} identity={identity} go={go} />;
    }
  if (at.view === "post")
    {
    return <PostPage id={at.id} go={go} />;
    }
  if (at.view === "new")
    {
    return <NewThreadPage category={at.category} signedIn={signedIn} go={go} />;
    }
  if (at.view === "search")
    {
    return <SearchPage at={at} admin={admin} go={go} />;
    }
  if (at.view === "following")
    {
    // SPEC 26.6, 26.14: the followed threads and categories; the page
    // itself asks a signed-out visitor to sign in.
    return <FollowingPage at={at} signedIn={signedIn} admin={admin} go={go} />;
    }
  if (at.view === "settings")
    {
    return <ForumSettingsPage signedIn={signedIn} />;
    }
  if (at.view === "admin")
    {
    // SPEC 26.12 "Forum admin": admins only; anyone else reads it as a
    // page that is not there.
    return admin
      ? <ForumPage><ForumAdminPage go={go} /></ForumPage>
      : <ForumPage><NotFoundCard title="Not found" /></ForumPage>;
    }
  if (at.view === "mod")
    {
    // SPEC 26.7, "Moderation built now": moderators and admins; anyone
    // else reads it as a page that is not there.
    return moderator
      ? <ForumPage><ModPage at={at} admin={admin} go={go} /></ForumPage>
      : <ForumPage><NotFoundCard title="Not found" /></ForumPage>;
    }
  return <IndexPage at={at} signedIn={signedIn} admin={admin} moderator={moderator} go={go} />;
  }

// "Mark all read" (SPEC 26.12): forum.read.mark_all, on the index lists
// without a category and on a category page with its slug. The lists
// refetch afterwards.
function MarkAllReadButton({ category, onDone }: { category?: string; onDone: () => void })
  {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // forum.read.mark_all, then the caller refetches through `onDone`.
  async function run()
    {
    setBusy(true);
    setError(null);
    try
      {
      await markAllRead(category);
      onDone();
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The threads were not marked read."));
      }
    finally
      {
      setBusy(false);
      }
    }
  return (
    <span className="flex items-center gap-2">
      {error === null ? null : <span role="alert" className="text-sm text-status-error">{error}</span>}
      <Button
      type="button"
      variant="outline"
      size="sm"
      disabled={busy}
      data-mark-all-read
      onClick={() => void run()}
      >
        <CheckCheck aria-hidden />
        Mark all read
      </Button>
    </span>
    );
  }

// One row of the thread tables, shared by the index lists and the
// category pages. The author links for an admin (SPEC 26.12); the latest
// titles cut with an ellipsis, so nothing scrolls sideways at 360 px.
// `from` (SPEC 26.10): at a wide viewport the row's link names the list,
// so the split view's left pane survives.
function ThreadRow({ thread, admin, showCategory, from }: { thread: Thread; admin: boolean; showCategory: boolean; from: string })
  {
  return (
    <TableRow data-thread-row={thread.id}>
      <TableCell className="min-w-0 max-w-[42ch] sm:max-w-[64ch]">
        <span className="flex min-w-0 flex-wrap items-center gap-1.5">
          <a href={href(from === "" ? threadPlace(thread) : threadPlaceWithFrom(thread, from))} className="min-w-0 truncate font-medium hover:underline">
            {thread.title}
          </a>
          <ThreadBadges thread={thread} />
          <UnreadBadge unread={thread.unread} />
        </span>
      </TableCell>
      {showCategory ? <TableCell className="text-muted-foreground">{thread.category.title}</TableCell> : null}
      <TableCell className="text-muted-foreground">
        <AuthorName name={thread.authorName} author={thread.author} admin={admin} />
      </TableCell>
      <TableCell className="text-right">{Math.max(0, thread.postCount - 1)}</TableCell>
      <TableCell className="text-muted-foreground">
        <FriendlyTime at={thread.lastPostAt} />
      </TableCell>
    </TableRow>
    );
  }

// The thread table under a list: one ThreadRow per thread.
function ThreadTable({ list, admin, showCategory, from }: { list: ThreadList; admin: boolean; showCategory: boolean; from: string })
  {
  return (
    <Table data-thread-list>
      <TableHeader>
        <TableRow>
          <TableHead>Topic</TableHead>
          {showCategory ? <TableHead>Category</TableHead> : null}
          <TableHead>Author</TableHead>
          <TableHead className="text-right">Replies</TableHead>
          <TableHead>Last post</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {list.items.map((thread) => (
          <ThreadRow key={thread.id} thread={thread} admin={admin} showCategory={showCategory} from={from} />
          ))}
      </TableBody>
    </Table>
    );
  }

// The page control under a thread list (SPEC 26.12 "Page control"): the
// page lives in the URL, so Back works.
function ThreadListPane({ list, at, admin, go }: {
  list: ThreadList | null;
  at: { view: "index"; tab: ThreadTab } | { view: "category"; slug: string; tab: ThreadTab };
  admin: boolean;
  go: (place: Place) => void;
  })
  {
  // SPEC 26.10: at a wide viewport the rows' links name the list, so
  // the split view keeps it on the left.
  const wide = useWide();
  const from = wide ? listFrom(at) : "";
  if (list === null)
    {
    return <ForumLoading rows={3} />;
    }
  if (list.items.length === 0)
    {
    return (
      <p className="text-sm text-muted-foreground" data-no-threads>
        No threads here yet.
      </p>
      );
    }
  return (
    <>
      <Card>
        <CardContent>
          <ThreadTable list={list} admin={admin} showCategory={at.view === "index"} from={from} />
        </CardContent>
      </Card>
      <ForumPager
      page={list.page}
      pageSize={list.pageSize || 50}
      total={list.total}
      shown={list.items.length}
      onPage={(next) =>
        go(at.view === "index"
          ? forumPlace({ view: "index", tab: at.tab, page: next > 1 ? next : undefined })
          : forumPlace({ view: "category", slug: at.slug, tab: at.tab, page: next > 1 ? next : undefined }))
        }
      />
    </>
    );
  }

// `/forum`: the tabs, the search and New thread on one row, no tagline
// (SPEC 26.12 "Forum index"). Categories is the tree of cards; the other
// tabs are the forum-wide thread lists.
function IndexPage({ at, signedIn, admin, moderator, go }: { at: Extract<ForumView, { view: "index" }>; signedIn: boolean; admin: boolean; moderator: boolean; go: (place: Place) => void })
  {
  const tab: ForumTab = !signedIn && at.tab === "unread" ? "latest" : at.tab;
  const modCounts = useModCounts(moderator);
  const [categories, setCategories] = useState<Category[] | null>(null);
  const [threads, setThreads] = useState<ThreadList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [query, setQuery] = useState("");
  const page = at.page ?? 1;

  useEffect(() =>
    {
    let gone = false;
    setError(null);
    if (tab === "categories")
      {
      setThreads(null);
      listCategories()
        .then((rows) =>
          {
          if (!gone)
            {
            setCategories(rows);
            }
          })
        .catch((caught: unknown) =>
          {
          if (!gone)
            {
            setError(errorDetail(caught, "The forum could not be loaded."));
            }
          });
      return () =>
        {
        gone = true;
        };
      }
    setCategories(null);
    const { view, sort } = tabQuery(tab);
    listThreads({ view, sort, page })
      .then((list) =>
        {
        if (!gone)
          {
          setThreads(list);
          }
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The threads could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [tab, page, attempt, signedIn]);

  // Navigates as the query is typed: non-empty to the search view,
  // empty back to the list.
  function onQuery(next: string)
    {
    setQuery(next);
    const text = next.trim();
    go(forumPlace(text === "" ? { view: "index", tab } : { view: "search", q: text }));
    }

  return (
    <ForumPage>
      <PageHeader title="Forums" />
      <div className="flex flex-col gap-4">
        <div className="flex flex-wrap items-center gap-2" data-forum-toolbar>
          <SearchBox
          value={query}
          onChange={onQuery}
          placeholder="Search the forums…"
          label="Search the forums"
          className="min-w-0 flex-1 basis-64 sm:flex-none"
          />
          {signedIn ? (
            <Button size="sm" className="sm:ml-auto" onClick={() => go(forumPlace({ view: "new" }))}>
              <PlusSquare aria-hidden />
              New thread
            </Button>
            ) : null}
          {moderator ? <ModerationButton counts={modCounts} go={go} /> : null}
          {admin ? (
            <Button size="sm" variant="outline" className={signedIn ? "" : "sm:ml-auto"} onClick={() => go(forumPlace({ view: "admin" }))} data-manage-forums>
              <Settings2 aria-hidden />
              Manage forums
            </Button>
            ) : null}
        </div>
        <ListTabs
        current={tab}
        signedIn={signedIn}
        onSelect={(next) => go(forumPlace({ view: "index", tab: next }))}
        />
        {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
        {tab === "categories" ? (
          <CategoryIndex
          categories={categories}
          error={error}
          loading={categories === null && error === null}
          onRetry={() => setAttempt((value) => value + 1)}
          />
          ) : (
          <>
            {signedIn ? (
              <div className="flex justify-end">
                <MarkAllReadButton onDone={() => setAttempt((value) => value + 1)} />
              </div>
              ) : null}
            <ThreadListPane
            list={threads}
            at={{ view: "index", tab }}
            admin={admin}
            go={go}
            />
          </>
          )}
      </div>
    </ForumPage>
    );
  }

// The Categories tab (SPEC 26.12 "Forum index"): each top-level category
// a card; a group that holds no threads of its own shows no counts in
// its header; each child row shows its counts and its latest thread
// (ellipsis), and its own children as a line of small links. Nothing
// scrolls sideways at any width down to 360 px.
function CategoryIndex({ categories, error, loading, onRetry }: {
  categories: Category[] | null;
  error: string | null;
  loading: boolean;
  onRetry: () => void;
  })
  {
  const byParent = useMemo(() =>
    {
    const map = new Map<number, Category[]>();
    for (const category of categories ?? [])
      {
      if (category.parentId !== null)
        {
        const list = map.get(category.parentId) ?? [];
        list.push(category);
        map.set(category.parentId, list);
        }
      }
    for (const list of map.values())
      {
      list.sort((left, right) => left.position - right.position);
      }
    return map;
    }, [categories]);

  const groups = useMemo(() =>
    {
    if (categories === null)
      {
      return [];
      }
    const known = new Set(categories.map((category) => category.id));
    const roots = categories.filter((category) => category.parentId === null || !known.has(category.parentId));
    return [...roots].sort((left, right) => left.position - right.position).map((root) => ({ root, children: byParent.get(root.id) ?? [] }));
    }, [categories, byParent]);

  if (error !== null)
    {
    return <ForumError detail={error} onRetry={onRetry} />;
    }
  if (loading)
    {
    return <ForumLoading />;
    }
  if (categories !== null && categories.length === 0)
    {
    return <p className="text-sm text-muted-foreground">No categories yet.</p>;
    }
  return (
    <>
      {groups.map(({ root, children }) =>
        (
        <Card key={root.slug} data-category={root.slug}>
          <CardHeader>
            <CardTitle className="flex flex-wrap items-center gap-2">
              <a href={href(forumPlace({ view: "category", slug: root.slug, tab: "latest" }))} className="hover:underline">
                {root.title}
              </a>
              {root.readOnly ? <Badge variant="outline">Read-only</Badge> : null}
              {root.following === true && (root.newThreadCount ?? 0) > 0 ? <NewThreadsBadge count={root.newThreadCount!} /> : null}
            </CardTitle>
            {root.description === "" ? null : <CardDescription>{root.description}</CardDescription>}
            {/* A group that holds no threads of its own (a Drupal
            container) shows no counts in its header. */}
            {root.threadCount === 0 && children.length > 0 ? null : (
              <CardAction className="text-xs text-muted-foreground" data-category-counts>
                {root.threadCount} {root.threadCount === 1 ? "thread" : "threads"} · {root.postCount} {root.postCount === 1 ? "post" : "posts"}
                {root.latest === null ? null : (
                  <LatestLine latest={root.latest} />
                  )}
              </CardAction>
              )}
          </CardHeader>
          {children.length > 0 ? (
            <CardContent className="flex flex-col divide-y">
              {children.map((child) =>
                (
                <CategoryRow key={child.slug} category={child} grandchildren={byParent.get(child.id) ?? []} />
                ))}
            </CardContent>
            ) : null}
        </Card>
        ))}
    </>
    );
  }

// The latest-thread line of a group card's header.
function LatestLine({ latest }: { latest: NonNullable<Category["latest"]> })
  {
  return (
    <span className="mt-1 block max-w-56 truncate sm:max-w-xs" data-category-latest>
      Latest:{" "}
      <a href={href(threadPlace({ id: latest.threadId, slug: latest.threadSlug }))} className="hover:text-foreground">
        {latest.title}
      </a>
      {" · "}
      <FriendlyTime at={latest.at} />
    </span>
    );
  }

// One child row of a group card: counts, the latest thread (cut with an
// ellipsis, never wider than the row), and the child's own children as a
// line of small links under its name (SPEC 26.12: "Vehicle Support:
// Nissan Leaf, Renault Twizy, ...").
function CategoryRow({ category, grandchildren }: { category: Category; grandchildren: Category[] })
  {
  return (
    <div className="flex min-w-0 flex-col gap-1 py-2 first:pt-0 last:pb-0" data-category={category.slug}>
      <span className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1">
        <a href={href(forumPlace({ view: "category", slug: category.slug, tab: "latest" }))} className="text-sm font-medium hover:underline">
          {category.title}
        </a>
        {category.following === true && (category.newThreadCount ?? 0) > 0 ? <NewThreadsBadge count={category.newThreadCount!} /> : null}
        <span className="shrink-0 text-xs text-muted-foreground" data-category-counts>
          {category.threadCount} {category.threadCount === 1 ? "thread" : "threads"} · {category.postCount} {category.postCount === 1 ? "post" : "posts"}
        </span>
        {category.latest === null ? null : (
          <span className="flex min-w-0 items-baseline gap-1 text-xs text-muted-foreground sm:ml-auto" data-subcategory-latest>
            <span className="min-w-0 max-w-52 truncate sm:max-w-xs">
              <a href={href(threadPlace({ id: category.latest.threadId, slug: category.latest.threadSlug }))} className="hover:text-foreground">
                {category.latest.title}
              </a>
            </span>
            <FriendlyTime at={category.latest.at} />
          </span>
          )}
      </span>
      {grandchildren.length > 0 ? (
        <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs" data-grandchildren>
          {grandchildren.map((grandchild) => (
            <a
            key={grandchild.slug}
            href={href(forumPlace({ view: "category", slug: grandchild.slug, tab: "latest" }))}
            className="text-muted-foreground hover:text-foreground hover:underline"
            >
              {grandchild.title}
            </a>
            ))}
        </span>
        ) : null}
    </div>
    );
  }

// `/forum/c/{slug}`: the category, its sub-categories, then its threads
// under the same tabs (SPEC 26.12), paged, with Mark all read.
function CategoryPage({ at, signedIn, admin, go }: {
  at: Extract<ForumView, { view: "category" }>;
  signedIn: boolean;
  admin: boolean;
  go: (place: Place) => void;
  })
  {
  const [category, setCategory] = useState<Category | null>(null);
  const [missing, setMissing] = useState(false);
  const [children, setChildren] = useState<Category[]>([]);
  const [threads, setThreads] = useState<ThreadList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [followBusy, setFollowBusy] = useState(false);
  const [followError, setFollowError] = useState<string | null>(null);
  // The slug the read-mark call has run for, so `seen` fires once per
  // visit even when the effect reruns behind a page change or a toggle.
  const seenFor = useRef<string | null>(null);
  const tab = at.tab;
  const page = at.page ?? 1;

  useEffect(() =>
    {
    let gone = false;
    setError(null);
    setMissing(false);
    const { view, sort } = tabQuery(tab);
    Promise.all([listCategories(), listThreads({ category: at.slug, view, sort, page })])
      .then(([rows, list]) =>
        {
        if (gone)
          {
          return;
          }
        const own = rows.find((row) => row.slug === at.slug) ?? null;
        setCategory(own);
        setMissing(own === null);
        setChildren(own === null ? [] : rows.filter((row) => row.parentId === own!.id));
        setThreads(list);
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        // An unknown category slug is 404 on the thread list.
        if (caught instanceof ApiError && caught.status === 404)
          {
          setMissing(true);
          return;
          }
        setError(errorDetail(caught, "The category could not be loaded."));
        });
    return () =>
      {
      gone = true;
      };
    }, [at.slug, tab, page, attempt, signedIn]);

  // The read-mark rule of §26.6 for categories: once the first page of a
  // followed category has loaded, `forum.category.seen` moves `seen_at`
  // to now, so the new-thread counts start from here. Once per visit.
  useEffect(() =>
    {
    if (!signedIn || category === null || category.following !== true || threads === null || seenFor.current === at.slug)
      {
      return;
      }
    seenFor.current = at.slug;
    void seeCategory(category.id).catch(() => undefined);
    }, [signedIn, category, threads, at.slug]);

  // Follows or unfollows the category and updates the local flag.
  async function toggleFollow()
    {
    if (category === null)
      {
      return;
      }
    const follow = category.following !== true;
    setFollowBusy(true);
    setFollowError(null);
    try
      {
      if (follow)
        {
        await followCategory(category.id);
        }
      else
        {
        await unfollowCategory(category.id);
        }
      setCategory({ ...category, following: follow });
      }
    catch (caught)
      {
      setFollowError(errorDetail(caught, "The change failed."));
      }
    finally
      {
      setFollowBusy(false);
      }
    }

  if (missing)
    {
    return (
      <ForumPage>
        <NotFoundCard title="Category not found" />
      </ForumPage>
      );
    }
  return (
    <ForumPage>
      <div className="flex flex-col gap-4">
        {category === null && error === null ? <ForumLoading /> : null}
        {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
        {category === null ? null : (
          <>
            <div className="flex flex-col gap-2">
              <nav aria-label="Breadcrumb" className="flex items-center gap-1 text-xs text-muted-foreground">
                <a href={href(forumPlace({ view: "index", tab: "categories" }))} className="hover:text-foreground">Forums</a>
                <span>/</span>
                <span>{category.title}</span>
              </nav>
              <div className="flex flex-wrap items-center gap-2">
                <h1 className="text-xl font-semibold">{category.title}</h1>
                {category.readOnly ? <Badge variant="outline">Read-only</Badge> : null}
                {signedIn ? (
                  <Button size="sm" className="ml-auto" onClick={() => go(forumPlace({ view: "new", category: category.slug }))}>
                    <PlusSquare aria-hidden />
                    New thread
                  </Button>
                  ) : null}
                {signedIn ? (
                  <span className={signedIn ? "" : "ml-auto"} data-category-follow-group>
                    {followError === null ? null : <span role="alert" className="text-sm text-status-error">{followError}</span>}
                    <Button
                    variant="outline"
                    size="sm"
                    disabled={followBusy}
                    data-category-follow
                    onClick={() => void toggleFollow()}
                    >
                      {category.following ? <BellOff aria-hidden /> : <BellRing aria-hidden />}
                      {category.following ? "Following" : "Follow"}
                    </Button>
                  </span>
                  ) : null}
              </div>
              {category.descriptionHtml === "" ? null : <PostHtml html={category.descriptionHtml} className="text-sm text-muted-foreground" />}
            </div>
            {children.length > 0 ? (
              <div className="flex flex-wrap gap-2" data-subcategories>
                {children.map((child) => (
                  <a
                  key={child.slug}
                  href={href(forumPlace({ view: "category", slug: child.slug, tab: "latest" }))}
                  className="rounded-md border px-2.5 py-1 text-sm hover:bg-muted"
                  >
                    {child.title}
                    <span className="ml-1.5 text-xs text-muted-foreground">{child.threadCount}</span>
                  </a>
                  ))}
              </div>
              ) : null}
            <div className="flex flex-wrap items-center gap-2">
              <ListTabs
              current={tab}
              signedIn={signedIn}
              onSelect={(next) => go(forumPlace({ view: "category", slug: at.slug, tab: next === "categories" ? "latest" : next }))}
              />
              {signedIn ? (
                <span className="ml-auto">
                  <MarkAllReadButton category={at.slug} onDone={() => setAttempt((value) => value + 1)} />
                </span>
                ) : null}
            </div>
            <ThreadListPane
            list={threads}
            at={{ view: "category", slug: at.slug, tab }}
            admin={admin}
            go={go}
            />
          </>
          )}
      </div>
    </ForumPage>
    );
  }
