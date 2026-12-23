// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the charge-text and unit formatting of the vehicle status page, and
// the demo-vehicle merge of the vehicles list.

import { expect, it } from "vitest";
import type { Row } from "../rpc";
import { chargeText, withUnit } from "./vehicle";
import { isDemo, withDemo } from "./vehicles";

it("shows the charge state once and the substate only when it differs", () =>
  {
  expect(chargeText("charging", "charging")).toBe("charging");
  expect(chargeText("charging", "—")).toBe("charging");
  expect(chargeText("charging", "stopped")).toBe("charging (stopped)");
  expect(chargeText("done", "")).toBe("done");
  expect(withUnit("—", "km")).toBe("—");
  expect(withUnit("", "km/h")).toBe("—");
  expect(withUnit("12", "km")).toBe("12 km");
  });

it("adds DEMO from vehicle.get and keeps a caller's own vehicles", () =>
  {
  const mine: Row[] = [{ id: "MINE", connection: { online: false } }];
  const demo: Row = { id: "DEMO", connection: { online: true } };
  expect(withDemo(mine, null)).toEqual(mine);
  expect(withDemo(mine, demo).map((row) => row.id)).toEqual(["MINE", "DEMO"]);
  expect(isDemo("DEMO")).toBe(true);
  expect(isDemo("demo")).toBe(true);
  expect(isDemo("MINE")).toBe(false);
  });
