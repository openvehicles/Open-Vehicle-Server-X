// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 admin screens, Server section (ui-plan §3). A read-only set of
// cards from `server.get` — exactly the contract's ServerInfo members,
// nothing invented. The contract's optional `mqtt` member (port, tls_port;
// 0 means that listener is off) renders when the server sends it and hides
// otherwise (the base binary has no such member yet). `server.reload` sits
// behind a confirm and reports the ReloadResult inline.

import { useEffect, useState } from "react";
import { Clock, Cpu, Database, Network, RefreshCw, TriangleAlert } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { FactTable } from "@/components/fact-table";
import { EmptyState } from "@/components/empty-state";
import { CardGrid } from "@/components/card-grid";
import { StatStrip } from "@/components/stat-strip";
import { SectionCard } from "@/components/section-card";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/status-badge";
import { absoluteTime, formatDuration } from "../lib/time";
import { errorDetail, rest, type Json, type Row } from "../rpc";

// The ServerInfo members the panel renders, camelCased.

export type ServerInfoView =
  {
  version: string;
  publicName: string | null;
  boot: string;
  startedAt: string;
  uptimeSeconds: number;
  connections: { mp: number; mqtt: number; http: number; ws: number };
  counts: { users: number; vehicles: number; vehiclesOnline: number; liveEntries: number };
  counters: { valuesTruncated: number; recordsDropped: number; entriesRefused: number };
  mqtt: { port: number; tlsPort: number } | null;
  };

export type ReloadResultView =
  {
  reloadedAt: string;
  applied: string[];
  warnings: string[];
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

// Narrows an optional JSON member to a row, or null when it is absent.
function objectOf(value: Json | undefined): Row | null
  {
  if (value && typeof value === "object" && !Array.isArray(value))
    {
    return value as Row;
    }
  return null;
  }

// Reads a numeric member; anything else counts as 0.
function num(row: Row, name: string): number
  {
  const value = row[name];
  return typeof value === "number" ? value : 0;
  }

// Reads a string member; anything else counts as empty.
function text(row: Row, name: string): string
  {
  const value = row[name];
  return typeof value === "string" ? value : "";
  }

// Maps the contract's ServerInfo onto the view type, or null when it is not one.
function infoOf(row: Row): ServerInfoView | null
  {
  if (typeof row.version !== "string")
    {
    return null;
    }
  const connections = objectOf(row.connections) ?? {};
  const counts = objectOf(row.counts) ?? {};
  const counters = objectOf(row.counters) ?? {};
  // The contract's optional `mqtt` member; absent (or not an object) when
  // the server does not send it, and the panel then hides the row.
  const mqttRow = objectOf(row.mqtt);
  const mqtt = mqttRow === null || (typeof mqttRow.port !== "number" && typeof mqttRow.tls_port !== "number")
    ? null
    : { port: typeof mqttRow.port === "number" ? mqttRow.port : 0, tlsPort: typeof mqttRow.tls_port === "number" ? mqttRow.tls_port : 0 };
  return {
    version: row.version,
    publicName: typeof row.public_name === "string" ? row.public_name : null,
    boot: text(row, "boot"),
    startedAt: text(row, "started_at"),
    uptimeSeconds: num(row, "uptime_seconds"),
    connections: {
      mp: num(connections, "mp"),
      mqtt: num(connections, "mqtt"),
      http: num(connections, "http"),
      ws: num(connections, "ws"),
      },
    counts: {
      users: num(counts, "users"),
      vehicles: num(counts, "vehicles"),
      vehiclesOnline: num(counts, "vehicles_online"),
      liveEntries: num(counts, "live_entries"),
      },
    counters: {
      valuesTruncated: num(counters, "values_truncated"),
      recordsDropped: num(counters, "records_dropped"),
      entriesRefused: num(counters, "entries_refused"),
      },
    mqtt,
    };
  }

// Maps the ReloadResult onto the view type, keeping the string members only.
function resultOf(row: Row): ReloadResultView
  {
  return {
    reloadedAt: text(row, "reloaded_at"),
    applied: Array.isArray(row.applied)
      ? row.applied.filter((entry): entry is string => typeof entry === "string")
      : [],
    warnings: Array.isArray(row.warnings)
      ? row.warnings.filter((entry): entry is string => typeof entry === "string")
      : [],
    };
  }

// Fetches `GET /api/v2/server` and maps it.
export async function getServerInfo(): Promise<ServerInfoView>
  {
  const info = infoOf(rowOf(await rest("GET", "/api/v2/server")));
  if (info === null)
    {
    throw new Error("The server did not return the server information.");
    }
  return info;
  }

// Posts the reload (`POST /api/v2/server/reload`) and maps the result.
export async function reloadServer(): Promise<ReloadResultView>
  {
  // The operation takes no body; a bare POST is the whole call.
  return resultOf(rowOf(await rest("POST", "/api/v2/server/reload")));
  }

// Formats a contract timestamp; falls back to the raw value.
function formatDate(value: string): string
  {
  const formatted = absoluteTime(value);
  return formatted === "" ? value : formatted;
  }

// Formats the uptime seconds as a human duration.
function formatUptime(seconds: number): string
  {
  return formatDuration(seconds);
  }

// The value of a labelled field. `data-server-field` keeps the label on
// the value node so tests and screen readers can pair them.
function Field({ label, value }: { label: string; value: string })
  {
  return <span data-server-field={label}>{value}</span>;
  }

const TILES: { label: string; key: "mp" | "mqtt" | "http" | "ws" }[] =
  [
  { label: "MP", key: "mp" },
  { label: "MQTT", key: "mqtt" },
  { label: "HTTP", key: "http" },
  { label: "WS", key: "ws" },
  ];

const COUNTERS: { label: string; key: "valuesTruncated" | "recordsDropped" | "entriesRefused" }[] =
  [
  { label: "Values truncated", key: "valuesTruncated" },
  { label: "Records dropped", key: "recordsDropped" },
  { label: "Entries refused", key: "entriesRefused" },
  ];

// The Server tab of the admin screens: the read-only cards and the reload control.
export function AdminServer()
  {
  const [info, setInfo] = useState<ServerInfoView | null>(null);
  const [infoError, setInfoError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ReloadResultView | null>(null);
  const [reloadError, setReloadError] = useState<string | null>(null);

  // Loads the server information; a failure keeps the error state for the retry.
  async function load()
    {
    setInfoError(null);
    try
      {
      setInfo(await getServerInfo());
      }
    catch (caught)
      {
      setInfo(null);
      setInfoError(errorDetail(caught, "The server information could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void load();
    }, []);

  // The confirmed reload: post it, report the result inline, and refetch.
  async function reload()
    {
    setBusy(true);
    setReloadError(null);
    try
      {
      setResult(await reloadServer());
      setConfirming(false);
      // The panel refetches so the info shown is the post-reload state.
      await load();
      }
    catch (caught)
      {
      // A refused reload (409) keeps the server's own detail inline.
      setReloadError(errorDetail(caught, "The configuration was not reloaded."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <div className="flex flex-col gap-4">
      {result === null ? null : (
        <Alert role="status" data-reload-result>
          <RefreshCw />
          <AlertTitle>Configuration reloaded.</AlertTitle>
          <AlertDescription>
            <p data-reload-applied>
            Applied: {result.applied.length === 0 ? "none" : result.applied.join(", ")}
            {result.reloadedAt === "" ? "" : ` · Reloaded at ${formatDate(result.reloadedAt)}`}
            </p>
            {result.warnings.map((warning) => (
              <p key={warning} className="text-status-error" data-reload-warning>{warning}</p>
            ))}
          </AlertDescription>
        </Alert>
      )}
      {reloadError === null ? null : <p role="alert" className="text-sm text-status-error" data-reload-error>{reloadError}</p>}
      {info === null ? (
        infoError === null ? (
          <>
            <div className="flex flex-col gap-2" aria-hidden>
              <Skeleton className="h-32 w-full" />
              <Skeleton className="h-24 w-full" />
              <Skeleton className="h-24 w-full" />
            </div>
            <p role="status" className="sr-only">Loading server information…</p>
          </>
          )
        : (
          <SectionCard title="Server" icon={<Cpu />}>
            <EmptyState
            title="The server information could not be loaded."
            hint={infoError}
            action={<Button type="button" variant="outline" onClick={() => void load()}>Retry</Button>}
            />
          </SectionCard>
          )
        ) : (
        <CardGrid>
          <SectionCard title="Build" icon={<Cpu />}>
            <FactTable
            items=
              {[
              { label: "Version", value: <Field label="Version" value={info.version} />, mono: true },
              { label: "Public name", value: <Field label="Public name" value={info.publicName ?? ""} />, hide: info.publicName === null },
              { label: "Boot", value: <Field label="Boot" value={info.boot} />, copy: info.boot, mono: true },
              ]}
            />
          </SectionCard>
          <SectionCard title="Uptime" icon={<Clock />}>
            <FactTable
            items=
              {[
              { label: "Started", value: <Field label="Started" value={formatDate(info.startedAt)} /> },
              { label: "Uptime", value: <Field label="Uptime" value={formatUptime(info.uptimeSeconds)} /> },
              ]}
            />
          </SectionCard>
          <SectionCard title="Connections" icon={<Network />} className="xl:col-span-2">
            <StatStrip
              tiles={TILES.map((tile) => ({ key: tile.key, label: tile.label, value: <span data-server-field={`${tile.label} connections`}>{info.connections[tile.key]}</span> }))}
            />
          </SectionCard>
          <SectionCard title="Registry" icon={<Database />} className="xl:col-span-2">
            <FactTable
            items=
              {[
              { label: "Users", value: <Field label="Users" value={String(info.counts.users)} /> },
              { label: "Vehicles", value: <Field label="Vehicles" value={String(info.counts.vehicles)} /> },
              { label: "Vehicles online", value: <Field label="Vehicles online" value={String(info.counts.vehiclesOnline)} /> },
              { label: "Live entries", value: <Field label="Live entries" value={String(info.counts.liveEntries)} /> },
              ]}
            />
          </SectionCard>
          <SectionCard title="Counters" icon={<TriangleAlert />} className="xl:col-span-2">
            <FactTable
            items=
              {[
              ...COUNTERS.map((counter) => (
                {
                label: counter.label,
                value: (
                  <span className="flex items-center gap-2">
                    <Field label={counter.label} value={String(info.counters[counter.key])} />
                    {info.counters[counter.key] > 0 ? <StatusBadge tone="warn" icon={<TriangleAlert />}>above zero</StatusBadge> : null}
                  </span>
                  ),
                }
              )),
              ...(info.mqtt === null
                ? []
                : [
                  {
                  label: "MQTT listeners",
                  value: (
                    <Field
                    label="MQTT listeners"
                    // The contract: `port` or `tls_port` is 0 when that
                    // listener is off.
                    value={`${info.mqtt.port === 0 ? "off" : info.mqtt.port} · TLS ${info.mqtt.tlsPort === 0 ? "off" : info.mqtt.tlsPort}`}
                    />
                  ),
                  },
                ]),
              ]}
            />
          </SectionCard>
          <SectionCard
          title="Configuration"
          icon={<RefreshCw />}
          className="xl:col-span-2"
          action=
            {
            <Button
            type="button"
            disabled={busy}
            onClick={() =>
              {
              setConfirming(true);
              setReloadError(null);
              }}
            >
            Reload configuration
            </Button>
            }
          >
            <p className="text-sm text-muted-foreground">Re-reads the configuration file; what was applied and what the server warns about shows here.</p>
          </SectionCard>
        </CardGrid>
        )}
      <ConfirmDialog
      open={confirming}
      title="Reload configuration"
      body="Reload the server configuration? Listeners that change come down and come back up."
      confirmLabel="Confirm reload"
      busy={busy}
      onConfirm={() => void reload()}
      onCancel={() =>
        {
        setConfirming(false);
        setReloadError(null);
        }}
      />
    </div>
    );
  }
