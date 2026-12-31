// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the app browser sign-in page (SPEC §33.3): the query survives
// password sign-in and the OIDC link, Continue and Cancel call
// `auth.app.authorize` and show the return link, and an invalid redirect
// is an error with no navigation.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { Session } from "../session";
import { Shell } from "../shell";
import { AppSignIn } from "./app-sign-in";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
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

const QUERY = "redirect=com.openvehicles.ovmsx%3A%2Fsign-in&state=k3J9xQ2mZpL0&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const PAGE = `/app-sign-in?${QUERY}`;

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  window.history.pushState(null, "", "/");
  });

// The rest() mock: 401 until login, then alice, with OIDC on.
function signedInMocks(): void
  {
  let signed = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2" && method === "GET")
      {
      return Promise.resolve(
        {
        auth:
          {
          registration: false,
          password_reset: false,
          email_verification: false,
          passkeys: false,
          oidc: ["google"],
          mail: false,
          captcha: false,
          },
        features: [],
        });
      }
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

it("app sign-in page keeps its query through sign-in (vitest)", async () =>
  {
  window.history.pushState(null, "", PAGE);
  signedInMocks();
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  expect(location.pathname + location.search).toBe(PAGE);
  // A clean page: no site menu, no footer, no automatic capitals.
  expect(screen.queryByRole("navigation", { name: "Main" })).toBeNull();
  expect(document.querySelector("[data-footer]")).toBeNull();
  expect(screen.getByLabelText("Username").getAttribute("autocapitalize")).toBe("none");
  const link = await screen.findByRole("link", { name: "Continue with google" });
  expect(link.getAttribute("href")).toBe(`/api/v2/auth/oidc/google?return_to=${encodeURIComponent(PAGE)}`);
  const user = userEvent.setup();
  await user.type(screen.getByLabelText("Username", { exact: true }), "alice");
  await user.type(screen.getByLabelText("Password", { exact: true }), "alicepass-12345");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByText("Sign in to OVMS-X as alice?")).toBeTruthy();
  expect(location.pathname + location.search).toBe(PAGE);
  });

it("app sign-in page keeps its query through a forced password change (vitest)", async () =>
  {
  window.history.pushState(null, "", PAGE);
  // A session that already exists, and must change its password: the
  // password card shows in front of the app sign-in page without
  // rewriting the address (SPEC §33.3).
  let mustChange = true;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2" && method === "GET")
      {
      return Promise.resolve(
        {
        auth:
          {
          registration: false,
          password_reset: false,
          email_verification: false,
          passkeys: false,
          oidc: [],
          mail: false,
          captcha: false,
          },
        features: [],
        });
      }
    if (path === "/api/v2/me" && method === "GET")
      {
      return Promise.resolve({ username: "alice", admin: false, must_change_password: mustChange });
      }
    if (path === "/api/v2/me/password" && method === "PUT")
      {
      mustChange = false;
      return Promise.resolve({});
      }
    return Promise.resolve({});
    });
  const user = userEvent.setup();
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByText("This account must set a new password before anything else.")).toBeTruthy();
  expect(location.pathname + location.search).toBe(PAGE);
  await user.type(screen.getByLabelText("Current password"), "old-secret-pass");
  await user.type(screen.getByLabelText("New password"), "a fresh long password");
  await user.type(screen.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Sign in to OVMS-X as alice?")).toBeTruthy();
  expect(location.pathname + location.search).toBe(PAGE);
  });

it("app sign-in page continue and cancel (vitest)", async () =>
  {
  window.history.pushState(null, "", PAGE);
  const assign = vi.fn();
  const earlier = Object.getOwnPropertyDescriptor(window.location, "assign");
  Object.defineProperty(window.location, "assign", { value: assign, configurable: true, writable: true });
  rest.mockImplementation((method: string, path: string, body?: { approve?: boolean }) =>
    {
    if (path === "/api/v2/auth/app/authorize" && method === "POST")
      {
      const redirect = body?.approve === false
        ? "com.openvehicles.ovmsx:/sign-in?error=access_denied&state=k3J9xQ2mZpL0"
        : "com.openvehicles.ovmsx:/sign-in?code=one-time&state=k3J9xQ2mZpL0";
      return Promise.resolve({ redirect_to: redirect });
      }
    return Promise.resolve({});
    });
  try
    {
    const user = userEvent.setup();
    const { unmount } = render(<AppSignIn username="alice" onSignOut={async () => undefined} />);
    expect(await screen.findByText("Sign in to OVMS-X as alice?")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("com.openvehicles.ovmsx:/sign-in?code=one-time&state=k3J9xQ2mZpL0"));
    const continued = rest.mock.calls.find((call) => call[1] === "/api/v2/auth/app/authorize");
    expect(continued?.[2]).toEqual(
      {
      redirect: "com.openvehicles.ovmsx:/sign-in",
      state: "k3J9xQ2mZpL0",
      code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
      approve: true,
      });
    expect(screen.getByRole("link", { name: "Return to the app" }).getAttribute("href")).toBe("com.openvehicles.ovmsx:/sign-in?code=one-time&state=k3J9xQ2mZpL0");
    unmount();
    assign.mockClear();
    rest.mockClear();
    render(<AppSignIn username="alice" onSignOut={async () => undefined} />);
    await user.click(await screen.findByRole("button", { name: "Cancel" }));
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("com.openvehicles.ovmsx:/sign-in?error=access_denied&state=k3J9xQ2mZpL0"));
    const cancelled = rest.mock.calls.find((call) => call[1] === "/api/v2/auth/app/authorize");
    expect(cancelled?.[2]).toEqual(
      {
      redirect: "com.openvehicles.ovmsx:/sign-in",
      state: "k3J9xQ2mZpL0",
      code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
      approve: false,
      });
    expect(screen.getByRole("link", { name: "Return to the app" }).getAttribute("href")).toBe("com.openvehicles.ovmsx:/sign-in?error=access_denied&state=k3J9xQ2mZpL0");
    }
  finally
    {
    if (earlier)
      {
      Object.defineProperty(window.location, "assign", earlier);
      }
    }
  });

it("app sign-in page shows an invalid redirect as an error (vitest)", async () =>
  {
  window.history.pushState(null, "", PAGE);
  const assign = vi.fn();
  const earlier = Object.getOwnPropertyDescriptor(window.location, "assign");
  Object.defineProperty(window.location, "assign", { value: assign, configurable: true, writable: true });
  rest.mockRejectedValue(new ApiError(
    {
    title: "Bad Request",
    status: 400,
    detail: "The redirect address is not allowed.",
    code: "app_redirect_invalid",
    }));
  try
    {
    const user = userEvent.setup();
    render(<AppSignIn username="alice" onSignOut={async () => undefined} />);
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    expect(await screen.findByText("This sign-in request is not valid.")).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();
    expect(screen.queryByRole("link", { name: "Return to the app" })).toBeNull();
    }
  finally
    {
    if (earlier)
      {
      Object.defineProperty(window.location, "assign", earlier);
      }
    }
  });

it("app sign-in keeps the app's request through the reset page, and Cancel returns to the app", async () =>
  {
  window.history.pushState(null, "", PAGE);
  const assign = vi.fn();
  const earlier = Object.getOwnPropertyDescriptor(window.location, "assign");
  Object.defineProperty(window.location, "assign", { value: assign, configurable: true, writable: true });
  const back = "com.openvehicles.ovmsx:/sign-in?error=access_denied&state=k3J9xQ2mZpL0";
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2")
      {
      return Promise.resolve({ auth: { registration: true, password_reset: true, oidc: [] }, features: ["site"] });
      }
    if (path === "/api/v2/me")
      {
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "Sign in.", code: "unauthenticated" }));
      }
    return Promise.resolve(path === "/api/v2/auth/app/authorize" && method === "POST" ? { redirect_to: back } : {});
    });
  try
    {
    const user = userEvent.setup();
    render(<Session><Shell /></Session>);
    await user.click(await screen.findByRole("link", { name: "Forgot password?" }));
    expect(location.pathname).toBe("/reset");
    expect(screen.getByRole("button", { name: "Cancel" })).toBeTruthy();
    await user.click(await screen.findByRole("link", { name: "Back to sign in" }));
    expect(await screen.findByLabelText("Username")).toBeTruthy();
    expect(location.pathname + location.search).toBe(PAGE);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith(back));
    const call = rest.mock.calls.find((entry) => entry[1] === "/api/v2/auth/app/authorize");
    expect(call?.[2]).toMatchObject({ approve: false, state: "k3J9xQ2mZpL0" });
    }
  finally
    {
    if (earlier)
      {
      Object.defineProperty(window.location, "assign", earlier);
      }
    }
  });
