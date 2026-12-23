// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the sign-in sessions page: the row contents and
// current-first ordering, signing out one session (including the current
// one) and all others behind their confirms, the retry, empty and capped
// list states, and the 401-after-delete explanation.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Sessions } from "./sessions";
import { ApiError } from "../rpc";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's Session schema, as me.sessions.list answers it.
function row(id: string, kind: string, current: boolean, ageMinutes: number)
  {
  return {
  id,
  kind,
  created_at: new Date(Date.now() - ageMinutes * 60_000).toISOString(),
  last_used_at: new Date(Date.now() - ageMinutes * 60_000).toISOString(),
  address: "203.0.113.9",
  user_agent: "Mozilla/5.0 (X11; Linux x86_64) Firefox/134.0",
  current,
  };
  }

let items: ReturnType<typeof row>[];

// Stands in `rest` for the session endpoints, tracking the row list across
// list, delete and sign-out-others.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/sessions"))
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "DELETE" && path.startsWith("/api/v2/me/sessions/"))
      {
      const id = decodeURIComponent(path.slice("/api/v2/me/sessions/".length));
      items = items.filter((item) => item.id !== id);
      return Promise.resolve(null);
      }
    if (method === "POST" && path === "/api/v2/me/sessions/sign-out-others")
      {
      items = items.filter((item) => item.current);
      return Promise.resolve(null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  items = [
    row("ses_current", "cookie", true, 5),
    row("ses_app", "token", false, 120),
    ];
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

// Looks up a rendered session row by its id, failing the test if absent.
function rowOf(id: string): HTMLElement
  {
  const row = document.querySelector(`[data-session-row="${id}"]`);
  if (row instanceof HTMLElement)
    {
    return row;
    }
  throw new Error(`missing session row ${id}`);
  }

it("renders rows with kind, times, address and agent, and the current badge", async () =>
  {
  mockServer();
  const { container } = render(<Sessions />);
  await screen.findByText("Browser");
  expect(screen.getByText("App or token")).toBeTruthy();
  // The "This session" badge sits only on the current row.
  expect(within(rowOf("ses_current")).getByText("This session")).toBeTruthy();
  expect(rowOf("ses_app").querySelector("[data-session-badge]")).toBeNull();
  // Last used is relative, with the exact time in the tooltip.
  const lastUsed = rowOf("ses_current").querySelector("[data-session-last-used]");
  expect(lastUsed?.textContent).toMatch(/min(ute)?s? ago/);
  expect(lastUsed?.querySelector("time")?.getAttribute("title")).toMatch(/\d{1,2}:\d{2}/);
  // The agent is shown as "<Browser> on <OS>", with the raw header in the title.
  const agent = rowOf("ses_app").querySelector("[data-session-agent]");
  expect(agent?.getAttribute("title")).toBe("Mozilla/5.0 (X11; Linux x86_64) Firefox/134.0");
  expect(agent?.textContent).toBe("Firefox on Linux");
  expect(container.textContent).toContain("203.0.113.9");
  });

it("shows the last used time of every session", async () =>
  {
  mockServer();
  render(<Sessions />);
  await screen.findByText("Browser");
  // The 2 h old app session reads as a relative time, not a raw date.
  expect(rowOf("ses_app").querySelector("[data-session-last-used]")?.textContent).toMatch(/h ago/);
  });

it("delete confirms, calls me.sessions.delete with the row id and refreshes", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<Sessions />);
  await screen.findByText("Browser");
  // Cancel leaves the session alone.
  await user.click(within(rowOf("ses_app")).getByRole("button", { name: "Sign out" }));
  expect(await screen.findByRole("dialog", { name: "Sign out this session?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  await user.click(within(screen.getByRole("dialog", { name: "Sign out this session?" })).getByRole("button", { name: "Cancel" }));
  // Confirm revokes it and the list refreshes without the row.
  await user.click(within(rowOf("ses_app")).getByRole("button", { name: "Sign out" }));
  await user.click(within(screen.getByRole("dialog", { name: "Sign out this session?" })).getByRole("button", { name: "Confirm sign out" }));
  await screen.findByText("Browser");
  expect(document.querySelector('[data-session-kind="token"]')).toBeNull();
  expect(document.querySelector('[data-session-kind="cookie"]')).toBeTruthy();
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE");
  expect(deleted?.[1]).toBe("/api/v2/me/sessions/ses_app");
  });

it("deleting the current row signs out here", async () =>
  {
  const user = userEvent.setup();
  const gone = vi.fn();
  mockServer();
  render(<Sessions onSessionGone={gone} />);
  await screen.findByText("Browser");
  // The current row's button reads "Sign out here".
  await user.click(within(rowOf("ses_current")).getByRole("button", { name: "Sign out here" }));
  await user.click(within(screen.getByRole("dialog", { name: "Sign out this session?" })).getByRole("button", { name: "Confirm sign out" }));
  const deleted = await vi.waitFor(() =>
    {
    const found = rest.mock.calls.find((call) => call[0] === "DELETE");
    if (!found)
      {
      throw new Error("no delete yet");
      }
    return found;
    });
  expect(deleted[1]).toBe("/api/v2/me/sessions/ses_current");
  // Behaves like logout: the page ends the client session.
  await vi.waitFor(() => expect(gone).toHaveBeenCalledTimes(1));
  });

it("error state shows the text and retries", async () =>
  {
  const user = userEvent.setup();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/sessions"))
      {
      return Promise.reject(new Error("The connection is down."));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Sessions />);
  expect(await screen.findByText("The connection is down.")).toBeTruthy();
  // Retry loads once the server answers.
  mockServer();
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("Browser")).toBeTruthy();
  });

it("empty list shows its own sentence", async () =>
  {
  items = [];
  mockServer();
  render(<Sessions />);
  expect(await screen.findByText("No sign-in sessions.")).toBeTruthy();
  });

it("rows are newest first, with the current session leading", async () =>
  {
  items = [
    row("ses_old", "cookie", false, 180),
    row("ses_current", "cookie", true, 120),
    row("ses_new", "token", false, 5),
    ];
  mockServer();
  render(<Sessions />);
  await screen.findByText("This session");
  const order = [...document.querySelectorAll("[data-session-row]")].map((node) => node.getAttribute("data-session-row"));
  // The current session leads even though it was used before the newest.
  expect(order).toEqual(["ses_current", "ses_new", "ses_old"]);
  expect(within(rowOf("ses_current")).getByRole("button", { name: "Sign out here" })).toBeTruthy();
  expect(within(rowOf("ses_old")).getByRole("button", { name: "Sign out" })).toBeTruthy();
  });

it("a 401 after signing out another session says why", async () =>
  {
  const user = userEvent.setup();
  const gone = vi.fn();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/sessions"))
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "DELETE")
      {
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "Sign in again.", code: "unauthorized" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Sessions onSessionGone={gone} />);
  await screen.findByText("Browser");
  await user.click(within(rowOf("ses_app")).getByRole("button", { name: "Sign out" }));
  await user.click(within(screen.getByRole("dialog", { name: "Sign out this session?" })).getByRole("button", { name: "Confirm sign out" }));
  expect(await screen.findByText("You were signed out because the server ended this session too.")).toBeTruthy();
  expect(gone).toHaveBeenCalledTimes(1);
  });

it("sign out all other sessions is disabled when only the current session remains", async () =>
  {
  items = [row("ses_current", "cookie", true, 5)];
  mockServer();
  render(<Sessions />);
  const button = await screen.findByRole("button", { name: "Sign out all other sessions" });
  expect((button as HTMLButtonElement).disabled).toBe(true);
  });

it("sign out all other sessions confirms, calls deleteOthers and reloads", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<Sessions />);
  await screen.findByText("Browser");
  await user.click(screen.getByRole("button", { name: "Sign out all other sessions" }));
  const dialog = await screen.findByRole("dialog", { name: "Sign out all other sessions?" });
  expect(within(dialog).getByText("Sign out every other session? This browser stays signed in.")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "POST")).toHaveLength(0);
  await user.click(within(dialog).getByRole("button", { name: "Sign out all other sessions" }));
  await screen.findByText("Browser");
  expect(document.querySelector('[data-session-kind="token"]')).toBeNull();
  expect(document.querySelector('[data-session-kind="cookie"]')).toBeTruthy();
  const posted = rest.mock.calls.find((call) => call[0] === "POST");
  expect(posted?.[1]).toBe("/api/v2/me/sessions/sign-out-others");
  expect((screen.getByRole("button", { name: "Sign out all other sessions" }) as HTMLButtonElement).disabled).toBe(true);
  });

it("a long list shows the ten most recently used, then the rest on demand", async () =>
  {
  const user = userEvent.setup();
  items = [row("ses_current", "cookie", true, 1)];
  for (let index = 0; index < 28; index += 1)
    {
    items.push(row(`ses_${index}`, "token", false, 10 + index));
    }
  mockServer();
  render(<Sessions />);
  await screen.findByText("This session");
  expect(document.querySelectorAll("[data-session-row]")).toHaveLength(10);
  // The oldest rows are the ones held back.
  expect(document.querySelector("[data-session-row=\"ses_27\"]")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Show all (29)" }));
  expect(document.querySelectorAll("[data-session-row]")).toHaveLength(29);
  expect(screen.queryByRole("button", { name: "Show all (29)" })).toBeNull();
  });

it("a client that is not a browser keeps its raw text", async () =>
  {
  items = [
    row("ses_current", "cookie", true, 5),
    { ...row("ses_script", "token", false, 30), user_agent: "Python-urllib/3.14" },
    ];
  mockServer();
  render(<Sessions />);
  await screen.findByText("Browser");
  const agent = rowOf("ses_script").querySelector("[data-session-agent]");
  expect(agent?.textContent).toBe("Python-urllib/3.14");
  expect(agent?.getAttribute("title")).toBe("Python-urllib/3.14");
  });

it("sign out all other sessions says so when the server has no operation", async () =>
  {
  const user = userEvent.setup();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/me/sessions"))
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/me/sessions/sign-out-others")
      {
      return Promise.reject(new ApiError({ title: "Not Implemented", status: 501, detail: "Not implemented.", code: "not_implemented" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Sessions />);
  await screen.findByText("Browser");
  await user.click(screen.getByRole("button", { name: "Sign out all other sessions" }));
  await user.click(within(await screen.findByRole("dialog", { name: "Sign out all other sessions?" })).getByRole("button", { name: "Sign out all other sessions" }));
  expect(await screen.findByText("Not available on this server yet.")).toBeTruthy();
  expect(document.querySelector('[data-session-kind="token"]')).toBeTruthy();
  });
