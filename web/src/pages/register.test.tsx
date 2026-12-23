// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the register page: server field errors, the check-your-email result,
// the client-side password rules, the closed-registration note, and the
// ALTCHA captcha flow (SPEC §9.1).

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { apiUrl } from "../lib/base";
import { ApiError } from "../rpc";
import { Register } from "./register";

type User = ReturnType<typeof userEvent.setup>;

// Types the username, email, password and confirm fields, using the given
// values or the defaults.
async function fillForm(user: User, fields: { username?: string; email?: string; password?: string; confirm?: string } = {})
  {
  const username = fields.username ?? "demo";
  const email = fields.email ?? "demo@example.org";
  const password = fields.password ?? "correct-horse-battery";
  const confirm = fields.confirm ?? password;
  await user.type(screen.getByLabelText("Username"), username);
  await user.type(screen.getByLabelText("Email"), email);
  await user.type(screen.getByLabelText("Password"), password);
  await user.type(screen.getByLabelText("Confirm password"), confirm);
  }

afterEach(() => cleanup());

it("register shows field errors from server", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Bad Request",
      status: 400,
      detail: "One or more fields are not valid.",
      code: "validation",
      errors: [
        { pointer: "/username", detail: "That username is already taken." },
        { pointer: "/password", detail: "The password is too common." },
        ],
      });
    });
  render(<Register onSubmit={onSubmit} />);
  await fillForm(user);
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("That username is already taken.")).toBeTruthy();
  expect(screen.getByText("The password is too common.")).toBeTruthy();
  });

it("register success shows check-your-email", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => ({ username: "demo", emailVerificationRequired: true }));
  render(<Register onSubmit={onSubmit} />);
  await fillForm(user);
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("Check your email")).toBeTruthy();
  expect(screen.getByText(/demo@example\.org/)).toBeTruthy();
  expect(onSubmit).toHaveBeenCalledWith("demo", "demo@example.org", "correct-horse-battery");
  });

it("register rejects a short password before posting", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }));
  render(<Register onSubmit={onSubmit} />);
  await fillForm(user, { password: "short", confirm: "short" });
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("The password must be at least 10 characters.")).toBeTruthy();
  expect(onSubmit).not.toHaveBeenCalled();
  });

it("register rejects a password equal to the username regardless of case", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }));
  render(<Register onSubmit={onSubmit} />);
  await fillForm(user, { username: "DemoAccount1", password: "demoaccount1", confirm: "demoaccount1" });
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("The password must not be the same as the username.")).toBeTruthy();
  expect(onSubmit).not.toHaveBeenCalled();
  });

it("register notes when the server has registration closed", async () =>
  {
  render(<Register onSubmit={vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }))} auth={{ registration: false, passwordReset: true, emailVerification: true, passkeys: false, oidc: [], mail: true }} />);
  expect(await screen.findByText("Registration is not available on this server.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Create account" })).toBeNull();
  });

// --- CAPTCHA (SPEC §9.1) ------------------------------------------------------

const OPEN_FLAGS = { registration: true, passwordReset: true, emailVerification: true, passkeys: false, oidc: [], mail: true };
// The ALTCHA v2 payload: the base64 of {challenge: {parameters, signature},
// solution: {counter, derivedKey}} (contract `RegisterRequest.captcha`).
const PAYLOAD = "eyJjaGFsbGVuZ2UiOnsicGFyYW1ldGVycyI6eyJhbGdvcml0aG0iOiJTSEEtMjU2IiwiY29zdCI6MTAwLCJleHBpcmVzQXQiOjQxMDI0NDQ4MDAsImtleUxlbmd0aCI6MzIsImtleVByZWZpeCI6IjAwIiwibm9uY2UiOiIwMDAxMDIwMzA0MDUwNjA3MDgwOTBhMGIwYzBkMGUwZiIsInNhbHQiOiJmMGUxZDJjM2I0YTU5Njg3Nzg2OTVhNGIzYzJkMWUwZiJ9LCJzaWduYXR1cmUiOiIyM2IzZjVkM2UzODhlZmM5YTFiNmU5MDE1MzU4YmUwYzJlNGZiMTE2NDZmOTAxYmRlNmI2YmU1ZTMyNDcwMTgzIn0sInNvbHV0aW9uIjp7ImNvdW50ZXIiOjEwOTksImRlcml2ZWRLZXkiOiIwMDg2NWIwMDJlOWI4MjJiZjliOGY5YWI0ZjYwZGI3ZjY5ZmU3YzVlNjRlODY4OTY0MjljY2NhMzVhYjhiOTc4In19";

// The ALTCHA custom element, or null when the widget is not mounted.
function widget(): Element | null
  {
  return document.querySelector("altcha-widget");
  }

// The widget reports the solved payload through its `verified` event. The
// checkbox it renders is `required`, so the browser's own validation keeps
// an unsolved form from posting; ticking it here mirrors a real solve.
// (In 3.9.0 the checkbox has no fixed id any more: it is the one
// `input[type=checkbox]` inside the widget.)
function solve(payload: string): void
  {
  const element = widget();
  if (!element)
    {
    throw new Error("The captcha widget is missing.");
    }
  element.dispatchEvent(new CustomEvent("verified", { detail: { payload } }));
  const checkbox = element.querySelector("input[type=checkbox]");
  if (checkbox)
    {
    (checkbox as HTMLInputElement).checked = true;
    }
  }

it("register shows captcha only when api.get says so", async () =>
  {
  // Unknown flags (an older server, or the flags still loading): no widget.
  const { rerender } = render(<Register onSubmit={vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }))} auth={null} />);
  expect(widget()).toBeNull();
  // captcha = false: no widget, either.
  rerender(<Register onSubmit={vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }))} auth={{ ...OPEN_FLAGS, captcha: false }} />);
  expect(widget()).toBeNull();
  // captcha = true: the widget asks auth.captcha for its challenge.
  rerender(<Register onSubmit={vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }))} auth={{ ...OPEN_FLAGS, captcha: true }} />);
  expect(widget()).not.toBeNull();
  // React sets well-known custom-element members as properties. The v2
  // challenge URL rides the `challenge` attribute of altcha 3.9.0
  // (`challengeurl` was the 1.x attribute).
  expect((widget() as HTMLElement & { challenge?: string }).challenge).toBe(apiUrl("/api/v2/auth/captcha"));
  // And the flag going away takes the widget with it.
  rerender(<Register onSubmit={vi.fn(async () => ({ username: "demo", emailVerificationRequired: false }))} auth={{ ...OPEN_FLAGS }} />);
  expect(widget()).toBeNull();
  });

it("register sends solved captcha payload", async () =>
  {
  const user = userEvent.setup();
  const onSubmit = vi.fn(async () => ({ username: "demo", emailVerificationRequired: true }));
  render(<Register onSubmit={onSubmit} auth={{ ...OPEN_FLAGS, captcha: true }} />);
  await fillForm(user);
  // Unsolved, the browser's own validation (the widget's required
  // checkbox) keeps the form from posting; the server would refuse it
  // with 400 captcha_invalid anyway.
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(onSubmit).not.toHaveBeenCalled();
  expect(screen.queryByText("Check your email")).toBeNull();
  // The widget solves; the payload rides in the register call as `captcha`.
  solve(PAYLOAD);
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("Check your email")).toBeTruthy();
  expect(onSubmit).toHaveBeenCalledWith("demo", "demo@example.org", "correct-horse-battery", PAYLOAD);
  });

it("register maps captcha_invalid and registration_refused", async () =>
  {
  const user = userEvent.setup();
  const refusing = vi.fn(async () =>
    {
    throw new ApiError(
      {
      title: "Bad Request",
      status: 400,
      detail: "The check was not solved.",
      code: "captcha_invalid",
      });
    });
  const { rerender } = render(<Register onSubmit={refusing} auth={{ ...OPEN_FLAGS, captcha: true }} />);
  await fillForm(user);
  solve(PAYLOAD);
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("The check did not pass. Please try again.")).toBeTruthy();
  expect(refusing).toHaveBeenCalledWith("demo", "demo@example.org", "correct-horse-battery", PAYLOAD);
  // The refused payload is dropped (the widget reset itself): a click
  // without a fresh solve does not post again.
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(refusing).toHaveBeenCalledTimes(1);
  // A StopForumSpam refusal is not a form problem: it is the address.
  rerender(<Register
    onSubmit={vi.fn(async () =>
      {
      throw new ApiError(
        {
        title: "Forbidden",
        status: 403,
        detail: "The registration was refused.",
        code: "registration_refused",
        });
      })}
    auth={{ ...OPEN_FLAGS, captcha: true }} />);
  solve(PAYLOAD);
  await user.click(screen.getByRole("button", { name: "Create account" }));
  expect(await screen.findByText("Registration is not possible from this address. Contact the site admin.")).toBeTruthy();
  });

