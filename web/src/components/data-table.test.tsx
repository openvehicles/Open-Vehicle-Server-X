// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";
import { DataTable, type DataTableColumn } from "./data-table";

// The data-table suite pins rule 4: rows, zebra classes and the
// right-aligned numeric column, the empty row, `aria-sort` and the
// three-state header sorting (including numeric sorting), the caption,
// and `rowProps` landing on the row element.

type Row = { id: string; name: string; soc: number };

const columns: DataTableColumn<Row>[] =
  [
  { key: "name", header: "Name", cell: (row) => row.name, sortable: true, sortValue: (row) => row.name },
  { key: "soc", header: "SOC", cell: (row) => `${row.soc} %`, align: "right", sortable: true, sortValue: (row) => row.soc },
  ];

const rows: Row[] =
  [
  { id: "1", name: "Zeta", soc: 80 },
  { id: "2", name: "Alpha", soc: 20 },
  ];

afterEach(cleanup);

it("renders rows, zebra classes and a right-aligned numeric column", () =>
  {
  const { container } = render(<DataTable columns={columns} rows={rows} rowKey={(row) => row.id} empty="No items" />);
  expect(screen.getByText("Zeta")).toBeTruthy();
  expect(screen.getByText("Alpha")).toBeTruthy();
  const bodyRows = container.querySelectorAll("tbody tr");
  expect(bodyRows.length).toBe(2);
  expect(bodyRows[0]!.className).toContain("even:bg-table-row-alt");
  expect(bodyRows[1]!.className).toContain("even:bg-table-row-alt");
  const socCell = screen.getByText("20 %");
  expect(socCell.className).toContain("text-right");
  expect(socCell.className).toContain("tabular-nums");
  });

it("shows the empty row when there are no rows", () =>
  {
  render(<DataTable columns={columns} rows={[]} rowKey={(row) => row.id} empty="No items" />);
  expect(screen.getByText("No items")).toBeTruthy();
  // W7 rule 8: one muted line, left-aligned, at the top of the body.
  const cell = screen.getByText("No items").closest("td") as HTMLElement;
  expect(cell.className).toContain("text-left");
  expect(cell.className).not.toContain("text-center");
  });

it("sortable headers set aria-sort and sort the rows", async () =>
  {
  const user = userEvent.setup();
  const { container } = render(<DataTable columns={columns} rows={rows} rowKey={(row) => row.id} empty="No items" />);
  const nameHead = screen.getAllByRole("columnheader", { name: /Name/ })[0]!;
  expect(nameHead.getAttribute("aria-sort")).toBeNull();
  await user.click(screen.getByRole("button", { name: /Name/ }));
  expect(nameHead.getAttribute("aria-sort")).toBe("ascending");
  // Sorted by name ascending: Alpha first.
  expect(container.querySelectorAll("tbody tr")[0]!.textContent).toContain("Alpha");
  await user.click(screen.getByRole("button", { name: /Name/ }));
  expect(nameHead.getAttribute("aria-sort")).toBe("descending");
  expect(container.querySelectorAll("tbody tr")[0]!.textContent).toContain("Zeta");
  // A third click clears the sort.
  await user.click(screen.getByRole("button", { name: /Name/ }));
  expect(nameHead.getAttribute("aria-sort")).toBeNull();
  });

it("sorts numeric columns by number, not by text", async () =>
  {
  const user = userEvent.setup();
  const { container } = render(<DataTable columns={columns} rows={rows} rowKey={(row) => row.id} empty="No items" />);
  await user.click(screen.getByRole("button", { name: /SOC/ }));
  expect(container.querySelectorAll("tbody tr")[0]!.textContent).toContain("Alpha");
  });

it("renders an optional caption", () =>
  {
  render(<DataTable columns={columns} rows={rows} rowKey={(row) => row.id} empty="No items" caption="3 of 3 shown" />);
  expect(screen.getByText("3 of 3 shown")).toBeTruthy();
  });

it("rowProps land on the row, not inside a cell", () =>
  {
  const { container } = render(
    <DataTable
      columns={columns}
      rows={rows}
      rowKey={(row) => row.id}
      rowProps={(row) => ({ "data-vehicle": row.id, className: "is-mine" })}
      empty="No items"
    />,
  );
  const first = container.querySelector("tbody tr") as HTMLElement;
  expect(first.getAttribute("data-vehicle")).toBe("1");
  expect(first.className).toContain("is-mine");
  expect(first.className).toContain("even:bg-table-row-alt");
  });
