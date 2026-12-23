// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the forced password-change card: the inline error
// from the server's field detail, the TOTP code beside the current
// password, the late totp_required opening the code field without losing
// typed values, the throttled-submit message, and the mismatched-confirm
// guard.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { PasswordChange } from "./password";

afterEach(() => cleanup());

it("api error shows field detail", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Bad Request",
      status: 400,
      detail: "The request is invalid.",
      code: "validation",
      errors: [{ pointer: "/new_password", detail: "A password has at least 10 characters." }],
      });
    });
  render(<PasswordChange onSubmit={onSubmit} onSignOut={async () => undefined} />);
  expect(screen.getByText("At least 10 characters, and not the same as the username.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Sign out" })).toBeTruthy();
  await user.type(screen.getByLabelText("Current password"), "current-password");
  await user.type(screen.getByLabelText("New password"), "short");
  await user.type(screen.getByLabelText("Confirm password"), "short");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("A password has at least 10 characters.")).toBeTruthy();
  expect(screen.queryByText("The request is invalid.")).toBeNull();
  });

// --- Round B9: the totp code beside the inline current_password --------------

it("a TOTP account sees the authenticator code field and sends it", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => undefined);
  render(<PasswordChange onSubmit={onSubmit} onSignOut={async () => undefined} totp />);
  await user.type(screen.getByLabelText("Current password"), "old-secret-pass");
  await user.type(screen.getByLabelText("Authenticator code"), "123456");
  await user.type(screen.getByLabelText("New password"), "a fresh long password");
  await user.type(screen.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(screen.getByRole("button", { name: "Save" }));
  await vi.waitFor(() => expect(onSubmit).toHaveBeenCalledWith("old-secret-pass", "a fresh long password", "123456"));
  });

it("totp_required opens the code field and keeps the passwords", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError({ title: "Unauthorized", status: 401, detail: "The account has TOTP enabled; send a code.", code: "totp_required" });
    });
  render(<PasswordChange onSubmit={onSubmit} onSignOut={async () => undefined} />);
  expect(screen.queryByLabelText("Authenticator code")).toBeNull();
  await user.type(screen.getByLabelText("Current password"), "old-secret-pass");
  await user.type(screen.getByLabelText("New password"), "a fresh long password");
  await user.type(screen.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Enter the code from your authenticator app.")).toBeTruthy();
  expect(screen.getByLabelText("Authenticator code")).toBeTruthy();
  expect((screen.getByLabelText("Current password") as HTMLInputElement).value).toBe("old-secret-pass");
  expect((screen.getByLabelText("New password") as HTMLInputElement).value).toBe("a fresh long password");
  expect((screen.getByLabelText("Confirm password") as HTMLInputElement).value).toBe("a fresh long password");
  });

it("429 shows the wait message and keeps the form", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError({ title: "Too Many Requests", status: 429, detail: "Too many attempts; retry later.", code: "rate_limited" });
    });
  render(<PasswordChange onSubmit={onSubmit} onSignOut={async () => undefined} />);
  await user.type(screen.getByLabelText("Current password"), "old-secret-pass");
  await user.type(screen.getByLabelText("New password"), "a fresh long password");
  await user.type(screen.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Too many tries. Wait a minute and try again.")).toBeTruthy();
  expect((screen.getByLabelText("Current password") as HTMLInputElement).value).toBe("old-secret-pass");
  expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();
  });

it("a mismatched confirmation blocks the save", async () =>
  {
  const user = userEvent.setup();
  render(<PasswordChange onSubmit={async () => undefined} onSignOut={async () => undefined} />);
  await user.type(screen.getByLabelText("New password"), "a fresh long password");
  await user.type(screen.getByLabelText("Confirm password"), "a fresh long passworx");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  });
