// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { expect, it } from "vitest";
import { kindBadge, lastSeenAt, peerLabel, readConnect, readUplink, uplinkHeadline } from "./uplink";

// The label helpers the header card, the vehicle cards and the admin
// vehicle list share.
it("uplink_kind_label_mqtt_mp_unknown", () =>
  {
  expect(uplinkHeadline(true, "mqtt")).toBe("Online via MQTT");
  expect(uplinkHeadline(true, "mp")).toBe("Online via MP");
  expect(uplinkHeadline(true, "carrier")).toBe("Online via carrier");
  expect(kindBadge(true, "mqtt")).toBe("MQTT");
  expect(kindBadge(true, "mp")).toBe("MP");
  expect(kindBadge(true, "carrier")).toBe("carrier");
  expect(kindBadge(false, "mqtt")).toBe("offline");
  });

it("peer_label_names_every_contract_interface", () =>
  {
  expect(peerLabel("mp")).toBe("MP");
  expect(peerLabel("mp-ws")).toBe("MP WebSocket");
  expect(peerLabel("mqtt")).toBe("MQTT");
  expect(peerLabel("http-v1")).toBe("HTTP v1");
  expect(peerLabel("ws-v2")).toBe("WebSocket");
  expect(peerLabel("other")).toBe("other");
  });

// `readUplink` reads the contract's `Connection`/`Uplink`. `disconnected_at`
// is decision 19 (ui-plan G2): present on a current server, omitted by an
// older one, and the view then carries an empty string so the screens fall
// back to `last_message_at` labelled "Last seen".
it("read_uplink_reads_the_connection_and_the_optional_disconnect", () =>
  {
  const full = readUplink(
    {
    online: false,
    uplink:
      {
      kind: "none",
      last_message_at: "2026-12-13T10:00:00Z",
      disconnected_at: "2026-12-13T10:05:00Z",
      },
    });
  expect(full.online).toBe(false);
  expect(full.lastMessageAt).toBe("2026-12-13T10:00:00Z");
  expect(full.disconnectedAt).toBe("2026-12-13T10:05:00Z");
  const older = readUplink({ online: false, uplink: { kind: "none", last_message_at: "2026-12-13T10:00:00Z" } });
  expect(older.disconnectedAt).toBe("");
  const nothing = readUplink(null);
  expect(nothing.online).toBe(false);
  expect(nothing.kind).toBe("");
  });

it("last seen is the last message, else the disconnect, else never", () =>
  {
  // The three shapes an uplink takes. An offline module that never sent a
  // message still has `disconnected_at`, and that is when it was last seen.
  const spoken = readUplink({ online: false, uplink: { kind: "none", last_message_at: "2026-12-13T10:00:00Z", disconnected_at: "2026-12-13T10:05:00Z" } });
  expect(lastSeenAt(spoken)).toBe("2026-12-13T10:00:00Z");
  const silent = readUplink({ online: false, uplink: { kind: "none", disconnected_at: "2026-12-13T10:05:00Z" } });
  expect(lastSeenAt(silent)).toBe("2026-12-13T10:05:00Z");
  const never = readUplink({ online: false, uplink: { kind: "none" } });
  expect(lastSeenAt(never)).toBe("");
  });

it("read_connect_reads_the_discovery_answer_or_nothing", () =>
  {
  const view = readConnect(
    {
    connect:
      {
      host: "ovms.example.org",
      mp: { port: 6867, tls_port: 6870 },
      mqtt: { port: 1883, tls_port: 8883 },
      },
    });
  expect(view?.host).toBe("ovms.example.org");
  expect(view?.mp).toEqual({ port: 6867, tls: 6870 });
  expect(view?.mqtt).toEqual({ port: 1883, tls: 8883 });
  expect(readConnect({})).toBeNull();
  expect(readConnect(null)).toBeNull();
  });
