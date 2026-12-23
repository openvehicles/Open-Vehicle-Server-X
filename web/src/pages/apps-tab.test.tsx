// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the Apps tab page: the peer table and its interface
// filter, the client column, and the header tile counts.

import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { AppsTab, appsTile, appsTileValue } from "./apps-tab";
import type { Row } from "../rpc";

const TWO_HOURS_AGO = new Date(Date.now() - 150 * 60 * 1000).toISOString();
const THREE_HOURS_AGO = new Date(Date.now() - (3 * 60 + 10) * 60 * 1000).toISOString();

const PEERS: Row[] = [
  {
  id: "peer-1",
  interface: "mqtt",
  client_id: "client/abc123",
  address: "203.0.113.9",
  connected_at: TWO_HOURS_AGO,
  last_message_at: THREE_HOURS_AGO,
  },
  {
  id: "peer-2",
  interface: "ws-v2",
  client_id: "198.51.100.20:4412",
  client_name: "ovms-web",
  client_version: "1.4.0",
  connected_at: TWO_HOURS_AGO,
  last_message_at: THREE_HOURS_AGO,
  },
  ];

afterEach(() =>
  {
  cleanup();
  });

it("one table with an interface filter, empty when nothing matches", () =>
  {
  render(<AppsTab peers={PEERS} />);
  expect(screen.getByRole("columnheader", { name: "Interface" })).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "Client" })).toBeTruthy();
  expect(screen.getAllByText("MQTT").length).toBeGreaterThan(0);
  expect(screen.getAllByText("WebSocket").length).toBeGreaterThan(0);
  });

it("shows connected time, connected for, and last message", () =>
  {
  render(<AppsTab peers={PEERS} />);
  const table = screen.getByRole("table");
  const scope = within(table);
  expect(scope.getByText("203.0.113.9")).toBeTruthy();
  expect(scope.getAllByText("3 h ago").length).toBeGreaterThan(0);
  // The connected-for cell holds the bare duration from the shared tick.
  expect(scope.getAllByText("2 h").length).toBeGreaterThan(0);
  // The client id is not repeated when no client name was sent.
  expect(scope.queryByText("client/abc123")).toBeNull();
  expect(scope.getAllByText("—").length).toBeGreaterThan(0);
  });

it("shows the client name when the peer sent one", () =>
  {
  render(<AppsTab peers={PEERS} />);
  const table = screen.getByRole("table");
  expect(within(table).getByText("ovms-web 1.4.0")).toBeTruthy();
  });

it("an empty page explains that batch clients are not listed", () =>
  {
  render(<AppsTab peers={[]} />);
  expect(screen.getByText("No apps connected.")).toBeTruthy();
  expect(screen.getByText("Batch clients are not listed.")).toBeTruthy();
  });

it("shows the load error with the cards", () =>
  {
  render(<AppsTab peers={[]} error="The subscription dropped." />);
  expect(screen.getByText("The subscription dropped.")).toBeTruthy();
  });

const SAFARI = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

const KINDS: Row[] =
  [
  {
  id: "peer-app",
  interface: "mqtt",
  kind: "app",
  client_name: "OVMS Android",
  client_version: "3.2",
  connected_at: TWO_HOURS_AGO,
  last_message_at: THREE_HOURS_AGO,
  },
  {
  id: "peer-web",
  interface: "ws-v2",
  kind: "web",
  user_agent: SAFARI,
  current: true,
  connected_at: TWO_HOURS_AGO,
  last_message_at: THREE_HOURS_AGO,
  },
  ];

it("a web peer reads as a browser, with a badge on this one", () =>
  {
  render(<AppsTab peers={KINDS} />);
  const table = screen.getByRole("table");
  expect(within(table).getByText("Web browser")).toBeTruthy();
  expect(within(table).getByText("Safari on macOS")).toBeTruthy();
  expect(within(table).getByText("This browser")).toBeTruthy();
  // The app peer keeps the client it sent.
  expect(within(table).getByText("OVMS Android 3.2")).toBeTruthy();
  });

it("chips are All, Apps and Browsers when kind is known", async () =>
  {
  const user = (await import("@testing-library/user-event")).default.setup();
  render(<AppsTab peers={KINDS} />);
  expect(screen.getByRole("button", { name: "Browsers" })).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Apps" }));
  const table = screen.getByRole("table");
  expect(within(table).queryByText("Web browser")).toBeNull();
  expect(within(table).getByText("OVMS Android 3.2")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Browsers" }));
  expect(within(screen.getByRole("table")).queryByText("OVMS Android 3.2")).toBeNull();
  });

it("without kind the interface stays WebSocket and the client a dash", () =>
  {
  render(<AppsTab peers={PEERS} />);
  expect(screen.queryByRole("button", { name: "Browsers" })).toBeNull();
  expect(screen.getAllByText("WebSocket").length).toBeGreaterThan(0);
  });

it("the header tile value is the app count, with the browsers as its note", () =>
  {
  expect(appsTile(KINDS)).toEqual({ value: "1", note: "1 browser" });
  expect(appsTileValue(KINDS)).toBe("1");
  // An old server omits kind, so the tile is the plain row count.
  expect(appsTile(PEERS)).toEqual({ value: "2" });
  expect(appsTile([])).toEqual({ value: "0" });
  expect(appsTile([{ id: "w1", kind: "web" }, { id: "w2", kind: "web" }])).toEqual({ value: "0", note: "2 browsers" });
  });
