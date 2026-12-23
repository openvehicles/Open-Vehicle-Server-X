// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 4: the auxiliary 12 V battery. Gauge 10-15 V with the red zone
// below 11.8 and amber below 12.2, reference and current, the
// under-voltage alert as a badge, and the DC-DC and aux flags.

import { Battery } from "lucide-react";
import { Gauge } from "@/components/charts/gauge";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { allStale, textOf, TWELVE_VOLT_ZONES, WIDGET_METRICS } from "../../../lib/status-model";
import type { MetricBag } from "../../../lib/metrics";

// "Yes"/"No" text for a boolean flag; empty when not reported.
function yesNo(value: boolean | null): string
  {
  if (value === null)
    {
    return "";
    }
  return value ? "Yes" : "No";
  }

// The 12 V battery card: the voltage gauge, the reference and current
// facts, and the under-voltage alert badge.
export function TwelveVoltCard({ m, className }: { m: MetricBag; className?: string })
  {
  if (!m.has("v.b.12v.voltage"))
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS["twelve-volt"]);
  const alert = m.bool("v.b.12v.voltage.alert");
  return (
    <SectionCard
      title="12 V battery"
      icon={<Battery />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <div className="flex flex-col gap-4 sm:flex-row sm:items-start">
        <Gauge value={m.num("v.b.12v.voltage")} min={10} max={15} unit="V" label="12 V battery" zones={TWELVE_VOLT_ZONES} size={160} />
        <div className="min-w-0 flex-1">
          <FactTable
          items=
            {[
            { label: "Reference", value: textOf(m, "v.b.12v.voltage.ref") },
            { label: "Current", value: textOf(m, "v.b.12v.current") },
            { label: "DC-DC charging", value: yesNo(m.bool("v.e.charging12v")) },
            { label: "Aux on", value: yesNo(m.bool("v.e.aux12v")) },
            ]}
          />
        </div>
      </div>
      {alert === true ? <div><StatusBadge tone="error">Under-voltage alert</StatusBadge></div> : null}
    </SectionCard>
    );
  }
