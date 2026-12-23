// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { readUplink } from "../../pages/uplink";
import { ApiError, rest, type Json, type Row } from "../../rpc";
import { apiUrl } from "../../lib/base";

// The support pages' API (docs/api/http-v2.openapi.yaml): the `support.*`
// operations, `vehicle.grants.create` / `vehicle.grant.delete` with
// `ticket_id`, `discuss.preview`, `files.create` and `vehicles.list` for
// the vehicle picker. Types follow the contract schemas.

export type TicketStatus = "open" | "answered" | "closed";

export type TicketVehicle = { id: string; name: string | null };

// The stored access offer of a ticket (SPEC §26.13): the perms the opener
// offered and the span; the server turns it into a grant for the assignee.
export type SupportPerms = "read" | "read,command";
export type SupportAccessHours = 24 | 48 | 168;
export type SupportAccess = { perms: SupportPerms; hours: SupportAccessHours };

// What the server reports of the module summary a create asked for
// (SPEC §26.13): stored with the vehicle and linked from the first post,
// refused by the module (with a reason), or never asked. An old server's
// `attached` reads as `included`.
export type ModuleSummaryState = "included" | "unavailable" | "not_requested";

export type CreateTicketAnswer =
  {
  ticket: Ticket;
  module_summary: ModuleSummaryState;
  module_summary_reason: string | null;
  // The stored summary of the vehicle (SPEC §26.13), for the link the
  // first post carries.
  module_summary_id: number | null;
  };

export type Ticket =
  {
  id: number;
  title: string;
  status: TicketStatus;
  status_at: string;
  opener_name: string;
  opener: string | null;
  assignee: string | null;
  vehicle: TicketVehicle | null;
  vehicle_name: string | null;
  support_access: SupportAccess | null;
  created_at: string;
  last_post_at: string;
  post_count: number;
  unread: number;
  };

// The queue capability of the caller. The committed contract's TicketList
// answers only `items` and `next_cursor`; `can` is read when a server
// sends it, and an admin is a queue from the session alone (round report,
// spec issue 1).
export type TicketListCan = { queue?: boolean; engineer?: boolean };

export type TicketList =
  {
  items: Ticket[];
  next_cursor: string | null;
  can?: TicketListCan;
  };

export type AttachmentRef =
  {
  id: number;
  name: string;
  kind: "image" | "file";
  content_type: string;
  size: number;
  url: string;
  };

export type DiscussEvent = { kind: string; by: string } & Row;

export type DiscussPost =
  {
  id: number;
  thread_id: number;
  kind: "post" | "event";
  author_name: string;
  author: string | null;
  html: string | null;
  event: DiscussEvent | null;
  created_at: string;
  edited_at: string | null;
  edited_by_other: boolean;
  hidden: boolean;
  attachments: AttachmentRef[];
  // Stage 6 (SPEC §26.14), all optional: the Markdown source (only for
  // the author and for support engineers and admins), the tombstone
  // members, the role of the last editor, the revision count for a
  // caller who may list the revisions, and what the caller may do with
  // this post now. The page reads `can` and never derives the rights.
  body?: string;
  deleted?: boolean;
  deleted_at?: string | null;
  deleted_by_role?: string | null;
  edited_by_role?: string | null;
  revision_count?: number;
  can?: { edit: boolean; delete: boolean };
  };

export type TicketActivity = { at: string; kind: string; actor: string; detail: string };

export type Grant =
  {
  id: string;
  vehicle_id: string;
  grantee: string;
  perms: string;
  created_by: string;
  created_at: string;
  expires_at: string;
  revoked_at: string | null;
  revoked_by: string | null;
  ticket_id: number | null;
  };

export type TicketCan =
  {
  reply: boolean;
  close: boolean;
  assign: boolean;
  grant: boolean;
  request_access: boolean;
  // Whether the caller may read the vehicle's module summaries (SPEC
  // §26.13): the "Module summaries" link shows only then.
  summaries: boolean;
  // Why the caller cannot reply (SPEC §26.12 "Reply reason", §26.13):
  // null when they can; `closed_locked` is a ticket past the 30-day
  // reopen window. `muted_until` carries the mute's end.
  reply_blocked: string | null;
  muted_until: string | null;
  };

export type TicketView =
  {
  ticket: Ticket;
  posts: { items: DiscussPost[]; next_cursor: string | null; prev_cursor: string | null };
  activity: TicketActivity[];
  grants: Grant[];
  engineers: { username: string }[] | null;
  can: TicketCan;
  locked: boolean;
  last_read_post_id: number | null;
  };

export type TicketChange = { posts: DiscussPost[]; ticket: Ticket };

export type Uploaded = { id: number; markdown: string };

export type OwnVehicle = { id: string; name: string | null; online: boolean };

export type Engineer = { username: string; name: string | null };

// Narrows an untyped JSON value to an object row (the answers are checked field by field).
function isRow(value: Json | undefined | null): value is Row
  {
  return typeof value === "object" && value !== null && !Array.isArray(value);
  }

// A JSON member as a string, the fallback when the server sent another type or nothing.
function str(value: Json | undefined, fallback = ""): string
  {
  return typeof value === "string" ? value : fallback;
  }

// A JSON member as a number, the fallback when the server sent another type or nothing.
function num(value: Json | undefined, fallback = 0): number
  {
  return typeof value === "number" ? value : fallback;
  }

// A JSON member as a boolean: only a literal true counts.
function bool(value: Json | undefined): boolean
  {
  return value === true;
  }

// A JSON member as a page cursor, null when absent or not a string.
function cursor(value: Json | undefined): string | null
  {
  return typeof value === "string" ? value : null;
  }

// The access offer of a ticket (SPEC §26.13), only with the contract's perms and hours.
function supportAccessOf(value: Json | undefined): SupportAccess | null
  {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    {
    return null;
    }
  const perms = value.perms;
  const hours = value.hours;
  if (perms !== "read" && perms !== "read,command")
    {
    return null;
    }
  if (hours !== 24 && hours !== 48 && hours !== 168)
    {
    return null;
    }
  return { perms, hours };
  }

// A ticket row (schema Ticket) into the page's shape.
function ticketOf(row: Row): Ticket
  {
  const status = row.status;
  const vehicle = isRow(row.vehicle) ? row.vehicle : null;
  return {
    id: num(row.id),
    title: str(row.title),
    status: status === "answered" || status === "closed" ? status : "open",
    status_at: str(row.status_at),
    opener_name: str(row.opener_name),
    opener: typeof row.opener === "string" ? row.opener : null,
    assignee: typeof row.assignee === "string" ? row.assignee : null,
    vehicle: vehicle
      ? { id: str(vehicle.id), name: typeof vehicle.name === "string" ? vehicle.name : null }
      : null,
    // The vehicle's current name rides next to the vehicle id member
    // (SPEC §26.13); it is the name the page shows.
    vehicle_name: typeof row.vehicle_name === "string" ? row.vehicle_name : null,
    support_access: supportAccessOf(row.support_access),
    created_at: str(row.created_at),
    last_post_at: str(row.last_post_at),
    post_count: num(row.post_count),
    unread: num(row.unread),
    };
  }

// An attachment row (schema Attachment) into the page's shape.
function attachmentOf(row: Row): AttachmentRef
  {
  return {
    id: num(row.id),
    name: str(row.name),
    kind: row.kind === "image" ? "image" : "file",
    content_type: str(row.content_type),
    size: num(row.size),
    url: str(row.url),
    };
  }

// A post or event row (schema DiscussPost) into the page's shape.
function postOf(row: Row): DiscussPost
  {
  const event = isRow(row.event) ? row.event : null;
  return {
    id: num(row.id),
    thread_id: num(row.thread_id),
    kind: row.kind === "event" ? "event" : "post",
    author_name: str(row.author_name),
    author: typeof row.author === "string" ? row.author : null,
    html: typeof row.html === "string" ? row.html : null,
    event: event ? { kind: str(event.kind), by: str(event.by), ...event } : null,
    created_at: str(row.created_at),
    edited_at: typeof row.edited_at === "string" ? row.edited_at : null,
    edited_by_other: bool(row.edited_by_other),
    hidden: bool(row.hidden),
    attachments: (Array.isArray(row.attachments) ? row.attachments : []).filter(isRow).map(attachmentOf),
    body: typeof row.body === "string" ? row.body : undefined,
    deleted: row.deleted === true,
    deleted_at: typeof row.deleted_at === "string" ? row.deleted_at : null,
    deleted_by_role: typeof row.deleted_by_role === "string" ? row.deleted_by_role : null,
    edited_by_role: typeof row.edited_by_role === "string" ? row.edited_by_role : null,
    revision_count: typeof row.revision_count === "number" ? row.revision_count : undefined,
    can: postCanOf(row.can),
    };
  }

// A grant row (schema Grant) into the page's shape.
function grantOf(row: Row): Grant
  {
  return {
    id: str(row.id),
    vehicle_id: str(row.vehicle_id),
    grantee: str(row.grantee),
    perms: str(row.perms),
    created_by: str(row.created_by),
    created_at: str(row.created_at),
    expires_at: str(row.expires_at),
    revoked_at: typeof row.revoked_at === "string" ? row.revoked_at : null,
    revoked_by: typeof row.revoked_by === "string" ? row.revoked_by : null,
    ticket_id: typeof row.ticket_id === "number" ? row.ticket_id : null,
    };
  }

// The whole support.ticket.get answer (schema TicketView) into the page's shape.
function viewOf(row: Row): TicketView
  {
  const can = isRow(row.can) ? row.can : {};
  const posts = isRow(row.posts) ? row.posts : {};
  const engineers = Array.isArray(row.engineers)
    ? (row.engineers.filter(isRow).map((item) => ({ username: str(item.username) })).filter((item) => item.username !== ""))
    : null;
  return {
    ticket: ticketOf(isRow(row.ticket) ? row.ticket : {}),
    posts:
      {
      items: (Array.isArray(posts.items) ? posts.items : []).filter(isRow).map(postOf),
      next_cursor: cursor(posts.next_cursor),
      prev_cursor: cursor(posts.prev_cursor),
      },
    activity: (Array.isArray(row.activity) ? row.activity : []).filter(isRow).map((item) =>
      ({
      at: str(item.at),
      kind: str(item.kind),
      actor: str(item.actor),
      detail: str(item.detail),
      })),
    grants: (Array.isArray(row.grants) ? row.grants : []).filter(isRow).map(grantOf),
    engineers,
    can:
      {
      reply: bool(can.reply),
      close: bool(can.close),
      assign: bool(can.assign),
      grant: bool(can.grant),
      request_access: bool(can.request_access),
      summaries: bool(can.summaries),
      reply_blocked: typeof can.reply_blocked === "string" ? can.reply_blocked : null,
      muted_until: typeof can.muted_until === "string" ? can.muted_until : null,
      },
    locked: bool(row.locked),
    last_read_post_id: typeof row.last_read_post_id === "number" ? row.last_read_post_id : null,
    };
  }

// support.tickets.list: one page of tickets, with the caller's queue capability when sent.
export async function listTickets(query: string): Promise<TicketList>
  {
  const body = await rest("GET", `/api/v2/support/tickets${query}`);
  const row = isRow(body) ? body : {};
  const can = isRow(row.can) ? row.can : undefined;
  return {
    items: (Array.isArray(row.items) ? row.items : []).filter(isRow).map(ticketOf),
    next_cursor: cursor(row.next_cursor),
    can: can ? { queue: bool(can.queue), engineer: bool(can.engineer) } : undefined,
    };
  }

// support.ticket.get: the ticket, its timeline, grants and what the caller may do.
export async function getTicket(id: number): Promise<TicketView>
  {
  const body = await rest("GET", `/api/v2/support/tickets/${id}?limit=50`);
  return viewOf(isRow(body) ? body : {});
  }

// support.tickets.create: open a ticket; the answer says what became of the module summary.
export async function createTicket(body: { title: string; body: string; vehicle_id?: string; attachments?: number[]; module_summary?: boolean; module_summary_upload?: string | null; support_access?: SupportAccess | null }): Promise<CreateTicketAnswer>
  {
  const row = await rest("POST", "/api/v2/support/tickets", body as unknown as Json);
  const data = isRow(row) ? row : {};
  const summary = data.module_summary;
  return {
    ticket: ticketOf(isRow(data.ticket) ? data.ticket : data),
    // An old server's `attached` reads as `included` (SPEC §26.13).
    module_summary: summary === "unavailable" ? "unavailable" : summary === "included" || summary === "attached" ? "included" : "not_requested",
    module_summary_reason: typeof data.module_summary_reason === "string" ? data.module_summary_reason : null,
    module_summary_id: typeof data.module_summary_id === "number" ? data.module_summary_id : null,
    };
  }

// support.posts.create: reply to a ticket; the answer carries the new posts and the ticket.
export async function createPost(id: number, body: { body: string; attachments?: number[] }): Promise<TicketChange>
  {
  const row = await rest("POST", `/api/v2/support/tickets/${id}/posts`, body as unknown as Json);
  const data = isRow(row) ? row : {};
  return {
    posts: (Array.isArray(data.posts) ? data.posts : []).filter(isRow).map(postOf),
    ticket: ticketOf(isRow(data.ticket) ? data.ticket : {}),
    };
  }

// `support.ticket.update` is a merge patch (RFC 7396) of `status`,
// `assignee` and `support_access` (the opener's offer; null withdraws it,
// SPEC §26.13).
export async function updateTicket(id: number, patch: { status?: "closed"; assignee?: string | null; support_access?: SupportAccess | null }): Promise<TicketChange>
  {
  const row = await rest("PATCH", `/api/v2/support/tickets/${id}`, patch as unknown as Json, undefined, "application/merge-patch+json");
  const data = isRow(row) ? row : {};
  return {
    posts: (Array.isArray(data.posts) ? data.posts : []).filter(isRow).map(postOf),
    ticket: ticketOf(isRow(data.ticket) ? data.ticket : {}),
    };
  }

// support.read.mark: move the read marker to the post just shown.
export async function markRead(id: number, lastPostId: number): Promise<void>
  {
  await rest("POST", `/api/v2/support/tickets/${id}/read`, { last_post_id: lastPostId });
  }

// The Assignee select's options (SPEC §26.13): support engineers and
// admins with their display names.
export async function listEngineers(): Promise<Engineer[]>
  {
  const body = await rest("GET", "/api/v2/support/engineers");
  const row = isRow(body) ? body : {};
  return (Array.isArray(row.items) ? row.items : []).filter(isRow).map((item) =>
    ({
    username: str(item.username),
    name: typeof item.name === "string" ? item.name : null,
    })).filter((engineer) => engineer.username !== "");
  }

// support.ticket.request_access: the assignee asks the opener for access to the vehicle.
export async function requestAccess(id: number): Promise<TicketChange>
  {
  const row = await rest("POST", `/api/v2/support/tickets/${id}/request-access`);
  const data = isRow(row) ? row : {};
  return {
    posts: (Array.isArray(data.posts) ? data.posts : []).filter(isRow).map(postOf),
    ticket: ticketOf(isRow(data.ticket) ? data.ticket : {}),
    };
  }

// vehicle.grants.create: turn the opener's offer into a grant for the assignee (ticket_id set).
export async function createGrant(vehicleId: string, body: { grantee: string; perms: string; expires_at: string; ticket_id: number }): Promise<Grant>
  {
  const row = await rest("POST", `/api/v2/vehicles/${encodeURIComponent(vehicleId)}/grants`, body as unknown as Json);
  return grantOf(isRow(row) ? row : {});
  }

// vehicle.grant.delete: revoke one grant now.
export async function deleteGrant(vehicleId: string, grantId: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/vehicles/${encodeURIComponent(vehicleId)}/grants/${encodeURIComponent(grantId)}`);
  }

// discuss.preview: the server-rendered, sanitised HTML of a Markdown draft.
export async function previewBody(markdown: string): Promise<string>
  {
  const row = await rest("POST", "/api/v2/discuss/preview", { body: markdown });
  return isRow(row) && typeof row.html === "string" ? row.html : "";
  }

// `files.create` is multipart (`POST /files`, one part named `file`), so
// it cannot ride through `rest`, which always sends JSON.
export async function uploadAttachment(file: File): Promise<Uploaded>
  {
  const form = new FormData();
  form.append("file", file);
  const response = await fetch(apiUrl("/files"), { method: "POST", credentials: "same-origin", body: form });
  const text = await response.text();
  let parsed: Json = null;
  if (text !== "")
    {
    try
      {
      parsed = JSON.parse(text) as Json;
      }
    catch
      {
      parsed = null;
      }
    }
  const row = isRow(parsed) ? parsed : {};
  if (!response.ok)
    {
    throw new ApiError(
      {
      title: str(row.title, "Error"),
      status: response.status,
      detail: str(row.detail, "The upload failed."),
      code: str(row.code, "error"),
      });
    }
  return { id: num(row.id), markdown: str(row.markdown) };
  }

// The vehicle picker of a new ticket: `vehicles.list` also holds vehicles
// the caller only holds a grant for (`access` `grant`); a ticket may link
// one of the caller's own vehicles only (SPEC §26.5). `online` drives the
// picker's dot and the module-summary checkbox (SPEC §26.13).
// `online` is the uplink state in `connection` (schema Connection), as the
// vehicles page reads it.
export async function listOwnVehicles(): Promise<OwnVehicle[]>
  {
  const body = await rest("GET", "/api/v2/vehicles");
  const row = isRow(body) ? body : {};
  const out: OwnVehicle[] = [];
  for (const item of Array.isArray(row.items) ? row.items : [])
    {
    if (!isRow(item) || item.access !== "owner")
      {
      continue;
      }
    const id = str(item.id);
    if (id !== "")
      {
      out.push({ id, name: typeof item.name === "string" ? item.name : null, online: readUplink(item.connection).online });
      }
    }
  return out;
  }

// ---- stage 6 w1: edit and delete ----
// SPEC §26.14: edit, delete and the revisions of a ticket post. The
// same rules as the forum; support engineers and admins take the
// moderator's role, and an event post refuses both (`409` `conflict`).

// The post object's `can` (SPEC §26.14): what the caller may do with
// the post now. Absent when the server does not send it.
function postCanOf(value: Json | undefined): { edit: boolean; delete: boolean } | undefined
  {
  const row = isRow(value) ? value : {};
  if (typeof row.edit !== "boolean" && typeof row.delete !== "boolean")
    {
    return undefined;
    }
  return { edit: row.edit === true, delete: row.delete === true };
  }

// One earlier version of a post (schema PostRevision): the Markdown
// before the edit, rendered, with who made the edit and when.
export type PostRevision =
  {
  id: number;
  body: string;
  html: string;
  editor_name: string;
  edited_at: string;
  };

// support.post.update is a merge patch of `body` and, when the editor
// added uploads, `attachments` (an edit never removes one). The answer
// is the post with its new `edited_at`, `edited_by_role` and
// `revision_count`.
export async function updatePost(postId: number, body: string, attachments?: number[]): Promise<DiscussPost>
  {
  const payload: Row = { body };
  if (attachments !== undefined && attachments.length > 0)
    {
    payload.attachments = attachments;
    }
  const row = await rest("PATCH", `/api/v2/support/posts/${postId}`, payload as unknown as Json, undefined, "application/merge-patch+json");
  return postOf(isRow(row) ? row : {});
  }

// support.post.delete: soft delete, 204. A post that is already
// deleted answers 204 and changes nothing.
export async function deletePost(postId: number): Promise<void>
  {
  await rest("DELETE", `/api/v2/support/posts/${postId}`);
  }

// support.post.revisions.list: the earlier versions, newest first, at
// most 100. The author, support engineers and admins only; anyone else
// 404.
export async function listPostRevisions(postId: number): Promise<PostRevision[]>
  {
  const row = await rest("GET", `/api/v2/support/posts/${postId}/revisions`);
  const data = isRow(row) ? row : {};
  return (Array.isArray(data.items) ? data.items : []).filter(isRow).map((item) =>
    ({
    id: num(item.id),
    body: str(item.body),
    html: str(item.html),
    editor_name: str(item.editor_name),
    edited_at: str(item.edited_at),
    }));
  }
