// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { localClock, relativePhrase } from "../lib/time";

// The time helpers moved to `lib/time.ts`; these re-exports keep the old
// imports and tests working.
export { localClock, relativePhrase };

// The parts of the module uplink that screens read. The header card on the
// vehicle page and the vehicle cards on the list both build on this view.
export type UplinkView =
  {
  online: boolean;
  kind: string;
  connectedAt: string;
  lastMessageAt: string;
  disconnectedAt: string;
  address: string;
  };

// A JSON value narrowed to a plain object, or null for anything else.
function objectOf(value: unknown): Record<string, unknown> | null
  {
  if (!value || typeof value !== "object" || Array.isArray(value))
    {
    return null;
    }
  return value as Record<string, unknown>;
  }

// The string member of a row, or "" when absent or not a string.
function textOf(row: Record<string, unknown> | null, name: string): string
  {
  const value = row?.[name];
  return typeof value === "string" ? value : "";
  }

// `disconnected_at` is decision 19 of the contract (ui-plan G2): the server
// may omit it, so an absent member stays an empty string and the screens
// fall back to `last_message_at` labelled "Last seen".
// The one "Last seen" time. A connected module reports `last_message_at`;
// an offline one may carry only `disconnected_at` (when the session ended);
// a vehicle that has never connected carries neither, which is "Never".
export function lastSeenAt(view: Pick<UplinkView, "lastMessageAt" | "disconnectedAt">): string
  {
  if (view.lastMessageAt !== "")
    {
    return view.lastMessageAt;
    }
  return view.disconnectedAt;
  }

// Read the contract's `Connection`/`Uplink` into the screen view; absent members come out empty.
export function readUplink(connection: unknown): UplinkView
  {
  const doc = objectOf(connection);
  const uplink = objectOf(doc?.uplink);
  return {
    online: doc?.online === true,
    kind: textOf(uplink, "kind"),
    connectedAt: textOf(uplink, "connected_at"),
    lastMessageAt: textOf(uplink, "last_message_at"),
    disconnectedAt: textOf(uplink, "disconnected_at"),
    address: textOf(uplink, "address"),
    };
  }

// The headline of the uplink state: "Offline", or the transport the module is online through.
export function uplinkHeadline(online: boolean, kind: string): string
  {
  if (!online)
    {
    return "Offline";
    }
  if (kind === "mqtt")
    {
    return "Online via MQTT";
    }
  if (kind === "mp")
    {
    return "Online via MP";
    }
  if (kind === "" || kind === "none")
    {
    return "Online";
    }
  return `Online via ${kind}`;
  }

// The short badge of the uplink state, next to the headline.
export function kindBadge(online: boolean, kind: string): string
  {
  if (!online)
    {
    return "offline";
    }
  if (kind === "mqtt")
    {
    return "MQTT";
    }
  if (kind === "mp")
    {
    return "MP";
    }
  if (kind === "" || kind === "none")
    {
    return "online";
    }
  return kind;
  }

// The human label of an app interface, for the Apps tab cards.
export function peerLabel(iface: string): string
  {
  if (iface === "mqtt")
    {
    return "MQTT";
    }
  if (iface === "mp")
    {
    return "MP";
    }
  if (iface === "mp-ws")
    {
    return "MP WebSocket";
    }
  if (iface === "http-v1")
    {
    return "HTTP v1";
    }
  if (iface === "ws-v2")
    {
    return "WebSocket";
    }
  return iface;
  }

// The `connect` object of `api.get` (docs/api/http-v2.openapi.yaml): where
// a module or app connects. Public and not secret; the vehicle password is
// not here, it is read with `vehicle.password.reveal`.
export type ConnectView =
  {
  host: string;
  mp: { port: number; tls: number };
  mqtt: { port: number; tls: number };
  };

// The `{ port, tls }` pair of one listener; zeros when the answer omits it.
function portsOf(row: Record<string, unknown>, name: string): { port: number; tls: number }
  {
  const pair = row[name];
  if (!pair || typeof pair !== "object" || Array.isArray(pair))
    {
    return { port: 0, tls: 0 };
    }
  const item = pair as Record<string, unknown>;
  return {
    port: typeof item.port === "number" ? item.port : 0,
    tls: typeof item.tls_port === "number" ? item.tls_port : 0,
    };
  }

// Read the `connect` object of `api.get`, or null when the answer carries none.
export function readConnect(body: unknown): ConnectView | null
  {
  if (!body || typeof body !== "object" || Array.isArray(body))
    {
    return null;
    }
  const connect = (body as Record<string, unknown>).connect;
  if (!connect || typeof connect !== "object" || Array.isArray(connect))
    {
    return null;
    }
  const row = connect as Record<string, unknown>;
  return {
    host: typeof row.host === "string" ? row.host : "",
    mp: portsOf(row, "mp"),
    mqtt: portsOf(row, "mqtt"),
    };
  }
