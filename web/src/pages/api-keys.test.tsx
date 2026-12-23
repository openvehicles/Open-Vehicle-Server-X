// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the API keys section: a list that never carries a
// secret, creation whose full `ovk_…` value is shown exactly once behind a
// save confirmation, deletion behind an inline confirm, and the server's
// own refusal staying inline on the create form.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { ApiKeys } from "./api-keys";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's ApiKey schema carries no secret member at all; the list
// fixture is exactly what `me.keys.list` can answer.
type KeyRow =
  {
  id: string;
  name: string;
  permissions: string[];
  format: string;
  created_at: string;
  last_used_at: string | null;
  username: string;
  };

const KEY: KeyRow = {
  id: "k7Hq2Zp9",
  name: "Home Assistant",
  permissions: ["read", "mqtt"],
  format: "modern",
  created_at: "2026-12-01T10:00:00Z",
  last_used_at: null,
  username: "demo",
  };
const SECRET = "ovk_k7Hq2Zp9_SHOWNONCEvalue";
const CREATED = { ...KEY, key: SECRET };

let items: KeyRow[] = [KEY];

// Stands in `rest` for the key endpoints, tracking the row list across
// list, create and delete.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/keys"))
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/me/keys")
      {
      const row = body as { name: string; permissions: string[] };
      const created = { ...CREATED, id: "newkey01", name: row.name, permissions: row.permissions };
      items = [...items, created];
      return Promise.resolve(created);
      }
    if (method === "DELETE" && path.startsWith("/api/v2/me/keys/"))
      {
      const id = decodeURIComponent(path.slice("/api/v2/me/keys/".length));
      items = items.filter((item) => item.id !== id);
      return Promise.resolve(null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  items = [KEY];
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("keys list renders masked values", async () =>
  {
  mockServer();
  const { container } = render(<ApiKeys />);
  const row = await screen.findByText("Home Assistant").then((node) => node.closest("tr") as HTMLElement);
  expect(row).toBeTruthy();
  // No secret exists in the list response, and none may reach the DOM: the
  // row shows the label, the permissions and the dates only.
  expect(row.textContent).toContain("read, mqtt");
  expect(row.textContent).toContain("Never");
  expect(container.textContent).not.toContain(SECRET);
  expect(container.textContent).not.toMatch(/ovk_/);
  expect(screen.queryByRole("button", { name: "Copy key" })).toBeNull();
  });

it("shows the last used time of a used key", async () =>
  {
  items = [{ ...KEY, last_used_at: "2026-12-15T09:00:00Z" }];
  mockServer();
  render(<ApiKeys />);
  const row = await screen.findByText("Home Assistant").then((node) => node.closest("tr") as HTMLElement);
  const lastUsed = row.textContent ?? "";
  expect(lastUsed).not.toContain("Never");
  // The exact time is in the tooltip of the relative phrase (the second
  // time element; the first is the Created cell).
  const times = row.querySelectorAll("time");
  expect(times[times.length - 1]?.getAttribute("title")).toContain("15 Dec 2026");
  });

it("key create shows the secret once then never again", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<ApiKeys />);
  await screen.findByText("Home Assistant");
  await user.click(screen.getByRole("button", { name: "New key" }));
  await user.type(screen.getByLabelText("Label"), "Nightly script");
  await user.click(screen.getByRole("checkbox", { name: "read" }));
  const [created] = await Promise.all(
    [
    screen.findByText(SECRET),
    user.click(screen.getByRole("button", { name: "Create key" })),
    ]);
  expect(created.textContent).toBe(SECRET);
  // The whole value appears exactly once, behind a save confirmation.
  expect(screen.getAllByText(SECRET)).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Copy key" })).toBeTruthy();
  expect((screen.getByRole("button", { name: "I saved it" }) as HTMLButtonElement).disabled).toBe(true);
  await user.click(screen.getByRole("checkbox", { name: /I have copied and saved this key/ }));
  expect((screen.getByRole("button", { name: "I saved it" }) as HTMLButtonElement).disabled).toBe(false);
  await user.click(screen.getByRole("button", { name: "I saved it" }));
  // After finishing, the secret is gone for good: the refreshed list comes
  // from me.keys.list, which never carries one.
  expect(await screen.findByText("Nightly script")).toBeTruthy();
  expect(screen.queryByText(SECRET)).toBeNull();
  expect(document.body.textContent).not.toContain(SECRET);
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/me/keys");
  expect(post?.[2]).toEqual({ name: "Nightly script", permissions: ["read"] });
  });

it("key delete confirms", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<ApiKeys />);
  const row = (await screen.findByText("Home Assistant")).closest("tr");
  expect(row).toBeTruthy();
  // Cancel leaves the key alone.
  await user.click(within(row as HTMLElement).getByRole("button", { name: "Delete" }));
  expect(await screen.findByRole("dialog", { name: "Delete this key?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  await user.click(within(screen.getByRole("dialog", { name: "Delete this key?" })).getByRole("button", { name: "Cancel" }));
  // Confirm revokes it and the list refreshes without the row.
  await user.click(within(row as HTMLElement).getByRole("button", { name: "Delete" }));
  await user.click(within(screen.getByRole("dialog", { name: "Delete this key?" })).getByRole("button", { name: "Confirm delete" }));
  await screen.findByText("No API keys yet.");
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE");
  expect(deleted?.[1]).toBe("/api/v2/me/keys/k7Hq2Zp9");
  });

it("key create shows the server refusal inline", async () =>
  {
  // The credential-ops rule: an API-key-authenticated session is refused
  // with 403; the page runs on the cookie, so this only ever surfaces as
  // the server's own text, inline.
  const user = userEvent.setup();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/keys"))
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/me/keys")
      {
      return Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "An API key cannot create another key.", code: "forbidden" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<ApiKeys />);
  await screen.findByText("No API keys yet.");
  await user.click(screen.getByRole("button", { name: "New key" }));
  await user.type(screen.getByLabelText("Label"), "Refused");
  await user.click(screen.getByRole("checkbox", { name: "read" }));
  await user.click(screen.getByRole("button", { name: "Create key" }));
  expect(await screen.findByText("An API key cannot create another key.")).toBeTruthy();
  // Still usable: the form stays open with its input.
  expect(screen.getByLabelText("Label")).toBeTruthy();
  });