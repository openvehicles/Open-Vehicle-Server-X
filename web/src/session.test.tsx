// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Session provider against the Shell: the server-unavailable state,
// deep-link survival through sign-in, the forced password change round
// trip, the TOTP step, and the return_to rules (SPEC §9.2, §15).

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { ApiError } from "./rpc";
import { Session } from "./session";
import { Shell } from "./shell";

const rest = vi.hoisted(() => vi.fn());

vi.mock("./rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("./rpc")>("./rpc");
  return {
    ...actual,
    rest,
    browserSocket: () =>
      ({
      send()
        {
        },
      close()
        {
        },
      readyState: 0,
      onopen: null,
      onmessage: null,
      onclose: null,
      }),
    };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  window.history.pushState(null, "", "/");
  });

// The route pages are lazy chunks (`Vehicles` and `Vehicle`, shell.tsx;
// the Shell tab is a lazy chunk of the vehicle page). The first import
// can outlast a query's poll window when the suite runs beside the
// cargo gates, so the modules are loaded here — before any test's
// assertion window — and the tests observe the pages, not the module
// load (the w4 house pattern).
beforeAll(async () =>
  {
  await import("./pages/vehicles");
  await import("./pages/vehicle");
  await import("./pages/shell-tab");
  });

it("me 5xx shows server unavailable", async () =>
  {
  window.history.pushState(null, "", "/vehicles");
  rest.mockRejectedValue(new ApiError(
    {
    title: "Error",
    status: 503,
    detail: "down",
    code: "unavailable",
    }));
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByText("Server unavailable, retrying")).toBeTruthy();
  expect(screen.queryByLabelText("Username")).toBeNull();
  });

it("deep link ref survives sign-in flow", async () =>
  {
  window.history.pushState(null, "", "/vehicles/DEMO/shell");
  let signed = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/auth/login" && method === "POST")
      {
      signed = true;
      return Promise.resolve({});
      }
    if (path === "/api/v2/me")
      {
      if (!signed)
        {
        return Promise.reject(new ApiError(
          {
          title: "Unauthorized",
          status: 401,
          detail: "Sign in.",
          code: "unauthenticated",
          }));
        }
      return Promise.resolve({ username: "alice", admin: false, must_change_password: false });
      }
    return Promise.resolve({});
    });
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Username", { exact: true }), "alice");
  await user.type(screen.getByLabelText("Password", { exact: true }), "alicepass-12345");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByRole("heading", { name: "DEMO" })).toBeTruthy();
  expect(location.pathname).toBe("/vehicles/DEMO/shell");
  });

// Round w4: the forced-change wiring that the retired shell.mjs browser
// check covered live — mustChange routes to the password page, and after
// the change the deep link the user asked for opens again.
it("forced password change routes to the password page and back to the deep link", async () =>
  {
  window.history.pushState(null, "", "/vehicles/DEMO/shell");
  let signed = false;
  let changed = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/auth/login" && method === "POST")
      {
      signed = true;
      return Promise.resolve({});
      }
    if (path === "/api/v2/me/password" && method === "PUT")
      {
      changed = true;
      return Promise.resolve(null);
      }
    if (path === "/api/v2/me")
      {
      if (!signed)
        {
        return Promise.reject(new ApiError(
          {
          title: "Unauthorized",
          status: 401,
          detail: "Sign in.",
          code: "unauthenticated",
          }));
        }
      return Promise.resolve({ username: "admin", admin: true, must_change_password: !changed });
      }
    return Promise.resolve({});
    });
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Username", { exact: true }), "admin");
  await user.type(screen.getByLabelText("Password", { exact: true }), "initial-admin-pass");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  // The forced change: the password page wins over the app shell.
  expect(await screen.findByLabelText("Current password")).toBeTruthy();
  await user.type(screen.getByLabelText("Current password", { exact: true }), "initial-admin-pass");
  await user.type(screen.getByLabelText("New password", { exact: true }), "new-admin-pass-1");
  await user.type(screen.getByLabelText("Confirm password", { exact: true }), "new-admin-pass-1");
  await user.click(screen.getByRole("button", { name: "Save" }));
  // After the change, the deep link the user asked for opens.
  expect(await screen.findByRole("heading", { name: "DEMO" })).toBeTruthy();
  expect(location.pathname).toBe("/vehicles/DEMO/shell");
  expect(changed).toBe(true);
  });

it("sign-in sends the totp code in the login body", async () =>
  {  window.history.pushState(null, "", "/sign-in");
  let signed = false;
  rest.mockImplementation((method: string, path: string, body?: { totp?: string }) =>
    {
    if (path === "/api/v2/auth/login" && method === "POST")
      {
      if (body?.totp === "123456")
        {
        signed = true;
        return Promise.resolve({});
        }
      return Promise.reject(new ApiError(
        {
        title: "Unauthorized",
        status: 401,
        detail: "The account has TOTP enabled; send a code.",
        code: "totp_required",
        }));
      }
    if (path === "/api/v2/me")
      {
      if (!signed)
        {
        return Promise.reject(new ApiError(
          {
          title: "Unauthorized",
          status: 401,
          detail: "Sign in.",
          code: "unauthenticated",
          }));
        }
      return Promise.resolve({ username: "alice", admin: false, must_change_password: false });
      }
    return Promise.resolve({});
    });
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Username", { exact: true }), "alice");
  await user.type(screen.getByLabelText("Password", { exact: true }), "alicepass-12345");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByLabelText("Two-factor code")).toBeTruthy();
  await user.type(screen.getByLabelText("Two-factor code"), "123456");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(signed).toBe(true));
  const loginCall = rest.mock.calls.find((call) => call[1] === "/api/v2/auth/login" && call[2]?.totp === "123456");
  expect(loginCall).toBeTruthy();
  expect(loginCall?.[2]).toEqual({ username: "alice", password: "alicepass-12345", session: true, totp: "123456" });
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  });

// --- return_to (SPEC §9.2, §15) ----------------------------------------------

// The rest() mock for the sign-in flow: 401 until the login POST, then the
// alice account.
function signedInMocks(): void
  {
  let signed = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/auth/login" && method === "POST")
      {
      signed = true;
      return Promise.resolve({});
      }
    if (path === "/api/v2/me")
      {
      if (!signed)
        {
        return Promise.reject(new ApiError(
          {
          title: "Unauthorized",
          status: 401,
          detail: "Sign in.",
          code: "unauthenticated",
          }));
        }
      return Promise.resolve({ username: "alice", admin: false, must_change_password: false });
      }
    return Promise.resolve({});
    });
  }

// Fill the sign-in form and submit it (the shared happy path of the return_to tests).
async function signIn(user: ReturnType<typeof userEvent.setup>): Promise<void>
  {
  await user.type(screen.getByLabelText("Username", { exact: true }), "alice");
  await user.type(screen.getByLabelText("Password", { exact: true }), "alicepass-12345");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  }

it("return_to under the ui opens in the spa", async () =>
  {
  window.history.pushState(null, "", "/sign-in?return_to=%2Fvehicles%2FDEMO%2Fshell");
  signedInMocks();
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  await signIn(userEvent.setup());
  expect(await screen.findByRole("heading", { name: "DEMO" })).toBeTruthy();
  expect(location.pathname).toBe("/vehicles/DEMO/shell");
  });

it("return_to accepts only same-origin relative paths", async () =>
  {
  // An off-site return_to falls back to the home page, like an invalid one.
  window.history.pushState(null, "", "/sign-in?return_to=%2F%2Fevil.test%2Fsteal");
  signedInMocks();
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  await signIn(userEvent.setup());
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  // The home page: the vehicle list, not the refused path.
  expect(location.pathname).toBe("/vehicles");
  });

it("return_to outside the ui leaves the spa", async () =>
  {
  // ui_path "/app/": the server wrote the matching base href.
  const assign = vi.fn();
  const earlier = Object.getOwnPropertyDescriptor(window.location, "assign");
  Object.defineProperty(window.location, "assign", { value: assign, configurable: true, writable: true });
  document.head.insertAdjacentHTML("afterbegin", '<base href="http://localhost:3000/app/">');
  try
    {
    window.history.pushState(null, "", "/sign-in?return_to=%2Fsupport%2Ft%2F12");
    signedInMocks();
    render(
      <Session>
        <Shell />
      </Session>,
    );
    expect(await screen.findByLabelText("Username")).toBeTruthy();
    await signIn(userEvent.setup());
    // A full navigation to the server page, not a route change.
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("http://localhost:3000/support/t/12"));
    expect(location.pathname).toBe("/sign-in");
    }
  finally
    {
    document.head.querySelector("base")?.remove();
    if (earlier)
      {
      Object.defineProperty(window.location, "assign", earlier);
      }
    else
      {
      delete (window.location as { assign?: unknown }).assign;
      }
    }
  });
