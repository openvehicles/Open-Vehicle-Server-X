// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The stage-7 session review checks in the live shell (jsdom, an
// auto-replying socket): the controls hide when the signed-in user is
// demoted, and the shell state clears on sign-out and user change.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import type { FrameSocket, Json } from "./rpc";
import { setShellGeneration } from "./pages/shell-tab";
import { Session } from "./session";
import { Shell } from "./shell";

const rest = vi.hoisted(() => vi.fn());
const bag = vi.hoisted(() =>
  ({
  sockets: [] as Socket[],
  }));

type Socket = FrameSocket &
  {
  sent: string[];
  open: () => void;
  frame: (value: Json) => void;
  };

let user =
  {
  username: "carol",
  admin: true,
  must_change_password: false,
  disabled: false,
  email_verified: true,
  has_password: true,
  totp_enabled: false,
  created_at: "2026-12-13T00:00:00Z",
  };

// The snapshot each subscription.create answers, by method.
function snapshotOf(method: string): Json
  {
  if (method === "me.get")
    {
    return { ...user };
    }
  if (method === "vehicle.get")
    {
    return { id: "DEMO", username: "demo", connection: { online: true } };
    }
  if (method === "vehicles.list")
    {
    return { items: [{ id: "DEMO", username: "demo", connection: { online: true } }], next_cursor: null };
    }
  return { items: [], next_cursor: null };
  }

class Auto implements Socket
  {
  sent: string[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((code?: number) => void) | null = null;

  send(data: string)
    {
    this.sent.push(data);
    const frame = JSON.parse(data) as { id?: number; method?: string; params?: { method?: string; body?: { text?: string } } };
    queueMicrotask(() => this.reply(frame));
    }

  close()
    {
    this.readyState = 3;
    }

  open()
    {
    this.readyState = 1;
    this.onopen?.();
    }

  frame(value: Json)
    {
    this.onmessage?.({ data: JSON.stringify(value) });
    }

  reply(frame: { id?: number; method?: string; params?: { method?: string; body?: { text?: string } } })
    {
    if (typeof frame.id !== "number")
      {
      return;
      }
    if (frame.method === "session.hello")
      {
      this.frame({ jsonrpc: "2.0", id: frame.id, result: {} });
      return;
      }
    if (frame.method === "subscription.create")
      {
      const method = frame.params?.method ?? "";
      this.frame(
        {
        jsonrpc: "2.0",
        id: frame.id,
        result: { subscription: `sub:${method}`, version: 1, snapshot: snapshotOf(method) },
        });
      return;
      }
    if (frame.method === "vehicle.commands.create")
      {
      this.frame(
        {
        jsonrpc: "2.0",
        id: frame.id,
        result:
          {
          id: "cmd-1",
          vehicle: "DEMO",
          state: "completed",
          output: "SOC: 30%",
          text: frame.params?.body?.text ?? "",
          created_at: "2026-12-13T00:00:00Z",
          },
        });
      }
    }
  }

vi.mock("./rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("./rpc")>("./rpc");
  return {
    ...actual,
    rest,
    browserSocket: () =>
      {
      const socket = new Auto();
      bag.sockets.push(socket);
      return socket;
      },
    };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  bag.sockets.length = 0;
  user = { ...user, username: "carol", admin: true };
  setShellGeneration(0);
  window.history.pushState(null, "", "/");
  });

// The route page is a lazy chunk (`Vehicle`, shell.tsx: the tab strip
// mounts only when that chunk lands). The first import can outlast a
// query's poll window when the suite runs beside the cargo gates (this
// re-check tripped the demotion test exactly there), so the module is
// loaded here — before any test's assertion window — and the tests
// observe the page, not the module load.
beforeAll(async () =>
  {
  await import("./pages/vehicle");
  });

// The rest() mock: me.get answers the current fixture user.
function installRest(): void
  {
  rest.mockImplementation(() => Promise.resolve({ ...user }));
  }

// Render the shell at a path and open the first auto-replying socket.
async function boot(path: string): Promise<void>
  {
  window.history.pushState(null, "", path);
  installRest();
  render(
    <Session>
      <Shell />
    </Session>,
  );
  await vi.waitFor(() => expect(bag.sockets.length).toBeGreaterThan(0));
  bag.sockets[0].open();
  }

it("controls hide after demotion", async () =>
  {
  // States its own user: no dependence on the afterEach reset or on the
  // other test's mutations of the shared fixture.
  user = { ...user, username: "carol", admin: true };
  await boot("/vehicles/DEMO/shell");
  expect(await screen.findByRole("tab", { name: "Shell" })).toBeTruthy();
  // The ShellTab is a lazy chunk: the tab strip is up while its panel can
  // still show the Suspense fallback (the stage-7 gate flake — the tab
  // answered, the sync "Command" query ran against the fallback). Wait for
  // the controls themselves before pushing the demotion update.
  expect(await screen.findByLabelText("Command")).toBeTruthy();
  bag.sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "sub:me.get",
      version: 2,
      changes: [{ replace: { key: "me", patch: { admin: false } } }],
      },
    });
  await vi.waitFor(() => expect(screen.queryByRole("tab", { name: "Shell" })).toBeNull());
  expect(screen.queryByLabelText("Command")).toBeNull();
  expect(screen.queryByRole("button", { name: "Lock" })).toBeNull();
  expect(screen.getByRole("tab", { name: "Status" })).toBeTruthy();
  });

it("shell cleared on sign-out and user change", async () =>
  {
  user = { ...user, username: "alice", admin: true };
  await boot("/vehicles/DEMO/shell");
  const typed = userEvent.setup();
  const input = await screen.findByLabelText("Command");
  await typed.type(input, "stat");
  await typed.keyboard("{Enter}");
  expect(await screen.findByText("SOC: 30%")).toBeTruthy();
  bag.sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "sub:me.get",
      version: 2,
      changes: [{ replace: { key: "me", patch: { username: "renamed" } } }],
      },
    });
  expect(await screen.findByText("No commands yet.")).toBeTruthy();
  const again = screen.getByLabelText("Command");
  await typed.type(again, "stat");
  await typed.keyboard("{Enter}");
  expect(await screen.findByText("SOC: 30%")).toBeTruthy();
  await typed.click(screen.getByRole("button", { name: "Sign out" }));
  // Signing out lands on the public home page; the top bar offers Sign in.
  expect(location.pathname).toBe("/");
  await typed.click(await screen.findByRole("link", { name: "Sign in" }));
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  user = { ...user, username: "bob", admin: true };
  const before = bag.sockets.length;
  await typed.type(screen.getByLabelText("Username", { exact: true }), "bob");
  await typed.type(screen.getByLabelText("Password", { exact: true }), "bobpass-1234567");
  await typed.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(bag.sockets.length).toBeGreaterThan(before));
  bag.sockets[bag.sockets.length - 1].open();
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  expect(location.pathname).toBe("/vehicles");
  await typed.click(await screen.findByRole("link", { name: /DEMO/ }));
  await typed.click(await screen.findByRole("tab", { name: "Shell" }));
  expect(await screen.findByText("No commands yet.")).toBeTruthy();
  expect(screen.queryByText("SOC: 30%")).toBeNull();
  });
