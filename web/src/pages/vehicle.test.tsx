// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the vehicle page's header meta line and tab access: who sees which
// tabs (SPEC §15), the offline and online meta sentences with exact times
// in tooltips, the old tab-name aliases (W1), the Summaries tab read from
// the address, the connect-a-module button, and "Vehicle not found".

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Vehicle } from "./vehicle";
import { parsePath } from "../router";
import { exactTime } from "../lib/time";

const rest = vi.hoisted(() => vi.fn());

const holder = vi.hoisted(() =>
  ({
  account: { username: "viewer", admin: false, mustChange: false } as { username: string; admin: boolean; mustChange: boolean },
  vehicle: null as Record<string, unknown> | null,
  vehicleStatus: 200,
  }));

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: holder.account,
    client: {},
    go: () =>
      {
      },
    }),
  }));

vi.mock("../use-subscription", () =>
  ({
  useSubscription: (_client: unknown, method: string) =>
    {
    if (method === "vehicle.get")
      {
      return { data: holder.vehicle, status: "live", error: null, httpStatus: holder.vehicleStatus, changes: [] };
      }
    return { data: { items: [] }, status: "live", error: null, httpStatus: 200, changes: [] };
    },
  }));

const THREE_HOURS_AGO = new Date(Date.now() - (3 * 60 + 10) * 60 * 1000).toISOString();

beforeEach(() =>
  {
  rest.mockReset();
  holder.account = { username: "viewer", admin: false, mustChange: false };
  holder.vehicleStatus = 200;
  holder.vehicle =
    {
    id: "DEMO",
    name: "Demo car",
    username: "alice",
    disabled: false,
    created_at: "2026-12-01T09:00:00Z",
    connection:
      {
      online: false,
      uplink: { kind: "none", last_message_at: THREE_HOURS_AGO },
      app_count: 0,
      },
    };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("header shows owner link for admin and text for owner", () =>
  {
  holder.account = { username: "root", admin: true, mustChange: false };
  render(<Vehicle id="DEMO" tab="status" />);
  const link = screen.getByRole("link", { name: "alice" });
  expect(link.getAttribute("href")).toBe("/admin/users/alice");
  cleanup();

  // A non-admin has no user page to open, so the owner is plain text.
  holder.account = { username: "alice", admin: false, mustChange: false };
  render(<Vehicle id="DEMO" tab="status" />);
  const meta = document.querySelector("[data-vehicle-meta]") as HTMLElement;
  expect(meta.textContent).toContain("owner alice");
  expect(screen.queryByRole("link", { name: "alice" })).toBeNull();
  });

it("offline header meta line shows last seen and disconnected with exact times in tooltips", () =>
  {
  render(<Vehicle id="DEMO" tab="status" />);
  const meta = document.querySelector("[data-vehicle-meta]") as HTMLElement;
  expect(meta.textContent).toContain("Offline");
  expect(meta.textContent).toContain("last seen");
  expect(meta.textContent).toContain("3 h ago");
  const time = screen.getByText("3 h ago");
  expect(time.getAttribute("title")).toBe(exactTime(THREE_HOURS_AGO));
  // A server without `disconnected_at` (decision 19, ui-plan G2) invents no
  // disconnect time: the segment is absent, not a dash.
  expect(meta.textContent).not.toContain("disconnected");
  });

it("offline header meta line shows the disconnected time when the server sends it", () =>
  {
  holder.vehicle =
    {
    id: "DEMO",
    username: "alice",
    disabled: false,
    connection:
      {
      online: false,
      uplink:
        {
        kind: "none",
        last_message_at: THREE_HOURS_AGO,
        disconnected_at: new Date(Date.now() - 170 * 60 * 1000).toISOString(),
        },
      app_count: 0,
      },
    };
  render(<Vehicle id="DEMO" tab="status" />);
  const meta = document.querySelector("[data-vehicle-meta]") as HTMLElement;
  expect(meta.textContent).toContain("disconnected");
  expect(meta.textContent).toContain("2 h ago");
  // The offline line names no apps and no connection kind.
  expect(meta.textContent).not.toContain("apps");
  });

it("online header meta line names the uplink, connection, last message and owner", () =>
  {
  const since = new Date(Date.now() - 130 * 60 * 1000).toISOString();
  holder.vehicle =
    {
    id: "DEMO",
    username: "alice",
    disabled: false,
    connection:
      {
      online: true,
      uplink:
        {
        kind: "mp",
        connected_at: since,
        last_message_at: THREE_HOURS_AGO,
        address: "203.0.113.7",
        },
      app_count: 2,
      },
    };
  const { container } = render(<Vehicle id="DEMO" tab="status" />);
  const meta = container.querySelector("[data-vehicle-meta]") as HTMLElement;
  expect(meta.textContent).toContain("Online via MP");
  expect(meta.textContent).toContain("connected 2 h");
  expect(meta.textContent).toContain("last message");
  expect(meta.textContent).toContain("3 h ago");
  // The address belongs to the Connection and module card, not the meta line.
  expect(meta.textContent).not.toContain("203.0.113.7");
  // No peer list in this answer, so the count is the rows it can see: 0.
  expect(meta.textContent).toContain("0 apps");
  expect(meta.textContent).toContain("owner alice");
  });

it("tabs are Status, Metrics, Shell, Summaries, History, Apps, Notifications, Access, Settings", () =>
  {
  holder.account = { username: "alice", admin: false, mustChange: false };
  render(<Vehicle id="DEMO" tab="status" />);
  const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
  expect(tabs).toEqual(["Status", "Metrics", "Shell", "Summaries", "History", "Apps", "Notifications", "Access", "Settings"]);
  });

it("shell and settings tabs hide for a viewer", () =>
  {
  render(<Vehicle id="DEMO" tab="status" />);
  const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
  expect(tabs).toEqual(["Status", "Metrics", "History", "Apps", "Notifications"]);
  });

// SPEC §15 grantee view: the read tabs with the Summaries tab (SPEC §8.6,
// a grantee with an active grant may read the summaries); Shell appears
// with the `command` permission; no Apps or Access tab.
it("a granted vehicle shows the grantee tabs", () =>
  {
  holder.account = { username: "helper", admin: false, mustChange: false };
  holder.vehicle =
    {
    id: "DEMO",
    username: "alice",
    access: "grant",
    grant: { id: "g1", perms: "read", expires_at: "2026-12-19T08:30:00Z", owner: "alice" },
    };
  render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Status", "Metrics", "History", "Summaries"]);
  cleanup();

  holder.vehicle =
    {
    ...holder.vehicle,
    grant: { id: "g1", perms: "read,command", expires_at: "2026-12-19T08:30:00Z", owner: "alice" },
    };
  render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Status", "Metrics", "Shell", "Summaries", "History"]);
  });

it("old /notify path opens Notifications", () =>
  {
  // The router keeps the old tab names as aliases (W1); the vehicle page
  // renders the Notifications tab content for the parsed value.
  expect(parsePath("/vehicles/DEMO/notify")).toEqual({ name: "vehicle", id: "DEMO", tab: "notifications" });
  expect(parsePath("/vehicles/DEMO/vehicle")).toEqual({ name: "vehicle", id: "DEMO", tab: "settings" });
  render(<Vehicle id="DEMO" tab="notifications" />);
  expect(screen.getByText("Delivery targets")).toBeTruthy();
  expect(screen.getAllByText(/Email|Push:/).length).toBeGreaterThan(0);
  });

// The Summaries tab of SPEC §8.6 on the page itself: the selected summary
// comes from the address (`?summary={sid}`) and shows in the output block.
it("the summaries tab renders the selected summary from the address", async () =>
  {
  holder.account = { username: "alice", admin: false, mustChange: false };
  const row =
    {
    id: "sum_1",
    created_at: "2026-12-19T09:15:00Z",
    source: "mp",
    username: "alice",
    interface: "mp",
    bytes: 40,
    firmware: "V3.3.001",
    };
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/summaries")
      {
      return Promise.resolve({ items: [row], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/summaries/sum_1")
      {
      return Promise.resolve({ ...row, output: "OVMS MODULE SUMMARY\nVersion: 3.3.001" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Vehicle id="DEMO" tab="summaries" summary="sum_1" />);
  const output = await screen.findByText(/OVMS MODULE SUMMARY/);
  expect(output.textContent).toContain("Version: 3.3.001");
  // The tab strip marks Summaries active, and the row is the selected one.
  expect(screen.getByRole("tab", { name: "Summaries" }).getAttribute("aria-selected")).toBe("true");
  expect(document.querySelector("[data-summary-row]")?.getAttribute("aria-current")).toBe("true");
  });

it("connect a module shows for a car that never connected, and on the settings tab only", () =>
  {
  holder.account = { username: "alice", admin: false, mustChange: false };
  // A car that has never connected keeps the button on every tab.
  const never = { id: "DEMO", name: "Demo car", username: "alice", disabled: false, connection: { online: false, uplink: { kind: "none" } } };
  holder.vehicle = never;
  const { unmount } = render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.getByRole("button", { name: "Connect a module" })).toBeTruthy();
  unmount();
  // A car that has connected shows it only on the Settings tab.
  holder.vehicle =
    {
    ...never,
    connection: { online: false, uplink: { kind: "none", last_message_at: THREE_HOURS_AGO } },
    };
  render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.queryByRole("button", { name: "Connect a module" })).toBeNull();
  cleanup();
  render(<Vehicle id="DEMO" tab="settings" />);
  expect(screen.getByRole("button", { name: "Connect a module" })).toBeTruthy();
  cleanup();

  // A viewer who is not the owner gets no connect controls at all.
  holder.account = { username: "viewer", admin: false, mustChange: false };
  holder.vehicle = never;
  render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.queryByRole("button", { name: "Connect a module" })).toBeNull();
  });

it("the header facts are one muted meta line, not a stat strip", () =>
  {
  const { container } = render(<Vehicle id="DEMO" tab="status" />);
  const header = container.querySelector("[data-vehicle-header]") as HTMLElement;
  expect(header.hasAttribute("data-vehicle-meta")).toBe(true);
  expect(header.querySelector("[data-stat-strip]")).toBeNull();
  expect(header.querySelectorAll("dl").length).toBe(0);
  expect(header.textContent).toContain("owner alice");
  });

it("vehicle not found", () =>
  {
  holder.vehicle = null;
  holder.vehicleStatus = 404;
  render(<Vehicle id="NOPE" tab="status" />);
  expect(screen.getByText("Vehicle not found")).toBeTruthy();
  });
