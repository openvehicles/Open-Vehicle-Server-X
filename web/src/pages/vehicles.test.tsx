// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the vehicles list page: creating a vehicle with or without a module
// password (shown once, `vehicles.create`), the vehicle ID and password
// rules checked before sending, the table with its name column, sort and
// search, the last-seen and status cells, and the shared badge of a
// granted vehicle (SPEC §15).

import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Vehicles } from "./vehicles";
import { exactTime } from "../lib/time";

const rest = vi.hoisted(() => vi.fn());

const holder = vi.hoisted(() =>
  ({
  list: [] as unknown[],
  demo: null as unknown,
  }));

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: { username: "alice", admin: false, mustChange: false },
    client: {},
    go: () =>
      {
      },
    }),
  }));

vi.mock("../use-subscription", () =>
  ({
  useSubscription: (_client: unknown, method: string) =>
    {
    if (method === "vehicle.get")
      {
      return { data: holder.demo, status: "live", error: null, httpStatus: holder.demo === null ? 404 : 200, changes: [] };
      }
    return { data: { items: holder.list }, status: "live", error: null, httpStatus: 200, changes: [] };
    },
  }));

// The contract's `VehicleCreated`: the vehicle plus `vehicle_password`,
// shown once. Without a `password` in the body the server generates one.
function mockServer(generated: string)
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "POST" && path === "/api/v2/vehicles")
      {
      const row = body as { id: string; name?: string; password?: string };
      return Promise.resolve(
        {
        id: row.id,
        name: row.name ?? null,
        username: "alice",
        disabled: false,
        created_at: "2026-12-17T09:00:00Z",
        connection: { online: false, uplink: { kind: "none" } },
        vehicle_password: row.password ?? generated,
        });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  rest.mockReset();
  holder.list = [];
  holder.demo = null;
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  holder.list = [];
  });

it("create vehicle with own password sends it and shows it once", async () =>
  {
  const user = userEvent.setup();
  mockServer("Vh7-gen-pw-9021");
  render(<Vehicles />);

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "MYCAR");
  await user.type(screen.getByLabelText("Module password"), "chosen-pass");
  await user.type(screen.getByLabelText("Confirm password"), "chosen-pass");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  // The body carries the chosen password, and the answer's password is
  // shown once, with the Copy button and the module's sentence.
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "MYCAR", password: "chosen-pass" });
  const shown = await screen.findByText("chosen-pass");
  expect(shown.textContent).toBe("chosen-pass");
  expect(screen.getAllByText("chosen-pass")).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();
  expect(screen.getByText(/Enter it in the module's server settings\. You can see it again later under Settings → Module password\./)).toBeTruthy();
  });

it("create vehicle without password shows the generated one", async () =>
  {
  const user = userEvent.setup();
  mockServer("Vh7-gen-pw-9021");
  render(<Vehicles />);

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "MYCAR");
  await user.type(screen.getByLabelText("Name"), "Family car");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  // The body carries no password member; the generated password is shown.
  const post = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles");
  expect(post?.[2]).toEqual({ id: "MYCAR", name: "Family car" });
  expect(await screen.findByText("Vh7-gen-pw-9021")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();
  });

it("vehicle password rules are checked before sending", async () =>
  {
  const user = userEvent.setup();
  mockServer("Vh7-gen-pw-9021");
  render(<Vehicles />);

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "MYCAR");
  await user.type(screen.getByLabelText("Module password"), "has space");
  await user.type(screen.getByLabelText("Confirm password"), "has space");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  // The invalid password never leaves the page; the field's own message
  // stays inline.
  expect(await screen.findByText("The password may use printable characters only, with no spaces.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles")).toBe(false);
  });

it("vehicle list checks the contract's vehicle id", async () =>
  {
  const user = userEvent.setup();
  mockServer("Vh7-gen-pw-9021");
  render(<Vehicles />);

  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Vehicle ID"), "MY CAR");
  await user.click(screen.getByRole("button", { name: "Create vehicle" }));

  expect(await screen.findByText(/That vehicle ID is not allowed/)).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/vehicles")).toBe(false);
  });

// The Drupal list showed the Nickname beside the Vehicle id and sorted by
// either column (openvehicles.module:803-812). The list is a table now,
// with the name in its own column and the sort still by id or by name.
it("vehicle cards show the name and sort", async () =>
  {
  const user = userEvent.setup();
  holder.list =
    [
    { id: "CAR1", name: "Zebra", connection: { online: false, uplink: { kind: "none" } } },
    { id: "CAR2", name: "Alpha", connection: { online: true, uplink: { kind: "mp" } } },
    { id: "CAR3", connection: { online: false, uplink: { kind: "none" } } },
    ];
  render(<Vehicles />);

  expect(screen.getByText("Zebra")).toBeTruthy();
  expect(screen.getByText("Alpha")).toBeTruthy();
  // Each id is a link to the vehicle page (rule 7).
  expect(screen.getByRole("link", { name: "CAR1" }).getAttribute("href")).toBe("/vehicles/CAR1");

  // By id: CAR1, CAR2, CAR3.
  let car1 = screen.getByText("CAR1").closest("tr");
  let car2 = screen.getByText("CAR2").closest("tr");
  let car3 = screen.getByText("CAR3").closest("tr");
  expect(car1!.compareDocumentPosition(car2!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(car2!.compareDocumentPosition(car3!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

  await user.click(screen.getByRole("button", { name: "By name" }));

  // By name: Alpha (CAR2) first; the unnamed CAR3 goes last.
  car1 = screen.getByText("CAR1").closest("tr");
  car2 = screen.getByText("CAR2").closest("tr");
  car3 = screen.getByText("CAR3").closest("tr");
  expect(car2!.compareDocumentPosition(car1!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(car1!.compareDocumentPosition(car3!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

it("search matches id and name", async () =>
  {
  holder.list =
    [
    { id: "CAR1", name: "Zebra", phone: "+852 5555 0100", connection: { online: false, uplink: { kind: "none" } } },
    { id: "CAR2", name: "Alpha", connection: { online: true, uplink: { kind: "mp" } } },
    ];
  render(<Vehicles />);

  const box = screen.getByLabelText("Search vehicles");
  await userEvent.setup().type(box, "zebra");
  await waitFor(() =>
    {
    expect(screen.getByText("CAR1")).toBeTruthy();
    expect(screen.queryByText("CAR2")).toBeNull();
    });
  // The count line says what is shown.
  expect(screen.getByText("1 of 2 shown")).toBeTruthy();

  // The search is over the id too, and the phone field counts.
  await userEvent.setup().clear(box);
  await userEvent.setup().type(box, "5555");
  await waitFor(() =>
    {
    expect(screen.getByText("CAR1")).toBeTruthy();
    expect(screen.queryByText("CAR2")).toBeNull();
    });
  });

it("card shows last seen and the online state", () =>
  {
  const seen = new Date(Date.now() - 190 * 60 * 1000).toISOString();
  holder.list =
    [
    { id: "CAR1", name: "Zebra", connection: { online: false, uplink: { kind: "none", last_message_at: seen } } },
    { id: "CAR2", name: "Alpha", connection: { online: true, uplink: { kind: "mp", last_message_at: seen } } },
    ];
  render(<Vehicles />);

  expect(screen.getAllByText("3 h ago").length).toBeGreaterThan(0);
  expect(screen.getAllByText("Offline").length).toBeGreaterThan(0);
  expect(screen.getAllByText("Online").length).toBeGreaterThan(0);
  expect(screen.getByText("MP")).toBeTruthy();
  });

it("an empty list without a search shows the register action", () =>
  {
  render(<Vehicles />);
  expect(screen.getByText("No vehicles yet.")).toBeTruthy();
  });

// SPEC §15: a vehicle granted to the user shows "Shared by <owner>" and the
// time left, with the exact time in the tooltip (rule 9).
it("shared badge shows owner and time left", () =>
  {
  const expires = new Date(Date.now() + 26 * 60 * 60 * 1000).toISOString();
  holder.list =
    [
    {
    id: "MYCAR",
    connection: { online: false, uplink: { kind: "none" } },
    access: "grant",
    grant: { id: "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f", perms: "read", expires_at: expires, owner: "alice" },
    },
    { id: "OWNCAR", connection: { online: false, uplink: { kind: "none" } } },
    ];
  render(<Vehicles />);

  const badge = screen.getByText("Shared by alice");
  expect(badge).toBeTruthy();
  // The time left is relative, with the exact time in the tooltip.
  const left = screen.getByText("in 26 h");
  expect(left.getAttribute("title")).toBe(exactTime(expires));
  // An owned row shows no badge.
  const ownRow = screen.getByText("OWNCAR").closest("tr");
  expect(ownRow!.querySelector("[data-shared-badge]")).toBeNull();
  });

it("a mismatched confirmation blocks the create", async () =>
  {
  const user = userEvent.setup();
  mockServer("Vh7-gen-pw-9021");
  render(<Vehicles />);
  await user.click(screen.getByRole("button", { name: "Add vehicle" }));
  await user.type(screen.getByLabelText("Module password"), "chosen-pass");
  await user.type(screen.getByLabelText("Confirm password"), "chosen-pasx");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Create vehicle" }) as HTMLButtonElement).disabled).toBe(true);
  });
