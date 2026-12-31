// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";
import { MetricsTable, labelOf } from "./metrics-table";

// 100 s back: the shared 30 s tick quantises "now", so the phrase sits
// safely inside the "1 min" band either way.
const RECENT = new Date(Date.now() - 100 * 1000).toISOString();

const ITEMS = [
  { name: "v.b.soc", value: "88.5", updated: RECENT, stale: false },
  { name: "v.b.soh", value: "94", updated: RECENT, stale: false },
  { name: "v.c.state", value: "charging", updated: RECENT, stale: false },
  { name: "v.e.temp", value: "21.4", updated: RECENT, stale: false },
  { name: "x.vin.custom", value: "WVW ZZV", updated: RECENT, stale: false },
  { name: "m.version", value: "3.4.001", updated: RECENT, stale: true },
  ];

afterEach(() =>
  {
  cleanup();
  });

// The table's data rows (every row role but the header).
function rows(): HTMLElement[]
  {
  return screen.getAllByRole("row").slice(1);
  }

it("shows the label, the raw name, the value and the updated time", () =>
  {
  render(<MetricsTable items={ITEMS.slice(0, 1)} />);
  expect(screen.getByText("State of charge")).toBeTruthy();
  expect(screen.getByText("v.b.soc")).toBeTruthy();
  expect(screen.getByText("88.5")).toBeTruthy();
  expect(screen.getByText("1 min ago")).toBeTruthy();
  });

// SPEC §33.10: the labels and units come from docs/api/metrics.json now,
// and every value the two old files carried is unchanged. Three samples;
// v.e.gear has no unit, so its Unit cell stays empty.
it("metrics table shows the same label and unit as before", () =>
  {
  render(<MetricsTable items=
    {[
    { name: "v.b.soc", value: "88.5", updated: RECENT, stale: false },
    { name: "v.p.speed", value: "0", updated: RECENT, stale: false },
    { name: "v.e.gear", value: "1", updated: RECENT, stale: false },
    ]} />);
  expect(screen.getByText("State of charge")).toBeTruthy();
  expect(screen.getByText("%")).toBeTruthy();
  expect(screen.getByText("Vehicle speed")).toBeTruthy();
  expect(screen.getByText("km/h")).toBeTruthy();
  expect(screen.getByText("Gear/direction; negative=reverse, 0=neutral")).toBeTruthy();
  const gearRow = screen.getAllByText("v.e.gear")[0]!.closest("tr") as HTMLTableRowElement;
  expect(gearRow.cells[3].textContent).toBe("");
  });

it("search by name", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  await user.type(screen.getByLabelText("Search metrics"), "v.b.soc");
  await waitFor(() =>
    {
    expect(rows()).toHaveLength(1);
    expect(screen.getByText("v.b.soc")).toBeTruthy();
    });
  });

it("search by label", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  // The label of v.b.soc is "State of charge"; words of it find the row.
  await user.type(screen.getByLabelText("Search metrics"), "of charge");
  await waitFor(() => expect(rows()).toHaveLength(1));
  expect(screen.getByText("State of charge")).toBeTruthy();
  expect(labelOf("v.b.soc")).toBe("State of charge");
  });

it("search by value", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  await user.type(screen.getByLabelText("Search metrics"), "WVW");
  await waitFor(() =>
    {
    expect(rows()).toHaveLength(1);
    // The name shows in the Label column (no label exists) and in Name.
    expect(screen.getAllByText("x.vin.custom").length).toBeGreaterThanOrEqual(1);
    });
  });

it("prefix chip narrows the table and All clears it", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  await user.click(screen.getByRole("button", { name: "v.b" }));
  await waitFor(() => expect(rows()).toHaveLength(2));
  expect(screen.getByText("v.b.soc")).toBeTruthy();
  expect(screen.queryByText("m.version")).toBeNull();

  // `x*` is the extension prefix: every name that starts with x.
  await user.click(screen.getByRole("button", { name: "x*" }));
  await waitFor(() => expect(rows()).toHaveLength(1));
  expect(screen.getAllByText("x.vin.custom").length).toBeGreaterThanOrEqual(1);

  await user.click(screen.getByRole("button", { name: "All" }));
  await waitFor(() => expect(rows()).toHaveLength(ITEMS.length));
  });

it("hide stale drops the stale rows", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  expect(screen.getByText("m.version")).toBeTruthy();
  expect(screen.getByText("stale")).toBeTruthy();
  await user.click(screen.getByRole("switch"));
  await waitFor(() =>
    {
    expect(screen.queryByText("m.version")).toBeNull();
    expect(screen.queryByText("stale")).toBeNull();
    expect(rows()).toHaveLength(ITEMS.length - 1);
    });
  });

it("copy name button is an icon with an aria-label", () =>
  {
  render(<MetricsTable items={ITEMS.slice(0, 2)} />);
  const copies = screen.getAllByRole("button", { name: "Copy metric name" });
  expect(copies).toHaveLength(2);
  for (const button of copies)
    {
    // Rule 8: the visible label is never the word "Copy".
    expect(button.textContent).not.toBe("Copy");
    }
  });

it("the count line says how many of the rows are shown", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  expect(screen.getByText(`${ITEMS.length} of ${ITEMS.length} shown`)).toBeTruthy();
  await user.type(screen.getByLabelText("Search metrics"), "v.b");
  await waitFor(() => expect(screen.getByText(`2 of ${ITEMS.length} shown`)).toBeTruthy());
  });

it("renders more than 100 rows, including a name that sorts last", () =>
  {
  const items = Array.from({ length: 150 }, (_, index) =>
    ({
    name: `z.a.${String(index).padStart(3, "0")}`,
    value: String(index),
    updated: RECENT,
    stale: false,
    }));
  items[149] = {
    name: "v.vin",
    value: "DEMO",
    updated: RECENT,
    stale: false,
    };
  render(<MetricsTable items={items} />);
  expect(screen.getAllByRole("row").length).toBeGreaterThan(100);
  expect(screen.getByText("v.vin")).toBeTruthy();
  expect(screen.getByText("DEMO")).toBeTruthy();
  });

it("an empty metric list shows the empty state", () =>
  {
  render(<MetricsTable items={[]} />);
  expect(screen.getByText("No metrics yet.")).toBeTruthy();
  });

it("a filtered table with no match says so", async () =>
  {
  const user = userEvent.setup();
  render(<MetricsTable items={ITEMS} />);
  await user.type(screen.getByLabelText("Search metrics"), "nothing-matches-this");
  await waitFor(() => expect(screen.getByText("No metric matches the filter.")).toBeTruthy());
  });

// Round ui7, item 3: the value wraps and the name wraps within a max
// width, so the table never scrolls sideways at desktop widths.
it("a long value and a long dotted name wrap instead of scrolling", () =>
  {
  const longValue = "a".repeat(200);
  const longName = "x.vehicle.very.long.dotted.metric.name.chain.continues.further";
  render(<MetricsTable items=
    {[
    { name: longName, value: longValue, updated: RECENT, stale: false },
    ]} />);
  // The name shows twice (Label column fallback and Name column); both
  // wrap, the Name cell inside a max width.
  const nameCells = screen.getAllByText(longName).map((node) => node.closest("td") as HTMLElement);
  expect(nameCells.length).toBe(2);
  for (const cell of nameCells)
    {
    expect(cell.className).toContain("whitespace-normal");
    }
  const valueCell = screen.getByText(longValue).closest("td") as HTMLElement;
  expect(valueCell.className).toContain("whitespace-normal");
  expect(valueCell.className).toContain("max-w-80");
  const nameCell = nameCells[1];
  expect(nameCell.className).toContain("max-w-64");
  // The text carries the anywhere wrap, so a long unbroken string breaks
  // instead of overflowing.
  expect(screen.getAllByText(longName)[1].className).toContain("[overflow-wrap:anywhere]");
  expect(screen.getByText(longValue).className).toContain("[overflow-wrap:anywhere]");
  });
