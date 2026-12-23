// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { formatGaugeValue, toneColor, zoneTone, type MeterTone } from "./gauge";

// A horizontal bar with a marker/zone: tyre pressures around the
// vehicle's mean, state of health, the registry meters. It is a meter
// like the gauge: the `role="meter"` attributes carry the clamped value
// and `data-tone` names the zone colour.
export function BarMeter({ value, min, max, label, unit, zones, mean, height = 8, className }: {
  value: number | null;
  min: number;
  max: number;
  label: string;
  unit?: string;
  zones?: { to: number; tone: MeterTone }[];
  mean?: number;
  height?: number;
  className?: string;
  })
  {
  const clamped = value === null || !Number.isFinite(value) ? null : Math.min(max, Math.max(min, value));
  const pct = clamped === null ? 0 : max > min ? ((clamped - min) / (max - min)) * 100 : 0;
  const tone = clamped === null ? "offline" : zoneTone(clamped, min, max, zones);
  const meanPct = mean === undefined || !Number.isFinite(mean) ? null : Math.min(100, Math.max(0, max > min ? ((mean - min) / (max - min)) * 100 : 0));
  return (
    <div className={className}>
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={clamped ?? undefined}
        data-tone={tone}
        className="relative w-full overflow-hidden rounded-full bg-muted"
        style={{ height }}
      >
        {clamped === null ? null : (
          <div className="h-full rounded-full" style={{ width: `${pct}%`, background: toneColor(tone) }} />
          )}
        {meanPct === null ? null : (
          <div
            className="absolute top-0 h-full w-0.5 bg-foreground/60"
            style={{ left: `calc(${meanPct}% - 1px)` }}
          />
          )}
      </div>
      {clamped === null ? null : (
        <div className="mt-1 text-xs text-muted-foreground">
          {formatGaugeValue(clamped)}{unit ? ` ${unit}` : ""}
        </div>
        )}
    </div>
    );
  }
