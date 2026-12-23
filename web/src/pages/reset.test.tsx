// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the reset-request page: the same response for any email (no account
// enumeration) and the closed / unknown passwordReset flag states.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ResetRequest } from "./reset";

afterEach(() => cleanup());

it("reset request same response for any email", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => undefined);
  render(<ResetRequest onSubmit={onSubmit} />);
  await user.type(screen.getByLabelText("Email or username"), "known@example.org");
  await user.click(screen.getByRole("button", { name: "Send reset link" }));
  const first = await screen.findByText("If an account exists for that email, a reset link is on its way.");
  cleanup();
  const user2 = userEvent.setup();
  render(<ResetRequest onSubmit={onSubmit} />);
  await user2.type(screen.getByLabelText("Email or username"), "unknown@example.org");
  await user2.click(screen.getByRole("button", { name: "Send reset link" }));
  const second = await screen.findByText("If an account exists for that email, a reset link is on its way.");
  expect(second.textContent).toBe(first.textContent);
  expect(onSubmit).toHaveBeenNthCalledWith(1, "known@example.org");
  expect(onSubmit).toHaveBeenNthCalledWith(2, "unknown@example.org");
  });

it("reset page notes when the server has reset closed", async () =>
  {
  render(<ResetRequest onSubmit={vi.fn(async () => undefined)} auth={{ registration: true, passwordReset: false, emailVerification: true, passkeys: false, oidc: [], mail: true }} />);
  expect(await screen.findByText("Password reset is not available on this server.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Send reset link" })).toBeNull();
  });

it("reset page keeps the form while the flags are unknown", async () =>
  {
  render(<ResetRequest onSubmit={vi.fn(async () => undefined)} auth={null} />);
  expect(await screen.findByRole("button", { name: "Send reset link" })).toBeTruthy();
  expect(screen.queryByText("Password reset is not available on this server.")).toBeNull();
  });
