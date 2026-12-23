// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the live-notification behaviour of the console: a toast for every
// live notification on any tab, only live ones toasted, and no re-toast
// from a reconnect's snapshot.

import { render, screen, waitFor, cleanup } from "@testing-library/react";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { RpcClient, type FrameSocket, type Json } from "../rpc";
import { newestFirst, useVehicleNotes } from "./notifications";
import { rowsOf } from "../rows";

const toasted = vi.hoisted(() =>
  ({
  message: vi.fn(),
  error: vi.fn(),
  warning: vi.fn(),
  success: vi.fn(),
  }));

const holder = vi.hoisted(() =>
  ({
  client: null as RpcClient | null,
  }));

vi.mock("sonner", () =>
  ({
  toast: toasted,
  }));

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    client: holder.client,
    account: { username: "admin", admin: true, mustChange: false },
    go: () =>
      {
      },
    }),
  }));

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

afterEach(() =>
  {
  cleanup();
  toasted.message.mockClear();
  toasted.error.mockClear();
  toasted.warning.mockClear();
  });

// The host renders the same list the Notifications tab builds from the
// subscription, so the hook's behaviour stays covered without the card.
function Host({ card }: { card: boolean })
  {
  const notes = useVehicleNotes("DEMO");
  if (!card)
    {
    return <p>Metrics</p>;
    }
  const rows = newestFirst(rowsOf(notes.data));
  return (
    <ul>
      {rows.map((row) => <li key={String(row.id ?? "")}>{String(row.text ?? "")}</li>)}
    </ul>
    );
  }

it("notifications card appends and toasts only live ones", async () =>
  {
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  holder.client = client;
  client.connect();
  sockets[0].open();
  const hello = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
  render(<Host card />);
  await waitFor(() => expect(sockets[0].sent.length).toBeGreaterThan(1));
  const created = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number; method?: string };
  expect(created.method).toBe("subscription.create");
  const older = { id: "1", type: "info", subtype: "boot", text: "older", at: "2026-12-13T00:00:00Z" };
  const newer = { id: "2", type: "alert", subtype: "door", text: "newer", at: "2026-12-13T00:01:00Z" };
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    id: created.id,
    result:
      {
      subscription: "n1",
      version: 1,
      snapshot: { items: [older, newer], next_cursor: null },
      },
    });
  await screen.findByText("newer");
  expect(toasted.message).not.toHaveBeenCalled();
  expect(toasted.error).not.toHaveBeenCalled();
  expect(toasted.warning).not.toHaveBeenCalled();
  const items = screen.getByRole("list").querySelectorAll("li");
  expect(items[0]?.textContent).toContain("newer");
  expect(items[1]?.textContent).toContain("older");
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "n1",
      version: 2,
      changes:
        [
          {
          add:
            {
            key: "3",
            row: { id: "3", type: "info", subtype: "charge.done", text: "live", at: "2026-12-13T00:02:00Z" },
            },
          },
        ],
      },
    });
  await screen.findByText("live");
  expect(toasted.message).toHaveBeenCalledTimes(1);
  expect(toasted.message.mock.calls[0]?.[0]).toBe("live");
  expect(toasted.error).not.toHaveBeenCalled();
  const after = screen.getByRole("list").querySelectorAll("li");
  expect(after[0]?.textContent).toContain("live");
  client.close();
  });

// Reply to the socket's unanswered hello and subscription requests.
function answer(socket: Fake): void
  {
  for (const line of socket.sent)
    {
    const frame = JSON.parse(line) as { id?: number; method?: string; params?: { method?: string } };
    if (typeof frame.id !== "number" || answered.has(frame.id))
      {
      continue;
      }
    answered.add(frame.id);
    if (frame.method === "session.hello")
      {
      socket.frame({ jsonrpc: "2.0", id: frame.id, result: {} });
      }
    if (frame.method === "subscription.create")
      {
      socket.frame(
        {
        jsonrpc: "2.0",
        id: frame.id,
        result: { subscription: "n1", version: 1, snapshot: { items: snapshot, next_cursor: null } },
        });
      }
    }
  }

const answered = new Set<number>();
let snapshot: { id: string; type: string; subtype: string; text: string; at: string }[] = [];

it("notifications toast on every tab", async () =>
  {
  answered.clear();
  snapshot = [];
  toasted.message.mockClear();
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    const send = socket.send.bind(socket);
    socket.send = (data: string) =>
      {
      send(data);
      queueMicrotask(() => answer(socket));
      };
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  holder.client = client;
  client.connect();
  sockets[0].open();
  render(<Host card={false} />);
  await waitFor(() => expect(sockets[0].sent.some((line) => line.includes("subscription.create"))).toBe(true));
  await waitFor(() => expect(answered.size).toBeGreaterThan(1));
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "n1",
      version: 2,
      changes: [{ add: { key: "9", row: { id: "9", type: "info", subtype: "t", text: "while away", at: "2026-12-13T00:03:00Z" } } }],
      },
    });
  await waitFor(() => expect(toasted.message).toHaveBeenCalled());
  expect(toasted.message.mock.calls.at(-1)?.[0]).toBe("while away");
  expect(screen.queryByText("Notifications")).toBeNull();
  expect(screen.getByText("Metrics")).toBeTruthy();
  client.close();
  });

it("notifications no re-toast after reconnect", async () =>
  {
  answered.clear();
  snapshot = [{ id: "1", type: "info", subtype: "boot", text: "older", at: "2026-12-13T00:00:00Z" }];
  toasted.message.mockClear();
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    const send = socket.send.bind(socket);
    socket.send = (data: string) =>
      {
      send(data);
      queueMicrotask(() => answer(socket));
      };
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  holder.client = client;
  client.connect();
  sockets[0].open();
  render(<Host card />);
  await screen.findByText("older");
  expect(toasted.message).not.toHaveBeenCalled();
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "n1",
      version: 2,
      changes: [{ add: { key: "3", row: { id: "3", type: "info", subtype: "t", text: "live", at: "2026-12-13T00:02:00Z" } } }],
      },
    });
  await screen.findByText("live");
  expect(toasted.message).toHaveBeenCalledTimes(1);
  snapshot = [
    { id: "1", type: "info", subtype: "boot", text: "older", at: "2026-12-13T00:00:00Z" },
    { id: "3", type: "info", subtype: "t", text: "live", at: "2026-12-13T00:02:00Z" },
    ];
  actSocket(sockets[0]);
  await waitFor(() => expect(sockets.length).toBeGreaterThan(1), { timeout: 3000 });
  sockets[1].open();
  await waitFor(() => expect(screen.getAllByText("live").length).toBeGreaterThan(0));
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 300));
    });
  expect(toasted.message).toHaveBeenCalledTimes(1);
  client.close();
  });

// Close the socket the way the transport does, so the hook reconnects.
function actSocket(socket: Fake): void
  {
  socket.readyState = 3;
  socket.onclose?.(1000);
  }
