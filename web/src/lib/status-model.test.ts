// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the pure status-model functions (ui-plan §4 widgets) over
// hand-built MetricBags: gauge zones, ranges, charging, doors, tyres,
// distances and the widget list.

import { expect, it } from "vitest";
import { zoneTone } from "../components/charts/gauge";
import { readMetrics } from "./metrics";
import
  {
  distanceMetres,
  distanceText,
  doorStates,
  durationText,
  openDoors,
  rangeText,
  chargeAction,
  readConnection,
  SOC_ZONES,
  stateWord,
  isCharging,
  tyreOutliers,
  tyreZones,
  unitFor,
  widgetNames,
  } from "./status-model";
import type { Row } from "../rpc";

// A MetricBag from name/value pairs, the fixture every test builds on.
function bag(values: Record<string, string | number | boolean>)
  {
  const rows: Row[] = Object.entries(values).map(([name, value]) =>
    ({
    name,
    value: String(value),
    updated: "2026-12-17T10:00:00Z",
    stale: false,
    }));
  return readMetrics(rows);
  }

it("soc gauge zones: red below 15, amber below 30, green above", () =>
  {
  expect(zoneTone(10, 0, 100, SOC_ZONES)).toBe("error");
  expect(zoneTone(15, 0, 100, SOC_ZONES)).toBe("error");
  expect(zoneTone(20, 0, 100, SOC_ZONES)).toBe("warn");
  expect(zoneTone(30, 0, 100, SOC_ZONES)).toBe("warn");
  expect(zoneTone(31, 0, 100, SOC_ZONES)).toBe("ok");
  expect(zoneTone(100, 0, 100, SOC_ZONES)).toBe("ok");
  });

it("range falls back to ideal", () =>
  {
  expect(rangeText(bag({ "v.b.range.est": 231 }))).toBe("231 km");
  expect(rangeText(bag({ "v.b.range.ideal": 250 }))).toBe("250 km");
  expect(rangeText(bag({ "v.b.range.est": 231, "v.b.range.ideal": 250 }))).toBe("231 km");
  expect(rangeText(bag({}))).toBe("");
  });

it("charging state words", () =>
  {
  expect(stateWord(bag({ "v.c.charging": "yes" }))).toBe("Charging");
  expect(stateWord(bag({ "v.e.on": "yes" }))).toBe("Driving");
  expect(stateWord(bag({ "v.p.speed": 45 }))).toBe("Driving");
  expect(stateWord(bag({ "v.e.locked": "yes" }))).toBe("Locked");
  expect(stateWord(bag({ "v.e.locked": "no", "v.c.charging": "no" }))).toBe("Parked");
  expect(stateWord(bag({}))).toBe("");
  });

it("a finished charge state is not charging even when the flag says yes", () =>
  {
  // RALLY's real data: the flag stays true after the charge is done.
  const rally = bag({ "v.c.charging": "yes", "v.c.state": "done", "v.c.substate": "powerwait" });
  expect(isCharging(rally)).toBe(false);
  expect(stateWord(rally)).not.toBe("Charging");
  expect(chargeAction(rally)).toBe("start");
  // The states the firmware lists as not taking a charge.
  for (const state of ["done", "stopped", "stop", "timerwait", "powerwait", "prepare"])
    {
    expect(isCharging(bag({ "v.c.charging": "yes", "v.c.state": state }))).toBe(false);
    }
  // topping off and heating are still a charge, and the flag decides when
  // no state was reported.
  expect(isCharging(bag({ "v.c.charging": "yes", "v.c.state": "topoff" }))).toBe(true);
  expect(isCharging(bag({ "v.c.charging": "yes", "v.c.state": "heating" }))).toBe(true);
  expect(isCharging(bag({ "v.c.charging": "yes" }))).toBe(true);
  expect(isCharging(bag({ "v.c.charging": "no" }))).toBe(false);
  expect(isCharging(bag({}))).toBeNull();
  });

it("time to full formats minutes", () =>
  {
  expect(durationText(80)).toBe("1 h 20 min");
  expect(durationText(45)).toBe("45 min");
  expect(durationText(120)).toBe("2 h");
  expect(durationText(0)).toBe("0 min");
  expect(durationText(null)).toBe("");
  expect(durationText(-5)).toBe("");
  });

it("tyre outlier flagged", () =>
  {
  const even = bag({ "v.tp.fl.p": 240, "v.tp.fr.p": 242, "v.tp.rl.p": 238, "v.tp.rr.p": 241 });
  expect(tyreOutliers(even)).toEqual([]);
  const uneven = bag({ "v.tp.fl.p": 240, "v.tp.fr.p": 240, "v.tp.rl.p": 240, "v.tp.rr.p": 190 });
  expect(tyreOutliers(uneven)).toEqual(["rr"]);
  // One tyre alone cannot be an outlier; two similar ones neither.
  expect(tyreOutliers(bag({ "v.tp.fl.p": 240 }))).toEqual([]);
  });

it("the tyre meter zones sit around the mean and stay ascending", () =>
  {
  const zones = tyreZones(240);
  for (let index = 1; index < zones.length; index += 1)
    {
    expect(zones[index]!.to).toBeGreaterThan(zones[index - 1]!.to);
    }
  expect(zones[0]!.to).toBeLessThanOrEqual(240);
  expect(zones[zones.length - 1]!.to).toBe(300);
  });

it("door open list", () =>
  {
  const m = bag(
    {
    "v.d.fl": "yes",
    "v.d.fr": "no",
    "v.d.trunk": "yes",
    "v.d.cp": "no",
    });
  expect(openDoors(m)).toEqual(["fl", "trunk"]);
  expect(doorStates(m).find((door) => door.door === "fr")?.open).toBe(false);
  expect(doorStates(m).find((door) => door.door === "hood")?.open).toBeNull();
  expect(openDoors(bag({}))).toEqual([]);
  });

it("valet distance haversine", () =>
  {
  expect(distanceMetres(51.5, -0.12, 51.5, -0.12)).toBeCloseTo(0, 6);
  // One degree of latitude is about 111.2 km.
  expect(distanceMetres(0, 0, 1, 0)).toBeCloseTo(111195, 0);
  expect(distanceMetres(51.5074, -0.1278, 48.8566, 2.3522)).toBeGreaterThan(300000);
  expect(distanceText(350)).toBe("350 m");
  expect(distanceText(1234)).toBe("1.2 km");
  });

it("missing metrics produce no widget", () =>
  {
  expect(widgetNames(bag({}))).toEqual(["module"]);
  const full = widgetNames(bag(
    {
    "v.b.soc": 86,
    "v.c.state": "charging",
    "v.b.12v.voltage": 12.4,
    "v.e.temp": 18,
    "v.d.fl": "no",
    "v.tp.fl.p": 240,
    "v.p.odometer": 12000,
    "v.p.latitude": 51.5,
    "v.p.longitude": -0.12,
    }));
  expect(full).toEqual(
    ["battery", "charging", "twelve-volt", "temperatures", "doors", "tyres", "trip", "location", "module"]);
  // Location needs both coordinates, tyres at least one pressure.
  expect(widgetNames(bag({ "v.p.latitude": 51.5, "v.b.soc": 50 }))).toEqual(["battery", "module"]);
  });

it("units come from the table, exact or by suffix", () =>
  {
  expect(unitFor("v.b.soc")).toBe("%");
  expect(unitFor("v.p.speed")).toBe("km/h");
  expect(unitFor("xcar1.v.b.soc")).toBe("%");
  expect(unitFor("v.c.duration.full")).toBe("min");
  expect(unitFor("v.e.gear")).toBe("");
  });

it("the connection view reads the optional members defensively", () =>
  {
  const full = readConnection(
    {
    online: true,
    uplink: { kind: "mp", connected_at: "2026-12-17T06:00:00Z", last_message_at: "2026-12-17T10:00:00Z", address: "203.0.113.7" },
    app_count: 2,
    });
  expect(full).toEqual(
    {
    online: true,
    kind: "mp",
    connectedAt: "2026-12-17T06:00:00Z",
    lastMessageAt: "2026-12-17T10:00:00Z",
    disconnectedAt: "",
    address: "203.0.113.7",
    appCount: 2,
    });
  const bare = readConnection({ online: false });
  expect(bare.online).toBe(false);
  expect(bare.kind).toBe("");
  expect(bare.appCount).toBeNull();
  expect(readConnection(null).online).toBe(false);
  });

it("charge action follows the charging flag, not the state word", () =>
  {
  // Charging now: Stop.
  expect(chargeAction(bag({ "v.c.charging": "yes", "v.c.state": "charging" }))).toBe("stop");
  // Done, cable still in: Start, never Stop.
  expect(chargeAction(bag({ "v.c.charging": "no", "v.c.state": "done" }))).toBe("start");
  expect(chargeAction(bag({ "v.c.pilot": "yes" }))).toBe("start");
  // Unplugged, or nothing reported: no button.
  expect(chargeAction(bag({ "v.c.state": "stopped" }))).toBeNull();
  expect(chargeAction(bag({ "v.b.soc": 86 }))).toBeNull();
  });
