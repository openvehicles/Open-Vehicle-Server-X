// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 admin screens, Users section (round ui8). The list is
// `users.list`, one server page at a time: the page number, the search,
// the filter chip and the sorted column live in the URL query
// (`?page=3&q=…&filter=…&sort=…&order=…`), so Back works and a view can
// be shared. The search and the filter run on the server (`q`,
// `filter`); the vehicle ids and names of the owners match server-side
// too. Disabling a user is `user.update` merge patch — it revokes the
// user's credentials and closes their live sessions.

import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { AlertTriangle, BadgeCheck, KeyRound, ShieldOff, ShieldCheck, UserRoundPlus, UsersRound } from "lucide-react";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Switch } from "@/components/ui/switch";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Badge } from "@/components/ui/badge";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EmptyState } from "@/components/empty-state";
import { EntityLink } from "@/components/entity-link";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { RelativeTime } from "@/components/relative-time";
import { Toolbar } from "@/components/toolbar";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { cn } from "cn";
import { errorDetail, rest, type Row } from "../rpc";
import { useUrlSearch } from "../lib/url-query";
import { href, navClick } from "../router";
import { useSession } from "../session";
import { listUsers, userOf, defaultOrderFor, ORDERS, USER_FILTERS, USER_SORTS } from "./api";
import type { AdminUserRow, SortOrder, UserFilter, UserSort } from "./api";
import { ListPager, readOneOf, readPositiveInt, usePageSize, writeParams } from "./admin-list";
import { usernameError } from "./names";
import type { ApiKeyRow } from "../session";

// One row of the contract's `user.keys.list`, as the page sees it.
type UserKeyRow = ApiKeyRow;

export type AdminUserList =
  {
  users: AdminUserRow[];
  // The contract's `total`: the rows that match over all pages, null
  // when the server does not send it yet.
  total: number | null;
  };

// A small server-side search for the owner suggestion boxes (the vehicle
// settings tab, the owner dialog): one short page, no paging of the
// answer.
export async function listAdminUsers(q?: string): Promise<AdminUserList>
  {
  return listUsers({ q: q === undefined || q === "" ? undefined : q, limit: 8 });
  }

// Creates the account (`POST /api/v2/users`) and maps the answer.
export async function createUser(body:
  {
  username: string;
  email?: string;
  password: string;
  admin?: boolean;
  must_change_password?: boolean;
  }): Promise<AdminUserRow>
  {
  const created = await rest("POST", "/api/v2/users", body);
  const user = userOf(created);
  if (user === null)
    {
    throw new Error("The server did not return the created user.");
    }
  return user;
  }

// user.update is an RFC 7396 merge patch; the server requires the
// merge-patch content type on every PATCH.
export async function patchAdminUser(username: string, patch: Row): Promise<AdminUserRow>
  {
  const row = await rest("PATCH", `/api/v2/users/${encodeURIComponent(username)}`, patch, undefined, "application/merge-patch+json");
  const user = userOf(row);
  if (user === null)
    {
    throw new Error("The server did not return the updated user.");
    }
  return user;
  }

// Enables or disables a user with the disabled merge patch.
export async function setUserDisabled(username: string, disabled: boolean): Promise<void>
  {
  await patchAdminUser(username, { disabled });
  }

// Fetches all of the user's API keys, following the contract's cursor paging.
export async function listUserKeys(username: string): Promise<UserKeyRow[]>
  {
  const out: UserKeyRow[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "" : `&cursor=${encodeURIComponent(cursor)}`;
    const row = (await rest("GET", `/api/v2/users/${encodeURIComponent(username)}/keys?limit=1000${suffix}`)) as Row;
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof (item as Row).id === "string")
          {
          const key = item as Row;
          out.push({
            id: key.id as string,
            name: typeof key.name === "string" ? key.name : "",
            permissions: Array.isArray(key.permissions)
              ? key.permissions.filter((entry): entry is string => typeof entry === "string")
              : [],
            format: typeof key.format === "string" ? key.format : "modern",
            createdAt: typeof key.created_at === "string" ? key.created_at : "",
            lastUsedAt: typeof key.last_used_at === "string" ? key.last_used_at : null,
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

// Revokes one API key (`user.keys.delete`).
export async function deleteUserKey(username: string, keyId: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/users/${encodeURIComponent(username)}/keys/${encodeURIComponent(keyId)}`);
  }

export type UserChip = "all" | UserFilter;

const CHIPS: { key: UserChip; label: string }[] =
  [
  { key: "all", label: "All" },
  { key: "admin", label: "Admins" },
  { key: "disabled", label: "Disabled" },
  { key: "no_email", label: "No email" },
  ];

// The Admin > Users tab: the paged, searchable list and its create, disable and keys dialogs.
export function AdminUsers({ onTotal }: { onTotal?: (total: number | null) => void })
  {
  const { go } = useSession();
  // The list state lives in the URL query; useUrlSearch re-reads it on
  // Back and on the router's own navigation.
  const search = useUrlSearch();
  const query = search.get("q") ?? "";
  const page = readPositiveInt(search, "page") ?? 1;
  const filter = readOneOf(search, "filter", USER_FILTERS);
  const sort = readOneOf(search, "sort", USER_SORTS) ?? "username";
  const order = readOneOf(search, "order", ORDERS) ?? defaultOrderFor(sort);

  const [users, setUsers] = useState<AdminUserRow[] | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [adding, setAdding] = useState(false);
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [asAdmin, setAsAdmin] = useState(false);
  const [mustChange, setMustChange] = useState(true);
  const [createError, setCreateError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The disable confirm (it revokes credentials and closes live sessions)
  // and the key revocation confirm; the keys of one user expand below the
  // table.
  const [confirmDisable, setConfirmDisable] = useState<AdminUserRow | null>(null);
  const [confirmRevoke, setConfirmRevoke] = useState<UserKeyRow | null>(null);
  const [keysFor, setKeysFor] = useState<string | null>(null);
  const [keys, setKeys] = useState<UserKeyRow[] | null>(null);
  const [keysError, setKeysError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const tableRef = useRef<HTMLDivElement | null>(null);
  const pageRef = useRef(page);
  pageRef.current = page;
  // A resize that changes the page size keeps the row at the top of the
  // page visible: its offset decides the page the URL jumps to.
  const onLimitChange = useCallback((next: number, previous: number) =>
    {
    const offset = (pageRef.current - 1) * previous;
    const nextPage = Math.floor(offset / next) + 1;
    if (nextPage !== pageRef.current)
      {
      writeParams((params) => params.set("page", String(nextPage)));
      }
    }, []);
  const pageSize = usePageSize(tableRef, users !== null, onLimitChange);

  // One page from the server. A change of the query, the page, the
  // filter, the sort or the page size refetches; the rows of the last
  // answer stay on screen (dimmed) until the new page arrives.
  const asked = useRef(0);
  useEffect(() =>
    {
    const seq = asked.current + 1;
    asked.current = seq;
    setLoading(true);
    setLoadError(null);
    listUsers(
      {
      q: query === "" ? undefined : query,
      filter: filter ?? undefined,
      sort,
      order,
      offset: (page - 1) * pageSize,
      limit: pageSize,
      })
      .then((result) =>
        {
        if (asked.current !== seq)
          {
          return;
          }
        setUsers(result.users);
        setTotal(result.total);
        setLoading(false);
        onTotal?.(result.total);
        })
      .catch((caught) =>
        {
        if (asked.current !== seq)
          {
          return;
          }
        setLoadError(errorDetail(caught, "The users could not be loaded."));
        setLoading(false);
        });
    }, [query, page, filter, sort, order, pageSize, refresh, onTotal]);

  // Writes the search to the URL query and returns to page 1.
  function onQuery(next: string)
    {
    writeParams((params) =>
      {
      if (next === "")
        {
        params.delete("q");
        }
      else
        {
        params.set("q", next);
        }
      params.delete("page");
      });
    }

  // Writes the filter chip to the URL query and returns to page 1.
  function onFilter(next: UserChip)
    {
    writeParams((params) =>
      {
      if (next === "all")
        {
        params.delete("filter");
        }
      else
        {
        params.set("filter", next);
        }
      params.delete("page");
      });
    }

  // Writes the sorted column and direction to the URL query and returns to page 1.
  function onSort(key: string)
    {
    const nextSort = key as UserSort;
    const nextOrder: SortOrder = nextSort === sort ? (order === "asc" ? "desc" : "asc") : defaultOrderFor(nextSort);
    writeParams((params) =>
      {
      params.set("sort", nextSort);
      params.set("order", nextOrder);
      params.delete("page");
      });
    }

  // Writes the page number to the URL query; page 1 stays out of it.
  function onPage(next: number)
    {
    writeParams((params) =>
      {
      if (next <= 1)
        {
        params.delete("page");
        }
      else
        {
        params.set("page", String(next));
        }
      });
    }

  // Validates the dialog, creates the user, and refreshes the list.
  async function create(event: FormEvent)
    {
    event.preventDefault();
    const name = username.trim();
    const nameProblem = usernameError(name);
    if (nameProblem !== null)
      {
      setCreateError(nameProblem);
      return;
      }
    // SPEC §9.1 rules the server enforces; the same checks the register
    // page runs client-side.
    if (password.length < 10)
      {
      setCreateError("The password must be at least 10 characters.");
      return;
      }
    if (password.toLowerCase() === name.toLowerCase())
      {
      setCreateError("The password must not be the same as the username.");
      return;
      }
    if (password !== confirmPassword)
      {
      setCreateError("The passwords do not match.");
      return;
      }
    setBusy(true);
    setCreateError(null);
    setActionError(null);
    try
      {
      const body: { username: string; email?: string; password: string; admin?: boolean; must_change_password?: boolean } = { username: name, password };
      if (email.trim() !== "")
        {
        body.email = email.trim();
        }
      if (asAdmin)
        {
        body.admin = true;
        }
      // The contract defaults this to false, so only the on state is sent.
      if (mustChange)
        {
        body.must_change_password = true;
        }
      await createUser(body);
      setAdding(false);
      setUsername("");
      setEmail("");
      setPassword("");
      setConfirmPassword("");
      setAsAdmin(false);
      setMustChange(true);
      setNotice(`User ${name} created.`);
      setRefresh((current) => current + 1);
      }
    catch (caught)
      {
      setCreateError(errorDetail(caught, "The user was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Applies the confirmed enable or disable and refreshes the list.
  async function setDisabled(row: AdminUserRow, disabled: boolean)
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await setUserDisabled(row.username, disabled);
      setConfirmDisable(null);
      setNotice(disabled ? `User ${row.username} disabled.` : `User ${row.username} enabled.`);
      setRefresh((current) => current + 1);
      }
    catch (caught)
      {
      setActionError(errorDetail(caught, disabled ? "The user was not disabled." : "The user was not enabled."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Opens or closes the user's keys card and loads its list.
  async function openKeys(row: AdminUserRow)
    {
    if (keysFor === row.username)
      {
      setKeysFor(null);
      return;
      }
    setKeysFor(row.username);
    setConfirmRevoke(null);
    setKeysError(null);
    setKeys(null);
    try
      {
      setKeys(await listUserKeys(row.username));
      }
    catch (caught)
      {
      setKeys(null);
      setKeysError(errorDetail(caught, "The keys could not be loaded."));
      }
    }

  // Revokes the confirmed key and reloads the user's keys.
  async function revokeKey(username: string, key: UserKeyRow)
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await deleteUserKey(username, key.id);
      setConfirmRevoke(null);
      setNotice(`Key ${key.name} revoked.`);
      setKeys(await listUserKeys(username));
      }
    catch (caught)
      {
      setActionError(errorDetail(caught, "The key was not revoked."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const columns: DataTableColumn<AdminUserRow>[] =
    [
    {
    key: "username",
    header: "Username",
    sortable: true,
    cell: (row) => <EntityLink kind="user" id={row.username} />,
    },
    {
    key: "email",
    header: "Email",
    sortable: true,
    // The long addresses of a big install must not push the last column
    // off the screen (round ui6, item 12): the cell truncates with the
    // full address in its tooltip.
    cell: (row) => row.email === null
      ? <span className="text-muted-foreground">—</span>
      : (
        <span className="flex max-w-[16rem] items-center gap-1" data-user-email title={row.email}>
          <span className="truncate">{row.email}</span>
          {row.emailVerified ? <BadgeCheck aria-label="Email verified" className="size-3.5 shrink-0 text-status-ok" /> : null}
        </span>
        ),
    },
    {
    key: "role",
    header: "Role",
    className: "w-28",
    // The flags are read-only here; the detail page edits them.
    cell: (row) =>
      {
      const chips: string[] = [];
      if (row.admin)
        {
        chips.push("admin");
        }
      if (row.moderator)
        {
        chips.push("moderator");
        }
      if (row.support)
        {
        chips.push("support");
        }
      return chips.length === 0
        ? <span className="text-muted-foreground">—</span>
        : (
          <span className="flex flex-wrap justify-start gap-1" data-user-role-chips>
            {chips.map((chip) => <Badge key={chip} variant="outline">{chip}</Badge>)}
          </span>
          );
      },
    },
    {
    key: "state",
    header: "State",
    className: "w-24",
    cell: (row) => <StatusBadge tone={row.disabled ? "error" : "ok"}>{row.disabled ? "Disabled" : "Enabled"}</StatusBadge>,
    },
    {
    key: "vehicles",
    header: "Vehicles",
    className: "w-20",
    align: "right",
    // Owner, 2026-12-20: the count links to the vehicle list searched by
    // the username (the vehicle search matches the owner).
    cell: (row) => row.vehicleCount === 0
      ? <span className="text-muted-foreground" data-user-vehicles>0</span>
      : (
        <a
        href={href({ name: "admin", section: "vehicles", q: row.username })}
        onClick={navClick(go, { name: "admin", section: "vehicles", q: row.username })}
        className="tabular-nums text-link hover:underline"
        data-user-vehicles
        >
          {row.vehicleCount}
        </a>
        ),
    },
    {
    key: "twofa",
    header: "2FA",
    className: "w-14",
    cell: (row) => row.totpEnabled ? "On" : <span className="text-muted-foreground">Off</span>,
    },
    {
    key: "created",
    header: "Created",
    sortable: true,
    cell: (row) => <RelativeTime withDate at={row.createdAt} empty="—" />,
    },
    {
    key: "last_login",
    header: "Last sign-in",
    sortable: true,
    cell: (row) => <RelativeTime withDate at={row.lastLoginAt} empty="Never" />,
    },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (row) => (
      <span className="flex justify-end gap-1">
        <Button
        type="button"
        size="sm"
        variant="outline"
        className={row.disabled ? undefined : "text-destructive"}
        disabled={busy}
        onClick={() =>
          {
          if (row.disabled)
            {
            void setDisabled(row, false);
            return;
            }
          setConfirmDisable(row);
          setActionError(null);
          }}
        >
        {row.disabled ? <ShieldCheck /> : <ShieldOff />}
        {row.disabled ? "Enable" : "Disable"}
        </Button>
        <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => void openKeys(row)}>
        <KeyRound aria-hidden />
        Keys
        </Button>
      </span>
      ),
    },
    ];

  // A page arriving over a page already on screen dims it, so the table
  // never flashes empty.
  const dim = loading && users !== null;
  const showing = users !== null && total !== null && loadError === null;

  return (
    <div className="flex flex-col gap-3">
      <Toolbar
        search=
          {{
          value: query,
          onChange: onQuery,
          placeholder: "Search…",
          label: "Search users",
          title: "Searches the username, email and vehicle",
          debounceMs: 300,
          }}
        chips={CHIPS.map((item) => ({ key: item.key, label: item.label, pressed: (filter ?? "all") === item.key, onClick: () => onFilter(item.key) }))}
        actions=
          {(
            <Button
              type="button"
              onClick={() =>
                {
                setAdding(true);
                setCreateError(null);
                }}
            >
              <UserRoundPlus aria-hidden />
              New user
            </Button>
          )}
      />
      {notice === null ? null : <p role="status" className="text-sm text-status-ok">{notice}</p>}
      {actionError === null ? null : <p role="alert" className="text-sm text-status-error">{actionError}</p>}
      {loadError === null ? null : (
        <Alert variant="destructive">
          <AlertTriangle aria-hidden />
          <AlertTitle>The users could not be loaded.</AlertTitle>
          <AlertDescription>{loadError}</AlertDescription>
          <AlertAction>
            <Button type="button" size="sm" variant="outline" onClick={() => setRefresh((current) => current + 1)}>Retry</Button>
          </AlertAction>
        </Alert>
        )}
      {users === null && loadError === null ? (
        <SectionCard title="Users" icon={<UsersRound />}>
          <div className="flex flex-col gap-2" aria-hidden>
            {[0, 1, 2, 3].map((row) => <Skeleton key={row} className="h-8 w-full" />)}
          </div>
          <p role="status" className="sr-only">Loading users…</p>
        </SectionCard>
        ) : null}
      {users !== null && users.length === 0 ? (
        <SectionCard title="Users" icon={<UsersRound />}>
          <EmptyState
          icon={<UsersRound />}
          title={(total === null || total === 0) && query === "" && filter === null ? "No users yet." : "No users match."}
          hint={(total === null || total === 0) && query === "" && filter === null ? "Create the first account with New user." : "Try fewer words, or clear the filter chips."}
          />
        </SectionCard>
        ) : null}
      {users !== null && users.length > 0 ? (
        <>
          {/* The table fits at desktop widths (round ui6, item 12); the
              horizontal scroll is for narrow screens only. */}
          <div ref={tableRef} aria-busy={dim} className={cn("rounded-md border max-[899px]:overflow-x-auto", dim && "pointer-events-none opacity-50")}>
            <DataTable
            columns={columns}
            rows={users}
            rowKey={(row) => row.username}
            empty="No users match."
            sort={{ key: sort, dir: order }}
            onSortChange={onSort}
            />
          </div>
          {showing ? (
            <ListPager
            offset={(page - 1) * pageSize}
            shown={users.length}
            total={total}
            page={page}
            pageSize={pageSize}
            onPage={onPage}
            />
            ) : null}
          {keysFor === null ? null : (
            <SectionCard title={`API keys — ${keysFor}`} icon={<KeyRound />}>
              {keys === null ? (
              keysError === null
                ? <p role="status" className="text-sm text-muted-foreground">Loading keys…</p>
                : <p className="text-sm text-status-error">{keysError}</p>
              ) : keys.length === 0 ? (
                <p className="text-sm text-muted-foreground">No API keys.</p>
              ) : (
                <ul className="flex flex-col gap-2">
                  {keys.map((key) => (
                    <li key={key.id} className="flex flex-wrap items-center gap-2 rounded-md border px-3 py-2" data-key-row={key.id}>
                      <div className="flex min-w-0 flex-col">
                        <span className="truncate text-sm font-medium">{key.name}</span>
                        <span className="truncate text-xs text-muted-foreground">
                          {key.permissions.join(", ")} · Created {key.createdAt === "" ? "—" : key.createdAt} · Last used {key.lastUsedAt === null ? "Never" : key.lastUsedAt}
                        </span>
                      </div>
                      <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="shrink-0"
                      disabled={busy}
                      onClick={() =>
                        {
                        setConfirmRevoke(key);
                        setActionError(null);
                        }}
                      >
                      Revoke
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </SectionCard>
          )}
        </>
        ) : null}
      <ConfirmDialog
      open={confirmDisable !== null}
      title={confirmDisable === null ? "" : `Disable ${confirmDisable.username}?`}
      body="Disabling revokes the user's credentials and closes their live sessions. Enable the user to let them sign in again."
      confirmLabel="Confirm disable"
      destructive
      busy={busy}
      onConfirm={() => void setDisabled(confirmDisable!, true)}
      onCancel={() =>
        {
        setConfirmDisable(null);
        setActionError(null);
        }}
      />
      <ConfirmDialog
      open={confirmRevoke !== null}
      title={confirmRevoke === null ? "" : `Revoke ${confirmRevoke.name}?`}
      body="Apps and scripts using this key stop working at once."
      confirmLabel="Confirm revoke"
      destructive
      busy={busy}
      onConfirm={() => void revokeKey(keysFor ?? "", confirmRevoke!)}
      onCancel={() =>
        {
        setConfirmRevoke(null);
        setActionError(null);
        }}
      />
      <Dialog
      open={adding}
      onOpenChange={(next) =>
        {
        if (!next)
          {
          setAdding(false);
          setCreateError(null);
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New user</DialogTitle>
            <DialogDescription>Creates the account on this server.</DialogDescription>
          </DialogHeader>
          <form className="flex flex-col gap-2" onSubmit={(event) => void create(event)}>
            <Label htmlFor="admin-user-username">Username</Label>
            <Input id="admin-user-username" maxLength={60} value={username} onChange={(event) => setUsername(event.target.value)} />
            <Label htmlFor="admin-user-email">Email</Label>
            <Input id="admin-user-email" type="email" maxLength={254} value={email} onChange={(event) => setEmail(event.target.value)} />
            <Label htmlFor="admin-user-password">Password</Label>
            <Input id="admin-user-password" type="password" autoComplete="new-password" maxLength={1024} value={password} onChange={(event) => setPassword(event.target.value)} className="w-full max-w-md" />
            <p className="text-sm text-muted-foreground">At least 10 characters, and not the same as the username.</p>
            <Label htmlFor="admin-user-password-confirm">Confirm password</Label>
            <Input id="admin-user-password-confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} className="w-full max-w-md" />
            {confirmPassword !== "" && password !== confirmPassword ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
            <div className="flex items-center gap-2">
              <Switch
              id="admin-user-must-change"
              checked={mustChange}
              onCheckedChange={(value) => setMustChange(value === true)}
              />
              <Label htmlFor="admin-user-must-change">Must change password at first sign-in</Label>
            </div>
            <div className="flex items-center gap-2">
              <Checkbox
              id="admin-user-admin"
              checked={asAdmin}
              onCheckedChange={(value) => setAsAdmin(value === true)}
              aria-labelledby="admin-user-admin-label"
              />
              <Label id="admin-user-admin-label" htmlFor="admin-user-admin">Administrator</Label>
            </div>
            {createError === null ? null : <p className="text-sm text-status-error">{createError}</p>}
            <div className="flex gap-2">
              <Button type="submit" disabled={busy || password === "" || password !== confirmPassword}>Create user</Button>
              <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() =>
                {
                setAdding(false);
                setUsername("");
                setEmail("");
                setPassword("");
                setConfirmPassword("");
                setAsAdmin(false);
                setMustChange(true);
                setCreateError(null);
                }}
              >
              Cancel
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
    );
  }
