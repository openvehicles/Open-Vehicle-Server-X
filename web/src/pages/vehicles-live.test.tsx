// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { RpcClient, type FrameSocket, type Json } from "../rpc";
import { Vehicles } from "./vehicles";

// The vehicle list is a live subscription: vehicles created, deleted or
// moved while the page is open arrive as `add`/`delete`/`replace` changes
// on the open subscription (round a0). That needs the real subscription
// hook, so this file stands apart from vehicles.test.tsx, whose mock
// subscription never changes while it is mounted.

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return { ...actual, rest };
  });

class Fake implements FrameSocket
  {
  sent: string[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((code?: number) => void) | null = null;
  send(data: string)
    {
    this.sent.push(data);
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
  }

// The `subscription.create` frames the client has sent, in order.
function creates(socket: Fake, method = "subscription.create"): { id: number; method?: string; params?: { method?: string } }[]
  {
  return socket.sent
    .map((line) => JSON.parse(line) as { id: number; method?: string; params?: { method?: string } })
    .filter((frame) => frame.method === method);
  }

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: { username: "alice", admin: false, mustChange: false },
    client: held.client,
    go: () =>
      {
      },
    }),
  }));

const held = { client: null as unknown as RpcClient };
let socket = new Fake();

// Delivers the snapshot answer for one subscription over the fake socket.
function answer(id: number, subscription: string, items: Json[])
  {
  socket.frame(
    {
    jsonrpc: "2.0",
    id,
    result: { subscription, version: 1, snapshot: { items } },
    });
  }

// Delivers a `subscription.update` push with the given changes.
function update(subscription: string, version: number, changes: Json[])
  {
  socket.frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params: { subscription, version, changes },
    });
  }

it("vehicles list goes live without resubscribe", async () =>
  {
  socket = new Fake();
  held.client = new RpcClient(() => socket, "ws://localhost/api/v2/ws");
  held.client.connect();
  socket.open();
  const hello = JSON.parse(socket.sent.at(-1) ?? "") as { id: number };
  socket.frame({ jsonrpc: "2.0", id: hello.id, result: {} });
  rest.mockRejectedValue(new Error("unexpected rest call"));
  render(<Vehicles />);

  // The page opens two subscriptions: the list, and the DEMO vehicle.
  await waitFor(() => expect(creates(socket).length).toBe(2));
  const lists = () => creates(socket).filter((frame) => frame.params?.method === "vehicles.list");
  const demo = creates(socket).find((frame) => frame.params?.method === "vehicle.get");
  answer(lists()[0].id, "s-list", []);
  answer(demo?.id ?? 0, "s-demo", []);
  await screen.findByText("No vehicles yet.");

  // A vehicle created after the subscribe arrives as an `add` change on
  // the open subscription. No new `vehicles.list` subscription is opened:
  // the server (round a0) pushes the row itself.
  update("s-list", 2, [{ add: { key: "NEWCAR", row: { id: "NEWCAR", username: "alice", connection: { online: false, uplink: { kind: "none" } } } } }]);
  await screen.findByText("NEWCAR");
  expect(lists().length).toBe(1);

  // An owner move arrives as a `replace`, still on the same subscription.
  update("s-list", 3, [{ replace: { key: "NEWCAR", row: { id: "NEWCAR", username: "bob", connection: { online: false, uplink: { kind: "none" } } } } }]);
  await screen.findByText("bob");
  expect(lists().length).toBe(1);

  // A deletion arrives as a `delete`, still without a resubscribe.
  update("s-list", 4, [{ delete: { key: "NEWCAR" } }]);
  await waitFor(() => expect(screen.queryByText("NEWCAR")).toBeNull());
  await screen.findByText("No vehicles yet.");
  expect(lists().length).toBe(1);
  held.client.close();
  });
