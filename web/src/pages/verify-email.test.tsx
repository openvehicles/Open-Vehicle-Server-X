// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the verify-email page: the token posted once, the verified / invalid
// / missing states, and the token stripped from the URL.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { VerifyEmail } from "./verify-email";

afterEach(() =>
  {
  cleanup();
  window.history.pushState(null, "", "/");
  });

it("verify email posts token and shows verified", async () =>
  {
  window.history.pushState(null, "", "/verify-email?token=w1-token");
  const onSubmit = vi.fn(async () => undefined);
  render(<VerifyEmail onSubmit={onSubmit} />);
  expect(await screen.findByText("Your email is verified. You can sign in now.")).toBeTruthy();
  expect(onSubmit).toHaveBeenCalledWith("w1-token");
  });

it("verify email shows expired state", async () =>
  {
  window.history.pushState(null, "", "/verify-email?token=w1-token");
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
  render(<VerifyEmail onSubmit={onSubmit} />);
  expect(await screen.findByText("This link is not valid. It may have expired or already been used.")).toBeTruthy();
  });

it("verify email shows a missing token state", async () =>
  {
  const onSubmit = vi.fn(async () => undefined);
  render(<VerifyEmail onSubmit={onSubmit} />);
  expect(await screen.findByText("This page needs the verification link from your email.")).toBeTruthy();
  expect(onSubmit).not.toHaveBeenCalled();
  });

it("verify email strips the token from the url once read", async () =>
  {
  window.history.pushState(null, "", "/verify-email?token=w1-token");
  render(<VerifyEmail onSubmit={vi.fn(async () => undefined)} />);
  await screen.findByText("Your email is verified. You can sign in now.");
  await vi.waitFor(() =>
    {
    expect(location.pathname).toBe("/verify-email");
    expect(location.search).toBe("");
    });
  });
