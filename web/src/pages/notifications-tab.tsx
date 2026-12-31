// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 "Notifications" (it was "Notify"). Three groups, side by side on
// wide screens: the delivery targets, one card per channel; the
// notification history (SPEC §26.14), one table over the stored pages and
// the live subscription; and the test message.
//
// `vehicle.push.list`, `vehicle.push.create`, `vehicle.push.delete` and
// `vehicle.notify.send` are callable but not subscribable (the WS
// contract's subscription.create enum leaves them out), so the targets are
// a plain fetch on tab entry with a refetch after every mutation. The
// history card pages the stored notifications over REST and merges the
// rows of the live `vehicle.notifications.list` subscription the page
// already holds on top.
//
// The stale-response guard (review w7f U3) stays: every load takes a
// sequence number, and a response whose number is no longer the latest is
// dropped — a vehicle switch can never be overwritten by a slower earlier
// response.
//
// `last_used_at` and `last_error` are decision 19 of the contract
// (ui-plan G4): a server that predates them omits them, and the Last used
// column then shows "—" with a tooltip that says the server does not
// report it yet.

import { useEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { BellRing, Mail, Smartphone, Trash2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  }
  from "@/components/ui/select";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { CardGrid } from "@/components/card-grid";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { SectionLabel } from "@/components/section-label";
import { StatusBadge } from "@/components/status-badge";
import { Toolbar } from "@/components/toolbar";
import { toast } from "sonner";
import { ApiError, errorDetail, rest, type Row } from "../rpc";
import { rowsOf } from "../rows";
import type { SubState } from "../use-subscription";
import { mergeNotes, newestFirst } from "./notifications";

const CHANNELS: { type: string; title: string }[] =
  [
  { type: "mail", title: "Email" },
  { type: "apns", title: "Push: iOS (APNS)" },
  { type: "fcm", title: "Push: Android (FCM)" },
  { type: "expo", title: "Push: Expo" },
  ];

const NOTE_TYPES: { type: string; title: string }[] =
  [
  { type: "alert", title: "Alert" },
  { type: "info", title: "Info" },
  { type: "error", title: "Error" },
  ];

// The vehicle's push-target base path.
function pushBase(id: string): string
  {
  return `/api/v2/vehicles/${encodeURIComponent(id)}/push`;
  }

// vehicle.push.list: the delivery targets of every channel.
export async function listRegistrations(id: string): Promise<Row[]>
  {
  return rowsOf(await rest("GET", pushBase(id)));
  }

// vehicle.push.create: register a mail address; the answer is the new PushTarget.
export async function createRegistration(id: string, value: string): Promise<Row>
  {
  // PushCreate: exactly { type: "mail", value }; the schema is a const.
  // The answer is the new PushTarget; `verified` says whether a mail went.
  const body = await rest("POST", pushBase(id), { type: "mail", value });
  return body && typeof body === "object" && !Array.isArray(body) ? body : {};
  }

export async function resendConfirmation(id: string, pushId: string): Promise<void>
  {
  // SPEC §11: a new confirmation mail, limited to 3 per hour per target.
  await rest("POST", `${pushBase(id)}/${encodeURIComponent(pushId)}/resend`);
  }

// vehicle.push.delete: remove one registration by id.
export async function deleteRegistration(id: string, pushId: string): Promise<void>
  {
  await rest("DELETE", `${pushBase(id)}/${encodeURIComponent(pushId)}`);
  }

export async function sendTestNotification(id: string, body: { type: string; subtype?: string; text: string }): Promise<void>
  {
  // NotifyRequest: text is required; type defaults to info; subtype is
  // optional and omitted when empty.
  await rest("POST", `/api/v2/vehicles/${encodeURIComponent(id)}/notifications`, body);
  }

// The string member named, or "" when the row does not carry it.
function textOf(row: Row, name: string): string
  {
  const value = row[name];
  return typeof value === "string" ? value : "";
  }

// The target cell: the address for mail; the masked token with its app id
// and key type for the app channels. The mail app_id is literally
// "mail:<address>" (handle.rs vehicle_push_create), so it never echoes.
function targetCell(row: Row)
  {
  const type = textOf(row, "type");
  const value = textOf(row, "value");
  const appId = textOf(row, "app_id");
  const keyType = textOf(row, "key_type");
  const name = textOf(row, "name");
  const main = type === "mail" ? value : value === "" ? "—" : value;
  const meta = (type === "mail" ? [] : [appId === "" ? "" : `App ${appId}`, keyType]).filter((part) => part !== "").join(" · ");
  const lastError = row.last_error;
  return (
    <span className="flex min-w-0 flex-col">
      {name === "" ? null : <span className="truncate text-sm" data-push-name>{name}</span>}
      <span className="truncate font-mono text-xs" data-push-value>{main}</span>
      {meta === "" ? null : <span className="truncate text-xs text-muted-foreground" data-push-meta>{meta}</span>}
      {typeof lastError === "string" && lastError !== "" ? <span className="truncate text-xs text-status-error">Last error: {lastError}</span> : null}
    </span>
    );
  }

// The Last used cell. Absent field (an older server): "—" with the
// reason in the tooltip (rule 9, G4 fallback). An unverified email target
// has had nothing delivered to it (SPEC §11), so it reads "—" too.
function lastUsedCell(row: Row)
  {
  if (row.verified === false)
    {
    return <span data-push-last-used="—">—</span>;
    }
  const at = textOf(row, "last_used_at");
  if (at === "")
    {
    return <span title="Not reported by this server" data-push-last-used="—">—</span>;
    }
  return (
    <span data-push-last-used={at}>
      <RelativeTime at={at} style="ago" empty="—" />
    </span>
    );
  }

// One delivery-target card: the channel's registrations and, for mail, the add form.
function ChannelCard({ channel, rows, allowed, onDelete, onResend, busy, addForm }: {
  channel: { type: string; title: string };
  rows: Row[];
  allowed: boolean;
  onDelete: (pushId: string) => void;
  onResend: (pushId: string) => void;
  busy: boolean;
  addForm?: ReactNode;
  })
  {
  const [deleting, setDeleting] = useState<Row | null>(null);
  const columns: DataTableColumn<Row>[] =
    [
    { key: "target", header: "Target", cell: (row) => (
      <span className="flex min-w-0 items-center gap-2">
        {targetCell(row)}
        {row.verified === false ? (
          <Badge variant="outline" data-push-unverified className="border-status-warn text-status-warn">Waiting for confirmation</Badge>
          ) : null}
      </span>
      ), className: "max-w-72" },
    { key: "created_at", header: "Added", cell: (row) => <RelativeTime at={textOf(row, "created_at")} style="ago" empty="—" /> },
    { key: "last_used_at", header: "Last used", cell: lastUsedCell },
    {
    key: "delete",
    header: "",
    cell: (row) =>
      allowed
        ? (
          <span className="flex items-center justify-end gap-1">
            {row.verified === false ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => onResend(textOf(row, "id"))}
              >
                Resend
              </Button>
              ) : null}
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={`Delete the ${channel.type} registration ${textOf(row, "value")}`}
              disabled={busy}
              onClick={() => setDeleting(row)}
            >
              <Trash2 />
            </Button>
          </span>
          )
        : null,
    className: "w-28",
    },
    ];
  const deletingId = deleting === null ? "" : textOf(deleting, "id");
  return (
    <SectionCard
      title={channel.title}
      icon={channel.type === "mail" ? <Mail /> : <Smartphone />}
      contentClassName={rows.length === 0 ? "gap-2" : undefined}
    >
      {rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {channel.type === "mail" ? "No email addresses yet." : "None registered by the apps yet."}
        </p>
        ) : (
        <>
          {channel.type !== "mail" ? (
            <p className="text-sm text-muted-foreground">Registered by the OVMS app on your phone; remove here to stop.</p>
            ) : null}
          <DataTable
            columns={columns}
            rows={rows}
            rowKey={(row) => textOf(row, "id")}
            empty="No registrations."
          />
        </>
        )}
      {channel.type === "mail" && addForm !== undefined ? addForm : null}
      <ConfirmDialog
        open={deleting !== null}
        title="Delete this registration?"
        body={`Notifications stop for ${deletingId === "" ? "this registration" : deletingId}. The app can register again the next time it connects.`}
        confirmLabel="Delete registration"
        destructive
        busy={busy}
        onConfirm={() =>
          {
          setDeleting(null);
          onDelete(deletingId);
          }}
        onCancel={() => setDeleting(null)}
      />
    </SectionCard>
    );
  }

// SPEC §26.14: the notification history. With a history backend the rows
// are the `*-Log-Notification` records, newest first, `limit` (50) and
// `cursor` page to older rows, `q` and `type` filter server side. Without
// one the server answers the last 50 held in memory and says
// `persisted: false`, which the card admits under its title. The live
// subscription (kept as it was) feeds the newest rows in at the top;
// `mergeNotes` keeps a row the subscription already holds from showing
// twice. Every load takes a sequence number, and a response whose number
// is no longer the latest is dropped (the same stale-response guard as
// the push list above).
const NOTE_LIMIT = 50;

// The notifications list path with the contract's limit, q, type and cursor.
function notesPath(id: string, query: string, type: string | null, cursor: string | null): string
  {
  const params = new URLSearchParams();
  params.set("limit", String(NOTE_LIMIT));
  if (query !== "")
    {
    params.set("q", query);
    }
  if (type !== null)
    {
    params.set("type", type);
    }
  if (cursor !== null)
    {
    params.set("cursor", cursor);
    }
  return `/api/v2/vehicles/${encodeURIComponent(id)}/notifications?${params.toString()}`;
  }

type NotePage =
  {
  rows: Row[];
  next: string | null;
  persisted: boolean | null;
  };

// One page of stored notifications; `persisted` is null when the server predates it.
async function fetchNotes(id: string, query: string, type: string | null, cursor: string | null): Promise<NotePage>
  {
  const body = await rest("GET", notesPath(id, query, type, cursor));
  const row = body && typeof body === "object" && !Array.isArray(body) ? body : {};
  const rows: Row[] = [];
  if (Array.isArray(row.items))
    {
    for (const item of row.items)
      {
      if (item && typeof item === "object" && !Array.isArray(item))
        {
        rows.push(item as Row);
        }
      }
    }
  return {
    rows,
    next: typeof row.next_cursor === "string" ? row.next_cursor : null,
    // An older server omits the member; the contract says it is true
    // then, so the note under the title stays away.
    persisted: typeof row.persisted === "boolean" ? row.persisted : null,
    };
  }

// The type badge: alert red, error amber, info (and anything untyped)
// neutral. The word is the signal; the colour rides along (rule 5).
function noteTypeBadge(row: Row)
  {
  const type = textOf(row, "type");
  if (type === "alert")
    {
    return <span data-note-type="alert"><StatusBadge tone="error">alert</StatusBadge></span>;
    }
  if (type === "error")
    {
    return <span data-note-type="error"><StatusBadge tone="warn">error</StatusBadge></span>;
    }
  return <span data-note-type={type}><StatusBadge tone="offline">{type === "" ? "—" : type}</StatusBadge></span>;
  }

// The notification history card: the stored pages merged with the live rows.
function NoteHistory({ id, notes }: { id: string; notes: SubState })
  {
  const [query, setQuery] = useState("");
  const [type, setType] = useState<string | null>(null);
  const [pages, setPages] = useState<Row[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [persisted, setPersisted] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The stale-response guard: each load takes the next sequence number and
  // a response is applied only while its number is still the latest.
  const seq = useRef(0);

  // Page 1 for this vehicle, query and type. A new vehicle, a debounced
  // query or a chip is a new list: the cursor and the loaded pages start
  // over.
  useEffect(() =>
    {
    const ticket = (seq.current += 1);
    setBusy(true);
    setError(null);
    fetchNotes(id, query, type, null).then((page) =>
      {
      if (ticket !== seq.current)
        {
        return;
        }
      setPages(page.rows);
      setNext(page.next);
      setPersisted(page.persisted);
      setBusy(false);
      }).catch((caught) =>
      {
      if (ticket !== seq.current)
        {
        return;
        }
      setPages([]);
      setNext(null);
      setError(errorDetail(caught, "The notification history could not be loaded."));
      setBusy(false);
      });
    }, [id, query, type]);

  // Fetch the next older page and append it.
  async function loadOlder()
    {
    if (busy || next === null)
      {
      return;
      }
    const ticket = (seq.current += 1);
    setBusy(true);
    setError(null);
    try
      {
      const page = await fetchNotes(id, query, type, next);
      if (ticket !== seq.current)
        {
        return;
        }
      setPages([...pages, ...page.rows]);
      setNext(page.next);
      if (page.persisted !== null)
        {
        setPersisted(page.persisted);
        }
      }
    catch (caught)
      {
      if (ticket !== seq.current)
        {
        return;
        }
      setError(errorDetail(caught, "The notification history could not be loaded."));
      }
    finally
      {
      if (ticket === seq.current)
        {
        setBusy(false);
        }
      }
    }

  // The live rows lead. The active filters apply to them too, client side,
  // so the table stays one consistent view while the history pages are
  // filtered by the server.
  const lower = query.trim().toLowerCase();
  const live = newestFirst(rowsOf(notes.data)).filter((row) =>
    {
    if (type !== null && textOf(row, "type") !== type)
      {
      return false;
      }
    return lower === "" || textOf(row, "text").toLowerCase().includes(lower);
    });
  const rows = mergeNotes(live, pages);

  const columns: DataTableColumn<Row>[] =
    [
    { key: "at", header: "Time", cell: (row) => <span data-note-time={textOf(row, "at")}><RelativeTime at={textOf(row, "at")} style="ago" empty="—" /></span> },
    { key: "type", header: "Type", cell: noteTypeBadge },
    { key: "text", header: "Message", cell: (row) => <span className="whitespace-pre-wrap break-words" data-note-text>{textOf(row, "text")}</span>, className: "max-w-96" },
    ];
  return (
    <SectionCard
      title="Notification history"
      icon={<BellRing />}
      description={persisted === false ? "History is off on this server; showing the last 50 since it started." : undefined}
      >
      <Toolbar
        search=
          {{
          value: query,
          onChange: setQuery,
          placeholder: "Search…",
          label: "Search notifications",
          title: "Searches the message text",
          debounceMs: 300,
          }}
        chipLabel="Notification type"
        chips=
          {[
          { key: "all", label: "All", pressed: type === null, onClick: () => setType(null) },
          ...NOTE_TYPES.map((entry) => ({ key: entry.type, label: entry.title, pressed: type === entry.type, onClick: () => setType(type === entry.type ? null : entry.type) })),
          ]}
        note={<span data-note-count>{rows.length} {rows.length === 1 ? "notification" : "notifications"}</span>}
        />
      {error !== null ? <p className="text-sm text-status-error">{error}</p> : null}
      {rows.length === 0 && error === null ? (
        busy ? <p role="status" className="text-sm text-muted-foreground">Loading…</p> : <p className="text-sm text-muted-foreground">None yet.</p>
        ) : (
        <DataTable
          columns={columns}
          rows={rows}
          rowKey={(row) => textOf(row, "id") || textOf(row, "at")}
          empty="No notifications."
          />
        )}
      {next !== null ? (
        <Button type="button" variant="outline" className="self-start" disabled={busy} data-load-older onClick={() => void loadOlder()}>Load older</Button>
        ) : null}
    </SectionCard>
    );
  }

// The Notifications tab page: the delivery targets, the history card and the test message.
export function NotificationsTab({ id, allowed, notes }: { id: string; allowed: boolean; notes: SubState })
  {
  const [list, setList] = useState<Row[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [email, setEmail] = useState("");
  const [createError, setCreateError] = useState<string | null>(null);
  const [sentTo, setSentTo] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [type, setType] = useState("info");
  const [subtype, setSubtype] = useState("");
  const [text, setText] = useState("");
  const [sendError, setSendError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [textTouched, setTextTouched] = useState(false);
  // null until `api.get` answers: true when the server can send mail.
  const [mailReady, setMailReady] = useState<boolean | null>(null);
  // The stale-response guard: each load takes the next sequence number and
  // a response is applied only while its number is still the latest.
  const seq = useRef(0);

  // Fetch the registrations for this vehicle.
  async function load()
    {
    const ticket = (seq.current += 1);
    setListError(null);
    try
      {
      const rows = await listRegistrations(id);
      if (ticket !== seq.current)
        {
        return;
        }
      setList(rows);
      }
    catch (caught)
      {
      if (ticket !== seq.current)
        {
        return;
        }
      setList(null);
      setListError(errorDetail(caught, "The push registrations could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void load();
    }, [id]);

  // `api.get` `auth.mail` is true when `[mail]` is set up (decision 22).
  // Password reset and email verification also need `public_url`, so they
  // stay false on a server that can still send notification mail. When mail
  // is off, the field says so up front.
  useEffect(() =>
    {
    let gone = false;
    Promise.resolve(rest("GET", "/api/v2")).then((body) =>
      {
      if (gone)
        {
        return;
        }
      const row = body && typeof body === "object" && !Array.isArray(body) ? body : null;
      const auth = row?.auth;
      const flags = auth && typeof auth === "object" && !Array.isArray(auth) ? auth : null;
      setMailReady(flags?.mail === true);
      }).catch(() =>
      {
      if (!gone)
        {
        setMailReady(null);
        }
      });
    return () =>
      {
      gone = true;
      };
    }, [id]);

  // The Email card's form: register the address, then refresh from the server.
  async function addEmail(event: FormEvent)
    {
    event.preventDefault();
    const value = email.trim();
    if (value === "" || !value.includes("@"))
      {
      setCreateError("Enter an email address.");
      return;
      }
    setBusy(true);
    setCreateError(null);
    setSentTo(null);
    try
      {
      const created = await createRegistration(id, value);
      setEmail("");
      // SPEC §11: a mail goes out unless the address is already the owner's
      // verified one, in which case the answer says verified.
      if (created.verified !== true)
        {
        setSentTo(value);
        }
      await load();
      }
    catch (caught)
      {
      // 404 feature_disabled (mail not configured on this server) reads as
      // its own sentence; 409 (already registered) and the rest arrive as
      // the server's own text, inline.
      setCreateError(caught instanceof ApiError && caught.code === "feature_disabled"
        ? "Email is not set up on this server."
        : errorDetail(caught, "The registration was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Delete a registration, then refresh from the server.
  async function remove(pushId: string)
    {
    setBusy(true);
    setListError(null);
    try
      {
      await deleteRegistration(id, pushId);
      await load();
      }
    catch (caught)
      {
      setListError(errorDetail(caught, "The registration was not deleted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC §11, §15: a new confirmation mail for an unverified target. The
  // limit is 3 per hour per target; the page says so on 429.
  async function resend(pushId: string)
    {
    setBusy(true);
    setListError(null);
    try
      {
      await resendConfirmation(id, pushId);
      toast.success("Confirmation sent");
      }
    catch (caught)
      {
      setListError(caught instanceof ApiError && caught.status === 429
        ? "Sent too often. Try again later."
        : errorDetail(caught, "The confirmation was not sent."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The test-message form: send the notification the form holds.
  async function send(event: FormEvent)
    {
    event.preventDefault();
    if (text.trim() === "")
      {
      setTextTouched(true);
      setSendError("Enter the message text.");
      return;
      }
    setSending(true);
    setSendError(null);
    try
      {
      const body: { type: string; subtype?: string; text: string } = { type, text: text.trim() };
      const trimmedSubtype = subtype.trim();
      if (trimmedSubtype !== "")
        {
        body.subtype = trimmedSubtype;
        }
      await sendTestNotification(id, body);
      setText("");
      setSubtype("");
      toast.success("Notification sent");
      }
    catch (caught)
      {
      setSendError(errorDetail(caught, "The notification was not sent."));
      }
    finally
      {
      setSending(false);
      }
    }

  const byChannel = new Map<string, Row[]>();
  for (const channel of CHANNELS)
    {
    byChannel.set(channel.type, []);
    }
  for (const row of list ?? [])
    {
    byChannel.get(textOf(row, "type"))?.push(row);
    }

  return (
    <div className="flex min-w-0 flex-col gap-4">
      <SectionLabel>Delivery targets</SectionLabel>
      <p className="sr-only">Where notifications for this vehicle are delivered. Email is added here; the push channels are registered by the apps.</p>
      {listError === null ? null : (
          <div className="flex flex-col gap-2">
            <p className="text-sm text-status-error">{listError}</p>
            <Button type="button" variant="outline" className="self-start" onClick={() => void load()}>Retry</Button>
          </div>
          )}
        {list === null && listError === null ? <p role="status" className="text-sm text-muted-foreground">Loading…</p> : null}
        <CardGrid>
          {CHANNELS.map((channel) => (
            <ChannelCard
              key={channel.type}
              channel={channel}
              rows={byChannel.get(channel.type) ?? []}
              allowed={allowed}
              busy={busy}
              onDelete={(pushId) => void remove(pushId)}
              onResend={(pushId) => void resend(pushId)}
              addForm={channel.type === "mail" && allowed ? (
                mailReady === false ? (
                  <p className="text-sm text-muted-foreground" data-mail-off>Email is not set up on this server.</p>
                  ) : (
                  <form className="flex flex-col gap-3" data-push-add-form onSubmit={(event) => void addEmail(event)}>
                    <Label htmlFor="push-email">Email address</Label>
                    <Input id="push-email" type="email" maxLength={254} value={email} onChange={(event) => setEmail(event.target.value)} disabled={mailReady === null} className="w-full max-w-md" />
                    {createError === null ? null : <p className="text-sm text-status-error">{createError}</p>}
                    {sentTo === null ? null : <p role="status" className="text-sm text-muted-foreground">We sent a confirmation link to {sentTo}. Nothing is sent there until it is confirmed.</p>}
                    <Button type="submit" className="self-start" disabled={busy || mailReady === null}>Add email</Button>
                  </form>
                  )
                ) : undefined}
            />
            ))}
        </CardGrid>
      <CardGrid>
        <NoteHistory id={id} notes={notes} />
        {allowed ? (
          <SectionCard title="Send a test" icon={<BellRing />}>
            <p className="text-sm text-muted-foreground">The notification is delivered to the push targets, the MP and MQTT apps, and the WebSocket subscribers.</p>
            <form className="flex flex-col gap-3" onSubmit={(event) => void send(event)}>
              <Label htmlFor="notify-test-type">Type</Label>
              <Select value={type} onValueChange={(value) => setType(String(value))}>
                <SelectTrigger id="notify-test-type" className="w-full max-w-md">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="info">info</SelectItem>
                  <SelectItem value="error">error</SelectItem>
                  <SelectItem value="alert">alert</SelectItem>
                </SelectContent>
              </Select>
              <Label htmlFor="notify-test-subtype">Subtype</Label>
              <Input id="notify-test-subtype" maxLength={64} value={subtype} onChange={(event) => setSubtype(event.target.value)} className="w-full max-w-md" />
              <Label htmlFor="notify-test-text">Message</Label>
              {/* NotifyRequest caps the text at 4000 characters. */}
              <Input id="notify-test-text" maxLength={4000} value={text} onChange={(event) => setText(event.target.value)} onBlur={() => setTextTouched(true)} className="w-full max-w-md" />
              {text.trim() === "" && textTouched && !sending ? <p className="text-sm text-muted-foreground">Message required</p> : null}
              <Button type="submit" className="self-start" disabled={sending}>Send notification</Button>
            </form>
            {sendError === null ? null : <p className="text-sm text-status-error">{sendError}</p>}
          </SectionCard>
          ) : null}
      </CardGrid>
    </div>
    );
  }

