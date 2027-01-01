// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Status dashboard (ui-plan §4, round W4; round ui6 items 4 and 5).
// `rows` are the live `vehicle.metrics.list` rows; `connection` is the
// vehicle document's `Connection` object; `notes` is the live
// `vehicle.notifications.list` subscription. A widget renders only when its
// primary metric exists; a vehicle that never reported anything gets the
// connect empty state. The old KPI strip is gone: the Battery, Charging,
// Trip and 12 V panels below show those values, so the strip only repeated
// them. When the car is offline the tab says so in one alert, the panels
// render muted (they are the last values the car sent, SPEC 7.6), and the
// command buttons are disabled.

import { Unplug, WifiOff } from "lucide-react";
import { cn } from "cn";
import { Button } from "@/components/ui/button";
import { Alert, AlertTitle } from "@/components/ui/alert";
import { EmptyState } from "@/components/empty-state";
import { CarPicture } from "@/components/car-picture";
import { CardGrid } from "@/components/card-grid";
import { RelativeTime } from "@/components/relative-time";
import { absoluteTime } from "../../lib/time";
import { NO_APPEARANCE, useCatalogue, type Appearance } from "../../lib/catalogue";
import { readMetrics } from "../../lib/metrics";
import { readConnection, widgetNames, type WidgetName } from "../../lib/status-model";
import type { Row } from "../../rpc";
import type { Place } from "../../router";
import { useSession } from "../../session";
import type { SubState } from "../../use-subscription";
import { BatteryCard } from "./widgets/battery-card";
import { ChargingCard } from "./widgets/charging-card";
import { DoorsCard } from "./widgets/doors-card";
import { LocationCard } from "./widgets/location-card";
import { ModuleCard } from "./widgets/module-card";
import { RecentNotesCard } from "./widgets/recent-notes-card";
import { SummaryCommands } from "./widgets/summary-strip";
import { TemperaturesCard } from "./widgets/temperatures-card";
import { TwelveVoltCard } from "./widgets/twelve-volt-card";
import { TripCard } from "./widgets/trip-card";
import { TyresCard } from "./widgets/tyres-card";

export type StatusTabProps =
  {
  id: string;
  rows: Row[];
  connection: unknown;
  owner: string | null;
  allowed: boolean;
  notes: SubState;
  // How the owner wants the car drawn, and its type code (SPEC §33.14).
  appearance?: Appearance;
  type?: string | null;
  };

// The Status tab body: the connect empty state, the offline alert, and the
// metric widget grid with the command row.
export function StatusTab({ id, rows, connection, allowed, notes, appearance = NO_APPEARANCE, type = null }: StatusTabProps)
  {
  const { go, catalogueUrl } = useSession();
  const catalogue = useCatalogue(catalogueUrl);
  const m = readMetrics(rows);
  const conn = readConnection(connection);
  const names = widgetNames(m);
  const has = (name: WidgetName) => names.includes(name);
  const settings: Place = { name: "vehicle", id, tab: "settings" };
  // An offline car may carry only `disconnected_at` (imported cars and every
  // car after a restart), so the time of its last values falls back to it.
  const offline = !conn.online;
  const seenAt = conn.lastMessageAt !== "" ? conn.lastMessageAt : conn.disconnectedAt;
  if (rows.length === 0)
    {
    return (
      <EmptyState
        icon={<Unplug />}
        title="No module data yet"
        hint="The module has not reported any metrics. Connect a module from the Settings tab."
        action={<Button onClick={() => go(settings)}>Open Settings</Button>}
        />
      );
    }
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:gap-8">
      <CarPicture catalogue={catalogue} appearance={appearance} type={type} view="hero" label={`Picture of ${id}`} className="w-full max-w-sm shrink-0 self-center md:w-80" />
      <div className="flex min-w-0 flex-1 flex-col gap-4">
      {offline ? (
        <Alert data-as-of>
          <WifiOff />
          <AlertTitle>
            {seenAt !== "" ? (
              // The duration in words (round ui7, item 8): "208 days", not "208 d".
              <>Offline for <RelativeTime at={seenAt} style="since" words />. These are the last values the car sent, on {absoluteTime(seenAt)}.</>
              ) : (
              <>Offline. These are the last values the car sent.</>
              )}
          </AlertTitle>
        </Alert>
        ) : null}
      {allowed ? <SummaryCommands id={id} m={m} offline={offline} /> : null}
      </div>
      </div>
      {/* The panels hold the last values the car sent; muted while the car
          is offline so they never read as live (round ui6, item 4). */}
      <div className={cn(offline && "opacity-60")} data-offline-values={offline || undefined}>
        <CardGrid>
          {has("battery") ? <div data-widget="battery"><BatteryCard m={m} /></div> : null}
          {has("charging") ? <div data-widget="charging"><ChargingCard m={m} /></div> : null}
          {has("twelve-volt") ? <div data-widget="twelve-volt"><TwelveVoltCard m={m} /></div> : null}
          {has("temperatures") ? <div data-widget="temperatures"><TemperaturesCard m={m} /></div> : null}
          {has("doors") ? <div data-widget="doors"><DoorsCard m={m} /></div> : null}
          {has("tyres") ? <div data-widget="tyres"><TyresCard m={m} /></div> : null}
          {has("trip") ? <div data-widget="trip"><TripCard m={m} /></div> : null}
          {has("location") ? <div data-widget="location"><LocationCard m={m} /></div> : null}
          <div data-widget="module"><ModuleCard m={m} connection={connection} /></div>
          <div data-widget="notes"><RecentNotesCard notes={notes} id={id} /></div>
        </CardGrid>
      </div>
    </div>
    );
  }
