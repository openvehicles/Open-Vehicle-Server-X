// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the Admin Server panel's behaviour: the ServerInfo cards render
// contract fields only, counters warn above zero, and server.reload asks,
// reports applied and warnings inline, and refetches.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AdminServer } from "./admin-server";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's ServerInfo example, plus a `ports` member that is NOT in
// the schema — the panel must render contract fields only. The schema's
// optional `mqtt` member (port, tls_port) IS rendered when present.
const INFO = {
  version: "5.0.20261212-g1a2b3c4",
  public_name: "ovms.example.org",
  boot: "01JD5Z8V2K9Q4T6W7X3Y1A0B2C",
  started_at: "2026-12-10T02:00:00Z",
  uptime_seconds: 187200,
  connections: { mp: 41, mqtt: 12, http: 3, ws: 2 },
  counts: { users: 17, vehicles: 23, vehicles_online: 9, live_entries: 5120 },
  counters: { values_truncated: 0, records_dropped: 2, entries_refused: 0 },
  mqtt: { port: 1883, tls_port: 8883 },
  ports: { mp: 6867, http: 6868 },
  };
const RELOADED = {
  reloaded_at: "2026-12-15T08:30:00Z",
  applied: ["tls", "log"],
  warnings: ["The log level is unknown."],
  };

// Stubs `GET /api/v2/server` with `info` and the reload POST with the fixture result.
function mockServer(info: unknown = INFO)
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/server")
      {
      return Promise.resolve(info);
      }
    if (method === "POST" && path === "/api/v2/server/reload")
      {
      return Promise.resolve(RELOADED);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

// Reads a labelled field's rendered value by its `data-server-field` label.
function field(container: HTMLElement, label: string): string
  {
  const node = container.querySelector(`[data-server-field="${label}"]`);
  return node?.textContent ?? "";
  }

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("shows cards with labels next to values", async () =>
  {
  mockServer();
  const { container } = render(<AdminServer />);
  expect(await screen.findByText("5.0.20261212-g1a2b3c4")).toBeTruthy();

  expect(field(container, "Version")).toBe("5.0.20261212-g1a2b3c4");
  expect(field(container, "Public name")).toBe("ovms.example.org");
  expect(field(container, "Boot")).toBe("01JD5Z8V2K9Q4T6W7X3Y1A0B2C");
  expect(field(container, "Started")).toContain("2026");
  expect(field(container, "Uptime")).toBe("2 d 4 h");
  expect(field(container, "MP connections")).toBe("41");
  expect(field(container, "MQTT connections")).toBe("12");
  expect(field(container, "HTTP connections")).toBe("3");
  expect(field(container, "WS connections")).toBe("2");
  expect(field(container, "Users")).toBe("17");
  expect(field(container, "Vehicles")).toBe("23");
  expect(field(container, "Vehicles online")).toBe("9");
  expect(field(container, "Live entries")).toBe("5120");
  expect(field(container, "Values truncated")).toBe("0");
  expect(field(container, "Records dropped")).toBe("2");
  expect(field(container, "Entries refused")).toBe("0");
  // The contract's optional `mqtt` member renders when the server sends it;
  // 0 would mean "that listener is off".
  expect(field(container, "MQTT listeners")).toBe("1883 · TLS 8883");

  // Contract fields only: the fixture's extra `ports` member (not in the
  // ServerInfo schema) reaches no rendered value.
  expect(container.textContent).not.toContain("6867");
  expect(container.textContent).not.toContain("6868");
  const labels = Array.from(container.querySelectorAll("[data-server-field]")).map((node) => node.getAttribute("data-server-field"));
  expect(labels).toEqual(
    [
    "Version", "Public name", "Boot", "Started", "Uptime",
    "MP connections", "MQTT connections", "HTTP connections", "WS connections",
    "Users", "Vehicles", "Vehicles online", "Live entries",
    "Values truncated", "Records dropped", "Entries refused", "MQTT listeners",
    ]);

  // Rule 3: every label sits directly next to its value in a definition
  // list — the label column first, the value second, never spread apart.
  for (const list of Array.from(container.querySelectorAll("dl")))
    {
    const terms = list.querySelectorAll("dt");
    const definitions = list.querySelectorAll("dd");
    expect(terms.length).toBe(definitions.length);
    for (let index = 0; index < terms.length; index += 1)
      {
      expect(terms[index]!.nextElementSibling).toBe(definitions[index]);
      }
    }

  // The optional members are rendered only when the server sends them.
  cleanup();
  const withoutPublic: Record<string, unknown> = { ...INFO };
  delete withoutPublic.public_name;
  mockServer(withoutPublic);
  const second = render(<AdminServer />);
  expect(await screen.findByText("5.0.20261212-g1a2b3c4")).toBeTruthy();
  expect(second.container.querySelector('[data-server-field="Public name"]')).toBeNull();

  // The base binary answers no `mqtt` member yet: the row stays hidden
  // rather than showing invented ports.
  cleanup();
  const withoutMqtt: Record<string, unknown> = { ...INFO };
  delete withoutMqtt.mqtt;
  mockServer(withoutMqtt);
  const third = render(<AdminServer />);
  expect(await screen.findByText("5.0.20261212-g1a2b3c4")).toBeTruthy();
  expect(third.container.querySelector('[data-server-field="MQTT listeners"]')).toBeNull();
  });

it("counter warns when above zero", async () =>
  {
  mockServer();
  const { container } = render(<AdminServer />);
  await screen.findByText("5.0.20261212-g1a2b3c4");
  // Records dropped is 2 in the fixture: its row carries the warn badge;
  // the zero counters carry none.
  const dropped = container.querySelector('[data-server-field="Records dropped"]')!.closest("dd")!;
  expect(within(dropped).getByText("above zero")).toBeTruthy();
  const truncated = container.querySelector('[data-server-field="Values truncated"]')!.closest("dd")!;
  expect(within(truncated).queryByText("above zero")).toBeNull();
  const refused = container.querySelector('[data-server-field="Entries refused"]')!.closest("dd")!;
  expect(within(refused).queryByText("above zero")).toBeNull();
  });

it("registry states the online share as a fact", async () =>
  {
  mockServer();
  const { container } = render(<AdminServer />);
  await screen.findByText("5.0.20261212-g1a2b3c4");
  expect(field(container, "Vehicles online")).toBe("9");
  expect(field(container, "Vehicles")).toBe("23");
  });

it("reload asks, reports applied and warnings, and refetches", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { container } = render(<AdminServer />);
  await screen.findByText("5.0.20261212-g1a2b3c4");

  // The control asks first; nothing is posted until the confirm.
  await user.click(screen.getByRole("button", { name: "Reload configuration" }));
  expect(await screen.findByRole("dialog", { name: "Reload configuration" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "POST")).toHaveLength(0);

  // Cancel backs out without a call.
  const dialog = screen.getByRole("dialog", { name: "Reload configuration" });
  await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog", { name: "Reload configuration" })).toBeNull();
  expect(rest.mock.calls.filter((call) => call[0] === "POST")).toHaveLength(0);

  // Confirm reloads: the result reports applied and warnings inline, and
  // the panel refetches so the shown state is the post-reload one.
  const getsBefore = rest.mock.calls.filter((call) => call[0] === "GET" && call[1] === "/api/v2/server").length;
  await user.click(screen.getByRole("button", { name: "Reload configuration" }));
  await user.click(within(screen.getByRole("dialog", { name: "Reload configuration" })).getByRole("button", { name: "Confirm reload" }));
  expect(await screen.findByText("Configuration reloaded.")).toBeTruthy();
  expect(screen.getByText(/Applied: tls, log/)).toBeTruthy();
  expect(screen.getByText("The log level is unknown.")).toBeTruthy();
  const post = rest.mock.calls.find((call) => call[0] === "POST");
  expect(post?.[1]).toBe("/api/v2/server/reload");
  await vi.waitFor(() =>
    {
    expect(rest.mock.calls.filter((call) => call[0] === "GET" && call[1] === "/api/v2/server").length).toBe(getsBefore + 1);
    });
  expect(container.querySelector("[data-reload-warning]")).toBeTruthy();
  });

it("reload refusal shows the server's detail inline", async () =>
  {
  const user = userEvent.setup();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/server")
      {
      return Promise.resolve(INFO);
      }
    if (method === "POST" && path === "/api/v2/server/reload")
      {
      // The server's own 409 for a refused reload.
      return Promise.reject(new ApiError({ title: "Conflict", status: 409, detail: "The reload was refused.", code: "reload_refused" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<AdminServer />);
  await screen.findByText("5.0.20261212-g1a2b3c4");
  await user.click(screen.getByRole("button", { name: "Reload configuration" }));
  await user.click(within(screen.getByRole("dialog", { name: "Reload configuration" })).getByRole("button", { name: "Confirm reload" }));
  expect(await screen.findByText("The reload was refused.")).toBeTruthy();
  expect(screen.queryByText("Configuration reloaded.")).toBeNull();
  });
