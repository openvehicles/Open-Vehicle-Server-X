// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// One ticket (SPEC §26.5, §26.13): the timeline of posts, event posts and
// access-log activity; the reply box with its refusal reason; close and
// the one Assignee select for engineers; the access offer and grants for
// the opener (SPEC §26.13).

import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { CircleDot, Eye, KeyRound, Lock, Paperclip, Pencil, Reply, Send, Trash2, UserRound } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { PageHeader } from "@/components/page-header";
import { SectionCard } from "@/components/section-card";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { ApiError, errorDetail, rest } from "../../rpc";
import { href, navClick, type Place } from "../../router";
import { useSession } from "../../session";
import { absoluteTime } from "../../lib/time";
import { createPost, deleteGrant, deletePost, getTicket, listEngineers, listPostRevisions, markRead, requestAccess, updatePost, updateTicket, type AttachmentRef, type DiscussPost, type Engineer, type Grant, type SupportAccess, type TicketActivity, type TicketView } from "./api";
import { BodyEditor, POST_HTML_CLASS, type PendingAttachment } from "./editor";
import { activitySentence, eventSentence, formatBytes, permsPhrase, vehicleLine } from "./format";
import { statusWord, TicketStatusBadge } from "./status";
import { FriendlyTime } from "@/components/friendly-time";
import { AuthorName, EditedMarker, postChangeError, RevisionsDialog, tombstoneText } from "../forum/common";

type TimelineItem =
  | { at: string; kind: "post"; post: DiscussPost }
  | { at: string; kind: "activity"; row: TicketActivity };

// Posts, event posts and activity rows merged into one timeline, oldest first.
function timelineOf(view: TicketView): TimelineItem[]
  {
  const items: TimelineItem[] = [];
  for (const post of view.posts.items)
    {
    items.push({ at: post.created_at, kind: "post", post });
    }
  for (const row of view.activity)
    {
    items.push({ at: row.at, kind: "activity", row });
    }
  return items.sort((left, right) => Date.parse(left.at) - Date.parse(right.at));
  }

const EVENT_ICONS: Record<string, ReactNode> =
  {
  opened: <CircleDot className="size-3.5" />,
  reopened: <Reply className="size-3.5" />,
  answered: <Reply className="size-3.5" />,
  closed: <Lock className="size-3.5" />,
  auto_closed: <Lock className="size-3.5" />,
  assigned: <UserRound className="size-3.5" />,
  unassigned: <UserRound className="size-3.5" />,
  request_access: <KeyRound className="size-3.5" />,
  grant: <KeyRound className="size-3.5" />,
  revoke: <KeyRound className="size-3.5" />,
  grant_created: <KeyRound className="size-3.5" />,
  grant_revoked: <KeyRound className="size-3.5" />,
  };

const ACTIVITY_ICONS: Record<string, ReactNode> =
  {
  view: <Eye className="size-3.5" />,
  command: <Send className="size-3.5" />,
  "grant.created": <KeyRound className="size-3.5" />,
  "grant.revoked": <KeyRound className="size-3.5" />,
  "grant.expired": <KeyRound className="size-3.5" />,
  };

// Attachments of a post as links. A file is a file link with name and
// size; nothing here is ever an `<img>` — the body's own images come from
// the server's sanitised HTML.
function AttachmentList({ attachments }: { attachments: AttachmentRef[] })
  {
  return (
    <ul className="mt-2 flex flex-col gap-1" data-attachments>
      {attachments.map((attachment) => (
        <li key={attachment.id}>
          <a href={attachment.url} className="inline-flex items-center gap-1.5 text-sm text-link underline underline-offset-2">
            <Paperclip className="size-3.5" />
            {attachment.name}
            {attachment.kind === "file" ? <span className="text-muted-foreground no-underline">({formatBytes(attachment.size)})</span> : null}
          </a>
        </li>
        ))}
    </ul>
    );
  }

// One row of the timeline: an event post as a muted line, an access-log
// activity row as a muted line, a post as a card. `first` marks the first
// timeline item: an `opened` event there opened the ticket, anywhere else
// it is a reopen by a reply (round sui2, finding 2). Author names link
// for an admin (SPEC 26.12). Edit and Delete are icon buttons in the
// post header when the server's `can` allows them — event posts never
// (SPEC 26.14). A deleted post is a tombstone for its reader, greyed
// with its body for support engineers and admins.
function TimelineEntry({ item, first, admin, busy = false, editing = false, onEdit, onCancelEdit, onSaved, onDelete, onOpenRevisions }: {
  item: TimelineItem;
  first?: boolean;
  admin: boolean;
  busy?: boolean;
  editing?: boolean;
  onEdit?: (post: DiscussPost) => void;
  onCancelEdit?: () => void;
  onSaved?: (post: DiscussPost) => void;
  onDelete?: (post: DiscussPost) => void;
  onOpenRevisions?: (post: DiscussPost) => void;
  })
  {
  if (item.kind === "activity")
    {
    return (
      <li className="flex items-center gap-2 text-xs text-muted-foreground" data-activity-line>
        {ACTIVITY_ICONS[item.row.kind] ?? <CircleDot className="size-3.5" />}
        <span>{activitySentence(item.row)}</span>
        <span aria-hidden="true">·</span>
        <FriendlyTime at={item.row.at} className="text-xs" />
      </li>
      );
    }
  const post = item.post;
  if (post.kind === "event" && post.event !== null)
    {
    return (
      <li className="flex items-center gap-2 text-xs text-muted-foreground" data-event-line>
        {EVENT_ICONS[post.event.kind] ?? <CircleDot className="size-3.5" />}
        <span>{eventSentence(post.event, post.created_at, first === true)}</span>
        <span aria-hidden="true">·</span>
        <FriendlyTime at={post.created_at} className="text-xs" />
      </li>
      );
    }
  const deletedGreyed = post.deleted === true && post.html !== null;
  const tombstone = post.deleted === true && post.html === null;
  return (
    <li>
      <Card className={`gap-2 px-4 py-3 ${deletedGreyed ? "opacity-60" : ""}`}>
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <AuthorName name={post.author_name} author={post.author} admin={admin} className="font-medium" />
          <FriendlyTime at={post.created_at} className="text-xs text-muted-foreground" />
          {post.edited_at === null ? null : (
            <EditedMarker
            at={post.edited_at}
            role={post.edited_by_role ?? (post.edited_by_other ? "support" : null)}
            revisionCount={post.revision_count ?? 0}
            onOpenRevisions={onOpenRevisions === undefined ? undefined : () => onOpenRevisions(post)}
            />
            )}
          {post.hidden ? <span className="text-xs text-muted-foreground">(hidden)</span> : null}
          {deletedGreyed ? <Badge variant="destructive">Deleted</Badge> : null}
          <span className="ml-auto flex shrink-0 items-center gap-1">
            {/* SPEC 26.14: only a real post, and only when the server's
            `can` allows it — an event post never shows the controls. */}
            {post.kind === "post" && post.can?.edit ? (
              <Button variant="ghost" size="icon-xs" aria-label="Edit post" data-edit-post disabled={busy} onClick={() => onEdit?.(post)}>
                <Pencil className="size-3.5" aria-hidden />
              </Button>
              ) : null}
            {post.kind === "post" && post.can?.delete ? (
              <Button variant="ghost" size="icon-xs" aria-label="Delete post" data-delete-post disabled={busy} onClick={() => onDelete?.(post)}>
                <Trash2 className="size-3.5" aria-hidden />
              </Button>
              ) : null}
          </span>
        </div>
        {editing ? (
          <EditPostForm post={post} busy={busy} onCancel={() => onCancelEdit?.()} onSaved={onSaved ?? (() => undefined)} />
          ) : tombstone ? (
          <p data-tombstone className="text-sm text-muted-foreground">{tombstoneText(post)}</p>
          ) : (
          <CardContent className="px-0">
            <div className={POST_HTML_CLASS} data-post-html dangerouslySetInnerHTML={{ __html: post.html ?? "" }} />
            {post.attachments.length === 0 ? null : <AttachmentList attachments={post.attachments} />}
          </CardContent>
          )}
      </Card>
    </li>
    );
  }

// The inline post edit of a ticket post (SPEC §26.14): the BodyEditor
// over the raw Markdown with preview and attachments, saved with
// support.post.update — a merge patch of `body` and the ids of the
// newly uploaded files (the attachments already on the post stay
// attached). After the window the server answers 403
// `edit_window_closed`, and the page says to ask support.
function EditPostForm({ post, busy, onCancel, onSaved }: {
  post: DiscussPost;
  busy: boolean;
  onCancel: () => void;
  onSaved: (post: DiscussPost) => void;
  })
  {
  const [body, setBody] = useState(post.body ?? "");
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);

  // support.post.update with the raw Markdown and any newly uploaded files.
  async function save()
    {
    setSaving(true);
    setError("");
    try
      {
      onSaved(await updatePost(post.id, body, attachments.map((attachment) => attachment.id)));
      }
    catch (caught)
      {
      setError(postChangeError(caught, "The post was not saved.", "support"));
      }
    finally
      {
      setSaving(false);
      }
    }

  return (
    <div className="flex flex-col gap-2" data-edit-form>
      <BodyEditor
      value={body}
      onChange={setBody}
      attachments={attachments}
      onAttached={(pending) => setAttachments((prev) => [...prev, pending])}
      onRemoveAttachment={(removed) => setAttachments((prev) => prev.filter((attachment) => attachment.id !== removed))}
      disabled={busy || saving}
      />
      {error === "" ? null : <p role="alert" className="text-sm text-status-error">{error}</p>}
      <div className="flex items-center gap-2">
        <Button size="sm" disabled={saving || busy || body.trim() === ""} onClick={() => void save()}>
          {saving ? "Saving…" : "Save changes"}
        </Button>
        <Button variant="outline" size="sm" disabled={saving} onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </div>
    );
  }

// The Assignee select (SPEC §26.13 "Assignment"): Unassigned, the caller
// as "Me ({name})", then the support engineers from
// `support.engineers.list` by name. There is no Take button.
function AssigneeSelect({ view, onAssign, disabled = false }: {
  view: TicketView;
  onAssign: (assignee: string | null) => void;
  // Owner, 2026-12-20: shown but greyed out when the caller's email is not
  // verified (the server refuses the change).
  disabled?: boolean;
  })
  {
  const { account } = useSession();
  const [engineers, setEngineers] = useState<Engineer[] | null>(null);
  useEffect(() =>
    {
    let gone = false;
    listEngineers().then((rows) =>
      {
      if (!gone)
        {
        setEngineers(rows);
        }
      }).catch(() =>
      {
      if (!gone)
        {
        setEngineers([]);
        }
      });
    return () =>
      {
      gone = true;
      };
    }, []);
  const labelOf = (engineer: Engineer): string => engineer.name === null || engineer.name === "" ? engineer.username : engineer.name;
  // `items` labels the closed trigger (base-ui shows the raw value
  // otherwise): Unassigned, Me (…), then the engineers by name.
  const items: Record<string, string> = { none: "Unassigned" };
  if (account !== null)
    {
    items[account.username] = `Me (${account.username})`;
    }
  for (const engineer of engineers ?? [])
    {
    items[engineer.username] = labelOf(engineer);
    }
  return (
    <Select value={view.ticket.assignee ?? "none"} onValueChange={(next) => onAssign(next === "none" ? null : String(next))} items={items} disabled={disabled}>
      <SelectTrigger aria-label="Assignee" className="h-9 w-52" title={disabled ? "Verify your email address to assign" : undefined} data-assignee-disabled={disabled ? "true" : undefined}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="none">Unassigned</SelectItem>
        {account !== null ? (
          <SelectItem value={account.username}>{`Me (${account.username})`}</SelectItem>
          ) : null}
        {(engineers ?? []).filter((engineer) => engineer.username !== account?.username).map((engineer) => (
          <SelectItem key={engineer.username} value={engineer.username}>{labelOf(engineer)}</SelectItem>
          ))}
      </SelectContent>
    </Select>
    );
  }

// The pane: header and meta, the access panel, the timeline, the reply
// box and its dialogs.
export function TicketPane({ id, go }: { id: number; go: (place: Place) => void })
  {
  const { account } = useSession();
  const admin = account?.admin === true;
  const [view, setView] = useState<TicketView | null>(null);
  const [state, setState] = useState<"loading" | "ok" | "error" | "notfound">("loading");
  const [error, setError] = useState("");
  const [pageError, setPageError] = useState("");
  const [busy, setBusy] = useState(false);
  const [reply, setReply] = useState("");
  const [replyAttachments, setReplyAttachments] = useState<PendingAttachment[]>([]);
  const [confirmClose, setConfirmClose] = useState(false);
  // SPEC 26.14: the inline edit, the delete confirm (which names what a
  // delete does to the ticket) and the revisions dialog of a post.
  const [editing, setEditing] = useState<number | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<{ post: DiscussPost; wholeTicket: boolean } | null>(null);
  const [revisionsFor, setRevisionsFor] = useState<number | null>(null);

  // support.ticket.get again; a 404 shows the not-found card.
  async function reload()
    {
    try
      {
      const next = await getTicket(id);
      setView(next);
      setState("ok");
      setError("");
      // Showing the posts moves the read marker forward (SPEC §26.6).
      const posts = next.posts.items;
      const last = posts.length > 0 ? posts[posts.length - 1]!.id : null;
      if (last !== null && (next.last_read_post_id === null || last > next.last_read_post_id))
        {
        void markRead(id, last).catch(() => undefined);
        }
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.status === 404)
        {
        setState("notfound");
        return;
        }
      setError(errorDetail(caught, "The ticket could not be loaded."));
      setState("error");
      }
    }

  useEffect(() =>
    {
    setView(null);
    setState("loading");
    setError("");
    void reload();
    }, [id]);

  // Run one change, then reload; the page error surfaces above the timeline.
  async function act(run: () => Promise<unknown>)
    {
    setBusy(true);
    setPageError("");
    try
      {
      await run();
      await reload();
      }
    catch (caught)
      {
      setPageError(errorDetail(caught, "The change failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // support.posts.create with the reply body and any new attachments.
  function sendReply()
    {
    const body = reply;
    const attachments = replyAttachments.map((attachment) => attachment.id);
    void act(async () =>
      {
      await createPost(id, attachments.length === 0 ? { body } : { body, attachments });
      setReply("");
      setReplyAttachments([]);
      });
    }

  // SPEC 26.14 "Operations (edit and delete)": the delete answers 204.
  // A whole-ticket delete (the first post, no other author's visible
  // post) closes and deletes the ticket, so the page goes back to the
  // support list; otherwise it reloads to show the tombstone.
  async function removePost()
    {
    if (confirmDelete === null)
      {
      return;
      }
    const target = confirmDelete;
    setBusy(true);
    setPageError("");
    try
      {
      await deletePost(target.post.id);
      setConfirmDelete(null);
      if (target.wholeTicket)
        {
        go({ name: "support", at: { view: "list", query: "" } });
        }
      else
        {
        await reload();
        }
      }
    catch (caught)
      {
      setPageError(postChangeError(caught, "The post was not deleted.", "support"));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The saved post replaces its old version in place (SPEC 26.14); the
  // timeline keeps its order, the edit does not move `created_at`.
  function replacePost(saved: DiscussPost)
    {
    setEditing(null);
    setView((current) => current === null
      ? current
      : { ...current, posts: { ...current.posts, items: current.posts.items.map((item) => (item.id === saved.id ? saved : item)) } });
    }

  if (state === "notfound")
    {
    return (
      <Card className="p-6" data-ticket-missing>
        <p className="text-lg font-semibold">Ticket not found</p>
        <p className="mt-1 text-sm text-muted-foreground">The ticket does not exist, or you may not see it.</p>
        <div className="mt-4">
          <Button variant="outline" size="sm" onClick={() => go({ name: "support", at: { view: "list", query: "" } })}>
            Back to support
          </Button>
        </div>
      </Card>
      );
    }
  if (state === "loading" || view === null)
    {
    return (
      <div className="flex flex-col gap-3" data-ticket-loading>
        <Skeleton className="h-8 w-2/3" />
        <Skeleton className="h-24 w-full" />
        <Skeleton className="h-24 w-5/6" />
      </div>
      );
    }
  const ticket = view.ticket;
  const vehicle = ticket.vehicle;
  const owner = ticket.opener !== null && ticket.opener === account?.username;
  const vehicleName = ticket.vehicle_name ?? vehicle?.name ?? null;
  const vehicleText = vehicle === null ? null : vehicleLine(vehicle.id, vehicleName);
  // The ticket's first post (the oldest in the timeline): a delete of
  // it either removes the whole ticket or leaves a tombstone (SPEC
  // 26.14), and the confirm says which.
  const firstPostItem = timelineOf(view).find((item) => item.kind === "post");
  const firstTimelinePostId = firstPostItem !== undefined && firstPostItem.kind === "post" ? firstPostItem.post.id : null;
  return (
    <div className="flex flex-col gap-4" data-ticket-pane>
      <PageHeader
        title={ticket.title}
        badge={<TicketStatusBadge status={ticket.status} engineer={!owner} />}
        description={undefined}
        actions=
          {<>
          {view.can.request_access ? (
            <Button variant="outline" size="sm" disabled={busy} onClick={() => void act(() => requestAccess(id))}>
              Request access
            </Button>
            ) : null}
          {view.can.assign ? (
            <AssigneeSelect view={view} disabled={view.can.reply_blocked === "email_not_verified"} onAssign={(assignee) => void act(() => updateTicket(id, { assignee }))} />
            ) : null}
          {view.can.close ? (
            <Button variant="outline" size="sm" disabled={busy} onClick={() => setConfirmClose(true)}>
              <Lock className="size-4" />
              Close ticket
            </Button>
            ) : null}
          </>
          }
        />
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground" data-ticket-meta>
        <span>Opened by <AuthorName name={ticket.opener_name} author={ticket.opener} admin={admin} /></span>
        <span aria-hidden="true">·</span>
        <span>Status: {statusWord(ticket.status, !owner)}</span>
        <span aria-hidden="true">·</span>
        <span>Assignee: {ticket.assignee ?? "none"}</span>
        {vehicle !== null && vehicleText !== null ? (
          <>
          <span aria-hidden="true">·</span>
          {owner ? (
            <a
              href={href({ name: "vehicle", id: vehicle.id, tab: "status" })}
              onClick={navClick(go, { name: "vehicle", id: vehicle.id, tab: "status" })}
              className="text-link underline underline-offset-2"
              >
              {vehicleText}
            </a>
            )
            : <span>{vehicleText}</span>}
          </>
          ) : null}
        {vehicle !== null && view.can.summaries ? (
          // The Module summaries link of SPEC §26.13: to the vehicle
          // page's Summaries tab, for anyone who may read them there.
          <>
          <span aria-hidden="true">·</span>
          <a
            href={href({ name: "vehicle", id: vehicle.id, tab: "summaries" })}
            onClick={navClick(go, { name: "vehicle", id: vehicle.id, tab: "summaries" })}
            className="text-link underline underline-offset-2"
            data-summaries-link
            >
            Module summaries
          </a>
          </>
          ) : null}
        <span aria-hidden="true">·</span>
        <span>Created <FriendlyTime at={ticket.created_at} /></span>
      </div>
      {error !== "" ? (
        <Alert variant="destructive">
          <AlertTitle>Ticket could not be loaded</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
        ) : null}
      {pageError !== "" ? (
        <Alert variant="destructive">
          <AlertTitle>The change failed</AlertTitle>
          <AlertDescription>{pageError}</AlertDescription>
        </Alert>
        ) : null}
      {view.can.grant && vehicle !== null ? (
        <AccessOfferPanel view={view} busy={busy} onChange={(offer) => void act(() => updateTicket(id, { support_access: offer }))} onGrant={(run) => void act(run)} />
        ) : null}
      {view.locked ? (
        <Alert>
          <AlertTitle>This ticket is closed</AlertTitle>
          <AlertDescription>It has been closed for more than 30 days. Please open a new ticket.</AlertDescription>
        </Alert>
        ) : null}
      <ol className="flex flex-col gap-3" data-timeline>
        {(() =>
          {
          const items = timelineOf(view);
          // `first` is the first post or event post, whatever sits before
          // it in the access log: only there does `opened` open the ticket.
          const firstPost = items.findIndex((item) => item.kind === "post");
          return items.map((item, index) => (
            <TimelineEntry
              key={item.kind === "activity" ? `a-${item.at}-${item.row.kind}` : `p-${item.post.id}`}
              item={item}
              first={item.kind === "post" && index === firstPost}
              admin={admin}
              busy={busy}
              editing={item.kind === "post" && editing === item.post.id}
              onEdit={(post) =>
                {
                setEditing(post.id);
                setPageError("");
                }}
              onCancelEdit={() => setEditing(null)}
              onSaved={replacePost}
              onDelete={(post) =>
                {
                const first = item.kind === "post" && index === firstPost;
                setConfirmDelete({ post, wholeTicket: first && ticket.post_count <= 1 });
                }}
              onOpenRevisions={(post) => setRevisionsFor(post.id)}
              />
            ));
          })()}
      </ol>
      {view.can.reply && !view.locked ? (
        <SectionCard title="Reply" icon={<Reply className="size-4" />}>
          <BodyEditor
            value={reply}
            onChange={setReply}
            attachments={replyAttachments}
            onAttached={(pending) => setReplyAttachments((prev) => [...prev, pending])}
            onRemoveAttachment={(removed) => setReplyAttachments((prev) => prev.filter((attachment) => attachment.id !== removed))}
            disabled={busy}
            />
          <div>
            <Button disabled={busy || reply.trim() === ""} onClick={() => sendReply()}>
              <Send className="size-4" />
              Send reply
            </Button>
          </div>
        </SectionCard>
        ) : view.can.reply_blocked === "email_not_verified" ? (
        // Owner, 2026-12-20: the reply box is shown greyed out, with the
        // reason and the resend link above it.
        <SectionCard title="Reply" icon={<Reply className="size-4" />}>
          <ReplyRefusal blocked={view.can.reply_blocked} mutedUntil={view.can.muted_until} go={go} />
          <textarea
          disabled
          aria-label="Reply (verify your email address first)"
          className="min-h-24 w-full cursor-not-allowed rounded-md border bg-muted/40 px-3 py-2 text-sm opacity-60"
          data-reply-disabled
          />
          <div>
            <Button disabled>
              <Send className="size-4" />
              Send reply
            </Button>
          </div>
        </SectionCard>
        ) : view.can.reply_blocked !== null || view.can.muted_until !== null ? (
        <ReplyRefusal blocked={view.can.reply_blocked} mutedUntil={view.can.muted_until} go={go} />
        ) : null}
      <ConfirmDialog
        open={confirmClose}
        title="Close ticket"
        body={`Close “${ticket.title}”? Every access grant made from this ticket is revoked at once.`}
        confirmLabel="Close ticket"
        destructive
        busy={busy}
        onConfirm={() =>
          {
          setConfirmClose(false);
          void act(() => updateTicket(id, { status: "closed" }));
          }}
        onCancel={() => setConfirmClose(false)}
        />
      <ConfirmDialog
        open={confirmDelete !== null}
        title="Delete this post?"
        body={confirmDelete === null
          ? ""
          : confirmDelete.wholeTicket
            ? "This deletes the whole ticket."
            : confirmDelete.post.id === firstTimelinePostId
              ? "The ticket stays; the post is replaced by a note."
              : "The post is removed from view."}
        confirmLabel="Delete post"
        destructive
        busy={busy}
        onConfirm={() => void removePost()}
        onCancel={() => setConfirmDelete(null)}
        />
      <RevisionsDialog
        open={revisionsFor !== null}
        title="Earlier versions"
        load={() =>
          listPostRevisions(revisionsFor ?? 0).then((rows) =>
            rows.map((row) => ({ id: row.id, editorName: row.editor_name, editedAt: row.edited_at, html: row.html })))
          }
        onClose={() => setRevisionsFor(null)}
        />
    </div>
    );
  }

// Why the reply box is not here (SPEC §26.12 "Read-only replies", via the
// ticket view's `can.reply_blocked`): sign in, verify the email, a
// disabled or muted account, a locked ticket, or a closed one past the
// 30-day reopen window.
function ReplyRefusal({ blocked, mutedUntil, go }: { blocked: string | null; mutedUntil: string | null; go: (place: Place) => void })
  {
  const [resent, setResent] = useState(false);
  const [busy, setBusy] = useState(false);
  const { account } = useSession();
  const newTicket: Place = { name: "support", at: { view: "new" } };
  if (blocked === "closed_locked")
    {
    return (
      <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
        This ticket has been closed for more than 30 days. Please{" "}
        <a href={href(newTicket)} onClick={navClick(go, newTicket)} className="text-link underline underline-offset-2">open a new ticket</a>
        {" "}if the problem comes back.
      </p>
      );
    }
  if (blocked === "email_not_verified")
    {
    return (
      <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
        Verify your email address before you can reply or assign.{" "}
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
              if (account === null)
                {
                return;
                }
              setBusy(true);
              void rest("POST", "/api/v2/auth/resend-verification", { identifier: account.username })
                .then(() => setResent(true))
                .catch(() => setResent(true))
                .finally(() => setBusy(false));
              }}
            >
            Resend the verification email
          </button>
          )}
      </p>
      );
    }
  if (blocked === "muted" || (blocked === null && mutedUntil !== null))
    {
    return (
      <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
        Your account is muted{mutedUntil === null ? "" : ` until ${absoluteTime(mutedUntil)}`}, so you cannot reply. You can still read the ticket.
      </p>
      );
    }
  if (blocked === "sign_in")
    {
    return (
      <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
        <a href={`${href({ name: "sign-in" })}?return_to=${encodeURIComponent(location.pathname + location.search)}`} className="text-link underline underline-offset-2">Sign in</a>
        {" "}to reply to this ticket.
      </p>
      );
    }
  if (blocked === "account_disabled")
    {
    return <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">Your account is disabled, so you cannot reply.</p>;
    }
  if (blocked === "locked")
    {
    return <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">This ticket is locked; new replies are not accepted.</p>;
    }
  if (blocked === "read_only")
    {
    return <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">This ticket is read-only.</p>;
    }
  return <p data-reply-refusal className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">You cannot reply to this ticket right now.</p>;
  }

// The access offer and grant panel (SPEC §26.5, §26.13): the opener of a
// ticket with a linked vehicle offers the assignee time-limited access
// (`support.ticket.update` `support_access`); when the ticket has an
// assignee the server turns the offer into the grant, and reassigning or
// closing revokes it. The panel shows the stored offer, lets the opener
// change or withdraw it, and lists the active grants with Revoke.
function AccessOfferPanel({ view, busy, onChange, onGrant }: {
  view: TicketView;
  busy: boolean;
  onChange: (offer: SupportAccess | null) => void;
  onGrant: (run: () => Promise<unknown>) => void;
  })
  {
  const ticket = view.ticket;
  const vehicle = ticket.vehicle;
  const [perms, setPerms] = useState<string>(ticket.support_access?.perms ?? "read");
  const [duration, setDuration] = useState<string>(String(ticket.support_access?.hours ?? 24));
  const [revoking, setRevoking] = useState<Grant | null>(null);
  if (vehicle === null)
    {
    return null;
    }
  const assignee = ticket.assignee;
  const offer = ticket.support_access;
  const now = Date.now();
  const active = view.grants.filter((grant) => grant.revoked_at === null && Date.parse(grant.expires_at) > now);
  const chosenHours = Number(duration) === 48 ? 48 : Number(duration) === 168 ? 168 : 24;
  return (
    <SectionCard
      title={`Access to ${vehicleLine(vehicle.id, ticket.vehicle_name ?? vehicle.name)}`}
      icon={<KeyRound className="size-4" />}
      description={assignee === null
        ? "The offer is stored with the ticket; the support engineer who takes it gets the grant for the span you chose."
        : `Time-limited access for ${assignee} while the ticket is open. Reassigning or closing the ticket revokes it.`}
      >
      <div className="flex flex-wrap items-end gap-3" data-access-offer-panel>
        <div className="flex flex-col gap-1">
          <Label htmlFor="offer-perms">Offer access</Label>
          {/* `items` labels the closed trigger; without it base-ui shows the
              raw value ("read") the finding calls out. */}
          <Select value={perms} onValueChange={(next) => setPerms(String(next))} items={{ read: "Read only", "read,command": "Read and command" }}>
            <SelectTrigger id="offer-perms" className="w-48">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="read">Read only</SelectItem>
              <SelectItem value="read,command">Read and command</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1">
          <Label htmlFor="offer-duration">Duration</Label>
          <Select value={duration} onValueChange={(next) => setDuration(String(next))} items={{ "24": "24 hours", "48": "48 hours", "168": "7 days" }}>
            <SelectTrigger id="offer-duration" className="w-36">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="24">24 hours</SelectItem>
              <SelectItem value="48">48 hours</SelectItem>
              <SelectItem value="168">7 days</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <Button disabled={busy} onClick={() => onChange({ perms: perms === "read,command" ? "read,command" : "read", hours: chosenHours })}>
          <KeyRound className="size-4" />
          {offer === null ? "Offer access" : "Update offer"}
        </Button>
        {offer !== null ? (
          <Button variant="outline" disabled={busy} onClick={() => onChange(null)} data-withdraw-offer>
            Withdraw offer
          </Button>
          ) : null}
      </div>
      {offer === null ? null : (
        <p className="text-sm text-muted-foreground" data-stored-offer>
          Stored offer: {permsPhrase(offer.perms)} for {offer.hours === 168 ? "7 days" : `${offer.hours} hours`}.
        </p>
        )}
      {active.length === 0 ? null : (
        <ul className="flex flex-col gap-1.5" data-active-grants>
          {active.map((grant) => (
            <li key={grant.id} className="flex flex-wrap items-center gap-2 text-sm">
              <span className="font-medium">{grant.grantee}</span>
              <span className="text-muted-foreground">{permsPhrase(grant.perms)}</span>
              <span className="text-muted-foreground">
                until {absoluteTime(grant.expires_at)} (<FriendlyTime at={grant.expires_at} />)
              </span>
              <Button variant="outline" size="sm" className="ml-auto" disabled={busy} onClick={() => setRevoking(grant)}>
                Revoke
              </Button>
            </li>
            ))}
        </ul>
        )}
      <ConfirmDialog
        open={revoking !== null}
        title="Revoke access"
        body={`Revoke ${revoking?.grantee ?? ""}'s access to ${vehicle.id}? It stops working at once.`}
        confirmLabel="Revoke"
        destructive
        busy={busy}
        onConfirm={() =>
          {
          const grant = revoking;
          setRevoking(null);
          if (grant !== null)
            {
            onGrant(() => deleteGrant(vehicle.id, grant.id));
            }
          }}
        onCancel={() => setRevoking(null)}
        />
    </SectionCard>
    );
  }
