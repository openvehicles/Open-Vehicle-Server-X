// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { Route } from "lucide-react";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import type { MetricBag } from "../../../lib/metrics";
import { allStale, durationFromSeconds, textOf, WIDGET_METRICS } from "../../../lib/status-model";

// Widget 8: trip and odometer facts. Rendered when the odometer or the
// trip meter exists.
export function TripCard({ m, className }: { m: MetricBag; className?: string })
  {
  if (!m.has("v.p.odometer") && !m.has("v.p.trip"))
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.trip);
  return (
    <SectionCard
      title="Trip and odometer"
      icon={<Route />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <FactTable
        items=
          {[
          { label: "Odometer", value: textOf(m, "v.p.odometer") },
          { label: "Trip", value: textOf(m, "v.p.trip") },
          { label: "Speed", value: textOf(m, "v.p.speed") },
          { label: "Consumption", value: textOf(m, "v.b.consumption") },
          { label: "Energy used", value: textOf(m, "v.b.energy.used") },
          { label: "Energy recovered", value: textOf(m, "v.b.energy.recd") },
          { label: "Drive time", value: durationFromSeconds(m.num("v.e.drivetime")) },
          { label: "Park time", value: durationFromSeconds(m.num("v.e.parktime")) },
          { label: "Service range", value: textOf(m, "v.e.serv.range") },
          { label: "Service time", value: textOf(m, "v.e.serv.time") },
          ]}
        />
    </SectionCard>
    );
  }
