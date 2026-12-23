// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15, the Access tab of the vehicle page (owner and admin only,
// SPEC §8.4). Three cards: the active grants (`vehicle.grants.list` as a
// subscription), the Grant form (`vehicle.grants.create`), and the access
// log (`vehicle.access.list` as a subscription, live). An old server
// answers 404 or "method not found" for every grant operation; the tab
// then shows one muted line instead of the cards.

import { useRef, useState } from "react";
import type { FormEvent } from "react";
import { ListChecks, ScrollText, Trash2, UserRoundPlus } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EntityLink } from "@/components/entity-link";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { ApiError, errorDetail, rest, type Row } from "../rpc";
import { rowsOf } from "../rows";
import { useSession } from "../session";
import { useSubscription, type SubState } from "../use-subscription";
import { grantAllowsCommand } from "./vehicle-tabs";

// The friendly text of the contract's grant problem codes (§8.4). An empty
// answer means the server's own detail line is shown instead.
export function grantProblemMessage(code: string): string
  {
  switch (code)
    {
    case "grantee_unknown":
      return "No user with that name on this server. Ask them to register first.";
    case "grantee_invalid":
      return "That user cannot be given access. The grantee must be another enabled user.";
    case "grant_duration":
      return "Pick a time between one hour and 30 days ahead.";
    case "grant_limit":
      return "This vehicle already has the maximum number of active grants.";
    case "rate_limited":
      return "Too many grants were created recently. Wait a while and try again.";
    default:
      return "";
    }
  }

// `unavailable`: the server predates the grant operations (REST 404, or the
// WebSocket's JSON-RPC "method not found", which carries no HTTP status).
export function grantSupport(state: SubState): "ok" | "unavailable"
  {
  if (state.httpStatus === 404)
    {
    return "unavailable";
    }
  if (state.status === "closed" && state.httpStatus === null && state.error !== null)
    {
    return "unavailable";
    }
  return "ok";
  }

// The card shows active grants only: the list also carries grants that were
// revoked or expired in the last 7 days (contract `vehicle.grants.list`).
function activeGrants(rows: Row[]): Row[]
  {
  const now = Date.now();
  return rows.filter((row) =>
    {
    if (typeof row.revoked_at === "string" && row.revoked_at !== "")
      {
      return false;
      }
    const expires = typeof row.expires_at === "string" ? Date.parse(row.expires_at) : Number.NaN;
    return !Number.isNaN(expires) && expires > now;
    });
  }

// "Read and command" when the grant's permission set includes `command`.
export function permsLabel(perms: unknown): string
  {
  return grantAllowsCommand(perms) ? "Read and command" : "Read";
  }

const KIND_LABELS: Record<string, string> =
  {
  "grant.created": "Grant created",
  "grant.revoked": "Grant revoked",
  "grant.expired": "Grant expired",
  view: "View",
  command: "Command",
  admin: "Admin",
  };

// Human label for an access-log `kind`, falling back to the raw value.
function kindLabel(kind: unknown): string
  {
  return typeof kind === "string" ? KIND_LABELS[kind] ?? kind : "—";
  }

// The duration choices of the Grant form. The custom choice takes a
// date-time; the server's own cap is `limits.grant_max_days` (default
// 30 days), checked here so a bad date never leaves the form.
const DURATIONS =
  [
  { key: "1h", label: "1 hour", ms: 60 * 60 * 1000 },
  { key: "24h", label: "24 hours", ms: 24 * 60 * 60 * 1000 },
  { key: "7d", label: "7 days", ms: 7 * 24 * 60 * 60 * 1000 },
  { key: "custom", label: "Custom", ms: 0 },
  ] as const;

type DurationKey = (typeof DURATIONS)[number]["key"];

const MAX_DAYS_MS = 30 * 24 * 60 * 60 * 1000;

// The grant's `expires_at` as an ISO string: the custom date parsed, or
// now plus the preset's span. Null when there is no usable date.
function expiresAtOf(duration: DurationKey, custom: string): string | null
  {
  if (duration === "custom")
    {
    const parsed = custom === "" ? Number.NaN : Date.parse(custom);
    return Number.isNaN(parsed) ? null : new Date(parsed).toISOString();
    }
  const chosen = DURATIONS.find((item) => item.key === duration);
  if (!chosen)
    {
    return null;
    }
  return new Date(Date.now() + chosen.ms).toISOString();
  }

export function AccessTab({ id }: { id: string })
  {
  const { client } = useSession();
  const params = { vehicle_id: id };
  const [attempt, setAttempt] = useState(0);
  const grants = useSubscription(client, "vehicle.grants.list", params, undefined, attempt);
  const log = useSubscription(client, "vehicle.access.list", params, undefined, attempt);
  // The confirm of the Revoke icon button; the id of the grant to revoke.
  const [confirmRevoke, setConfirmRevoke] = useState<string | null>(null);
  const [revokeError, setRevokeError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The Grant form.
  const [grantee, setGrantee] = useState("");
  const [perms, setPerms] = useState<"read" | "read,command">("read");
  const [duration, setDuration] = useState<DurationKey>("1h");
  const [custom, setCustom] = useState("");
  const [formError, setFormError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const refresh = useRef(0);
  // Re-subscribe the grants and log subscriptions so they re-fetch now.
  function bump(): void
    {
    refresh.current += 1;
    setAttempt(refresh.current);
    }

  if (grantSupport(grants) === "unavailable" || grantSupport(log) === "unavailable")
    {
    return <p className="text-sm text-muted-foreground">Sharing is not available on this server</p>;
    }

  const grantRows = activeGrants(rowsOf(grants.data));
  const logRows = rowsOf(log.data);
  const loading = grants.data === null && grants.status !== "closed";

  // POST vehicle.grants.create; on success clears the form and refreshes.
  async function createGrant(event: FormEvent)
    {
    event.preventDefault();
    const name = grantee.trim();
    if (name === "")
      {
      setFormError("Enter the username to share with.");
      return;
      }
    const expiresAt = expiresAtOf(duration, custom);
    if (expiresAt === null)
      {
      setFormError("Pick a time between one hour and 30 days ahead.");
      return;
      }
    if (Date.parse(expiresAt) - Date.now() > MAX_DAYS_MS)
      {
      setFormError(grantProblemMessage("grant_duration"));
      return;
      }
    setBusy(true);
    setFormError(null);
    setNotice(null);
    try
      {
      await rest("POST", `/api/v2/vehicles/${encodeURIComponent(id)}/grants`, { grantee: name, perms, expires_at: expiresAt });
      setGrantee("");
      setCustom("");
      setDuration("1h");
      setPerms("read");
      setNotice(`${name} can now reach ${id}.`);
      bump();
      }
    catch (caught)
      {
      const code = caught instanceof ApiError ? caught.code : "";
      const friendly = grantProblemMessage(code);
      setFormError(friendly === "" ? errorDetail(caught, "The grant was not created.") : friendly);
      }
    finally
      {
      setBusy(false);
      }
    }

  // DELETE one grant; on success shows a notice and refreshes the lists.
  async function revoke(grantId: string)
    {
    setBusy(true);
    setRevokeError(null);
    setConfirmRevoke(null);
    try
      {
      await rest("DELETE", `/api/v2/vehicles/${encodeURIComponent(id)}/grants/${encodeURIComponent(grantId)}`);
      setNotice("The grant was revoked.");
      bump();
      }
    catch (caught)
      {
      setRevokeError(errorDetail(caught, "The grant was not revoked."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const grantColumns: DataTableColumn<Row>[] =
    [
    { key: "grantee", header: "Grantee", cell: (row) => <EntityLink kind="user" id={String(row.grantee ?? "")} /> },
    { key: "perms", header: "Permissions", cell: (row) => permsLabel(row.perms) },
    { key: "expires", header: "Expires", cell: (row) => <RelativeTime at={typeof row.expires_at === "string" ? row.expires_at : null} empty="—" /> },
    { key: "created-by", header: "Created by", cell: (row) => typeof row.created_by === "string" ? <EntityLink kind="user" id={row.created_by} /> : "—" },
    { key: "note", header: "Note", cell: (row) => typeof row.note === "string" && row.note !== "" ? row.note : <span className="text-muted-foreground">—</span> },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (row) => (
      <span className="flex justify-end">
        <Button
        type="button"
        size="icon"
        variant="ghost"
        className="text-destructive"
        disabled={busy}
        aria-label={`Revoke access for ${String(row.grantee ?? "")}`}
        onClick={() =>
          {
          setRevokeError(null);
          setConfirmRevoke(typeof row.id === "string" ? row.id : "");
          }}
        >
        <Trash2 />
        </Button>
      </span>
      ),
    },
    ];

  const logColumns: DataTableColumn<Row>[] =
    [
    { key: "when", header: "When", cell: (row) => <RelativeTime at={typeof row.last_at === "string" ? row.last_at : null} empty="—" /> },
    { key: "who", header: "Who", cell: (row) => typeof row.actor === "string" && row.actor !== "" ? row.actor : "—" },
    { key: "kind", header: "Kind", cell: (row) => kindLabel(row.kind) },
    { key: "detail", header: "Detail", cell: (row) => typeof row.detail === "string" && row.detail !== "" ? row.detail : <span className="text-muted-foreground">—</span> },
    ];

  return (
    <div className="flex flex-col gap-4">
      {notice === null ? null : <p role="status" className="text-sm text-status-ok">{notice}</p>}
      {revokeError === null ? null : <p role="alert" className="text-sm text-status-error">{revokeError}</p>}
      <SectionCard
      title="Active grants"
      icon={<ListChecks />}
      description="Who else can reach this vehicle, and until when."
      >
        <div className="overflow-x-auto rounded-md border">
          <DataTable
          columns={grantColumns}
          rows={grantRows}
          rowKey={(row) => String(row.id ?? row.grantee ?? "")}
          empty={loading ? "Loading…" : "No active grants."}
          rowProps={(row) => ({ "data-grant-row": String(row.grantee ?? "") })}
          />
        </div>
      </SectionCard>
      <SectionCard
      title="Grant access"
      icon={<UserRoundPlus />}
      description="Give another user time-limited access to this vehicle. One grant per person; a new one replaces the earlier."
      >
        <form className="flex max-w-md flex-col gap-3" onSubmit={(event) => void createGrant(event)}>
          <div className="flex flex-col gap-2">
            <Label htmlFor="grant-grantee">Username</Label>
            <Input id="grant-grantee" maxLength={60} value={grantee} onChange={(event) => setGrantee(event.target.value)} />
          </div>
          <fieldset className="flex flex-col gap-2">
            <legend className="text-sm font-medium">Permissions</legend>
            <label className="flex items-center gap-2 text-sm">
              <input type="radio" name="grant-perms" value="read" checked={perms === "read"} onChange={() => setPerms("read")} />
              Read
            </label>
            <label className="flex items-center gap-2 text-sm">
              <input type="radio" name="grant-perms" value="read,command" checked={perms === "read,command"} onChange={() => setPerms("read,command")} />
              Read and command
            </label>
          </fieldset>
          <fieldset className="flex flex-col gap-2">
            <legend className="text-sm font-medium">Duration</legend>
            {DURATIONS.map((item) => (
              <label key={item.key} className="flex items-center gap-2 text-sm">
                <input
                type="radio"
                name="grant-duration"
                value={item.key}
                checked={duration === item.key}
                onChange={() => setDuration(item.key)}
                />
                {item.label}
              </label>
              ))}
            {duration === "custom" ? (
              <div className="flex flex-col gap-2">
                <Label htmlFor="grant-custom">Until</Label>
                <Input
                id="grant-custom"
                type="datetime-local"
                value={custom}
                onChange={(event) => setCustom(event.target.value)}
                className="w-fit"
                />
              </div>
              ) : null}
          </fieldset>
          {formError === null ? null : <p role="alert" className="text-sm text-status-error" data-grant-error>{formError}</p>}
          <Button type="submit" className="self-start" disabled={busy}>Grant access</Button>
        </form>
      </SectionCard>
      <SectionCard
      title="Access log"
      icon={<ScrollText />}
      description="Everyone except you who reached this vehicle, newest first."
      >
        {log.error !== null ? <p className="text-sm text-status-error">{log.error}</p> : null}
        <div className="overflow-x-auto rounded-md border">
          <DataTable
          columns={logColumns}
          rows={logRows}
          rowKey={(row) => String(row.id ?? "")}
          empty={log.data === null && log.status !== "closed" ? "Loading…" : "No access yet."}
          />
        </div>
      </SectionCard>
      <ConfirmDialog
      open={confirmRevoke !== null}
      title="Revoke this grant?"
      body="The user loses access to this vehicle at once, and their live views and commands stop."
      confirmLabel="Revoke"
      destructive
      busy={busy}
      onConfirm={() => void revoke(confirmRevoke!)}
      onCancel={() => setConfirmRevoke(null)}
      />
    </div>
    );
  }
