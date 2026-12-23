// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 admin screens, one user (ui-plan §3, owner item 3). The page is
// `user.get`; edits are `user.update` merge patches (email, email_verified,
// admin, must_change_password, password, disabled). The vehicles are
// `admin.vehicles.list?username=`; the keys are `user.keys.list/delete`.
// The sessions are the contract's `user.sessions.list/delete` (decision
// 19) and the lost-authenticator answer is `user.totp.reset` — an older
// server answers 404, and the cards then say so instead of pretending.
// Deletion is `user.delete`, guarded by the typed username.

import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { BadgeCheck, CarFront, KeyRound, Lock, LogOut, ShieldAlert, ShieldCheck, ShieldOff, ShieldX, Trash2, UserRound } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { CopyButton } from "@/components/copy-button";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { FactTable } from "@/components/fact-table";
import { EmptyState } from "@/components/empty-state";
import { EntityLink } from "@/components/entity-link";
import { CardGrid } from "@/components/card-grid";
import { PageTabs, TabsContent, type PageTab } from "@/components/page-tabs";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { ApiError, errorDetail, rest, type Json, type Row } from "../rpc";
import type { Place } from "../router";
import type { SessionRow } from "../session";
import { listVehicles, formatCount } from "./api";
import type { AdminVehicleRow } from "./api";
import { ListPager, usePageSize } from "./admin-list";
import { listUserKeys, deleteUserKey, patchAdminUser } from "./admin-users";
import { lastSeenAt, readUplink, type UplinkView } from "./uplink";
import { vehicleIdError } from "./names";
import { vehiclePasswordOf } from "./vehicle-password";

// The contract's User, camelCased for the page.
export type AdminUserDetail =
  {
  username: string;
  email: string | null;
  emailVerified: boolean;
  admin: boolean;
  moderator: boolean;
  support: boolean;
  disabled: boolean;
  mustChange: boolean;
  hasPassword: boolean;
  totpEnabled: boolean;
  createdAt: string;
  lastLoginAt: string | null;
  };

// Narrows the JSON body to a row, or an empty row when it is not an object.
function rowOf(body: Json): Row
  {
  if (body && typeof body === "object" && !Array.isArray(body))
    {
    return body as Row;
    }
  return {};
  }

// Maps the contract's User onto the view type, or null when it is not one.
function userOf(item: Row): AdminUserDetail | null
  {
  if (typeof item.username !== "string")
    {
    return null;
    }
  return {
    username: item.username,
    email: typeof item.email === "string" ? item.email : null,
    emailVerified: item.email_verified === true,
    admin: item.admin === true,
    // The contract reads an absent member as false: a server that predates
    // the member has no moderator and support flags yet.
    moderator: item.moderator === true,
    support: item.support === true,
    disabled: item.disabled === true,
    mustChange: item.must_change_password === true,
    hasPassword: item.has_password !== false,
    totpEnabled: item.totp_enabled === true,
    createdAt: typeof item.created_at === "string" ? item.created_at : "",
    lastLoginAt: typeof item.last_login_at === "string" ? item.last_login_at : null,
    };
  }

// Fetches the user (`GET /api/v2/users/<name>`) and maps it.
async function fetchUser(username: string): Promise<AdminUserDetail>
  {
  const user = userOf(rowOf(await rest("GET", `/api/v2/users/${encodeURIComponent(username)}`)));
  if (user === null)
    {
    throw new Error("The server did not return the user.");
    }
  return user;
  }

// The user's vehicles: `admin.vehicles.list?username=<name>`, one server
// page at a time (round ui8; usually a few rows, so the pager only shows
// when the account has more than a page).
export function UserVehicles({ username, refresh, busy, onDisableAsk, onChanged, onRegister }: {
  username: string;
  // Bumping `refresh` reloads the current page (after a register or a
  // disable); `onChanged` asks the page for the same after an enable.
  refresh: number;
  busy: boolean;
  onDisableAsk: (id: string) => void;
  onChanged: () => void;
  onRegister: () => void;
  })
  {
  const [vehicles, setVehicles] = useState<AdminVehicleRow[] | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [page, setPage] = useState(1);
  const tableRef = useRef<HTMLDivElement | null>(null);
  const pageRef = useRef(page);
  pageRef.current = page;
  // A resize that changes the page size keeps the row at the top of the
  // page visible.
  const onLimitChange = useCallback((next: number, previous: number) =>
    {
    const offset = (pageRef.current - 1) * previous;
    const nextPage = Math.floor(offset / next) + 1;
    if (nextPage !== pageRef.current)
      {
      setPage(nextPage);
      }
    }, []);
  const pageSize = usePageSize(tableRef, vehicles !== null, onLimitChange);
  const asked = useRef(0);
  useEffect(() =>
    {
    const seq = asked.current + 1;
    asked.current = seq;
    listVehicles({ username, offset: (page - 1) * pageSize, limit: pageSize })
      .then((result) =>
        {
        if (asked.current !== seq)
          {
          return;
          }
        setVehicles(result.vehicles);
        setTotal(result.total);
        })
      .catch(() =>
        {
        if (asked.current !== seq)
          {
          return;
          }
        setVehicles([]);
        setTotal(null);
        });
    }, [username, page, pageSize, refresh]);

  // Enabling goes out at once; disabling asks the page first (the page
  // owns the confirm and the patch).
  async function enableVehicle(id: string)
    {
    await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, { disabled: false }, undefined, "application/merge-patch+json");
    onChanged();
    }

  const vehicleColumns: DataTableColumn<AdminVehicleRow>[] =
    [
    {
    key: "id",
    header: "Vehicle",
    cell: (row) => <EntityLink kind="vehicle" id={row.id} />,
    },
    {
    key: "name",
    header: "Name",
    cell: (row) => row.name ?? <span className="text-muted-foreground">—</span>,
    },
    {
    key: "status",
    header: "Status",
    cell: (row) =>
      {
      const link: UplinkView = readUplink(row.connection);
      return <StatusBadge tone={link.online ? "ok" : "offline"}>{link.online ? "Online" : "Offline"}</StatusBadge>;
      },
    },
    {
    key: "last-seen",
    header: "Last seen",
    cell: (row) =>
      {
      const link = readUplink(row.connection);
      return <RelativeTime at={lastSeenAt(link) || null} empty="Never" />;
      },
    },
    {
    key: "enabled",
    header: "Enabled",
    cell: (row) => (
      <Switch
      aria-label={`Vehicle ${row.id} enabled`}
      checked={!row.disabled}
      disabled={busy}
      onCheckedChange={(checked) =>
        {
        if (checked)
          {
          void enableVehicle(row.id);
          return;
          }
        onDisableAsk(row.id);
        }}
      />
      ),
    },
    ];

  return (
    <SectionCard
      title={total === null ? "Vehicles" : `Vehicles · ${formatCount(total)}`}
      icon={<CarFront />}
      action=
        {
        <Button
          type="button"
          size="sm"
          variant="outline"
          onClick={onRegister}
        >
          Register vehicle for this user
        </Button>
        }
    >
      <div ref={tableRef} className="overflow-x-auto rounded-md border">
        <DataTable
        columns={vehicleColumns}
        rows={vehicles ?? []}
        rowKey={(row) => row.id}
        empty={vehicles === null ? "Loading…" : `No vehicles belong to ${username}.`}
        />
      </div>
      <ListPager
      offset={(page - 1) * pageSize}
      shown={vehicles?.length ?? 0}
      total={total}
      page={page}
      pageSize={pageSize}
      onPage={setPage}
      />
    </SectionCard>
    );
  }

type UserSessionRow = Omit<SessionRow, "current">;

type UserKeyRow = Awaited<ReturnType<typeof listUserKeys>>[number];

// Fetches all of the user's sessions, following the contract's cursor paging.
export async function listUserSessions(username: string): Promise<UserSessionRow[]>
  {
  const out: UserSessionRow[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "?limit=1000" : `?limit=1000&cursor=${encodeURIComponent(cursor)}`;
    const row = rowOf(await rest("GET", `/api/v2/users/${encodeURIComponent(username)}/sessions${suffix}`));
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof (item as Row).id === "string")
          {
          const session = item as Row;
          out.push({
            id: session.id as string,
            kind: typeof session.kind === "string" ? session.kind : "",
            createdAt: typeof session.created_at === "string" ? session.created_at : "",
            lastUsedAt: typeof session.last_used_at === "string" ? session.last_used_at : null,
            address: typeof session.address === "string" ? session.address : "",
            userAgent: typeof session.user_agent === "string" ? session.user_agent : "",
            });
          }
        }
      }
    const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
    if (next === null)
      {
      break;
      }
    cursor = next;
    }
  return out;
  }

// The contract's session kind as the table shows it.
function sessionKind(kind: string): string
  {
  return kind === "token" ? "App or token" : "Browser";
  }

// The user page's own tabs (round ui6, item 10): the admin section tabs
// (Users, Vehicles, Server) stay on the list pages; one user's details get
// these five instead. Tab state is local — the route stays
// /admin/users/<name>.
type UserTab = "profile" | "vehicles" | "sessions" | "keys" | "security";

const USER_TABS: PageTab[] =
  [
  { value: "profile", label: "Profile" },
  { value: "vehicles", label: "Vehicles" },
  { value: "sessions", label: "Sessions" },
  { value: "keys", label: "API keys" },
  { value: "security", label: "Security" },
  ];

// The Admin > Users > name page: one user's details in its own tabs.
export function AdminUserDetail({ go, username, onHeader }: { go: (place: Place) => void; username: string; onHeader?: (header: { badge: ReactNode; actions: ReactNode } | null) => void })
  {
  const [user, setUser] = useState<AdminUserDetail | null>(null);
  const [tab, setTab] = useState<UserTab>("profile");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  // Profile form.
  const [emailDraft, setEmailDraft] = useState<string | null>(null);
  const [verifiedDraft, setVerifiedDraft] = useState<boolean | null>(null);
  // Password card.
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [passwordError, setPasswordError] = useState<string | null>(null);
  // Vehicles, keys, sessions. The vehicles list lives in `UserVehicles`;
  // the page only tells it when to reload.
  const [vehiclesRefresh, setVehiclesRefresh] = useState(0);
  const [keys, setKeys] = useState<UserKeyRow[] | null>(null);
  const [keysError, setKeysError] = useState<string | null>(null);
  const [sessions, setSessions] = useState<UserSessionRow[] | null>(null);
  const [sessionsState, setSessionsState] = useState<"loading" | "ok" | "unavailable" | "error">("loading");
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  // Confirms and dialogs.
  const [confirmDisable, setConfirmDisable] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [confirmRevoke, setConfirmRevoke] = useState<string | null>(null);
  const [confirmSession, setConfirmSession] = useState<UserSessionRow | null>(null);
  const [confirmTotp, setConfirmTotp] = useState(false);
  const [confirmVehicle, setConfirmVehicle] = useState<string | null>(null);
  const [registering, setRegistering] = useState(false);
  const [newVehicleId, setNewVehicleId] = useState("");
  const [newVehicleName, setNewVehicleName] = useState("");
  const [registerError, setRegisterError] = useState<string | null>(null);
  const [revealed, setRevealed] = useState<{ vehicleId: string; password: string } | null>(null);
  const [savedConfirmed, setSavedConfirmed] = useState(false);

  // Review U4 pattern: the one-time password exists only in this component
  // state, so warn before the page goes away while it is still on screen.
  useEffect(() =>
    {
    if (revealed === null)
      {
      return;
      }
    // The beforeunload handler: the one-time password must not be lost silently.
    function guard(event: BeforeUnloadEvent)
      {
      event.preventDefault();
      event.returnValue = "";
      }
    window.addEventListener("beforeunload", guard);
    return () => window.removeEventListener("beforeunload", guard);
    }, [revealed]);

  // Loads the user and clears the profile drafts to the server's answer.
  async function load()
    {
    setLoadError(null);
    try
      {
      const next = await fetchUser(username);
      setUser(next);
      setEmailDraft(null);
      setVerifiedDraft(null);
      }
    catch (caught)
      {
      setUser(null);
      setLoadError(errorDetail(caught, "The user could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void load();
    void listUserKeys(username).then(setKeys).catch((caught) =>
      {
      setKeys(null);
      setKeysError(errorDetail(caught, "The keys could not be loaded."));
      });
    void loadSessions();
    }, [username]);

  // The parent's half of the Vehicles tab: the confirm for a disable and
  // the reload signal the paged list acts on.
  function askVehicleDisabled(id: string)
    {
    setConfirmVehicle(id);
    }

  // The confirmed disable: the merge patch, a notice, and a vehicles reload.
  async function disableVehicle(id: string)
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, { disabled: true }, undefined, "application/merge-patch+json");
      setConfirmVehicle(null);
      setNotice(`Vehicle ${id} disabled.`);
      setVehiclesRefresh((current) => current + 1);
      }
    catch (caught)
      {
      setActionError(errorDetail(caught, "The vehicle was not disabled."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The badge and the disable button belong in the page title row, which
  // Admin renders above the tabs. The page clears them when the user goes.
  useEffect(() =>
    {
    if (onHeader === undefined)
      {
      return;
      }
    if (user === null)
      {
      onHeader(null);
      return;
      }
    onHeader(
      {
      badge: (
        <>
          {user.admin ? <Badge variant="outline">admin</Badge> : null}
          <StatusBadge tone={user.disabled ? "error" : "ok"} icon={user.disabled ? <ShieldX /> : <ShieldCheck />}>
            {user.disabled ? "Disabled" : "Enabled"}
          </StatusBadge>
        </>
        ),
      actions: user.disabled ? (
        <Button type="button" disabled={busy} onClick={() => void patch({ disabled: false }, `User ${user.username} enabled.`)}>Enable user</Button>
        ) : (
        <Button type="button" variant="destructive" disabled={busy} onClick={() =>
          {
          setConfirmDisable(true);
          setActionError(null);
          }}>
          <ShieldOff />
          Disable user
        </Button>
        ),
      });
    return () => onHeader(null);
    }, [user, busy]);

  // Loads the sessions; a 404 from an older server marks them unavailable.
  async function loadSessions()
    {
    setSessionsState("loading");
    setSessionsError(null);
    try
      {
      setSessions(await listUserSessions(username));
      setSessionsState("ok");
      }
    catch (caught)
      {
      // A server without the decision-19 ops answers 404; the card says so
      // instead of pretending the account has no sessions.
      if (caught instanceof ApiError && (caught.status === 404 || caught.status === 501))
        {
        setSessionsState("unavailable");
        return;
        }
      setSessions(null);
      setSessionsState("error");
      setSessionsError(errorDetail(caught, "The sessions could not be loaded."));
      }
    }

  // Sends a merge patch, adopts the server's answer, and reports `done`.
  async function patch(patchBody: Row, done: string)
    {
    setBusy(true);
    setActionError(null);
    try
      {
      const next = await patchAdminUser(username, patchBody);
      setUser(
        {
        username: next.username,
        email: next.email,
        emailVerified: next.emailVerified,
        admin: next.admin,
        moderator: next.moderator,
        support: next.support,
        disabled: next.disabled,
        mustChange: next.mustChange,
        hasPassword: next.hasPassword,
        totpEnabled: next.totpEnabled,
        createdAt: next.createdAt,
        lastLoginAt: next.lastLoginAt,
        });
      setEmailDraft(null);
      setVerifiedDraft(null);
      setNotice(done);
      }
    catch (caught)
      {
      setActionError(errorDetail(caught, "The change was not saved."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Builds the merge patch from the changed profile fields and sends it.
  function saveProfile()
    {
    if (user === null)
      {
      return;
      }
    const patchBody: Row = {};
    const address = (emailDraft ?? user.email ?? "").trim();
    if (address !== (user.email ?? ""))
      {
      patchBody.email = address === "" ? null : address;
      }
    const verified = verifiedDraft ?? user.emailVerified;
    if (verified !== user.emailVerified)
      {
      patchBody.email_verified = verified;
      }
    if (Object.keys(patchBody).length === 0)
      {
      setActionError("No changes to save.");
      return;
      }
    void patch(patchBody, "Profile saved.");
    }

  // Validates and sends the new password as a merge patch.
  async function setPasswordFor(event: FormEvent)
    {
    event.preventDefault();
    if (password.length < 10)
      {
      setPasswordError("The password must be at least 10 characters.");
      return;
      }
    if (password !== confirmPassword)
      {
      setPasswordError("The passwords do not match.");
      return;
      }
    setBusy(true);
    setPasswordError(null);
    try
      {
      await patchAdminUser(username, { password });
      setPassword("");
      setConfirmPassword("");
      setNotice("Password set. The user signs in with the new password.");
      }
    catch (caught)
      {
      setPasswordError(errorDetail(caught, "The password was not set."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Deletes the user and returns to the users list.
  async function deleteNow()
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await rest("DELETE", `/api/v2/users/${encodeURIComponent(username)}`);
      setConfirmDelete(false);
      go({ name: "admin", section: "users" });
      }
    catch (caught)
      {
      setConfirmDelete(false);
      setActionError(errorDetail(caught, "The user was not deleted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Revokes the confirmed key and reloads the user's keys.
  async function revokeKey(keyId: string)
    {
    setBusy(true);
    setKeysError(null);
    try
      {
      await deleteUserKey(username, keyId);
      setConfirmRevoke(null);
      setKeys(await listUserKeys(username));
      }
    catch (caught)
      {
      setKeysError(errorDetail(caught, "The key was not revoked."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Signs the confirmed session out and reloads the list.
  async function revokeSession(id: string)
    {
    setBusy(true);
    setSessionsError(null);
    try
      {
      await rest("DELETE", `/api/v2/users/${encodeURIComponent(username)}/sessions/${encodeURIComponent(id)}`);
      setConfirmSession(null);
      setSessions(await listUserSessions(username));
      }
    catch (caught)
      {
      setSessionsError(errorDetail(caught, "The session was not signed out."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Clears the user's two-factor authentication and reloads the page data.
  async function resetTotp()
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await rest("DELETE", `/api/v2/users/${encodeURIComponent(username)}/totp`);
      setConfirmTotp(false);
      setNotice("Two-factor authentication cleared. The user sets it up again from their security page.");
      await load();
      }
    catch (caught)
      {
      setConfirmTotp(false);
      setActionError(errorDetail(caught, "Two-factor authentication was not cleared."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Registers the vehicle and, when the server generated one, reveals the password.
  async function registerVehicle(event: FormEvent)
    {
    event.preventDefault();
    const id = newVehicleId.trim();
    const idProblem = vehicleIdError(id);
    if (idProblem !== null)
      {
      setRegisterError(idProblem);
      return;
      }
    setBusy(true);
    setRegisterError(null);
    try
      {
      const body: { id: string; name?: string; username: string } = { id, username };
      if (newVehicleName.trim() !== "")
        {
        body.name = newVehicleName.trim();
        }
      const row = rowOf(await rest("POST", "/api/v2/vehicles", body));
      const passwordValue = vehiclePasswordOf(row);
      setVehiclesRefresh((current) => current + 1);
      if (passwordValue === null)
        {
        setRegistering(false);
        setNewVehicleId("");
        setNewVehicleName("");
        setNotice(`Vehicle ${id} registered for ${username}.`);
        return;
        }
      setSavedConfirmed(false);
      setRevealed({ vehicleId: id, password: passwordValue });
      }
    catch (caught)
      {
      setRegisterError(errorDetail(caught, "The vehicle was not registered."));
      }
    finally
      {
      setBusy(false);
      }
    }

  if (user === null)
    {
    return (
      <div className="flex flex-col gap-3">
        {loadError === null ? (
          <>
            <div className="flex flex-col gap-2" aria-hidden>
              <Skeleton className="h-8 w-64" />
              <Skeleton className="h-24 w-full" />
              <Skeleton className="h-24 w-full" />
            </div>
            <p role="status" className="sr-only">Loading user…</p>
          </>
          )
        : (
          <SectionCard title="User" icon={<UserRound />}>
            <EmptyState
            title="The user could not be loaded."
            hint={loadError}
            action=
              {
              <Button type="button" variant="outline" onClick={() => void load()}>Retry</Button>
              }
            />
          </SectionCard>
          )}
      </div>
      );
    }

  const emailValue = emailDraft ?? user.email ?? "";
  const verifiedValue = verifiedDraft ?? user.emailVerified;
  const profileDirty = emailValue.trim() !== (user.email ?? "") || verifiedValue !== user.emailVerified;

  const keyColumns: DataTableColumn<UserKeyRow>[] =
    [
    { key: "name", header: "Name", cell: (row) => <span data-key-name>{row.name}</span> },
    { key: "permissions", header: "Permissions", cell: (row) => row.permissions.join(", ") || <span className="text-muted-foreground">—</span> },
    { key: "created", header: "Created", cell: (row) => <RelativeTime withDate at={row.createdAt} empty="—" /> },
    { key: "last-used", header: "Last used", cell: (row) => <RelativeTime withDate at={row.lastUsedAt} empty="Never" /> },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (row) => (
      <Button
      type="button"
      size="sm"
      variant="outline"
      disabled={busy}
      onClick={() =>
        {
        setConfirmRevoke(row.id);
        setKeysError(null);
        }}
      >
      Revoke
      </Button>
      ),
    },
    ];

  const sessionColumns: DataTableColumn<UserSessionRow>[] =
    [
    { key: "kind", header: "Kind", cell: (row) => sessionKind(row.kind) },
    { key: "created", header: "Created", cell: (row) => <RelativeTime withDate at={row.createdAt} empty="—" /> },
    { key: "last-used", header: "Last used", cell: (row) => <RelativeTime withDate at={row.lastUsedAt} empty="Never" /> },
    { key: "address", header: "Address", cell: (row) => row.address === "" ? <span className="text-muted-foreground">—</span> : row.address },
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
        setConfirmSession(row);
        setSessionsError(null);
        }}
      >
      <LogOut />
      Sign out
      </Button>
      ),
    },
    ];

  return (
    <div className="flex flex-col gap-4">
      <span className="sr-only" data-user-name>{user.username}</span>
      {notice === null ? null : <p role="status" className="text-sm text-status-ok">{notice}</p>}
      {actionError === null ? null : <p role="alert" className="text-sm text-status-error">{actionError}</p>}
      <PageTabs value={tab} onValueChange={(next) => setTab(next as UserTab)} tabs={USER_TABS}>
      <TabsContent value="profile">
        <CardGrid>
        <SectionCard title="Profile" icon={<UserRound />}>
          <div className="flex flex-col gap-2">
            <Label htmlFor="user-email">Email</Label>
            <Input id="user-email" type="email" maxLength={254} value={emailValue} onChange={(event) => setEmailDraft(event.target.value)} className="w-full max-w-md" />
            <FactTable
              items=
                {[{
                label: "Email verified",
                value: (
                  <span className="flex justify-end">
                    <Switch
                      id="user-email-verified"
                      aria-label="Email verified"
                      checked={verifiedValue}
                      disabled={busy}
                      onCheckedChange={(value) => setVerifiedDraft(value === true)}
                    />
                  </span>
                  ),
                }]}
            />
            <Button type="button" className="self-start" disabled={busy || !profileDirty} onClick={saveProfile}>Save</Button>
          </div>
        </SectionCard>
        <SectionCard title="Access" icon={<ShieldCheck />}>
          <FactTable
            items=
              {[
              {
                label: "Administrator",
                value: (
                  <span className="flex justify-end">
                    <Switch
                      id="user-admin"
                      aria-label="Administrator"
                      checked={user.admin}
                      disabled={busy}
                      onCheckedChange={(checked) => void patch({ admin: checked }, checked ? `User ${user.username} is an administrator now.` : `User ${user.username} is no longer an administrator.`)}
                    />
                  </span>
                  ),
                },
              {
                label: "Must change password",
                value: (
                  <span className="flex justify-end">
                    <Switch
                      id="user-must-change"
                      aria-label="Must change password"
                      checked={user.mustChange}
                      disabled={busy}
                      onCheckedChange={(checked) => void patch({ must_change_password: checked }, checked ? `User ${user.username} must change the password at the next sign-in.` : `User ${user.username} signs in without a forced change.`)}
                    />
                  </span>
                  ),
                },
              {
                // SPEC §9.1, the forum moderator flag. Gives no vehicle
                // access; only the moderation rights of section 26.7.
                label: "Moderator",
                value: (
                  <span className="flex justify-end">
                    <Switch
                      id="user-moderator"
                      aria-label="Moderator"
                      checked={user.moderator}
                      disabled={busy}
                      onCheckedChange={(checked) => void patch({ moderator: checked }, checked ? `User ${user.username} is a moderator now.` : `User ${user.username} is no longer a moderator.`)}
                    />
                  </span>
                  ),
                },
              {
                // SPEC §9.1, the support engineer flag. Gives no vehicle
                // access; a support engineer reaches a customer's vehicle
                // only through a grant.
                label: "Support",
                value: (
                  <span className="flex justify-end">
                    <Switch
                      id="user-support"
                      aria-label="Support"
                      checked={user.support}
                      disabled={busy}
                      onCheckedChange={(checked) => void patch({ support: checked }, checked ? `User ${user.username} is on support now.` : `User ${user.username} is off support.`)}
                    />
                  </span>
                  ),
                },
              ]}
          />
        </SectionCard>
        <SectionCard title="Account facts" icon={<Lock />}>
          <FactTable
          items=
            {[
            { label: "Created", value: <RelativeTime withDate at={user.createdAt} empty="—" /> },
            { label: "Last sign-in", value: <RelativeTime withDate at={user.lastLoginAt} empty="Never" /> },
            { label: "Two-factor", value: user.totpEnabled ? "On" : "Off" },
            { label: "Has password", value: user.hasPassword ? "Yes" : "No" },
            // "Email verified" lives in the Profile tab's switch only; it
            // is not repeated here (round ui7, item 8).
            ]}
          />
        </SectionCard>
        <SectionCard title="Danger zone" icon={<Trash2 />} className="border-destructive/40 xl:col-span-2">
          <p className="text-sm text-muted-foreground">Deleting the user removes the account, its vehicles with their history, the API keys and all sign-in sessions. This cannot be undone.</p>
          <Button type="button" variant="destructive" className="self-start" disabled={busy} onClick={() => setConfirmDelete(true)}>Delete user</Button>
        </SectionCard>
      </CardGrid>
      </TabsContent>
      <TabsContent value="security">
        <div className="flex max-w-2xl flex-col gap-4">
        <SectionCard title="Set password" icon={<ShieldAlert />}>
          <form className="flex flex-col gap-2" onSubmit={(event) => void setPasswordFor(event)}>
            <Label htmlFor="user-password">New password</Label>
            <Input id="user-password" type="password" autoComplete="new-password" maxLength={1024} value={password} onChange={(event) => setPassword(event.target.value)} className="w-full max-w-md" />
            <Label htmlFor="user-password-confirm">Confirm password</Label>
            <Input id="user-password-confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} className="w-full max-w-md" />
            {confirmPassword !== "" && password !== confirmPassword ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
            <p className="text-sm text-muted-foreground">At least 10 characters. Setting a password revokes the user's sessions and keys; they sign in again with the new password.</p>
            {passwordError === null ? null : <p className="text-sm text-status-error">{passwordError}</p>}
            <Button type="submit" className="self-start" disabled={busy || password === "" || password !== confirmPassword}>Set password</Button>
          </form>
        </SectionCard>
        <SectionCard title="Two-factor authentication" icon={<BadgeCheck />}>
          <p className="text-sm text-muted-foreground">
          {user.totpEnabled
            ? "Two-factor authentication is on. If the authenticator is lost, clear it here; the user signs in with the password alone and sets it up again."
            : "Two-factor authentication is off."}
          </p>
          {user.totpEnabled ? (
            <Button type="button" variant="destructive" className="self-start" disabled={busy} onClick={() => setConfirmTotp(true)}>Reset two-factor</Button>
          ) : null}
        </SectionCard>
        </div>
      </TabsContent>
      <TabsContent value="vehicles">
        <UserVehicles
        username={username}
        refresh={vehiclesRefresh}
        busy={busy}
        onDisableAsk={askVehicleDisabled}
        onChanged={() => setVehiclesRefresh((current) => current + 1)}
        onRegister={() =>
          {
          setRegistering(true);
          setRegisterError(null);
          setRevealed(null);
          }}
        />
      </TabsContent>
      <TabsContent value="keys">
        <SectionCard title="API keys" icon={<KeyRound />}>
          {keys === null ? (
            keysError === null
              ? <p role="status" className="text-sm text-muted-foreground">Loading keys…</p>
              : <p className="text-sm text-status-error">{keysError}</p>
          ) : (
            <div className="overflow-x-auto rounded-md border">
              <DataTable
              columns={keyColumns}
              rows={keys}
              rowKey={(row) => row.id}
              empty="No API keys."
              />
            </div>
          )}
        </SectionCard>
      </TabsContent>
      <TabsContent value="sessions">
        <SectionCard title="Sign-in sessions" icon={<Lock />}>
          {sessionsState === "loading" ? (
            <p role="status" className="text-sm text-muted-foreground">Loading sessions…</p>
          ) : sessionsState === "unavailable" ? (
            <p className="text-sm text-muted-foreground">Sessions are not available on this server yet.</p>
          ) : sessionsState === "error" ? (
            <div className="flex flex-col gap-2">
              <p className="text-sm text-status-error">{sessionsError}</p>
              <Button type="button" variant="outline" className="self-start" onClick={() => void loadSessions()}>Retry</Button>
            </div>
          ) : (
            <div className="overflow-x-auto rounded-md border">
              <DataTable
              columns={sessionColumns}
              rows={sessions ?? []}
              rowKey={(row) => row.id}
              empty="No sign-in sessions."
              />
            </div>
          )}
        </SectionCard>
      </TabsContent>
    </PageTabs>
      <ConfirmDialog
      open={confirmDisable}
      title={`Disable ${user.username}?`}
      body="Disabling revokes the user's credentials and closes their live sessions. Enable the user to let them sign in again."
      confirmLabel="Confirm disable"
      destructive
      busy={busy}
      onConfirm={() =>
        {
        setConfirmDisable(false);
        void patch({ disabled: true }, `User ${user.username} disabled.`);
        }}
      onCancel={() => setConfirmDisable(false)}
      />
      <ConfirmDialog
      open={confirmDelete}
      title={`Delete ${user.username}?`}
      body="This removes the account, its vehicles with their history, the API keys and all sign-in sessions. This cannot be undone."
      confirmLabel="Delete user"
      destructive
      busy={busy}
      typeToConfirm={user.username}
      onConfirm={() => void deleteNow()}
      onCancel={() => setConfirmDelete(false)}
      />
      <ConfirmDialog
      open={confirmRevoke !== null}
      title="Revoke this key?"
      body="Apps and scripts using this key stop working at once."
      confirmLabel="Confirm revoke"
      destructive
      busy={busy}
      onConfirm={() => void revokeKey(confirmRevoke!)}
      onCancel={() => setConfirmRevoke(null)}
      />
      <ConfirmDialog
      open={confirmSession !== null}
      title="Sign out this session?"
      body="The session is revoked; its WebSockets close at once."
      confirmLabel="Confirm sign out"
      destructive
      busy={busy}
      onConfirm={() => void revokeSession(confirmSession!.id)}
      onCancel={() => setConfirmSession(null)}
      />
      <ConfirmDialog
      open={confirmTotp}
      title={`Reset two-factor for ${user.username}?`}
      body="The secret, any pending secret and all recovery codes are deleted. The user signs in with the password alone and sets it up again."
      confirmLabel="Reset two-factor"
      destructive
      busy={busy}
      onConfirm={() => void resetTotp()}
      onCancel={() => setConfirmTotp(false)}
      />
      <ConfirmDialog
      open={confirmVehicle !== null}
      title={confirmVehicle === null ? "" : `Disable ${confirmVehicle}?`}
      body="A disabled vehicle cannot log in on any interface. Its module is refused until the vehicle is enabled again."
      confirmLabel="Confirm disable"
      destructive
      busy={busy}
      onConfirm={() => void disableVehicle(confirmVehicle!)}
      onCancel={() => setConfirmVehicle(null)}
      />
      <Dialog
      open={registering}
      onOpenChange={(next) =>
        {
        if (!next)
          {
          setRegistering(false);
          setRevealed(null);
          setRegisterError(null);
          }
        }}
      >
        <DialogContent>
          {revealed === null ? (
            <>
              <DialogHeader>
                <DialogTitle>Register vehicle for {username}</DialogTitle>
                <DialogDescription>The password is generated by the server and shown once here.</DialogDescription>
              </DialogHeader>
              <form className="flex flex-col gap-2" onSubmit={(event) => void registerVehicle(event)}>
                <Label htmlFor="register-vehicle-id">Vehicle ID</Label>
                <Input id="register-vehicle-id" maxLength={32} value={newVehicleId} onChange={(event) => setNewVehicleId(event.target.value)} />
                <Label htmlFor="register-vehicle-name">Name</Label>
                <Input id="register-vehicle-name" maxLength={64} value={newVehicleName} onChange={(event) => setNewVehicleName(event.target.value)} />
                {registerError === null ? null : <p className="text-sm text-status-error">{registerError}</p>}
                <div className="flex gap-2">
                  <Button type="submit" disabled={busy}>Register vehicle</Button>
                  <Button type="button" variant="outline" disabled={busy} onClick={() => setRegistering(false)}>Cancel</Button>
                </div>
              </form>
            </>
          ) : (
            <>
              <DialogHeader>
                <DialogTitle>The module password for {revealed.vehicleId}</DialogTitle>
                <DialogDescription>The module password for {revealed.vehicleId}. Enter it in the module's server settings. You can see it again later under Settings → Module password.</DialogDescription>
              </DialogHeader>
              <div className="flex flex-wrap items-center gap-2" data-vehicle-password-panel>
                <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-vehicle-password-value>{revealed.password}</code>
                <CopyButton value={revealed.password} label="password" />
              </div>
              <div className="flex flex-col gap-2">
                <div className="flex items-center gap-2">
                  <Checkbox checked={savedConfirmed} onCheckedChange={(value) => setSavedConfirmed(value === true)} aria-labelledby="register-vehicle-saved-label" />
                  <Label id="register-vehicle-saved-label">I have copied and saved this password.</Label>
                </div>
                <Button
                type="button"
                className="self-start"
                disabled={!savedConfirmed}
                onClick={() =>
                  {
                  setRevealed(null);
                  setRegistering(false);
                  setNewVehicleId("");
                  setNewVehicleName("");
                  setNotice("Vehicle registered.");
                  }}
                >
                I saved it
                </Button>
              </div>
            </>
          )}
        </DialogContent>
      </Dialog>
    </div>
    );
  }
