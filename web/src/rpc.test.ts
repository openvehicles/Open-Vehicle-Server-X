// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the RPC layer: REST problem handling, the JSON-RPC socket client
// (reply matching, reconnect, page lifecycle, subscriptions), and the web
// socket URL.

import { describe, expect, it, vi } from "vitest";
import
  {
  applyChanges,
  backoffMs,
  linkBanner,
  rest,
  RpcClient,
  bindPageLifecycle,
  versionFollows,
  wsUrl,
  type Change,
  type FrameSocket,
  type Json,
  type LinkStatus,
  }
  from "./rpc";

// A FrameSocket fake that records frames and can be driven by hand.
class Fake implements FrameSocket
  {
  sent: string[] = [];
  closed: number[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((code?: number) => void) | null = null;

  send(data: string)
    {
    this.sent.push(data);
    }

  close(code?: number)
    {
    this.closed.push(code ?? 1000);
    this.readyState = 3;
    this.onclose?.();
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

  last(): Json
    {
    return JSON.parse(this.sent[this.sent.length - 1] ?? "null") as Json;
    }
  }

// A client over hand-driven fakes, with its scheduled reconnect timers captured.
function clientOf(sockets: Fake[])
  {
  const timers: Array<() => void> = [];
  const client = new RpcClient(
    () =>
      {
      const socket = new Fake();
      sockets.push(socket);
      return socket;
      },
    "ws://localhost/api/v2/ws",
    (fn) =>
      {
      timers.push(fn);
      return 0 as unknown as ReturnType<typeof setTimeout>;
      },
  );
  return { client, timers };
  }

describe("applyChanges", () =>
  {
  it("matches a fresh snapshot", () =>
    {
    const start = {
      items:
        [
        { name: "v.b.soc", value: "30" },
        { name: "v.p.speed", value: "0" },
        ],
      next_cursor: null,
      };
    const changes: Change[] =
      [
      { replace: { key: "v.b.soc", row: { name: "v.b.soc", value: "31" } } },
      { add: { key: "v.e.temp", row: { name: "v.e.temp", value: "27" } } },
      { delete: { key: "v.p.speed" } },
      ];
    const fresh = {
      items:
        [
        { name: "v.b.soc", value: "31" },
        { name: "v.e.temp", value: "27" },
        ],
      next_cursor: null,
      };
    expect(applyChanges(start, changes)).toEqual(fresh);
    const middle = applyChanges(
      { items: [{ name: "a", value: "1" }, { name: "c", value: "3" }], next_cursor: null },
      [{ add: { key: "b", row: { name: "b", value: "2" } } }],
    );
    expect(middle).toEqual({ items: [{ name: "a", value: "1" }, { name: "b", value: "2" }, { name: "c", value: "3" }], next_cursor: null });
    const peers = applyChanges(
      { items: [{ id: "10", interface: "mp" }], next_cursor: null },
      [{ add: { key: "2", row: { id: "2", interface: "ws-v2" } } }],
    );
    expect(peers).toEqual({ items: [{ id: "2", interface: "ws-v2" }, { id: "10", interface: "mp" }], next_cursor: null });
    expect(versionFollows(1, 2)).toBe(true);
    expect(versionFollows(1, 3)).toBe(false);
    expect(backoffMs(0)).toBe(500);
    expect(backoffMs(8)).toBe(30_000);
    });
  });

describe("RpcClient", () =>
  {
  it("matches replies by id", async () =>
    {
    const sockets: Fake[] = [];
    const { client } = clientOf(sockets);
    client.connect();
    const socket = sockets[0];
    socket.open();
    const hello = socket.last() as { id: number };
    socket.frame({ jsonrpc: "2.0", id: hello.id, result: { api_version: 1 } });
    const first = client.call("me.get", {});
    const second = client.call("vehicles.list", {});
    const sent = socket.sent.map((line) => JSON.parse(line) as { id: number; method: string });
    const me = sent.find((frame) => frame.method === "me.get");
    const vehicles = sent.find((frame) => frame.method === "vehicles.list");
    expect(me?.id).not.toBe(vehicles?.id);
    socket.frame({ jsonrpc: "2.0", id: vehicles?.id ?? 0, result: { items: [] } });
    socket.frame({ jsonrpc: "2.0", id: me?.id ?? 0, result: { username: "admin" } });
    await expect(second).resolves.toEqual({ items: [] });
    await expect(first).resolves.toEqual({ username: "admin" });
    client.close();
    });

  it("reconnects with backoff and says hello again", () =>
    {
    vi.useFakeTimers();
    const sockets: Fake[] = [];
    const { client, timers } = clientOf(sockets);
    client.connect();
    sockets[0].open();
    const hello = sockets[0].last() as { id: number };
    sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
    sockets[0].close();
    expect(timers).toHaveLength(1);
    timers[0]();
    expect(sockets).toHaveLength(2);
    sockets[1].open();
    const again = sockets[1].last() as { method: string };
    expect(again.method).toBe("session.hello");
    client.close();
    vi.useRealTimers();
    });

  it("pagehide closes the socket with 1000 and does not reconnect", () =>
    {
    vi.useFakeTimers();
    const sockets: Fake[] = [];
    const page = new EventTarget();
    const { client, timers } = clientOf(sockets);
    const unbind = bindPageLifecycle(client, page);
    client.connect();
    sockets[0].open();
    page.dispatchEvent(new Event("pagehide"));
    expect(sockets[0].closed).toEqual([1000]);
    expect(timers).toHaveLength(0);
    // A frozen page is the same close. The socket is already parked, so a
    // second event does not open anything either.
    page.dispatchEvent(new Event("freeze"));
    expect(sockets).toHaveLength(1);
    unbind();
    client.close();
    vi.useRealTimers();
    });

  it("pageshow with persisted reconnects and resubscribes", async () =>
    {
    const sockets: Fake[] = [];
    const page = new EventTarget();
    const { client } = clientOf(sockets);
    const unbind = bindPageLifecycle(client, page);
    client.connect();
    sockets[0].open();
    const hello = sockets[0].last() as { id: number };
    sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
    await Promise.resolve();
    const seen: string[] = [];
    client.subscribe("vehicle.metrics.list", { vehicle_id: "DEMO" }, (event) =>
      {
      if (event.kind === "snapshot")
        {
        seen.push(event.subscription);
        }
      });
    const create = sockets[0].sent.map((line) => JSON.parse(line) as { id?: number; method: string }).find((frame) => frame.method === "subscription.create");
    sockets[0].frame({ jsonrpc: "2.0", id: create?.id ?? 0, result: { subscription: "sub-1", version: 1, snapshot: { items: [] } } });
    await Promise.resolve();
    expect(seen).toEqual(["sub-1"]);
    page.dispatchEvent(new Event("pagehide"));
    page.dispatchEvent(new Event("pageshow"));
    expect(sockets).toHaveLength(1);
    // A plain pageshow (a fresh load) is not a return from the cache.
    const back = new Event("pageshow");
    Object.defineProperty(back, "persisted", { value: true });
    page.dispatchEvent(back);
    expect(sockets).toHaveLength(2);
    sockets[1].open();
    const again = sockets[1].last() as { id: number; method: string };
    expect(again.method).toBe("session.hello");
    sockets[1].frame({ jsonrpc: "2.0", id: again.id, result: {} });
    await Promise.resolve();
    await Promise.resolve();
    const recreated = sockets[1].sent.map((line) => JSON.parse(line) as { method: string }).filter((frame) => frame.method === "subscription.create");
    expect(recreated).toHaveLength(1);
    unbind();
    client.close();
    });

  it("an intentional close stays closed when the page comes back", () =>
    {
    const sockets: Fake[] = [];
    const page = new EventTarget();
    const { client } = clientOf(sockets);
    const unbind = bindPageLifecycle(client, page);
    client.connect();
    sockets[0].open();
    client.close();
    expect(sockets[0].closed).toEqual([1000]);
    const back = new Event("pageshow");
    Object.defineProperty(back, "persisted", { value: true });
    page.dispatchEvent(back);
    page.dispatchEvent(new Event("resume"));
    expect(sockets).toHaveLength(1);
    unbind();
    });
  });

describe("link", () =>
  {
  it("shows a reconnecting banner and treats 4401 as the end of the session", () =>
    {
    expect(linkBanner("reconnecting")).toBe("Reconnecting. Data shown is stale.");
    expect(linkBanner("live")).toBeNull();
    const sockets: Fake[] = [];
    const seen: LinkStatus[] = [];
    const { client, timers } = clientOf(sockets);
    client.onLink((status) =>
      {
      seen.push(status);
      });
    client.connect();
    sockets[0].onclose?.(4401);
    expect(seen).toEqual(["ended"]);
    expect(timers).toHaveLength(0);
    client.close();
    });

  it("rejects a call while the socket is down", async () =>
    {
    const sockets: Fake[] = [];
    const { client } = clientOf(sockets);
    await expect(client.call("me.get", {})).rejects.toThrow("The connection is down.");
    client.connect();
    await expect(client.call("me.get", {})).rejects.toThrow("The connection is down.");
    client.close();
    });

  it("cancels a subscription that left before the create reply", async () =>
    {
    const sockets: Fake[] = [];
    const { client } = clientOf(sockets);
    client.connect();
    sockets[0].open();
    const hello = sockets[0].last() as { id: number };
    sockets[0].frame({ jsonrpc: "2.0", id: hello.id, result: {} });
    await Promise.resolve();
    const stop = client.subscribe("vehicle.metrics.list", { vehicle_id: "DEMO" }, () => undefined);
    stop();
    const create = sockets[0].sent.map((line) => JSON.parse(line) as { id?: number; method: string }).find((frame) => frame.method === "subscription.create");
    sockets[0].frame({ jsonrpc: "2.0", id: create?.id ?? 0, result: { subscription: "sub-1", version: 1, snapshot: { items: [] } } });
    await Promise.resolve();
    const cancel = sockets[0].sent.map((line) => JSON.parse(line) as { method: string; params?: { subscription?: string } }).find((frame) => frame.method === "subscription.cancel");
    expect(cancel?.params?.subscription).toBe("sub-1");
    client.close();
    });
  });

describe("rest", () =>
  {
  it("throws the problem body", async () =>
    {
    const fetchImpl = vi.fn(async () => new Response(JSON.stringify(
      {
      type: "about:blank",
      title: "Unauthorized",
      status: 401,
      detail: "The username or password is wrong.",
      code: "invalid_credentials",
      }), { status: 401, headers: { "content-type": "application/problem+json" } }));
    await expect(rest("POST", "/api/v2/auth/login", { username: "admin", password: "no" }, fetchImpl)).rejects.toMatchObject(
      {
      code: "invalid_credentials",
      status: 401,
      });
    const sent = fetchImpl.mock.calls[0] as unknown as [string, RequestInit] | undefined;
    const headers = sent?.[1].headers as Record<string, string>;
    expect(headers.Origin).toBeUndefined();
    });

  it("keeps validation errors", async () =>
    {
    const fetchImpl = vi.fn(async () => new Response(JSON.stringify(
      {
      title: "Bad Request",
      status: 400,
      detail: "The request is invalid.",
      code: "validation",
      errors: [{ pointer: "/new_password", detail: "A password has at least 10 characters." }],
      }), { status: 400 }));
    await expect(rest("PUT", "/api/v2/me/password", {}, fetchImpl)).rejects.toMatchObject(
      {
      errors: [{ pointer: "/new_password", detail: "A password has at least 10 characters." }],
      });
    });
  });

// SPEC §7.2, decision 20: the web UI labels its own socket so the server
// lists it as a browser and not as an app.
it("the web socket carries the web client label", () =>
  {
  expect(wsUrl({ protocol: "https:", host: "ovms.example.org" })).toBe("wss://ovms.example.org/api/v2/ws?client=web");
  expect(wsUrl({ protocol: "http:", host: "127.0.0.1:6868" })).toBe("ws://127.0.0.1:6868/api/v2/ws?client=web");
  });
