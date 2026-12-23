// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the connect-a-module page: the MP and MQTT cards with copyable
// connection facts, the on-demand module password reveal, the re-auth-gated
// MQTT API key creation, and the off/missing-listener fallbacks (SPEC §15).

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { ConnectModule, ConnectSummary } from "./connect-module";

const SECRET = "super-secret-vehicle-pw";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// SPEC §15 "Connect a module": the MP card and the MQTT card side by side,
// every value with a copy button, the module password revealed on demand,
// and the MQTT API key created through `me.keys.create` behind the re-auth
// prompt.
const CONNECT =
  {
  api_version: "2",
  connect:
    {
    host: "ovms.example.org",
    mp: { port: 6867, tls_port: 6870 },
    mqtt: { port: 1883, tls_port: 8883 },
    },
  };

// Stubs the discovery, password-reveal, reauth and key-creation endpoints
// for one render.
function mockServer(overrides?: { connect?: unknown; keys?: () => Promise<unknown> })
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve(overrides?.connect ?? CONNECT);
      }
    if (method === "POST" && path === "/api/v2/vehicles/CAR1/password/reveal")
      {
      return Promise.resolve({ vehicle_password: SECRET });
      }
    // The probes the re-auth prompt makes before a credential op.
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ has_password: true });
      }
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-17T02:45:00Z" });
      }
    if (method === "POST" && path === "/api/v2/me/keys")
      {
      return overrides?.keys?.() ?? Promise.reject(new Error(`unexpected ${method} ${path}`));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("shows an MP card and an MQTT card with their steps", async () =>
  {
  mockServer();
  render(<ConnectModule username="alice" vehicleId="CAR1" />);

  expect(await screen.findByText("MP (OVMS v2 modules and apps)")).toBeTruthy();
  expect(screen.getByText("MQTT")).toBeTruthy();
  expect(screen.getByText(/Config, then Server V2/)).toBeTruthy();
  // The values sit next to their labels, each with a copy button.
  expect((await screen.findAllByText(/ovms\.example\.org/)).length).toBe(2);
  expect(screen.getByText("Vehicle ID")).toBeTruthy();
  expect(screen.getByText("CAR1")).toBeTruthy();
  expect(screen.getByText("Username")).toBeTruthy();
  expect(screen.getByText("alice")).toBeTruthy();
  expect(screen.getByText("ovms/alice/CAR1/#")).toBeTruthy();
  // Ports sit next to their labels (rule 3), never as one sentence; both
  // cards carry the labels.
  expect(screen.getAllByText("Port").length).toBe(2);
  expect(screen.getAllByText("6867").length).toBe(1);
  expect(screen.getAllByText("TLS port").length).toBe(2);
  expect(screen.getAllByText("6870").length).toBe(1);
  expect(screen.getAllByText("1883").length).toBe(1);
  expect(screen.getAllByText("8883").length).toBe(1);
  // The password is not on screen until it is asked for.
  expect(screen.queryByText(SECRET)).toBeNull();
  expect(screen.getByRole("button", { name: "Show" })).toBeTruthy();
  });

it("copy buttons have aria-labels and never the word Copy alone", async () =>
  {
  mockServer();
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  await screen.findByText("MP (OVMS v2 modules and apps)");
  const copies = screen.getAllByRole("button", { name: /^Copy / });
  expect(copies.length).toBeGreaterThanOrEqual(6);
  for (const button of copies)
    {
    expect(button.getAttribute("aria-label")).toMatch(/^Copy /);
    // Rule 8: the visible label of a copy control is an icon, not a word.
    expect(button.textContent).not.toBe("Copy");
    }
  });

it("reveal shows the module password once with a copy button", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  await screen.findByText("MP (OVMS v2 modules and apps)");

  await user.click(screen.getByRole("button", { name: "Show" }));
  expect(await screen.findByText(SECRET)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy Module password" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Hide" })).toBeTruthy();
  });

it("create API key sends mqtt permission and shows the secret once", async () =>
  {
  const user = userEvent.setup();
  mockServer(
    {
    keys: () => Promise.resolve({ id: "k1", name: "MQTT CAR1", permissions: ["mqtt"], format: "modern", created_at: "2026-12-17T02:00:00Z", last_used_at: null, username: "alice", key: "ovk_k1_secret" }),
    });
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  await screen.findByText("MQTT");

  await user.click(screen.getByRole("button", { name: "Create an API key for MQTT" }));
  // The name is prefilled from the vehicle; the mqtt permission is fixed.
  expect((screen.getByLabelText("Key name") as HTMLInputElement).value).toBe("MQTT CAR1");
  expect((screen.getAllByLabelText("mqtt permission (fixed)")).length).toBeGreaterThanOrEqual(1);
  await user.click(screen.getByRole("button", { name: "Create key" }));

  expect(await screen.findByText("ovk_k1_secret")).toBeTruthy();
  expect(screen.getAllByText("ovk_k1_secret")).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Copy key" })).toBeTruthy();
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/me/keys");
  expect(post?.[2]).toEqual({ name: "MQTT CAR1", permissions: ["mqtt"] });

  // The saved gate clears the panel; the next key can carry read as well.
  await user.click(screen.getAllByLabelText("I have copied and saved this key.")[0]);
  await user.click(screen.getByRole("button", { name: "I saved it" }));
  await user.click(screen.getByRole("button", { name: "Create an API key for MQTT" }));
  await user.click(screen.getAllByLabelText("Also allow read")[0]);
  await user.click(screen.getByRole("button", { name: "Create key" }));
  const second = rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/me/keys").at(-1);
  expect(second?.[2]).toEqual({ name: "MQTT CAR1", permissions: ["mqtt", "read"] });
  });

it("create API key asks for re-auth when the session is stale", async () =>
  {
  const user = userEvent.setup();
  let tries = 0;
  mockServer(
    {
    keys: () =>
      {
      tries += 1;
      if (tries === 1)
        {
        return Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "The last credential check is older than 10 minutes.", code: "reauth_required" }));
        }
      return Promise.resolve({ id: "k1", name: "MQTT CAR1", permissions: ["mqtt"], format: "modern", created_at: "2026-12-17T02:00:00Z", last_used_at: null, username: "alice", key: "ovk_k1_secret" });
      },
    });
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  await screen.findByText("MQTT");

  await user.click(screen.getByRole("button", { name: "Create an API key for MQTT" }));
  await user.click(screen.getByRole("button", { name: "Create key" }));

  // The prompt opens, one retry after it succeeds, and the secret shows.
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByText("ovk_k1_secret")).toBeTruthy();
  expect(tries).toBe(2);
  });

it("hides ports that are 0 and says when a listener is off", async () =>
  {
  const user = userEvent.setup();
  mockServer(
    {
    connect:
      {
      api_version: "2",
      connect:
        {
        host: "ovms.example.org",
        mp: { port: 0, tls_port: 0 },
        mqtt: { port: 1883, tls_port: 0 },
        },
      },
    });
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  await screen.findByText("MP (OVMS v2 modules and apps)");

  // A zero port shows nothing at all — no "Port 0".
  expect(screen.queryByText(/^Port 0$/)).toBeNull();
  expect(screen.queryByText(/^TLS port 0$/)).toBeNull();
  expect(screen.getByText("1883")).toBeTruthy();

  // A listener with both ports at 0 is off, and the card says so plainly.
  expect(screen.getByText("MP is off on this server.")).toBeTruthy();
  expect(screen.queryByText("Config, then Server V2")).toBeNull();
  void user;
  });

it("survives a missing connect object with the browser host", async () =>
  {
  mockServer({ connect: {} });
  render(<ConnectModule username="alice" vehicleId="CAR1" />);
  expect(await screen.findByText("MP (OVMS v2 modules and apps)")).toBeTruthy();
  // The fallback host is the browser's own; no port line of any kind.
  expect(screen.queryByText(/^Port /)).toBeNull();
  expect(screen.getAllByText("localhost").length).toBeGreaterThanOrEqual(2);
  });

it("the collapsed summary shows host, MP port and vehicle id", async () =>
  {
  mockServer();
  render(<ConnectSummary vehicleId="CAR1" />);
  expect(await screen.findByText("ovms.example.org")).toBeTruthy();
  expect(screen.getByText("6867")).toBeTruthy();
  expect(screen.getByText("CAR1")).toBeTruthy();
  expect(screen.getByText("Server host")).toBeTruthy();
  });
