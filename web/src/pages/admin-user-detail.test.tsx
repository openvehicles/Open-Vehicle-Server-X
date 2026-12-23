// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the admin user-detail page's behaviour: the account facts and
// merge-patch edits, the paged vehicles, the keys and sessions (or the
// server's 404 for them), the security actions, and the page's own tabs
// under the Admin > Users breadcrumb.

import { cleanup, render, screen, within } from "@testing-library/react";
import type { ReactNode } from "react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AdminUserDetail } from "./admin-user-detail";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// EntityLink reads the session for the admin gate; the viewer here is an
// admin, so usernames and vehicle ids render as links.
vi.mock("../session", async () =>
  {
  const actual = await vi.importActual<typeof import("../session")>("../session");
  return {
    ...actual,
    useSession: () =>
      ({
      account: { username: "root", admin: true, mustChange: false, totp: false },
      go: vi.fn(),
      }) as unknown as ReturnType<typeof actual.useSession>,
    };
  });

// The contract's User example, as user.get answers it.
const BOB = {
  username: "bob",
  email: "bob@example.org",
  email_verified: true,
  admin: false,
  moderator: false,
  support: false,
  disabled: false,
  must_change_password: false,
  has_password: true,
  totp_enabled: true,
  created_at: "2026-12-01T09:00:00Z",
  last_login_at: "2026-12-15T08:00:00Z",
  };
const SESSION = {
  id: "ses_1",
  kind: "cookie",
  created_at: "2026-12-15T07:00:00Z",
  last_used_at: "2026-12-15T09:00:00Z",
  address: "203.0.113.9",
  user_agent: "Mozilla/5.0",
  current: false,
  };
const KEY = {
  id: "k7Hq2Zp9",
  name: "Home Assistant",
  permissions: ["read", "mqtt"],
  format: "modern",
  created_at: "2026-12-01T10:00:00Z",
  last_used_at: null,
  username: "bob",
  };
const BOBS_CAR: VehicleRow = {
  id: "BOBSCAR",
  name: "The car",
  phone: "",
  username: "bob",
  disabled: false,
  created_at: "2026-12-02T09:00:00Z",
  connection: { online: true, uplink: { kind: "mp", connected_at: "2026-12-15T06:00:00Z", last_message_at: "2026-12-15T09:30:00Z" }, app_count: 0 },
  };
const GENERATED = "Vh7-gen-pw-9021";

type VehicleRow =
  {
  id: string;
  name: string | null;
  phone: string;
  username: string;
  disabled: boolean;
  created_at: string;
  connection: unknown;
  };

let user: typeof BOB = BOB;
let keys: typeof KEY[] = [KEY];
let sessions: typeof SESSION[] = [SESSION];
let vehicles: VehicleRow[] = [BOBS_CAR];
const go = vi.fn();

// Stubs the user, vehicle, key and session endpoints against the mutable fixtures.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && /\/api\/v2\/users\/bob\/sessions/.test(path))
      {
      return Promise.resolve({ items: sessions, next_cursor: null });
      }
    if (method === "DELETE" && /\/api\/v2\/users\/bob\/sessions\//.test(path))
      {
      const id = decodeURIComponent(path.slice(path.lastIndexOf("/") + 1));
      sessions = sessions.filter((row) => row.id !== id);
      return Promise.resolve(null);
      }
    if (method === "DELETE" && path === "/api/v2/users/bob/totp")
      {
      user = { ...user, totp_enabled: false };
      return Promise.resolve(null);
      }
    if (method === "GET" && /\/api\/v2\/users\/bob\/keys/.test(path))
      {
      return Promise.resolve({ items: keys, next_cursor: null });
      }
    if (method === "DELETE" && /\/api\/v2\/users\/bob\/keys\//.test(path))
      {
      const id = decodeURIComponent(path.slice(path.lastIndexOf("/") + 1));
      keys = keys.filter((key) => key.id !== id);
      return Promise.resolve(null);
      }
    if (method === "GET" && path.startsWith("/api/v2/admin/vehicles"))
      {
      const at = path.indexOf("?");
      const params = new URLSearchParams(at === -1 ? "" : path.slice(at + 1));
      const offset = Number(params.get("offset") ?? "0");
      const limit = Number(params.get("limit") ?? "100");
      return Promise.resolve({ items: vehicles.slice(offset, offset + limit), next_cursor: null, total: vehicles.length });
      }
    if (method === "POST" && path === "/api/v2/vehicles")
      {
      const row = body as { id: string; name?: string };
      const created = { ...BOBS_CAR, id: row.id, name: row.name ?? null, connection: { online: false, uplink: { kind: "none" } }, vehicle_password: GENERATED };
      vehicles = [...vehicles, created];
      return Promise.resolve(created);
      }
    if (method === "GET" && path === "/api/v2/users/bob")
      {
      return Promise.resolve(user);
      }
    if (method === "PATCH" && path === "/api/v2/users/bob")
      {
      const patch = body as Record<string, unknown>;
      if (patch.admin === false && user.admin)
        {
        return Promise.reject(new ApiError({ title: "Conflict", status: 409, detail: "The last enabled admin cannot be demoted.", code: "last_admin" }));
        }
      user = { ...user, ...(patch as Partial<typeof BOB>) };
      return Promise.resolve(user);
      }
    if (method === "DELETE" && path === "/api/v2/users/bob")
      {
      return Promise.resolve(null);
      }
    if (method === "PATCH" && path.startsWith("/api/v2/vehicles/"))
      {
      const id = decodeURIComponent(path.slice("/api/v2/vehicles/".length));
      vehicles = vehicles.map((vehicle) => vehicle.id === id ? { ...vehicle, disabled: (body as { disabled: boolean }).disabled } : vehicle);
      return Promise.resolve(vehicles.find((vehicle) => vehicle.id === id) ?? null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  user = BOB;
  keys = [KEY];
  sessions = [SESSION];
  vehicles = [BOBS_CAR];
  rest.mockReset();
  go.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  go.mockReset();
  });

// Round ui6, item 10: the user page has its own tabs. Tests click the tab
// that owns the card they assert on.
async function openUserTab(name: string): Promise<void>
  {
  await userEvent.click(screen.getByRole("tab", { name }));
  }

it("loads user.get and shows the account facts", async () =>
  {
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  expect(await screen.findByText("bob")).toBeTruthy();
  // The two-factor sentence lives on the Security tab now.
  await openUserTab("Security");
  expect(await screen.findByText(/Two-factor authentication is on/)).toBeTruthy();
  // Last sign-in from the contract's User.last_login_at, relative with the
  // exact time in the tooltip.
  expect(screen.queryByText("Not recorded yet")).toBeNull();
  const get = rest.mock.calls.find((call) => call[0] === "GET" && call[1] === "/api/v2/users/bob");
  expect(get).toBeTruthy();
  });

it("saves the email as a merge patch", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await userEvent_.clear(screen.getByLabelText("Email"));
  await userEvent_.type(screen.getByLabelText("Email"), "new@example.org");
  await userEvent_.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Profile saved.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/users/bob");
  // A merge patch carries only the members that changed.
  expect(patch?.[2]).toEqual({ email: "new@example.org" });
  expect(patch?.[4]).toBe("application/merge-patch+json");
  });

it("admin user moderator and support switches", async () =>
  {
  const userEvent_ = userEvent.setup();
  user = { ...BOB, moderator: true };
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  // The two flags live in the Access facts card as switches, saved with
  // user.update (SPEC §9.1); an absent member reads as false.
  expect(screen.getByRole("switch", { name: "Moderator" }).getAttribute("aria-checked")).toBe("true");
  expect(screen.getByRole("switch", { name: "Support" }).getAttribute("aria-checked")).toBe("false");
  await userEvent_.click(screen.getByRole("switch", { name: "Support" }));
  expect(await screen.findByText("User bob is on support now.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && (call[2] as Record<string, unknown>).support !== undefined);
  expect(patch?.[2]).toEqual({ support: true });
  expect(patch?.[4]).toBe("application/merge-patch+json");
  // The switch reads back from the server's answer.
  expect(screen.getByRole("switch", { name: "Support" }).getAttribute("aria-checked")).toBe("true");
  // A flag goes off with the same patch shape.
  await userEvent_.click(screen.getByRole("switch", { name: "Moderator" }));
  expect(await screen.findByText("User bob is no longer a moderator.")).toBeTruthy();
  const off = rest.mock.calls.filter((call) => call[0] === "PATCH").at(-1);
  expect(off?.[2]).toEqual({ moderator: false });
  });

it("refuses to demote the last admin and shows the 409 text", async () =>
  {
  const userEvent_ = userEvent.setup();
  user = { ...BOB, admin: true };
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await userEvent_.click(screen.getByRole("switch", { name: "Administrator" }));
  expect(await screen.findByText("The last enabled admin cannot be demoted.")).toBeTruthy();
  // The switch stays on: the patch was refused, the user is unchanged.
  expect(screen.getByRole("switch", { name: "Administrator" }).getAttribute("aria-checked")).toBe("true");
  });

it("password reset sends the password and warns about revocations", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Security");
  expect(screen.getByText(/revokes the user's sessions and keys/)).toBeTruthy();
  await userEvent_.type(screen.getByLabelText("New password"), "a fresh long password");
  await userEvent_.type(screen.getByLabelText("Confirm password"), "a fresh long password");
  await userEvent_.click(screen.getByRole("button", { name: "Set password" }));
  expect(await screen.findByText("Password set. The user signs in with the new password.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/users/bob" && (call[2] as Record<string, unknown>).password !== undefined);
  expect(patch?.[2]).toEqual({ password: "a fresh long password" });
  });

it("lists the user's vehicles with links and a working switch", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Vehicles");
  const link = await screen.findByRole("link", { name: "BOBSCAR" });
  expect(link.getAttribute("href")).toBe("/vehicles/BOBSCAR");
  // Disabling the vehicle asks first; confirming sends the merge patch.
  await userEvent_.click(screen.getByLabelText("Vehicle BOBSCAR enabled"));
  expect(await screen.findByRole("dialog", { name: "Disable BOBSCAR?" })).toBeTruthy();
  await userEvent_.click(within(screen.getByRole("dialog", { name: "Disable BOBSCAR?" })).getByRole("button", { name: "Confirm disable" }));
  expect(await screen.findByText("Vehicle BOBSCAR disabled.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/vehicles/BOBSCAR");
  expect(patch?.[2]).toEqual({ disabled: true });
  });

it("the Vehicles tab pages admin.vehicles.list by username", async () =>
  {
  vehicles = Array.from({ length: 25 }, (_, index) =>
    ({
    ...BOBS_CAR,
    id: `CAR${String(index + 1).padStart(2, "0")}`,
    }));
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Vehicles");
  // The call carries the owner, one page at a time.
  await vi.waitFor(() =>
    {
    const last = rest.mock.calls.filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/admin/vehicles")).at(-1)?.[1] as string;
    expect(last).toContain("username=bob");
    expect(last).toContain("limit=10");
    expect(last).not.toContain("offset=");
    });
  // The card heading carries the server's total.
  expect(await screen.findByText("Vehicles · 25")).toBeTruthy();
  expect(screen.getByRole("link", { name: "CAR01" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "CAR11" })).toBeNull();

  // Page 3 skips the first two pages on the server.
  const userEvent_ = userEvent.setup();
  await userEvent_.click(screen.getByRole("button", { name: "Go to page 3" }));
  expect(await screen.findByRole("link", { name: "CAR21" })).toBeTruthy();
  const last = rest.mock.calls.filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/admin/vehicles")).at(-1)?.[1] as string;
  expect(last).toContain("offset=20");
  expect(last).toContain("username=bob");
  });

it("registers a vehicle for the user and shows the password once", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Vehicles");
  await userEvent_.click(screen.getByRole("button", { name: "Register vehicle for this user" }));
  await userEvent_.type(screen.getByLabelText("Vehicle ID"), "NEWCAR");
  await userEvent_.click(screen.getByRole("button", { name: "Register vehicle" }));
  expect(await screen.findByText(GENERATED)).toBeTruthy();
  expect(screen.getAllByText(GENERATED)).toHaveLength(1);
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "NEWCAR", username: "bob" });
  });

it("revokes a key after confirm", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("API keys");
  const row = await screen.findByText("Home Assistant").then((node) => node.closest("tr") as HTMLElement);
  await userEvent_.click(within(row).getByRole("button", { name: "Revoke" }));
  expect(await screen.findByRole("dialog", { name: "Revoke this key?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  await userEvent_.click(within(screen.getByRole("dialog", { name: "Revoke this key?" })).getByRole("button", { name: "Confirm revoke" }));
  expect(await screen.findByText("No API keys.")).toBeTruthy();
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE");
  expect(deleted?.[1]).toBe("/api/v2/users/bob/keys/k7Hq2Zp9");
  });

it("lists the user's sessions and signs one out after confirm", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Sessions");
  const row = await screen.findByText("Browser").then((node) => node.closest("tr") as HTMLElement);
  await userEvent_.click(within(row).getByRole("button", { name: "Sign out" }));
  expect(await screen.findByRole("dialog", { name: "Sign out this session?" })).toBeTruthy();
  await userEvent_.click(within(screen.getByRole("dialog", { name: "Sign out this session?" })).getByRole("button", { name: "Confirm sign out" }));
  expect(await screen.findByText("No sign-in sessions.")).toBeTruthy();
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE" && typeof call[1] === "string" && call[1].startsWith("/api/v2/users/bob/sessions/"));
  expect(deleted?.[1]).toBe("/api/v2/users/bob/sessions/ses_1");
  });

it("says so when the server has no session ops yet", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && /\/api\/v2\/users\/bob\/sessions/.test(path))
      {
      return Promise.reject(new ApiError({ title: "Not Found", status: 404, detail: "No such operation.", code: "not_found" }));
      }
    if (method === "GET" && /\/api\/v2\/users\/bob\/keys/.test(path))
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "GET" && path.startsWith("/api/v2/admin/vehicles"))
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    if (method === "GET" && path === "/api/v2/users/bob")
      {
      return Promise.resolve(user);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Sessions");
  expect(await screen.findByText("Sessions are not available on this server yet.")).toBeTruthy();
  });

it("resets a lost authenticator after confirm", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Security");
  await userEvent_.click(screen.getByRole("button", { name: "Reset two-factor" }));
  expect(await screen.findByRole("dialog", { name: "Reset two-factor for bob?" })).toBeTruthy();
  await userEvent_.click(within(screen.getByRole("dialog", { name: "Reset two-factor for bob?" })).getByRole("button", { name: "Reset two-factor" }));
  expect(await screen.findByText(/Two-factor authentication cleared/)).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/users/bob/totp")).toBe(true);
  });

it("delete needs the typed username", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await userEvent_.click(screen.getByRole("button", { name: "Delete user" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete bob?" });
  const confirm = within(dialog).getByRole("button", { name: "Delete user" }) as HTMLButtonElement;
  expect(confirm.disabled).toBe(true);
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE" && call[1] === "/api/v2/users/bob")).toHaveLength(0);
  await userEvent_.type(within(dialog).getByLabelText("Type bob to confirm"), "bo");
  expect(confirm.disabled).toBe(true);
  await userEvent_.type(within(dialog).getByLabelText("Type bob to confirm"), "b");
  expect(confirm.disabled).toBe(false);
  await userEvent_.click(confirm);
  await vi.waitFor(() => expect(go).toHaveBeenCalledWith({ name: "admin", section: "users" }));
  expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/users/bob")).toBe(true);
  });

it("the enabled badge and the disable button go to the page title row", async () =>
  {
  mockServer();
  const onHeader = vi.fn();
  render(<AdminUserDetail go={go} username="bob" onHeader={onHeader} />);
  await screen.findByText("bob");
  const handed = onHeader.mock.calls.find((call) => call[0] !== null);
  expect(handed).toBeTruthy();
  const header = handed![0] as { badge: ReactNode; actions: ReactNode };
  const { container } = render(<>{header.badge}{header.actions}</>);
  expect(within(container).getByText("Enabled")).toBeTruthy();
  expect(within(container).getByRole("button", { name: "Disable user" })).toBeTruthy();
  });

it("email verified is a switch in the profile facts", async () =>
  {
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  const toggle = screen.getByRole("switch", { name: "Email verified" });
  // "Profile" names both the tab and the card; the card is the one inside
  // a [data-slot='card'].
  const profile = screen.getAllByText("Profile").map((node) => node.closest("[data-slot='card']")).find(Boolean) as HTMLElement;
  expect(profile.querySelector("[data-fact-table]")?.contains(toggle)).toBe(true);
  expect(profile.querySelector("[role='checkbox']")).toBeNull();
  });

// Round ui7, item 8: the Account facts card does not repeat what the
// Profile tab's switch already shows.
it("the account facts list has no second Email verified row", async () =>
  {
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  const facts = screen.getAllByText("Two-factor").map((node) => node.closest("[data-slot='card']")).find(Boolean) as HTMLElement;
  expect(facts.textContent).toContain("Has password");
  expect(facts.textContent).not.toContain("Email verified");
  });

it("disabling the user asks and sends the merge patch", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  // The button now lives in the title row the page hands up, so the test
  // renders that row beside the page and clicks it there.
  const header = { current: null as { badge: ReactNode; actions: ReactNode } | null };
  render(<AdminUserDetail go={go} username="bob" onHeader={(next) => { header.current = next; }} />);
  await screen.findByText("bob");
  render(<>{header.current?.actions}</>);
  await userEvent_.click(screen.getByRole("button", { name: "Disable user" }));
  expect(await screen.findByRole("dialog", { name: "Disable bob?" })).toBeTruthy();
  await userEvent_.click(within(screen.getByRole("dialog", { name: "Disable bob?" })).getByRole("button", { name: "Confirm disable" }));
  expect(await screen.findByText("User bob disabled.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/users/bob");
  expect(patch?.[2]).toEqual({ disabled: true });
  });

it("a mismatched confirmation blocks the set", async () =>
  {
  const userEvent_ = userEvent.setup();
  mockServer();
  render(<AdminUserDetail go={go} username="bob" />);
  await screen.findByText("bob");
  await openUserTab("Security");
  await userEvent_.type(screen.getByLabelText("New password"), "a fresh long password");
  await userEvent_.type(screen.getByLabelText("Confirm password"), "a fresh long passworx");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Set password" }) as HTMLButtonElement).disabled).toBe(true);
  });

// Round ui6, item 10: the user page has its own tabs, the admin section
// tabs stay on the list pages, and the Vehicles tab lists this user's
// vehicles only (the server filter `admin.vehicles.list?username=`).
it("the user page has its own tabs under the Admin > Users breadcrumb", async () =>
  {
  mockServer();
  const { Admin } = await import("./admin");
  render(<Admin go={go} section="users" user="bob" />);
  expect((await screen.findAllByText("bob")).length).toBeGreaterThan(0);
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Profile", "Vehicles", "Sessions", "API keys", "Security"]);
  // No admin section tabs above the user's details.
  expect(screen.queryByRole("tab", { name: "Users" })).toBeNull();
  expect(screen.queryByRole("tab", { name: "Server" })).toBeNull();
  // The breadcrumb leads back: Admin > Users > bob.
  const crumbs = screen.getByRole("navigation", { name: "Breadcrumb" });
  expect(crumbs.textContent).toContain("Admin");
  expect(crumbs.textContent).toContain("Users");
  expect(crumbs.textContent).toContain("bob");
  // The Vehicles tab holds this user's vehicles — the call was filtered by
  // the owner, and no other vehicle's row exists.
  await openUserTab("Vehicles");
  expect(await screen.findByRole("link", { name: "BOBSCAR" })).toBeTruthy();
  const vehiclesGet = rest.mock.calls.find((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/admin/vehicles"));
  expect(String(vehiclesGet?.[1])).toContain("username=bob");
  });
