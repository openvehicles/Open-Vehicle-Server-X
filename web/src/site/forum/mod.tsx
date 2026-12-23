// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The moderation pages, `/forum/mod` (SPEC §26.7, "Moderation built
// now"): the review queue — one unreviewed post at a time, with the
// post before it, the author, and the actions OK and next, Hide, Edit,
// Lock thread, Mute author and Delete as spammer — and the open reports.
// Moderators and admins only; the Forum entry shows "Not found" to
// everyone else, and so does a 403 from the server. Every action except
// Edit marks the post reviewed and moves to the next one.

import { useEffect, useRef, useState } from "react";
import { Check, EyeOff, Link2, Lock, Pencil, ShieldAlert, VolumeX } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { PageHeader } from "@/components/page-header";
import { FriendlyTime } from "@/components/friendly-time";
import { EmptyState } from "@/components/empty-state";
import { ApiError, errorDetail } from "../../rpc";
import { href, type ForumView, type Place } from "../../router";
import {
  deleteSpammer,
  listReports,
  markReviewed,
  modCounts,
  moderatePost,
  moderateThread,
  muteUser,
  resolveReport,
  reviewNext,
  spamPreview,
  type ModCounts,
  type PageOf,
  type Post,
  type Report,
  type ReviewItem,
  type SpamPreview,
  } from "./api";
import {
  AuthorName,
  Avatar,
  ForumError,
  ForumLoading,
  ForumPager,
  NotFoundCard,
  PostHtml,
  ThreadLink,
  useNoIndex,
  } from "./common";
import { EditForm } from "./thread";

type ModAt = Extract<ForumView, { view: "mod" }>;

// The mute lengths of the review page (SPEC §26.7 "Mute"): 1 day, 1
// week, 1 month, forever. A `null` until is the forever mute.
const MUTE_CHOICES: { key: string; label: string; ms: number | null }[] =
  [
  { key: "1d", label: "1 day", ms: 86_400_000 },
  { key: "1w", label: "1 week", ms: 7 * 86_400_000 },
  { key: "1mo", label: "1 month", ms: 30 * 86_400_000 },
  { key: "forever", label: "Forever", ms: null },
  ];

// The ISO `until` of one mute choice; `null` is the forever mute.
function muteUntilOf(key: string): string | null
  {
  const choice = MUTE_CHOICES.find((entry) => entry.key === key);
  if (choice === undefined || choice.ms === null)
    {
    return null;
    }
  return new Date(Date.now() + choice.ms).toISOString();
  }

// A plain text excerpt of the server's post HTML, for a report row.
export function excerptOf(html: string | null, limit = 140): string
  {
  const text = (html ?? "")
    .replace(/<[^>]*>/g, " ")
    .replace(/\s+/g, " ")
    .replace(/\s+([.,!?;:])/g, "$1")
    .trim();
  return text.length > limit ? `${text.slice(0, limit - 1)}…` : text;
  }

// The moderation page: the Review or Reports pane under the page header.
export function ModPage({ at, admin, go }: { at: ModAt; admin: boolean; go: (place: Place) => void })
  {
  useNoIndex();
  const tabs: { key: "review" | "reports"; label: string }[] =
    [
    { key: "review", label: "Review" },
    { key: "reports", label: "Reports" },
    ];
  return (
    <div className="flex flex-col gap-4" data-forum-mod>
      <PageHeader
      title="Moderation"
      breadcrumbs={[<a key="forums" href={href({ name: "forum", at: { view: "index", tab: "categories" } })}>Forums</a>]}
      description="The review queue and the reports of the forum."
      tabs={
        <div role="group" aria-label="Moderation views" className="flex items-center gap-1" data-mod-tabs>
          {tabs.map((tab) => (
            <a
            key={tab.key}
            href={href({ name: "forum", at: tab.key === "review" ? { view: "mod", tab: "review" } : { view: "mod", tab: "reports" } })}
            aria-current={at.tab === tab.key ? "page" : undefined}
            data-mod-tab={tab.key}
            className={`rounded-md border px-2.5 py-1 text-xs ${at.tab === tab.key ? "bg-primary text-primary-foreground" : "hover:bg-muted"}`}
            >
              {tab.label}
            </a>
            ))}
        </div>
        }
      />
      {at.tab === "review" ? <ReviewPane admin={admin} /> : <ReportsPane at={at} go={go} />}
    </div>
    );
  }

// ── Review queue ─────────────────────────────────────────────────────

// One unreviewed post at a time with the actions of SPEC §26.7.
function ReviewPane({ admin }: { admin: boolean })
  {
  const [item, setItem] = useState<ReviewItem | null>(null);
  const [remaining, setRemaining] = useState(0);
  const [empty, setEmpty] = useState(false);
  const [forbidden, setForbidden] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState(false);
  const [muteOpen, setMuteOpen] = useState(false);
  const [spamOpen, setSpamOpen] = useState(false);
  const [attempt, setAttempt] = useState(0);
  // The item the running action belongs to, so a late answer for an old
  // post never advances the queue twice.
  const acting = useRef<number | null>(null);

  // Fetch the next post after `after`; an empty queue clears the item.
  async function load(after: number)
    {
    const next = await reviewNext(after);
    if (next === null)
      {
      setItem(null);
      setEmpty(true);
      setRemaining(0);
      }
    else
      {
      setItem(next);
      setEmpty(false);
      setRemaining(next.remaining);
      }
    }

  useEffect(() =>
    {
    let gone = false;
    setLoading(true);
    setError(null);
    setForbidden(false);
    reviewNext(0)
      .then((next) =>
        {
        if (gone)
          {
          return;
          }
        setLoading(false);
        if (next === null)
          {
          setItem(null);
          setEmpty(true);
          setRemaining(0);
          }
        else
          {
          setItem(next);
          setEmpty(false);
          setRemaining(next.remaining);
          }
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        setLoading(false);
        if (caught instanceof ApiError && (caught.status === 403 || caught.status === 404))
          {
          setForbidden(true);
          return;
          }
        setError(errorDetail(caught, "The review queue could not be loaded."));
        });
    return () =>
      {
      gone = true;
      };
    }, [attempt]);

  // One review action (SPEC §26.7): the action itself, then the mark,
  // then the next post with `after` = the id just handled. Edit is the
  // exception and never comes through here.
  async function act(id: number, run: () => Promise<void>, message: string)
    {
    if (busy || acting.current !== null)
      {
      return;
      }
    acting.current = id;
    setBusy(true);
    setError(null);
    setNotice(null);
    try
      {
      await run();
      await markReviewed(id);
      await load(id);
      setNotice(message);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The action failed."));
      }
    finally
      {
      acting.current = null;
      setBusy(false);
      }
    }

  // OK and next: only the mark, no moderation call.
  function okNext()
    {
    if (item === null || busy)
      {
      return;
      }
    const id = item.post.id;
    void act(id, async () => undefined, "Marked reviewed.");
    }

  // Hide the reviewed post, then mark and advance.
  function onHide()
    {
    if (item === null)
      {
      return;
      }
    const id = item.post.id;
    void act(id, async () =>
    {
    await moderatePost(id, "hide");
    }, "The post was hidden and marked reviewed.");
    }

  // Lock the post's thread, then mark and advance.
  function onLock()
    {
    if (item === null)
      {
      return;
      }
    const id = item.post.id;
    const threadId = item.thread.id;
    void act(id, async () =>
    {
    await moderateThread(threadId, "lock");
    }, "The thread was locked and the post marked reviewed.");
    }

  // Mute the post's author for the chosen length, then mark and advance.
  function onMute(key: string)
    {
    if (item === null)
      {
      return;
      }
    const id = item.post.id;
    const author = item.post.author;
    if (author === null || author === "")
      {
      setError("This post has no account to mute.");
      setMuteOpen(false);
      return;
      }
    setMuteOpen(false);
    void act(id, () => muteUser(author, muteUntilOf(key)), key === "forever" ? `${author} is muted until you unmute the account.` : `${author} is muted.`);
    }

  // Delete the author's account as a spammer and advance without a
  // mark (the post is gone with the account).
  function onSpam()
    {
    if (item === null)
      {
      return;
      }
    const id = item.post.id;
    const author = item.post.author;
    if (author === null || author === "")
      {
      setError("This post has no account to delete.");
      setSpamOpen(false);
      return;
      }
    setSpamOpen(false);
    setBusy(true);
    setError(null);
    setNotice(null);
    // The account is gone after this, the post with it: no mark to
    // send, the queue moves straight on past the id.
    acting.current = id;
    deleteSpammer(author)
      .then(() => load(id))
      .then(() => setNotice(`${author} was deleted as a spammer.`))
      .catch((caught: unknown) => setError(errorDetail(caught, "The account was not deleted.")))
      .finally(() =>
        {
        acting.current = null;
        setBusy(false);
        });
    }

  // `j` and Enter are OK and next (SPEC §26.7 "Review queue"), never
  // while the caller is typing or a dialog is open. Re-bound every
  // render, so the closure always sees the current state.
  useEffect(() =>
    {
    // The keydown handler: `j` or Enter is OK and next, but never while
    // the caller is typing or a dialog is open.
    function onKey(event: KeyboardEvent)
      {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey)
        {
        return;
        }
      if (editing || muteOpen || spamOpen || busy || item === null)
        {
        return;
        }
      const target = event.target as HTMLElement | null;
      if (target !== null && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT" || target.isContentEditable))
        {
        return;
        }
      // Enter on a focused button activates the button itself; the
      // window handler stands down so the queue does not move twice.
      if (target !== null && target.tagName === "BUTTON" && event.key === "Enter")
        {
        return;
        }
      if (event.key === "j" || event.key === "J" || event.key === "Enter")
        {
        event.preventDefault();
        okNext();
        }
      }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    });

  if (forbidden)
    {
    return <NotFoundCard title="Not found" />;
    }
  if (error !== null && item === null && !empty)
    {
    return <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />;
    }
  if (loading)
    {
    return <ForumLoading />;
    }
  const post = item === null ? null : item.post;
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="text-lg font-semibold">Review queue</h2>
        <Badge variant="secondary" data-review-remaining aria-label={`${remaining} posts left to review`}>
          {remaining} left
        </Badge>
        {notice === null ? null : <span role="status" className="text-sm text-status-ok" data-notice>{notice}</span>}
        {error === null ? null : <span role="alert" className="text-sm text-status-error">{error}</span>}
      </div>
      {empty || post === null || item === null ? (
        <EmptyState
        icon={<Check />}
        title="Nothing to review."
        hint="Every visible post has been reviewed. New posts land here as they arrive."
        />
        ) : (
        <>
          <div className="flex flex-col gap-1">
            <span className="flex flex-wrap items-center gap-1.5 text-sm">
              <ThreadLink thread={item.thread} post={post.id} className="font-medium hover:underline">
                {item.thread.title}
              </ThreadLink>
              <span className="text-muted-foreground">in</span>
              <a
              href={href({ name: "forum", at: { view: "category", slug: item.thread.category.slug, tab: "latest" } })}
              className="text-muted-foreground hover:text-foreground hover:underline"
              data-review-category
              >
                {item.thread.category.title}
              </a>
            </span>
          </div>
          {item.previous === null ? null : (
            <Card data-review-previous className="gap-0 overflow-hidden py-0 opacity-60">
              <CardHeader className="rounded-none border-b bg-muted py-2">
                <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-muted-foreground">
                  <Avatar name={item.previous.authorName} url={item.previous.authorAvatar} className="size-6" />
                  <AuthorName name={item.previous.authorName} author={item.previous.author} admin={admin} className="min-w-0 truncate" />
                  <span className="ml-auto flex shrink-0 items-center gap-2">
                    <FriendlyTime at={item.previous.createdAt} />
                    <Link2 aria-hidden className="size-3" />
                  </span>
                </div>
              </CardHeader>
              <CardContent className="pt-3">
                {item.previous.html === null ? null : <PostHtml html={item.previous.html} />}
              </CardContent>
            </Card>
            )}
          <Card data-review-post className="gap-0 overflow-hidden py-0">
            <CardHeader className="rounded-none border-b bg-muted py-2.5" data-post-header>
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <Avatar name={post.authorName} url={post.authorAvatar} />
                <AuthorName name={post.authorName} author={post.author} admin={admin} className="min-w-0 truncate text-sm font-medium" />
                {post.hidden ? <Badge variant="destructive">Hidden</Badge> : null}
                <span className="ml-auto flex shrink-0 items-center gap-2 text-xs text-muted-foreground">
                  <a
                  href={href({ name: "forum", at: { view: "post", id: post.id } })}
                  aria-label={`Permalink to post ${post.id}`}
                  data-post-number
                  className="hover:text-foreground hover:underline"
                  >
                    #{post.id}
                  </a>
                  <FriendlyTime at={post.createdAt} />
                  <Link2 aria-hidden className="size-3.5" />
                </span>
              </div>
            </CardHeader>
            <CardContent className="flex flex-col gap-2 pt-4">
              {editing ? (
                <EditForm
                post={post}
                busy={busy}
                onCancel={() => setEditing(false)}
                onSaved={(saved) =>
                  {
                  setItem({ ...item, post: saved });
                  setEditing(false);
                  }}
                />
                ) : (
                <>
                  {post.html === null ? null : <PostHtml html={post.html} />}
                  {post.attachments.length === 0 ? null : (
                    <ul className="flex flex-wrap gap-2" data-attachments>
                      {post.attachments.map((file) => (
                        <li key={file.id}>
                          <a href={file.url} className="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs text-muted-foreground hover:text-foreground">
                            {file.name}
                          </a>
                        </li>
                        ))}
                    </ul>
                    )}
                </>
                )}
              <AuthorCard post={post} admin={admin} facts={item.author} />
              <div className="flex flex-wrap items-center gap-1" data-review-actions>
                <Button size="sm" disabled={busy || editing} data-review-ok onClick={okNext}>
                  <Check aria-hidden />
                  OK and next
                </Button>
                <Button variant="outline" size="sm" disabled={busy || editing} onClick={onHide}>
                  <EyeOff aria-hidden />
                  Hide
                </Button>
                <Button variant="outline" size="sm" disabled={busy || editing} onClick={() => setEditing(true)}>
                  <Pencil aria-hidden />
                  Edit
                </Button>
                <Button variant="outline" size="sm" disabled={busy || editing} onClick={onLock}>
                  <Lock aria-hidden />
                  Lock thread
                </Button>
                <Button variant="outline" size="sm" disabled={busy || editing || post.author === null || post.author === ""} onClick={() => setMuteOpen(true)}>
                  <VolumeX aria-hidden />
                  Mute author
                </Button>
                <Button variant="destructive" size="sm" disabled={busy || editing || post.author === null || post.author === ""} onClick={() => setSpamOpen(true)}>
                  <ShieldAlert aria-hidden />
                  Delete as spammer
                </Button>
              </div>
            </CardContent>
          </Card>
          <MuteDialog
          open={muteOpen}
          username={post.author ?? ""}
          busy={busy}
          onMute={onMute}
          onClose={() => setMuteOpen(false)}
          />
          <SpamDialog
          open={spamOpen}
          username={post.author ?? ""}
          busy={busy}
          onConfirm={onSpam}
          onClose={() => setSpamOpen(false)}
          />
        </>
        )}
    </div>
    );
  }

// The author line of the review post (SPEC §26.7: "its author (link,
// join date, post count)"), from the `author` member of forum.review.next.
// The name links for an admin like everywhere else.
function AuthorCard({ post, admin, facts }: { post: Post; admin: boolean; facts: { joinedAt: string; postCount: number } | null })
  {
  return (
    <p className="flex flex-wrap items-center gap-1.5 border-t pt-2 text-xs text-muted-foreground" data-review-author>
      <AuthorName name={post.authorName} author={post.author} admin={admin} className="font-medium" />
      {facts === null ? null : (
        <span>
          · joined <FriendlyTime at={facts.joinedAt} /> · {facts.postCount} {facts.postCount === 1 ? "post" : "posts"}
        </span>
        )}
    </p>
    );
  }

// The mute dialog: the four durations of MUTE_CHOICES as the choices.
function MuteDialog({ open, username, busy, onMute, onClose }: {
  open: boolean;
  username: string;
  busy: boolean;
  onMute: (key: string) => void;
  onClose: () => void;
  })
  {
  return (
    <Dialog open={open} onOpenChange={(next) =>
      {
      if (!next)
        {
        onClose();
        }
      }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Mute {username}</DialogTitle>
          <DialogDescription>The account cannot post until the mute ends. It can still read and use support.</DialogDescription>
        </DialogHeader>
        <div className="grid grid-cols-2 gap-2" data-mute-choices>
          {MUTE_CHOICES.map((choice) => (
            <Button key={choice.key} variant="outline" disabled={busy} data-mute-choice={choice.key} onClick={() => onMute(choice.key)}>
              {choice.label}
            </Button>
            ))}
        </div>
        <DialogFooter>
          <Button type="button" variant="ghost" disabled={busy} onClick={onClose}>Cancel</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }

// The delete-as-spammer dialog: the deletion counts from spam.preview
// and the typed-username confirmation.
function SpamDialog({ open, username, busy, onConfirm, onClose }: {
  open: boolean;
  username: string;
  busy: boolean;
  onConfirm: () => void;
  onClose: () => void;
  })
  {
  const [preview, setPreview] = useState<SpamPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [typed, setTyped] = useState("");

  useEffect(() =>
    {
    if (!open)
      {
      return;
      }
    let gone = false;
    setPreview(null);
    setError(null);
    setTyped("");
    spamPreview(username)
      .then((counts) =>
        {
        if (!gone)
          {
          setPreview(counts);
          }
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The counts could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [open, username]);

  return (
    <Dialog open={open} onOpenChange={(next) =>
      {
      if (!next)
        {
        onClose();
        }
      }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Delete {username} as a spammer?</DialogTitle>
          <DialogDescription>
            This disables the account, closes its sessions, deletes its forum threads and posts, and then removes the account. It cannot be undone.
          </DialogDescription>
        </DialogHeader>
        {error === null ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
        {preview === null ? (
          <p role="status" className="text-sm text-muted-foreground">Counting the posts…</p>
          ) : (
          <p className="text-sm" data-spam-counts>
            This deletes{" "}
            <strong>{preview.threads} {preview.threads === 1 ? "thread" : "threads"}</strong>,{" "}
            <strong>{preview.posts} {preview.posts === 1 ? "post" : "posts"}</strong> and{" "}
            <strong>{preview.tickets} {preview.tickets === 1 ? "ticket" : "tickets"}</strong>.
          </p>
          )}
        <Input
        aria-label={`Type ${username} to confirm`}
        placeholder={username}
        value={typed}
        onChange={(event) => setTyped(event.target.value)}
        />
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
          <Button type="button" variant="destructive" disabled={busy || typed !== username || preview === null} data-spam-confirm onClick={onConfirm}>
            Delete as spammer
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }

// ── Reports ──────────────────────────────────────────────────────────

// The open reports as a paged table with Resolve and Hide post.
function ReportsPane({ at, go }: { at: ModAt; go: (place: Place) => void })
  {
  const page = at.page ?? 1;
  const [list, setList] = useState<PageOf<Report> | null>(null);
  const [forbidden, setForbidden] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busyId, setBusyId] = useState<number | null>(null);

  useEffect(() =>
    {
    let gone = false;
    setError(null);
    setForbidden(false);
    setList(null);
    listReports("open", page)
      .then((rows) =>
        {
        if (!gone)
          {
          setList(rows);
          }
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        if (caught instanceof ApiError && (caught.status === 403 || caught.status === 404))
          {
          setForbidden(true);
          return;
          }
        setError(errorDetail(caught, "The reports could not be loaded."));
        });
    return () =>
      {
      gone = true;
      };
    }, [page, attempt]);

  // Resolve one report and reload the list (stepping back a page if
  // this page emptied; see the note below).
  async function resolve(id: number)
    {
    setBusyId(id);
    setError(null);
    try
      {
      await resolveReport(id);
      const fresh = await listReports("open", page);
      // The last report on a later page leaves that page empty while earlier
      // pages still hold reports, so step back one page (review RC-15).
      if (fresh.items.length === 0 && page > 1)
        {
        go({ name: "forum", at: { view: "mod", tab: "reports", page: page - 1 } });
        return;
        }
      setList(fresh);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The report was not resolved."));
      }
    finally
      {
      setBusyId(null);
      }
    }

  // Hide the reported post and reload the list.
  async function hidePost(report: Report)
    {
    if (report.post === null)
      {
      return;
      }
    const id = report.id;
    setBusyId(id);
    setError(null);
    try
      {
      await moderatePost(report.post.id, "hide");
      setList(await listReports("open", page));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The post was not hidden."));
      }
    finally
      {
      setBusyId(null);
      }
    }

  if (forbidden)
    {
    return <NotFoundCard title="Not found" />;
    }
  return (
    <div className="flex flex-col gap-4">
      {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
      {list === null && error === null ? <ForumLoading /> : null}
      {list !== null && list.items.length === 0 ? (
        <EmptyState icon={<ShieldAlert />} title="No open reports." hint="Reports of posts land here for the moderators." />
        ) : null}
      {list !== null && list.items.length > 0 ? (
        <>
          <Card className="overflow-x-auto py-0">
            <Table data-report-list>
              <TableHeader>
                <TableRow>
                  <TableHead>Post</TableHead>
                  <TableHead>Thread</TableHead>
                  <TableHead>Reporter</TableHead>
                  <TableHead>Reason</TableHead>
                  <TableHead>Reported</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {list.items.map((report) => (
                  <TableRow key={report.id} data-report-row={report.id}>
                    <TableCell className="max-w-72">
                      {report.post === null ? (
                        <span className="text-muted-foreground">The post is gone.</span>
                        ) : (
                        <span className="flex items-center gap-2">
                          <Avatar name={report.post.authorName} url={report.post.authorAvatar} className="size-6" />
                          <span className="min-w-0">
                            <a
                            href={href({ name: "forum", at: { view: "post", id: report.post.id } })}
                            className="block truncate text-sm hover:underline"
                            title={excerptOf(report.post.html)}
                            >
                              {excerptOf(report.post.html)}
                            </a>
                            <span className="text-xs text-muted-foreground">by {report.post.authorName}</span>
                          </span>
                        </span>
                        )}
                    </TableCell>
                    <TableCell className="max-w-64">
                      {report.thread === null ? <span className="text-muted-foreground">—</span> : (
                        <ThreadLink thread={report.thread} className="block truncate text-sm hover:underline">
                          {report.thread.title}
                        </ThreadLink>
                        )}
                    </TableCell>
                    <TableCell className="text-sm">{report.reporter ?? "—"}</TableCell>
                    <TableCell className="max-w-48 truncate text-sm" title={report.reason}>{report.reason}</TableCell>
                    <TableCell className="text-sm text-muted-foreground"><FriendlyTime at={report.createdAt} /></TableCell>
                    <TableCell className="text-right">
                      <span className="inline-flex justify-end gap-1">
                        <Button variant="ghost" size="sm" disabled={busyId === report.id} data-resolve onClick={() => void resolve(report.id)}>
                          <Check aria-hidden />
                          Resolve
                        </Button>
                        <Button variant="ghost" size="sm" disabled={busyId === report.id || report.post === null} data-hide-post onClick={() => void hidePost(report)}>
                          <EyeOff aria-hidden />
                          Hide post
                        </Button>
                      </span>
                    </TableCell>
                  </TableRow>
                  ))}
              </TableBody>
            </Table>
          </Card>
          <ForumPager
          page={list.page}
          pageSize={list.pageSize || 50}
          total={list.total}
          shown={list.items.length}
          onPage={(next) => go({ name: "forum", at: { view: "mod", tab: "reports", page: next > 1 ? next : undefined } })}
          />
        </>
        ) : null}
    </div>
    );
  }

// The counts of the header button (SPEC §26.7 "No mail"): the review
// queue next to the reports, fetched for a moderator or an admin and
// refreshed when the window regains focus.
export function useModCounts(enabled: boolean): ModCounts | null
  {
  const [counts, setCounts] = useState<ModCounts | null>(null);
  useEffect(() =>
    {
    if (!enabled)
      {
      return;
      }
    let gone = false;
    const refresh = () =>
      {
      void modCounts()
        .then((next) =>
          {
          if (!gone)
            {
            setCounts(next);
            }
          })
        .catch(() => undefined);
      };
    refresh();
    window.addEventListener("focus", refresh);
    return () =>
      {
      gone = true;
      window.removeEventListener("focus", refresh);
      };
    }, [enabled]);
  return counts;
  }

// The header button into the moderation pages, with the live counts.
export function ModerationButton({ counts, go }: { counts: ModCounts | null; go: (place: Place) => void })
  {
  return (
    <Button
    size="sm"
    variant="outline"
    data-moderation
    onClick={() => go({ name: "forum", at: { view: "mod", tab: "review" } })}
    >
      <ShieldAlert aria-hidden />
      Moderation
      {counts === null ? null : (
        <span className="flex items-center gap-1">
          {counts.review > 0 ? (
            <Badge data-mod-count-review aria-label={`${counts.review} posts to review`}>{counts.review}</Badge>
            ) : null}
          {counts.reports > 0 ? (
            <Badge variant="destructive" data-mod-count-reports aria-label={`${counts.reports} open reports`}>{counts.reports}</Badge>
            ) : null}
        </span>
        )}
    </Button>
    );
  }
