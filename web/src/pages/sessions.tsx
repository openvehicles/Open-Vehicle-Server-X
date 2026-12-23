// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §9.2 "Sign-in sessions" (ui-plan §3, Account): the places this
// account is signed in — cookie sessions of browsers and refresh-token
// families of apps — as a table with the exact time of a use in the
// tooltip. Signing out the current session ends it here, like the Sign out
// button does.

import { useEffect, useState } from "react";
import { Lock } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { ApiError, errorDetail } from "../rpc";
import { clientIdentity } from "../lib/user-agent";
import { deleteOtherSessions, deleteSession, listSessions, type SessionRow } from "../session";

// SPEC §9.2 orders by last use, newest first. The page sorts anyway: a
// server that predates the rule may not, and the current session leads
// either way so it is never buried under an older one.
function byLastUsed(rows: SessionRow[]): SessionRow[]
  {
  return [...rows].sort((left, right) =>
    {
    if (left.current !== right.current)
      {
      return left.current ? -1 : 1;
      }
    const delta = Date.parse(right.lastUsedAt ?? "") - Date.parse(left.lastUsedAt ?? "");
    if (delta !== 0 && !Number.isNaN(delta))
      {
      return delta;
      }
    return Date.parse(right.createdAt) - Date.parse(left.createdAt);
    });
  }

// "App or token" for a refresh-token session, "Browser" for a cookie one.
function kindLabel(kind: string): string
  {
  return kind === "token" ? "App or token" : "Browser";
  }

// A browser's user agent reads "<Browser> on <OS>", the same helper the Apps
// tab uses. Anything else (a script, an app) keeps the text it sent.
function clientText(agent: string): string
  {
  const identity = clientIdentity(agent);
  return identity.browser === "" ? agent : identity.label;
  }

const SHOWN = 10;

// The sign-in sessions table: list, sign out one, sign out all others.
export function Sessions({ onSessionGone }: { onSessionGone?: () => void })
  {
  const [list, setList] = useState<SessionRow[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [othersOpen, setOthersOpen] = useState(false);
  const [showAll, setShowAll] = useState(false);

  // Fetches me.sessions.list and applies the current-first ordering.
  async function load()
    {
    setListError(null);
    try
      {
      setList(byLastUsed(await listSessions()));
      }
    catch (caught)
      {
      setList(null);
      setListError(errorDetail(caught, "The sessions could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void load();
    }, []);

  // Signs out one session; the current one ends the client session here.
  async function remove(row: SessionRow)
    {
    setBusy(true);
    setError(null);
    try
      {
      await deleteSession(row.id);
      setDeletingId(null);
      if (row.current)
        {
        // Deleting the current session is the same as auth.logout: the
        // server has closed it, so the page ends the client session the
        // same way the Sign out button does.
        onSessionGone?.();
        return;
        }
      await load();
      }
    catch (caught)
      {
      // Decision 20: an older server clears the cookie on any delete, so
      // signing out another session can end this one too. Say so, rather
      // than bouncing to the sign-in page with no explanation.
      if (caught instanceof ApiError && caught.status === 401)
        {
        setError("You were signed out because the server ended this session too.");
        onSessionGone?.();
        return;
        }
      setError(errorDetail(caught, "The session was not signed out."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC §9.2, §15, §25 decision 21: revoke every session but this one,
  // then reload. The server never clears the caller's cookie. An older
  // server has no operation (404 or 501), and the page says so.
  async function removeOthers()
    {
    setBusy(true);
    setError(null);
    try
      {
      await deleteOtherSessions();
      setOthersOpen(false);
      await load();
      }
    catch (caught)
      {
      if (caught instanceof ApiError && (caught.status === 404 || caught.status === 501))
        {
        setError("Not available on this server yet.");
        setOthersOpen(false);
        return;
        }
      setError(errorDetail(caught, "The other sessions were not signed out."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const columns: DataTableColumn<SessionRow>[] =
    [
    {
    key: "kind",
    header: "Kind",
    cell: (row) => (
      <span className="flex items-center gap-2">
      {kindLabel(row.kind)}
      {row.current ? <Badge data-session-badge>This session</Badge> : null}
      </span>
      ),
    },
    { key: "created", header: "Created", cell: (row) => <RelativeTime withDate at={row.createdAt} empty="—" /> },
    { key: "last-used", header: "Last used", cell: (row) => <span data-session-last-used><RelativeTime withDate at={row.lastUsedAt} empty="Never" /></span> },
    {
    key: "address",
    header: "Address",
    cell: (row) => row.address === "" ? <span className="text-muted-foreground">Address unknown</span> : row.address,
    },
    {
    key: "agent",
    header: "Client",
    cell: (row) => row.userAgent === ""
      ? <span className="text-muted-foreground">—</span>
      : <span className="block max-w-48 truncate" title={row.userAgent} data-session-agent>{clientText(row.userAgent)}</span>,
    },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (row) => (
      <Button
      type="button"
      size="sm"
      variant="outline"
      className="text-destructive"
      disabled={busy}
      onClick={() =>
        {
        setDeletingId(row.id);
        setError(null);
        }}
      >
      {row.current ? "Sign out here" : "Sign out"}
      </Button>
      ),
    },
    ];

  const target = (list ?? []).find((row) => row.id === deletingId) ?? null;
  const others = (list ?? []).filter((row) => !row.current).length;
  const shown = list === null || showAll ? list : list.slice(0, SHOWN);
  const hidden = list === null ? 0 : list.length - SHOWN;

  return (
    <>
    <SectionCard
      title="Sign-in sessions"
      icon={<Lock />}
      description="Where this account is signed in. Signing out a session revokes it."
      action={list === null ? undefined : (
        <Button
          type="button"
          variant="outline"
          disabled={busy || others === 0}
          onClick={() =>
            {
            setOthersOpen(true);
            setError(null);
            }}
        >
          Sign out all other sessions
        </Button>
        )}
    >
      {list === null ? (
          listError === null
            ? <p role="status" className="text-sm text-muted-foreground">Loading…</p>
            : (
              <div className="flex flex-col gap-2">
                <p className="text-sm text-status-error">{listError}</p>
                <Button type="button" variant="outline" className="self-start" onClick={() => void load()}>Retry</Button>
              </div>
              )
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <DataTable
            columns={columns}
            rows={shown ?? []}
            rowKey={(row) => row.id}
            rowProps={(row) => ({ "data-session-row": row.id, "data-session-kind": row.kind })}
            empty="No sign-in sessions."
            />
          </div>
        )}
        {hidden > 0 && !showAll ? (
          <Button type="button" variant="outline" className="self-start" onClick={() => setShowAll(true)}>Show all ({list?.length})</Button>
        ) : null}
        {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
    </SectionCard>
      <ConfirmDialog
      open={othersOpen}
      title="Sign out all other sessions?"
      body="Sign out every other session? This browser stays signed in."
      confirmLabel="Sign out all other sessions"
      destructive
      busy={busy}
      onConfirm={() => void removeOthers()}
      onCancel={() =>
        {
        setOthersOpen(false);
        setError(null);
        }}
      />
      <ConfirmDialog
      open={target !== null}
      title="Sign out this session?"
      body={target === null ? "" : `The ${kindLabel(target.kind).toLowerCase()} session${target.address === "" ? "" : ` from ${target.address}`} is revoked; its WebSockets close at once.`}
      confirmLabel="Confirm sign out"
      destructive
      busy={busy}
      onConfirm={() => void remove(target!)}
      onCancel={() =>
        {
        setDeletingId(null);
        setError(null);
        }}
      />
    </>
    );
  }
