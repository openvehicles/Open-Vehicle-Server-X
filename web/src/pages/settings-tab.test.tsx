// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the vehicle Settings tab page: the identity and
// owner forms, the admin-only enabled switch, the danger zone, and the
// card layout.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ModulePasswordCard } from "./vehicle-password-card";
import { phoneError, SettingsTab } from "./settings-tab";
import { ConnectSummary } from "./connect-module";

const rest = vi.hoisted(() => vi.fn());
const go = vi.hoisted(() => vi.fn());
const holder = vi.hoisted(() =>
  ({
  account: { username: "alice", admin: false, mustChange: false } as { username: string; admin: boolean; mustChange: boolean },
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
    account: holder.account,
    go,
    }),
  }));

// The server for most tests: the user list, a patchable and deletable
// vehicle; everything else fails in its own words.
function mockServer(ok: boolean = true)
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/users"))
      {
      return Promise.resolve({ items: [{ username: "bob" }, { username: "carol" }], next_cursor: null });
      }
    if (ok && method === "PATCH" && path === "/api/v2/vehicles/CAR1")
      {
      return Promise.resolve({ id: "CAR1", username: "bob", name: "Family car", phone: "", disabled: false, connection: { online: false } });
      }
    if (ok && method === "DELETE" && path === "/api/v2/vehicles/CAR1")
      {
      return Promise.resolve({});
      }
    // errorDetail prefers the Error's own message, so the failing server
    // speaks for itself.
    return Promise.reject(new Error("The vehicle is disabled."));
    });
  }

beforeEach(() =>
  {
  rest.mockReset();
  go.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  go.mockReset();
  });

// Render the tab with the child cards the page composes.
function renderTab(admin: boolean = false, disabled: boolean = false)
  {
  return render(
    <SettingsTab id="CAR1" name="Family car" phone="" owner="alice" disabled={disabled} admin={admin} go={go}>
      <ModulePasswordCard id="CAR1" />
      <ConnectSummary vehicleId="CAR1" />
    </SettingsTab>,
    );
  }

it("rename vehicle", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.clear(screen.getByLabelText("Name"));
  await user.type(screen.getByLabelText("Name"), "Summer car");
  await user.click(screen.getByRole("button", { name: "Save details" }));

  // `vehicle.update` is a merge patch with only the changed member.
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[1]).toBe("/api/v2/vehicles/CAR1");
  expect(patch?.[4]).toBe("application/merge-patch+json");
  expect(patch?.[2]).toEqual({ name: "Summer car" });
  expect(await screen.findByText("The vehicle was renamed.")).toBeTruthy();
  });

it("rename to empty clears the name with null", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.clear(screen.getByLabelText("Name"));
  await user.click(screen.getByRole("button", { name: "Save details" }));

  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[2]).toEqual({ name: null });
  expect(await screen.findByText("The name was cleared.")).toBeTruthy();
  });

it("set and clear phone", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.type(screen.getByLabelText("Telephone"), "+852 9123 4567");
  await user.click(screen.getByRole("button", { name: "Save details" }));
  let patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[2]).toEqual({ phone: "+852 9123 4567" });
  expect(await screen.findByText("The number was saved.")).toBeTruthy();

  // Clearing sends the empty string, which the contract reads as none.
  await user.clear(screen.getByLabelText("Telephone"));
  await user.click(screen.getByRole("button", { name: "Save details" }));
  patch = rest.mock.calls.filter((call) => call[0] === "PATCH")[1];
  expect(patch?.[2]).toEqual({ phone: "" });
  expect(await screen.findByText("The number was cleared.")).toBeTruthy();
  });

it("set and clear phone rejects a bad number", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.type(screen.getByLabelText("Telephone"), "+852 nine");
  await user.click(screen.getByRole("button", { name: "Save details" }));
  expect(await screen.findByText("The number may use digits, spaces and + - ( ) only.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(false);
  });

it("phoneError mirrors the contract pattern", () =>
  {
  expect(phoneError("+852 5555 0100")).toBe(null);
  expect(phoneError("(010) 5555-1234")).toBe(null);
  expect(phoneError("call me")).not.toBe(null);
  expect(phoneError("9".repeat(33))).not.toBe(null);
  });

it("the owner is a link for an admin and plain text otherwise", () =>
  {
  holder.account = { username: "alice", admin: false, mustChange: false };
  const { unmount } = renderTab(false);
  expect(screen.getAllByText("Owner").length).toBeGreaterThanOrEqual(1);
  expect(screen.getByText("alice").tagName).toBe("SPAN");
  unmount();

  holder.account = { username: "root", admin: true, mustChange: false };
  renderTab(true);
  const link = screen.getByRole("link", { name: "alice" });
  expect(link.getAttribute("href")).toBe("/admin/users/alice");
  });

it("change owner is admin only and checks the username", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab(false);
  expect(screen.queryByRole("button", { name: "Change owner" })).toBeNull();

  cleanup();
  holder.account = { username: "root", admin: true, mustChange: false };
  renderTab(true);
  await user.click(screen.getByRole("button", { name: "Change owner" }));
  await user.type(screen.getByLabelText("Owner"), "bad:name");
  await user.click(screen.getByRole("button", { name: "Save owner" }));
  // A bad name is refused before the confirm, and nothing is sent.
  expect(await screen.findByText(/That username is not allowed/)).toBeTruthy();
  expect(screen.queryByText(/The module is disconnected and reconnects by itself/)).toBeNull();
  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(false);

  await user.clear(screen.getByLabelText("Owner"));
  await user.type(screen.getByLabelText("Owner"), "bob");
  await user.click(screen.getByRole("button", { name: "Save owner" }));
  // Saving asks first; the patch goes out only after the confirm.
  expect(await screen.findByText("Change the owner of CAR1 to bob? The module is disconnected and reconnects by itself. The car's data stays.")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(false);
  await user.click(screen.getByRole("button", { name: "Change owner" }));

  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(true);
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[2]).toEqual({ username: "bob" });
  // The card shows the owner from the PATCH answer, not the old one.
  expect(await screen.findByText(/The vehicle now belongs to bob/)).toBeTruthy();
  const ownerCard = Array.from(document.querySelectorAll("[data-slot='card']")).find((card) => card.querySelector("[data-slot='card-title']")?.textContent === "Owner") as HTMLElement;
  expect(ownerCard.textContent).toContain("bob");
  expect(ownerCard.textContent).not.toContain("alice");
  });

it("typing an owner offers the matching usernames", async () =>
  {
  const user = userEvent.setup();
  holder.account = { username: "root", admin: true, mustChange: false };
  mockServer();
  renderTab(true);
  await user.click(screen.getByRole("button", { name: "Change owner" }));
  await user.clear(screen.getByLabelText("Owner"));
  await user.type(screen.getByLabelText("Owner"), "bo");
  // The list is `users.list` with the typed text as `q`, and the current
  // owner is not offered.
  await screen.findByRole("option", { name: "bob" });
  expect(screen.queryByRole("option", { name: "alice" })).toBeNull();
  const listed = rest.mock.calls.find((call) => call[0] === "GET" && String(call[1]).startsWith("/api/v2/users"));
  expect(String(listed?.[1])).toContain("q=bo");
  // Arrow down takes the first suggestion.
  await user.keyboard("{ArrowDown}");
  expect((screen.getByLabelText("Owner") as HTMLInputElement).value).toBe("bob");
  });

it("module password card is here and not on Status", () =>
  {
  renderTab(false);
  // The card moved here from the Status tab (SPEC §25 decision 17): it is
  // the tab's own child card, with its show/save/regenerate controls.
  expect(screen.getByText("Module password")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Show" })).toBeTruthy();
  expect(screen.getByLabelText("New password")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Regenerate" })).toBeTruthy();
  // Each action has its own one-line help, on its own row.
  expect(screen.getByText("Show the password the module has now.")).toBeTruthy();
  expect(screen.getByText("Set a new password. The module is disconnected until it uses it.")).toBeTruthy();
  expect(screen.getByText("Make a new password and show it. The module is disconnected.")).toBeTruthy();
  });

it("admin sees the enabled switch and disabling confirms", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { rerender } = render(<SettingsTab id="CAR1" name="Family car" phone="" owner="alice" admin={true} go={go} />);
  // Enabled by default; the switch reflects the vehicle state.
  const before = screen.getByRole("switch");
  expect(before.getAttribute("aria-checked")).toBe("true");
  expect(screen.queryByRole("button", { name: "Disable vehicle" })).toBeNull();

  // Turning it off asks first, then patches { disabled: true }.
  await user.click(before);
  expect(await screen.findByText(`Disable CAR1?`)).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "PATCH")).toBe(false);
  await user.click(screen.getByRole("button", { name: "Disable vehicle" }));
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[2]).toEqual({ disabled: true });
  expect(await screen.findByText("The vehicle is disabled. It cannot log in on any interface.")).toBeTruthy();

  // A disabled vehicle: enabling is immediate, no confirm.
  rerender(<SettingsTab id="CAR1" name="Family car" phone="" owner="alice" disabled={true} admin={true} go={go} />);
  const after = screen.getByRole("switch");
  expect(after.getAttribute("aria-checked")).toBe("false");
  await user.click(after);
  const patches = rest.mock.calls.filter((call) => call[0] === "PATCH");
  expect(patches.at(-1)?.[2]).toEqual({ disabled: false });
  expect(await screen.findByText("The vehicle is enabled again.")).toBeTruthy();
  });

it("the enabled switch is admin only", () =>
  {
  renderTab(false);
  expect(screen.queryByRole("switch")).toBeNull();
  });

it("pairs short cards with short and keeps the connect summary beside the password", () =>
  {
  renderTab(true);
  const grid = document.querySelector("[data-card-grid]") as HTMLElement;
  const cards = Array.from(grid.querySelectorAll(":scope > [data-slot='card']"));
  const titles = cards.map((card) => card.querySelector("[data-slot='card-title']")?.textContent ?? "");
  // Identity with Owner, the password with the connect summary, and the
  // short Vehicle state on its own row.
  expect(titles).toEqual(["Identity", "Owner", "Module password", "Connect a module", "Vehicle state", "Danger zone"]);
  expect(cards[4]?.className).toContain("xl:col-span-2");
  // The connect steps live in the header dialog, not behind a card button.
  expect(screen.queryByRole("button", { name: /connection details/ })).toBeNull();
  // Name and telephone share one form and one Save.
  expect(screen.getAllByRole("button", { name: "Save details" })).toHaveLength(1);
  });

it("delete needs typed id", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.click(screen.getByRole("button", { name: "Delete vehicle" }));

  // The confirm is up first, with the history sentence; nothing is sent.
  const confirm = screen.getByText(/This also deletes the vehicle's history/);
  expect(confirm.textContent).toContain("Are you sure?");
  expect(rest.mock.calls.some((call) => call[0] === "DELETE")).toBe(false);

  // The confirm button waits for the vehicle id.
  const yes = screen.getByRole("button", { name: "Yes, delete it" }) as HTMLButtonElement;
  expect(yes.disabled).toBe(true);
  await user.type(screen.getByLabelText("Type CAR1 to confirm"), "CAR1");
  expect((screen.getByRole("button", { name: "Yes, delete it" }) as HTMLButtonElement).disabled).toBe(false);
  await user.click(screen.getByRole("button", { name: "Yes, delete it" }));

  expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/vehicles/CAR1")).toBe(true);
  expect(go).toHaveBeenCalledWith({ name: "vehicles" });
  });

it("delete cancel keeps the vehicle", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  renderTab();

  await user.click(screen.getByRole("button", { name: "Delete vehicle" }));
  await user.click(screen.getByRole("button", { name: "Cancel" }));

  expect(rest.mock.calls.some((call) => call[0] === "DELETE")).toBe(false);
  expect(go).not.toHaveBeenCalled();
  });

it("a failed rename shows the server's words", async () =>
  {
  const user = userEvent.setup();
  mockServer(false);
  renderTab();

  await user.clear(screen.getByLabelText("Name"));
  await user.type(screen.getByLabelText("Name"), "Summer car");
  await user.click(screen.getByRole("button", { name: "Save details" }));

  expect(await screen.findByText("The vehicle is disabled.")).toBeTruthy();
  });
