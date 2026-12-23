// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the reset-confirm page: success routing with a toast, the signed-in
// variant, the missing-token and spent-link states, server field errors,
// and the token stripped from the URL.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { ResetConfirm } from "./reset-confirm";

const toasted = vi.hoisted(() => ({ success: vi.fn() }));
vi.mock("sonner", () => ({ toast: toasted }));

afterEach(() =>
  {
  cleanup();
  window.history.pushState(null, "", "/");
  });

it("reset confirm routes to sign-in on success", async () =>
  {
  const user = userEvent.setup();
  window.history.pushState(null, "", "/reset/confirm?token=w1-token");
  const go = vi.fn();
  const onSubmit = vi.fn(async () => undefined);
  render(<ResetConfirm onSubmit={onSubmit} go={go} />);
  await user.type(screen.getByLabelText("New password"), "correct-horse-battery");
  await user.type(screen.getByLabelText("Confirm password"), "correct-horse-battery");
  await user.click(screen.getByRole("button", { name: "Save" }));
  await vi.waitFor(() =>
    {
    expect(go).toHaveBeenCalledWith({ name: "sign-in" });
    expect(toasted.success).toHaveBeenCalled();
    });
  expect(onSubmit).toHaveBeenCalledWith("w1-token", "correct-horse-battery");
  });

it("reset confirm shows a missing token state", async () =>
  {
  render(<ResetConfirm onSubmit={vi.fn(async () => undefined)} go={vi.fn()} />);
  expect(await screen.findByText("This page needs the link from your password reset email.")).toBeTruthy();
  });

it("reset confirm routes to the account page when signed in", async () =>
  {
  const user = userEvent.setup();
  window.history.pushState(null, "", "/reset/confirm?token=w1-token");
  const go = vi.fn();
  const onSubmit = vi.fn(async () => undefined);
  render(<ResetConfirm onSubmit={onSubmit} go={go} signedIn />);
  await user.type(screen.getByLabelText("New password"), "correct-horse-battery");
  await user.type(screen.getByLabelText("Confirm password"), "correct-horse-battery");
  await user.click(screen.getByRole("button", { name: "Save" }));
  await vi.waitFor(() =>
    {
    expect(go).toHaveBeenCalledWith({ name: "account", tab: "profile" });
    expect(go).not.toHaveBeenCalledWith({ name: "sign-in" });
    });
  });

it("reset confirm shows server field errors and offers a new link on validation", async () =>
  {
  const user = userEvent.setup();
  window.history.pushState(null, "", "/reset/confirm?token=w1-token");
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Bad Request",
      status: 400,
      detail: "One or more fields are not valid.",
      code: "validation",
      errors: [{ pointer: "/password", detail: "The password must not be the same as the username." }],
      });
    });
  render(<ResetConfirm onSubmit={onSubmit} go={vi.fn()} />);
  await user.type(screen.getByLabelText("New password"), "longusername1");
  await user.type(screen.getByLabelText("Confirm password"), "longusername1");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("The password must not be the same as the username.")).toBeTruthy();
  expect(screen.getByText("This link may have been spent by the failed attempt.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Request a new link" })).toBeTruthy();
  });

it("reset confirm strips the token from the url once read", async () =>
  {
  window.history.pushState(null, "", "/reset/confirm?token=w1-token");
  render(<ResetConfirm onSubmit={vi.fn(async () => undefined)} go={vi.fn()} />);
  await screen.findByRole("button", { name: "Save" });
  await vi.waitFor(() =>
    {
    expect(location.pathname).toBe("/reset/confirm");
    expect(location.search).toBe("");
    });
  });

it("a mismatched confirmation blocks the save", async () =>
  {
  window.history.pushState(null, "", "/reset/confirm?token=w1-token");
  const user = userEvent.setup();
  render(<ResetConfirm onSubmit={vi.fn(async () => undefined)} go={vi.fn()} />);
  await user.type(screen.getByLabelText("New password"), "correct-horse-battery");
  await user.type(screen.getByLabelText("Confirm password"), "correct-horse-batterx");
  expect(screen.getByText("The passwords do not match.")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  });
