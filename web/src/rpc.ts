// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The web console's transport: REST calls with problem+json errors (`rest`,
// `ApiError`) and the JSON-RPC WebSocket client (`RpcClient` — subscription
// snapshots and deltas, acks, reconnect with backoff, page-lifecycle
// parking). Both speak the docs/api v2 contracts.

import { apiUrl } from "./lib/base";

export type Json =
  | null
  | boolean
  | number
  | string
  | Json[]
  | { [key: string]: Json };

export type FieldError =
  {
  pointer: string;
  detail: string;
  };

export type Problem =
  {
  title: string;
  status: number;
  detail: string;
  code: string;
  errors?: FieldError[];
  };

// A failed call: the problem document's status, code and field errors.
export class ApiError extends Error
  {
  status: number;
  code: string;
  errors: FieldError[];

  constructor(problem: Problem)
    {
    super(problem.detail);
    this.name = "ApiError";
    this.status = problem.status;
    this.code = problem.code;
    this.errors = problem.errors ?? [];
    }
  }

// The best user-facing sentence of a caught error: a field detail, the
// problem detail, the Error's message, or the caller's fallback.
export function errorDetail(caught: unknown, fallback: string): string
  {
  if (caught instanceof ApiError)
    {
    const detail = caught.errors[0]?.detail;
    if (detail)
      {
      return detail;
      }
    return caught.message;
    }
  if (caught instanceof Error && caught.message !== "")
    {
    return caught.message;
    }
  return fallback;
  }

export type Row = { [key: string]: Json };

export type Change =
  | { add: { key: string; row: Row } }
  | { delete: { key: string } }
  | { replace: { key: string; row?: Row; patch?: Row } }
  | { reset: { snapshot: Json } };

export type FetchLike = (input: string, init?: RequestInit) => Promise<Response>;

// One REST call against the v2 API: JSON in, parsed JSON out, a problem
// body raised as ApiError.
export async function rest(method: string, path: string, body?: Json, fetchImpl: FetchLike = (input, init) => fetch(input, init), contentType = "application/json"): Promise<Json>
  {
  const headers: Record<string, string> = {};
  if (body !== undefined)
    {
    headers["Content-Type"] = contentType;
    }
  // apiUrl (lib/base.ts) puts the call at the origin: /api never rides
  // under the UI base, whatever ui_path is.
  const response = await fetchImpl(apiUrl(path),
    {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : JSON.stringify(body),
    });
  const text = await response.text();
  let parsed: Json | null = null;
  if (text !== "")
    {
    try
      {
      parsed = JSON.parse(text) as Json;
      }
    catch
      {
      if (!response.ok)
        {
        throw new ApiError(
          {
          title: "Error",
          status: response.status,
          detail: "The request failed.",
          code: "error",
          });
        }
      throw new Error("The response was not JSON.");
      }
    }
  if (!response.ok)
    {
    const problem = problemOf(parsed, response.status);
    throw new ApiError(problem);
    }
  return parsed;
  }

// A response body as a Problem, with defaults for the members a
// non-problem body lacks.
function problemOf(value: Json | null, status: number): Problem
  {
  if (value && typeof value === "object" && !Array.isArray(value))
    {
    const detail = value.detail;
    const code = value.code;
    const title = value.title;
    return {
      title: typeof title === "string" ? title : "Error",
      status,
      detail: typeof detail === "string" ? detail : "The request failed.",
      code: typeof code === "string" ? code : "error",
      errors: fieldErrors(value.errors),
      };
    }
  return {
    title: "Error",
    status,
    detail: "The request failed.",
    code: "error",
    };
  }

// The `errors` member of a problem body as FieldError values.
function fieldErrors(value: Json | undefined): FieldError[]
  {
  if (!Array.isArray(value))
    {
    return [];
    }
  const out: FieldError[] = [];
  for (const item of value)
    {
    if (isRow(item) && typeof item.detail === "string")
      {
      out.push(
        {
        pointer: typeof item.pointer === "string" ? item.pointer : "",
        detail: item.detail,
        });
      }
    }
  return out;
  }

// The identity of a list row for change matching: zero-padded numeric ids
// keep a stable order, then at+id, then id, then name.
function listKey(row: Row): string
  {
  const id = typeof row.id === "string" ? row.id : "";
  if (typeof row.interface === "string" && /^[0-9]+$/.test(id))
    {
    return id.padStart(20, "0");
    }
  if (typeof row.at === "string")
    {
    return `${row.at}\u0000${id}`;
    }
  if (id !== "")
    {
    return id;
    }
  if (typeof row.name === "string")
    {
    return row.name;
    }
  return "";
  }

// The list order of applyOne's re-sorts, by listKey.
function byListKey(left: Row, right: Row): number
  {
  const a = listKey(left);
  const b = listKey(right);
  if (a < b)
    {
    return -1;
    }
  if (a > b)
    {
    return 1;
    }
  return 0;
  }

// A JSON object (not an array or null).
function isRow(value: Json | undefined | null): value is Row
  {
  return typeof value === "object" && value !== null && !Array.isArray(value);
  }

// A JSON merge patch (RFC 7386) applied to a value: null deletes, objects recurse.
function merge(base: Json, patch: Row): Json
  {
  if (!isRow(base))
    {
    return patch;
    }
  const out: Row = { ...base };
  for (const [key, value] of Object.entries(patch))
    {
    if (value === null)
      {
      delete out[key];
      }
    else if (isRow(value) && isRow(out[key] ?? null))
      {
      out[key] = merge(out[key], value);
      }
    else
      {
      out[key] = value;
      }
    }
  return out;
  }

// Whether a list row is the one a change names (by id or name).
function matches(row: Row, key: string): boolean
  {
  return row.id === key || row.name === key;
  }

// The object rows of a list snapshot, or null when the snapshot is not a list.
function listItems(snapshot: Json): Row[] | null
  {
  if (!isRow(snapshot) || !Array.isArray(snapshot.items))
    {
    return null;
    }
  return snapshot.items.filter(isRow);
  }

// A list snapshot with its items replaced, the other members kept.
function withItems(snapshot: Json, items: Row[]): Json
  {
  if (!isRow(snapshot))
    {
    return { items };
    }
  return { ...snapshot, items };
  }

// One change against a snapshot: reset replaces; list changes filter,
// insert (re-sorted) or patch the items; scalar changes replace or patch
// the value.
function applyOne(snapshot: Json, change: Change): Json
  {
  if ("reset" in change)
    {
    return change.reset.snapshot;
    }
  const items = listItems(snapshot);
  if (items)
    {
    if ("delete" in change)
      {
      return withItems(snapshot, items.filter((row) => !matches(row, change.delete.key)));
      }
    if ("add" in change)
      {
      const rest = items.filter((row) => !matches(row, change.add.key));
      rest.push(change.add.row);
      rest.sort(byListKey);
      return withItems(snapshot, rest);
      }
    const key = change.replace.key;
    const next = items.map((row) =>
      {
      if (!matches(row, key))
        {
        return row;
        }
      if (change.replace.row)
        {
        return change.replace.row;
        }
      if (change.replace.patch)
        {
        return merge(row, change.replace.patch) as Row;
        }
      return row;
      });
    if (!next.some((row) => matches(row, key)) && change.replace.row)
      {
      next.push(change.replace.row);
      }
    return withItems(snapshot, next);
    }
  if ("delete" in change)
    {
    return snapshot;
    }
  if ("add" in change)
    {
    return change.add.row;
    }
  if (change.replace.row)
    {
    return change.replace.row;
    }
  if (change.replace.patch)
    {
    return merge(snapshot, change.replace.patch);
    }
  return snapshot;
  }

// A change batch applied in order.
export function applyChanges(snapshot: Json, changes: Change[]): Json
  {
  let next = snapshot;
  for (const change of changes)
    {
    next = applyOne(next, change);
    }
  return next;
  }

// Whether a subscription version is exactly one past the one applied.
export function versionFollows(have: number, next: number): boolean
  {
  return next === have + 1;
  }

// The reconnect wait after `attempt` failures: doubling from 500 ms, capped at 30 s.
export function backoffMs(attempt: number): number
  {
  const step = Math.min(Math.max(attempt, 0), 6);
  return Math.min(30_000, 500 * (2 ** step));
  }

export type FrameSocket =
  {
  send: (data: string) => void;
  // `code` is the close status the peer sees. 1000 is a normal close, which
  // is what a page going away sends so the server drops the peer at once.
  close: (code?: number) => void;
  readyState: number;
  onopen: (() => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onclose: ((code?: number) => void) | null;
  };

export type SocketFactory = (url: string, protocol: string) => FrameSocket;

export type LinkStatus = "live" | "reconnecting" | "ended";

// The banner line for a link status, or null when there is nothing to say.
export function linkBanner(status: LinkStatus): string | null
  {
  if (status === "reconnecting")
    {
    return "Reconnecting. Data shown is stale.";
    }
  return null;
  }

export type SubEvent =
  | { kind: "snapshot"; subscription: string; data: Json; version: number }
  | { kind: "update"; subscription: string; version: number; changes: Change[] }
  | { kind: "end"; reason: string }
  | { kind: "closed" }
  | { kind: "error"; status: number; message: string };

type Listener = (event: SubEvent) => void;

type Live =
  {
  method: string;
  params: Json;
  listener: Listener;
  id: string | null;
  };

const OPEN = 1;

// The app's one JSON-RPC socket: call/subscribe/follow over
// `ovms.jsonrpc.v1`, with reconnect and resubscribe-on-hello, and the
// page-lifecycle parking (see `park`).
export class RpcClient
  {
  private socket: FrameSocket | null = null;
  private seq = 1;
  private pending = new Map<number, { resolve: (value: Json) => void; reject: (error: Error) => void }>();
  private live: Live[] = [];
  private followers = new Map<string, Set<Listener>>();
  private attempt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = false;
  private ready = false;
  // Set while this page is hidden in the back/forward cache or frozen.
  // The socket is closed for that time and opened again when the page
  // comes back; a background tab is neither, so it keeps its live updates.
  private parked = false;
  private link: ((status: LinkStatus) => void) | null = null;
  private readonly clearTimer = (timer: ReturnType<typeof setTimeout>) =>
    {
    clearTimeout(timer);
    };

  constructor(
    private readonly factory: SocketFactory,
    private readonly url: string,
    private readonly schedule: (fn: () => void, ms: number) => ReturnType<typeof setTimeout> = (fn, ms) => setTimeout(fn, ms),
    )
    {
    }

  // Install the link-status listener (live, reconnecting, ended).
  onLink(listener: (status: LinkStatus) => void): void
    {
    this.link = listener;
    }

  // Open the socket and wire its handlers; a second call while open is a no-op.
  connect(): void
    {
    if (this.stopped || this.parked || (this.socket && this.socket.readyState === OPEN))
      {
      return;
      }
    const socket = this.factory(this.url, "ovms.jsonrpc.v1");
    this.socket = socket;
    socket.onopen = () =>
      {
      this.hello();
      };
    socket.onmessage = (event) =>
      {
      this.onFrame(event.data);
      };
    socket.onclose = (code) =>
      {
      this.ready = false;
      this.failPending();
      // A parked close is this page going into the cache, not a drop: the
      // subscriptions stay as they are, so coming back resubscribes them.
      // A real close forgets the server's ids — they died with the socket.
      if (!this.parked)
        {
        for (const sub of this.live)
          {
          sub.id = null;
          sub.listener({ kind: "closed" });
          }
        for (const set of this.followers.values())
          {
          for (const listener of [...set])
            {
            listener({ kind: "closed" });
            }
          }
        }
      if (code === 4401)
        {
        this.stopped = true;
        this.link?.("ended");
        return;
        }
      if (!this.stopped && !this.parked)
        {
        this.link?.("reconnecting");
        const wait = backoffMs(this.attempt);
        this.attempt += 1;
        this.timer = this.schedule(() => this.connect(), wait);
        }
      };
    };

  // Chrome keeps a document's socket open after a reload: the old page sits
  // in the back/forward cache or is frozen, and its TCP connection stays
  // ESTABLISHED, so the server keeps listing the old peer. Closing with
  // 1000 makes the server drop it at once. Coming back (`pageshow` with
  // `persisted`, or `resume`) opens a fresh socket; `hello` then resubscribes
  // everything still live, the same path a dropped connection uses.
  // `visibilitychange` to hidden is not this: a background tab keeps its
  // updates. An intentional `close()` has already stopped the client, so a
  // later resume does not bring it back.
  park(): void
    {
    if (this.stopped || this.parked)
      {
      return;
      }
    this.parked = true;
    if (this.timer)
      {
      this.clearTimer(this.timer);
      this.timer = null;
      }
    this.socket?.close(1000);
    this.ready = false;
    }

  // Bring a parked client back: a fresh socket, and `hello` resubscribes.
  unpark(): void
    {
    if (this.stopped || !this.parked)
      {
      return;
      }
    this.parked = false;
    this.ready = false;
    this.attempt = 0;
    this.connect();
    }

  // Stop the client for good: no reconnect, no resubscribe.
  close(): void
    {
    this.stopped = true;
    if (this.timer)
      {
      this.clearTimer(this.timer);
      }
    this.socket?.close(1000);
    this.failPending();
    }

  // One request/reply over the socket, matched by id; rejects at once
  // while the socket is down.
  call(method: string, params: Json): Promise<Json>
    {
    if (!this.socket || this.socket.readyState !== OPEN)
      {
      return Promise.reject(new Error("The connection is down."));
      }
    const id = this.seq;
    this.seq += 1;
    return new Promise((resolve, reject) =>
      {
      this.pending.set(id, { resolve, reject });
      if (!this.send({ jsonrpc: "2.0", id, method, params }))
        {
        this.pending.delete(id);
        reject(new Error("The connection is down."));
        }
      });
    }

  // Start a server subscription; returns the unsubscribe, which cancels
  // server-side when the subscription id exists.
  subscribe(method: string, params: Json, listener: Listener): () => void
    {
    const sub: Live = { method, params, listener, id: null };
    this.live.push(sub);
    if (this.ready)
      {
      void this.openSub(sub);
      }
    return () =>
      {
      this.live = this.live.filter((item) => item !== sub);
      if (sub.id)
        {
        this.notify("subscription.cancel", { subscription: sub.id });
        }
      };
    }

  // Listen to a subscription another caller owns (by its server id);
  // returns the unsubscribe.
  follow(id: string, listener: Listener): () => void
    {
    const set = this.followers.get(id) ?? new Set();
    set.add(listener);
    this.followers.set(id, set);
    return () =>
      {
      set.delete(listener);
      };
    }

  // Tell the server the client applied a version (its credit window).
  ack(subscription: string, version: number): void
    {
    this.notify("subscription.ack", { subscription, version });
    }

  // The session handshake after every (re)connect; success marks the link
  // live and resubscribes everything still live.
  private hello(): void
    {
    void this.call("session.hello", { api_version: 1, client: "ovms-web" }).then(() =>
      {
      this.ready = true;
      this.attempt = 0;
      this.link?.("live");
      for (const sub of this.live)
        {
        void this.openSub(sub);
        }
      }).catch(() => undefined);
    }

  // One subscription.create round trip: the snapshot to the listener, or
  // the error; a listener that left before the reply cancels server-side.
  private async openSub(sub: Live): Promise<void>
    {
    let result: Json;
    try
      {
      result = await this.call("subscription.create",
        {
        method: sub.method,
        params: sub.params,
        credit: 8,
        });
      }
    catch (caught)
      {
      if (!this.live.includes(sub))
        {
        return;
        }
      const status = caught instanceof ApiError ? caught.status : 0;
      const message = caught instanceof Error ? caught.message : "The subscription failed.";
      sub.listener({ kind: "error", status, message });
      return;
      }
    if (!this.live.includes(sub))
      {
      if (isRow(result) && typeof result.subscription === "string")
        {
        this.notify("subscription.cancel", { subscription: result.subscription });
        }
      return;
      }
    if (!isRow(result))
      {
      return;
      }
    const id = result.subscription;
    const version = result.version;
    const snapshot = result.snapshot;
    if (typeof id !== "string" || typeof version !== "number")
      {
      return;
      }
    sub.id = id;
    sub.listener({ kind: "snapshot", subscription: id, data: snapshot ?? null, version });
    }

  // A one-way frame: no id, no reply.
  private notify(method: string, params: Json): void
    {
    this.send({ jsonrpc: "2.0", method, params });
    }

  // A frame on the wire; false when the socket cannot take it.
  private send(frame: Json): boolean
    {
    if (!this.socket || this.socket.readyState !== OPEN)
      {
      return false;
      }
    try
      {
      this.socket.send(JSON.stringify(frame));
      }
    catch
      {
      return false;
      }
    return true;
    }

  // One inbound frame: a reply matched by id, or a subscription
  // update/end fan-out.
  private onFrame(data: unknown): void
    {
    if (typeof data !== "string")
      {
      return;
      }
    let frame: Json;
    try
      {
      frame = JSON.parse(data) as Json;
      }
    catch
      {
      return;
      }
    if (!isRow(frame) || Array.isArray(frame))
      {
      return;
      }
    if ("id" in frame && frame.id !== null && frame.id !== undefined)
      {
      const id = typeof frame.id === "number" ? frame.id : Number(frame.id);
      const waiter = this.pending.get(id);
      if (!waiter)
        {
        return;
        }
      this.pending.delete(id);
      if ("error" in frame)
        {
        waiter.reject(errorOf(frame.error));
        }
      else
        {
        waiter.resolve(frame.result ?? null);
        }
      return;
      }
    const params = frame.params;
    if (frame.method === "subscription.update" && isRow(params))
      {
      this.fan(params, "update");
      }
    if (frame.method === "subscription.end" && isRow(params))
      {
      this.fan(params, "end");
      }
    }

  // Deliver an update/end event to the subscription's owner and followers.
  private fan(params: Row, kind: "update" | "end"): void
    {
    const id = params.subscription;
    if (typeof id !== "string")
      {
      return;
      }
    const event: SubEvent = kind === "end"
      ? { kind: "end", reason: typeof params.reason === "string" ? params.reason : "" }
      : {
        kind: "update",
        subscription: id,
        version: typeof params.version === "number" ? params.version : 0,
        changes: Array.isArray(params.changes) ? params.changes.filter(isChange) : [],
        };
    for (const sub of this.live)
      {
      if (sub.id === id)
        {
        sub.listener(event);
        }
      }
    for (const listener of this.followers.get(id) ?? [])
      {
      listener(event);
      }
    }

  // Reject every in-flight call: the socket is gone.
  private failPending(): void
    {
    for (const waiter of this.pending.values())
      {
      waiter.reject(new Error("The socket closed."));
      }
    this.pending.clear();
    }
  }

// A change object of the subscription protocol.
function isChange(value: Json): value is Change
  {
  return isRow(value) && ("add" in value || "delete" in value || "replace" in value || "reset" in value);
  }

// The message of a JSON-RPC error frame.
function errorText(error: Json | undefined): string
  {
  if (isRow(error) && typeof error.message === "string")
    {
    return error.message;
    }
  return "The call failed.";
  }

// A JSON-RPC error frame as an Error: an ApiError when it carries a status
// or a problem document.
function errorOf(error: Json | undefined): Error
  {
  if (!isRow(error) || !isRow(error.data))
    {
    return new Error(errorText(error));
    }
  const data = error.data;
  const status = typeof data.status === "number" ? data.status : 0;
  const problem = data.problem;
  if (isRow(problem))
    {
    return new ApiError(
      {
      title: typeof problem.title === "string" ? problem.title : "Error",
      status: typeof problem.status === "number" ? problem.status : status,
      detail: typeof problem.detail === "string" ? problem.detail : errorText(error),
      code: typeof problem.code === "string" ? problem.code : "error",
      errors: fieldErrors(problem.errors),
      });
    }
  if (status !== 0)
    {
    return new ApiError(
      {
      title: "Error",
      status,
      detail: errorText(error),
      code: "error",
      });
    }
  return new Error(errorText(error));
  }

// The browser WebSocket as a FrameSocket; the tests substitute their own.
export function browserSocket(url: string, protocol: string): FrameSocket
  {
  const socket = new WebSocket(url, protocol);
  const frame: FrameSocket =
    {
    get readyState()
      {
      return socket.readyState;
      },
    onopen: null,
    onmessage: null,
    onclose: null,
    send(data)
      {
      if (socket.readyState !== WebSocket.OPEN)
        {
        return;
        }
      socket.send(data);
      },
    close(code)
      {
      socket.close(code);
      },
    };
  socket.onopen = () => frame.onopen?.();
  socket.onmessage = (event) => frame.onmessage?.({ data: event.data });
  socket.onclose = (event) => frame.onclose?.(event.code);
  return frame;
  }

// This page's WebSocket endpoint: the v2 path with the web client label
// (SPEC §7.2, decision 20).
export function wsUrl(page: { protocol: string; host: string } = location): string
  {
  const proto = page.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${page.host}/api/v2/ws?client=web`;
  }

// The page lifecycle of the one socket. `pagehide` and `freeze` close it
// (the document may be kept alive by the back/forward cache); `pageshow`
// with `persisted` and `resume` open it again. Hiding the tab does neither.
export function bindPageLifecycle(client: RpcClient, target: EventTarget = window): () => void
  {
  const onPageHide = () => client.park();
  const onFreeze = () => client.park();
  const onPageShow = (event: Event) =>
    {
    const persisted = (event as { persisted?: boolean }).persisted === true;
    if (persisted)
      {
      client.unpark();
      }
    };
  const onResume = () => client.unpark();
  target.addEventListener("pagehide", onPageHide);
  target.addEventListener("freeze", onFreeze);
  target.addEventListener("pageshow", onPageShow);
  target.addEventListener("resume", onResume);
  return () =>
    {
    target.removeEventListener("pagehide", onPageHide);
    target.removeEventListener("freeze", onFreeze);
    target.removeEventListener("pageshow", onPageShow);
    target.removeEventListener("resume", onResume);
    };
  }
