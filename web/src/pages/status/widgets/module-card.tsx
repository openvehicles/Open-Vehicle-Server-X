// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { RadioTower } from "lucide-react";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import type { MetricBag } from "../../../lib/metrics";
import { allStale, durationFromSeconds, formatBytes, readConnection, textOf, WIDGET_METRICS } from "../../../lib/status-model";
import { peerLabel } from "../../uplink";

// `s.v2.connected` and `s.v3.connected` are the module's own report of its
// link to a server (the firmware's "V2 (MP) server connected"), not this
// server's connection — that one is the card's Online badge. "Connected"
// reads clearer than a bare Yes.
function linkText(value: boolean | null): string
  {
  if (value === null)
    {
    return "";
    }
  return value ? "Connected" : "Not connected";
  }

// Widget 10: the uplink and the module. The connection facts come from
// the vehicle document; `disconnected_at` is only sent by newer servers
// (G2), so an offline vehicle falls back to "Last seen" from
// `last_message_at` and never invents a disconnect time.
export function ModuleCard({ m, connection, className }: { m: MetricBag; connection: unknown; className?: string })
  {
  const stale = allStale(m, WIDGET_METRICS.module);
  const conn = readConnection(connection);
  return (
    <SectionCard
      title="Connection and module"
      icon={<RadioTower />}
      className={className}
      action=
        {stale
          ? <StatusBadge tone="warn">Stale</StatusBadge>
          : <StatusBadge tone={conn.online ? "ok" : "offline"}>{conn.online ? "Online" : "Offline"}</StatusBadge>}
      >
      <FactTable
        items=
          {[
          { label: "Address", value: conn.address },
          { label: "Interface", value: conn.kind === "" || conn.kind === "none" ? "" : peerLabel(conn.kind) },
          { label: "Firmware", value: m.str("m.version") },
          { label: "Hardware", value: m.str("m.hardware") },
          { label: "GSM signal", value: textOf(m, "m.net.sq") },
          { label: "Network", value: m.str("m.net.provider") },
          { label: "Free memory", value: formatBytes(m.num("m.freeram")) },
          { label: "Up time", value: durationFromSeconds(m.num("m.monotonic")) },
          { label: "V2 server link", value: linkText(m.bool("s.v2.connected")) },
          { label: "MQTT server link", value: linkText(m.bool("s.v3.connected")) },
          ]}
        />
    </SectionCard>
    );
  }
