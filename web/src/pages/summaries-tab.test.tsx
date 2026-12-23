// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Summaries tab of the vehicle page (SPEC §8.6), against the
// contract's summary shapes; the server half is another round, so `rest`
// is mocked.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SummariesTab, summaryFileName } from "./summaries-tab";
import { ApiError, type Json } from "../rpc";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

const OUTPUT_1 = "OVMS MODULE SUMMARY\nVersion: 3.3.001\n\nOVMS v3.3 baud=115200\n";
const OUTPUT_2 = "OVMS MODULE SUMMARY\nVersion: 3.2.010\n\nStale but kept.\n";

const S1: Record<string, Json> =
  {
  id: "sum_1",
  created_at: "2026-12-19T09:15:00Z",
  source: "mp",
  username: "alice",
  interface: "mp",
  bytes: OUTPUT_1.length,
  firmware: "V3.3.001",
  };
const S2: Record<string, Json> =
  {
  id: "sum_2",
  created_at: "2026-12-18T21:00:00Z",
  source: "upload",
  username: "bob",
  interface: "ticket",
  bytes: OUTPUT_2.length,
  firmware: null,
  };

let items: Record<string, Json>[];

// The stamp of the download name, local time — the same digits the
// component builds, so the expectation holds in every timezone.
function stampOf(at: string): string
  {
  const date = new Date(Date.parse(at));
  const pad = (value: number): string => String(value).padStart(2, "0");
  return `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}`;
  }

// The list endpoint of DEMO's summaries; the path prefix the mock matches on.
function listPath(): string
  {
  return "/api/v2/vehicles/DEMO/summaries";
  }

// A stand-in server over `rest`: the list, the detail fetch (sum_2 with
// bare CR line ends), the upload and the delete of the in-memory `items`.
function mockServer()
  {
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === listPath())
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    const detail = method === "GET" && path.startsWith(`${listPath()}/`);
    if (detail)
      {
      const sid = path.slice(listPath().length + 1);
      const row = items.find((item) => item.id === sid);
      if (row === undefined)
        {
        return Promise.reject(new ApiError({ title: "Not Found", status: 404, detail: "No such summary.", code: "not_found" }));
        }
      const outputs: Record<string, string> = { sum_1: OUTPUT_1, sum_2: OUTPUT_2.replace(/\n/g, "\r"), sum_3: "OVMS MODULE SUMMARY\nVersion: 3.3.002" };
      return Promise.resolve({ ...row, output: outputs[sid] ?? "" });
      }
    if (method === "POST" && path === listPath())
      {
      const created = { id: "sum_3", created_at: "2026-12-19T11:30:00Z", source: "upload", username: "alice", interface: "http-v2", bytes: String((body as { output: string }).output).length, firmware: null };
      items = [created, ...items];
      return Promise.resolve(created);
      }
    if (method === "DELETE" && path.startsWith(`${listPath()}/`))
      {
      const sid = path.slice(listPath().length + 1);
      items = items.filter((item) => item.id !== sid);
      return Promise.resolve(null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  items = [S1, S2];
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  vi.restoreAllMocks();
  });

it("lists summaries with the source badge, who asked and the firmware", async () =>
  {
  mockServer();
  render(<SummariesTab id="DEMO" canManage onSelect={() => undefined} />);
  const list = within(await screen.findByRole("list"));
  const rows = await list.findAllByRole("button", { name: /mp|upload/i });
  expect(rows.length).toBe(2);
  const first = rows[0]!;
  expect(within(first).getByText("mp")).toBeTruthy();
  expect(within(first).getByText("alice")).toBeTruthy();
  expect(within(first).getByText("V3.3.001")).toBeTruthy();
  const second = rows[1]!;
  expect(within(second).getByText("upload")).toBeTruthy();
  expect(within(second).getByText("bob")).toBeTruthy();
  // No firmware in the row reads as nothing, not a dash of its own.
  expect(within(second).queryByText(/V3/)).toBeNull();
  });

it("an empty list shows the empty state, with Upload for the owner and not for a grantee", async () =>
  {
  items = [];
  mockServer();
  const { unmount } = render(<SummariesTab id="DEMO" canManage onSelect={() => undefined} />);
  expect(await screen.findByText("No module summaries yet.")).toBeTruthy();
  expect(screen.getByText(/module summary/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Upload a summary" })).toBeTruthy();
  unmount();
  cleanup();
  render(<SummariesTab id="DEMO" canManage={false} onSelect={() => undefined} />);
  expect(await screen.findByText("No module summaries yet.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Upload a summary" })).toBeNull();
  });

it("selecting a summary loads its output and offers Copy and Download", async () =>
  {
  const chosen: string[] = [];
  mockServer();
  render(<SummariesTab id="DEMO" canManage onSelect={(sid) => chosen.push(sid)} />);
  const rows = await screen.findAllByRole("button", { name: /mp|upload/i });
  await userEvent.setup().click(rows[0]!);
  expect(chosen).toEqual(["sum_1"]);
  // The detail came from the summary's own GET, and the output is shown.
  expect(rest.mock.calls.some((call) => call[0] === "GET" && call[1] === `${listPath()}/sum_1`)).toBe(true);
  expect(await screen.findByText(/OVMS v3\.3/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy the module summary" })).toBeTruthy();
  expect(screen.getByRole("button", { name: /Download/ })).toBeTruthy();
  });

// Owner, 2026-12-20: rows show the time the summary was taken first, and bare CR
// line ends (MP) are shown as line breaks.
it("shows when each summary was taken and honours CR line ends", async () =>
  {
  mockServer();
  render(<SummariesTab id="DEMO" canManage summary="sum_2" onSelect={() => undefined} />);
  await screen.findByText(/Stale but kept\./);
  const taken = Array.from(document.querySelectorAll("[data-summary-taken]"));
  expect(taken.length).toBeGreaterThan(0);
  // The timestamp comes first ("19 Dec 2026, 10:00"), then the phrase.
  expect(taken.every((node) => /^\d{1,2} [A-Z][a-z]{2} \d{4}, \d{2}:\d{2}/.test(node.textContent ?? ""))).toBe(true);
  expect(taken[0]!.querySelector("time")?.getAttribute("datetime")).toMatch(/^2026-/);
  const shown = document.querySelector("[data-summary-output]")?.textContent ?? "";
  expect(shown.includes("\r")).toBe(false);
  expect(shown).toContain("\n");
  });

it("the summary id from the address selects it without a click", async () =>
  {
  mockServer();
  render(<SummariesTab id="DEMO" canManage summary="sum_2" onSelect={() => undefined} />);
  expect(await screen.findByText(/Stale but kept\./)).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[0] === "GET" && call[1] === `${listPath()}/sum_2`)).toBe(true);
  });

it("download names the file module-summary-{vehicle}-{yyyymmdd-hhmm}.txt", async () =>
  {
  mockServer();
  const revoke = vi.fn();
  const originalCreate = URL.createObjectURL;
  const originalRevoke = URL.revokeObjectURL;
  URL.createObjectURL = vi.fn(() => "blob:summary");
  URL.revokeObjectURL = revoke;
  try
    {
    render(<SummariesTab id="DEMO" canManage summary="sum_1" onSelect={() => undefined} />);
    await screen.findByText(/OVMS v3\.3/);
    const anchors: HTMLElement[] = [];
    const realCreate = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation((tag: string) =>
      {
      const element = realCreate(tag);
      if (tag === "a")
        {
        anchors.push(element);
        }
      return element;
      });
    const scheduled = vi.spyOn(window, "setTimeout");
    await userEvent.setup().click(screen.getByRole("button", { name: /Download/ }));
    const anchor = anchors.at(-1)! as HTMLAnchorElement;
    expect(anchor.download).toBe(`module-summary-DEMO-${stampOf("2026-12-19T09:15:00Z")}.txt`);
    // The object URL stays for 30 s, so the browser has time to read it
    // before it is revoked (review RC-16).
    expect(revoke).not.toHaveBeenCalled();
    const delay = scheduled.mock.calls.map((call) => call[1]).find((ms) => ms === 30_000);
    expect(delay).toBe(30_000);
    scheduled.mockRestore();
    }
  finally
    {
    URL.createObjectURL = originalCreate;
    URL.revokeObjectURL = originalRevoke;
    }
  // The helper itself, for a name the tests grep (local time).
  expect(summaryFileName("DEMO", "2026-12-19T09:15:00Z")).toBe(`module-summary-DEMO-${stampOf("2026-12-19T09:15:00Z")}.txt`);
  // A vehicle id may hold characters a file name must not (review RC-16).
  expect(summaryFileName("car:1/a\\b?c*d\"e<f>g|h\u0001", "2026-12-19T09:15:00Z")).toBe(`module-summary-car_1_a_b_c_d_e_f_g_h_-${stampOf("2026-12-19T09:15:00Z")}.txt`);
  });

it("upload posts the pasted output and selects the new summary", async () =>
  {
  const chosen: string[] = [];
  const user = userEvent.setup();
  mockServer();
  render(<SummariesTab id="DEMO" canManage onSelect={(sid) => chosen.push(sid)} />);
  await screen.findAllByRole("button", { name: /mp|upload/i });
  await user.click(screen.getByRole("button", { name: "Upload a summary" }));
  expect(await screen.findByText("Upload a module summary")).toBeTruthy();
  await user.type(await screen.findByLabelText("Summary output"), "OVMS MODULE SUMMARY\nVersion: 3.3.002");
  await user.click(screen.getByRole("button", { name: "Upload" }));
  await waitFor(() => expect(chosen).toEqual(["sum_3"]));
  const posted = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === listPath());
  expect(posted?.[2]).toEqual({ output: "OVMS MODULE SUMMARY\nVersion: 3.3.002" });
  // The list was read again, so the new one is on it.
  const lists = rest.mock.calls.filter((call) => call[0] === "GET" && call[1] === listPath());
  expect(lists.length).toBeGreaterThanOrEqual(2);
  expect(await screen.findByText(/3\.3\.002/)).toBeTruthy();
  });

it("the server's refusal of an upload shows its detail", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === listPath())
      {
      return Promise.resolve({ items, next_cursor: null });
      }
    if (method === "POST" && path === listPath())
      {
      return Promise.reject(new ApiError({ title: "Validation failed", status: 400, detail: "This does not look like the output of module summary.", code: "validation" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<SummariesTab id="DEMO" canManage onSelect={() => undefined} />);
  await screen.findAllByRole("button", { name: /mp|upload/i });
  await user.click(screen.getByRole("button", { name: "Upload a summary" }));
  await user.type(await screen.findByLabelText("Summary output"), "hello world, not a summary");
  await user.click(screen.getByRole("button", { name: "Upload" }));
  expect(await screen.findByText("This does not look like the output of module summary.")).toBeTruthy();
  // Nothing was selected; the dialog stays open for another try.
  expect(screen.queryByRole("button", { name: "Upload" })).toBeTruthy();
  });

it("delete asks first, then removes the selected summary", async () =>
  {
  const chosen: string[] = [];
  const user = userEvent.setup();
  mockServer();
  render(<SummariesTab id="DEMO" canManage summary="sum_1" onSelect={(sid) => chosen.push(sid)} />);
  await screen.findByText(/OVMS v3\.3/);
  await user.click(screen.getByRole("button", { name: "Delete this summary" }));
  // The dialog names the summary; cancelling sends nothing.
  expect(await screen.findByText("Delete this module summary?")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  expect(rest.mock.calls.some((call) => call[0] === "DELETE")).toBe(false);
  await user.click(screen.getByRole("button", { name: "Delete this summary" }));
  await user.click(screen.getByRole("button", { name: "Delete summary" }));
  await waitFor(() => expect(chosen).toEqual([""]));
  expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === `${listPath()}/sum_1`)).toBe(true);
  await waitFor(() => expect(screen.queryByText(/OVMS v3\.3/)).toBeNull());
  expect(screen.getByText("Select a summary from the list.")).toBeTruthy();
  });

it("a grantee reads the summaries but gets no Upload or Delete", async () =>
  {
  mockServer();
  render(<SummariesTab id="DEMO" canManage={false} summary="sum_1" onSelect={() => undefined} />);
  expect(await screen.findByText(/OVMS v3\.3/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy the module summary" })).toBeTruthy();
  expect(screen.getByRole("button", { name: /Download/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Upload a summary" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Delete this summary" })).toBeNull();
  });
