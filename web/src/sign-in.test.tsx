// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the sign-in page: the submit payload, problem+json errors inline,
// the capability links following the auth flags, and the TOTP step.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "./rpc";
import { SignIn } from "./pages/sign-in";

afterEach(() => cleanup());

it("submits the username and password", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => undefined);
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(onSubmit).toHaveBeenCalledWith("admin", "secret");
  });

it("shows a problem+json error", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Unauthorized",
      status: 401,
      detail: "The username or password is wrong.",
      code: "invalid_credentials",
      });
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "nope");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByText("The username or password is wrong.")).toBeTruthy();
  });

it("register link hidden when registration closed", async () =>
  {
  render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ registration: false, passwordReset: false, emailVerification: false, passkeys: false, oidc: [], mail: false }} go={vi.fn()} />);
  await screen.findByRole("button", { name: "Sign in" });
  expect(screen.queryByText("Create account")).toBeNull();
  expect(screen.queryByText("Forgot password?")).toBeNull();
  });

it("login shows totp step on totp_required", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError(
        {
        title: "Unauthorized",
        status: 401,
        detail: "The account has TOTP enabled; send a code.",
        code: "totp_required",
        });
      }
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByLabelText("Two-factor code")).toBeTruthy();
  expect(screen.queryByLabelText("Password")).toBeNull();
  expect(screen.getByText("This account uses two-factor authentication.")).toBeTruthy();
  await user.type(screen.getByLabelText("Two-factor code"), "123456");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(onSubmit).toHaveBeenLastCalledWith("admin", "secret", "123456"));
  expect(screen.queryByText("The account has TOTP enabled; send a code.")).toBeNull();
  });

it("login accepts recovery code in code field", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError(
        {
        title: "Unauthorized",
        status: 401,
        detail: "The account has TOTP enabled; send a code.",
        code: "totp_required",
        });
      }
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await screen.findByLabelText("Two-factor code");
  await user.click(screen.getByRole("button", { name: "Use a recovery code" }));
  expect(screen.getByText("Enter one of your recovery codes.")).toBeTruthy();
  await user.type(screen.getByLabelText("Two-factor code"), "a1b2-c3d4");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(onSubmit).toHaveBeenLastCalledWith("admin", "secret", "a1b2-c3d4"));
  expect(screen.queryByText("The account has TOTP enabled; send a code.")).toBeNull();
  });

it("login shows totp_invalid inline on the code field", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError(
        {
        title: "Unauthorized",
        status: 401,
        detail: "The account has TOTP enabled; send a code.",
        code: "totp_required",
        });
      }
    throw new ApiError(
      {
      title: "Unauthorized",
      status: 401,
      detail: "The TOTP or recovery code is wrong or was used before.",
      code: "totp_invalid",
      });
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await screen.findByLabelText("Two-factor code");
  await user.type(screen.getByLabelText("Two-factor code"), "000000");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  // The mapped text replaces the server's wording.
  expect(await screen.findByText("That code is not correct.")).toBeTruthy();
  expect(screen.queryByText("The TOTP or recovery code is wrong or was used before.")).toBeNull();
  expect(screen.getByLabelText("Two-factor code")).toBeTruthy();
  });

it("totp_replayed shows the wait message", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError({ title: "Unauthorized", status: 401, detail: "Send a code.", code: "totp_required" });
      }
    throw new ApiError({ title: "Unauthorized", status: 401, detail: "The TOTP code was already used in its 30 s window.", code: "totp_replayed" });
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await screen.findByLabelText("Two-factor code");
  await user.type(screen.getByLabelText("Two-factor code"), "123456");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByText("This code was just used. Wait for the next code.")).toBeTruthy();
  });

it("an unknown code refusal falls back to the neutral text", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError({ title: "Unauthorized", status: 401, detail: "Send a code.", code: "totp_required" });
      }
    // G1 fallback: a server that has not landed `totp_replayed` yet
    // answers some other problem; the field stays neutral.
    throw new ApiError({ title: "Unauthorized", status: 401, detail: "The second factor was refused.", code: "second_factor_refused" });
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await screen.findByLabelText("Two-factor code");
  await user.type(screen.getByLabelText("Two-factor code"), "123456");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  expect(await screen.findByText("That code was not accepted. If you just used it, wait for the next code.")).toBeTruthy();
  });

it("totp step offers a different account and drops the password", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async (_username: string, _password: string, totp?: string) =>
    {
    if (totp === undefined)
      {
      throw new ApiError(
        {
        title: "Unauthorized",
        status: 401,
        detail: "The account has TOTP enabled; send a code.",
        code: "totp_required",
        });
      }
    });
  render(<SignIn onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Username"), "admin");
  await user.type(screen.getByLabelText("Password"), "secret");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
  await screen.findByLabelText("Two-factor code");
  // Review U6: numeric keypad hint while the authenticator code is expected.
  expect(screen.getByLabelText("Two-factor code").getAttribute("inputmode")).toBe("numeric");
  await user.click(screen.getByRole("button", { name: "Use a recovery code" }));
  expect(screen.getByLabelText("Two-factor code").getAttribute("inputmode")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Use a different account" }));
  expect(screen.queryByLabelText("Two-factor code")).toBeNull();
  expect((screen.getByLabelText("Password") as HTMLInputElement).value).toBe("");
  // The username stays so a typo can be fixed in place.
  expect((screen.getByLabelText("Username") as HTMLInputElement).value).toBe("admin");
  });

it("shows the register and reset links when the server offers them", async () =>
  {
  const user = userEvent.setup();
  const go = vi.fn();
  render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ registration: true, passwordReset: true, emailVerification: true, passkeys: false, oidc: [], mail: true }} go={go} />);
  await user.click(screen.getByRole("link", { name: "Create account" }));
  expect(go).toHaveBeenCalledWith({ name: "register" });
  await user.click(screen.getByRole("link", { name: "Forgot password?" }));
  expect(go).toHaveBeenCalledWith({ name: "reset" });
  });

it("passkey sign in visible only when enabled", async () =>
  {
  const onPasskey = vi.fn(async () => undefined);
  const { rerender } = render(
    <SignIn onSubmit={vi.fn(async () => undefined)} auth={{ registration: false, passwordReset: false, emailVerification: false, passkeys: false, oidc: [], mail: false }} onPasskey={onPasskey} />);
  await screen.findByRole("button", { name: "Sign in" });
  expect(screen.queryByRole("button", { name: "Use a passkey" })).toBeNull();
  rerender(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ registration: false, passwordReset: false, emailVerification: false, passkeys: true, oidc: [], mail: false }} onPasskey={onPasskey} />);
  expect(screen.getByRole("button", { name: "Use a passkey" })).toBeTruthy();
  // Unknown flags never show it.
  rerender(<SignIn onSubmit={vi.fn(async () => undefined)} auth={null} onPasskey={onPasskey} />);
  expect(screen.queryByRole("button", { name: "Use a passkey" })).toBeNull();
  });

it("passkey cancelled shows friendly error", async () =>
  {
  const user = userEvent.setup();
  const onPasskey = vi.fn(async () =>
    {
    throw new DOMException("The operation either timed out or was not allowed.", "NotAllowedError");
    });
  render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ registration: false, passwordReset: false, emailVerification: false, passkeys: true, oidc: [], mail: false }} onPasskey={onPasskey} />);
  await user.click(screen.getByRole("button", { name: "Use a passkey" }));
  expect(await screen.findByText("The passkey request was cancelled, or no passkey is available for this site.")).toBeTruthy();
  // The page stays usable: the password form is still there.
  expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
  expect(onPasskey).toHaveBeenCalledOnce();
  });

// --- OIDC (SPEC §9.2, round w4) ----------------------------------------------

const OFF_FLAGS = { registration: false, passwordReset: false, emailVerification: false, passkeys: false, mail: false };

it("oidc buttons appear per provider and only when enabled", async () =>
  {
  const { rerender } = render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ ...OFF_FLAGS, oidc: [] }} />);
  await screen.findByRole("button", { name: "Sign in" });
  // An empty provider list (OIDC off) shows nothing.
  expect(screen.queryByRole("link", { name: /Continue with/ })).toBeNull();
  rerender(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ ...OFF_FLAGS, oidc: ["google", "github"] }} />);
  expect(screen.getByRole("link", { name: "Continue with google" })).toBeTruthy();
  expect(screen.getByRole("link", { name: "Continue with github" })).toBeTruthy();
  // Unknown flags never show them.
  rerender(<SignIn onSubmit={vi.fn(async () => undefined)} auth={null} />);
  expect(screen.queryByRole("link", { name: /Continue with/ })).toBeNull();
  });

it("oidc button is a real navigation with return_to", async () =>
  {
  window.history.replaceState(null, "", "/sign-in");
  try
    {
    render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ ...OFF_FLAGS, oidc: ["google"] }} />);
    const link = await screen.findByRole("link", { name: "Continue with google" });
    // A plain anchor to auth.oidc.start: a real browser navigation, never a
    // fetch-then-redirect. Review U2: the sign-in route itself falls back to
    // `/`, so a successful sign-in never loops back here.
    expect((link as HTMLAnchorElement).tagName).toBe("A");
    expect(link.getAttribute("href")).toBe("/api/v2/auth/oidc/google?return_to=%2F");
    }
  finally
    {
    window.history.replaceState(null, "", "/");
    }
  });

it("oidc error state shows on the sign-in page", async () =>
  {
  window.history.replaceState(null, "", "/sign-in?oidc_error=1");
  try
    {
    render(<SignIn onSubmit={vi.fn(async () => undefined)} auth={{ ...OFF_FLAGS, oidc: [] }} />);
    expect(await screen.findByText("The OIDC sign-in failed. Please try again, or sign in with your password.")).toBeTruthy();
    // The page stays usable: the password form is still there.
    expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
    }
  finally
    {
    window.history.replaceState(null, "", "/");
    }
  });
