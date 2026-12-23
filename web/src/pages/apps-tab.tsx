// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 "Apps": the app peers attached to the vehicle, one table
// (`vehicle.apps.list`, live). A peer of kind `web` is this web UI's own
// browser (decision 20): its interface reads "Web browser", its client is
// the browser and operating system from `user_agent`, and the caller's own
// socket carries a "This browser" badge. A server that predates `kind`
// omits it, and those rows stay "WebSocket" with a dash for the client, as
// before. Batch clients are not listed — the empty page says so.

import { useMemo, useState } from "react";
import { Smartphone } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { EmptyState } from "@/components/empty-state";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";
import { Toolbar } from "@/components/toolbar";
import type { Row } from "../rpc";
import { clientIdentity } from "../lib/user-agent";
import { relativePhrase, useNow } from "../lib/time";
import { peerLabel } from "./uplink";

// The interfaces the contract's AppPeer enum lists, in display order.
const INTERFACES = ["mp", "mp-ws", "mqtt", "http-v1", "ws-v2"] as const;

// The string member named, or "" when the row does not carry it.
function textOf(row: Row, name: string): string
  {
  const value = row[name];
  return typeof value === "string" ? value : "";
  }

// The peer's decision-20 kind, "" when the server predates it.
function kindOf(row: Row): string
  {
  return textOf(row, "kind");
  }

// Whether the list carries the decision-20 `kind` member. One known row is
// enough: the server sends it on every peer or on none.
export function peersHaveKind(peers: Row[]): boolean
  {
  return peers.some((peer) => kindOf(peer) === "app" || kindOf(peer) === "web");
  }

// The rows of kind `app`: the apps attached to the vehicle.
export function appPeerCount(peers: Row[]): number
  {
  return peers.filter((peer) => kindOf(peer) === "app").length;
  }

// The rows of kind `web`: browsers, including this one.
export function browserPeerCount(peers: Row[]): number
  {
  return peers.filter((peer) => kindOf(peer) === "web").length;
  }

// The header stat tile and this tab count the same rows. The value is the
// app count alone; the browser count, when there is one, is the tile's
// note. Without `kind` the tile is the plain row count, never the module's
// `app_count`, which does not count this browser.
export function appsTile(peers: Row[]): { value: string; note?: string }
  {
  if (!peersHaveKind(peers))
    {
    return { value: String(peers.length) };
    }
  const apps = appPeerCount(peers);
  const browsers = browserPeerCount(peers);
  return {
    value: String(apps),
    note: browsers === 0 ? undefined : browsers === 1 ? "1 browser" : `${browsers} browsers`,
    };
  }

// The tile's value alone, for callers that show only the number.
export function appsTileValue(peers: Row[]): string
  {
  return appsTile(peers).value;
  }

// "Connected for": the bare duration since the peer attached. A short
// connection ticks every second; a longer one shares the 30 s clock.
function Duration({ from }: { from: string })
  {
  const period = Math.abs(Date.now() - Date.parse(from)) < 60000 ? 1000 : 30000;
  const now = useNow(period);
  const phrase = relativePhrase(from, now, "since");
  if (from === "" || phrase === "")
    {
    return <span title="Not reported">—</span>;
    }
  return <span>{phrase}</span>;
  }

// The interface column. A web browser is labelled as one; without `kind`
// the old labels stand.
function interfaceCell(row: Row)
  {
  if (kindOf(row) === "web")
    {
    return "Web browser";
    }
  return peerLabel(textOf(row, "interface"));
  }

// A web browser reads "<Browser> on <OS>" from its user agent, with a
// badge on the caller's own socket. Any other peer keeps the client name
// and version it sent, or a dash when it sent neither.
function clientCell(row: Row)
  {
  if (kindOf(row) === "web")
    {
    const identity = clientIdentity(textOf(row, "user_agent"));
    return (
      <span className="flex items-center gap-2">
        <span className="truncate text-sm" title={textOf(row, "user_agent")}>{identity.label}</span>
        {row.current === true ? <Badge data-this-browser>This browser</Badge> : null}
      </span>
      );
    }
  const name = textOf(row, "client_name");
  const version = textOf(row, "client_version");
  if (name === "" && version === "")
    {
    return <span className="text-muted-foreground">—</span>;
    }
  return <span className="truncate text-sm">{version === "" ? name : name === "" ? version : `${name} ${version}`}</span>;
  }

// The Apps tab page: the peer table with its chips, and the empty state.
export function AppsTab({ peers, error }: { peers: Row[]; error?: string | null })
  {
  const [group, setGroup] = useState<string | null>(null);
  const [iface, setIface] = useState<string | null>(null);
  const known = peersHaveKind(peers);
  const present = useMemo(() =>
    {
    const seen = new Set(peers.map((peer) => textOf(peer, "interface")));
    const listed = INTERFACES.filter((name) => seen.has(name));
    const extra = [...seen].filter((name) => name !== "" && !INTERFACES.includes(name as typeof INTERFACES[number]));
    return [...listed, ...extra];
    }, [peers]);
  const shown = peers.filter((peer) =>
    {
    if (known && group === "app" && kindOf(peer) !== "app")
      {
      return false;
      }
    if (known && group === "web" && kindOf(peer) !== "web")
      {
      return false;
      }
    return iface === null || textOf(peer, "interface") === iface;
    });
  const columns: DataTableColumn<Row>[] =
    [
    { key: "interface", header: "Interface", cell: interfaceCell },
    { key: "client", header: "Client", cell: clientCell, className: "max-w-56" },
    { key: "address", header: "Address", cell: (row) => textOf(row, "address") === "" ? <span title="Not reported">—</span> : textOf(row, "address") },
    { key: "connected_at", header: "Connected", cell: (row) => <RelativeTime at={textOf(row, "connected_at")} style="ago" empty="—" /> },
    { key: "for", header: "Connected for", cell: (row) => <Duration from={textOf(row, "connected_at")} /> },
    { key: "last_message_at", header: "Last message", cell: (row) => <RelativeTime at={textOf(row, "last_message_at")} style="ago" empty="—" /> },
    ];
  const chips = known
    ? [
      { key: "all", label: "All", pressed: group === null && iface === null, onClick: () => { setGroup(null); setIface(null); } },
      { key: "app", label: "Apps", pressed: group === "app", onClick: () => { setGroup("app"); setIface(null); } },
      { key: "web", label: "Browsers", pressed: group === "web", onClick: () => { setGroup("web"); setIface(null); } },
      ]
    : [
      { key: "all", label: "All", pressed: iface === null, onClick: () => setIface(null) },
      ...present.map((name) => ({ key: name, label: peerLabel(name), pressed: iface === name, onClick: () => setIface(name) })),
      ];
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {error === null || error === undefined ? null : <p className="text-sm text-status-error">{error}</p>}
      {peers.length === 0 ? (
        <EmptyState
          icon={<Smartphone />}
          title="No apps connected."
          hint="Batch clients are not listed."
        />
        ) : (
        <>
          <Toolbar
            chipLabel={known ? "Show" : "Interface"}
            chips={chips}
          />
          <SectionCard title="Apps" icon={<Smartphone />}>
            <DataTable
              columns={columns}
              rows={shown}
              rowKey={(row) => textOf(row, "id") || textOf(row, "client_id") || String(shown.indexOf(row))}
              empty="No apps connected."
            />
          </SectionCard>
        </>
        )}
    </div>
    );
  }
