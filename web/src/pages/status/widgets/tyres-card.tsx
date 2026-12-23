// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 7: the four tyre pressures in a car layout, each tile a meter
// on the shared 180-300 kPa scale zoned around the vehicle's mean, with
// psi and bar in the tooltip, the tyre temperature when reported, and
// the overall health and alert. Hidden when none of the four pressures
// exists.

import { CircleGauge } from "lucide-react";
import { BarMeter } from "@/components/charts/bar-meter";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import type { MetricBag } from "../../../lib/metrics";
import { allStale, barOf, psiOf, tyreOutliers, tyrePressure, TYRE_MAX, TYRE_MIN, TYRE_NAMES, WIDGET_METRICS } from "../../../lib/status-model";
import type { TyreCorner } from "../../../lib/status-model";

const CORNER_LABELS: Record<TyreCorner, string> =
  {
  fl: "Front left",
  fr: "Front right",
  rl: "Rear left",
  rr: "Rear right",
  };

// The tyre card: four pressure meter tiles in the car layout, with the
// tyre alert badge.
export function TyresCard({ m, className }: { m: MetricBag; className?: string })
  {
  const pressures = TYRE_NAMES.map((corner) => tyrePressure(m, corner));
  if (pressures.every((pressure) => pressure === null))
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.tyres);
  const outliers = tyreOutliers(m);
  const alert = m.bool("v.t.alert");
  return (
    <SectionCard
      title="Tyres"
      icon={<CircleGauge />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <div className="grid grid-cols-2 gap-3" data-tyre-tiles>
        {TYRE_NAMES.map((corner, index) =>
          {
          const pressure = pressures[index]!;
          const temp = m.str(`v.tp.${corner}.t`);
          const outlier = outliers.includes(corner);
          return (
            <div
              key={corner}
              data-corner={corner}
              data-outlier={outlier ? "true" : undefined}
              className="rounded-lg border px-3 py-2"
              title={pressure === null ? undefined : `${pressure} kPa · ${psiOf(pressure)} psi · ${barOf(pressure)} bar`}
              >
              <p className="mb-1 text-sm text-muted-foreground">
                {CORNER_LABELS[corner]}
                {temp === "" ? "" : <span className="ml-2 tabular-nums">{temp} °C</span>}
              </p>
              <BarMeter
                value={pressure}
                min={TYRE_MIN}
                max={TYRE_MAX}
                label={`${CORNER_LABELS[corner]} tyre pressure`}
                unit="kPa"
                zones={outlier ? undefined : [{ to: TYRE_MAX, tone: "ok" }]}
                />
            </div>
            );
          })}
      </div>
      {alert === true ? <div><StatusBadge tone="error">Tyre alert</StatusBadge></div> : null}
    </SectionCard>
    );
  }
