// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { RadialBar, RadialBarChart, PolarAngleAxis } from "recharts";

export type MeterTone = "ok" | "warn" | "error" | "offline" | "charging";

// The fill colour of a tone, straight from the status tokens.
export function toneColor(tone: MeterTone | "primary"): string
  {
  if (tone === "primary")
    {
    return "var(--primary)";
    }
  return `var(--status-${tone})`;
  }

// Which zone a value falls in. Zones are cumulative breakpoints in value
// units: [{ to: 15, tone: "error" }, { to: 30, tone: "warn" }, { to: 100, tone: "ok" }]
// means red below 15, amber below 30, green above.
export function zoneTone(value: number, min: number, max: number, zones?: { to: number; tone: MeterTone }[]): MeterTone | "primary"
  {
  if (zones === undefined || zones.length === 0)
    {
    return "primary";
    }
  const clamped = Math.min(max, Math.max(min, value));
  for (const zone of zones)
    {
    if (clamped <= zone.to)
      {
      return zone.tone;
      }
    }
  return zones[zones.length - 1]!.tone;
  }

// The value text: whole numbers stay whole, the rest keep one decimal.
export function formatGaugeValue(value: number): string
  {
  if (Number.isInteger(value))
    {
    return String(value);
    }
  return String(Math.round(value * 10) / 10);
  }

// A half-ring gauge with the value in the centre. It is a meter: the
// `role="meter"` attributes carry the clamped value, and `data-tone`
// names the zone colour so tests and colour-blind users' text labels
// agree.
export function Gauge({ value, min, max, unit, label, zones, size = 140 }: {
  value: number | null;
  min: number;
  max: number;
  unit?: string;
  label: string;
  zones?: { to: number; tone: MeterTone }[];
  size?: number;
  })
  {
  const clamped = value === null || !Number.isFinite(value) ? null : Math.min(max, Math.max(min, value));
  const pct = clamped === null ? 0 : max > min ? ((clamped - min) / (max - min)) * 100 : 0;
  const tone = clamped === null ? "offline" : zoneTone(clamped, min, max, zones);
  return (
    <div
      role="meter"
      aria-label={label}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={clamped ?? undefined}
      data-tone={tone}
      className="inline-flex flex-col items-center self-start"
    >
      <div className="relative" style={{ width: size, height: Math.round(size * 0.72) }}>
        <RadialBarChart
          width={size}
          height={Math.round(size * 0.72)}
          cy="82%"
          innerRadius="66%"
          outerRadius="100%"
          startAngle={180}
          endAngle={0}
          data={[{ name: "value", value: pct }]}
        >
          <PolarAngleAxis type="number" domain={[0, 100]} angleAxisId={0} tick={false} />
          <RadialBar
            dataKey="value"
            background={{ fill: "var(--muted)" }}
            cornerRadius={4}
            fill={toneColor(tone)}
            isAnimationActive={false}
          />
        </RadialBarChart>
        <div className="pointer-events-none absolute inset-x-0 bottom-0 text-center">
          <span className="text-xl font-semibold">{clamped === null ? "—" : formatGaugeValue(clamped)}</span>
          {/* The dash and the unit are one phrase ("— kW"), so the space is
              part of the text rather than a margin that can collapse. */}
          {unit ? <span className="text-xs text-muted-foreground">{` ${unit}`}</span> : null}
        </div>
      </div>
      <div className="text-xs text-muted-foreground">{label}</div>
    </div>
    );
  }
