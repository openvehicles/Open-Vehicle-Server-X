// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §25 decision 17 on the vehicle page: the owner and admins may show,
// set and regenerate the module password. A stale session answers
// `403 reauth_required`; the prompt opens and the call is retried exactly
// once after `auth.reauth` succeeds.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { ModulePasswordCard } from "./vehicle-password-card";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

const REAUTH_REQUIRED = new ApiError({ title: "Forbidden", status: 403, detail: "The last credential check is older than 10 minutes.", code: "reauth_required" });

// Routes the session probes (`me`, `auth.reauth`) and the test's own handlers through the one `rest` mock.
function mockProbes(handlers?: (method: string, path: string, body?: unknown) => Promise<unknown>)
  {
  // The probes the prompt makes, plus the page's own calls in one mock.
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ has_password: true });
      }
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-17T02:45:00Z" });
      }
    if (handlers)
      {
      return handlers(method, path, body);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("show password reveals and hides", async () =>
  {
  const user = userEvent.setup();
  mockProbes((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/vehicles/MYCAR/password/reveal")
      {
      return Promise.resolve({ vehicle_password: "module-pass_1" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<ModulePasswordCard id="MYCAR" />);

  // The password is not on screen until it is asked for.
  expect(screen.queryByText("module-pass_1")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Show" }));
  expect(await screen.findByText("module-pass_1")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();

  // The same control hides it again.
  await user.click(screen.getByRole("button", { name: "Hide" }));
  expect(screen.queryByText("module-pass_1")).toBeNull();
  expect(screen.getByRole("button", { name: "Show" })).toBeTruthy();
  });

it("set password asks for reauth when stale and shows the disconnect note", async () =>
  {
  const user = userEvent.setup();
  const puts: unknown[] = [];
  mockProbes((method: string, path: string, body?: unknown) =>
    {
    if (method === "PUT" && path === "/api/v2/vehicles/MYCAR/password")
      {
      puts.push(body);
      if (puts.length === 1)
        {
        return Promise.reject(REAUTH_REQUIRED);
        }
      return Promise.resolve(null);
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<ModulePasswordCard id="MYCAR" />);

  await user.type(screen.getByLabelText("New password"), "brand-new-pass");
  await user.type(screen.getByLabelText("Confirm password"), "brand-new-pass");
  await user.click(screen.getByRole("button", { name: "Save" }));

  // The stale session opens the confirmation prompt; the retry sets the
  // password and the disconnect note appears.
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByText("The module was disconnected. Enter the new password in the module.")).toBeTruthy();
  expect(puts).toEqual([{ password: "brand-new-pass" }, { password: "brand-new-pass" }]);
  });

it("regenerate asks to confirm and shows the new password once", async () =>
  {
  const user = userEvent.setup();
  mockProbes((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/vehicles/MYCAR/password/regenerate")
      {
      return Promise.resolve({ vehicle_password: "Vh9-new-pw-3311" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<ModulePasswordCard id="MYCAR" />);

  // Nothing is sent before the confirmation.
  await user.click(screen.getByRole("button", { name: "Regenerate" }));
  expect(await screen.findByText(/The module will be disconnected until you enter the new password\./)).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[1].endsWith("/password/regenerate"))).toBe(false);

  await user.click(screen.getByRole("button", { name: "Confirm regenerate" }));
  expect(await screen.findByText("Vh9-new-pw-3311")).toBeTruthy();
  expect(screen.getAllByText("Vh9-new-pw-3311")).toHaveLength(1);
  expect(screen.getByRole("button", { name: "Copy password" })).toBeTruthy();
  expect(screen.getByText("The module was disconnected. Enter the new password in the module. You can see it again under Module password.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Confirm regenerate" })).toBeNull();
  });

it("a mismatched confirmation blocks the save", async () =>
  {
  const user = userEvent.setup();
  render(<ModulePasswordCard id="MYCAR" />);
  await user.type(screen.getByLabelText("New password"), "brand-new-pass");
  await user.type(screen.getByLabelText("Confirm password"), "brand-new-pasx");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  expect(rest.mock.calls.some((call) => call[0] === "PUT")).toBe(false);
  });
