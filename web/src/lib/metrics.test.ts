// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the MetricBag read view and the two formatting helpers (withUnit,
// chargeText) over hand-built metric rows.

import { expect, it } from "vitest";
import type { Row } from "../rpc";
import { chargeText, readMetrics, withUnit } from "./metrics";

const rows: Row[] =
  [
  { name: "v.b.soc", value: 86.5, updated: "2026-12-13T10:00:00Z", stale: false },
  { name: "v.b.range.est", value: "212", updated: "2026-12-13T10:00:00Z" },
  { name: "v.c.charging", value: "yes", updated: "2026-12-13T10:00:00Z", stale: true },
  { name: "v.e.locked", value: true, updated: "2026-12-13T10:00:00Z" },
  { name: "v.e.on", value: "no", updated: "2026-12-13T10:00:00Z" },
  { name: "v.d.front", value: "open", updated: "2026-12-13T10:00:00Z" },
  { name: "broken", value: "abc", updated: "2026-12-13T10:00:00Z" },
  ];

it("num reads numbers and refuses the rest", () =>
  {
  const m = readMetrics(rows);
  expect(m.num("v.b.soc")).toBe(86.5);
  expect(m.num("v.b.range.est")).toBe(212);
  expect(m.num("broken")).toBeNull();
  expect(m.num("v.b.missing")).toBeNull();
  });

it("str reads every value as text", () =>
  {
  const m = readMetrics(rows);
  expect(m.str("v.b.soc")).toBe("86.5");
  expect(m.str("v.c.charging")).toBe("yes");
  expect(m.str("v.b.missing")).toBe("");
  });

it("bool reads the truthy and falsy spellings", () =>
  {
  const m = readMetrics(rows);
  expect(m.bool("v.c.charging")).toBe(true);
  expect(m.bool("v.e.on")).toBe(false);
  expect(m.bool("v.e.locked")).toBe(true);
  expect(m.bool("v.d.front")).toBeNull();
  expect(m.bool("v.b.missing")).toBeNull();
  });

it("has, updated and stale report the row state", () =>
  {
  const m = readMetrics(rows);
  expect(m.has("v.b.soc")).toBe(true);
  expect(m.has("v.b.missing")).toBe(false);
  expect(m.updated("v.b.soc")).toBe("2026-12-13T10:00:00Z");
  expect(m.updated("v.b.missing")).toBe("");
  expect(m.stale("v.c.charging")).toBe(true);
  expect(m.stale("v.b.soc")).toBe(false);
  });

it("withUnit keeps the dash for absent values", () =>
  {
  expect(withUnit("86.5", "%")).toBe("86.5 %");
  expect(withUnit("", "%")).toBe("—");
  expect(withUnit("—", "%")).toBe("—");
  });

it("chargeText appends a different substate in brackets", () =>
  {
  expect(chargeText("Charging", "Topping")).toBe("Charging (Topping)");
  expect(chargeText("Charging", "Charging")).toBe("Charging");
  expect(chargeText("Charging", "")).toBe("Charging");
  expect(chargeText("Charging", "—")).toBe("Charging");
  });
