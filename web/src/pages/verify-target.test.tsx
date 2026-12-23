// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the notification-target confirmation page: the token posted once,
// the confirmed and invalid-link states, and the token stripped from the
// URL.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { VerifyTarget } from "./verify-target";

afterEach(() =>
  {
  cleanup();
  window.history.pushState(null, "", "/");
  });

it("verify target posts the token once and shows confirmed", async () =>
  {
  window.history.pushState(null, "", "/verify-target?token=w10-token");
  const onSubmit = vi.fn(async () => undefined);
  render(<VerifyTarget onSubmit={onSubmit} />);
  expect(await screen.findByText("Email confirmed. Notifications will now be sent to this address.")).toBeTruthy();
  expect(onSubmit).toHaveBeenCalledTimes(1);
  expect(onSubmit).toHaveBeenCalledWith("w10-token");
  expect(screen.getByRole("link", { name: "Sign in" })).toBeTruthy();
  });

it("verify target shows the invalid link text", async () =>
  {
  window.history.pushState(null, "", "/verify-target?token=w10-token");
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Bad Request",
      status: 400,
      detail: "The link token is not valid.",
      code: "link_token_invalid",
      });
    });
  render(<VerifyTarget onSubmit={onSubmit} />);
  expect(await screen.findByText("This link is not valid or has expired. Ask the vehicle owner to resend it.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Sign in" })).toBeTruthy();
  });

it("verify target strips the token from the url once read", async () =>
  {
  window.history.pushState(null, "", "/verify-target?token=w10-token");
  render(<VerifyTarget onSubmit={vi.fn(async () => undefined)} />);
  await screen.findByText("Email confirmed. Notifications will now be sent to this address.");
  await vi.waitFor(() =>
    {
    expect(location.pathname).toBe("/verify-target");
    expect(location.search).toBe("");
    });
  });
