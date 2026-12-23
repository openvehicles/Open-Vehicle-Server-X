// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins useSubscription over a real RpcClient on a hand-driven socket:
// snapshots, change application with acks, error and end handling,
// resubscription, and the key change.

import { renderHook, waitFor } from "@testing-library/react";
import { act } from "react";
import { expect, it } from "vitest";
import { RpcClient, type FrameSocket, type Json } from "./rpc";
import { useSubscription } from "./use-subscription";

// A FrameSocket fake that records frames and can be driven by hand.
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

it("applies subscription changes until they match a fresh snapshot", async () =>
  {
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  client.connect();
  sockets[0].open();
  const hello = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
  const { result } = renderHook(() => useSubscription(client, "vehicle.metrics.list", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(sockets[0].sent.length).toBeGreaterThan(1));
  const created = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  const start = { items: [{ name: "v.b.soc", value: "30", updated: "2026-12-13T00:00:00Z", stale: false }], next_cursor: null };
  sockets[0].frame({ jsonrpc: "2.0", id: created.id, result: { subscription: "s1", version: 1, snapshot: start } });
  await waitFor(() => expect(result.current.status).toBe("live"));
  const fresh = { items: [{ name: "v.b.soc", value: "31", updated: "2026-12-13T00:01:00Z", stale: false }], next_cursor: null };
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    method: "subscription.update",
    params:
      {
      subscription: "s1",
      version: 2,
      changes: [{ replace: { key: "v.b.soc", row: fresh.items[0] } }],
      },
    });
  await waitFor(() => expect(result.current.data).toEqual(fresh));
  const acked = sockets[0].sent.map((line) => JSON.parse(line) as { method?: string; params?: { version?: number } });
  expect(acked.some((frame) => frame.method === "subscription.ack" && frame.params?.version === 2)).toBe(true);
  client.close();
  });

it("records a 404 from subscription.create and keeps the snapshot empty", async () =>
  {
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  client.connect();
  sockets[0].open();
  const hello = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
  const { result } = renderHook(() => useSubscription(client, "vehicle.get", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(sockets[0].sent.length).toBeGreaterThan(1));
  const created = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  sockets[0].frame(
    {
    jsonrpc: "2.0",
    id: created.id,
    error:
      {
      code: -32000,
      message: "Application error",
      data:
        {
        status: 404,
        problem: { title: "Not Found", status: 404, detail: "The vehicle does not exist.", code: "not_found" },
        },
      },
    });
  await waitFor(() => expect(result.current.httpStatus).toBe(404));
  expect(result.current.data).toBeNull();
  expect(result.current.status).toBe("closed");
  client.close();
  });

// A connected client whose hello is already answered, plus its sockets.
function readyClient()
  {
  const sockets: Fake[] = [];
  const client = new RpcClient(() =>
    {
    const socket = new Fake();
    sockets.push(socket);
    return socket;
    }, "ws://localhost/api/v2/ws");
  client.connect();
  sockets[0].open();
  const hello = JSON.parse(sockets[0].sent.at(-1) ?? "") as { id: number };
  sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
  return { client, sockets };
  }

type CreateFrame =
  {
  id: number;
  method?: string;
  params?: { params?: { vehicle_id?: string } };
  };

// The subscription.create frames a socket has sent.
function creates(socket: Fake): CreateFrame[]
  {
  const frames: CreateFrame[] = [];
  for (const line of socket.sent)
    {
    const frame = JSON.parse(line) as CreateFrame;
    if (frame.method === "subscription.create")
      {
      frames.push(frame);
      }
    }
  return frames;
  }

it("subscription resubscribes on version gap", async () =>
  {
  const { client, sockets } = readyClient();
  const { result } = renderHook(() => useSubscription(client, "vehicle.metrics.list", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  const first = creates(sockets[0])[0];
  sockets[0].frame({ jsonrpc: "2.0", id: first.id, result: { subscription: "s1", version: 1, snapshot: { items: [{ name: "a", value: "1" }], next_cursor: null } } });
  await waitFor(() => expect(result.current.status).toBe("live"));
  act(() =>
    {
    sockets[0].frame(
      {
      jsonrpc: "2.0",
      method: "subscription.update",
      params: { subscription: "s1", version: 3, changes: [{ replace: { key: "a", row: { name: "a", value: "9" } } }] },
      });
    });
  await waitFor(() => expect(creates(sockets[0]).length).toBe(2));
  const second = creates(sockets[0])[1];
  const fresh = { items: [{ name: "a", value: "2" }], next_cursor: null };
  act(() =>
    {
    sockets[0].frame({ jsonrpc: "2.0", id: second.id, result: { subscription: "s2", version: 1, snapshot: fresh } });
    });
  await waitFor(() => expect(result.current.data).toEqual(fresh));
  client.close();
  });

it("subscription resubscribes on end", async () =>
  {
  const { client, sockets } = readyClient();
  const { result } = renderHook(() => useSubscription(client, "vehicle.get", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[0].id, result: { subscription: "s1", version: 1, snapshot: { id: "DEMO" } } });
  await waitFor(() => expect(result.current.data).toEqual({ id: "DEMO" }));
  act(() =>
    {
    sockets[0].frame({ jsonrpc: "2.0", method: "subscription.end", params: { subscription: "s1", reason: "unavailable" } });
    });
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 1100));
    });
  expect(creates(sockets[0]).length).toBe(2);
  const again = { id: "DEMO", connection: { online: true } };
  act(() =>
    {
    sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[1].id, result: { subscription: "s2", version: 1, snapshot: again } });
    });
  await waitFor(() => expect(result.current.data).toEqual(again));
  const before = creates(sockets[0]).length;
  act(() =>
    {
    sockets[0].frame({ jsonrpc: "2.0", method: "subscription.end", params: { subscription: "s2", reason: "deleted" } });
    });
  await waitFor(() => expect(result.current.status).toBe("closed"));
  expect(creates(sockets[0]).length).toBe(before);
  client.close();
  });

it("subscription clears data on key change", async () =>
  {
  const { client, sockets } = readyClient();
  const { result, rerender } = renderHook(
    ({ id }: { id: string }) => useSubscription(client, "vehicle.get", { vehicle_id: id }),
    { initialProps: { id: "A" } },
  );
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[0].id, result: { subscription: "s1", version: 1, snapshot: { id: "A" } } });
  await waitFor(() => expect(result.current.data).toEqual({ id: "A" }));
  rerender({ id: "B" });
  expect(result.current.data).toBeNull();
  await waitFor(() => expect(creates(sockets[0]).some((frame) => frame.params?.params?.vehicle_id === "B")).toBe(true));
  const next = creates(sockets[0]).find((frame) => frame.params?.params?.vehicle_id === "B");
  sockets[0].frame({ jsonrpc: "2.0", id: next?.id ?? 0, result: { subscription: "s2", version: 1, snapshot: { id: "B" } } });
  await waitFor(() => expect(result.current.data).toEqual({ id: "B" }));
  client.close();
  });

function methods(socket: Fake, name: string): { method?: string; params?: { subscription?: string } }[]
  {
  const frames: { method?: string; params?: { subscription?: string } }[] = [];
  for (const line of socket.sent)
    {
    const frame = JSON.parse(line) as { method?: string; params?: { subscription?: string } };
    if (frame.method === name)
      {
      frames.push(frame);
      }
    }
  return frames;
  }

it("subscription backoff on limit and 429", async () =>
  {
  const { client, sockets } = readyClient();
  const { result } = renderHook(() => useSubscription(client, "vehicle.get", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[0].id, result: { subscription: "s1", version: 1, snapshot: { id: "DEMO" } } });
  await waitFor(() => expect(result.current.status).toBe("live"));
  act(() =>
    {
    sockets[0].frame({ jsonrpc: "2.0", method: "subscription.end", params: { subscription: "s1", reason: "limit" } });
    });
  expect(creates(sockets[0]).length).toBe(1);
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 1100));
    });
  expect(creates(sockets[0]).length).toBe(2);
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    });
  expect(creates(sockets[0]).length).toBe(2);
  client.close();

  const again = readyClient();
  renderHook(() => useSubscription(again.client, "vehicle.metrics.list", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(again.sockets[0]).length).toBe(1));
  const created = creates(again.sockets[0])[0];
  act(() =>
    {
    again.sockets[0].frame(
      {
      jsonrpc: "2.0",
      id: created.id,
      error:
        {
        code: -32000,
        message: "Application error",
        data: { status: 429, problem: { title: "Too Many Requests", status: 429, detail: "Slow down.", code: "rate_limited" } },
        },
      });
    });
  expect(creates(again.sockets[0]).length).toBe(1);
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 1100));
    });
  expect(creates(again.sockets[0]).length).toBe(2);
  again.client.close();
  });

it("subscription no retry on 403", async () =>
  {
  const { client, sockets } = readyClient();
  const { result } = renderHook(() => useSubscription(client, "vehicle.get", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  act(() =>
    {
    sockets[0].frame(
      {
      jsonrpc: "2.0",
      id: creates(sockets[0])[0].id,
      error:
        {
        code: -32000,
        message: "Application error",
        data: { status: 403, problem: { title: "Forbidden", status: 403, detail: "No.", code: "forbidden" } },
        },
      });
    });
  await waitFor(() => expect(result.current.status).toBe("closed"));
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 1200));
    });
  expect(creates(sockets[0]).length).toBe(1);
  expect(result.current.httpStatus).toBe(403);
  client.close();
  });

it("subscription cancels old on resubscribe and sends no third", async () =>
  {
  const { client, sockets } = readyClient();
  const { result } = renderHook(() => useSubscription(client, "vehicle.metrics.list", { vehicle_id: "DEMO" }));
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[0].id, result: { subscription: "s1", version: 1, snapshot: { items: [{ name: "a", value: "1" }], next_cursor: null } } });
  await waitFor(() => expect(result.current.status).toBe("live"));
  act(() =>
    {
    sockets[0].frame(
      {
      jsonrpc: "2.0",
      method: "subscription.update",
      params: { subscription: "s1", version: 4, changes: [{ replace: { key: "a", row: { name: "a", value: "9" } } }] },
      });
    });
  await waitFor(() => expect(creates(sockets[0]).length).toBe(2));
  const cancels = methods(sockets[0], "subscription.cancel");
  expect(cancels.some((frame) => frame.params?.subscription === "s1")).toBe(true);
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[1].id, result: { subscription: "s2", version: 1, snapshot: { items: [{ name: "a", value: "2" }], next_cursor: null } } });
  await waitFor(() => expect(result.current.status).toBe("live"));
  await act(async () =>
    {
    await new Promise((resolve) => setTimeout(resolve, 200));
    });
  expect(creates(sockets[0]).length).toBe(2);
  client.close();
  });

it("a re-subscribe keeps the last snapshot until the new one arrives", async () =>
  {
  const { client, sockets } = readyClient();
  const { result, rerender } = renderHook(
    ({ attempt }: { attempt: number }) => useSubscription(client, "vehicles.list", {}, undefined, attempt),
    { initialProps: { attempt: 0 } },
    );
  await waitFor(() => expect(creates(sockets[0]).length).toBe(1));
  const first = { items: [{ id: "CAR1", connection: { online: false } }] };
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[0].id, result: { subscription: "s1", version: 1, snapshot: first } });
  await waitFor(() => expect(result.current.data).toEqual(first));
  rerender({ attempt: 1 });
  // The old list stays on screen while the new subscription opens, instead
  // of flashing empty.
  expect(result.current.data).toEqual(first);
  await waitFor(() => expect(creates(sockets[0]).length).toBe(2));
  const next = { items: [{ id: "CAR1", connection: { online: true } }, { id: "NEWCAR", connection: { online: false } }] };
  sockets[0].frame({ jsonrpc: "2.0", id: creates(sockets[0])[1].id, result: { subscription: "s2", version: 1, snapshot: next } });
  await waitFor(() => expect(result.current.data).toEqual(next));
  client.close();
  });
