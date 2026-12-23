// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { expect, it } from "vitest";
import { historyTypeGroups, historyTypeName, isVehicleMessageType } from "./history-types";

// Round ui7, item 5: the module's single-letter codes get a friendly name
// that keeps the code; the server's log types are named by their pattern;
// anything else passes through as stored.
it("historyTypeName names the module's v2 message codes", () =>
  {
  expect(historyTypeName("S")).toBe("Status (S)");
  expect(historyTypeName("D")).toBe("Environment (D)");
  expect(historyTypeName("L")).toBe("Location (L)");
  expect(historyTypeName("F")).toBe("Firmware (F)");
  expect(historyTypeName("W")).toBe("Tyres, old format (W)");
  expect(historyTypeName("Y")).toBe("Tyres (Y)");
  expect(historyTypeName("X")).toBe("Generator (X)");
  });

it("historyTypeName names the server's log types whatever vehicle id prefixes them", () =>
  {
  expect(historyTypeName("DEMO-OVM-ServerLogs")).toBe("Server log");
  expect(historyTypeName("MY-CAR-1-OVM-DebugCrash")).toBe("Crash reports");
  expect(historyTypeName("DEMO-OVM-Utilisation")).toBe("Data usage");
  expect(historyTypeName("DEMO-LOG-Trip")).toBe("Trip log");
  expect(historyTypeName("DEMO-LOG-Grid")).toBe("Grid log");
  expect(historyTypeName("DEMO-Log-Notification")).toBe("Notifications");
  });

it("historyTypeName passes an unknown type through unchanged", () =>
  {
  expect(historyTypeName("*-OVM-DiagLog")).toBe("*-OVM-DiagLog");
  expect(historyTypeName("v2.H")).toBe("v2.H");
  expect(historyTypeName("H")).toBe("H");
  });

// The picker's two groups, each sorted by friendly name.
it("historyTypeGroups splits the types into vehicle messages and logs, sorted by name", () =>
  {
  const groups = historyTypeGroups(["Y", "S", "*-OVM-ServerLogs", "D", "X", "*-OVM-Utilisation", "*-OVM-DiagLog"]);
  expect(groups.map((group) => group.label)).toEqual(["Vehicle messages", "Logs"]);
  // Sorted by the friendly name: Environment, Generator, Status, Tyres;
  // the unknown type sorts by its raw text.
  expect(groups[0].types).toEqual(["D", "X", "S", "Y"]);
  expect(groups[1].types).toEqual(["*-OVM-DiagLog", "*-OVM-Utilisation", "*-OVM-ServerLogs"]);
  });

it("historyTypeGroups leaves a group out when it is empty", () =>
  {
  expect(historyTypeGroups(["S", "D"])).toEqual([{ label: "Vehicle messages", types: ["D", "S"] }]);
  expect(historyTypeGroups(["*-LOG-Grid"])).toEqual([{ label: "Logs", types: ["*-LOG-Grid"] }]);
  expect(historyTypeGroups([])).toEqual([]);
  });

it("isVehicleMessageType is true only for the single-letter codes", () =>
  {
  expect(isVehicleMessageType("S")).toBe(true);
  expect(isVehicleMessageType("X")).toBe(true);
  expect(isVehicleMessageType("*-OVM-ServerLogs")).toBe(false);
  expect(isVehicleMessageType("v2.S")).toBe(false);
  });
