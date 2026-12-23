// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The thread page, `/forum/t/{id}/{slug}` (SPEC §26.3, §26.6, §26.7,
// §26.12): one page of 25 posts as Cards with the solid header bars,
// paged with the site's page control (`?page=`), the reply box with the
// `> In reply to …` prefill, the editor for the caller's own posts, and
// the moderator controls. Everything the caller may do comes from the
// response's `can` object.

import { Fragment, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { FolderInput, Link2, Lock, Pin, Pencil, EyeOff, Eye, BellRing, BellOff, Flag, Reply, ShieldAlert, Trash2, Undo2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { FriendlyTime } from "@/components/friendly-time";
import { ApiError, errorDetail, rest } from "../../rpc";
import { href, type ForumView, type Place } from "../../router";
import {
  createPost,
  deletePost,
  getThread,
  listCategories,
  listPostRevisions,
  markRead,
  moderatePost,
  moderateThread,
  reportPost,
  restorePost,
  setFollowing,
  updatePostBody,
  type Category,
  type Post,
  type Thread,
  type ThreadAction,
  type ThreadView,
  } from "./api";
import {
  forumPlace,
  ForumError,
  ForumLoading,
  ForumPage,
  ForumPager,
  Avatar,
  AuthorName,
  EditedMarker,
  MutedNotice,
  NotFoundCard,
  PostHtml,
  postChangeError,
  postNumber,
  rateLimitMessage,
  replyQuote,
  RevisionsDialog,
  SignInCard,
  signInHref,
  ThreadBadges,
  threadPlaceWithFrom,
  tombstoneText,
  type ForumIdentity,
  } from "./common";
import { absoluteTime } from "../../lib/time";
import { BodyEditor } from "./editor";

type ThreadAt = Extract<ForumView, { view: "thread" }>;

// The thread page: one page of posts, the reply box, the moderator
// controls; embeddable as the split view's right pane.
export function ThreadPage({ at, signedIn, admin = false, identity = null, go, embedded = false, from = "", onThread }: {
  at: ThreadAt;
  signedIn: boolean;
  admin?: boolean;
  identity?: ForumIdentity;
  go: (place: Place) => void;
  // In the split view's right pane (SPEC 26.10): no page wrapper — the
  // pane's layout is the split's.
  embedded?: boolean;
  // The `from` of the address (SPEC 26.10): the thread's own places
  // (paging, the post of a fresh reply) keep it, so the split view's
  // left pane survives.
  from?: string;
  // The thread, once loaded — the split view reads the category from it
  // when the address carries no `from`.
  onThread?: (thread: Thread) => void;
  })
  {
  const [view, setView] = useState<ThreadView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notFound, setNotFound] = useState(false);
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState<number | null>(null);
  const [confirmHide, setConfirmHide] = useState<{ kind: "thread" } | { kind: "post"; post: Post } | null>(null);
  // SPEC 26.14: the delete confirm names what a delete does to the
  // thread, from the server's `can.delete_thread` — the whole thread,
  // or a tombstone (or a note in the first post's place). Never guessed.
  const [confirmDelete, setConfirmDelete] = useState<{ post: Post; first: boolean; wholeThread: boolean } | null>(null);
  const [revisionsFor, setRevisionsFor] = useState<number | null>(null);
  const [moveOpen, setMoveOpen] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const marked = useRef<number | null>(null);
  // The posts the caller wrote from this page. Their read marker may
  // lag the reply by a round trip, so the page never shows the New mark
  // on its own fresh posts.
  const ownPosts = useRef<Set<number>>(new Set());
  // The reply prefill of a "Reply" on a post (SPEC 26.12): the quote
  // line, then the cursor in the box at the bottom.
  const [replySeed, setReplySeed] = useState<string | null>(null);

  const page = at.page ?? 1;

  // The thread's own places (SPEC 26.10): the canonical address after
  // the slug fix, a pager page, the post of a fresh reply — each keeps
  // the `from` of the list the reader came from, so the split view's
  // left pane survives.
  function threadAt(post?: number, page?: number): ThreadAt
    {
    const next: ThreadAt = { view: "thread", id: at.id, slug: view?.thread.slug ?? at.slug };
    if (post !== undefined)
      {
      next.post = post;
      }
    if (page !== undefined && page > 1)
      {
      next.page = page;
      }
    if (from !== "")
      {
      next.from = from;
      }
    return next;
    }

  useEffect(() =>
    {
    if (view !== null)
      {
      onThread?.(view.thread);
      }
    }, [view, onThread]);

  useEffect(() =>
    {
    let gone = false;
    setView(null);
    setError(null);
    setNotFound(false);
    setEditing(null);
    getThread(at.id, at.post !== undefined ? { post: at.post } : page > 1 ? { page } : {})
      .then((next) =>
        {
        if (!gone)
          {
          setView(next);
          }
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        if (caught instanceof ApiError && caught.status === 404)
          {
          setNotFound(true);
          return;
          }
        setError(errorDetail(caught, "The thread could not be loaded."));
        });
    return () =>
      {
      gone = true;
      };
    }, [at.id, at.post, page, attempt]);

  // The id decides the address (SPEC §26.3): a wrong or missing slug is
  // not an error, the page replaces it by the canonical one.
  useEffect(() =>
    {
    if (view === null || view.thread.slug === at.slug)
      {
      return;
      }
    history.replaceState(null, "", href(forumPlace(threadAt(at.post, at.page))));
    }, [view, at.id, at.slug, at.post, at.page, from]);

  // SPEC §26.6: the read marker moves only here — the page calls
  // forum.read.mark with the last post it showed.
  useEffect(() =>
    {
    if (!signedIn || view === null || view.posts.items.length === 0)
      {
      return;
      }
    const last = view.posts.items[view.posts.items.length - 1];
    if (last === undefined || marked.current === last.id)
      {
      return;
      }
    marked.current = last.id;
    void markRead(view.thread.id, last.id).catch(() => undefined);
    }, [view, signedIn]);

  // Open at the requested post, or at the first unread one the server
  // picked the page for (SPEC §26.6).
  const target = at.post ?? view?.firstUnreadPostId ?? null;
  useEffect(() =>
    {
    if (target === null || view === null)
      {
      return;
      }
    if (!view.posts.items.some((post) => post.id === target))
      {
      return;
      }
    document.getElementById(`post-${target}`)?.scrollIntoView({ block: "start" });
    }, [target, view]);

  // A Reply on a post fills the bottom reply box and scrolls to it.
  function replyTo(post: Post)
    {
    const quote = replyQuote(post.authorName, post.id);
    setReplySeed(quote);
    const box = document.getElementById("reply-box");
    box?.scrollIntoView({ block: "start" });
    box?.querySelector("textarea")?.focus();
    }

  // Swap one post for its fresh version in the loaded page.
  function replacePost(post: Post)
    {
    setView((current) => current === null
      ? null
      : { ...current, posts: { ...current.posts, items: current.posts.items.map((item) => (item.id === post.id ? post : item)) } });
    }

  // A moderator action on the thread (pin, lock, hide, move), the view
  // updated in place from the answer.
  async function act(action: ThreadAction, category?: string)
    {
    if (view === null)
      {
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      const thread = await moderateThread(view.thread.id, action, category);
      setView({ ...view, thread });
      setNotice(`The thread was ${action === "move" ? "moved" : `changed (${action})`}.`);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The action failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The confirmed hide: the whole thread or one post.
  async function hide()
    {
    if (view === null || confirmHide === null)
      {
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      if (confirmHide.kind === "thread")
        {
        const thread = await moderateThread(view.thread.id, "hide");
        setView({ ...view, thread });
        }
      else
        {
        replacePost(await moderatePost(confirmHide.post.id, "hide"));
        }
      setConfirmHide(null);
      setNotice("Hidden. Readers no longer see it; moderators can unhide it.");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The post was not hidden."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Follow or unfollow the thread and read the new state.
  async function toggleFollow()
    {
    if (view === null)
      {
      return;
      }
    const follow = view.thread.following !== true;
    setBusy(true);
    setError(null);
    try
      {
      await setFollowing(view.thread.id, follow);
      setView({ ...view, thread: { ...view.thread, following: follow } });
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The change failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC 26.14 "Operations (edit and delete)": the delete answers 204.
  // After a whole-thread delete the thread is gone for the author, so
  // the page goes to the category; otherwise it reloads to show the
  // tombstone in the post's place.
  async function removePost()
    {
    if (view === null || confirmDelete === null)
      {
      return;
      }
    const target = confirmDelete;
    setBusy(true);
    setError(null);
    try
      {
      await deletePost(target.post.id);
      setConfirmDelete(null);
      if (target.wholeThread)
        {
        go(forumPlace({ view: "category", slug: view.thread.category.slug, tab: "latest" }));
        }
      else
        {
        setAttempt((value) => value + 1);
        }
      }
    catch (caught)
      {
      setError(postChangeError(caught, "The post was not deleted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const returnPath = href(forumPlace(threadAt(at.post, at.page)));

  const body = (
    <>
      <div className="flex flex-col gap-4">
        {notFound ? <NotFoundCard title="Thread not found" /> : null}
        {notFound ? null : view === null && error === null ? <ForumLoading /> : null}
        {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
        {notice === null ? null : <p role="status" className="text-sm text-status-ok" data-notice>{notice}</p>}
        {view === null ? null : (
          <>
            <ThreadHeader
            thread={view.thread}
            canModerate={view.canModerate}
            signedIn={signedIn}
            admin={admin}
            busy={busy}
            onFollow={() => void toggleFollow()}
            onTogglePin={() => void act(view.thread.pinned ? "unpin" : "pin")}
            onToggleLock={() => void act(view.thread.locked ? "unlock" : "lock")}
            onHide={() => setConfirmHide({ kind: "thread" })}
            onUnhide={() => void act("unhide")}
            onMove={() => setMoveOpen(true)}
            />
            <div className="flex flex-col gap-4">
              {view.posts.items.map((post, index) => (
                <Fragment key={post.id}>
                  <PostCard
                  post={post}
                  number={postNumber(view.posts.page, index)}
                  isNew={signedIn && view.firstUnreadPostId === post.id && !ownPosts.current.has(post.id)}
                  signedIn={signedIn}
                  canModerate={view.canModerate}
                  canReply={view.canReply}
                  admin={admin}
                  highlight={target === post.id}
                  busy={busy}
                  editing={editing === post.id}
                  onEdit={() =>
                    {
                    setEditing(post.id);
                    setNotice(null);
                    }}
                  onCancelEdit={() => setEditing(null)}
                  onSaved={(saved) =>
                    {
                    replacePost(saved);
                    setEditing(null);
                    }}
                  onReply={() => replyTo(post)}
                  onHide={() => setConfirmHide({ kind: "post", post })}
                  onUnhide={() =>
                    {
                    void moderatePost(post.id, "unhide").then(replacePost).catch((caught: unknown) => setError(errorDetail(caught, "The post was not unhidden.")));
                    }}
                  onDelete={() =>
                    {
                    // SPEC 26.14: the server's `can.delete_thread` says
                    // what a delete does to the thread — the whole
                    // thread, or a tombstone. Never a client-side guess.
                    setConfirmDelete({ post, first: postNumber(view.posts.page, index) === 1, wholeThread: post.can?.deleteThread === true });
                    }}
                  onRestore={() =>
                    {
                    void restorePost(post.id).then(replacePost).catch((caught: unknown) => setError(postChangeError(caught, "The post was not restored.")));
                    }}
                  onOpenRevisions={() => setRevisionsFor(post.id)}
                  />
                </Fragment>
                ))}
              {view.posts.items.length === 0 ? <MutedNotice>No posts to show.</MutedNotice> : null}
            </div>
            <ForumPager
            page={view.posts.page}
            pageSize={view.posts.pageSize || 25}
            total={view.posts.total}
            shown={view.posts.items.length}
            onPage={(next) =>
              go(forumPlace(threadAt(undefined, next)))
              }
            />
            {!signedIn ? (
              <SignInCard returnPath={returnPath} title="Sign in to reply" hint="Sign in to post a reply to this thread." />
              ) : view.canReply ? (
              <ReplyBox
              thread={view.thread}
              from={from}
              seed={replySeed}
              go={go}
              onPosted={(created) =>
                {
                ownPosts.current.add(created.id);
                marked.current = created.id;
                setReplySeed(null);
                void markRead(view.thread.id, created.id).catch(() => undefined);
                }}
              />
              ) : (
              <ReplyRefusal thread={view.thread} identity={identity} blocked={view.replyBlocked} mutedUntil={view.mutedUntil} />
              )}
          </>
          )}
      </div>
      <ConfirmDialog
      open={confirmHide !== null}
      title={confirmHide === null ? "" : confirmHide.kind === "thread" ? "Hide this thread?" : "Hide this post?"}
      body="Readers no longer see it. Moderators can unhide it again."
      confirmLabel="Confirm hide"
      destructive
      busy={busy}
      onConfirm={() => void hide()}
      onCancel={() => setConfirmHide(null)}
      />
      <ConfirmDialog
      open={confirmDelete !== null}
      title="Delete this post?"
      body={confirmDelete === null
        ? ""
        : confirmDelete.wholeThread
          ? "This deletes the whole thread."
          : confirmDelete.first
            ? "The thread stays; the post is replaced by a note."
            : "Readers will no longer see it. A moderator can restore it."}
      confirmLabel="Delete post"
      destructive
      busy={busy}
      onConfirm={() => void removePost()}
      onCancel={() => setConfirmDelete(null)}
      />
      <RevisionsDialog
      open={revisionsFor !== null}
      title="Earlier versions"
      load={() => listPostRevisions(revisionsFor ?? 0)}
      onClose={() => setRevisionsFor(null)}
      />
      <MoveDialog
      open={moveOpen}
      busy={busy}
      onClose={() => setMoveOpen(false)}
      onMove={(slug) =>
        {
        setMoveOpen(false);
        void act("move", slug);
        }}
      />
    </>
    );
  if (embedded)
    {
    return body;
    }
  return <ForumPage>{body}</ForumPage>;
  }

// SPEC 26.12 "Reply reason" and "Read-only replies": the server says why
// the caller cannot reply (`can.reply_blocked` — `sign_in`,
// `email_not_verified`, `account_disabled`, `muted`, `locked`,
// `read_only`) and when a mute ends (`muted_until`). Older servers say
// nothing, so the page falls back to what it knows: the thread's lock,
// the category's read-only flag, the session's email verification.
function ReplyRefusal({ thread, identity, blocked, mutedUntil }: {
  thread: Thread;
  identity: ForumIdentity;
  blocked: string | null;
  mutedUntil: string | null;
  })
  {
  const [readOnly, setReadOnly] = useState<boolean | null>(null);
  const [resent, setResent] = useState(false);
  const [busy, setBusy] = useState(false);
  const derive = blocked === null;

  useEffect(() =>
    {
    // The read-only fallback needs the category; the server's
    // `reply_blocked` already says it.
    if (!derive || thread.locked || blocked !== null)
      {
      return;
      }
    let gone = false;
    listCategories()
      .then((rows) =>
        {
        if (!gone)
          {
          setReadOnly(rows.find((row) => row.slug === thread.category.slug)?.readOnly ?? null);
          }
        })
      .catch(() =>
        {
        if (!gone)
          {
          setReadOnly(null);
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [derive, thread.locked, thread.category.slug, blocked]);

  const verifyEmail = blocked === "email_not_verified" || (derive && identity !== null && !identity.emailVerified);
  if (blocked === "muted" || (derive && blocked === null && mutedUntil !== null))
    {
    return (
      <MutedNotice>
        Your account is muted{mutedUntil === null ? "" : ` until ${absoluteTime(mutedUntil)}`}, so you cannot post. You can still read.
      </MutedNotice>
      );
    }
  if (blocked === "account_disabled")
    {
    return <MutedNotice>Your account is disabled, so you cannot post.</MutedNotice>;
    }
  if (blocked === "locked" || (derive && thread.locked))
    {
    return <MutedNotice>This thread is locked. New replies are not accepted.</MutedNotice>;
    }
  if (blocked === "read_only" || (derive && readOnly === true))
    {
    return <MutedNotice>This category is read-only. Only moderators can post here.</MutedNotice>;
    }
  if (verifyEmail)
    {
    return (
      <MutedNotice>
        Verify your email address before you can post.{" "}
        {resent ? (
          <span role="status">The verification email is on its way.</span>
          ) : (
          <button
          type="button"
          className="underline underline-offset-2 hover:text-foreground"
          disabled={busy}
          data-resend-verification
          onClick={() =>
            {
            if (identity === null)
              {
              return;
              }
            setBusy(true);
            void rest("POST", "/api/v2/auth/resend-verification", { identifier: identity.username })
              .then(() => setResent(true))
              .catch(() => setResent(true))
              .finally(() => setBusy(false));
            }}
          >
            Resend the verification email
          </button>
          )}
      </MutedNotice>
      );
    }
  if (blocked === "sign_in")
    {
    return (
      <MutedNotice>
        <a href={signInHref(href(forumPlace({ view: "thread", id: thread.id, slug: thread.slug })))}>Sign in</a>
        {" "}to reply to this thread.
      </MutedNotice>
      );
    }
  return <MutedNotice>You cannot reply to this thread. A moderator may have muted your account.</MutedNotice>;
  }

// The page's title block: breadcrumbs, the title with its badges, and
// the follow and moderator buttons.
function ThreadHeader({ thread, canModerate, signedIn, admin, busy, onFollow, onTogglePin, onToggleLock, onHide, onUnhide, onMove }: {
  thread: Thread;
  canModerate: boolean;
  signedIn: boolean;
  admin: boolean;
  busy: boolean;
  onFollow: () => void;
  onTogglePin: () => void;
  onToggleLock: () => void;
  onHide: () => void;
  onUnhide: () => void;
  onMove: () => void;
  })
  {
  const category: Place = forumPlace({ view: "category", slug: thread.category.slug, tab: "latest" });
  return (
    <div className="flex flex-col gap-2">
      <nav aria-label="Breadcrumb" className="flex items-center gap-1 text-xs text-muted-foreground">
        <a href={href(forumPlace({ view: "index", tab: "categories" }))} className="hover:text-foreground">Forums</a>
        <span>/</span>
        <a href={href(category)} className="hover:text-foreground">{thread.category.title}</a>
      </nav>
      <div className="flex flex-wrap items-center gap-2">
        <h1 className="text-xl font-semibold">{thread.title}</h1>
        <ThreadBadges thread={thread} />
        <div className="ml-auto flex max-w-full flex-wrap items-center gap-1">
          {signedIn ? (
            <Button variant="outline" size="sm" disabled={busy} onClick={onFollow}>
              {thread.following ? <BellOff aria-hidden /> : <BellRing aria-hidden />}
              {thread.following ? "Unfollow" : "Follow"}
            </Button>
            ) : null}
          {canModerate ? (
            <>
              <Button variant="outline" size="sm" disabled={busy} onClick={onTogglePin}>
                <Pin aria-hidden />
                {thread.pinned ? "Unpin" : "Pin"}
              </Button>
              <Button variant="outline" size="sm" disabled={busy} onClick={onToggleLock}>
                <Lock aria-hidden />
                {thread.locked ? "Unlock" : "Lock"}
              </Button>
              {thread.hidden ? (
                <Button variant="outline" size="sm" disabled={busy} onClick={onUnhide}>
                  <Eye aria-hidden />
                  Unhide
                </Button>
                ) : (
                <Button variant="outline" size="sm" disabled={busy} onClick={onHide}>
                  <EyeOff aria-hidden />
                  Hide
                </Button>
                )}
              <Button variant="outline" size="sm" disabled={busy} onClick={onMove}>
                <FolderInput aria-hidden />
                Move…
              </Button>
            </>
            ) : null}
        </div>
      </div>
      <p className="text-sm text-muted-foreground">
        <a href={href(category)} className="hover:text-foreground">{thread.category.title}</a>
        {" · started by "}
        <AuthorName name={thread.authorName} author={thread.author} admin={admin} />
        {" · "}
        <FriendlyTime at={thread.createdAt} />
        {" · "}
        {thread.postCount} {thread.postCount === 1 ? "post" : "posts"}
      </p>
    </div>
    );
  }

// One post as a Card: the solid header with the author and the
// permalink, the body or its tombstone, and the actions the caller may.
function PostCard({ post, number, isNew, signedIn, canModerate, canReply, admin, highlight, busy, editing, onEdit, onCancelEdit, onSaved, onReply, onHide, onUnhide, onDelete, onRestore, onOpenRevisions }: {
  post: Post;
  // The post's number in the thread (SPEC 26.12): (page - 1) * 25 + i + 1.
  number: number;
  isNew: boolean;
  signedIn: boolean;
  canModerate: boolean;
  canReply: boolean;
  admin: boolean;
  highlight: boolean;
  busy: boolean;
  editing: boolean;
  onEdit: () => void;
  onCancelEdit: () => void;
  onSaved: (post: Post) => void;
  onReply: () => void;
  onHide: () => void;
  onUnhide: () => void;
  onDelete: () => void;
  onRestore: () => void;
  onOpenRevisions: () => void;
  })
  {
  const [reportOpen, setReportOpen] = useState(false);
  // SPEC 26.14: `can` comes from the server and is the only source of
  // the Edit and Delete controls — never the times or the roles.
  const canEdit = post.can?.edit === true;
  const canDelete = post.can?.delete === true;
  // A moderator (or admin) sees a deleted post with its body, greyed,
  // and can restore it (SPEC 26.14 "Moderator view").
  const deletedGreyed = post.deleted === true && post.html !== null;
  // The tombstone (SPEC 26.14 "Soft delete"): one muted line in place
  // of the body.
  const tombstone = post.deleted === true && post.html === null;

  return (
    <Card
    id={`post-${post.id}`}
    data-post-id={post.id}
    className={`gap-0 overflow-hidden py-0 ${deletedGreyed ? "opacity-60" : ""} ${highlight ? "ring-2 ring-primary/40" : ""}`}
    >
      <CardHeader
      className="rounded-none border-b bg-muted py-2.5"
      data-post-header
      >
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Avatar name={post.authorName} url={post.authorAvatar} />
          <AuthorName name={post.authorName} author={post.author} admin={admin} className="min-w-0 truncate text-sm font-medium" />
          {post.hidden ? <Badge variant="destructive">Hidden</Badge> : null}
          {deletedGreyed ? <Badge variant="destructive">Deleted</Badge> : null}
          {isNew ? <Badge data-new-mark>New</Badge> : null}
          <span className="ml-auto flex shrink-0 items-center gap-2 text-xs text-muted-foreground">
            <a
            href={href(forumPlace({ view: "post", id: post.id }))}
            aria-label={`Permalink to post ${post.id}`}
            data-post-number
            className="hover:text-foreground hover:underline"
            >
              #{number}
            </a>
            <FriendlyTime at={post.createdAt} />
            {post.editedAt === null || post.editedAt === undefined ? null : (
              <EditedMarker
              at={post.editedAt}
              role={post.editedByRole ?? null}
              revisionCount={post.revisionCount ?? 0}
              onOpenRevisions={onOpenRevisions}
              />
              )}
            {canEdit ? (
              <Button variant="ghost" size="icon-xs" aria-label="Edit post" data-edit-post disabled={busy} onClick={onEdit}>
                <Pencil aria-hidden />
              </Button>
              ) : null}
            {canDelete ? (
              <Button variant="ghost" size="icon-xs" aria-label="Delete post" data-delete-post disabled={busy} onClick={onDelete}>
                <Trash2 aria-hidden />
              </Button>
              ) : null}
            {deletedGreyed && canModerate ? (
              <Button variant="ghost" size="icon-xs" aria-label="Restore post" data-restore-post disabled={busy} onClick={onRestore}>
                <Undo2 aria-hidden />
              </Button>
              ) : null}
            <Link2 aria-hidden className="size-3.5" />
          </span>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-2 pt-4">
        {editing ? (
          <EditForm post={post} busy={busy} onCancel={onCancelEdit} onSaved={onSaved} />
          ) : tombstone ? (
          <p data-tombstone className="text-sm text-muted-foreground">{tombstoneText(post)}</p>
          ) : (
          <>
            {post.html === null ? null : <PostHtml html={post.html} />}
            {post.attachments.length === 0 ? null : (
              <ul className="flex flex-wrap gap-2" data-attachments>
                {post.attachments.map((file) => (
                  <li key={file.id}>
                    <a
                    href={file.url}
                    className="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs text-muted-foreground hover:text-foreground"
                    >
                      {file.name}
                      <span className="text-muted-foreground/70">{Math.max(1, Math.round(file.size / 1024))} KiB</span>
                    </a>
                  </li>
                  ))}
              </ul>
              )}
            {/* The actions row (SPEC 26.12): right end, small and quiet,
            so they do not get in the way of reading. Edit and Delete are
            icon buttons in the header (SPEC 26.14); Report is a signed-in
            control (forum.post.report). */}
            {signedIn || canModerate ? (
              <div className="flex flex-wrap items-center justify-end gap-1" data-post-actions>
                {signedIn && canReply ? (
                  <Button variant="ghost" size="sm" onClick={onReply}>
                    <Reply aria-hidden />
                    Reply
                  </Button>
                  ) : null}
                {post.hidden ? (
                  canModerate ? (
                    <Button variant="ghost" size="sm" disabled={busy} onClick={onUnhide}>
                      <Eye aria-hidden />
                      Unhide
                    </Button>
                    ) : null
                  ) : canModerate ? (
                  <Button variant="ghost" size="sm" disabled={busy} onClick={onHide}>
                    <EyeOff aria-hidden />
                    Hide
                  </Button>
                  ) : null}
                {signedIn ? (
                  <Button variant="ghost" size="sm" onClick={() => setReportOpen(true)}>
                    <Flag aria-hidden />
                    Report
                  </Button>
                  ) : null}
              </div>
              ) : null}
          </>
          )}
      </CardContent>
      <ReportDialog
      open={reportOpen}
      post={post}
      onClose={() => setReportOpen(false)}
      />
    </Card>
    );
  }

// The inline post edit (SPEC §26.14): the BodyEditor over the raw
// Markdown with its preview and the attachment picker, saved with
// forum.post.update — a merge patch of `body` and the ids of the newly
// uploaded files (the attachments already on the post stay attached).
// Shared with the review queue's Edit, which does not mark the post
// reviewed.
export function EditForm({ post, busy, onCancel, onSaved }: {
  post: Post;
  busy: boolean;
  onCancel: () => void;
  onSaved: (post: Post) => void;
  })
  {
  const [body, setBody] = useState(post.body ?? "");
  const [attachments, setAttachments] = useState<number[]>([]);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // The merge patch of the edited body plus the new attachment ids.
  async function save(event: FormEvent)
    {
    event.preventDefault();
    setSaving(true);
    setSaveError(null);
    try
      {
      onSaved(await updatePostBody(post.id, body, attachments));
      }
    catch (caught)
      {
      setSaveError(postChangeError(caught, "The post was not saved."));
      }
    finally
      {
      setSaving(false);
      }
    }

  return (
    <form className="flex flex-col gap-2" onSubmit={(event) => void save(event)}>
      <BodyEditor
      value={body}
      onChange={(next, files) =>
        {
        setBody(next);
        setAttachments(files);
        }}
      />
      {saveError === null ? null : <p role="alert" className="text-sm text-status-error">{saveError}</p>}
      <span className="flex items-center gap-2">
        <Button type="submit" size="sm" disabled={saving || busy || body.trim() === ""}>
          {saving ? "Saving…" : "Save changes"}
        </Button>
        <Button type="button" variant="outline" size="sm" disabled={saving} onClick={onCancel}>
          Cancel
        </Button>
      </span>
    </form>
    );
  }

// The report dialog: a reason line to the moderators, with the sent
// state replacing the form.
function ReportDialog({ open, post, onClose }: { open: boolean; post: Post; onClose: () => void })
  {
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);

  useEffect(() =>
    {
    if (open)
      {
      setReason("");
      setError(null);
      setDone(false);
      }
    }, [open]);

  // Send the report and show the sent state instead of the form.
  async function submit()
    {
    setBusy(true);
    setError(null);
    try
      {
      await reportPost(post.id, reason.trim());
      setDone(true);
      }
    catch (caught)
      {
      setError(rateLimitMessage(caught, "The report was not sent."));
      }
    finally
      {
      setBusy(false);
      }
    }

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
          <DialogTitle>Report post</DialogTitle>
          <DialogDescription>Tell the moderators what is wrong with this post.</DialogDescription>
        </DialogHeader>
        {error === null ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
        {done ? (
          <p role="status" className="text-sm text-status-ok" data-reported>Reported. The moderators will take a look.</p>
          ) : (
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="report-reason">Reason</Label>
            <Input
            id="report-reason"
            maxLength={200}
            value={reason}
            onChange={(event) => setReason(event.target.value)}
            />
          </div>
          )}
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
            {done ? "Close" : "Cancel"}
          </Button>
          {done ? null : (
            <Button type="button" disabled={busy || reason.trim().length === 0} onClick={() => void submit()}>
              <ShieldAlert aria-hidden />
              Send report
            </Button>
            )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }

// The reply box at the bottom of the thread: the Markdown editor with
// attachments, and the "Reply" prefill of SPEC 26.12.
function ReplyBox({ thread, from, seed, go, onPosted }: {
  thread: Thread;
  // The `from` of the address (SPEC 26.10): the fresh reply's post
  // keeps it, so the split view's left pane survives.
  from: string;
  // The prefill of a "Reply" on a post (SPEC 26.12): the quote line and
  // a blank line, then the cursor. Applied when it arrives.
  seed: string | null;
  go: (place: Place) => void;
  onPosted: (post: Post) => void;
  })
  {
  const [body, setBody] = useState("");
  const [attachments, setAttachments] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lastSeed = useRef<string | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);

  // The Reply buttons above fill the box before the caller types; when
  // the seed lands (and the editor is there), the cursor goes into it.
  useEffect(() =>
    {
    if (seed === null || seed === lastSeed.current)
      {
      return;
      }
    lastSeed.current = seed;
    setBody((current) => (current === "" ? seed : `${current}${current.endsWith("\n") ? "" : "\n\n"}${seed}`));
    // The lazy editor chunk may still be loading; wait for its textarea
    // before putting the cursor in it (up to two seconds).
    const timer = setInterval(() =>
      {
      const area = boxRef.current?.querySelector("textarea");
      if (area !== null && area !== undefined)
        {
        clearInterval(timer);
        area.focus();
        }
      }, 50);
    setTimeout(() => clearInterval(timer), 2000);
    }, [seed]);

  // Create the post, mark it read, and navigate to its page (keeping
  // `from`, SPEC 26.10).
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try
      {
      const created = await createPost(thread.id, { body, attachments });
      // The caller's own post is read by definition: mark it so the
      // server's unread count does not greet the author with "New".
      onPosted(created);
      go(threadPlaceWithFrom(thread, from, created.id));
      }
    catch (caught)
      {
      setError(rateLimitMessage(caught, "The reply was not posted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <Card data-reply-box id="reply-box" className="scroll-mt-20">
      <div ref={boxRef} className="contents">
      <CardHeader>
        <CardTitle>Reply</CardTitle>
        <CardDescription>Markdown with tables, code blocks and attachments.</CardDescription>
      </CardHeader>
      <CardContent>
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          <BodyEditor
          value={body}
          onChange={(next, files) =>
            {
            setBody(next);
            setAttachments(files);
            }}
          />
          <span className="flex items-center gap-2">
            <Button type="submit" disabled={busy || body.trim() === ""}>
              {busy ? "Posting…" : "Post reply"}
            </Button>
          </span>
          {error === null ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
        </form>
      </CardContent>
      </div>
    </Card>
    );
  }

// The move dialog: the category list from the server, the thread moves
// on confirm.
function MoveDialog({ open, busy, onClose, onMove }: {
  open: boolean;
  busy: boolean;
  onClose: () => void;
  onMove: (slug: string) => void;
  })
  {
  const [categories, setCategories] = useState<Category[] | null>(null);
  const [slug, setSlug] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() =>
    {
    if (!open)
      {
      return;
      }
    let gone = false;
    setCategories(null);
    setError(null);
    listCategories()
      .then((rows) =>
        {
        if (gone)
          {
          return;
          }
        setCategories(rows);
        setSlug(rows[0]?.slug ?? null);
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The categories could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [open]);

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
          <DialogTitle>Move thread</DialogTitle>
          <DialogDescription>Picks the category the thread lives in.</DialogDescription>
        </DialogHeader>
        {error === null ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
        {categories === null ? (
          <p role="status" className="text-sm text-muted-foreground">Loading categories…</p>
          ) : (
          <Select value={slug ?? undefined} onValueChange={(value) => setSlug(String(value))}>
            <SelectTrigger aria-label="Category" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {categories.map((category) => (
                <SelectItem key={category.slug} value={category.slug}>
                  {category.title}
                </SelectItem>
                ))}
            </SelectContent>
          </Select>
          )}
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
          <Button type="button" disabled={busy || slug === null} onClick={() => slug !== null && onMove(slug)}>
            Move
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }
