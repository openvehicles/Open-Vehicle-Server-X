// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Shared pieces of the forum pages: the content wrapper, the states
// (loading, error, not found, signed out), the badges, and the post body
// wrapper. The look is the site's: dark shadcn/ui, Tailwind utilities
// only, content at the landing pages' width.

import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { MessageSquareWarning } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button, buttonVariants } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { EmptyState } from "@/components/empty-state";
import { FriendlyTime } from "@/components/friendly-time";
import { RelativeTime } from "@/components/relative-time";
import { ListPager } from "../../pages/admin-list";
import { ApiError, errorDetail } from "../../rpc";
import { appUrl } from "../../lib/base";
import { absoluteTime } from "../../lib/time";
import { href, type Place } from "../../router";
import { listCategoriesPage, type Thread } from "./api";

// The content wrapper of every forum page: the notice banner, then the
// page's children at the site width.
export function ForumPage({ children }: { children: ReactNode })
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-8">
      <ForumNotice />
      {children}
    </div>
    );
  }

// The `[forum] notice` banner (SPEC 26.14): one muted line at the top
// of every forum page while the server has a notice set (for example
// while the forum is imported live). Read from the optional top-level
// `notice` of forum.categories.list; absent or empty shows nothing, a
// failed read shows nothing.
export function ForumNotice()
  {
  const [notice, setNotice] = useState<string | null>(null);
  useEffect(() =>
    {
    let gone = false;
    listCategoriesPage()
      .then((page) =>
        {
        if (!gone)
          {
          setNotice(page.notice);
          }
        })
      .catch(() =>
        {
        if (!gone)
          {
          setNotice(null);
          }
        });
    return () =>
      {
      gone = true;
      };
    }, []);
  if (notice === null || notice === "")
    {
    return null;
    }
  return (
    <p role="note" data-forum-notice className="mb-4 rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
      {notice}
    </p>
    );
  }

// The forum place at a given view.
export function forumPlace(at: Extract<Place, { name: "forum" }>["at"]): Place
  {
  return { name: "forum", at };
  }

// The thread place, with `post` when the link opens at a post.
export function threadPlace(thread: { id: number; slug: string }, post?: number): Place
  {
  return forumPlace(post === undefined ? { view: "thread", id: thread.id, slug: thread.slug } : { view: "thread", id: thread.id, slug: thread.slug, post });
  }

// The thread place with the list it came from (SPEC 26.10 split view):
// the address keeps `from=`, so a reload and Back rebuild the left
// pane. Empty `from` is the plain thread place.
export function threadPlaceWithFrom(thread: { id: number; slug: string }, from: string, post?: number): Place
  {
  const base: Extract<Place, { name: "forum" }>["at"] = post === undefined
    ? { view: "thread", id: thread.id, slug: thread.slug }
    : { view: "thread", id: thread.id, slug: thread.slug, post };
  return forumPlace(from === "" ? base : { ...base, from });
  }

// Where a search result opens: the thread at the matching post.
export function hitPlace(hit: { threadId: number; threadSlug: string; postId: number }): Place
  {
  return forumPlace({ view: "thread", id: hit.threadId, slug: hit.threadSlug, post: hit.postId });
  }

// A plain same-origin anchor: inside the site frame the frame's link
// handler opens it in place (a History API navigation), so the forum
// links need no `go` of their own.
export function ThreadLink({ thread, post, className, children }: {
  thread: { id: number; slug: string };
  post?: number;
  className?: string;
  children: ReactNode;
  })
  {
  return (
    <a href={href(threadPlace(thread, post))} className={className}>
      {children}
    </a>
    );
  }

// Pinned, locked and hidden (moderators only) as small badges.
export function ThreadBadges({ thread }: { thread: Thread })
  {
  return (
    <span className="inline-flex items-center gap-1" data-thread-badges>
      {thread.pinned ? <Badge variant="secondary">Pinned</Badge> : null}
      {thread.locked ? <Badge variant="outline">Locked</Badge> : null}
      {thread.hidden ? <Badge variant="destructive">Hidden</Badge> : null}
    </span>
    );
  }

// The unread marker of the thread lists: the count of posts newer than
// the reader's marker, as the server computes it.
export function UnreadBadge({ unread }: { unread: number | null })
  {
  if (unread === null || unread <= 0)
    {
    return null;
    }
  return (
    <Badge aria-label={`${unread} unread`} data-unread>
      {unread} new
    </Badge>
    );
  }

// E11 (INJ-4): the links inside a post. The server renders footnote and
// other same-post anchors as fragment links (`#fn-1`, prefixed
// `#user-content-…`), and the SPA page carries a `<base href>` — the
// browser would resolve `#fn-1` against the base and navigate away from
// the thread to `/#fn-1`. So the SPA scrolls in place instead and keeps
// the hash in the address. Links that start with `//` or `/\` are
// protocol-relative external links (the server classifies them the same
// way), never SPA routes: they open in a new tab with `noopener`, like
// the frame's other external links.
export function postLinkClick(event: React.MouseEvent): void
  {
  if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
    {
    return;
    }
  const anchor = (event.target as HTMLElement).closest("a");
  if (anchor === null)
    {
    return;
    }
  const raw = anchor.getAttribute("href") ?? "";
  if (raw.startsWith("//") || raw.startsWith("/\\"))
    {
    event.preventDefault();
    window.open(anchor.href, "_blank", "noopener");
    return;
    }
  if (!raw.startsWith("#"))
    {
    return;
    }
  event.preventDefault();
  const id = decodeURIComponent(anchor.hash.slice(1));
  const target = id === "" ? null : document.getElementById(id);
  if (target !== null && typeof target.scrollIntoView === "function")
    {
    target.scrollIntoView();
    }
  history.replaceState(null, "", anchor.hash);
  }

// The server's rendered post HTML (SPEC §26.4): sanitised at read time,
// dropped into the page as it is — the browser never renders Markdown.
// The wrapper styles the few tags the sanitiser allows and gives the
// blocks a vertical rhythm: consecutive paragraphs, and a paragraph
// followed by a list, table, code block or quote, keep a visible gap;
// the first and last child sit flush with the card around them. The
// click handler is E11 (INJ-4): in-post fragment links scroll in place
// and `//`, `/\` links stay external.
export function PostHtml({ html, className }: { html: string; className?: string })
  {
  return (
    <div
      data-post-html
      onClick={postLinkClick}
      className={
        className
        ?? "text-sm leading-relaxed [&>*:first-child]:mt-0 [&>*:last-child]:mb-0 [&_a]:text-link [&_a]:underline [&_a]:underline-offset-2 [&_blockquote]:border-l-2 [&_blockquote]:border-border [&_blockquote]:my-2 [&_blockquote]:pl-3 [&_blockquote]:text-muted-foreground [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:text-xs [&_h3]:font-semibold [&_h3]:mb-1 [&_h3]:mt-3 [&_h3]:text-base [&_h4]:font-semibold [&_h4]:mb-1 [&_h4]:mt-2 [&_h5]:font-medium [&_h5]:mb-1 [&_h5]:mt-2 [&_img]:max-w-full [&_img]:h-auto [&_img]:rounded-md [&_li]:ml-4 [&_ol]:list-decimal [&_ol]:my-2 [&_ol]:pl-2 [&_p]:my-2 [&_pre]:overflow-x-auto [&_pre]:rounded-md [&_pre]:bg-muted [&_pre]:my-2 [&_pre]:p-2 [&_pre]:text-xs [&_table]:my-2 [&_table]:w-full [&_table]:text-xs [&_tbody_td]:border [&_tbody_td]:px-1.5 [&_tbody_td]:py-1 [&_thead_th]:border [&_thead_th]:px-1.5 [&_thead_th]:py-1 [&_thead_th]:text-left [&_ul]:list-disc [&_ul]:my-2 [&_ul]:pl-2"
      }
      dangerouslySetInnerHTML={{ __html: html }}
      />
    );
  }

// Loading: a quiet skeleton, the shape of a list.
export function ForumLoading({ rows = 4 }: { rows?: number })
  {
  return (
    <div className="flex flex-col gap-2" aria-hidden>
      {Array.from({ length: rows }, (_, index) => <Skeleton key={index} className="h-12 w-full" />)}
    </div>
    );
  }

// An error states (SPEC §26.3): the problem's `detail` in an Alert, with
// a retry when the caller can retry the load.
export function ForumError({ detail, onRetry }: { detail: string; onRetry?: () => void })
  {
  return (
    <Alert variant="destructive" data-forum-error>
      <MessageSquareWarning />
      <AlertTitle>Something went wrong.</AlertTitle>
      <AlertDescription>
        {detail}
        {onRetry === undefined ? null : (
          <span className="mt-2 block">
            <Button type="button" size="sm" variant="outline" onClick={onRetry}>Retry</Button>
          </span>
          )}
      </AlertDescription>
    </Alert>
    );
  }

// 404 (SPEC §26.3): unknown or hidden id → the frame with a not-found
// card and the way back to the forums.
export function NotFoundCard({ title, detail }: { title: string; detail?: string })
  {
  const forums: Place = forumPlace({ view: "index", tab: "categories" });
  return (
    <Card data-not-found>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <CardDescription>{detail ?? "It may have been removed, or the address is wrong."}</CardDescription>
      </CardHeader>
      <CardContent>
        <a href={href(forums)} className={buttonVariants({ variant: "outline", size: "sm" })}>
          Back to Forums
        </a>
      </CardContent>
    </Card>
    );
  }

// SPEC §26.3: a write control for an anonymous reader is a Sign in link
// with `return_to` set to the page the reader is on. The link must keep
// its query, so it is a real navigation (`target="_self"`, which the
// site frame's link interceptor leaves alone); the sign-in page reads
// `return_to` from the address and comes back here after signing in.
export function signInHref(returnPath: string): string
  {
  return `${appUrl("/sign-in")}?return_to=${encodeURIComponent(returnPath)}`;
  }

// The sign-in card with `return_to`, per SPEC §26.3.
export function SignInCard({ returnPath, title, hint }: { returnPath: string; title: string; hint?: string })
  {
  return (
    <Card data-sign-in-prompt>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        {hint === undefined ? null : <CardDescription>{hint}</CardDescription>}
      </CardHeader>
      <CardContent>
        <a href={signInHref(returnPath)} target="_self" className={buttonVariants({ size: "sm" })}>
          Sign in
        </a>
      </CardContent>
    </Card>
  );
}

// SPEC §26.3: the search, new-thread (and settings, moderation) pages ask
// search engines to look away. The shell owns the document head, so the
// pages set the tag themselves and remove it again on the way out.
export function useNoIndex(): void
  {
  useEffect(() =>
    {
    let tag = document.head.querySelector<HTMLMetaElement>('meta[name="robots"]');
    const owned = tag === null;
    if (owned)
      {
      tag = document.createElement("meta");
      tag.name = "robots";
      tag.content = "noindex";
      document.head.appendChild(tag);
      }
    return () =>
      {
      if (owned)
        {
        tag?.remove();
        }
      };
    }, []);
  }

// A muted notice line (a locked thread, a read-only category).
export function MutedNotice({ children }: { children: ReactNode })
  {
  return (
    <p data-muted-notice className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
      {children}
    </p>
  );
  }

// An empty list: the shared EmptyState with the forum's icon.
export function EmptyList({ title, hint }: { title: string; hint?: string })
  {
  return (
    <EmptyState
    icon={<MessageSquareWarning />}
    title={title}
    hint={hint}
    />
    );
  }

// The avatar of a post header (SPEC 26.12 "Avatar", D15): the local URL
// the server sends (`author_avatar`, `<ui_path>avatar/{user_id}`),
// rendered as given; the author's initials in a circle when there is no
// URL (the member is absent) or the image does not load. The initials
// are the first letters of the name's first two words.
export function initialsOf(name: string): string
  {
  const words = name.trim().split(/\s+/).filter((word) => word.length > 0);
  const letters = words.slice(0, 2).map((word) => word.charAt(0).toUpperCase());
  return letters.join("") || "?";
  }

// The avatar: the server's URL as an image, the name's initials in a
// circle when there is no URL or the image breaks.
export function Avatar({ name, url, className }: { name: string; url: string | null; className?: string })
  {
  const [broken, setBroken] = useState(false);
  const show = url !== null && url !== "" && !broken;
  return (
    <span
    data-avatar
    className={`inline-flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-full bg-primary/15 text-xs font-semibold text-primary ${className ?? ""}`}
    aria-hidden
    >
      {show ? (
        <img
        src={url ?? undefined}
        alt=""
        className="size-full object-cover"
        onError={() => setBroken(true)}
        />
        ) : (
        <span data-avatar-initials>{initialsOf(name)}</span>
        )}
    </span>
    );
  }

// SPEC 26.12 "Names link for admins": for an admin, every author name
// with an account (`author` not null) links to `/admin/users/{author}`;
// for everyone else, and for an imported author without an account, it
// is plain text. Used in the forum and support pages.
export function AuthorName({ name, author, admin, className }: {
  name: string;
  author: string | null;
  admin: boolean;
  className?: string;
  })
  {
  if (admin && author !== null && author !== "")
    {
    return (
      <a
      href={href({ name: "admin", section: "users", user: author })}
      data-author-link
      className={className ?? "hover:underline"}
      >
        {name}
      </a>
      );
    }
  return <span data-author className={className}>{name}</span>;
  }

// The signed-in caller's account facts the forum pages need beyond
// `signedIn` (SPEC 26.12 "Read-only replies"): the username for the
// resend link and whether the address is verified. Null signed out.
export type ForumIdentity = { username: string; emailVerified: boolean } | null;

// The reply quote of SPEC 26.12 "Reply to a post": the same line the
// import writes for a Drupal reply, plus the blank line, then the
// cursor.
export function replyQuote(authorName: string, postId: number): string
  {
  return `> In reply to [${authorName}](/forum/p/${postId}):\n\n`;
  }

// The post's number in the thread (SPEC 26.12 "Header"): 1-based over
// the whole thread, so page 2 starts at 26.
export function postNumber(page: number, index: number): number
  {
  return (page - 1) * 25 + index + 1;
  }

// The page control of the forum lists (SPEC 26.12 "Page control"): the
// shared control of the admin lists — "Showing X–Y of N" and Previous /
// numbers / Next — with the page in the URL (`?page=`), so Back works.
export function ForumPager({ page, pageSize, total, shown, onPage }: {
  page: number;
  pageSize: number;
  total: number;
  shown: number;
  onPage: (page: number) => void;
  })
  {
  return (
    <ListPager
    offset={(page - 1) * pageSize}
    shown={shown}
    total={total}
    page={page}
    pageSize={pageSize}
    onPage={onPage}
    />
    );
  }

// The poster rate limit (forum.thread.create, forum.post.create): the
// server's 429 `rate_limited` detail is a bare "Too many posts.", which
// reads like a refusal with no way out. Say it kindly instead. `rest`
// does not expose response headers, so a `Retry-After` hint ("in about
// N minutes") cannot be shown until it does; the sentence stands alone.
export function rateLimitMessage(caught: unknown, fallback: string): string
  {
  if (caught instanceof ApiError && caught.status === 429 && caught.code === "rate_limited")
    {
    return "You have posted a lot in the last hour. Please try again later.";
    }
  return errorDetail(caught, fallback);
  }

// ---- stage 6 w1: edit and delete ----
// The pieces of SPEC 26.14 the forum thread and the ticket page share:
// the edited marker, the revisions dialog, the tombstone line and the
// edit-window error text.

// SPEC 26.14 "What readers see": the edited marker after the post time —
// "edited 3 h ago" (RelativeTime keeps the exact time in its tooltip),
// or "edited by a moderator" ("edited by support" in a ticket) when the
// server's `edited_by_role` says the last editor was one. With
// `revision_count` above 0 the caller may list the revisions, and the
// marker is a button that opens the revisions dialog.
export function EditedMarker({ at, role, revisionCount = 0, onOpenRevisions, className = "text-xs text-muted-foreground" }: {
  at: string;
  role: string | null;
  revisionCount?: number;
  onOpenRevisions?: () => void;
  className?: string;
  })
  {
  const text = role === "moderator" ? "edited by a moderator" : role === "support" ? "edited by support" : "edited";
  if (revisionCount <= 0 || onOpenRevisions === undefined)
    {
    return (
      <span data-edited className={`inline-flex items-center gap-1 ${className}`}>
        {text}
        <RelativeTime at={at} />
      </span>
      );
    }
  return (
    <button
    type="button"
    data-edited
    aria-label="Show the earlier versions"
    title="Show the earlier versions"
    className={`inline-flex items-center gap-1 underline decoration-dotted underline-offset-2 hover:text-foreground ${className}`}
    onClick={onOpenRevisions}
    >
      {text}
      <RelativeTime at={at} />
    </button>
    );
  }

// One entry of the revisions dialog: the editor, the time of the edit
// and the version as the server rendered it. The dialog's caller maps
// its operation's items onto this shape.
export type RevisionItem = { id: number; editorName: string; editedAt: string; html: string };

// The revisions of a post (SPEC 26.14), newest first, loaded from the
// revisions operation when the dialog opens. There is no paging on the
// wire; the list scrolls.
export function RevisionsDialog({ open, onClose, title, load }: {
  open: boolean;
  onClose: () => void;
  title: string;
  load: () => Promise<RevisionItem[]>;
  })
  {
  const [items, setItems] = useState<RevisionItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const loadRef = useRef(load);
  loadRef.current = load;

  useEffect(() =>
    {
    if (!open)
      {
      return;
      }
    setItems(null);
    setError(null);
    let gone = false;
    loadRef.current().then((rows) =>
      {
      if (!gone)
        {
        setItems(rows);
        }
      }).catch((caught: unknown) =>
      {
      if (!gone)
        {
        setError(errorDetail(caught, "The earlier versions could not be loaded."));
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
      <DialogContent data-revisions-dialog>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>The earlier versions of the post, newest first.</DialogDescription>
        </DialogHeader>
        {error === null ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
        {error !== null || items === null ? (
          <p role="status" className="text-sm text-muted-foreground">Loading…</p>
          ) : items.length === 0 ? (
          <p className="text-sm text-muted-foreground">The post has no earlier versions.</p>
          ) : (
          <ol className="flex max-h-96 flex-col gap-3 overflow-y-auto" data-revision-list>
            {items.map((item) => (
              <li key={item.id} className="rounded-md border p-2">
                <p className="text-xs text-muted-foreground">
                  {item.editorName === "" ? "Unknown editor" : item.editorName}
                  {" · "}
                  <FriendlyTime at={item.editedAt} />
                </p>
                <PostHtml html={item.html} />
              </li>
              ))}
          </ol>
          )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>Close</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }

// The tombstone's one muted line (SPEC 26.14 "Soft delete"): who
// removed the post, with the time in the one absolute format. The
// forum's Post carries camelCase members, the ticket's snake_case.
export function tombstoneText(post: { deletedByRole?: string | null; deletedAt?: string | null; deleted_by_role?: string | null; deleted_at?: string | null }): string
  {
  const role = post.deletedByRole ?? post.deleted_by_role ?? null;
  const who = role === "moderator"
    ? "Post removed by a moderator"
    : role === "support"
      ? "Post removed by support"
      : role === "author"
        ? "Post deleted by its author"
        : "Post deleted";
  const raw = post.deletedAt ?? post.deleted_at ?? null;
  const at = raw === null ? "" : absoluteTime(raw);
  return at === "" ? who : `${who} · ${at}`;
  }

// SPEC 26.14 errors: after the edit window the server answers 403
// `edit_window_closed`, and the page says who can still change the
// post — a moderator in the forum, support in a ticket. Every other
// error keeps the server's message.
export function postChangeError(caught: unknown, fallback: string, audience: "moderator" | "support" = "moderator"): string
  {
  if (caught instanceof ApiError && caught.status === 403 && caught.code === "edit_window_closed")
    {
    return audience === "support"
      ? "The edit window has closed. Ask support to change this post."
      : "The edit window has closed. Ask a moderator to change this post.";
    }
  return errorDetail(caught, fallback);
  }
