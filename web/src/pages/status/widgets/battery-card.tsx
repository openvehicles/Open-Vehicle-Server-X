// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { BatteryCharging } from "lucide-react";
import { BarMeter } from "@/components/charts/bar-meter";
import { Gauge } from "@/components/charts/gauge";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { allStale, SOC_ZONES, textOf, WIDGET_METRICS } from "../../../lib/status-model";
import type { MetricBag } from "../../../lib/metrics";

// A long vector (cell temperatures, cell voltages) truncated for the
// row, with the full text in the title.
function Short({ text, max = 32 }: { text: string; max?: number })
  {
  if (text.length <= max)
    {
    return <span>{text}</span>;
    }
  return <span title={text}>{`${text.slice(0, max - 1)}…`}</span>;
  }

// Widget 2: the traction battery. The SOC gauge with its zones, the pack
// facts, the health meter and the cell sub-row. Only rendered when
// `v.b.soc` exists.
export function BatteryCard({ m, className }: { m: MetricBag; className?: string })
  {
  if (!m.has("v.b.soc"))
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.battery);
  const soh = m.num("v.b.soh");
  const vmin = m.str("v.b.c.voltage.min");
  const vmax = m.str("v.b.c.voltage.max");
  const tmin = m.str("v.b.c.temp.min");
  const tmax = m.str("v.b.c.temp.max");
  return (
    <SectionCard
      title="Battery"
      icon={<BatteryCharging />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <div className="flex flex-col gap-4 sm:flex-row sm:items-start">
        {/* Top-aligned with the first table row: a centred gauge floats
            once the table grows taller than it. */}
        {/* data-tile="soc": the e2e UI check reads the live SOC here. */}
        <div data-tile="soc" className="shrink-0">
          <Gauge value={m.num("v.b.soc")} min={0} max={100} unit="%" label="State of charge" zones={SOC_ZONES} size={160} />
        </div>
        <div className="min-w-0 flex-1">
          <FactTable
            items=
              {[
              { label: "Range (est)", value: textOf(m, "v.b.range.est") },
              { label: "Range (ideal)", value: textOf(m, "v.b.range.ideal") },
              { label: "Full range", value: textOf(m, "v.b.range.full") },
              { label: "Pack voltage", value: textOf(m, "v.b.voltage") },
              { label: "Pack current", value: textOf(m, "v.b.current") },
              { label: "Pack power", value: textOf(m, "v.b.power") },
              { label: "Capacity", value: textOf(m, "v.b.capacity") },
              { label: "Pack temp", value: textOf(m, "v.b.temp") },
              {
                label: "Health",
                // The bar's label carries the percentage; it is not
                // repeated as a value beside it (round ui7, item 8).
                value: soh === null ? "" : (
                  <span className="flex items-center gap-3" title="State of health (v.b.soh)">
                    <BarMeter value={soh} min={0} max={100} label="State of health" unit="%" className="w-40" />
                  </span>
                  ),
                },
              ]}
            />
        </div>
      </div>
      {vmin !== "" || vmax !== "" || tmin !== "" || tmax !== "" ? (
        <div className="rounded-lg border px-3 py-2">
          <p className="mb-1 text-sm text-muted-foreground">Cells</p>
          <FactTable
            items=
              {[
              {
                label: "Voltage min/max",
                value:
                  vmin !== "" && vmax !== ""
                    ? <span className="tabular-nums"><Short text={vmin} /> – <Short text={vmax} /> V</span>
                    : vmin !== "" ? <span className="tabular-nums"><Short text={vmin} /> V</span> : "",
              },
              {
                label: "Temp min/max",
                value:
                  tmin !== "" && tmax !== ""
                    ? <span className="tabular-nums"><Short text={tmin} /> – <Short text={tmax} /> °C</span>
                    : tmin !== "" ? <span className="tabular-nums"><Short text={tmin} /> °C</span> : "",
              },
              ]}
            />
        </div>
        ) : null}
    </SectionCard>
    );
  }
