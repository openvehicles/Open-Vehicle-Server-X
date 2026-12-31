// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the Notifications tab page: the per-channel
// delivery-target cards and the email form, the notification history over
// REST merged with the live subscription, and the test message.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { act } from "react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { NotificationsTab } from "./notifications-tab";
import type { SubState } from "../use-subscription";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's PushTarget examples: a mail registration carries the
// address in `value`; the app channels carry a masked token (`****` plus
// the last 4 characters) and come from the apps, never from this form. The
// mail row carries the server's real shape (handle.rs vehicle_push_create):
// the app_id is "mail:<address>" and the key_type is "email".
const MAIL = {
  id: "push_01JD5Z8V2K",
  type: "mail",
  value: "demo@example.org",
  app_id: "mail:demo@example.org",
  key_type: "email",
  created_at: "2026-12-01T10:00:00Z",
  last_used_at: "2026-12-12T08:31:00Z",
  last_error: null,
  };
const APNS = {
  id: "push_01JD5Z8V2L",
  type: "apns",
  app_id: "ovms-app",
  key_type: "production",
  value: "****3f2a",
  created_at: "2026-12-02T09:00:00Z",
  };
const EXPO = {
  id: "push_01JD5Z9A7M",
  type: "expo",
  app_id: "4c8e1f5a-2b7d-4a0e-9d34-6f1b2c3d4e5f",
  value: "****cdef",
  name: "Mark's iPhone",
  types: ["alert", "error"],
  created_at: "2026-12-31T09:00:00Z",
  last_used_at: null,
  last_error: null,
  };

let items: Record<string, unknown>[] = [MAIL, APNS];

// The stored notification pages the history card reads over REST, and the
// envelope members the tests vary (`next_cursor`, `persisted`).
let notifications: Record<string, unknown>[] = [];
let notifyNext: string | null = null;
let notifyPersisted: boolean | undefined = true;

// The query parameters of a notifications path.
function notifyQuery(path: string): URLSearchParams
  {
  const index = path.indexOf("?");
  return new URLSearchParams(index === -1 ? "" : path.slice(index + 1));
  }

// A live subscription state holding the given rows.
function notes(items_: Record<string, unknown>[]): SubState
  {
  return { data: { items: items_ }, status: "live", error: null, httpStatus: 200, changes: [] } as unknown as SubState;
  }

// The default server: the fixture registrations, an empty history, and mail set up.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/vehicles/DEMO/push")
      {
      const row = body as { type: string; value: string };
      const created = { id: "push_01JD5Z8V2M", type: row.type, value: row.value, app_id: `mail:${row.value.toLowerCase()}`, key_type: "email", created_at: "2026-12-15T08:00:00Z" };
      items = [...items, created];
      return Promise.resolve(created);
      }
    if (method === "DELETE" && path.startsWith("/api/v2/vehicles/DEMO/push/"))
      {
      const pushId = decodeURIComponent(path.slice("/api/v2/vehicles/DEMO/push/".length));
      items = items.filter((item) => String(item.id) !== pushId);
      return Promise.resolve(null);
      }
    if (method === "GET" && path.startsWith("/api/v2/vehicles/DEMO/notifications?"))
      {
      // The server filters `q` and `type`; the tests that look at rows set
      // `notifications` so the filter is easy to check, the rest get [].
      const query = notifyQuery(path);
      let rows = notifications;
      const q = (query.get("q") ?? "").toLowerCase();
      if (q !== "")
        {
        rows = rows.filter((row) => String(row.text ?? "").toLowerCase().includes(q));
        }
      const type = query.get("type");
      if (type !== null)
        {
        rows = rows.filter((row) => row.type === type);
        }
      const answer: Record<string, unknown> = { items: rows, next_cursor: notifyNext };
      if (notifyPersisted !== undefined)
        {
        answer.persisted = notifyPersisted;
        }
      return Promise.resolve(answer);
      }
    if (method === "POST" && path === "/api/v2/vehicles/DEMO/notifications")
      {
      return Promise.resolve({ id: "1042", type: "info", text: (body as { text: string }).text, at: "2026-12-15T08:00:00Z" });
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, email_verification: true, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  items = [MAIL, APNS];
  notifications = [];
  notifyNext = null;
  notifyPersisted = true;
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("renders Email, APNS, FCM and Expo cards even when empty", async () =>
  {
  mockServer();
  items = [];
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  expect(await screen.findByText("Email")).toBeTruthy();
  expect(screen.getByText("Push: iOS (APNS)")).toBeTruthy();
  expect(screen.getByText("Push: Android (FCM)")).toBeTruthy();
  expect(screen.getByText("Push: Expo")).toBeTruthy();
  expect(screen.getByText("No email addresses yet.")).toBeTruthy();
  expect(screen.getAllByText("None registered by the apps yet.")).toHaveLength(3);
  });

it("renders Alert, Error and Info as type filters over one table", async () =>
  {
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  expect(screen.getByRole("button", { name: "Alert" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Error" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Info" })).toBeTruthy();
  // "All" leads the chips, and the section label does not repeat the card.
  const chips = screen.getByRole("group", { name: "Notification type" });
  expect(within(chips).getAllByRole("button")[0]?.textContent).toBe("All");
  expect(within(chips).getAllByRole("button").map((chip) => chip.textContent)).toEqual(["All", "Alert", "Info", "Error"]);
  expect(screen.getAllByText("Notification history")).toHaveLength(1);
  // Send a test sits beside Notification history, not on its own row.
  const recent = screen.getByText("Notification history").closest("[data-slot='card']") as HTMLElement;
  const send = screen.getByText("Send a test").closest("[data-slot='card']") as HTMLElement;
  expect(recent.parentElement).toBe(send.parentElement);
  expect(recent.parentElement?.getAttribute("data-card-grid")).not.toBeNull();
  });

it("splits the registrations into one card per channel", async () =>
  {
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  expect(within(email).getByText("demo@example.org")).toBeTruthy();

  // The app channel shows the masked token with its app id and key type.
  const apns = screen.getByText("Push: iOS (APNS)").closest('[data-slot="card"]') as HTMLElement;
  expect(within(apns).getByText("****3f2a")).toBeTruthy();
  expect(within(apns).getByText(/App ovms-app · production/)).toBeTruthy();
  expect(within(apns).getByText("Registered by the OVMS app on your phone; remove here to stop.")).toBeTruthy();
  // The mail app_id is "mail:<address>"; the address shows once.
  expect(within(email).queryByText(/App mail:/)).toBeNull();
  });

it("shows the name of a phone when the registration has one", async () =>
  {
  mockServer();
  items = [EXPO];
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const expo = (await screen.findByText("Push: Expo")).closest('[data-slot="card"]') as HTMLElement;
  expect(within(expo).getByText("Mark's iPhone")).toBeTruthy();
  expect(within(expo).getByText("****cdef")).toBeTruthy();
  });

it("adds an email and refreshes from the server", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");

  await user.type(screen.getByLabelText("Email address"), "w6@example.test");
  await user.click(screen.getByRole("button", { name: "Add email" }));

  expect(await screen.findByText("w6@example.test")).toBeTruthy();
  // PushCreate is exactly {type: "mail", value}; nothing else rides along.
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles/DEMO/push");
  expect(post?.[2]).toEqual({ type: "mail", value: "w6@example.test" });
  // The list refreshes from vehicle.push.list, so the row is the server's.
  const gets = rest.mock.calls.filter((call) => call[0] === "GET" && call[1] === "/api/v2/vehicles/DEMO/push");
  expect(gets.length).toBeGreaterThanOrEqual(2);
  });

it("an empty email is refused before sending", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  // The input is type=email, so the browser refuses a malformed address
  // before the form even submits; the empty field hits the form's check.
  await user.click(screen.getByRole("button", { name: "Add email" }));
  expect(await screen.findByText("Enter an email address.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "POST")).toBe(false);
  });

it("mail not set up is said up front and the field is disabled", async () =>
  {
  const { ApiError } = await import("../rpc");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: false, email_verification: false, mail: false } });
      }
    return Promise.reject(new ApiError({ title: "Not Implemented", status: 404, detail: "Mail is not configured.", code: "feature_disabled" }));
    });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  expect(await screen.findByText("Email is not set up on this server.")).toBeTruthy();
  expect(screen.queryByLabelText("Email address")).toBeNull();
  expect(screen.queryByRole("button", { name: "Add email" })).toBeNull();
  expect(rest.mock.calls.some((call) => call[0] === "POST")).toBe(false);
  });

// public_url empty leaves password_reset and email_verification false even
// when [mail] is set up. auth.mail is the only signal that the form can send.
it("mail on with password reset and email verification off still shows the form", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: false, email_verification: false, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  expect(await screen.findByLabelText("Email address")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Add email" })).toBeTruthy();
  expect(screen.queryByText("Email is not set up on this server.")).toBeNull();
  });

it("feature_disabled reads as the email-not-set-up sentence", async () =>
  {
  const user = userEvent.setup();
  const { ApiError } = await import("../rpc");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.reject(new ApiError({ title: "Not Implemented", status: 404, detail: "Mail is not configured.", code: "feature_disabled" }));
      }
    // Discovery says mail is on, so the form is offered; the create still
    // answers feature_disabled and the sentence comes from the answer.
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, email_verification: true, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  await user.type(screen.getByLabelText("Email address"), "w6@example.test");
  await user.click(screen.getByRole("button", { name: "Add email" }));
  expect(await screen.findByText("Email is not set up on this server.")).toBeTruthy();
  });

it("deletes after confirm", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  await user.click(within(email).getByRole("button", { name: "Delete the mail registration demo@example.org" }));

  // The dialog names the target; cancel leaves it alone.
  expect(await screen.findByText("Delete this registration?")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);

  await user.click(within(email).getByRole("button", { name: "Delete the mail registration demo@example.org" }));
  await user.click(screen.getByRole("button", { name: "Delete registration" }));
  await waitFor(() => expect(screen.queryByText("demo@example.org")).toBeNull());
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE");
  expect(deleted?.[1]).toBe("/api/v2/vehicles/DEMO/push/push_01JD5Z8V2K");
  });

it("shows last used or a dash with the reason", async () =>
  {
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  // The mail row carries last_used_at (decision 19): the relative phrase.
  expect(within(email).getAllByText(/ago|just now/).length).toBeGreaterThan(0);
  // The apns row does not (an older server): a dash with the reason.
  const apns = screen.getByText("Push: iOS (APNS)").closest('[data-slot="card"]') as HTMLElement;
  const dash = within(apns).getByTitle("Not reported by this server");
  expect(dash.textContent).toBe("—");
  });

it("sends a test notification with the type and text", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  await user.type(screen.getByLabelText("Message"), "Hello from the web");
  await user.click(screen.getByRole("button", { name: "Send notification" }));
  const sent = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles/DEMO/notifications");
  expect(sent?.[2]).toEqual({ type: "info", text: "Hello from the web" });
  });

// SPEC §26.14: the history table is newest first. The server answers
// newest first; the merged display keeps that order.
it("notification history newest first", async () =>
  {
  mockServer();
  notifications =
    [
    { id: "1", type: "info", subtype: "boot", text: "older", at: "2026-12-13T00:00:00Z" },
    { id: "3", type: "info", subtype: "charge.done", text: "newest info", at: "2026-12-13T00:02:00Z" },
    { id: "2", type: "alert", subtype: "door", text: "newer alert", at: "2026-12-13T00:01:00Z" },
    ];
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("newest info");
  const texts = within(screen.getAllByRole("table").at(-1)!).getAllByText(/older|newest info|newer alert/).map((node) => node.textContent);
  expect(texts).toEqual(["newest info", "newer alert", "older"]);
  // The types carry the badge colours: alert red, error amber, info neutral.
  expect(screen.getByText("newer alert").closest("tr")?.querySelector("[data-note-type='alert']")?.textContent).toBe("alert");
  expect(screen.getByText("newest info").closest("tr")?.querySelector("[data-note-type='info']")?.textContent).toBe("info");
  });

it("live notification prepends without duplicate", async () =>
  {
  mockServer();
  const stored = { id: "3", type: "info", subtype: "charge.done", text: "stored", at: "2026-12-13T00:02:00Z" };
  notifications =
    [
    stored,
    { id: "2", type: "alert", subtype: "door", text: "older stored", at: "2026-12-13T00:01:00Z" },
    ];
  // The subscription snapshot holds the same row (same id): one copy only.
  const { rerender } = render(<NotificationsTab id="DEMO" allowed notes={notes([stored])} />);
  await screen.findByText("older stored");
  expect(screen.getAllByText("stored")).toHaveLength(1);

  // A live add (a new snapshot from the subscription) leads the table and
  // still leaves the stored row unshown twice.
  rerender(
    <NotificationsTab
      id="DEMO"
      allowed
      notes={notes([stored, { id: "4", type: "error", subtype: "dmc", text: "live one", at: "2026-12-13T00:03:00Z" }])}
    />);
  const texts = within(screen.getAllByRole("table").at(-1)!).getAllByText(/stored|live one/).map((node) => node.textContent);
  expect(texts).toEqual(["live one", "stored", "older stored"]);
  });

it("search sends q", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Notification history");
  await user.type(screen.getByRole("searchbox", { name: "Search notifications" }), "charge");
  await waitFor(() =>
    {
    const calls = rest.mock.calls.filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/vehicles/DEMO/notifications?"));
    expect(calls.some((call) => String(call[1]).includes("q=charge"))).toBe(true);
    });
  });

it("type chip sends type", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Notification history");
  await user.click(screen.getByRole("button", { name: "Error" }));
  await waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "GET" && String(call[1]).includes("type=error"))).toBe(true);
    });
  // All sends no type at all.
  await user.click(screen.getByRole("button", { name: "All" }));
  await waitFor(() =>
    {
    const latest = rest.mock.calls.filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/vehicles/DEMO/notifications?")).at(-1)?.[1] as string;
    expect(latest).not.toContain("type=");
    });
  });

it("load older uses cursor", async () =>
  {
  const user = userEvent.setup();
  const calls: string[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, mail: true } });
      }
    if (method === "GET" && path.startsWith("/api/v2/vehicles/DEMO/notifications?"))
      {
      calls.push(path);
      if (notifyQuery(path).get("cursor") === null)
        {
        return Promise.resolve(
          {
          items:
            [
            { id: "3", type: "info", subtype: "charge.done", text: "newest", at: "2026-12-13T00:02:00Z" },
            { id: "2", type: "alert", subtype: "door", text: "middle", at: "2026-12-13T00:01:00Z" },
            ],
          next_cursor: "c1",
          persisted: true,
          });
          }
        return Promise.resolve(
          {
          items: [{ id: "1", type: "info", subtype: "boot", text: "oldest", at: "2026-12-13T00:00:00Z" }],
          next_cursor: null,
          persisted: true,
          });
        }
      return Promise.reject(new Error(`unexpected ${method} ${path}`));
      });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("newest");
  expect(screen.queryByText("oldest")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Load older" }));
  expect(await screen.findByText("oldest")).toBeTruthy();
  expect(calls[1]).toContain("cursor=c1");
  // The server returned none: the button goes away.
  expect(screen.queryByRole("button", { name: "Load older" })).toBeNull();
  });

it("persisted false shows note", async () =>
  {
  mockServer();
  notifyPersisted = false;
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  expect(await screen.findByText("History is off on this server; showing the last 50 since it started.")).toBeTruthy();
  });

it("multi-line text kept", async () =>
  {
  mockServer();
  notifications = [{ id: "5", type: "info", text: "Line one\nLine two", at: "2026-12-13T00:04:00Z" }];
  const { container } = render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await waitFor(() =>
    {
    expect(container.querySelector("[data-note-text]")?.textContent).toBe("Line one\nLine two");
    });
  // The newline survives: the cell keeps the white space.
  expect(container.querySelector("[data-note-text]")?.className).toContain("whitespace-pre-wrap");
  });

// The stale-response guard (w7f U3) survives the rebuild: a late answer
// for the previous vehicle never overwrites the view.
it("a stale push list never overwrites a vehicle switch", async () =>
  {
  let releaseSlow: ((value: unknown) => void) | null = null;
  const slowList = new Promise((resolve) =>
    {
    releaseSlow = resolve;
    });
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/SLOW/push")
      {
      return slowList;
      }
    if (method === "GET" && path === "/api/v2/vehicles/FAST/push")
      {
      return Promise.resolve({ items: [{ id: "push_fast", type: "mail", value: "fast@example.test", created_at: "2026-12-15T08:00:00Z" }], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  const { rerender } = render(<NotificationsTab id="SLOW" allowed notes={notes([])} />);
  rerender(<NotificationsTab id="FAST" allowed notes={notes([])} />);
  expect(await screen.findByText("fast@example.test")).toBeTruthy();
  await act(async () =>
    {
    releaseSlow?.({ items: [{ id: "push_slow", type: "mail", value: "slow@example.test", created_at: "2026-12-14T08:00:00Z" }], next_cursor: null });
    });
  expect(screen.queryByText("slow@example.test")).toBeNull();
  expect(screen.getByText("fast@example.test")).toBeTruthy();
  });

it("a viewer sees the registrations but no controls", async () =>
  {
  mockServer();
  render(<NotificationsTab id="DEMO" allowed={false} notes={notes([])} />);
  await screen.findByText("Email");
  expect(screen.queryByLabelText("Email address")).toBeNull();
  expect(screen.queryByRole("button", { name: "Send notification" })).toBeNull();
  expect(screen.queryByRole("button", { name: /Delete the mail registration/ })).toBeNull();
  });

it("the add email field sits inside the Email card", async () =>
  {
  mockServer();
  items = [];
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  expect(within(email).getByLabelText("Email address")).toBeTruthy();
  expect(within(email).getByRole("button", { name: "Add email" })).toBeTruthy();
  // An empty push card is one line, not a tall empty state.
  const apns = screen.getByText("Push: iOS (APNS)").closest('[data-slot="card"]') as HTMLElement;
  expect(within(apns).getByText("None registered by the apps yet.")).toBeTruthy();
  expect(apns.querySelector('[data-slot="table"]')).toBeNull();
  });

it("an empty test message says what is needed only after a submit", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  // Nothing is said before the user has tried to send.
  expect(screen.queryByText("Message required")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Send notification" }));
  expect(await screen.findByText("Message required")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Send notification" }).hasAttribute("disabled")).toBe(false);
  });

const PENDING = {
  id: "push_pending",
  type: "mail",
  value: "pending@example.test",
  verified: false,
  created_at: "2026-12-16T08:00:00Z",
  last_used_at: "2026-12-16T08:05:00Z",
  };

it("an unverified email row shows the badge, a Resend action and a dash", async () =>
  {
  const user = userEvent.setup();
  items = [PENDING];
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  expect(within(email).getByText("Waiting for confirmation")).toBeTruthy();
  // Nothing has been delivered, so last used is a dash, not the stored time.
  expect(email.querySelector("[data-push-last-used]")?.textContent).toBe("—");
  await user.click(within(email).getByRole("button", { name: "Resend" }));
  const resent = rest.mock.calls.find((call) => call[0] === "POST" && String(call[1]).endsWith("/resend"));
  expect(resent?.[1]).toBe("/api/v2/vehicles/DEMO/push/push_pending/resend");
  });

it("a verified row and a row without verified show as before", async () =>
  {
  items = [{ ...MAIL, verified: true }, APNS];
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  expect(within(email).queryByText("Waiting for confirmation")).toBeNull();
  expect(within(email).queryByRole("button", { name: "Resend" })).toBeNull();
  expect(within(email).getAllByText(/ago|just now/).length).toBeGreaterThan(0);
  });

it("resend says so when sent too often", async () =>
  {
  const user = userEvent.setup();
  const { ApiError } = await import("../rpc");
  items = [PENDING];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path.endsWith("/resend"))
      {
      return Promise.reject(new ApiError({ title: "Too Many Requests", status: 429, detail: "Slow down.", code: "rate_limited" }));
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  const email = (await screen.findByText("Email")).closest('[data-slot="card"]') as HTMLElement;
  await user.click(within(email).getByRole("button", { name: "Resend" }));
  expect(await screen.findByText("Sent too often. Try again later.")).toBeTruthy();
  });

it("adding an address says a confirmation link was sent", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  await user.type(screen.getByLabelText("Email address"), "w10@example.test");
  await user.click(screen.getByRole("button", { name: "Add email" }));
  expect(await screen.findByText("We sent a confirmation link to w10@example.test. Nothing is sent there until it is confirmed.")).toBeTruthy();
  });

it("adding an already verified address says nothing about a link", async () =>
  {
  const user = userEvent.setup();
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/push")
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/vehicles/DEMO/push")
      {
      const row = body as { type: string; value: string };
      const created = { id: "push_own", type: row.type, value: row.value, verified: true, created_at: "2026-12-15T08:00:00Z" };
      items = [...items, created];
      return Promise.resolve(created);
      }
    if (method === "GET" && path === "/api/v2")
      {
      return Promise.resolve({ auth: { password_reset: true, mail: true } });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<NotificationsTab id="DEMO" allowed notes={notes([])} />);
  await screen.findByText("Email");
  await user.type(screen.getByLabelText("Email address"), "owner@example.test");
  await user.click(screen.getByRole("button", { name: "Add email" }));
  expect(await screen.findByText("owner@example.test")).toBeTruthy();
  expect(screen.queryByText(/confirmation link/)).toBeNull();
  });
