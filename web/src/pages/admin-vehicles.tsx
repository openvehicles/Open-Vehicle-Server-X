// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 admin screens, Vehicles section, and §25 decision 17. The list
// is `admin.vehicles.list`, one server page at a time (round ui8): the
// page number, the search, the status chip and the sorted column live in
// the URL query (`?page=3&q=…&status=…&sort=…&order=…`). The search
// matches the vehicle id, its name, `phone`, and the owner's username and
// email on the server. The add-vehicle flow is `vehicles.create` with the
// optional `password` member — chosen by the admin, or left empty for the
// server to generate; the create answer carries the password once, as
// `vehicle_password`. The owner change and the disable switch are
// `vehicle.update` merge patches.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { FormEvent } from "react";
import { AlertTriangle, CarFront, CirclePlus, ExternalLink, UserRoundPen } from "lucide-react";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EmptyState } from "@/components/empty-state";
import { EntityLink } from "@/components/entity-link";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { CopyButton } from "@/components/copy-button";
import { RelativeTime } from "@/components/relative-time";
import { Toolbar } from "@/components/toolbar";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { cn } from "cn";
import { ApiError, errorDetail, rest, type Json, type Row } from "../rpc";
import { useUrlSearch } from "../lib/url-query";
import { listVehicles, vehicleOf, defaultOrderFor, ORDERS, VEHICLE_SORTS, VEHICLE_STATUSES } from "./api";
import type { AdminVehicleRow, SortOrder, VehicleSort, VehicleStatus } from "./api";
import { ListPager, readOneOf, readPositiveInt, usePageSize, writeParams } from "./admin-list";
import type { Place } from "../router";
import { usernameError, vehicleIdError } from "./names";
import { listAdminUsers } from "./admin-users";
import { vehiclePasswordError, vehiclePasswordOf } from "./vehicle-password";
import { lastSeenAt, readUplink } from "./uplink";

// Maps the create answer's vehicle, or throws when it is not one.
function vehicleOfCreated(row: Json): AdminVehicleRow
  {
  const vehicle = vehicleOf(row as Row);
  if (vehicle === null)
    {
    throw new Error("The server did not return the created vehicle.");
    }
  return vehicle;
  }

// The create answer is the contract's `VehicleCreated`: the vehicle plus
// `vehicle_password`, shown once.
export async function createVehicle(body:
  {
  id: string;
  name?: string;
  username?: string;
  password?: string;
  }): Promise<{ vehicle: AdminVehicleRow; password: string | null }>
  {
  const row = await rest("POST", "/api/v2/vehicles", body);
  return { vehicle: vehicleOfCreated(row), password: vehiclePasswordOf(row) };
  }

// vehicle.update is a merge patch; it changes the owner or the disabled
// flag.
export async function patchAdminVehicle(id: string, patch: Row): Promise<void>
  {
  await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, patch, undefined, "application/merge-patch+json");
  }

export type VehicleChip = "all" | VehicleStatus;

const CHIPS: { key: VehicleChip; label: string }[] =
  [
  { key: "all", label: "All" },
  { key: "online", label: "Online" },
  { key: "offline", label: "Offline" },
  { key: "disabled", label: "Disabled" },
  ];

// The uplink kind as the Via column shows it.
function kindLabel(kind: string): string
  {
  if (kind === "mqtt")
    {
    return "MQTT";
    }
  if (kind === "mp")
    {
    return "MP";
    }
  return "—";
  }

// The Admin > Vehicles tab: the paged, searchable list and its add, owner and disable flows.
export function AdminVehicles({ go, onTotal }: { go: (place: Place) => void; onTotal?: (total: number | null) => void })
  {
  // The list state lives in the URL query; useUrlSearch re-reads it on
  // Back and on the router's own navigation.
  const search = useUrlSearch();
  const query = search.get("q") ?? "";
  const page = readPositiveInt(search, "page") ?? 1;
  const status = readOneOf(search, "status", VEHICLE_STATUSES);
  const sort = readOneOf(search, "sort", VEHICLE_SORTS) ?? "id";
  const order = readOneOf(search, "order", ORDERS) ?? defaultOrderFor(sort);

  const [vehicles, setVehicles] = useState<AdminVehicleRow[] | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [adding, setAdding] = useState(false);
  const [vehicleId, setVehicleId] = useState("");
  const [name, setName] = useState("");
  const [owner, setOwner] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [createError, setCreateError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  // The created password exists only in this component state, shown once.
  const [revealed, setRevealed] = useState<{ vehicleId: string; password: string } | null>(null);
  const [savedConfirmed, setSavedConfirmed] = useState(false);
  const [ownerFor, setOwnerFor] = useState<AdminVehicleRow | null>(null);
  const [ownerName, setOwnerName] = useState("");
  const [ownerConfirm, setOwnerConfirm] = useState(false);
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [ownerError, setOwnerError] = useState<string | null>(null);
  // Disabling asks first; enabling is immediate.
  const [confirmDisable, setConfirmDisable] = useState<AdminVehicleRow | null>(null);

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
  const pageSize = usePageSize(tableRef, vehicles !== null, onLimitChange);

  // One page from the server. A change of the query, the page, the
  // status, the sort or the page size refetches; the rows of the last
  // answer stay on screen (dimmed) until the new page arrives.
  const asked = useRef(0);
  useEffect(() =>
    {
    const seq = asked.current + 1;
    asked.current = seq;
    setLoading(true);
    setLoadError(null);
    listVehicles(
      {
      q: query === "" ? undefined : query,
      status: status ?? undefined,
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
        setVehicles(result.vehicles);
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
        setLoadError(errorDetail(caught, "The vehicles could not be loaded."));
        setLoading(false);
        });
    }, [query, page, status, sort, order, pageSize, refresh, onTotal]);

  // Review U4 pattern: the password exists only in this component state, so
  // warn before the page goes away while it is still on screen.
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

  const uplinks = useMemo(() =>
    {
    const map = new Map<string, ReturnType<typeof readUplink>>();
    for (const vehicle of vehicles ?? [])
      {
      map.set(vehicle.id, readUplink(vehicle.connection));
      }
    return map;
    }, [vehicles]);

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

  // Writes the status chip to the URL query and returns to page 1.
  function onStatus(next: VehicleChip)
    {
    writeParams((params) =>
      {
      if (next === "all")
        {
        params.delete("status");
        }
      else
        {
        params.set("status", next);
        }
      params.delete("page");
      });
    }

  // Writes the sorted column and direction to the URL query and returns to page 1.
  function onSort(key: string)
    {
    const nextSort = key as VehicleSort;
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

  // Validates the dialog, creates the vehicle, and shows its password once.
  async function create(event: FormEvent)
    {
    event.preventDefault();
    const id = vehicleId.trim();
    const idProblem = vehicleIdError(id);
    if (idProblem !== null)
      {
      setCreateError(idProblem);
      return;
      }
    const chosen = password;
    const passwordProblem = vehiclePasswordError(chosen);
    if (passwordProblem !== null)
      {
      setCreateError(passwordProblem);
      return;
      }
    if (chosen !== "" && chosen !== confirmPassword)
      {
      setCreateError("The passwords do not match.");
      return;
      }
    setBusy(true);
    setCreateError(null);
    setNotice(null);
    try
      {
      // VehicleCreate takes id, and the optional name, owner and password;
      // a blank member is omitted, not sent as an empty string. The answer
      // carries the password once, whoever the owner is.
      const body: { id: string; name?: string; username?: string; password?: string } = { id };
      if (name.trim() !== "")
        {
        body.name = name.trim();
        }
      if (owner.trim() !== "")
        {
        body.username = owner.trim();
        }
      if (chosen !== "")
        {
        body.password = chosen;
        }
      const created = await createVehicle(body);
      setAdding(false);
      setVehicleId("");
      setName("");
      setOwner("");
      setPassword("");
      setNotice(`Vehicle ${id} created.`);
      setRefresh((current) => current + 1);
      if (created.password === null)
        {
        setCreateError("The server did not return the vehicle password.");
        return;
        }
      setSavedConfirmed(false);
      setRevealed({ vehicleId: id, password: created.password });
      }
    catch (caught)
      {
      setCreateError(errorDetail(caught, "The vehicle was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Dismisses the one-time password panel and refreshes the list.
  async function finishSaving()
    {
    setRevealed(null);
    setSavedConfirmed(false);
    setRefresh((current) => current + 1);
    }

  // Applies the confirmed owner change and refreshes the list.
  async function saveOwner()
    {
    if (ownerFor === null)
      {
      return;
      }
    const username = ownerName.trim();
    if (username === "" || username === ownerFor.username)
      {
      setOwnerFor(null);
      setOwnerConfirm(false);
      return;
      }
    const nameProblem = usernameError(username);
    if (nameProblem !== null)
      {
      setOwnerError(nameProblem);
      return;
      }
    setBusy(true);
    setOwnerError(null);
    try
      {
      await patchAdminVehicle(ownerFor.id, { username });
      setNotice(`Vehicle ${ownerFor.id} now belongs to ${username}.`);
      setOwnerFor(null);
      setOwnerConfirm(false);
      setSuggestions([]);
      setRefresh((current) => current + 1);
      }
    catch (caught)
      {
      // The contract's refusal for the demo car's reserved owner.
      setOwnerError(caught instanceof ApiError && caught.code === "owner_reserved" ? "That user cannot own vehicles." : errorDetail(caught, "The owner could not be changed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Typing offers the matching usernames (`users.list` with `q` on the
  // server). The query the effect last sent, so an answer for an earlier
  // query is dropped.
  const askedOwner = useRef("");
  const typedOwner = ownerName.trim();
  useEffect(() =>
    {
    if (ownerFor === null || typedOwner === "" || typedOwner === ownerFor.username)
      {
      askedOwner.current = "";
      setSuggestions([]);
      return;
      }
    askedOwner.current = typedOwner;
    const wanted = typedOwner;
    const current = ownerFor.username;
    const timer = setTimeout(() =>
      {
      listAdminUsers(wanted).then((result) =>
        {
        if (askedOwner.current !== wanted)
          {
          return;
          }
        setSuggestions(result.users
          .map((user) => user.username)
          .filter((name) => name.toLowerCase() !== current.toLowerCase())
          .slice(0, 8));
        }).catch(() =>
        {
        if (askedOwner.current === wanted)
          {
          setSuggestions([]);
          }
        });
      }, 150);
    return () =>
      {
      clearTimeout(timer);
      };
    }, [ownerFor, typedOwner]);

  // Applies the confirmed enable or disable patch and refreshes the list.
  async function setDisabled(row: AdminVehicleRow, disabled: boolean)
    {
    setBusy(true);
    setActionError(null);
    try
      {
      await patchAdminVehicle(row.id, { disabled });
      setConfirmDisable(null);
      setNotice(disabled ? `Vehicle ${row.id} disabled.` : `Vehicle ${row.id} enabled.`);
      setRefresh((current) => current + 1);
      }
    catch (caught)
      {
      setActionError(errorDetail(caught, disabled ? "The vehicle was not disabled." : "The vehicle was not enabled."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const columns: DataTableColumn<AdminVehicleRow>[] =
    [
    {
    key: "id",
    header: "Vehicle",
    sortable: true,
    cell: (row) => <EntityLink kind="vehicle" id={row.id} />,
    },
    {
    key: "name",
    header: "Name",
    sortable: true,
    // A long nickname must not push the last column off the screen
    // (round ui6, item 12): the cell truncates with a tooltip.
    cell: (row) => row.name === null || row.name === ""
      ? <span className="text-muted-foreground">—</span>
      : <span className="block max-w-[12rem] truncate" title={row.name}>{row.name}</span>,
    },
    {
    key: "owner",
    header: "Owner",
    sortable: true,
    cell: (row) => row.username === ""
      ? <span className="text-muted-foreground">—</span>
      : <EntityLink kind="user" id={row.username} />,
    },
    {
    key: "status",
    header: "Status",
    className: "w-24",
    cell: (row) =>
      {
      const link = uplinks.get(row.id);
      return <StatusBadge tone={link?.online ? "ok" : "offline"}>{link?.online ? "Online" : "Offline"}</StatusBadge>;
      },
    },
    {
    key: "last_seen",
    header: "Last seen",
    sortable: true,
    cell: (row) =>
      {
      const link = uplinks.get(row.id);
      return <RelativeTime at={(link ? lastSeenAt(link) : "") || null} empty="Never" />;
      },
    },
    {
    key: "via",
    header: "Via",
    className: "w-16",
    cell: (row) => kindLabel(uplinks.get(row.id)?.kind ?? ""),
    },
    {
    key: "enabled",
    header: "Enabled",
    className: "w-20",
    cell: (row) => (
      <Switch
        aria-label={`Vehicle ${row.id} enabled`}
        checked={!row.disabled}
        disabled={busy}
        onCheckedChange={(checked) =>
          {
          if (checked)
            {
            void setDisabled(row, false);
            return;
            }
          setConfirmDisable(row);
          setActionError(null);
          }}
      />
      ),
    },
    {
    key: "created",
    header: "Created",
    cell: (row) => <RelativeTime withDate at={row.createdAt} empty="—" />,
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
        onClick={() => go({ name: "vehicle", id: row.id, tab: "status" })}
        >
        <ExternalLink />
        Open
        </Button>
        <Button
        type="button"
        size="sm"
        variant="outline"
        onClick={() =>
          {
          setOwnerFor(row);
          setOwnerName(row.username);
          setOwnerConfirm(false);
          setSuggestions([]);
          setOwnerError(null);
          }}
        >
        <UserRoundPen />
        Owner
        </Button>
      </span>
      ),
    },
    ];

  // A page arriving over a page already on screen dims it, so the table
  // never flashes empty.
  const dim = loading && vehicles !== null;
  const showing = vehicles !== null && total !== null && loadError === null;

  return (
    <div className="flex flex-col gap-3">
      <Toolbar
        search=
          {{
          value: query,
          onChange: onQuery,
          placeholder: "Search…",
          label: "Search vehicles",
          title: "Searches the vehicle, owner and phone",
          debounceMs: 300,
          }}
        chips={CHIPS.map((item) => ({ key: item.key, label: item.label, pressed: (status ?? "all") === item.key, onClick: () => onStatus(item.key) }))}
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
              <CirclePlus aria-hidden />
              Add vehicle
            </Button>
          )}
      />
      {notice === null ? null : <p role="status" className="text-sm text-status-ok">{notice}</p>}
      {actionError === null ? null : <p role="alert" className="text-sm text-status-error">{actionError}</p>}
      {revealed !== null ? (
        <SectionCard title={`Module password for ${revealed.vehicleId}`} icon={<CarFront />}>
          <p className="text-sm text-muted-foreground">The module password for {revealed.vehicleId}. Enter it in the module's server settings. You can see it again later under Settings → Module password.</p>
          <div className="flex flex-wrap items-center gap-2" data-vehicle-password-panel>
            <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-vehicle-password-value>{revealed.password}</code>
            <CopyButton value={revealed.password} label="password" />
          </div>
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Checkbox checked={savedConfirmed} onCheckedChange={(value) => setSavedConfirmed(value === true)} aria-labelledby="admin-vehicle-saved-label" />
              <Label id="admin-vehicle-saved-label">I have copied and saved this password.</Label>
            </div>
            <Button type="button" className="self-start" disabled={!savedConfirmed} onClick={() => void finishSaving()}>I saved it</Button>
          </div>
        </SectionCard>
      ) : null}
      {loadError === null ? null : (
        <Alert variant="destructive">
          <AlertTriangle aria-hidden />
          <AlertTitle>The vehicles could not be loaded.</AlertTitle>
          <AlertDescription>{loadError}</AlertDescription>
          <AlertAction>
            <Button type="button" size="sm" variant="outline" onClick={() => setRefresh((current) => current + 1)}>Retry</Button>
          </AlertAction>
        </Alert>
        )}
      {vehicles === null && loadError === null ? (
        <SectionCard title="Vehicles" icon={<CarFront />}>
          <div className="flex flex-col gap-2" aria-hidden>
            {[0, 1, 2, 3].map((row) => <Skeleton key={row} className="h-8 w-full" />)}
          </div>
          <p role="status" className="sr-only">Loading vehicles…</p>
        </SectionCard>
        ) : null}
      {vehicles !== null && vehicles.length === 0 ? (
        <SectionCard title="Vehicles" icon={<CarFront />}>
          <EmptyState
          icon={<CarFront />}
          title={(total === null || total === 0) && query === "" && status === null ? "No vehicles yet." : "No vehicles match."}
          hint={(total === null || total === 0) && query === "" && status === null ? "Register the first vehicle with Add vehicle." : "Try fewer words, or clear the filter chips."}
          />
        </SectionCard>
        ) : null}
      {vehicles !== null && vehicles.length > 0 ? (
        <div ref={tableRef} aria-busy={dim} className={cn("rounded-md border max-[899px]:overflow-x-auto", dim && "pointer-events-none opacity-50")}>
          <DataTable
          columns={columns}
          rows={vehicles}
          rowKey={(row) => row.id}
          empty="No vehicles match."
          sort={{ key: sort, dir: order }}
          onSortChange={onSort}
          />
        </div>
        ) : null}
      {showing && vehicles !== null && vehicles.length > 0 ? (
        <ListPager
        offset={(page - 1) * pageSize}
        shown={vehicles.length}
        total={total}
        page={page}
        pageSize={pageSize}
        onPage={onPage}
        />
        ) : null}
      <ConfirmDialog
      open={confirmDisable !== null}
      title={confirmDisable === null ? "" : `Disable ${confirmDisable.id}?`}
      body="A disabled vehicle cannot log in on any interface. Its module is refused until the vehicle is enabled again."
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
      <Dialog
      open={ownerFor !== null}
      onOpenChange={(next) =>
        {
        if (!next)
          {
          setOwnerFor(null);
          setOwnerError(null);
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{ownerFor === null ? "" : `Change the owner of ${ownerFor.id}`}</DialogTitle>
            <DialogDescription>The vehicle moves to another account; its history stays.</DialogDescription>
          </DialogHeader>
          <form className="flex flex-col gap-2" onSubmit={(event) =>
            {
            event.preventDefault();
            const username = ownerName.trim();
            if (ownerFor === null || username === "" || username === ownerFor.username)
              {
              setOwnerFor(null);
              return;
              }
            const nameProblem = usernameError(username);
            if (nameProblem !== null)
              {
              setOwnerError(nameProblem);
              return;
              }
            setOwnerConfirm(true);
            }}>
            <Label htmlFor="owner-new">New owner</Label>
            <div>
              <Input
                id="owner-new"
                maxLength={60}
                value={ownerName}
                onChange={(event) =>
                  {
                  setOwnerName(event.target.value);
                  setOwnerConfirm(false);
                  }}
                onKeyDown={(event) =>
                  {
                  if (event.key === "ArrowDown" && suggestions.length > 0)
                    {
                    event.preventDefault();
                    setOwnerName(suggestions[0]!);
                    }
                  }}
                autoComplete="off"
                role="combobox"
                aria-autocomplete="list"
                aria-expanded={suggestions.length > 0}
                aria-controls="owner-new-suggestions"
              />
              {suggestions.length === 0 ? null : (
                <ul id="owner-new-suggestions" role="listbox" className="mt-1 rounded-md border bg-popover p-1">
                  {suggestions.map((name) => (
                    <li key={name} role="option" aria-selected={name === ownerName}>
                      <button
                        type="button"
                        className="w-full rounded-sm px-2 py-1 text-left text-sm hover:bg-accent"
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() =>
                          {
                          setOwnerName(name);
                          setOwnerConfirm(false);
                          }}
                      >
                        {name}
                      </button>
                    </li>
                    ))}
                </ul>
                )}
            </div>
            {ownerError === null ? null : <p className="text-sm text-status-error">{ownerError}</p>}
            <div className="flex flex-col gap-2">
              {ownerConfirm && ownerFor !== null ? (
                <div className="flex flex-wrap items-center gap-2" data-owner-confirm>
                  <span className="text-sm text-muted-foreground">Change the owner of {ownerFor.id} to {ownerName.trim()}? The module is disconnected and reconnects by itself. The car's data stays.</span>
                  <Button type="button" disabled={busy} onClick={() => void saveOwner()}>Change owner</Button>
                  <Button type="button" variant="outline" disabled={busy} onClick={() => setOwnerConfirm(false)}>Cancel</Button>
                </div>
                ) : (
                <div>
                  <Button type="submit" disabled={busy}>Save</Button>
                </div>
                )}
              <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() =>
                {
                setOwnerFor(null);
                setOwnerConfirm(false);
                setSuggestions([]);
                setOwnerError(null);
                }}
              >
              Cancel
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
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
            <DialogTitle>Add vehicle</DialogTitle>
            <DialogDescription>Registers a vehicle on this server.</DialogDescription>
          </DialogHeader>
          <form className="flex flex-col gap-2" onSubmit={(event) => void create(event)}>
            <Label htmlFor="admin-vehicle-id">Vehicle ID</Label>
            <Input id="admin-vehicle-id" maxLength={32} value={vehicleId} onChange={(event) => setVehicleId(event.target.value)} />
            <Label htmlFor="admin-vehicle-name">Name</Label>
            <Input id="admin-vehicle-name" maxLength={64} value={name} onChange={(event) => setName(event.target.value)} />
            <Label htmlFor="admin-vehicle-owner">Owner</Label>
            <Input id="admin-vehicle-owner" maxLength={60} value={owner} onChange={(event) => setOwner(event.target.value)} />
            <Label htmlFor="admin-vehicle-password">Module password</Label>
            <Input id="admin-vehicle-password" type="password" autoComplete="new-password" maxLength={255} value={password} onChange={(event) => setPassword(event.target.value)} />
            <Label htmlFor="admin-vehicle-password-confirm">Confirm password</Label>
            <Input id="admin-vehicle-password-confirm" type="password" autoComplete="new-password" maxLength={255} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} />
            {password !== "" && confirmPassword !== "" && password !== confirmPassword ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
            <p className="text-sm text-muted-foreground">Leave the owner blank to own the vehicle yourself. Leave the password empty to generate one. Use the password your module already has, if any.</p>
            {createError === null ? null : <p className="text-sm text-status-error">{createError}</p>}
            <div className="flex gap-2">
              <Button type="submit" disabled={busy || (password !== "" && password !== confirmPassword)}>Create vehicle</Button>
              <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() =>
                {
                setAdding(false);
                setVehicleId("");
                setName("");
                setOwner("");
                setPassword("");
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
