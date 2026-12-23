// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 3: the charge session. Rendered only when the vehicle reports
// `v.c.state` or `v.c.charging`. While charging it shows the power gauge
// and the session facts; otherwise the last-charge facts and "Not charging".
// "Charging" is `isCharging`, the same rule the summary tile and the header
// state word use: a finished state wins over the module's charging flag.
// A stale `v.c.power` is not the current power, so the gauge reads 0 kW
// unless the vehicle is actually charging.

import { PlugZap, Zap } from "lucide-react";
import { Gauge, formatGaugeValue } from "@/components/charts/gauge";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { chargeText } from "../../../lib/metrics";
import type { MetricBag } from "../../../lib/metrics";
import { allStale, durationText, isCharging, textOf, WIDGET_METRICS } from "../../../lib/status-model";

const CHARGE_MIN_POWER_KW = 22;

// The charging card: the power gauge and charge-session facts, or the
// last-charge state when the vehicle is not charging.
export function ChargingCard({ m, className }: { m: MetricBag; className?: string })
  {
  if (!m.has("v.c.state") && !m.has("v.c.charging"))
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.charging);
  const charging = isCharging(m);
  const label = chargeText(m.str("v.c.state"), m.str("v.c.substate"));
  const power = charging === true ? m.num("v.c.power") : 0;
  const powerText = power === null ? "— kW" : `${formatGaugeValue(power)} kW`;
  const badge = charging === true
    ? { tone: "charging" as const, text: label === "" ? "Charging" : label }
    : label === "" && charging === null
      ? null
      : { tone: "offline" as const, text: charging === false && label === "" ? "Not charging" : label };
  return (
    <SectionCard
      title="Charging"
      icon={<PlugZap />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <div className="flex flex-col gap-4 sm:flex-row sm:items-start" data-gauge-row>
        {/* The gauge sits at the top of its column, level with the first
            table row. Mode and the state badge are the first rows of that
            table, not a separate block above the gauge. */}
        <Gauge value={power} min={0} max={CHARGE_MIN_POWER_KW} unit="kW" label="Charging power" size={160} />
        <span className="sr-only" data-charge-power>{powerText}</span>
        <div className="min-w-0 flex-1">
          <FactTable
            items=
              {[
              { label: "State", value: badge === null ? "" : <StatusBadge tone={badge.tone} icon={<Zap />}>{badge.text}</StatusBadge> },
              { label: "Mode", value: m.str("v.c.mode") },
              { label: "Type", value: m.str("v.c.type") },
              { label: "Voltage", value: textOf(m, "v.c.voltage") },
              { label: "Current", value: textOf(m, "v.c.current") },
              { label: "Limit", value: textOf(m, "v.c.climit") },
              { label: "Session energy", value: textOf(m, "v.c.kwh") },
              { label: "Grid energy", value: textOf(m, "v.c.kwh.grid") },
              { label: "Time to full", value: durationText(m.num("v.c.duration.full")) },
              { label: "Time to SOC limit", value: durationText(m.num("v.c.duration.soc")) },
              { label: "Time to range", value: durationText(m.num("v.c.duration.range")) },
              { label: "Target SOC", value: textOf(m, "v.c.limit.soc") },
              { label: "Charger temp", value: textOf(m, "v.c.temp") },
              { label: "Efficiency", value: textOf(m, "v.c.efficiency") },
              ]}
            />
        </div>
      </div>
    </SectionCard>
    );
  }
