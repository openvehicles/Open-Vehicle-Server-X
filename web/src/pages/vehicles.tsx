// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 the signed-in user's vehicles. The list is `vehicles.list`; the
// add-vehicle flow is `vehicles.create` with the optional `password` member
// (§25 decision 17) — left empty for the server to generate, or set to the
// password the module already has. The create answer carries the password
// once, as `vehicle_password`; it can be read again on the vehicle page
// with `vehicle.password.reveal`.

import { useState } from "react";
import type { FormEvent } from "react";
import { Car, Share2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { CarPicture } from "@/components/car-picture";
import { CopyButton } from "@/components/copy-button";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EmptyState } from "@/components/empty-state";
import { EntityLink } from "@/components/entity-link";
import { PageHeader } from "@/components/page-header";
import { RelativeTime } from "@/components/relative-time";
import { Toolbar } from "@/components/toolbar";
import { StatusBadge } from "@/components/status-badge";
import { readAppearance, useCatalogue } from "@/lib/catalogue";
import { useFilter } from "@/lib/use-filter";
import { errorDetail, rest, type Json, type Row } from "../rpc";
import { useSubscription } from "../use-subscription";
import { useSession } from "../session";
import { vehicleIdError } from "./names";
import { vehiclePasswordError, vehiclePasswordOf } from "./vehicle-password";
import { lastSeenAt, readUplink } from "./uplink";

// The caller's grant on a listed vehicle (contract `Vehicle.access` +
// `Vehicle.grant`): `null` unless the row says the vehicle is shared with
// the caller and names the owner and the expiry.
export function grantInfoOf(row: Row): { owner: string; expiresAt: string } | null
  {
  if (row.access !== "grant")
    {
    return null;
    }
  const grant = row.grant;
  if (typeof grant !== "object" || grant === null || Array.isArray(grant))
    {
    return null;
    }
  const owner = (grant as Row).owner;
  const expiresAt = (grant as Row).expires_at;
  if (typeof owner !== "string" || typeof expiresAt !== "string")
    {
    return null;
    }
  return { owner, expiresAt };
  }

// The rows of a list answer, keeping only the object rows.
function items(data: Json | null): Row[]
  {
  if (!data || typeof data !== "object" || Array.isArray(data) || !Array.isArray(data.items))
    {
    return [];
    }
  return data.items.filter((item): item is Row => typeof item === "object" && item !== null && !Array.isArray(item));
  }

// The answer as one row, or null when it is a list or carries no id.
function rowOf(data: Json | null): Row | null
  {
  if (!data || typeof data !== "object" || Array.isArray(data) || Array.isArray(data.items))
    {
    return null;
    }
  if (typeof data.id !== "string")
    {
    return null;
    }
  return data;
  }

// Merges the watched DEMO vehicle into the user's list, replacing it if it is already there.
export function withDemo(mine: Row[], demo: Row | null): Row[]
  {
  if (!demo)
    {
    return mine;
    }
  const id = String(demo.id);
  if (mine.some((row) => String(row.id) === id))
    {
    return mine.map((row) => String(row.id) === id ? demo : row);
    }
  return [...mine, demo];
  }

// Whether the vehicle id is the server's demo vehicle.
export function isDemo(id: string): boolean
  {
  return id.toUpperCase() === "DEMO";
  }

// The Drupal list sorted by column header (Vehicle, Nickname:
// openvehicles.module:803-806). Two keys cover it: id and name. A vehicle
// without a name sorts after the named ones, as an empty cell does.
export type VehicleSort = "id" | "name";

export function sortVehicles(rows: Row[], key: VehicleSort): Row[]
  {
  const keyed = rows.map((row) =>
    ({
    row,
    id: String(row.id ?? "").toLowerCase(),
    name: typeof row.name === "string" ? row.name.toLowerCase() : "",
    }));
  keyed.sort((a, b) =>
    {
    if (key === "name" && a.name !== b.name && a.name !== "" && b.name !== "")
      {
      return a.name < b.name ? -1 : 1;
      }
    if (key === "name" && a.name !== b.name)
      {
      return a.name === "" ? 1 : -1;
      }
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
    });
  return keyed.map((entry) => entry.row);
  }

// The uplink column's text: the connection kind, or a dash when offline.
function uplinkText(view: ReturnType<typeof readUplink>): string
  {
  if (!view.online)
    {
    return "—";
    }
  return view.kind === "mqtt" ? "MQTT" : view.kind === "mp" ? "MP" : view.kind === "" || view.kind === "none" ? "—" : view.kind;
  }

// The signed-in user's vehicles list page, live over one subscription.
export function Vehicles()
  {
  const { client, catalogueUrl } = useSession();
  const catalogue = useCatalogue(catalogueUrl);
  // The list subscription is live: a vehicle created, deleted or moved to
  // another owner while the page is open arrives as an `add`/`delete`
  // change on the open subscription (round a0), so no re-subscribe is
  // needed and the row is watched from the moment it appears.
  const own = useSubscription(client, "vehicles.list", {});
  const demo = useSubscription(client, "vehicle.get", { vehicle_id: "DEMO" });
  const [sortKey, setSortKey] = useState<VehicleSort>("id");
  const [query, setQuery] = useState("");
  const mine = items(own.data);
  const denied = demo.httpStatus === 404 || demo.httpStatus === 403;
  const demoRow = denied ? null : rowOf(demo.data);
  const sorted = sortVehicles(withDemo(mine, demoRow), sortKey);
  const rows = useFilter(sorted, query, (row) =>
    [
    typeof row.id === "string" ? row.id : "",
    typeof row.name === "string" ? row.name : "",
    typeof row.phone === "string" ? row.phone : "",
    ]);
  const waiting = rows.length === 0 && demo.status === "idle" && !denied;
  const vehicleColumns: DataTableColumn<Row>[] =
    [
    {
    key: "id",
    header: "Vehicle",
    cell: (row) =>
      {
      const id = String(row.id ?? "");
      const grant = grantInfoOf(row);
      return (
        <span className="flex items-center gap-3">
        <CarPicture
          catalogue={catalogue}
          appearance={readAppearance(row.appearance)}
          type={typeof row.vehicle_type === "string" ? row.vehicle_type : null}
          label={`Picture of ${id}`}
          className="w-20 shrink-0"
        />
        <span className="flex flex-col items-start gap-1">
          <span className="flex items-center gap-2">
            <EntityLink kind="vehicle" id={id} />
            {isDemo(id) ? <StatusBadge tone="charging">demo</StatusBadge> : null}
          </span>
          {grant === null ? null : (
            <span className="flex items-center gap-2" data-shared-badge>
              <StatusBadge tone="ok" icon={<Share2 aria-hidden className="size-3" />}>Shared by {grant.owner}</StatusBadge>
              <RelativeTime at={grant.expiresAt} style="ago" empty="—" />
            </span>
            )}
        </span>
        </span>
        );
      },
    },
    { key: "name", header: "Name", cell: (row) => typeof row.name === "string" && row.name !== "" ? row.name : "—" },
    {
    key: "owner",
    header: "Owner",
    cell: (row) => typeof row.username === "string" && row.username !== "" ? <EntityLink kind="user" id={row.username} /> : "—",
    },
    {
    key: "status",
    header: "Status",
    cell: (row) =>
      {
      const view = readUplink(row.connection);
      return row.disabled === true
        ? <StatusBadge tone="warn">Disabled</StatusBadge>
        : <StatusBadge tone={view.online ? "ok" : "offline"}>{view.online ? "Online" : "Offline"}</StatusBadge>;
      },
    },
    { key: "uplink", header: "Uplink", cell: (row) => uplinkText(readUplink(row.connection)) },
    {
    key: "last",
    header: "Last seen",
    cell: (row) =>
      {
      const seen = lastSeenAt(readUplink(row.connection));
      return seen === "" ? "Never" : <RelativeTime at={seen} style="ago" empty="Never" />;
      },
    },
    ];
  const [adding, setAdding] = useState(false);
  const [vehicleId, setVehicleId] = useState("");
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [createError, setCreateError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The created password exists only in this component state, shown once.
  const [created, setCreated] = useState<{ vehicleId: string; password: string } | null>(null);
  const [savedConfirmed, setSavedConfirmed] = useState(false);

  // Validates the form, creates the vehicle, and shows the answered password once.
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
    const passwordProblem = vehiclePasswordError(password);
    if (passwordProblem !== null)
      {
      setCreateError(passwordProblem);
      return;
      }
    if (password !== "" && password !== confirmPassword)
      {
      setCreateError("The passwords do not match.");
      return;
      }
    setBusy(true);
    setCreateError(null);
    try
      {
      // VehicleCreate takes id, and the optional name and password; a blank
      // member is omitted, not sent as an empty string. The answer carries
      // the password once, as `vehicle_password`.
      const body: { id: string; name?: string; password?: string } = { id };
      if (name.trim() !== "")
        {
        body.name = name.trim();
        }
      if (password !== "")
        {
        body.password = password;
        }
      const row = rowOf(await rest("POST", "/api/v2/vehicles", body));
      const shown = vehiclePasswordOf(row);
      if (shown === null)
        {
        setCreateError("The server did not return the vehicle password.");
        return;
        }
      setAdding(false);
      setVehicleId("");
      setName("");
      setPassword("");
      setSavedConfirmed(false);
      setCreated({ vehicleId: id, password: shown });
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

  // Dismisses the shown password once the user confirms it is saved.
  function finishSaving()
    {
    setCreated(null);
    setSavedConfirmed(false);
    }

  // Opens the add-vehicle dialog with a clean error.
  function openAdding()
    {
    setAdding(true);
    setCreateError(null);
    }

  // Closes the add-vehicle dialog and clears the form.
  function closeAdding()
    {
    setAdding(false);
    setVehicleId("");
    setName("");
    setPassword("");
    setCreateError(null);
    }

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <PageHeader
        title="Vehicles"
        actions=
        {(
          <Button type="button" onClick={openAdding}>Add vehicle</Button>
        )}
      />
      {own.error ? <p className="text-sm text-status-error">{own.error}</p> : null}
      {created !== null ? (
        <div className="flex flex-col gap-3" data-vehicle-password-panel>
          <p className="text-sm text-muted-foreground">The module password for {created.vehicleId}. Enter it in the module's server settings. You can see it again later under Settings → Module password.</p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-vehicle-password-value>{created.password}</code>
            <CopyButton value={created.password} label="password" />
          </div>
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Checkbox checked={savedConfirmed} onCheckedChange={(value) => setSavedConfirmed(value === true)} aria-labelledby="vehicle-saved-label" />
              <Label id="vehicle-saved-label">I have copied and saved this password.</Label>
            </div>
            <Button type="button" className="self-start" disabled={!savedConfirmed} onClick={finishSaving}>I saved it</Button>
          </div>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-2" data-vehicle-sort>
        <Toolbar
          search=
            {{
            value: query,
            onChange: setQuery,
            placeholder: "Search…",
            label: "Search vehicles",
            title: "Searches the vehicle id, name and phone",
            count: { shown: rows.length, total: sorted.length },
            }}
          chipLabel="Sort"
          chips=
            {[
            { key: "id", label: "By id", pressed: sortKey === "id", onClick: () => setSortKey("id") },
            { key: "name", label: "By name", pressed: sortKey === "name", onClick: () => setSortKey("name") },
            ]}
        />
      </div>
      {waiting ? (
        <div className="grid gap-3 md:grid-cols-2 2xl:grid-cols-3" role="status" aria-label="Loading vehicles">
          {[0, 1, 2].map((index) => <Skeleton key={index} className="h-28 w-full" />)}
        </div>
        ) : null}
      {rows.length === 0 && !waiting ? (
        <EmptyState
          icon={<Car />}
          title={query === "" ? "No vehicles yet." : "No vehicle matches the search."}
          hint={query === "" ? "Register a vehicle with the button above, then enter the server details in its module." : undefined}
        />
        ) : (
        <DataTable
          columns={vehicleColumns}
          rows={rows}
          rowKey={(row) => String(row.id ?? "")}
          empty="No vehicles match."
          rowProps={(row) => ({ "data-vehicle-row": String(row.id ?? "") })}
        />
        )}
      <Dialog open={adding} onOpenChange={(next) =>
        {
        if (!next)
          {
          closeAdding();
          }
        }}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add vehicle</DialogTitle>
          </DialogHeader>
          <form className="flex flex-col gap-2" onSubmit={(event) => void create(event)}>
            <Label htmlFor="vehicle-id">Vehicle ID</Label>
            <Input id="vehicle-id" maxLength={32} value={vehicleId} onChange={(event) => setVehicleId(event.target.value)} />
            <Label htmlFor="vehicle-name">Name</Label>
            <Input id="vehicle-name" maxLength={64} value={name} onChange={(event) => setName(event.target.value)} />
            <Label htmlFor="vehicle-password">Module password</Label>
            <Input id="vehicle-password" type="password" autoComplete="new-password" maxLength={255} value={password} onChange={(event) => setPassword(event.target.value)} />
            <Label htmlFor="vehicle-password-confirm">Confirm password</Label>
            <Input id="vehicle-password-confirm" type="password" autoComplete="new-password" maxLength={255} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} />
            {password !== "" && confirmPassword !== "" && password !== confirmPassword ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
            <p className="text-sm text-muted-foreground">Leave empty to generate one. Use the password your module already has, if any.</p>
            {createError === null ? null : <p className="text-sm text-status-error">{createError}</p>}
            <DialogFooter>
              <Button type="submit" disabled={busy || (password !== "" && password !== confirmPassword)}>Create vehicle</Button>
              <Button type="button" variant="outline" disabled={busy} onClick={closeAdding}>Cancel</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
    );
  }
