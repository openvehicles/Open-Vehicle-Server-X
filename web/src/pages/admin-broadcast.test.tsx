// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the Broadcast page (SPEC §33.12): the phone count with the channels
// that are not configured, the confirm that repeats the message and the
// number, the progress card that polls while it runs, and the server's
// error detail inline.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AdminBroadcast } from "./admin-broadcast";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's PushBroadcastState example.
const STATE = {
  phones: { total: 41, apns: 12, fcm: 20, expo: 9, not_configured: 0 },
  last: {
    type: "info",
    total: 40,
    sent: 38,
    failed: 2,
    started_at: "2026-12-31T09:00:00Z",
    finished_at: "2026-12-31T09:00:04Z",
    by: "admin",
    },
  };

// The create answer: the state taken at the start, still running.
const STARTED = {
  phones: { total: 41, apns: 12, fcm: 20, expo: 9, not_configured: 0 },
  last: {
    type: "alert",
    total: 41,
    sent: 0,
    failed: 0,
    started_at: "2026-12-31T10:00:00Z",
    finished_at: null,
    by: "boss",
    },
  };

// Stubs the state GET with `state` and the create POST with `created`.
function mockRest(state: unknown, created?: unknown)
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/admin/push/broadcast")
      {
      return Promise.resolve(state);
      }
    if (method === "POST" && path === "/api/v2/admin/push/broadcast")
      {
      return created === undefined ? Promise.reject(new Error("unexpected POST")) : Promise.resolve(created);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("admin broadcast page (vitest): count", async () =>
  {
  mockRest({ ...STATE, last: null });
  const { container } = render(<AdminBroadcast />);
  expect(await screen.findByText("This reaches 41 phones.")).toBeTruthy();
  // Channels that are not configured are their own line.
  expect(container.querySelector("[data-not-configured]")).toBeNull();
  expect(screen.getByText("0 / 1000 characters")).toBeTruthy();
  cleanup();
  const withSkips = { phones: { total: 41, apns: 12, fcm: 20, expo: 9, not_configured: 3 }, last: null };
  mockRest(withSkips);
  const second = render(<AdminBroadcast />);
  expect(await screen.findByText("This reaches 41 phones.")).toBeTruthy();
  expect(second.container.querySelector("[data-not-configured]")?.textContent).toContain("3 phones");
  });

it("admin broadcast page (vitest): confirm", async () =>
  {
  const user = userEvent.setup();
  mockRest(STATE, STARTED);
  render(<AdminBroadcast />);
  await screen.findByText("This reaches 41 phones.");
  // The button is off until the message has at least one character.
  expect(screen.getByRole("button", { name: "Send broadcast" })).toHaveProperty("disabled", true);
  await user.type(screen.getByLabelText("Message"), "Planned maintenance on Sunday.");
  expect(screen.getByText("30 / 1000 characters")).toBeTruthy();
  // The confirm repeats the message and the number; nothing is posted yet.
  await user.click(screen.getByRole("button", { name: "Send broadcast" }));
  const dialog = await screen.findByRole("dialog", { name: "Send broadcast" });
  expect(within(dialog).getByText(/Planned maintenance on Sunday\./)).toBeTruthy();
  expect(within(dialog).getByText(/41 phones/)).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "POST")).toHaveLength(0);
  // Cancel backs out; the confirm sends the contract's exact body.
  await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog", { name: "Send broadcast" })).toBeNull();
  await user.click(screen.getByRole("button", { name: "Send broadcast" }));
  await user.click(within(await screen.findByRole("dialog", { name: "Send broadcast" })).getByRole("button", { name: "Send broadcast" }));
  await vi.waitFor(() =>
    {
    expect(rest.mock.calls.filter((call) => call[0] === "POST")).toHaveLength(1);
    });
  expect(rest.mock.calls.find((call) => call[0] === "POST")?.[1]).toBe("/api/v2/admin/push/broadcast");
  expect(rest.mock.calls.find((call) => call[0] === "POST")?.[2]).toEqual({ type: "info", text: "Planned maintenance on Sunday." });
  });

it("admin broadcast page (vitest): progress", async () =>
  {
  const user = userEvent.setup();
  // The finished state first, the create answers the running one, and the
  // next poll answers the finished one again.
  mockRest(STATE, STARTED);
  render(<AdminBroadcast />);
  await screen.findByText("This reaches 41 phones.");
  await user.type(screen.getByLabelText("Message"), "Planned maintenance on Sunday.");
  await user.click(screen.getByRole("button", { name: "Send broadcast" }));
  await user.click(within(await screen.findByRole("dialog", { name: "Send broadcast" })).getByRole("button", { name: "Send broadcast" }));
  // The progress card shows the running broadcast.
  expect(await screen.findByText("still running")).toBeTruthy();
  expect(screen.getByText("0 sent, 0 failed, of 41 phones")).toBeTruthy();
  expect(screen.getByText("Progress refreshes every 2 s.")).toBeTruthy();
  // The next poll answers the finished broadcast, and the polling stops.
  mockRest(STATE, STATE);
  // The poll asks every 2 s.
  await vi.waitFor(() =>
    {
    expect(screen.getByText("38 sent, 2 failed, of 40 phones")).toBeTruthy();
    }, { timeout: 5000, interval: 100 });
  // The finished broadcast closed the poll and freed the form: the sent
  // message was cleared, so the next one starts empty.
  expect(screen.getByText("0 / 1000 characters")).toBeTruthy();
  expect(screen.queryByText("Progress refreshes every 2 s.")).toBeNull();
  });

it("admin broadcast page (vitest): error", async () =>
  {
  const user = userEvent.setup();
  // A broadcast is already running: the server answers 409.
  mockRest(STATE);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/admin/push/broadcast")
      {
      return Promise.resolve(STATE);
      }
    if (method === "POST" && path === "/api/v2/admin/push/broadcast")
      {
      return Promise.reject(new ApiError({ title: "Conflict", status: 409, detail: "A broadcast is still running.", code: "broadcast_running" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  const renderResult = render(<AdminBroadcast />);
  await screen.findByText("This reaches 41 phones.");
  await user.type(screen.getByLabelText("Message"), "Hello phones.");
  await user.click(screen.getByRole("button", { name: "Send broadcast" }));
  await user.click(within(await screen.findByRole("dialog", { name: "Send broadcast" })).getByRole("button", { name: "Send broadcast" }));
  // The dialog closes, the server's own detail shows on the page, and no
  // progress card from the failed attempt follows.
  const { container } = renderResult;
  await vi.waitFor(() =>
    {
    expect(container.querySelector("[data-broadcast-error]")?.textContent).toBe("A broadcast is still running.");
    });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByText("0 sent, 0 failed, of 41 phones")).toBeNull();
  });
