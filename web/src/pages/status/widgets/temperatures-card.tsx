// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 5: the temperature meters on one shared -20 to 80 °C scale,
// only the rows the vehicle reports. The cabin row carries the set point
// when the vehicle gives one.

import { Thermometer } from "lucide-react";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import { toneColor, zoneTone } from "@/components/charts/gauge";
import { allStale, TEMP_MAX, TEMP_MIN, TEMP_NAMES, WIDGET_METRICS } from "../../../lib/status-model";
import type { MetricBag } from "../../../lib/metrics";

const LABELS: Record<string, string> =
  {
  "v.e.temp": "Ambient",
  "v.e.cabintemp": "Cabin",
  "v.b.temp": "Battery",
  "v.m.temp": "Motor",
  "v.i.temp": "Inverter",
  "v.c.temp": "Charger",
  };

// The bar and its reading on one line, so the temperatures card is a
// FactTable like every other facts card.
function TempValue({ value, label }: { value: number | null; label: string })
  {
  const clamped = value === null || !Number.isFinite(value) ? null : Math.min(TEMP_MAX, Math.max(TEMP_MIN, value));
  const pct = clamped === null ? 0 : ((clamped - TEMP_MIN) / (TEMP_MAX - TEMP_MIN)) * 100;
  const tone = clamped === null ? "offline" : zoneTone(clamped, TEMP_MIN, TEMP_MAX);
  const text = value === null ? "—" : `${value} °C`;
  return (
    <span className="flex items-center gap-3">
      <span
        role="meter"
        aria-label={`${label} temperature`}
        aria-valuemin={TEMP_MIN}
        aria-valuemax={TEMP_MAX}
        aria-valuenow={clamped ?? undefined}
        data-tone={tone}
        className="relative h-2 w-40 shrink-0 overflow-hidden rounded-full bg-muted"
      >
        {clamped === null ? null : <span className="block h-full rounded-full" style={{ width: `${pct}%`, background: toneColor(tone) }} />}
      </span>
      <span className="tabular-nums">{text}</span>
    </span>
    );
  }

// The temperatures card: one metered row per reported temperature on the
// shared scale.
export function TemperaturesCard({ m, className }: { m: MetricBag; className?: string })
  {
  const present = TEMP_NAMES.filter((name) => m.has(name));
  if (present.length === 0)
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.temperatures);
  return (
    <SectionCard
      title="Temperatures"
      icon={<Thermometer />}
      className={className}
      action={stale ? <StatusBadge tone="warn">Stale</StatusBadge> : undefined}
      >
      <FactTable
        items={present.map((name) =>
          {
          const label = LABELS[name] ?? name;
          const setpoint = name === "v.e.cabintemp" && m.has("v.e.cabinsetpoint")
            ? ` (set ${m.str("v.e.cabinsetpoint")} °C)`
            : "";
          return {
            label: `${label}${setpoint}`,
            value: <span data-temp={name}><TempValue value={m.num(name)} label={label} /></span>,
            };
          })}
      />
    </SectionCard>
    );
  }
