// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The vehicle page's Shell tab: the module command console. Pins the
// console's behaviour — sending commands and following their monitor
// subscriptions, the in-memory-only log, the quick chips, the masking of
// secret commands, scroll-follow and pending-command recovery — plus the
// viewer's denial path through the vehicle page.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError, type SubEvent } from "../rpc";
import { ShellTab, resetShellLogs } from "./shell-tab";
import { Vehicle } from "./vehicle";

const holder = vi.hoisted(() =>
  {
  const call = vi.fn();
  const followers = new Map<string, (event: SubEvent) => void>();
  const ack = vi.fn();
  return {
    account: { username: "admin", admin: true, mustChange: false },
    online: true,
    owner: "demo" as string | null,
    httpStatus: 200,
    call,
    followers,
    ack,
    link: "live",
    generation: 0,
    client:
      {
      call: (method: string, params: unknown) => call(method, params),
      follow: (id: string, listener: (event: SubEvent) => void) =>
        {
        followers.set(id, listener);
        return () =>
          {
          followers.delete(id);
          };
        },
      ack: (...args: unknown[]) => ack(...args),
      },
    };
  });

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: holder.account,
    client: holder.client,
    link: holder.link,
    generation: holder.generation,
    go: () =>
      {
      },
    }),
  }));

vi.mock("../use-subscription", () =>
  ({
  useSubscription: () =>
    ({
    data: holder.owner === null
      ? null
      : { username: holder.owner, id: "DEMO", connection: { online: holder.online } },
    status: "live",
    error: null,
    httpStatus: holder.httpStatus,
    changes: [],
    }),
  }));

afterEach(() =>
  {
  cleanup();
  resetShellLogs();
  holder.call.mockReset();
  holder.followers.clear();
  holder.ack.mockReset();
  holder.online = true;
  holder.owner = "demo";
  holder.httpStatus = 200;
  holder.account = { username: "admin", admin: true, mustChange: false };
  holder.link = "live";
  holder.generation = 0;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  });

it("shell sends text command with monitor", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "pending",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    monitor: { subscription: "mon-1", version: 1 },
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  await vi.waitFor(() => expect(holder.call).toHaveBeenCalledWith(
    "vehicle.commands.create",
    { vehicle_id: "DEMO", monitor: true, body: { text: "stat" } },
  ));
  const listener = holder.followers.get("mon-1");
  expect(listener).toBeTruthy();
  listener?.(
    {
    kind: "update",
    subscription: "mon-1",
    version: 2,
    changes: [{ replace: { key: "command", patch: { state: "completed", result: 0, output: "SOC: 80%\n  kept", updated_at: "2026-12-13T00:00:01Z" } } }],
    });
  await screen.findByText("DEMO");
  const reply = [...document.querySelectorAll("pre")].find((node) => node.textContent?.includes("SOC"));
  expect(reply?.textContent).toBe("SOC: 80%\n  kept");
  expect(holder.ack).toHaveBeenCalledWith("mon-1", 2);
  });

it("shell disabled while offline", () =>
  {
  holder.online = false;
  const { rerender } = render(<ShellTab id="DEMO" />);
  const input = screen.getByLabelText("Command") as HTMLInputElement;
  expect(input.disabled).toBe(true);
  expect(screen.getByText("The module is offline.")).toBeTruthy();
  holder.online = true;
  rerender(<ShellTab id="DEMO" />);
  expect((screen.getByLabelText("Command") as HTMLInputElement).disabled).toBe(false);
  expect(screen.queryByText("The module is offline.")).toBeNull();
  });

it("vehicle get 404 shows vehicle not found", () =>
  {
  holder.httpStatus = 404;
  holder.owner = null;
  render(<Vehicle id="NOPE" tab="status" />);
  expect(screen.getByText("Vehicle not found")).toBeTruthy();
  expect(screen.queryByText("Offline")).toBeNull();
  });

it("shell hidden for viewers", () =>
  {
  holder.account = { username: "viewer", admin: false, mustChange: false };
  holder.owner = "demo";
  render(<Vehicle id="DEMO" tab="shell" />);
  expect(screen.queryByRole("tab", { name: "Shell" })).toBeNull();
  expect(screen.getByRole("tab", { name: "Status", selected: true })).toBeTruthy();
  expect(screen.queryByLabelText("Command")).toBeNull();
  // The status panel is what the viewer gets instead of the shell.
  expect(screen.getByRole("tabpanel")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Lock" })).toBeNull();
  });

it("shell history is memory only", async () =>
  {
  const writes: string[] = [];
  vi.spyOn(Storage.prototype, "setItem").mockImplementation((key: string, value: string) =>
    {
    writes.push(`${key}=${value}`);
    });
  const opens: string[] = [];
  vi.stubGlobal("indexedDB",
    {
    open: (name: string) =>
      {
      opens.push(String(name));
      return {};
      },
    });
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "SOC: 30%",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    updated_at: "2026-12-13T00:00:01Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText("SOC: 30%")).toBeTruthy();
  await user.click(screen.getByLabelText("Command"));
  await user.keyboard("{ArrowUp}");
  expect((screen.getByLabelText("Command") as HTMLInputElement).value).toBe("stat");
  expect(writes).toEqual([]);
  expect(opens).toEqual([]);
  expect(JSON.stringify({ ...localStorage })).not.toContain("stat");
  expect(JSON.stringify({ ...sessionStorage })).not.toContain("stat");
  });

it("shell labels replies with vehicle id", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "SOC: 30%",
    text: "stat",
    created_at: "2026-12-13T04:05:06Z",
    updated_at: "2026-12-13T04:05:07Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText("DEMO")).toBeTruthy();
  const at = "2026-12-13T04:05:07Z";
  const date = new Date(at);
  const shown = [date.getHours(), date.getMinutes(), date.getSeconds()]
    .map((part) => String(part).padStart(2, "0"))
    .join(":");
  const time = screen.getByText(shown);
  expect(time.getAttribute("title")).toBe(at);
  expect(time.tagName).toBe("TIME");
  });

it("shell shows expired state", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "pending",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    monitor: { subscription: "mon-1", version: 1 },
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  await vi.waitFor(() => expect(holder.followers.get("mon-1")).toBeTruthy());
  const listener = holder.followers.get("mon-1");
  listener?.(
    {
    kind: "update",
    subscription: "mon-1",
    version: 2,
    changes: [{ replace: { key: "command", patch: { output: "partial line", updated_at: "2026-12-13T00:00:02Z" } } }],
    });
  expect(await screen.findByText("partial line")).toBeTruthy();
  listener?.({ kind: "end", reason: "expired" });
  const label = await screen.findByText("expired");
  expect(label.className).toContain("text-muted-foreground");
  expect(screen.getByText("partial line")).toBeTruthy();
  });

it("shell send button follows input state", () =>
  {
  holder.online = false;
  const { rerender } = render(<ShellTab id="DEMO" />);
  const input = () => screen.getByLabelText("Command") as HTMLInputElement;
  const send = () => screen.getByRole("button", { name: "Send" }) as HTMLButtonElement;
  expect(input().disabled).toBe(true);
  expect(send().disabled).toBe(true);
  expect(input().placeholder).toBe("Command, e.g. stat");
  holder.online = true;
  rerender(<ShellTab id="DEMO" />);
  expect(input().disabled).toBe(false);
  expect(send().disabled).toBe(false);
  });

it("shell shows error entry on 409/429/transport loss", async () =>
  {
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  const input = () => screen.getByLabelText("Command");
  holder.call.mockRejectedValueOnce(new ApiError(
    {
    title: "Conflict",
    status: 409,
    detail: "The vehicle is offline.",
    code: "vehicle_offline",
    }));
  await user.type(input(), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText(/409/)).toBeTruthy();
  expect(screen.getByText(/vehicle_offline/)).toBeTruthy();

  holder.call.mockRejectedValueOnce(new ApiError(
    {
    title: "Too Many Requests",
    status: 429,
    detail: "Slow down.",
    code: "rate_limited",
    }));
  await user.type(input(), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText(/429/)).toBeTruthy();

  holder.call.mockRejectedValueOnce(new Error("The socket closed."));
  await user.type(input(), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText("The socket closed.")).toBeTruthy();
  expect(input()).toBeTruthy();
  });

// Stand in for the browser's layout engine: jsdom never lays text out,
// so the scroll geometry the follow logic reads is set by hand.
function layout(log: HTMLElement, height: number, client: number): void
  {
  Object.defineProperty(log, "scrollHeight", { configurable: true, value: height });
  Object.defineProperty(log, "clientHeight", { configurable: true, value: client });
  }

it("shell follows new output", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "SOC: 1",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    });
  render(<ShellTab id="DEMO" />);
  const log = screen.getByRole("log");
  layout(log, 900, 100);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText("SOC: 1")).toBeTruthy();
  expect(log.scrollTop).toBe(900);
  });

it("shell keeps position when reading older output", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "pending",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    monitor: { subscription: "mon-1", version: 1 },
    });
  render(<ShellTab id="DEMO" />);
  const log = screen.getByRole("log");
  layout(log, 900, 100);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  await screen.findByText("pending");
  log.scrollTop = 0;
  fireEvent.scroll(log);
  const listener = holder.followers.get("mon-1");
  act(() =>
    {
    listener?.(
      {
      kind: "update",
      subscription: "mon-1",
      version: 2,
      changes: [{ replace: { key: "command", patch: { output: "SOC: 80%\n  kept", updated_at: "2026-12-13T00:00:01Z" } } }],
      });
    });
  expect(await screen.findByText(/SOC: 80%/)).toBeTruthy();
  expect(log.scrollTop).toBe(0);
  });

it("controls hide after 404 on command", async () =>
  {
  holder.call.mockRejectedValue(new ApiError(
    {
    title: "Not Found",
    status: 404,
    detail: "The vehicle does not exist.",
    code: "not_found",
    }));
  const user = userEvent.setup();
  render(<Vehicle id="DEMO" tab="shell" />);
  const input = await screen.findByLabelText("Command");
  await user.type(input, "stat");
  await user.keyboard("{Enter}");
  expect(await screen.findByText("You can no longer command this vehicle.")).toBeTruthy();
  expect(screen.queryByRole("tab", { name: "Shell" })).toBeNull();
  expect(screen.queryByLabelText("Command")).toBeNull();
  expect(screen.queryByRole("button", { name: "Lock" })).toBeNull();
  });

it("pending command resolves after reconnect", async () =>
  {
  holder.call
    .mockResolvedValueOnce(
      {
      id: "cmd-1",
      vehicle: "DEMO",
      state: "pending",
      text: "stat",
      created_at: "2026-12-13T00:00:00Z",
      monitor: { subscription: "mon-1", version: 1 },
      })
    .mockResolvedValueOnce(
      {
      id: "cmd-1",
      vehicle: "DEMO",
      state: "completed",
      output: "SOC: 9",
      text: "stat",
      updated_at: "2026-12-13T00:00:02Z",
      });
  const { rerender } = render(<ShellTab id="DEMO" />);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  await screen.findByText("pending");
  const listener = holder.followers.get("mon-1");
  act(() =>
    {
    listener?.({ kind: "closed" });
    });
  holder.link = "reconnecting";
  rerender(<ShellTab id="DEMO" />);
  holder.link = "live";
  rerender(<ShellTab id="DEMO" />);
  expect(await screen.findByText("SOC: 9")).toBeTruthy();
  expect(screen.queryByText("pending")).toBeNull();
  expect(holder.call).toHaveBeenCalledWith("vehicle.command.get", { vehicle_id: "DEMO", command_id: "cmd-1" });
  });

it("pending command shows unknown when re-read fails", async () =>
  {
  holder.call
    .mockResolvedValueOnce(
      {
      id: "cmd-1",
      vehicle: "DEMO",
      state: "pending",
      text: "stat",
      created_at: "2026-12-13T00:00:00Z",
      monitor: { subscription: "mon-1", version: 1 },
      })
    .mockRejectedValueOnce(new Error("gone"));
  const { rerender } = render(<ShellTab id="DEMO" />);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  await screen.findByText("pending");
  act(() =>
    {
    holder.followers.get("mon-1")?.({ kind: "closed" });
    });
  holder.link = "reconnecting";
  rerender(<ShellTab id="DEMO" />);
  holder.link = "live";
  rerender(<ShellTab id="DEMO" />);
  expect(await screen.findByText("state unknown (connection lost)")).toBeTruthy();
  expect(screen.queryByText("pending")).toBeNull();
  });

it("masked commands not in history", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "",
    text: "lock",
    created_at: "2026-12-13T00:00:00Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  const input = screen.getByLabelText("Command");
  for (const line of ["lock 123456", "unlock 9999", "valet on", "config set x y"])
    {
    await user.type(input, line);
    await user.keyboard("{Enter}");
    }
  expect(await screen.findByText("lock ***")).toBeTruthy();
  expect(screen.getByText("unlock ***")).toBeTruthy();
  expect(screen.getByText("valet ***")).toBeTruthy();
  expect(screen.getByText("config set ***")).toBeTruthy();
  expect(screen.queryByText("lock 123456")).toBeNull();
  expect(screen.getAllByText("done").length).toBe(4);
  await user.click(input);
  await user.keyboard("{ArrowUp}");
  expect((input as HTMLInputElement).value).toBe("");
  });

it("shell caps entries", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "ok",
    text: "c",
    created_at: "2026-12-13T00:00:00Z",
    });
  render(<ShellTab id="DEMO" />);
  const input = screen.getByLabelText("Command");
  const form = input.closest("form");
  expect(form).toBeTruthy();
  for (let i = 0; i < 201; i += 1)
    {
    fireEvent.change(input, { target: { value: `c${i}` } });
    await act(async () =>
      {
      await Promise.resolve();
      });
    fireEvent.submit(form as HTMLFormElement);
    }
  expect(await screen.findByText("c200")).toBeTruthy();
  expect(screen.queryByText("c0")).toBeNull();
  expect(screen.getAllByText(/^c\d+$/).length).toBe(200);
  }, 20000);

it("arrow down keeps draft", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "ok",
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  const input = screen.getByLabelText("Command") as HTMLInputElement;
  await user.type(input, "stat");
  await user.keyboard("{Enter}");
  await screen.findByText("ok");
  await user.type(input, "hel");
  await user.keyboard("{ArrowUp}");
  expect(input.value).toBe("stat");
  await user.keyboard("{ArrowDown}");
  expect(input.value).toBe("hel");
  });

it("long output wraps", async () =>
  {
  const wide = "x".repeat(400);
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: wide,
    text: wide,
    created_at: "2026-12-13T00:00:00Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  const log = screen.getByRole("log");
  expect(log.className).toContain("min-w-0");
  const blocks = await screen.findAllByText(wide);
  expect(blocks.length).toBeGreaterThan(0);
  for (const block of blocks)
    {
    expect(block.className).toContain("break-words");
    expect(block.className).toContain("[overflow-wrap:anywhere]");
    }
  });

// Round ui7, item 1: the module's responses carry \n and \r\n (sometimes
// a lone \r). The reply is preformatted text, so every one of them is a
// line break; nothing is split by hand and long lines wrap.
it("shell renders a multi-line response with line breaks", async () =>
  {
  const output = "STATUS: ok\nSOC 80%\r\nTEMP 12 C\rlast line";
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output,
    text: "stat",
    created_at: "2026-12-13T00:00:00Z",
    updated_at: "2026-12-13T00:00:01Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.type(screen.getByLabelText("Command"), "stat");
  await user.keyboard("{Enter}");
  // The reply pre holds the response verbatim: every newline (LF, CRLF or
  // lone CR) is still in the text for white-space: pre-wrap to break.
  const reply = await vi.waitFor(() =>
    {
    const found = [...document.querySelectorAll("pre")].find((node) => node.textContent === output);
    expect(found).toBeTruthy();
    return found as HTMLElement;
    });
  expect(reply.className).toContain("whitespace-pre-wrap");
  expect(reply.className).toContain("font-mono");
  // Wrapped, never scrolled sideways.
  expect(reply.className).toContain("[overflow-wrap:anywhere]");
  });

// Round W3: the log fills the tab instead of capping at max-h-96, so the
// console uses the viewport the frame gives it.
it("log container is flex-1 not max-h-96", () =>
  {
  render(<ShellTab id="DEMO" />);
  const log = screen.getByRole("log");
  expect(log.className).toContain("flex-1");
  expect(log.className).toContain("min-h-0");
  expect(log.className).toContain("overflow-y-auto");
  expect(log.className).not.toContain("max-h-96");
  });

// The command bar sits after the log in the layout and is pinned at the
// bottom, so it stays visible while the output scrolls.
it("command bar is last in the layout and stays visible", () =>
  {
  render(<ShellTab id="DEMO" />);
  const log = screen.getByRole("log");
  const bar = screen.getByLabelText("Command").closest("form") as HTMLElement;
  expect(log.compareDocumentPosition(bar) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  // The bar is the last flex child, not a sticky overlay: it stays at the
  // bottom because the log above it grows.
  expect(bar.className).toContain("shrink-0");
  expect(bar.className).not.toContain("sticky");
  });

it("quick command chip sends the command", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-1",
    vehicle: "DEMO",
    state: "completed",
    output: "ok",
    text: "wakeup",
    created_at: "2026-12-13T00:00:00Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.click(screen.getByRole("button", { name: "Wake" }));
  await vi.waitFor(() => expect(holder.call).toHaveBeenCalledWith(
    "vehicle.commands.create",
    { vehicle_id: "DEMO", monitor: true, body: { text: "wakeup" } },
  ));
  // The Clear button empties the log.
  expect(await screen.findByText("ok")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Clear" }));
  expect(screen.getByText("No commands yet.")).toBeTruthy();
  });

it("Module summary chip sends module summary and keeps its line breaks", async () =>
  {
  holder.call.mockResolvedValue(
    {
    id: "cmd-2",
    vehicle: "DEMO",
    state: "completed",
    output: "Module summary\nFirmware: 3.3.005\nUptime: 2d",
    text: "module summary",
    created_at: "2026-12-19T00:00:00Z",
    });
  const user = userEvent.setup();
  render(<ShellTab id="DEMO" />);
  await user.click(screen.getByRole("button", { name: "Module summary" }));
  await vi.waitFor(() => expect(holder.call).toHaveBeenCalledWith(
    "vehicle.commands.create",
    { vehicle_id: "DEMO", monitor: true, body: { text: "module summary" } },
  ));
  const output = await screen.findByText(/Firmware: 3\.3\.005/);
  expect(output.textContent).toContain("\nFirmware: 3.3.005\n");
  });

// The log only fills the viewport when every ancestor from the vehicle page
// down to it is a bounded flex column. One missing `min-h-0` collapses the
// chain and the command bar floats under the buttons again.
it("every ancestor from the shell root to the log is a bounded flex column", () =>
  {
  render(<Vehicle id="DEMO" tab="shell" />);
  const root = document.querySelector("[data-vehicle-page='shell']") as HTMLElement;
  const log = screen.getByRole("log");
  expect(root.className).toContain("h-full");
  expect(root.className).toContain("min-h-0");
  expect(root.className).toContain("flex-1");
  const head = root.querySelector("[data-vehicle-head]") as HTMLElement;
  expect(head.className).toContain("shrink-0");
  const chain: HTMLElement[] = [];
  let node: HTMLElement | null = log;
  while (node !== null && node !== root)
    {
    chain.push(node);
    node = node.parentElement;
    }
  expect(node).toBe(root);
  for (const ancestor of chain)
    {
    expect(ancestor.className, ancestor.getAttribute("data-slot") ?? ancestor.tagName).toContain("min-h-0");
    const fills = ancestor.className.includes("flex-1") || ancestor.className.includes("h-full");
    expect(fills, ancestor.className).toBe(true);
    }
  });
