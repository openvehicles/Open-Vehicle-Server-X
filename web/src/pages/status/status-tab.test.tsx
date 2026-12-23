// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { StatusTab } from "./status-tab";
import type { Row } from "../../rpc";

// The location card reads `api.get` for its map. The map is off here.
vi.mock("../../rpc", () => ({ rest: () => Promise.resolve({ map: null }) }));

// The tab pulls `go` for the empty-state action and `client` for the
// command hook; a null client keeps the commands as no-ops in tests.
vi.mock("../../session", () =>
  ({
  useSession: () =>
    ({
    account: { username: "demo", admin: true, mustChange: false },
    client: null,
    go: vi.fn(),
    }),
  }));

// Builds one metrics row with a fixed `updated` timestamp (and optional
// stale flag).
function row(name: string, value: string | number | boolean, stale = false): Row
  {
  return { name, value: String(value), updated: "2026-12-17T10:00:00Z", stale };
  }

const ONLINE =
  {
  online: true,
  uplink: { kind: "mp", connected_at: "2026-12-17T06:00:00Z", last_message_at: "2026-12-17T10:00:00Z" },
  app_count: 1,
  };

const OFFLINE =
  {
  online: false,
  uplink: { kind: "none", last_message_at: new Date(Date.now() - 60_000).toISOString() },
  };

// Renders the Status tab for a demo vehicle; connection and `allowed`
// default to the online owner.
function renderTab(rows: Row[], connection: unknown = ONLINE, allowed = true)
  {
  return render(
    <StatusTab id="DEMO" rows={rows} connection={connection} owner="demo" allowed={allowed} notes=
      {{ data: null, status: "live", error: null, httpStatus: null, changes: [] }} />,
    );
  }

afterEach(cleanup);

it("hides charging card when no charge metrics", () =>
  {
  const { container } = renderTab(
    [row("v.b.soc", 86.5), row("v.e.temp", 18), row("v.p.odometer", 12000)]);
  expect(container.querySelector('[data-widget="charging"]')).toBeNull();
  expect(container.querySelector('[data-widget="battery"]')).not.toBeNull();
  expect(container.querySelector('[data-widget="temperatures"]')).not.toBeNull();
  });

it("shows stale badge when metrics are stale", () =>
  {
  renderTab([row("v.b.soc", 86.5, true), row("v.e.temp", 18, true)]);
  expect(screen.getAllByText("Stale").length).toBeGreaterThan(0);
  });

it("offline vehicle says since when in one alert", () =>
  {
  renderTab([row("v.b.soc", 86.5)], OFFLINE);
  expect(screen.getByText(/Offline for .* These are the last values the car sent, on \d{2} \w{3} \d{4}, \d{2}:\d{2}\./)).toBeTruthy();
  });

it("an offline vehicle with only disconnected_at (as the server sends it) still gets the alert", () =>
  {
  // The real server sends an offline car as { online: false, uplink: { disconnected_at } }.
  renderTab([row("v.b.soc", 53)], { online: false, uplink: { disconnected_at: new Date(Date.now() - 208 * 86_400_000).toISOString() } });
  expect(screen.getByText(/Offline for .* These are the last values the car sent, on \d{2} \w{3} \d{4}, \d{2}:\d{2}\./)).toBeTruthy();
  expect(document.querySelector("[data-offline-values]")).not.toBeNull();
  });

it("an offline vehicle that never sent a time says so without a date", () =>
  {
  renderTab([row("v.b.soc", 53)], { online: false, uplink: {} });
  expect(screen.getByText("Offline. These are the last values the car sent.")).toBeTruthy();
  });

// Round ui7, item 8: the offline duration spells its unit out in the
// sentence — "208 days", not "208 d". The short form stays elsewhere.
it("the offline duration uses words for the long units", () =>
  {
  renderTab([row("v.b.soc", 53)], { online: false, uplink: { disconnected_at: new Date(Date.now() - 208 * 86_400_000).toISOString() } });
  const alert = document.querySelector("[data-as-of]") as HTMLElement;
  expect(alert.textContent).toContain("Offline for 208 days.");
  expect(alert.textContent).not.toContain("208 d ");
  expect(alert.textContent).not.toMatch(/208 d\./);
  cleanup();
  renderTab([row("v.b.soc", 53)], { online: false, uplink: { disconnected_at: new Date(Date.now() - 3 * 3_600_000).toISOString() } });
  expect((document.querySelector("[data-as-of]") as HTMLElement).textContent).toContain("Offline for 3 hours.");
  cleanup();
  renderTab([row("v.b.soc", 53)], { online: false, uplink: { disconnected_at: new Date(Date.now() - 5 * 60_000).toISOString() } });
  expect((document.querySelector("[data-as-of]") as HTMLElement).textContent).toContain("Offline for 5 minutes.");
  });

// Round ui7, item 8: the Health row shows the percentage once — the bar's
// label — not again as a value beside it.
it("the battery Health row shows the percentage once", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.b.soh", 80)]);
  const card = document.querySelector('[data-widget="battery"]') as HTMLElement;
  const healthRow = Array.from(card.querySelectorAll("[data-fact-table] > div"))
    .find((node) => node.textContent?.includes("Health")) as HTMLElement;
  expect(healthRow).toBeTruthy();
  expect(healthRow.textContent).toContain("80 %");
  expect(healthRow.textContent.split("80 %").length - 1).toBe(1);
  });

it("an offline vehicle renders its panels muted", () =>
  {
  renderTab([row("v.b.soc", 86.5)], OFFLINE);
  const muted = document.querySelector("[data-offline-values]") as HTMLElement;
  expect(muted).toBeTruthy();
  expect(muted.className).toContain("opacity-60");
  cleanup();
  renderTab([row("v.b.soc", 86.5)], ONLINE);
  expect(document.querySelector("[data-offline-values]")).toBeNull();
  });

it("an offline vehicle disables the commands and explains why", () =>
  {
  renderTab([row("v.b.soc", 86.5)], OFFLINE);
  for (const name of ["Lock", "Unlock", "Valet", "Wake", "Stat"])
    {
    const button = screen.getByRole("button", { name }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    // The tooltip trigger wraps the disabled button, which takes no
    // pointer events of its own, and carries the reason as its title.
    expect(button.closest("span")?.className).toContain("inline-flex");
    expect(button.closest("span")?.getAttribute("title")).toBe("The car is offline.");
    }
  });

it("commands are primary blue buttons with a Commands label", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "no")], ONLINE, true);
  expect(document.querySelector("[data-command-label]")?.textContent).toBe("Commands");
  for (const name of ["Lock", "Unlock", "Valet", "Wake", "Stat"])
    {
    const button = screen.getByRole("button", { name });
    // The primary variant, not a filter chip and not outline.
    expect(button.className).toContain("bg-primary");
    expect(button.className).toContain("text-primary-foreground");
    }
  });

it("no metrics shows empty state", () =>
  {
  renderTab([], ONLINE);
  expect(screen.getByText("No module data yet")).toBeTruthy();
  expect(screen.queryByRole("meter")).toBeNull();
  });

it("commands are hidden for non-owner", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "no")], ONLINE, false);
  expect(screen.queryByRole("button", { name: "Lock" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Start charge" })).toBeNull();
  });

it("Start charge shown only when not charging", () =>
  {
  // Not charging, cable in: Start.
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "no"), row("v.c.state", "done")], ONLINE, true);
  expect(screen.getByRole("button", { name: "Start charge" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Stop charge" })).toBeNull();
  cleanup();
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "yes")], ONLINE, true);
  expect(screen.getByRole("button", { name: "Stop charge" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Start charge" })).toBeNull();
  cleanup();
  // Without the charging flag neither is offered.
  renderTab([row("v.b.soc", 86.5)], ONLINE, true);
  expect(screen.queryByRole("button", { name: "Start charge" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Stop charge" })).toBeNull();
  });

it("a done charge offers Start, not Stop", () =>
  {
  // The state word says "done" while the cable is still in. Stop must not
  // show; Start does, because the car is plugged in and not charging.
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "no"), row("v.c.state", "done")], ONLINE, true);
  expect(screen.getByRole("button", { name: "Start charge" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Stop charge" })).toBeNull();
  });

it("a battery card hides rows whose value is missing", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.b.range.est", 273), row("v.b.temp", 5)]);
  const card = document.querySelector('[data-widget="battery"]') as HTMLElement;
  expect(card.textContent).toContain("Range (est)");
  expect(card.textContent).toContain("Pack temp");
  // Voltage, current, power and capacity were not reported, so no dash rows.
  expect(card.textContent).not.toContain("Pack voltage");
  expect(card.textContent).not.toContain("—");
  });

it("the battery gauge is a meter with the live value", () =>
  {
  renderTab([row("v.b.soc", 86.5)]);
  const meter = screen.getByRole("meter", { name: "State of charge" });
  expect(meter.getAttribute("aria-valuenow")).toBe("86.5");
  expect(meter.getAttribute("data-tone")).toBe("ok");
  });

it("the panels show the metrics the strip used to repeat", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.p.odometer", 12000), row("v.e.locked", "yes")]);
  // No KPI strip: the panels carry the values (round ui6, item 5).
  expect(document.querySelector("[data-stat-strip]")).toBeNull();
  const battery = document.querySelector('[data-widget="battery"]') as HTMLElement;
  expect(battery.textContent).toContain("86.5");
  const trip = document.querySelector('[data-widget="trip"]') as HTMLElement;
  expect(trip.textContent).toContain("12000");
  expect(screen.getAllByText("Locked").length).toBeGreaterThan(0);
  });

it("the charging gauge shares its row with the mode and the state badge", () =>
  {
  renderTab([row("v.b.soc", 86.5), row("v.c.charging", "yes"), row("v.c.state", "charging"), row("v.c.mode", "standard"), row("v.c.power", 7)]);
  const card = document.querySelector('[data-widget="charging"]') as HTMLElement;
  const row_ = card.querySelector("[data-gauge-row]") as HTMLElement;
  // The gauge and the facts table are the two columns of one row.
  expect(row_.querySelector("[role='meter']")).not.toBeNull();
  const table = row_.querySelector("[data-fact-table]") as HTMLElement;
  expect(table).not.toBeNull();
  // Mode and the state badge are the first rows of that table, not a
  // block sitting above the gauge.
  const labels = Array.from(table.querySelectorAll("dt")).map((node) => node.textContent);
  expect(labels[0]).toBe("State");
  expect(labels[1]).toBe("Mode");
  expect(table.textContent).toContain("standard");
  expect(card.querySelector("[data-gauge-row] ~ *")).toBeNull();
  });

it("no card says since you opened this page", () =>
  {
  renderTab(
    [
    row("v.b.soc", 86.5),
    row("v.c.charging", "yes"),
    row("v.c.power", 7),
    row("v.p.odometer", 12000),
    row("v.p.speed", 40),
    ]);
  expect(screen.queryByText(/since you opened this page/i)).toBeNull();
  });

it("the charging gauge reads 0 kW when the vehicle is not charging", () =>
  {
  renderTab([row("v.c.charging", "no"), row("v.c.state", "stopped"), row("v.c.power", 7.2), row("v.c.current", 0)]);
  const gauge = screen.getByRole("meter", { name: "Charging power" });
  expect(gauge.getAttribute("aria-valuenow")).toBe("0");
  expect(document.querySelector("[data-charge-power]")?.textContent).toBe("0 kW");
  expect(screen.getByText("stopped")).toBeTruthy();
  });

it("a done charge with the flag still true reads as not charging everywhere", () =>
  {
  // RALLY: `v.c.charging` true, state "done", substate "powerwait". The
  // state word and the card's badge come from one rule.
  renderTab([row("v.c.charging", "yes"), row("v.c.state", "done"), row("v.c.substate", "powerwait"), row("v.c.power", 7.2)]);
  const gauge = screen.getByRole("meter", { name: "Charging power" });
  expect(gauge.getAttribute("aria-valuenow")).toBe("0");
  expect(document.querySelector("[data-charge-power]")?.textContent).toBe("0 kW");
  const card = document.querySelector('[data-widget="charging"]') as HTMLElement;
  expect(card.querySelector("[data-fact-table]")?.textContent).toContain("done (powerwait)");
  expect(card.querySelector("[data-fact-table]")?.textContent).not.toContain("Charging");
  expect(screen.getByRole("button", { name: "Start charge" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Stop charge" })).toBeNull();
  });

it("waiting for a timer is not charging", () =>
  {
  // TEST: `v.c.charging` true and state `timerwait` — waiting for the timer,
  // not taking a charge. The card's badge and the gauge agree.
  renderTab([row("v.c.charging", "yes"), row("v.c.state", "timerwait")]);
  const gauge = screen.getByRole("meter", { name: "Charging power" });
  expect(gauge.getAttribute("aria-valuenow")).toBe("0");
  expect(gauge.textContent).toContain("0 kW");
  });

it("a numeric drive mode is dropped; a named one is shown", () =>
  {
  const { rerender } = renderTab([row("v.d.fl", "no"), row("v.e.drivemode", 0), row("v.e.locked", "yes")]);
  const card = () => document.querySelector('[data-widget="doors"]') as HTMLElement;
  expect(card().textContent).not.toContain("Drive mode");
  expect(card().textContent).not.toContain("v.e.drivemode");
  rerender(
    <StatusTab id="DEMO" rows={[row("v.d.fl", "no"), row("v.e.drivemode", "Sport"), row("v.e.locked", "yes")]} connection={ONLINE} owner="demo" allowed notes=
      {{ data: null, status: "live", error: null, httpStatus: null, changes: [] }} />,
    );
  expect(card().textContent).toContain("Drive mode");
  expect(card().textContent).toContain("Sport");
  });
