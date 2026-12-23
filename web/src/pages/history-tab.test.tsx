// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the History tab page: server-cursor paging with
// Previous and Next, the type and data filters, and the resize-driven page
// size.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { act } from "react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { HistoryTab, rowsForHeight } from "./history-tab";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The contract's HistoryRecord examples. The list answers oldest-first
// with a keyset cursor; the tab pages through it (round ui7, item 4).
const REC_OLD = {
  vehicle: "DEMO",
  type: "S",
  record_number: 1,
  timestamp: "2026-12-10T08:00:00Z",
  lifetime: 604800,
  data: "init,ok",
  };
const REC_MID = {
  vehicle: "DEMO",
  type: "*-OVM-DiagLog",
  record_number: 2,
  timestamp: "2026-12-12T08:00:00Z",
  lifetime: 604800,
  data: "charge,start",
  };
const REC_NEW = {
  vehicle: "DEMO",
  type: "*-OVM-DiagLog",
  record_number: 3,
  timestamp: "2026-12-14T08:00:00Z",
  lifetime: 604800,
  data: "charge,done",
  };

// The tab sizes its pages to the viewport. The DOM reports no row height,
// so the estimate (41 px) decides: a 2000 px viewport holds 48 rows.
const VIEWPORT = 2000;
const PAGE_SIZE = Math.floor((VIEWPORT - 112) / 41);

// A viewport tall enough that the estimated page holds the fixture rows.
function tallViewport()
  {
  Object.defineProperty(window, "innerHeight", { configurable: true, value: VIEWPORT });
  }

// One page that ends the list.
function mockSinglePage()
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/history/summary")
      {
      return Promise.resolve(
        {
        vehicle: "DEMO",
        total: 3,
        types: [
          { type: "S", count: 1 },
          { type: "*-OVM-DiagLog", count: 2 },
          ],
        });
      }
    if (method === "GET" && path.startsWith("/api/v2/vehicles/DEMO/history?"))
      {
      const params = new URLSearchParams(path.slice(path.indexOf("?") + 1));
      const type = params.get("type") ?? "";
      const pick = (rows: typeof REC_OLD[]) => type === "" ? rows : rows.filter((row) => row.type === type);
      return Promise.resolve({ items: pick([REC_OLD, REC_MID, REC_NEW]), next_cursor: null });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

// Two pages, exactly as the contract pages them: the first response names
// the cursor of the second.
function mockTwoPages()
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/history/summary")
      {
      return Promise.resolve(
        {
        vehicle: "DEMO",
        total: 3,
        types: [
          { type: "S", count: 1 },
          { type: "*-OVM-DiagLog", count: 2 },
          ],
        });
      }
    if (method === "GET" && path.startsWith("/api/v2/vehicles/DEMO/history?"))
      {
      const params = new URLSearchParams(path.slice(path.indexOf("?") + 1));
      const type = params.get("type") ?? "";
      const pick = (rows: typeof REC_OLD[]) => type === "" ? rows : rows.filter((row) => row.type === type);
      if (params.get("cursor") === "h1.page2")
        {
        return Promise.resolve({ items: pick([REC_NEW]), next_cursor: null });
        }
      return Promise.resolve({ items: pick([REC_OLD, REC_MID]), next_cursor: "h1.page2" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

// The data text of the rows, in table order.
function dataOrder(container: HTMLElement): string[]
  {
  return Array.from(container.querySelectorAll("tbody tr[data-history-data]")).map((row) => row.getAttribute("data-history-data") ?? "");
  }

// The history list paths the tab has asked for.
function listCalls(): string[]
  {
  return rest.mock.calls
    .filter((call) => call[0] === "GET" && call[1].startsWith("/api/v2/vehicles/DEMO/history?"))
    .map((call) => String(call[1]));
  }

beforeEach(() =>
  {
  rest.mockReset();
  tallViewport();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

// Round ui7, item 4: the list is served in pages. Next follows the
// response's `next_cursor`; Previous walks back over the cursor stack.
it("history pages through the server cursor with Previous and Next", async () =>
  {
  const user = userEvent.setup();
  mockTwoPages();
  const { container } = render(<HistoryTab id="DEMO" />);
  // Page 1 holds the first (oldest) rows, in the contract's order.
  expect(await screen.findByText("init,ok")).toBeTruthy();
  expect(dataOrder(container)).toEqual(["init,ok", "charge,start"]);
  expect((container.querySelector("[data-history-rows]") as HTMLElement).textContent).toBe("Rows 1–2");
  expect(screen.getByText("Page 1")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Go to previous page" }) as HTMLButtonElement).disabled).toBe(true);
  // Next follows the contract's cursor.
  await user.click(screen.getByRole("button", { name: "Go to next page" }));
  expect(await screen.findByText("charge,done")).toBeTruthy();
  expect(dataOrder(container)).toEqual(["charge,done"]);
  expect(screen.getByText("Page 2")).toBeTruthy();
  expect((container.querySelector("[data-history-rows]") as HTMLElement).textContent).toBe(`Rows ${PAGE_SIZE + 1}–${PAGE_SIZE + 1}`);
  expect((screen.getByRole("button", { name: "Go to next page" }) as HTMLButtonElement).disabled).toBe(true);
  expect(listCalls().some((path) => path.includes("cursor=h1.page2"))).toBe(true);
  // Newest first: every page asks the server for descending order.
  expect(listCalls().every((path) => !path.includes("?") || path.includes("order=desc"))).toBe(true);
  // Previous pops the cursor stack: the first page again, refetched with
  // no cursor.
  await user.click(screen.getByRole("button", { name: "Go to previous page" }));
  expect(await screen.findByText("init,ok")).toBeTruthy();
  expect(dataOrder(container)).toEqual(["init,ok", "charge,start"]);
  expect(screen.getByText("Page 1")).toBeTruthy();
  const lastCall = listCalls()[listCalls().length - 1];
  expect(lastCall).not.toContain("cursor=");
  });

// A type change is a new list: back to page 1, without a cursor.
it("changing the type resets to page 1", async () =>
  {
  const user = userEvent.setup();
  mockTwoPages();
  render(<HistoryTab id="DEMO" />);
  await screen.findByText("init,ok");
  await user.click(screen.getByRole("button", { name: "Go to next page" }));
  await screen.findByText("charge,done");
  await user.click(screen.getByRole("button", { name: /-OVM-DiagLog/ }));
  expect(await screen.findByText("charge,start")).toBeTruthy();
  expect(dataOrder(screen.getByRole("table") as HTMLElement)).toEqual(["charge,start"]);
  const typed = listCalls().filter((path) => path.includes("type="));
  expect(typed.length).toBeGreaterThanOrEqual(1);
  for (const path of typed)
    {
    expect(path).toContain("type=*-OVM-DiagLog");
    expect(path).not.toContain("cursor=");
    }
  expect(screen.getByText("Page 1")).toBeTruthy();
  });

// Round w7f (review 3, U2), kept: a response whose sequence number is no
// longer the latest is dropped — switching vehicles can never be
// overwritten by a slower earlier response.
it("stale history response never overwrites a vehicle switch", async () =>
  {
  let releaseSlow: ((value: unknown) => void) | null = null;
  const slowList = new Promise((resolve) =>
    {
    releaseSlow = resolve;
    });
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method !== "GET")
      {
      return Promise.reject(new Error(`unexpected ${method} ${path}`));
      }
    if (path === "/api/v2/vehicles/SLOW/history/summary")
      {
      return Promise.resolve({ vehicle: "SLOW", total: 1, types: [{ type: "S", count: 1 }] });
      }
    if (path.startsWith("/api/v2/vehicles/SLOW/history?"))
      {
      return slowList;
      }
    if (path === "/api/v2/vehicles/FAST/history/summary")
      {
      return Promise.resolve({ vehicle: "FAST", total: 1, types: [{ type: "S", count: 1 }] });
      }
    if (path.startsWith("/api/v2/vehicles/FAST/history?"))
      {
      return Promise.resolve({ items: [{ ...REC_OLD, data: "fast-rec" }], next_cursor: null });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  const { rerender } = render(<HistoryTab id="SLOW" />);
  rerender(<HistoryTab id="FAST" />);
  // FAST's answer lands first and stands.
  expect(await screen.findByText("fast-rec")).toBeTruthy();
  // SLOW's answer arrives late; its sequence number is stale, so the page
  // is dropped and FAST's view is untouched.
  await act(async () =>
    {
    releaseSlow?.({ items: [{ ...REC_OLD, data: "slow-rec" }], next_cursor: null });
    await Promise.resolve();
    });
  expect(screen.queryByText("slow-rec")).toBeNull();
  expect(screen.getByText("fast-rec")).toBeTruthy();
  });

// Round W3: the summary card above the table, the type search over the
// chips, the second filter over the loaded page, and the copy/expand data
// cell.
it("the summary line shows the record and type counts next to the search box", async () =>
  {
  mockSinglePage();
  render(<HistoryTab id="DEMO" />);
  await screen.findByText("charge,done");
  // One muted summary in the toolbar, not four stat cards (round ui6, 6).
  expect(screen.queryByText("Total records")).toBeNull();
  expect(document.querySelector("[data-stat-strip]")).toBeNull();
  const note = document.querySelector("[data-toolbar-note]") as HTMLElement;
  expect(note).toBeTruthy();
  expect(note.textContent).toBe("3 records · 2 types");
  // The summary sits in the toolbar, next to the search box.
  const toolbar = note.closest("[data-toolbar]") as HTMLElement;
  expect(within(toolbar).getByLabelText("Search records")).toBeTruthy();
  });

// Round ui7, item 5: the type picker shows friendly names in two groups.
it("the type picker groups vehicle messages and logs by friendly name", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/vehicles/DEMO/history/summary")
      {
      return Promise.resolve(
        {
        vehicle: "DEMO",
        total: 4,
        types: [
          { type: "Y", count: 1 },
          { type: "S", count: 1 },
          { type: "DEMO-OVM-ServerLogs", count: 1 },
          { type: "DEMO-LOG-Grid", count: 1 },
          ],
        });
      }
    if (method === "GET" && path.startsWith("/api/v2/vehicles/DEMO/history?"))
      {
      return Promise.resolve({ items: [{ ...REC_OLD, type: "S", data: "status,ok" }], next_cursor: null });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<HistoryTab id="DEMO" />);
  await screen.findByText("status,ok");
  // The chips carry the friendly name with the count...
  expect(screen.getByRole("button", { name: "Status (S) 1" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Tyres (Y) 1" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Server log 1" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Grid log 1" })).toBeTruthy();
  // ...inside the two labelled groups, each sorted by name.
  const vehicle = screen.getByRole("group", { name: "Vehicle messages" });
  expect(within(vehicle).getAllByRole("button").map((button) => button.textContent)).toEqual(["Status (S) 1", "Tyres (Y) 1"]);
  const logs = screen.getByRole("group", { name: "Logs" });
  expect(within(logs).getAllByRole("button").map((button) => button.textContent)).toEqual(["Grid log 1", "Server log 1"]);
  // The table's Type column shows the friendly name, the raw code in the title.
  const typeCell = screen.getByText("Status (S)", { selector: "[title='S']" });
  expect(typeCell).toBeTruthy();
  });

it("type search narrows the chips", async () =>
  {
  const user = userEvent.setup();
  mockSinglePage();
  render(<HistoryTab id="DEMO" />);
  await screen.findByText("charge,done");
  expect(screen.getByRole("button", { name: /^Status \(S\)/ })).toBeTruthy();
  await user.type(screen.getByLabelText("Search types"), "diag");
  await waitFor(() => expect(screen.queryByRole("button", { name: /^Status \(S\)/ })).toBeNull());
  expect(screen.getByRole("button", { name: /-OVM-DiagLog/ })).toBeTruthy();
  });

it("the type filter refetches with the type", async () =>
  {
  const user = userEvent.setup();
  mockSinglePage();
  const { container } = render(<HistoryTab id="DEMO" />);
  await screen.findByText("charge,done");
  await user.click(screen.getByRole("button", { name: /-OVM-DiagLog/ }));
  // The filtered page asks the contract's `type` parameter and shows only
  // that type's records, in the contract's oldest-first order.
  const filtered = listCalls().filter((path) => path.includes("type="));
  expect(filtered.length).toBeGreaterThanOrEqual(1);
  expect(filtered[0]).toContain("type=*-OVM-DiagLog");
  expect(dataOrder(container)).toEqual(["charge,start", "charge,done"]);
  });

it("data filter narrows the loaded page", async () =>
  {
  const user = userEvent.setup();
  mockSinglePage();
  const { container } = render(<HistoryTab id="DEMO" />);
  await screen.findByText("charge,done");
  await user.type(screen.getByLabelText("Search records"), "charge");
  await waitFor(() =>
    {
    expect(container.querySelectorAll("tbody tr[data-history-data]")).toHaveLength(2);
    expect(dataOrder(container)).toEqual(["charge,start", "charge,done"]);
    });
  expect(screen.getByText("2 of 3 shown")).toBeTruthy();
  });

it("the data cell copies and expands", async () =>
  {
  const user = userEvent.setup();
  mockSinglePage();
  const { container } = render(<HistoryTab id="DEMO" />);
  await screen.findByText("charge,done");
  // One copy button per row; the visible label is never the word "Copy".
  const copies = screen.getAllByRole("button", { name: "Copy record data" });
  expect(copies).toHaveLength(3);
  for (const copy of copies)
    {
    expect(copy.textContent).not.toBe("Copy");
    }

  // Expand shows the full data in place; collapse truncates again. The
  // first row of the oldest-first table is "init,ok".
  await user.click(screen.getAllByRole("button", { name: "Expand the record data" })[0]);
  const open = container.querySelector("tbody tr[data-history-data] .break-all") as HTMLElement;
  expect(open.textContent).toBeTruthy();
  expect(open.textContent).toContain("init,ok");
  });

// Round ui7, item 4: the page size follows the available height, min 10,
// recomputed on a debounced resize.
it("rowsForHeight sizes the page to the viewport, at least 10", () =>
  {
  expect(rowsForHeight(2000, 41)).toBe(Math.floor(2000 / 41));
  expect(rowsForHeight(100, 41)).toBe(10);
  expect(rowsForHeight(200000, 1)).toBe(1000);
  expect(rowsForHeight(0, 41)).toBe(10);
  expect(rowsForHeight(2000, 0)).toBe(10);
  expect(rowsForHeight(-50, 41)).toBe(10);
  });

it("a resize refetches with the recomputed page size, debounced", async () =>
  {
  mockSinglePage();
  render(<HistoryTab id="DEMO" />);
  await screen.findByText("init,ok");
  // The initial load and the recomputed page size both ask for the
  // viewport-sized page.
  await vi.waitFor(() =>
    {
    expect(listCalls().some((path) => path.includes(`limit=${PAGE_SIZE}`))).toBe(true);
    });
  // Shrink the window: the debounced recompute fetches smaller pages.
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
  window.dispatchEvent(new Event("resize"));
  window.dispatchEvent(new Event("resize"));
  const smaller = Math.floor((1000 - 112) / 41);
  await vi.waitFor(() =>
    {
    expect(listCalls().some((path) => path.includes(`limit=${smaller}`))).toBe(true);
    }, { timeout: 3000 });
  });
