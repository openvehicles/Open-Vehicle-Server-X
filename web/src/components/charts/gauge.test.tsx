// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { Gauge, formatGaugeValue, zoneTone } from "./gauge";

// The gauge suite pins the meter semantics: the clamped value in the
// `role="meter"` attributes, the empty gauge for a missing value, the zone
// tone, and the standalone helpers behind both charts.

afterEach(cleanup);

it("is a meter with the clamped value", () =>
  {
  render(<Gauge value={86.4} min={0} max={100} unit="%" label="State of charge" />);
  const meter = screen.getByRole("meter", { name: "State of charge" });
  expect(meter.getAttribute("aria-valuemin")).toBe("0");
  expect(meter.getAttribute("aria-valuemax")).toBe("100");
  expect(meter.getAttribute("aria-valuenow")).toBe("86.4");
  expect(screen.getByText("86.4")).toBeTruthy();
  expect(screen.getByText("%")).toBeTruthy();
  });

it("clamps an out-of-range value", () =>
  {
  render(<Gauge value={150} min={0} max={100} label="State of charge" />);
  expect(screen.getByRole("meter", { name: "State of charge" }).getAttribute("aria-valuenow")).toBe("100");
  cleanup();
  render(<Gauge value={-5} min={0} max={100} label="State of charge" />);
  expect(screen.getByRole("meter", { name: "State of charge" }).getAttribute("aria-valuenow")).toBe("0");
  });

it("a missing value renders as an empty gauge", () =>
  {
  render(<Gauge value={null} min={0} max={100} unit="kW" label="Charging power" />);
  const meter = screen.getByRole("meter", { name: "Charging power" });
  expect(meter.getAttribute("aria-valuenow")).toBeNull();
  expect(meter.getAttribute("data-tone")).toBe("offline");
  // The dash and the unit read as one phrase, with the space in the text.
  expect(meter.textContent).toContain("— kW");
  });

it("the zone holding the value sets the tone", () =>
  {
  const zones = [{ to: 15, tone: "error" as const }, { to: 30, tone: "warn" as const }, { to: 100, tone: "ok" as const }];
  render(<Gauge value={10} min={0} max={100} label="SOC" zones={zones} />);
  expect(screen.getByRole("meter", { name: "SOC" }).getAttribute("data-tone")).toBe("error");
  cleanup();
  render(<Gauge value={22} min={0} max={100} label="SOC" zones={zones} />);
  expect(screen.getByRole("meter", { name: "SOC" }).getAttribute("data-tone")).toBe("warn");
  cleanup();
  render(<Gauge value={92} min={0} max={100} label="SOC" zones={zones} />);
  expect(screen.getByRole("meter", { name: "SOC" }).getAttribute("data-tone")).toBe("ok");
  });

it("zoneTone and formatGaugeValue behave standalone", () =>
  {
  expect(zoneTone(15, 0, 100, [{ to: 15, tone: "error" }, { to: 100, tone: "ok" }])).toBe("error");
  expect(zoneTone(15.5, 0, 100, [{ to: 15, tone: "error" }, { to: 100, tone: "ok" }])).toBe("ok");
  expect(zoneTone(50, 0, 100)).toBe("primary");
  expect(formatGaugeValue(86)).toBe("86");
  expect(formatGaugeValue(86.44)).toBe("86.4");
  });
