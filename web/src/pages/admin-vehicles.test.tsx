// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the Admin > Vehicles list's behaviour: the URL-query paging,
// search and status filter, the add-vehicle flow with its once-only
// module password, and the owner-change and disable merge patches.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AdminVehicles } from "./admin-vehicles";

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
// admin, so usernames render as links.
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

// The contract's `VehicleCreated` shape: the vehicle plus the password,
// shown once, whoever the owner is. Without a `password` in the body the
// server generates one.
const GENERATED = "Vh7-gen-pw-9021";
const OFFLINE = { online: false, uplink: { kind: "none" } };
const ONLINE_MP = { online: true, uplink: { kind: "mp", connected_at: "2026-12-15T06:00:00Z", last_message_at: "2026-12-15T09:30:00Z" }, app_count: 1 };

type VehicleRow =
  {
  id: string;
  name: string | null;
  username: string;
  phone?: string;
  disabled: boolean;
  created_at: string;
  connection: unknown;
  };

let vehicles: VehicleRow[] = [];
const go = vi.fn();
// A test can force the `total` the server reports.
let forcedTotal: number | null = null;

// Applies the list query's `offset`, `limit`, `q` and `status` to the fixtures.
function vehiclesGet(path: string): Promise<unknown>
  {
  const at = path.indexOf("?");
  const params = new URLSearchParams(at === -1 ? "" : path.slice(at + 1));
  const offset = Number(params.get("offset") ?? "0");
  const limit = Number(params.get("limit") ?? "100");
  const q = (params.get("q") ?? "").toLowerCase();
  const status = params.get("status");
  let rows = vehicles;
  if (q !== "")
    {
    rows = rows.filter((vehicle) =>
      vehicle.id.toLowerCase().includes(q)
      || (vehicle.name ?? "").toLowerCase().includes(q)
      || vehicle.username.toLowerCase().includes(q)
      || (vehicle.phone ?? "").includes(params.get("q") ?? ""));
    }
  if (status === "online")
    {
    rows = rows.filter((vehicle) => (vehicle.connection as { online?: boolean }).online === true);
    }
  if (status === "offline")
    {
    rows = rows.filter((vehicle) => (vehicle.connection as { online?: boolean }).online !== true && !vehicle.disabled);
    }
  if (status === "disabled")
    {
    rows = rows.filter((vehicle) => vehicle.disabled);
    }
  return Promise.resolve(
    {
    items: rows.slice(offset, offset + limit),
    next_cursor: null,
    total: forcedTotal ?? rows.length,
    });
  }

// Stubs the vehicle list, create and owner-patch endpoints, and the users list.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/admin/vehicles"))
      {
      return vehiclesGet(path);
      }
    if (method === "GET" && path.startsWith("/api/v2/users"))
      {
      return Promise.resolve(
        {
        items: [
        { username: "alice", email: "alice@example.org" },
        { username: "bob", email: "bob@example.org" },
        ],
        next_cursor: null,
        });
      }
    if (method === "POST" && path === "/api/v2/vehicles")
      {
      const row = body as { id: string; name?: string; username?: string; password?: string };
      // The server's rule: an admin naming another username registers the
      // vehicle for that owner; a blank owner is the caller (the test's
      // admin) themself.
      const created: VehicleRow & { vehicle_password: string } = {
        id: row.id,
        name: row.name ?? null,
        username: row.username ?? "admin",
        disabled: false,
        created_at: "2026-12-15T08:00:00Z",
        connection: OFFLINE,
        vehicle_password: row.password ?? GENERATED,
        };
      vehicles = [...vehicles, created];
      return Promise.resolve(created);
      }
    if (method === "PATCH" && path.startsWith("/api/v2/vehicles/"))
      {
      const id = decodeURIComponent(path.slice("/api/v2/vehicles/".length));
      const row = vehicles.find((vehicle) => vehicle.id === id);
      const patch = body as { username?: string; disabled?: boolean };
      if (row === undefined)
        {
        return Promise.reject(new ApiError({ title: "Not Found", status: 404, detail: "No such vehicle.", code: "not_found" }));
        }
      if (patch.username === "democar")
        {
        return Promise.reject(new ApiError({ title: "Conflict", status: 409, detail: "That user cannot own vehicles.", code: "owner_reserved" }));
        }
      if (patch.username !== undefined)
        {
        row.username = patch.username;
        }
      if (patch.disabled !== undefined)
        {
        row.disabled = patch.disabled;
        }
      return Promise.resolve(row);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  vehicles = [];
  forcedTotal = null;
  go.mockReset();
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  go.mockReset();
  window.history.pushState(null, "", "/");
  });

// Finds a vehicle's table row through its id link.
function rowOf(id: string): HTMLElement
  {
  const link = screen.getByRole("link", { name: id });
  const row = link.closest("tr");
  if (!row)
    {
    throw new Error(`missing table row for ${id}`);
    }
  return row;
  }

// The component keeps its list state in the URL query; a test renders it
// at an address and reads the address after an interaction.
function Harness()
  {
  return <AdminVehicles go={go} />;
  }

// The GET /api/v2/admin/vehicles calls, in order, as the mock saw them.
function vehicleListCalls(): string[]
  {
  return rest.mock.calls
    .filter((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/admin/vehicles"))
    .map((call) => String(call[1]));
  }

it("add vehicle shows the generated password once", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminVehicles go={go} />);
  await screen.findByText("No vehicles yet.");

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "W7TEST");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  // The password appears exactly once, behind the save-confirmation gate.
  const shown = await screen.findByText(GENERATED);
  expect(shown.textContent).toBe(GENERATED);
  expect(screen.getAllByText(GENERATED)).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();
  expect((screen.getByRole("button", { name: "I saved it" }) as HTMLButtonElement).disabled).toBe(true);
  await user.click(screen.getByRole("checkbox", { name: /I have copied and saved this password/ }));
  expect((screen.getByRole("button", { name: "I saved it" }) as HTMLButtonElement).disabled).toBe(false);

  // The create body carries exactly the contract's VehicleCreate members
  // (blank name, owner and password omitted), and the password came from
  // the create answer itself — there is no reveal step after creation.
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "W7TEST" });
  expect(rest.mock.calls.some((call) => call[1].endsWith("/password/reveal"))).toBe(false);
  });

it("vehicle password never reshown after dismissal", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminVehicles go={go} />);
  await screen.findByText("No vehicles yet.");

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "W7TEST");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));
  await screen.findByText(GENERATED);

  await user.click(screen.getByRole("checkbox", { name: /I have copied and saved this password/ }));
  await user.click(screen.getByRole("button", { name: "I saved it" }));

  // The vehicle is in the list now; the password is gone for good from
  // this page — the owner reads it again on the vehicle page.
  expect(await screen.findByRole("link", { name: "W7TEST" })).toBeTruthy();
  expect(screen.queryByText(GENERATED)).toBeNull();
  expect(document.body.textContent).not.toContain(GENERATED);
  });

it("admin creating for another owner shows the generated password too", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminVehicles go={go} />);
  await screen.findByText("No vehicles yet.");

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "W7OTHER");
  await user.type(screen.getByLabelText("Owner"), "bob");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  // The contract's create answer carries `vehicle_password` whoever the
  // owner is, so the admin sees it once and can hand it over.
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "W7OTHER", username: "bob" });
  expect(await screen.findByText(GENERATED)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();
  });

it("add vehicle with own password sends it and shows it", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminVehicles go={go} />);
  await screen.findByText("No vehicles yet.");

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "W7MINE");
  await user.type(screen.getByLabelText("Module password"), "module-pass_1");
  await user.type(screen.getByLabelText("Confirm password"), "module-pass_1");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "W7MINE", password: "module-pass_1" });
  expect(await screen.findByText("module-pass_1")).toBeTruthy();
  });

it("admin changes the owner", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  vehicles = [
    {
    id: "W7MOVE",
    name: null,
    username: "alice",
    disabled: false,
    created_at: "2026-12-15T08:00:00Z",
    connection: OFFLINE,
    },
    ];
  render(<AdminVehicles go={go} />);
  await screen.findByRole("link", { name: "W7MOVE" });

  await user.click(within(rowOf("W7MOVE")).getByRole("button", { name: "Owner" }));
  await user.clear(screen.getByLabelText("New owner"));
  await user.type(screen.getByLabelText("New owner"), "bob");
  await user.click(screen.getByRole("button", { name: "Save" }));
  // Saving asks first; the patch goes out only after the confirm.
  expect(await screen.findByText("Change the owner of W7MOVE to bob? The module is disconnected and reconnects by itself. The car's data stays.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(false);
  await user.click(screen.getByRole("button", { name: "Change owner" }));

  // The update is a merge patch carrying only the new owner, and the list
  // reloads to show it.
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/vehicles/W7MOVE");
  expect(patch?.[2]).toEqual({ username: "bob" });
  expect(patch?.[4]).toBe("application/merge-patch+json");
  expect(await screen.findByText("Vehicle W7MOVE now belongs to bob.")).toBeTruthy();
  expect(within(rowOf("W7MOVE")).getByRole("link", { name: "bob" })).toBeTruthy();
  });

it("owner_reserved is shown", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  vehicles = [
    {
    id: "W7STAY",
    name: null,
    username: "alice",
    disabled: false,
    created_at: "2026-12-15T08:00:00Z",
    connection: OFFLINE,
    },
    ];
  render(<AdminVehicles go={go} />);
  await screen.findByRole("link", { name: "W7STAY" });

  await user.click(within(rowOf("W7STAY")).getByRole("button", { name: "Owner" }));
  await user.clear(screen.getByLabelText("New owner"));
  await user.type(screen.getByLabelText("New owner"), "democar");
  await user.click(screen.getByRole("button", { name: "Save" }));
  await user.click(await screen.findByRole("button", { name: "Change owner" }));

  expect(await screen.findByText("That user cannot own vehicles.")).toBeTruthy();
  // The dialog stays open with the error; back out, then check the row:
  // the vehicle stayed with its owner.
  const dialog = screen.getByRole("dialog", { name: "Change the owner of W7STAY" });
  await user.click(within(dialog).getAllByRole("button", { name: "Cancel" }).at(-1)!);
  expect(within(rowOf("W7STAY")).getByRole("link", { name: "alice" })).toBeTruthy();
  });

it("search sends q to the server", async () =>
  {
  mockServer();
  vehicles = [
    { id: "DEMO", name: "Demo car", username: "alice", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: OFFLINE },
    { id: "BOBCAR", name: "Bob's car", username: "bob", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: OFFLINE },
    ];
  render(<Harness />);
  await screen.findByRole("link", { name: "DEMO" });

  // The typed text goes to the server as `q` (it matches the vehicle id,
  // its name, the phone, and the owner's username and email there).
  const user = userEvent.setup();
  const box = screen.getByRole("searchbox");
  await user.clear(box);
  await user.type(box, "BOB");
  await vi.waitFor(() =>
    {
    expect(vehicleListCalls().at(-1)).toContain("q=BOB");
    });
  expect(window.location.search).toBe("?q=BOB");
  // The server's filtered answer is what is on screen.
  expect(await screen.findByRole("link", { name: "BOBCAR" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "DEMO" })).toBeNull();

  // A search starts from page 1 again.
  window.history.pushState(null, "", "/admin/vehicles?page=2&q=BOB");
  window.dispatchEvent(new Event("popstate"));
  await user.type(box, "X");
  await vi.waitFor(() =>
    {
    const last = vehicleListCalls().at(-1) ?? "";
    expect(last).toContain("q=BOBX");
    expect(last).not.toContain("offset=");
    });
  });

it("owner cell links to the user", async () =>
  {
  mockServer();
  vehicles = [
    { id: "DEMO", name: "Demo car", username: "alice", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: OFFLINE },
    ];
  render(<AdminVehicles go={go} />);
  const link = await screen.findByRole("link", { name: "alice" });
  expect(link.getAttribute("href")).toBe("/admin/users/alice");
  });

it("status chip sends status and resets the page", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  vehicles = [
    { id: "DEMO", name: "Demo car", username: "alice", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: ONLINE_MP },
    { id: "SLEEPY", name: null, username: "bob", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: OFFLINE },
    ];
  window.history.pushState(null, "", "/admin/vehicles?page=2");
  render(<Harness />);
  await vi.waitFor(() =>
    {
    expect(vehicleListCalls().at(-1)).toContain("offset=10");
    });
  await user.click(screen.getByRole("button", { name: "Online" }));
  await vi.waitFor(() =>
    {
    const last = vehicleListCalls().at(-1) ?? "";
    expect(last).toContain("status=online");
    expect(last).not.toContain("offset=");
    });
  expect(window.location.search).toBe("?status=online");
  expect(await screen.findByRole("link", { name: "DEMO" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "SLEEPY" })).toBeNull();

  // All clears the status again.
  await user.click(screen.getByRole("button", { name: "All" }));
  await vi.waitFor(() =>
    {
    expect(vehicleListCalls().at(-1)).not.toContain("status=");
    });
  expect(await screen.findByRole("link", { name: "SLEEPY" })).toBeTruthy();
  });

it("vehicles list pages from the URL query", async () =>
  {
  mockServer();
  vehicles = Array.from({ length: 25 }, (_, index) =>
    ({
    id: `CAR${String(index + 1).padStart(2, "0")}`,
    name: null,
    username: "alice",
    phone: "",
    disabled: false,
    created_at: "2026-12-15T08:00:00Z",
    connection: OFFLINE,
    }));
  window.history.pushState(null, "", "/admin/vehicles?page=2");
  render(<Harness />);
  await vi.waitFor(() =>
    {
    const last = vehicleListCalls().at(-1) ?? "";
    expect(last).toContain("offset=10");
    expect(last).toContain("limit=10");
    });
  expect(await screen.findByRole("link", { name: "CAR11" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "CAR01" })).toBeNull();
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Go to page 1" }));
  await vi.waitFor(() =>
    {
    expect(vehicleListCalls().at(-1)).not.toContain("offset=");
    });
  expect(window.location.search).toBe("");
  });

it("disable switch sends disabled true after confirm", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  vehicles = [
    { id: "DEMO", name: "Demo car", username: "alice", phone: "", disabled: false, created_at: "2026-12-15T08:00:00Z", connection: OFFLINE },
    ];
  render(<AdminVehicles go={go} />);
  await screen.findByRole("link", { name: "DEMO" });

  // Disabling asks first; cancel leaves the vehicle alone.
  await user.click(screen.getByLabelText("Vehicle DEMO enabled"));
  expect(await screen.findByRole("dialog", { name: "Disable DEMO?" })).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "PATCH")).toHaveLength(0);
  await user.click(within(screen.getByRole("dialog", { name: "Disable DEMO?" })).getByRole("button", { name: "Cancel" }));

  // Confirming sends the merge patch; the row then offers enabling.
  await user.click(screen.getByLabelText("Vehicle DEMO enabled"));
  await user.click(within(screen.getByRole("dialog", { name: "Disable DEMO?" })).getByRole("button", { name: "Confirm disable" }));
  expect(await screen.findByText("Vehicle DEMO disabled.")).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/vehicles/DEMO");
  expect(patch?.[2]).toEqual({ disabled: true });
  expect(patch?.[4]).toBe("application/merge-patch+json");
  expect(await within(rowOf("DEMO")).findByRole("switch", { name: "Vehicle DEMO enabled" })).toBeTruthy();
  // Enabling goes out at once, without a confirm.
  await user.click(within(rowOf("DEMO")).getByRole("switch", { name: "Vehicle DEMO enabled" }));
  expect(await screen.findByText("Vehicle DEMO enabled.")).toBeTruthy();
  const enable = rest.mock.calls.filter((call) => call[0] === "PATCH").at(-1);
  expect(enable?.[2]).toEqual({ disabled: false });
  });

it("a mismatched confirmation blocks the create", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AdminVehicles go={go} />);
  await screen.findByText("No vehicles yet.");
  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Module password"), "module-pass_1");
  await user.type(screen.getByLabelText("Confirm password"), "module-pass_2");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Create vehicle" }) as HTMLButtonElement).disabled).toBe(true);
  });
