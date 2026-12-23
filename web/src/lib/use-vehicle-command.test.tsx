// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import type { RpcClient } from "../rpc";
import { useVehicleCommand } from "./use-vehicle-command";

// Ported from `pages/vehicle-commands.test.tsx` when `command()` moved out
// of the vehicle page: the same toast and monitor behaviour, now aimed at
// the hook.
const toast = vi.hoisted(() =>
  ({
  message: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
  }));

vi.mock("sonner", () =>
  ({
  toast,
  }));

const holder = vi.hoisted(() =>
  ({
  client: null as RpcClient | null,
  }));

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: { username: "demo", admin: false, mustChange: false },
    client: holder.client,
    go: () =>
      {
      },
    }),
  }));

const settleCommand = vi.hoisted(() => vi.fn());

vi.mock("../command", () =>
  ({
  UNKNOWN: "state unknown (connection lost)",
  settleCommand,
  }));

type FakeClient =
  {
  call: ReturnType<typeof vi.fn>;
  follow: ReturnType<typeof vi.fn>;
  ack: ReturnType<typeof vi.fn>;
  listeners: Map<string, (event: unknown) => void>;
  };

// A fake session client: records calls and hands out monitor
// subscriptions the test can fire.
function clientWith(): FakeClient
  {
  const listeners = new Map<string, (event: unknown) => void>();
  return {
    call: vi.fn(() => Promise.resolve({})),
    follow: vi.fn((subscription: string, listener: (event: unknown) => void) =>
      {
      listeners.set(subscription, listener);
      return () => listeners.delete(subscription);
      }),
    ack: vi.fn(),
    listeners,
    };
  }

// A one-button component bound to the hook, so each test drives it with a click.
function Probe({ onDenied }: { onDenied?: () => void })
  {
  const run = useVehicleCommand("DEMO", onDenied);
  return <button type="button" onClick={() => void run("stat")}>Send</button>;
  }

afterEach(() =>
  {
  cleanup();
  vi.clearAllMocks();
  holder.client = null;
  });

it("sends the command and toasts the immediate output", async () =>
  {
  const user = userEvent.setup();
  const client = clientWith();
  client.call.mockResolvedValue({ output: "Battery 86.5 %" });
  holder.client = client as unknown as RpcClient;
  render(<Probe />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  expect(client.call).toHaveBeenCalledWith("vehicle.commands.create", { vehicle_id: "DEMO", monitor: true, body: { text: "stat" } });
  expect(toast.success).toHaveBeenCalledWith("stat", expect.objectContaining({ description: "Battery 86.5 %" }));
  });

it("follows the monitor subscription and toasts the streamed output", async () =>
  {
  const user = userEvent.setup();
  const client = clientWith();
  client.call.mockResolvedValue({ id: "c1", monitor: { subscription: "sub1" } });
  holder.client = client as unknown as RpcClient;
  render(<Probe />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  expect(toast.message).toHaveBeenCalledWith("stat", expect.objectContaining({ description: "Waiting for the module" }));
  client.listeners.get("sub1")!(
    {
    kind: "update",
    version: 1,
    changes: [{ replace: { row: { output: "Parked" } } }],
    },
  );
  expect(toast.success).toHaveBeenCalledWith("stat", expect.objectContaining({ description: "Parked" }));
  expect(client.ack).toHaveBeenCalledWith("sub1", 1);
  });

it("a closed monitor settles the command from the store", async () =>
  {
  const user = userEvent.setup();
  const client = clientWith();
  client.call.mockResolvedValue({ id: "c1", monitor: { subscription: "sub1" } });
  settleCommand.mockResolvedValue({ state: "completed", output: "Charging started", result: 0, at: "2026-12-13T10:00:00Z" });
  holder.client = client as unknown as RpcClient;
  render(<Probe />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  client.listeners.get("sub1")!({ kind: "closed" });
  await vi.waitFor(() => expect(toast.success).toHaveBeenCalledWith("stat", expect.objectContaining({ description: "Charging started" })));
  expect(settleCommand).toHaveBeenCalledWith(holder.client, "DEMO", "c1");
  });

it("a 403 or 404 denies the buttons and says so", async () =>
  {
  const user = userEvent.setup();
  const client = clientWith();
  const { ApiError } = await import("../rpc");
  client.call.mockRejectedValue(new ApiError({ title: "Forbidden", status: 403, detail: "denied", code: "denied" }));
  holder.client = client as unknown as RpcClient;
  const onDenied = vi.fn();
  render(<Probe onDenied={onDenied} />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  expect(onDenied).toHaveBeenCalledTimes(1);
  expect(toast.error).toHaveBeenCalledWith("You can no longer command this vehicle.");
  });

it("another error toasts the message with the command as the title", async () =>
  {
  const user = userEvent.setup();
  const client = clientWith();
  client.call.mockRejectedValue(new Error("Module did not answer"));
  holder.client = client as unknown as RpcClient;
  render(<Probe />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  expect(toast.error).toHaveBeenCalledWith("stat", expect.objectContaining({ description: "Module did not answer" }));
  });

it("without a client nothing is sent", async () =>
  {
  const user = userEvent.setup();
  render(<Probe />);
  await user.click(screen.getByRole("button", { name: "Send" }));
  expect(toast.error).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  });
