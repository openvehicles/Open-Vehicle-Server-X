// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The vehicle page of the web console: one live-subscribed vehicle with the
// tab strip of SPEC §15, whose tab set and command controls follow the
// caller's access (owner, admin, grantee, or the legacy viewer of a server
// that predates `Vehicle.access`), plus the disabled banner and the
// connect-a-module dialog.

import { Suspense, lazy, useRef, useState } from "react";
import { Activity, Ban, Bell, FileText, History, ListTree, Settings, Share2, Smartphone, Terminal } from "lucide-react";
import { cn } from "cn";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";
import { EntityLink } from "@/components/entity-link";
import { LiveBanner } from "@/components/live-banner";
import { PageHeader } from "@/components/page-header";
import { PageTabs, TabsContent, type PageTab } from "@/components/page-tabs";
import { RelativeTime } from "@/components/relative-time";
import { StatusBadge } from "@/components/status-badge";
import { readAppearance } from "../lib/catalogue";
import { chargeText, withUnit } from "../lib/metrics";
import { errorDetail, rest, type Row } from "../rpc";
import { asRow, rowsOf } from "../rows";
import { useSession } from "../session";
import { useSubscription } from "../use-subscription";
import type { Tab } from "../router";
import { crumbsFor } from "../shell";
import { HistoryTab } from "./history-tab";
import { ModulePasswordCard } from "./vehicle-password-card";
import { useVehicleNotes } from "./notifications";
import { NotificationsTab } from "./notifications-tab";
import { AppearanceCard } from "./appearance-card";
import { AppsTab, appsTile } from "./apps-tab";
import { ConnectModule, ConnectSummary } from "./connect-module";
import { lastSeenAt, readUplink, uplinkHeadline } from "./uplink";
import { SettingsTab } from "./vehicle-tab";
import { accessView, vehicleTabs } from "./vehicle-tabs";
import { AccessTab } from "./access-tab";
import { SummariesTab } from "./summaries-tab";
import type { VehicleDocument } from "./vehicle-password";
import { StatusTab } from "./status/status-tab";

// The helpers moved to `lib/metrics.ts`; these re-exports keep the old
// imports and tests working.
export { chargeText, withUnit };

const MetricsTable = lazy(() => import("../metrics-table").then((mod) => ({ default: mod.MetricsTable })));
const ShellTab = lazy(() => import("./shell-tab").then((mod) => ({ default: mod.ShellTab })));

// Whether the account may command this vehicle: an admin, or the owner.
export function canCommand(account: { username: string; admin: boolean } | null, owner: string | null): boolean
  {
  if (!account)
    {
    return false;
    }
  if (account.admin)
    {
    return true;
    }
  if (!owner)
    {
    return false;
    }
  return account.username.toLowerCase() === owner.toLowerCase();
  }

// The tab strip of the vehicle page. `vehicleTabs` decides which of these
// the caller sees (SPEC §15): the owner and admin get all of them, a
// grantee gets Status, Metrics and History, plus Shell with `command`.
const TAB_DESCRIPTORS: Record<Tab, PageTab> =
  {
  status: { value: "status", label: "Status", icon: <Activity /> },
  metrics: { value: "metrics", label: "Metrics", icon: <ListTree /> },
  shell: { value: "shell", label: "Shell", icon: <Terminal /> },
  summaries: { value: "summaries", label: "Summaries", icon: <FileText /> },
  history: { value: "history", label: "History", icon: <History /> },
  apps: { value: "apps", label: "Apps", icon: <Smartphone /> },
  notifications: { value: "notifications", label: "Notifications", icon: <Bell /> },
  access: { value: "access", label: "Access", icon: <Share2 /> },
  settings: { value: "settings", label: "Settings", icon: <Settings /> },
  };

// The value as a row, or null when it is not an object.
function objectOf(value: unknown): Row | null
  {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Row : null;
  }

// The apps phrase of the meta line: "1 browser" when the peers name their
// kinds, otherwise the app count. Shown only while the module is online.
function appsPhrase(count: { value: string; note?: string }): string
  {
  if (count.note !== undefined)
    {
    return count.note;
    }
  return `${count.value} ${count.value === "1" ? "app" : "apps"}`;
  }

// The vehicle page for one vehicle ID and tab.
export function Vehicle({ id, tab, summary }: { id: string; tab: Tab; summary?: string })
  {
  const { account, client, go } = useSession();
  const params = { vehicle_id: id };
  // A Retry on the live banner bumps this, which reopens every subscription.
  const [attempt, setAttempt] = useState(0);
  const vehicle = useSubscription(client, "vehicle.get", params, undefined, attempt);
  const [ownerOverride, setOwnerOverride] = useState<{ id: string; doc: Record<string, unknown> } | null>(null);
  const metrics = useSubscription(client, "vehicle.metrics.list", params, undefined, attempt);
  const apps = useSubscription(client, "vehicle.apps.list", params, undefined, attempt);
  const notes = useVehicleNotes(id);
  const live = asRow(vehicle.data);
  // An owner change answers with the updated vehicle before the live
  // subscription catches up, so the page shows that answer until the
  // subscription agrees.
  const liveOwner = live && typeof live.username === "string" ? live.username : null;
  const doc: Row | null = ownerOverride !== null && ownerOverride.id === id && liveOwner !== ownerOverride.doc.username
    ? { ...live, ...ownerOverride.doc } as Row
    : live;
  const connection = objectOf(doc?.connection);
  const owner = doc && typeof doc.username === "string" ? doc.username : null;
  const [denied, setDenied] = useState(false);
  const [connectOpen, setConnectOpen] = useState(false);
  const [stateError, setStateError] = useState<string | null>(null);
  const denyFor = useRef(id);
  if (denyFor.current !== id)
    {
    denyFor.current = id;
    if (denied)
      {
      setDenied(false);
      }
    }
  // How the caller reaches this vehicle decides the tabs and the command
  // controls (SPEC §15): owner, admin, grantee, or the legacy viewer of a
  // server that predates `Vehicle.access`.
  const access = accessView(doc, account);
  const allowed = access.canCommand && !denied;
  const rows = rowsOf(metrics.data);
  const peers = rowsOf(apps.data);
  const online = connection?.online === true;
  const view = readUplink(connection);
  const presence = doc ? online : null;
  const disabled = doc?.disabled === true;
  const appearance = readAppearance(doc?.appearance);
  const vehicleType = typeof doc?.vehicle_type === "string" ? doc.vehicle_type : null;
  const appCount = appsTile(peers);
  const showShell = allowed || (denied && tab === "shell");
  const tabSet = vehicleTabs({ access: access.access, canCommand: allowed });
  // A tab the caller cannot see falls back to Status; a denied shell
  // command keeps the shell open so the denial message stays visible.
  const shown: Tab = tab === "shell" && showShell ? "shell" : tabSet.includes(tab) ? tab : "status";

  // Marks the command right denied after the shell reports a denial.
  function deny(): void
    {
    setDenied(true);
    }

  // Applies an owner-change answer at once, until the live subscription agrees.
  function ownerChanged(updated: VehicleDocument): void
    {
    setOwnerOverride(
      {
      id,
      doc:
        {
        username: updated.username,
        name: updated.name,
        phone: updated.phone,
        disabled: updated.disabled,
        connection: updated.connection,
        },
      });
    }

  // Sets the vehicle's disabled state with a `vehicle.update` merge patch.
  async function setDisabled(next: boolean)
    {
    setStateError(null);
    try
      {
      // `vehicle.update` is a merge patch; the admin switch of the banner
      // and of the Settings tab send the same member.
      await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, { disabled: next }, undefined, "application/merge-patch+json");
      }
    catch (caught)
      {
      setStateError(errorDetail(caught, "The vehicle state was not saved."));
      }
    }

  if (vehicle.httpStatus === 404)
    {
    return (
      <div className="flex flex-col gap-2">
        <h1 className="text-lg font-semibold">{id}</h1>
        <p>Vehicle not found</p>
      </div>
    );
    }

  // The connect steps live in the dialog the header button opens; the
  // Settings tab keeps the short summary. The button is for a car that has
  // never connected, or the Settings tab where it belongs (round ui6, 7).
  const liveDown = vehicle.status === "closed" || metrics.status === "closed";
  const liveStatus = vehicle.httpStatus === 403 || metrics.httpStatus === 403 ? 403 : vehicle.httpStatus ?? metrics.httpStatus;
  const neverConnected = lastSeenAt(view) === "";
  const showConnect = allowed && (neverConnected || tab === "settings");

  return (
    <div className={cn("flex min-h-0 min-w-0 flex-1 flex-col gap-4", tab === "shell" && "h-full")} data-vehicle-page={tab === "shell" ? "shell" : undefined}>
      <div className="flex shrink-0 flex-col gap-4" data-vehicle-head>
      <PageHeader
        title={id}
        badge=
        {<>
          {typeof doc?.name === "string" && doc.name !== "" ? <span className="text-sm font-normal text-muted-foreground">{doc.name}</span> : null}
          <StatusBadge tone={online ? "ok" : "offline"}>{online ? "Online" : "Offline"}</StatusBadge>
          {disabled ? <StatusBadge tone="warn">Disabled</StatusBadge> : null}
        </>}
        breadcrumbs={crumbsFor({ name: "vehicle", id, tab: shown }, go)}
        actions={showConnect ? <Button type="button" onClick={() => setConnectOpen(true)}>Connect a module</Button> : undefined}
      />
      {doc ? (
        // One muted meta line instead of the six stat cards (round ui6, 1):
        // the connection facts read as a sentence under the title.
        <p className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-sm text-muted-foreground" data-vehicle-header data-vehicle-meta>
          <span>{uplinkHeadline(online, view.kind)}</span>
          {online && view.connectedAt !== "" ? (
            <>
            <span aria-hidden="true">·</span>
            <span>connected <RelativeTime at={view.connectedAt} style="since" /></span>
            </>
            ) : null}
          {!online && view.disconnectedAt !== "" ? (
            <>
            <span aria-hidden="true">·</span>
            <span>disconnected <RelativeTime at={view.disconnectedAt} style="ago" /></span>
            </>
            ) : null}
          {lastSeenAt(view) !== "" ? (
            <>
            <span aria-hidden="true">·</span>
            <span>{online ? "last message" : "last seen"} <RelativeTime at={lastSeenAt(view)} style="ago" /></span>
            </>
            ) : null}
          {online ? (
            <>
            <span aria-hidden="true">·</span>
            <span>{appsPhrase(appCount)}</span>
            </>
            ) : null}
          {owner !== null ? (
            <>
            <span aria-hidden="true">·</span>
            <span>owner {account?.admin === true ? <EntityLink kind="user" id={owner} /> : owner}</span>
            </>
            ) : null}
        </p>
        ) : null}
      {liveDown ? <LiveBanner httpStatus={liveStatus} onRetry={() => setAttempt((value) => value + 1)} /> : null}
      {disabled ? (
        <Alert variant="destructive">
          <Ban />
          <AlertTitle>This vehicle is disabled.</AlertTitle>
          <AlertDescription>A disabled vehicle cannot log in on any interface.</AlertDescription>
          {account?.admin ? (
            <AlertAction>
              <Switch aria-label="Vehicle enabled" checked={false} onCheckedChange={(value) => void setDisabled(value === true)} />
            </AlertAction>
            ) : null}
        </Alert>
        ) : null}
      {stateError === null ? null : <p className="text-sm text-status-error">{stateError}</p>}
      {vehicle.error ? <p className="text-sm text-status-error">{vehicle.error}</p> : null}
      </div>
      <PageTabs
        value={shown}
        fill={shown === "shell"}
        onValueChange={(value) => go({ name: "vehicle", id, tab: value as Tab })}
        tabs={tabSet.map((value) => TAB_DESCRIPTORS[value])}
      >
        <TabsContent value="status" className="flex flex-col gap-4">
          {/* The status dashboard's own empty state (ui-plan §4) links to
              the connect card, so the tab needs no second one here. */}
          <StatusTab id={id} rows={rows} connection={connection} owner={owner} allowed={allowed} notes={notes} appearance={appearance} type={vehicleType} />
        </TabsContent>
        <TabsContent value="metrics">
          <Suspense fallback={<p className="text-muted-foreground">Loading…</p>}>
            {metrics.error ? <p className="text-sm text-status-error">{metrics.error}</p> : <MetricsTable items={rows} admin={account?.admin === true} />}
          </Suspense>
        </TabsContent>
        <TabsContent value="history">
          <HistoryTab id={id} />
        </TabsContent>
        {tabSet.includes("summaries") ? (
          <TabsContent value="summaries" className="flex flex-col gap-4">
            <SummariesTab
              id={id}
              canManage={access.access === "owner" || access.access === "admin"}
              summary={tab === "summaries" ? summary : undefined}
              onSelect={(sid) => go({ name: "vehicle", id, tab: "summaries", summary: sid === "" ? undefined : sid })}
              />
          </TabsContent>
          ) : null}
        <TabsContent value="apps">
          <AppsTab peers={peers} error={apps.error} />
        </TabsContent>
        <TabsContent value="notifications">
          <NotificationsTab id={id} allowed={allowed} notes={notes} />
        </TabsContent>
        {tabSet.includes("access") ? (
          <TabsContent value="access" className="flex flex-col gap-4">
            <AccessTab id={id} />
          </TabsContent>
          ) : null}
        {allowed && doc ? (
          <TabsContent value="settings" className="flex flex-col gap-4">
            <AppearanceCard key={`appearance-${id}`} id={id} appearance={appearance} type={vehicleType} />
            {/* The tab reads the vehicle once; a new vehicle remounts it. */}
            <SettingsTab
              key={id}
              id={id}
              name={typeof doc.name === "string" ? doc.name : ""}
              phone={typeof doc.phone === "string" ? doc.phone : ""}
              owner={owner ?? ""}
              disabled={disabled}
              admin={account?.admin === true}
              go={go}
              onOwnerChanged={ownerChanged}
            >
              <ModulePasswordCard id={id} />
              <ConnectSummary vehicleId={id} />
            </SettingsTab>
          </TabsContent>
          ) : null}
        {showShell
          ? (
            <TabsContent value="shell" className="flex min-h-0 flex-1 flex-col">
              <Suspense fallback={<p className="text-muted-foreground">Loading…</p>}>
                <ShellTab id={id} presence={presence} locked={denied} onDenied={deny} />
              </Suspense>
            </TabsContent>
            )
          : null}
      </PageTabs>
      <Dialog open={connectOpen} onOpenChange={setConnectOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-4xl">
          <DialogHeader>
            <DialogTitle>Connect a module</DialogTitle>
          </DialogHeader>
          {allowed ? <ConnectModule username={owner ?? ""} vehicleId={id} /> : null}
        </DialogContent>
      </Dialog>
    </div>
    );
  }
