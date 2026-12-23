// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the Admin > Users list's behaviour: the URL-query paging, search,
// filter and sort, the create dialog's validation and body, the measured
// page size, and the disable and key-revocation confirms.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AdminUsers } from "./admin-users";
import { Admin } from "./admin";
import { ApiError } from "../rpc";

const rest = vi.hoisted(() => vi.fn());
const sessionGo = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// EntityLink reads the session for the admin gate; the viewer here is an
// admin, so usernames render as links.
vi.mock("../session", async () =>
  {
  const actual = await vi.importActual<typeof import("../session")>("../session");
  return {
    ...actual,
    useSession: () =>
      ({
      account: { username: "root", admin: true, mustChange: false, totp: false },
      go: sessionGo,
      }) as unknown as ReturnType<typeof actual.useSession>,
    };
  });

// Fixtures are the contract's User and ApiKey schema examples; the list
// answer is the paged envelope of commit 2cd7b9d: the server slices with
// `offset` + `limit`, filters with `q` + `filter`, and answers `total`
// over all pages.
type UserRow =
  {
  username: string;
  email: string | null;
  email_verified: boolean;
  admin: boolean;
  disabled: boolean;
  must_change_password: boolean;
  has_password: boolean;
  totp_enabled: boolean;
  created_at: string;
  last_login_at: string | null;
  moderator?: boolean;
  support?: boolean;
  vehicle_count?: number;
  };

const ALICE: UserRow = {
  username: "alice",
  email: "alice@example.org",
  email_verified: true,
  admin: false,
  disabled: false,
  must_change_password: false,
  has_password: true,
  totp_enabled: false,
  created_at: "2026-12-01T09:00:00Z",
  last_login_at: null,
  };
const BOB = {
  ...ALICE,
  username: "bob",
  email: "bob@example.org",
  admin: true,
  vehicle_count: 3,
  totp_enabled: true,
  last_login_at: "2026-12-15T08:00:00Z",
  };
const CAROL = {
  ...ALICE,
  username: "carol",
  email: null,
  disabled: true,
  };
const ALICE_KEY = {
  id: "k7Hq2Zp9",
  name: "Home Assistant",
  permissions: ["read", "mqtt"],
  format: "modern",
  created_at: "2026-12-01T10:00:00Z",
  last_used_at: null,
  username: "alice",
  };

let users: UserRow[] = [ALICE];
let keys: typeof ALICE_KEY[] = [ALICE_KEY];
// A test can force the `total` the server reports (it is independent of
// the page and of the number of fixture rows).
let forcedTotal: number | null = null;
// When set, every list answer fails with this problem.
let failure: { status: number; detail: string } | null = null;

// Applies the list query's `offset`, `limit`, `q` and `filter` to the fixtures.
function usersGet(path: string): Promise<unknown>
  {
  const at = path.indexOf("?");
  const params = new URLSearchParams(at === -1 ? "" : path.slice(at + 1));
  const offset = Number(params.get("offset") ?? "0");
  const limit = Number(params.get("limit") ?? "100");
  const q = (params.get("q") ?? "").toLowerCase();
  const filter = params.get("filter");
  let rows = users;
  if (q !== "")
    {
    rows = rows.filter((user) => user.username.toLowerCase().includes(q) || (user.email ?? "").toLowerCase().includes(q));
    }
  if (filter === "admin")
    {
    rows = rows.filter((user) => user.admin);
    }
  if (filter === "disabled")
    {
    rows = rows.filter((user) => user.disabled);
    }
  if (filter === "no_email")
    {
    rows = rows.filter((user) => user.email === null);
    }
  return Promise.resolve(
    {
    items: rows.slice(offset, offset + limit),
    next_cursor: null,
    total: forcedTotal ?? rows.length,
    });
  }

// Stubs the users, keys, create and patch endpoints against the fixtures.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (failure !== null && method === "GET" && path.startsWith("/api/v2/users") && !path.includes("/keys"))
      {
      return Promise.reject(new ApiError({ title: "Error", status: failure.status, detail: failure.detail, code: "error" }));
      }
    if (method === "GET" && /\/api\/v2\/users\/[^/]+\/keys/.test(path))
      {
      return Promise.resolve({ items: keys, next_cursor: null });
      }
    if (method === "DELETE" && path.includes("/keys/"))
      {
      const id = decodeURIComponent(path.slice(path.lastIndexOf("/") + 1));
      keys = keys.filter((key) => key.id !== id);
      return Promise.resolve(null);
      }
    if (method === "GET" && path.startsWith("/api/v2/users"))
      {
      return usersGet(path);
      }
    if (method === "POST" && path === "/api/v2/users")
      {
      const row = body as { username: string; email?: string; admin?: boolean };
      const created = {
        ...ALICE,
        username: row.username,
        email: row.email ?? null,
        admin: row.admin === true,
        created_at: "2026-12-15T08:00:00Z",
        };
      users = [...users, created];
      return Promise.resolve(created);
      }
    if (method === "PATCH" && path.startsWith("/api/v2/users/"))
      {
      const name = decodeURIComponent(path.slice("/api/v2/users/".length));
      const patch = body as { disabled: boolean };
      users = users.map((user) => user.username === name ? { ...user, disabled: patch.disabled } : user);
      return Promise.resolve(users.find((user) => user.username === name) ?? null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

// The GET /api/v2/users calls, in order, as the mock saw them.
function userListCalls(): string[]
  {
  return rest.mock.calls
    .filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/users") && !String(call[1]).includes("/keys") && !String(call[1]).includes("/sessions"))
    .map((call) => String(call[1]));
  }

beforeEach(() =>
  {
  users = [ALICE, BOB, CAROL];
  keys = [ALICE_KEY];
  forcedTotal = null;
  failure = null;
  rest.mockReset();
  sessionGo.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  sessionGo.mockReset();
  window.history.pushState(null, "", "/");
  vi.restoreAllMocks();
  });

// Finds a user's table row through its username link.
function rowOf(username: string): HTMLElement
  {
  const link = screen.getByRole("link", { name: username });
  const row = link.closest("tr");
  if (!row)
    {
    throw new Error(`missing table row for ${username}`);
    }
  return row;
  }

// Types into the search box and waits for the debounced query to hit the mock.
async function searchFor(text: string)
  {
  const user = userEvent.setup();
  const box = screen.getByRole("searchbox");
  await user.clear(box);
  await user.type(box, text);
  // The search box debounces 300 ms before the query goes to the server.
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain(`q=${text}`);
    });
  }

it("users list renders the table and create adds a row", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  expect(await screen.findByRole("link", { name: "alice" })).toBeTruthy();
  // The table fits at desktop widths (round ui6, item 12): the state and
  // 2FA columns are narrow and fixed, and the wrapper scrolls only on
  // narrow screens.
  const scroll = document.querySelector(".max-\\[899px\\]\\:overflow-x-auto");
  expect(scroll).toBeTruthy();
  expect(document.querySelector("th")?.textContent).toContain("Username");
  const stateCol = Array.from(document.querySelectorAll("th")).find((node) => node.textContent === "State") as HTMLElement;
  expect(stateCol.className).toContain("w-24");
  const twofaCol = Array.from(document.querySelectorAll("th")).find((node) => node.textContent === "2FA") as HTMLElement;
  expect(twofaCol.className).toContain("w-14");
  const roleCol = Array.from(document.querySelectorAll("th")).find((node) => node.textContent === "Role") as HTMLElement;
  expect(roleCol.className).toContain("w-28");
  const emailCell = document.querySelector("[data-user-email]") as HTMLElement;
  expect(emailCell?.className).toContain("max-w-[16rem]");
  expect(emailCell?.getAttribute("title")).toBe("alice@example.org");

  await user.click(screen.getByRole("button", { name: "New user" }));
  await user.type(screen.getByLabelText("Username"), "w7test");
  await user.type(screen.getByLabelText("Email"), "w7test@example.org");
  await user.type(screen.getByLabelText("Password"), "w7test-pass1");
  await user.type(screen.getByLabelText("Confirm password"), "w7test-pass1");
  // The switch is on by default, so the create forces a change at sign-in.
  expect(screen.getByRole("switch", { name: "Must change password at first sign-in" }).getAttribute("aria-checked")).toBe("true");
  const [notice] = await Promise.all(
    [
    screen.findByText("User w7test created."),
    user.click(screen.getByRole("button", { name: "Create user" })),
    ]);
  expect(notice.textContent).toBe("User w7test created.");
  // The row is there after the refetch, and the create body carries exactly
  // the contract's UserCreate members (blank email omitted; admin unchecked
  // is not sent).
  expect(await screen.findByRole("link", { name: "w7test" })).toBeTruthy();
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/users");
  expect(post?.[2]).toEqual({ username: "w7test", email: "w7test@example.org", password: "w7test-pass1", must_change_password: true });
  });

it("a new user whose passwords differ is not created", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "alice" });
  await user.click(screen.getByRole("button", { name: "New user" }));
  await user.type(screen.getByLabelText("Username"), "w7test");
  await user.type(screen.getByLabelText("Password"), "w7test-pass1");
  await user.type(screen.getByLabelText("Confirm password"), "w7test-pass2");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Create user" }) as HTMLButtonElement).disabled).toBe(true);
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/users")).toBe(false);
  });

it("the must-change switch is sent only when on", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "alice" });
  await user.click(screen.getByRole("button", { name: "New user" }));
  await user.type(screen.getByLabelText("Username"), "w7test");
  await user.type(screen.getByLabelText("Password"), "w7test-pass1");
  await user.type(screen.getByLabelText("Confirm password"), "w7test-pass1");
  await user.click(screen.getByRole("switch", { name: "Must change password at first sign-in" }));
  await user.click(screen.getByRole("button", { name: "Create user" }));
  await screen.findByText("User w7test created.");
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/users");
  expect(post?.[2]).toEqual({ username: "w7test", password: "w7test-pass1" });
  });

it("username links to the user page", async () =>
  {
  mockServer();
  render(<AdminUsers />);
  const link = await screen.findByRole("link", { name: "alice" });
  expect(link.getAttribute("href")).toBe("/admin/users/alice");
  });

// Owner, 2026-12-20: the Vehicles column is back; a count links to the
// vehicle list searched by the username.
it("the vehicles column counts and links each user's vehicles", async () =>
  {
  mockServer();
  render(<AdminUsers />);
  const link = await screen.findByRole("link", { name: "3" });
  expect(link.getAttribute("href")).toBe("/admin/vehicles?q=bob");
  const cells = Array.from(document.querySelectorAll("[data-user-vehicles]")).map((cell) => cell.textContent);
  expect(cells).toContain("0");
  });

it("page size follows the measured table height", async () =>
  {
  // 30 rows so every page of the test is full.
  users = Array.from({ length: 30 }, (_, index) =>
    ({
    ...ALICE,
    username: `user${String(index + 1).padStart(2, "0")}`,
    }));
  mockServer();
  // The table starts 200 px down, the header row is 48 px and a body row
  // 40 px, and 112 px stay free for the pager: (1000 − 200 − 48 − 112) / 40 = 16 rows fit.
  const rect = vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element)
    {
    const isHeader = this.tagName === "TR" && this.parentElement?.tagName === "THEAD";
    const isTable = this.tagName === "DIV" && this.querySelector("table") !== null;
    const top = isTable ? 200 : 0;
    const height = isHeader ? 48 : isTable ? 0 : this.tagName === "TR" ? 40 : 0;
    return { height, top, bottom: top + height, width: 100, left: 0, right: 100, x: 0, y: top, toJSON: () => ({}) } as DOMRect;
    });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
  render(<AdminUsers />);
  // The first page goes out with the minimum while nothing is measured
  // yet; once the rows are there the size is 16 and the page is asked
  // again with it.
  await vi.waitFor(() =>
    {
    expect(userListCalls().some((path) => path.includes("limit=16") && !path.includes("offset"))).toBe(true);
    });
  expect(rect).toBeTruthy();

  // Page 2 of 16 starts at row 16.
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: "Go to page 2" }));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=16");
    expect(userListCalls().at(-1)).toContain("limit=16");
    });

  // A resize that leaves room for only 10 rows keeps the row at the top
  // of the old page visible: row 16 sits on page 2 of 10 (rows 10–19).
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 500 });
  window.dispatchEvent(new Event("resize"));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("limit=10");
    expect(userListCalls().at(-1)).toContain("offset=10");
    });
  });

it("page 2 sends offset to the server", async () =>
  {
  mockServer();
  window.history.pushState(null, "", "/admin/users?page=2");
  render(<AdminUsers />);
  // The shared link opens page 2 directly: the server is asked to skip
  // the first page's rows.
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("offset=10");
    expect(last).toContain("limit=10");
    });
  });

it("pagination next previous and page links", async () =>
  {
  users = Array.from({ length: 45 }, (_, index) =>
    ({
    ...ALICE,
    username: `user${String(index + 1).padStart(2, "0")}`,
    }));
  mockServer();
  const user = userEvent.setup();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "user01" });
  // 5 pages: 1 and 2 first, then the ellipsis, then 5.
  expect(screen.getByRole("button", { name: "Go to page 2" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Go to page 5" })).toBeTruthy();
  expect(document.querySelector("[data-slot='pagination-ellipsis']")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Go to previous page" }) as HTMLButtonElement).disabled).toBe(true);

  await user.click(screen.getByRole("button", { name: "Go to next page" }));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=10");
    });
  expect(window.location.search).toBe("?page=2");

  await user.click(screen.getByRole("button", { name: "Go to page 5" }));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=40");
    });
  expect((screen.getByRole("button", { name: "Go to next page" }) as HTMLButtonElement).disabled).toBe(true);

  await user.click(screen.getByRole("button", { name: "Go to previous page" }));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=30");
    });
  expect(window.location.search).toBe("?page=4");
  });

it("url query round trips through the address bar", async () =>
  {
  mockServer();
  window.history.pushState(null, "", "/admin/users?page=3&q=ali");
  render(<AdminUsers />);
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("q=ali");
    expect(last).toContain("offset=20");
    });

  // Back to page 1 without the search: popstate re-reads the URL and the
  // list follows it.
  window.history.pushState(null, "", "/admin/users");
  window.dispatchEvent(new Event("popstate"));
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).not.toContain("q=");
    expect(last).not.toContain("offset=");
    });
  });

it("search sends q after the debounce and resets the page", async () =>
  {
  mockServer();
  window.history.pushState(null, "", "/admin/users?page=2");
  render(<AdminUsers />);
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=10");
    });
  await searchFor("ali");
  // The search starts from page 1 again: no offset on the query.
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("q=ali");
    expect(last).not.toContain("offset=");
    });
  expect(window.location.search).toBe("?q=ali");
  // The server's answer decides what is on screen.
  expect(await screen.findByRole("link", { name: "alice" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "bob" })).toBeNull();
  });

it("filter chip sends filter and resets the page", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  window.history.pushState(null, "", "/admin/users?page=2");
  render(<AdminUsers />);
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).toContain("offset=10");
    });
  await user.click(screen.getByRole("button", { name: "Admins" }));
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("filter=admin");
    expect(last).not.toContain("offset=");
    });
  expect(window.location.search).toBe("?filter=admin");
  expect(await screen.findByRole("link", { name: "bob" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "alice" })).toBeNull();

  // All clears the filter again.
  await user.click(screen.getByRole("button", { name: "All" }));
  await vi.waitFor(() =>
    {
    expect(userListCalls().at(-1)).not.toContain("filter=");
    });
  });

it("header click sends sort and order and toggles", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "alice" });
  // Created starts newest first.
  await user.click(screen.getByRole("button", { name: "Created" }));
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("sort=created");
    expect(last).toContain("order=desc");
    });
  expect(window.location.search).toBe("?sort=created&order=desc");

  // The same header toggles the direction.
  await user.click(screen.getByRole("button", { name: "Created" }));
  await vi.waitFor(() =>
    {
    const last = userListCalls().at(-1) ?? "";
    expect(last).toContain("sort=created");
    expect(last).toContain("order=asc");
    });

  // Another column starts at its own default (asc for username), which is
  // the server default and stays out of the query string.
  await user.click(screen.getByRole("button", { name: "Username" }));
  await vi.waitFor(() =>
    {
    expect(window.location.search).toBe("?sort=username&order=asc");
    });
  expect(userListCalls().at(-1)).not.toContain("sort=created");
  });

it("total formats with thousands separators", async () =>
  {
  forcedTotal = 6201;
  mockServer();
  render(<AdminUsers />);
  // 3 fixture rows on the page, 6,201 on the server.
  expect(await screen.findByText("Showing 1–3 of 6,201")).toBeTruthy();
  });

it("tab label shows the server total", async () =>
  {
  forcedTotal = 6201;
  mockServer();
  render(<Admin go={sessionGo} section="users" />);
  expect(await screen.findByRole("tab", { name: "Users · 6,201" })).toBeTruthy();
  });

it("a failed page shows the problem with retry", async () =>
  {
  failure = { status: 500, detail: "The store is closed." };
  mockServer();
  render(<AdminUsers />);
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.getByText("The store is closed.")).toBeTruthy();

  // Retry asks the server again and recovers.
  failure = null;
  await userEvent.setup().click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByRole("link", { name: "alice" })).toBeTruthy();
  });

it("moderator and support chips are read-only in the list", async () =>
  {
  users =
    [
    { ...ALICE, username: "dave", moderator: true, support: true },
    ALICE,
    ];
  mockServer();
  render(<AdminUsers />);
  const row = await screen.findByRole("link", { name: "dave" }).then((link) => link.closest("tr") as HTMLElement);
  const chips = row.querySelector("[data-user-role-chips]") as HTMLElement;
  expect(chips).toBeTruthy();
  expect(within(chips).getByText("moderator")).toBeTruthy();
  expect(within(chips).getByText("support")).toBeTruthy();
  // Read-only: no switch in the table row.
  expect(within(row).queryByRole("switch")).toBeNull();
  // A plain user shows the dash, and an absent member reads as false.
  const plain = screen.getByRole("link", { name: "alice" }).closest("tr") as HTMLElement;
  expect(plain.textContent).toContain("—");
  });

it("empty result shows the no-match state", async () =>
  {
  mockServer();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "alice" });
  await searchFor("nobody");
  expect(await screen.findByText("No users match.")).toBeTruthy();
  });

it("last sign-in shows Never until the server records it", async () =>
  {
  mockServer();
  render(<AdminUsers />);
  await screen.findByRole("link", { name: "alice" });
  // G5: last_login_at is null for alice — "Never" — and a real time for bob.
  expect(within(rowOf("alice")).getAllByText("Never").length).toBeGreaterThan(0);
  expect(within(rowOf("bob")).queryAllByText("Never").length).toBe(0);
  });

it("user disable and enable toggle with a confirm", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  const row = await screen.findByRole("link", { name: "alice" }).then((link) => link.closest("tr") as HTMLElement);

  // The disable asks first, and cancel leaves the user alone.
  await user.click(within(row).getByRole("button", { name: "Disable" }));
  expect(await screen.findByRole("dialog", { name: "Disable alice?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "PATCH")).toHaveLength(0);
  await user.click(within(screen.getByRole("dialog", { name: "Disable alice?" })).getByRole("button", { name: "Cancel" }));

  // Confirm disables: merge-patch content type, the server's answer
  // refreshes the list, the row reports disabled and offers Enable.
  await user.click(within(row).getByRole("button", { name: "Disable" }));
  await user.click(within(screen.getByRole("dialog", { name: "Disable alice?" })).getByRole("button", { name: "Confirm disable" }));
  expect(await screen.findByText("User alice disabled.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[1]).toBe("/api/v2/users/alice");
  expect(patch?.[2]).toEqual({ disabled: true });
  expect(patch?.[4]).toBe("application/merge-patch+json");
  expect(await within(row).findByText("Disabled")).toBeTruthy();
  expect(within(row).getByRole("button", { name: "Enable" })).toBeTruthy();

  // Enable toggles back.
  await user.click(within(row).getByRole("button", { name: "Enable" }));
  expect(await screen.findByText("User alice enabled.")).toBeTruthy();
  const enable = rest.mock.calls.filter((call) => call[0] === "PATCH").at(-1);
  expect(enable?.[2]).toEqual({ disabled: false });
  expect(await within(row).findByText("Enabled")).toBeTruthy();
  expect(within(row).getByRole("button", { name: "Disable" })).toBeTruthy();
  // Disable is the neutral outline with red text, not a filled red block.
  const disable = within(row).getByRole("button", { name: "Disable" });
  expect(disable.className).toContain("outline");
  expect(disable.className).toContain("text-destructive");
  expect(within(row).getByRole("button", { name: "Keys" }).className).toContain("outline");
  });

it("user keys list and revoke with confirm", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminUsers />);
  const row = await screen.findByRole("link", { name: "alice" }).then((link) => link.closest("tr") as HTMLElement);

  // The per-user key list is the contract's user.keys.list; revoking one is
  // user.keys.delete behind a confirm, and reports success.
  await user.click(within(row).getByRole("button", { name: "Keys" }));
  expect(await screen.findByText("Home Assistant")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Revoke" }));
  expect(await screen.findByRole("dialog", { name: "Revoke Home Assistant?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  await user.click(within(screen.getByRole("dialog", { name: "Revoke Home Assistant?" })).getByRole("button", { name: "Cancel" }));
  expect(await screen.findByText("Home Assistant")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Revoke" }));
  await user.click(within(screen.getByRole("dialog", { name: "Revoke Home Assistant?" })).getByRole("button", { name: "Confirm revoke" }));
  expect(await screen.findByText("Key Home Assistant revoked.")).toBeTruthy();
  expect(await screen.findByText("No API keys.")).toBeTruthy();
  const deleted = rest.mock.calls.find((call) => call[0] === "DELETE");
  expect(deleted?.[1]).toBe("/api/v2/users/alice/keys/k7Hq2Zp9");
  });
