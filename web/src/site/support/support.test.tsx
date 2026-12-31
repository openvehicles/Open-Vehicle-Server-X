// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The support pages, against the contract (docs/api/http-v2.openapi.yaml,
// `support.*`, `vehicle.grants.*`, `discuss.preview`, `files.create`,
// `vehicles.list`). The server half is another round; `rest` is mocked and
// the fixtures follow the schema shapes.

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { Support } from "./index";
import { listOwnVehicles } from "./api";
import { eventSentence } from "./format";
import type { DiscussEvent } from "./api";
import { ApiError, type Json } from "../../rpc";
import type { Grant, Ticket, TicketView } from "./api";
import type { Place, SupportView } from "../../router";

const rest = vi.hoisted(() => vi.fn());
const sessionGo = vi.hoisted(() => vi.fn());
const toasted = vi.hoisted(() =>
  ({
  error: vi.fn(),
  success: vi.fn(),
  message: vi.fn(),
  warning: vi.fn(),
  }));

vi.mock("sonner", () => ({ toast: toasted }));
const sessionState = vi.hoisted(() =>
  ({
  account: { username: "alice", admin: false, mustChange: false, totp: false } as { username: string; admin: boolean; mustChange: boolean; totp: boolean },
  }));

vi.mock("../../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../../rpc")>("../../rpc");
  return {
    ...actual,
    rest,
    };
  });

vi.mock("../../session", async () =>
  {
  const actual = await vi.importActual<typeof import("../../session")>("../../session");
  return {
    ...actual,
    useSession: () =>
      ({
      account: sessionState.account,
      auth: null,
      client: null,
      place: { name: "support", at: { view: "list", query: "" } },
      go: sessionGo,
      ready: true,
      link: "live",
      unavailable: false,
      generation: 0,
      }) as unknown as ReturnType<typeof actual.useSession>,
    };
  });

// The ticket and new-ticket editors mount the Markdown editor through a
// lazy chunk (`support/editor.tsx`). The first import can outlast a
// query's poll window when the suite runs beside the cargo gates (the
// w4 full-suite runs tripped three tests exactly there), so the module
// is loaded here — before any test's assertion window — and the tests
// observe the editor, not the module load (the w4 house pattern).
beforeAll(async () =>
  {
  await import("@/components/markdown-editor");
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  sessionGo.mockClear();
  toasted.error.mockClear();
  toasted.success.mockClear();
  toasted.message.mockClear();
  toasted.warning.mockClear();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionState.account = { username: "alice", admin: false, mustChange: false, totp: false };
  Object.defineProperty(window, "innerWidth", { value: 1024, configurable: true });
  });

// The body editor re-renders its markdown preview on every keystroke
// (SPEC 26.12), so driving it key by key costs a full editor render per
// character — under the parallel stage gate that alone outlasted the
// test budget (the w4 finding). The observable is the body the submit
// call carries, so the tests set it with one change event instead of
// one event per character, and keep typing where it is cheap (title,
// selects).
async function typeBody(text: string)
  {
  fireEvent.change(await screen.findByLabelText("Ticket body"), { target: { value: text } });
  }

// Set the mocked session account for the following renders.
function asUser(username: string, admin = false)
  {
  sessionState.account = { username, admin, mustChange: false, totp: false };
  }

// Renders the page with working place state, like the router: `go` updates
// the place the page sees, so filter typing flows back as in the browser
// (the plain mock would leave the controlled inputs empty after a tick).
function Harness({ initial }: { initial: SupportView })
  {
  const [place, setPlace] = useState<Place>({ name: "support", at: initial });
  sessionGo.mockImplementation((next: Place) => setPlace(next));
  return <Support at={place.name === "support" ? (place.at as SupportView) : initial} go={sessionGo} />;
  }

const T0 = "2026-12-18T08:30:00Z";
const T1 = "2026-12-18T09:00:00Z";
const T2 = "2026-12-18T09:10:00Z";
const T3 = "2026-12-19T10:00:00Z";

// A ticket fixture (schema Ticket), overridden per test.
function ticket(overrides: Partial<Ticket> = {}): Ticket
  {
  return {
    id: 7,
    title: "Cannot reach my car",
    status: "open",
    status_at: T0,
    opener_name: "alice",
    opener: "alice",
    assignee: null,
    vehicle: { id: "DEMO", name: "Demo car" },
    vehicle_name: "Demo car",
    support_access: null,
    created_at: T0,
    last_post_at: T0,
    post_count: 1,
    unread: 0,
    ...overrides,
    };
  }

// A post fixture (schema DiscussPost), overridden per test.
function postOf(id: number, overrides: Record<string, Json> = {}): Json
  {
  return {
    id,
    thread_id: 7,
    kind: "post",
    author_name: "alice",
    author: "alice",
    html: "<p>Module shows offline.</p>",
    event: null,
    created_at: T1,
    edited_at: null,
    edited_by_other: false,
    hidden: false,
    attachments: [],
    ...overrides,
    };
  }

// An event-post fixture (schema DiscussPost with `kind` "event").
function eventOf(id: number, event: Json, createdAt: string): Json
  {
  return {
    id,
    thread_id: 7,
    kind: "event",
    author_name: "alice",
    author: "alice",
    html: null,
    event,
    created_at: createdAt,
    edited_at: null,
    edited_by_other: false,
    hidden: false,
    attachments: [],
    };
  }

// A support.ticket.get answer fixture, overridden per test.
function ticketView(overrides: Record<string, Json> = {}): TicketView
  {
  return {
    ticket: ticket(),
    posts: { items: [postOf(901) as never], next_cursor: null, prev_cursor: null },
    activity: [],
    grants: [],
    engineers: null,
    can: { reply: false, close: false, assign: false, grant: false, request_access: false, summaries: false, reply_blocked: null, muted_until: null },
    locked: false,
    last_read_post_id: null,
    ...overrides,
    } as TicketView;
  }

// An active grant fixture (schema Grant) made from ticket 7.
function activeGrant(overrides: Partial<Grant> = {}): Grant
  {
  return {
    id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f",
    vehicle_id: "DEMO",
    grantee: "tech2",
    perms: "read",
    created_by: "alice",
    created_at: T0,
    expires_at: new Date(Date.now() + 7 * 86_400_000).toISOString(),
    revoked_at: null,
    revoked_by: null,
    ticket_id: 7,
    ...overrides,
    };
  }

it("user sees own tickets and new ticket button", async () =>
  {
  asUser("alice");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets"))
      {
      return Promise.resolve(
        {
        items:
          [
          ticket({ unread: 2 }),
          ticket({ id: 8, title: "Bluetooth will not pair", status: "answered", assignee: "tech2", unread: 0 }),
          ],
        next_cursor: null,
        });
      }
    return Promise.resolve({});
    });
  render(<Support at={{ view: "list", query: "" }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  expect(screen.getByText("Bluetooth will not pair")).toBeTruthy();
  expect(screen.getByText("My tickets")).toBeTruthy();
  expect(screen.getByRole("button", { name: "New ticket" })).toBeTruthy();
  expect(screen.getByLabelText("2 unread")).toBeTruthy();
  const link = screen.getByRole("link", { name: "Cannot reach my car" });
  expect(link.getAttribute("href")).toBe("/support/t/7");
  expect(screen.getAllByText("Waiting for support").length).toBeGreaterThan(0);
  expect(screen.getAllByText("Waiting for you").length).toBeGreaterThan(0);
  // No queue filters for a normal user: sending `assignee` would be 400.
  expect(screen.queryByLabelText("Assignee")).toBeNull();
  expect(screen.queryByLabelText("Opener")).toBeNull();
  // The one support page: a normal user gets no Queue tab.
  expect(screen.queryByRole("button", { name: "Queue" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Assigned to me" })).toBeNull();
  });

it("engineer queue filters go into the url", async () =>
  {
  asUser("tech2");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets"))
      {
      return Promise.resolve({ items: [ticket({ opener_name: "alice" })], next_cursor: null, can: { queue: true } });
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "list", query: "" }} />);
  await screen.findByText("Cannot reach my car");
  // The default tab for an engineer is Queue; the tab lands in the URL.
  expect(screen.getByRole("button", { name: "My tickets" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Assigned to me" })).toBeTruthy();
  expect(sessionGo.mock.calls.some((call) => ((call[0] as { at: { view: string; query: string } }).at).query === "tab=queue")).toBe(true);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Assignee"), "me");
  expect(sessionGo.mock.calls.map((call) => ((call[0] as { at: { view: string; query: string } }).at).query)).toContain("tab=queue&assignee=m");
  await user.type(screen.getByLabelText("Opener"), "alice");
  const seen = sessionGo.mock.calls.map((call) => ((call[0] as { at: { view: string; query: string } }).at).query);
  // Filters combine: the assignee stayed while the opener was typed.
  expect(seen).toContain("tab=queue&assignee=me&opener=alice");
  await user.click(screen.getByRole("button", { name: "Waiting for support" }));
  expect(sessionGo.mock.calls.some((call) => /(^|&)status=open(&|$)/.test(((call[0] as { at: { view: string; query: string } }).at).query))).toBe(true);
  // Every change stayed a support list place.
  for (const call of sessionGo.mock.calls)
    {
    expect(call[0]).toEqual({ name: "support", at: { view: "list", query: (call[0] as { at: { query: string } }).at.query } });
    }
  });

it("the Assigned to me tab filters assignee me", async () =>
  {
  asUser("tech2");
  const calls: string[] = [];
  rest.mockImplementation((_method: string, path: string) =>
    {
    calls.push(path);
    if (path.startsWith("/api/v2/support/tickets"))
      {
      return Promise.resolve({ items: [], next_cursor: null, can: { queue: true } });
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "list", query: "tab=assigned" }} />);
  await waitFor(() =>
    {
    expect(calls.some((path) => path.startsWith("/api/v2/support/tickets?assignee=me&"))).toBe(true);
    });
  });

it("ticket timeline formats events and activity without raw codes", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ status: "closed", assignee: "tech2", status_at: T3, last_post_at: T3 }),
        posts:
          {
          items:
            [
            eventOf(900, { kind: "opened", by: "alice" }, T0) as never,
            postOf(901) as never,
            eventOf(902, { kind: "assigned", by: "tech2", to: "tech2" }, T2) as never,
            eventOf(903, { kind: "grant", by: "alice", to: "tech2", perms: "read", hours: 48 }, T2) as never,
            eventOf(904, { kind: "closed", by: "alice" }, T3) as never,
            ],
          next_cursor: null,
          prev_cursor: null,
          },
        activity:
          [
          { at: "2026-12-18T10:00:00Z", kind: "view", actor: "tech2", detail: "status, metrics" },
          { at: "2026-12-18T10:05:00Z", kind: "grant.created", actor: "tech2", detail: "grantee=tech2 perms=read expires_at=2026-12-20T10:05:00Z" },
          ],
        last_read_post_id: 899,
        }));
      }
    return Promise.resolve(null);
    });
  const { container } = render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("Module shows offline.")).toBeTruthy();
  expect(screen.getByText("alice opened the ticket")).toBeTruthy();
  // SPEC §26.13 "Assignment": the plain sentence, whoever it is.
  expect(screen.getByText("tech2 assigned the ticket to tech2")).toBeTruthy();
  expect(screen.getByText("alice gave tech2 read access for 48 hours")).toBeTruthy();
  expect(screen.getByText("alice closed the ticket")).toBeTruthy();
  expect(screen.getByText("tech2 viewed status, metrics")).toBeTruthy();
  expect(screen.getByText(/tech2's read access started, until \d{2} \w{3} \d{4}, \d{2}:\d{2}/)).toBeTruthy();
  // No raw codes, no epoch numbers.
  expect(container.textContent).not.toContain("grant.created");
  expect(container.textContent).not.toMatch(/1[6-9]\d{10}/);
  // Showing the posts moved the read marker to the last post.
  await waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/support/tickets/7/read" && (call[2] as Record<string, Json>).last_post_id === 904)).toBe(true);
    });
  });

// Finding 2: the server writes `opened` for the status change a reply to
// a closed ticket makes; the timeline already shows the real opening, so
// any `opened` event that is not the first item reads as a reopen.
it("assignment events read as the sentences of SPEC 26.13", () =>
  {
  expect(eventSentence({ kind: "assigned", by: "bob", to: "bob" } as DiscussEvent, T1)).toBe("bob assigned the ticket to bob");
  expect(eventSentence({ kind: "assigned", by: "bob", to: "tech2" } as DiscussEvent, T1)).toBe("bob assigned the ticket to tech2");
  expect(eventSentence({ kind: "unassigned", by: "bob" } as DiscussEvent, T1)).toBe("bob unassigned the ticket");
  });

it("an opened event that is not first reads reopened", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        posts:
          {
          items:
            [
            eventOf(900, { kind: "opened", by: "alice" }, T0) as never,
            postOf(901) as never,
            eventOf(902, { kind: "closed", by: "tech2" }, T2) as never,
            postOf(903, { author: "alice", author_name: "alice", html: "<p>It broke again.</p>", created_at: T3 }) as never,
            eventOf(904, { kind: "opened", by: "alice" }, T3) as never,
            ],
          next_cursor: null,
          prev_cursor: null,
          },
        }));
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("It broke again.")).toBeTruthy();
  // The first item is the real opening; the later `opened` is a reopen.
  expect(screen.getByText("alice opened the ticket")).toBeTruthy();
  expect(screen.getByText("alice reopened the ticket")).toBeTruthy();
  expect(screen.getByText("tech2 closed the ticket")).toBeTruthy();
  });

// Finding 3: the activity rows of the real server (ticket 1 of the round
// brief). Grant rows carry `key=value` pairs in `detail`, `view` a list of
// operations, `command` the command itself; none of it reaches the page raw.
it("ticket activity rows read as sentences, never raw key value pairs", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        activity:
          [
          { at: "2026-12-18T23:09:36.150Z", kind: "grant.created", actor: "bob", detail: "grantee=bob perms=read expires_at=2026-12-20T23:09:36.150Z" },
          { at: "2026-12-18T23:16:07.025Z", kind: "view", actor: "bob", detail: "history, metrics, notifications, status" },
          { at: "2026-12-18T23:20:00.000Z", kind: "command", actor: "bob", detail: "charge current 12" },
          { at: "2026-12-18T23:25:00.000Z", kind: "grant.revoked", actor: "bob", detail: "revoked_by=alice" },
          { at: "2026-12-19T23:09:36.150Z", kind: "grant.expired", actor: "bob", detail: "" },
          ],
        }));
      }
    return Promise.resolve(null);
    });
  const { container } = render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("Module shows offline.")).toBeTruthy();
  // 2026-12-20T23:09:36Z in the viewer's zone (the brief's 21 Dec 2026, 07:09
  // at UTC+8); the date is the viewer's, so only the shape is asserted.
  expect(screen.getByText(/bob's read access started, until \d{2} \w{3} \d{4}, \d{2}:\d{2}/)).toBeTruthy();
  expect(screen.getByText("bob viewed history, metrics, notifications, status")).toBeTruthy();
  expect(screen.getByText("bob sent a command: charge current 12")).toBeTruthy();
  expect(screen.getByText("bob's access was revoked")).toBeTruthy();
  expect(screen.getByText("bob's access expired")).toBeTruthy();
  // No raw pairs, no ISO timestamps anywhere on the page.
  expect(container.textContent).not.toContain("grantee=");
  expect(container.textContent).not.toContain("perms=");
  expect(container.textContent).not.toContain("expires_at=");
  expect(container.textContent).not.toContain("revoked_by=");
  expect(container.textContent).not.toContain("2026-12-");
  });

it("non image attachment is a file link not an img", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        posts:
          {
          items:
            [
            postOf(901,
              {
              html: "<p>Log attached.</p>",
              attachments:
                [
                { id: 77, name: "diag.log", kind: "file", content_type: "application/octet-stream", size: 40211, url: "/files/77/diag.log" },
                { id: 78, name: "photo.png", kind: "image", content_type: "image/png", size: 12000, url: "/files/78/photo.png" },
                ],
              }) as never,
            ],
          next_cursor: null,
          prev_cursor: null,
          },
        }));
      }
    return Promise.resolve(null);
    });
  const { container } = render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  const fileLink = await screen.findByRole("link", { name: /diag\.log/ });
  expect(fileLink.getAttribute("href")).toBe("/files/77/diag.log");
  expect(within(fileLink).getByText("(39.3 KB)")).toBeTruthy();
  expect(screen.getByRole("link", { name: /photo\.png/ })).toBeTruthy();
  // Never an <img>: attachments render as links, whatever their kind.
  expect(container.querySelector("img")).toBeNull();
  });

it("grant panel shows the stored offer and changes it with support.ticket.update", async () =>
  {
  asUser("alice");
  let patched: Record<string, Json> | undefined;
  const grants: Grant[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ assignee: "tech2", support_access: { perms: "read", hours: 48 } }),
        can: { reply: true, close: true, assign: false, grant: true, request_access: false, reply_blocked: null, muted_until: null },
        grants: [...grants],
        }));
      }
    if (method === "PATCH" && path === "/api/v2/support/tickets/7")
      {
      patched = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ posts: [], ticket: ticket() });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  // The panel names the vehicle `{id} — {name}` (SPEC §26.13).
  expect(await screen.findByText("Access to DEMO — Demo car")).toBeTruthy();
  // The stored offer reads as a sentence.
  expect(screen.getByText("Stored offer: read for 48 hours.")).toBeTruthy();
  // Changing the offer rides support.ticket.update's `support_access`.
  await user.click(screen.getByLabelText("Offer access"));
  await user.click(await screen.findByRole("option", { name: "Read and command" }));
  await user.click(screen.getByRole("button", { name: "Update offer" }));
  await waitFor(() => expect(patched).toBeDefined());
  expect(patched?.support_access).toEqual({ perms: "read,command", hours: 48 });
  });

it("the opener withdraws the offer with a null support_access", async () =>
  {
  asUser("alice");
  let patched: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ assignee: "tech2", support_access: { perms: "read,command", hours: 24 } }),
        can: { reply: true, close: true, assign: false, grant: true, request_access: false, reply_blocked: null, muted_until: null },
        }));
      }
    if (method === "PATCH" && path === "/api/v2/support/tickets/7")
      {
      patched = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ posts: [], ticket: ticket() });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  await screen.findByText("Stored offer: read and command for 24 hours.");
  await user.click(screen.getByRole("button", { name: "Withdraw offer" }));
  await waitFor(() => expect(patched).toBeDefined());
  expect(patched?.support_access).toBeNull();
  });

it("revoke grant asks to confirm", async () =>
  {
  asUser("alice");
  let revoked = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ assignee: "tech2" }),
        can: { reply: true, close: true, assign: false, grant: true, request_access: false, reply_blocked: null, muted_until: null },
        grants: [activeGrant()],
        }));
      }
    if (method === "DELETE" && path === "/api/v2/vehicles/DEMO/grants/0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f")
      {
      revoked = true;
      return Promise.resolve(null);
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText(/until \d{2} \w{3} \d{4}, \d{2}:\d{2}/)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Revoke" }));
  // The confirm comes first; nothing is revoked yet.
  expect(revoked).toBe(false);
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText(/Revoke tech2's access to DEMO/)).toBeTruthy();
  await user.click(within(dialog).getByRole("button", { name: "Revoke" }));
  await waitFor(() => expect(revoked).toBe(true));
  expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/vehicles/DEMO/grants/0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f")).toBe(true);
  });

it("the assignee select offers the caller, the engineers by name, and calls update", async () =>
  {
  asUser("tech2");
  const patches: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ opener_name: "alice", opener: "alice" }),
        can: { reply: true, close: true, assign: true, grant: false, request_access: true, reply_blocked: null, muted_until: null },
        }));
      }
    if (method === "GET" && path === "/api/v2/support/engineers")
      {
      return Promise.resolve({ items: [{ username: "tech1", name: "Tech One" }, { username: "tech2", name: null }] });
      }
    if (method === "PATCH" && path === "/api/v2/support/tickets/7")
      {
      patches.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve({ posts: [], ticket: ticket() });
      }
    if (method === "POST" && path === "/api/v2/support/tickets/7/request-access")
      {
      return Promise.resolve({ posts: [], ticket: ticket() });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  // No Take button: the one Assignee select does it (SPEC §26.13).
  expect(screen.queryByRole("button", { name: "Take" })).toBeNull();
  const trigger = screen.getByLabelText("Assignee");
  await user.click(trigger);
  // The caller first as "Me (…)", then the engineers by display name;
  // the caller's own row is not repeated.
  expect(await screen.findByRole("option", { name: "Me (tech2)" })).toBeTruthy();
  expect(screen.getByRole("option", { name: "Tech One" })).toBeTruthy();
  expect(screen.queryByRole("option", { name: "tech2" })).toBeNull();
  await user.click(screen.getByRole("option", { name: "Tech One" }));
  await waitFor(() =>
    {
    expect(patches.some((patch) => patch.assignee === "tech1")).toBe(true);
    });
  // Request access stays for the assignee without an active grant.
  await user.click(screen.getByRole("button", { name: "Request access" }));
  await waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/support/tickets/7/request-access")).toBe(true);
    });
  });

it("unassigning from the select sends a null assignee", async () =>
  {
  asUser("tech2");
  const patches: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ opener_name: "alice", opener: "alice", assignee: "tech2" }),
        can: { reply: true, close: true, assign: true, grant: false, request_access: false, reply_blocked: null, muted_until: null },
        }));
      }
    if (method === "GET" && path === "/api/v2/support/engineers")
      {
      return Promise.resolve({ items: [{ username: "tech2", name: null }] });
      }
    if (method === "PATCH" && path === "/api/v2/support/tickets/7")
      {
      patches.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve({ posts: [], ticket: ticket() });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  await screen.findByText("Cannot reach my car");
  await user.click(screen.getByLabelText("Assignee"));
  await user.click(await screen.findByRole("option", { name: "Unassigned" }));
  await waitFor(() =>
    {
    expect(patches.some((patch) => patch.assignee === null)).toBe(true);
    });
  });

it("new ticket with vehicle and attachment", async () =>
  {
  asUser("alice");
  let created: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve(
        {
        items:
          [
          { id: "DEMO", name: "Demo car", access: "owner" },
          { id: "OTHER", name: "Not mine", access: "grant" },
          ],
        next_cursor: null,
        });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      created = (body ?? {}) as Record<string, Json>;
      return Promise.resolve(ticket({ id: 9, title: "Charging stops at 80 percent" }));
      }
    return Promise.resolve(null);
    });
  const upload = vi.fn((_input: RequestInfo) => Promise.resolve(new Response(JSON.stringify({ id: 77, markdown: "[log.txt](attachment:77)" }), { status: 200 })));
  vi.stubGlobal("fetch", upload);
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Charging stops at 80 percent");
  await typeBody("Since Friday the car stops charging at 80 percent.");
  // The upload rides `POST /files` (multipart), not `rest`.
  const file = new File(["log data"], "log.txt", { type: "text/plain" });
  await user.upload(screen.getByLabelText("Attach files"), file);
  expect(await screen.findByText("log.txt")).toBeTruthy();
  expect(upload).toHaveBeenCalledTimes(1);
  expect(String(upload.mock.calls[0]![0])).toMatch(/\/files$/);
  // The only own vehicle is preselected; the granted one is not offered.
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() => expect(created).toBeDefined());
  expect(created?.title).toBe("Charging stops at 80 percent");
  // The upload's Markdown lands in the text (SPEC 26.12 editor); the id
  // rides along as the attachment.
  expect(created?.body).toBe("Since Friday the car stops charging at 80 percent.\n[log.txt](attachment:77)");
  expect(created?.vehicle_id).toBe("DEMO");
  expect(created?.attachments).toEqual([77]);
  // An offline vehicle asks for no module summary and offers no access by default.
  expect(created?.module_summary).toBeUndefined();
  expect(created?.support_access).toBeNull();
  await waitFor(() => expect(sessionGo).toHaveBeenCalledWith({ name: "support", at: { view: "ticket", id: 9 } }));
  });

it("split view shows list and ticket side by side at wide width", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets?"))
      {
      return Promise.resolve({ items: [ticket({ id: 8, title: "Bluetooth will not pair" })], next_cursor: null });
      }
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView());
      }
    return Promise.resolve(null);
    });
  // Narrow (below 1100 px): the ticket alone, with a Back link.
  render(<Support at={{ view: "ticket", id: 7, from: "status=open" }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  expect(screen.queryByText("Bluetooth will not pair")).toBeNull();
  expect(screen.getByText("Back to support")).toBeTruthy();
  cleanup();
  // Wide: the list on the left, the ticket on the right.
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  render(<Support at={{ view: "ticket", id: 7, from: "status=open" }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  expect(await screen.findByText("Bluetooth will not pair")).toBeTruthy();
  expect(document.querySelector("[data-split-view]")).toBeTruthy();
  expect(document.querySelector("[data-split-list]")).toBeTruthy();
  expect(screen.queryByText("Back to support")).toBeNull();
  // The list pane carried the `from` filters.
  expect(rest.mock.calls.some((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/support/tickets?status=open"))).toBe(true);
  });

// Finding 4: the split pane's left column shows compact rows — the full
// table clips in the 380 px column — with the open ticket highlighted.
it("split list pane shows compact rows and highlights the open ticket", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets?"))
      {
      return Promise.resolve(
        {
        items:
          [
          ticket({ unread: 1 }),
          ticket({ id: 8, title: "Bluetooth will not pair", status: "answered", assignee: "tech2", opener_name: "bob", opener: "bob" }),
          ],
        next_cursor: null,
        });
      }
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView());
      }
    return Promise.resolve(null);
    });
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  render(<Support at={{ view: "ticket", id: 7, from: "" }} go={sessionGo} />);
  expect((await screen.findAllByText("Cannot reach my car")).length).toBe(2);
  const rows = document.querySelector("[data-ticket-compact-rows]");
  expect(rows).toBeTruthy();
  // The full table stays for the list page alone.
  expect(document.querySelector("table")).toBeNull();
  // The open ticket's row: title over `#7 · status · alice · time`, selected.
  const selected = rows!.querySelector('[data-active="true"]')!;
  expect(selected).toBeTruthy();
  expect(selected.textContent).toContain("Cannot reach my car");
  expect(selected.textContent).toContain("#7");
  expect(selected.textContent).toContain("Waiting for support");
  expect(selected.getAttribute("aria-current")).toBe("page");
  // The other row is not selected and carries its own meta line.
  const other = screen.getByText("Bluetooth will not pair").closest("a")!;
  expect(other.getAttribute("data-active")).toBeNull();
  expect(other.textContent).toContain("#8");
  expect(other.textContent).toContain("Waiting for you");
  expect(other.textContent).toContain("bob");
  });

// Round ui6, item 9: in the split view's narrow column the opener filter
// gets its own wrapping row sized to the column, so it cannot overflow.
it("the queue filter bar wraps its opener input in the split view column", async () =>
  {
  asUser("tech2");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets?"))
      {
      return Promise.resolve({ items: [ticket()], next_cursor: null, can: { queue: true } });
      }
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView());
      }
    return Promise.resolve(null);
    });
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  render(<Support at={{ view: "ticket", id: 7, from: "" }} go={sessionGo} />);
  expect((await screen.findAllByText("Cannot reach my car")).length).toBeGreaterThan(0);
  const filters = document.querySelector("[data-support-filters]") as HTMLElement;
  expect(filters).toBeTruthy();
  expect(filters.className).toContain("flex-wrap");
  const opener = within(filters).getByLabelText("Opener");
  expect(opener.className).toContain("min-w-0");
  // The filters are their own row, not the toolbar's right end.
  expect(filters.closest("[data-toolbar]")).toBeNull();
  });

it("not found ticket card", async () =>
  {
  asUser("alice");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets/99"))
      {
      return Promise.reject(new ApiError({ title: "Not Found", status: 404, detail: "No such ticket.", code: "not_found" }));
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 99 }} go={sessionGo} />);
  expect(await screen.findByText("Ticket not found")).toBeTruthy();
  // The pane's card and the page's back link both lead back.
  expect(screen.getAllByText("Back to support").length).toBe(2);
  });

// The vehicle picker of a new ticket: only the caller's own vehicles, never
// the ones the caller holds a grant for (contract `support.tickets.create`).
it("vehicle picker keeps granted vehicles out", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/vehicles")
      {
      return Promise.resolve(
        {
        items:
          [
          { id: "DEMO", name: "Demo car", access: "owner" },
          { id: "GRANTED", name: "Granted car", access: "grant" },
          ],
        next_cursor: null,
        });
      }
    return Promise.resolve(null);
    });
  const own = await listOwnVehicles();
  expect(own).toEqual([{ id: "DEMO", name: "Demo car", online: false }]);
  });

// The help panel of SPEC §26.13 "Guidance": the owner's text from
// `new-ticket-help.md`, open on the first visit, collapsible, the choice
// remembered in localStorage.
it("the help panel is open on the first visit and remembers being collapsed", async () =>
  {
  asUser("alice");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    return Promise.resolve(null);
    });
  localStorage.clear();
  try
    {
    const user = userEvent.setup();
    const { unmount } = render(<Support at={{ view: "new" }} go={sessionGo} />);
    const panel = await screen.findByText("Before you open a ticket");
    expect(panel).toBeTruthy();
    // The owner's words render, links included.
    const body = document.querySelector("[data-help-panel]")!.textContent ?? "";
    expect(body).toContain("When raising a support ticket, please help us to help you.");
    const forumLink = screen.getByRole("link", { name: "forums" });
    expect(forumLink.getAttribute("target")).toBe("_blank");
    // The module summary paragraph is the adjusted one of the option.
    expect(body).toContain("Include the module summary");
    expect(body).toContain("we will fetch it from the module for you");
    await user.click(screen.getByRole("button", { name: /Hide/ }));
    expect(document.querySelector("[data-help-panel]")).toBeNull();
    expect(localStorage.getItem("ovms-support-new-help")).toBe("closed");
    // A second visit starts collapsed.
    unmount();
    render(<Support at={{ view: "new" }} go={sessionGo} />);
    expect(document.querySelector("[data-help-panel]")).toBeNull();
    await user.click(screen.getByRole("button", { name: /Show/ }));
    expect(document.querySelector("[data-help-panel]")!.textContent).toContain("When raising a support ticket");
    expect(localStorage.getItem("ovms-support-new-help")).toBe("open");
    }
  finally
    {
    localStorage.clear();
    }
  });

// The vehicle picker of SPEC §26.13: `{id} — {name}` with an online dot;
// the module summary checkbox only for an online vehicle, checked by
// default; the access offer when a vehicle is chosen.
it("an online vehicle shows the summary checkbox and the access offer in the submit body", async () =>
  {
  asUser("alice");
  let created: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve(
        {
        items:
          [
          { id: "DEMO", name: "Demo car", access: "owner", connection: { online: true } },
          { id: "OLD", name: null, access: "owner", connection: { online: false } },
          ],
        next_cursor: null,
        });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      created = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ id: 10, title: "Charging stops", status: "open", module_summary: "included" });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Charging stops at 80 percent");
  await typeBody("Since Friday the car stops charging at 80 percent.");
  // Two own vehicles, no preselection; the picker shows `{id} — {name}`.
  await user.click(screen.getByLabelText("Vehicle (optional)"));
  expect(await screen.findByRole("option", { name: /DEMO — Demo car/ })).toBeTruthy();
  expect(screen.getByRole("option", { name: "OLD" })).toBeTruthy();
  // Nothing online is chosen yet: no summary checkbox, no offer.
  expect(screen.queryByLabelText("Include the module summary")).toBeNull();
  expect(screen.queryByLabelText(/Let the support engineer access this vehicle/)).toBeNull();
  await user.click(screen.getByRole("option", { name: /DEMO — Demo car/ }));
  // Online: the summary checkbox, checked by default; the offer fieldset.
  const checkbox = await screen.findByRole("checkbox", { name: "Include the module summary" });
  expect(checkbox.getAttribute("aria-checked") ?? checkbox.getAttribute("data-checked") ?? "true").toMatch(/true/);
  const offer = screen.getByText("Let the support engineer access this vehicle");
  expect(offer).toBeTruthy();
  // Read access for 48 hours; the summary checkbox stays on.
  await user.click(screen.getByLabelText("Read"));
  await user.click(screen.getByLabelText("Access lasts"));
  await user.click(await screen.findByRole("option", { name: "48 hours" }));
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() => expect(created).toBeDefined());
  expect(created?.vehicle_id).toBe("DEMO");
  expect(created?.module_summary).toBe(true);
  expect(created?.support_access).toEqual({ perms: "read", hours: 48 });
  });

it("an offline vehicle hides the summary checkbox; the offer can be no access", async () =>
  {
  asUser("alice");
  let created: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [{ id: "SLEEPY", name: "Sleepy", access: "owner", connection: { online: false } }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      created = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ id: 11, title: "Module offline", status: "open" });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Module offline since yesterday");
  await typeBody("The module has not connected since yesterday morning.");
  // The only own vehicle is preselected; offline, so no summary checkbox.
  expect(await screen.findByText("Let the support engineer access this vehicle")).toBeTruthy();
  expect(screen.queryByRole("checkbox", { name: "Include the module summary" })).toBeNull();
  // The default offer is No: the body carries null.
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() => expect(created).toBeDefined());
  expect(created?.module_summary).toBeUndefined();
  expect(created?.support_access).toBeNull();
  });

// The offline path of SPEC §26.13: the form says the module is offline,
// offers the Upload module summary control (file or paste), and the pasted
// output rides the create as `module_summary_upload`.
it("an offline vehicle offers the module summary upload and sends it", async () =>
  {
  asUser("alice");
  let created: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [{ id: "SLEEPY", name: "Sleepy", access: "owner", connection: { online: false } }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      created = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ id: 13, title: "Module offline", status: "open", module_summary: "included", module_summary_id: 421 });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Module offline since yesterday");
  await typeBody("The module has not connected since yesterday morning.");
  // The offline sentence and the control stand where the checkbox was.
  const offline = document.querySelector("[data-summary-offline]")!;
  expect(offline.textContent).toContain("Your module is offline.");
  expect(offline.textContent).toContain("module summary");
  await user.type(await screen.findByLabelText("Module summary output"), "OVMS MODULE SUMMARY\nVersion: 3.3.001");
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() => expect(created).toBeDefined());
  expect(created?.vehicle_id).toBe("SLEEPY");
  expect(created?.module_summary_upload).toBe("OVMS MODULE SUMMARY\nVersion: 3.3.001");
  // No fetch is asked of a sleeping module, and the upload is not empty.
  expect(created?.module_summary).toBeUndefined();
  });

it("an offline vehicle sends no upload when the output was left empty", async () =>
  {
  asUser("alice");
  let created: Record<string, Json> | undefined;
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [{ id: "SLEEPY", name: "Sleepy", access: "owner", connection: { online: false } }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      created = (body ?? {}) as Record<string, Json>;
      return Promise.resolve({ id: 14, title: "Module offline", status: "open" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Module offline since yesterday");
  await typeBody("The module has not connected since yesterday morning.");
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() => expect(created).toBeDefined());
  expect(created?.module_summary_upload).toBeUndefined();
  expect(created?.module_summary).toBeUndefined();
  });

it("a summary the module refuses says so in a toast", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [{ id: "DEMO", name: "Demo car", access: "owner", connection: { online: true } }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      return Promise.resolve({ id: 12, title: "Module stuck", status: "open", module_summary: "unavailable", module_summary_reason: "The module did not answer in 20 s." });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Module stuck in a boot loop");
  await typeBody("The module reboots every ten minutes since the update.");
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  await waitFor(() =>
    {
    expect(toasted.error).toHaveBeenCalledWith("Module summary not available", { description: "The module did not answer in 20 s." });
    });
  });

it("submitting with the summary shows the fetching state on the button", async () =>
  {
  asUser("alice");
  let release: ((value: unknown) => void) | null = null;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles")
      {
      return Promise.resolve({ items: [{ id: "DEMO", name: "Demo car", access: "owner", connection: { online: true } }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/support/tickets")
      {
      return new Promise((resolve) =>
        {
        release = resolve;
        });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "new" }} go={sessionGo} />);
  await user.type(await screen.findByLabelText("Title"), "Module stuck in a boot loop");
  await typeBody("The module reboots every ten minutes since the update.");
  await user.click(screen.getByRole("button", { name: "Open ticket" }));
  // While the server fetches the summary, the button says so.
  expect(await screen.findByRole("button", { name: "Fetching the module summary…" })).toBeTruthy();
  (release as ((value: unknown) => void) | null)?.({});
  });

// The ticket's vehicle reads `{id} — {name}` everywhere (SPEC §26.13
// "Vehicle"), with `vehicle_name` winning over the vehicle member's name.
it("the ticket header and grant panel show the vehicle as id — name", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        ticket: ticket({ assignee: "tech2", vehicle_name: "Renamed car" }),
        can: { reply: true, close: true, assign: false, grant: true, request_access: false, reply_blocked: null, muted_until: null },
        }));
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("DEMO — Renamed car")).toBeTruthy();
  });

// The Module summaries link of SPEC §26.13: next to the vehicle, to the
// vehicle page's Summaries tab, only when the caller may read them
// (`support.ticket.get` `can.summaries`).
it("the ticket view shows a Module summaries link when the caller may read them", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        can: { reply: true, close: false, assign: false, grant: false, request_access: false, summaries: true, reply_blocked: null, muted_until: null },
        }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  const link = await screen.findByText("Module summaries");
  expect(link.getAttribute("href")).toBe("/vehicles/DEMO?tab=summaries");
  // It sits in the meta line beside the vehicle, not in the timeline.
  expect(link.closest("[data-ticket-meta]")).not.toBeNull();
  });

it("the ticket view hides the Module summaries link without the right", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      // The default `can` carries `summaries: false`.
      return Promise.resolve(ticketView());
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  expect(screen.queryByText("Module summaries")).toBeNull();
  });

// The refusal box of SPEC §26.12 "Read-only replies" on a ticket: the
// reason comes from `can.reply_blocked` and `muted_until`.
it("a muted opener sees the mute end instead of a reply box", async () =>
  {
  asUser("alice");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        can: { reply: false, close: false, assign: false, grant: false, request_access: false, reply_blocked: "muted", muted_until: "2026-12-25T10:00:00Z" },
        }));
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  const refusal = await screen.findByText(/Your account is muted until/);
  expect(refusal.textContent).not.toContain("2026-12-25");
  });

it("a closed_locked ticket points at a new ticket", async () =>
  {
  asUser("alice");
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        can: { reply: false, close: false, assign: false, grant: false, request_access: false, reply_blocked: "closed_locked", muted_until: null },
        }));
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  const link = await screen.findByRole("link", { name: "open a new ticket" });
  expect(link.getAttribute("href")).toBe("/support/new");
  });

it("an unverified email shows the resend link on the ticket reply", async () =>
  {
  asUser("alice");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        can: { reply: false, close: false, assign: false, grant: false, request_access: false, reply_blocked: "email_not_verified", muted_until: null },
        }));
      }
    if (method === "POST" && path === "/api/v2/auth/resend-verification")
      {
      return Promise.resolve(null);
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  await screen.findByText(/Verify your email address/);
  await user.click(screen.getByRole("button", { name: "Resend the verification email" }));
  expect(await screen.findByText("The verification email is on its way.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/auth/resend-verification")).toBe(true);
  });

// Owner, 2026-12-20: an engineer with an unverified email sees the
// assignee picker and the reply box greyed out up front.
it("an unverified engineer sees assign and reply greyed out", async () =>
  {
  asUser("hermes");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView(
        {
        can: { reply: false, close: false, assign: true, grant: false, request_access: false, reply_blocked: "email_not_verified", muted_until: null },
        }));
      }
    if (method === "GET" && path === "/api/v2/support/engineers")
      {
      return Promise.resolve({ items: [] });
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  const picker = await screen.findByRole("combobox", { name: "Assignee" });
  expect(picker.getAttribute("data-assignee-disabled")).toBe("true");
  expect((document.querySelector("[data-reply-disabled]") as HTMLTextAreaElement | null)?.disabled).toBe(true);
  expect((screen.getByRole("button", { name: /Send reply/ }) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText(/before you can reply or assign/)).toBeTruthy();
  });

// The list API still pages with a cursor; the page control is Prev/Next
// over the cursors of this visit (round report).
it("the list turns pages with Prev and Next over the cursor", async () =>
  {
  asUser("alice");
  let calls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/support/tickets"))
      {
      calls += 1;
      if (path.includes("cursor=second"))
        {
        return Promise.resolve({ items: [ticket({ id: 20, title: "Second page ticket" })], next_cursor: null });
        }
      return Promise.resolve({ items: [ticket()], next_cursor: "second" });
      }
    return Promise.resolve(null);
    });
  const user = userEvent.setup();
  render(<Harness initial={{ view: "list", query: "" }} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  // One page so far: Previous is disabled, Next is live.
  expect((screen.getByRole("button", { name: "Previous page" }) as HTMLButtonElement).disabled).toBe(true);
  await user.click(screen.getByRole("button", { name: "Next page" }));
  expect(await screen.findByText("Second page ticket")).toBeTruthy();
  expect(calls).toBeGreaterThanOrEqual(2);
  expect(screen.getByText("Page 2")).toBeTruthy();
  // The end of the cursor: Next sits disabled.
  expect((screen.getByRole("button", { name: "Next page" }) as HTMLButtonElement).disabled).toBe(true);
  await user.click(screen.getByRole("button", { name: "Previous page" }));
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  });

// Dev review 2026-12-19: an engineer opening a ticket at wide width was sent
// back to the list, because the split view's list pane put `?tab=queue`
// into the address. Beside a ticket the list leaves the address alone.
it("an engineer's split view keeps the open ticket in the address", async () =>
  {
  asUser("alice", true);
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/support/tickets?"))
      {
      return Promise.resolve({ items: [ticket({ id: 8, title: "Bluetooth will not pair" })], next_cursor: null, can: { queue: true } });
      }
    if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
      {
      return Promise.resolve(ticketView());
      }
    return Promise.resolve(null);
    });
  render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
  expect(await screen.findByText("Cannot reach my car")).toBeTruthy();
  expect(await screen.findByText("Bluetooth will not pair")).toBeTruthy();
  await new Promise((resolve) => setTimeout(resolve, 50));
  expect(sessionGo.mock.calls.some((call) => (call[0] as { at: { view: string } }).at.view === "list")).toBe(false);
  });

// ── Stage 6 round w1: edit, delete and edit history on ticket posts ──
// (SPEC 26.14: support engineers and admins take the moderator's role;
// an event post never shows Edit or Delete.)

describe("stage 6 w1: edit and delete", () =>
  {
  // The fixture: the opener's first post, with the Markdown source and
  // the `can` the server sends a support engineer.
  function engineerTicketView(postOverrides: Record<string, Json> = {}, viewOverrides: Record<string, Json> = {})
    {
    return ticketView(
      {
        ticket: ticket({ post_count: 2 }),
        posts: { items: [postOf(901, { body: "Module shows offline.", can: { edit: true, delete: true }, ...postOverrides }) as never], next_cursor: null, prev_cursor: null },
        can: { reply: false, close: false, assign: false, grant: false, request_access: false, summaries: false, reply_blocked: null, muted_until: null },
        ...viewOverrides,
      } as Record<string, Json>) as TicketView;
    }

  it("ticket post edit by support", async () =>
    {
    asUser("tech2", true);
    rest.mockImplementation((method: string, path: string, body?: unknown) =>
      {
      if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
        {
        return Promise.resolve(engineerTicketView());
        }
      if (method === "PATCH" && path === "/api/v2/support/posts/901")
        {
        expect(body).toEqual({ body: "Checked again: it is the module." });
        return Promise.resolve(postOf(901,
          {
          body: "Checked again: it is the module.",
          html: "<p>Checked again: it is the module.</p>",
          edited_at: T2,
          edited_by_other: true,
          edited_by_role: "support",
          revision_count: 1,
          }) as never);
        }
      return Promise.resolve(null);
      });
    render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
    // The header's icon buttons come from the server's `can`.
    await userEvent.click(await screen.findByRole("button", { name: "Edit post" }));
    const editor = await screen.findByLabelText("Body");
    expect((editor as HTMLTextAreaElement).value).toBe("Module shows offline.");
    await userEvent.clear(editor);
    await userEvent.type(editor, "Checked again: it is the module.");
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
    // The saved post replaces the old one in place and the editor closes.
    expect(await screen.findByText("Checked again: it is the module.", { selector: "[data-post-html] p" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Save changes" })).toBeNull();
    expect(rest).toHaveBeenCalledWith("PATCH", "/api/v2/support/posts/901", { body: "Checked again: it is the module." }, undefined, "application/merge-patch+json");
    // The support engineer's edit shows as the role, not the name.
    expect(screen.getByText(/edited by support/)).toBeTruthy();
    });

  it("ticket post edit window closed message", async () =>
    {
    asUser("tech2", true);
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
        {
        return Promise.resolve(engineerTicketView());
        }
      if (method === "PATCH" && path === "/api/v2/support/posts/901")
        {
        return Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "The edit window has closed.", code: "edit_window_closed" }));
        }
      return Promise.resolve(null);
      });
    render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
    await userEvent.click(await screen.findByRole("button", { name: "Edit post" }));
    const editor = await screen.findByLabelText("Body");
    await userEvent.clear(editor);
    await userEvent.type(editor, "Too late");
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
    expect(await screen.findByText("The edit window has closed. Ask support to change this post.")).toBeTruthy();
    });

  it("ticket post delete confirms and tombstones", async () =>
    {
    asUser("tech2", true);
    let deleted = false;
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
        {
        return Promise.resolve(engineerTicketView(deleted
          // A deleted post: no body, no html, no rights (SPEC 26.14).
          ? { deleted: true, deleted_at: T2, deleted_by_role: "support", html: null, body: null, can: { edit: false, delete: false } }
          : {}));
        }
      if (method === "DELETE" && path === "/api/v2/support/posts/901")
        {
        deleted = true;
        return Promise.resolve(null);
        }
      return Promise.resolve(null);
      });
    render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
    await userEvent.click(await screen.findByRole("button", { name: "Delete post" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Delete this post?")).toBeTruthy();
    // Not the first post (the opened event is): the ticket stays.
    expect(within(dialog).getByText("The ticket stays; the post is replaced by a note.")).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete post" }));
    await waitFor(() => expect(rest).toHaveBeenCalledWith("DELETE", "/api/v2/support/posts/901"));
    // The reload shows the tombstone: one muted line, no body.
    const line = await screen.findByText(/Post removed by support · \d{2} \w{3} \d{4}, \d{2}:\d{2}/, { selector: "[data-tombstone]" });
    expect(line).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Edit post" })).toBeNull();
    });

  it("event post has no edit", async () =>
    {
    asUser("tech2", true);
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path.startsWith("/api/v2/support/tickets/7"))
        {
        // Even with a `can` that allows it, an event post never gets
        // the controls (SPEC 26.14: event posts refuse both).
        return Promise.resolve(engineerTicketView(
          {},
          {
            posts:
            {
              items:
              [
              eventOf(900, { kind: "opened", by: "alice", can: { edit: true, delete: true } }, T0) as never,
              postOf(901, { can: { edit: true, delete: true } }) as never,
              ],
              next_cursor: null,
              prev_cursor: null,
            },
          }));
        }
      return Promise.resolve(null);
      });
    const { container } = render(<Support at={{ view: "ticket", id: 7 }} go={sessionGo} />);
    expect(await screen.findByText("alice opened the ticket")).toBeTruthy();
    const editButtons = screen.getAllByRole("button", { name: "Edit post" });
    expect(editButtons.length).toBe(1);
    expect(screen.getAllByRole("button", { name: "Delete post" }).length).toBe(1);
    // The one pair sits in the real post's card, not in the event line.
    expect(editButtons[0]!.closest("[data-event-line]")).toBeNull();
    expect(container.querySelector("[data-event-line] [data-edit-post]")).toBeNull();
    });
  });
