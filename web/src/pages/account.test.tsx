// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the account page: the profile facts from me.get,
// the email-change flow (current-password gate, pending state, error
// mapping), the password form's TOTP handling, and the danger zone's
// account deletion with its typed-username guard and re-auth prompt.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { Account } from "./account";

const rest = vi.hoisted(() => vi.fn());
const endSession = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// The account page reads the session context for the server flags its
// tabs need (passkeys on/off, admin, endSession); the tests stand in a
// signed-in member account.
vi.mock("../session", async () =>
  {
  const actual = await vi.importActual<typeof import("../session")>("../session");
  return {
    ...actual,
    useSession: () =>
      ({
      account: { username: "demo", admin: false, mustChange: false, totp: false },
      auth: { registration: false, passwordReset: false, emailVerification: true, passkeys: false, oidc: [], mail: false },
      endSession,
      }) as unknown as ReturnType<typeof actual.useSession>,
    };
  });

// The exact shape of me.get (the contract's User schema; handle.rs
// user_json is its source). The pending email change is deliberately not
// part of it, so every answer keeps showing the current address.
const USER = {
  username: "demo",
  email: "old@example.test" as string | null,
  email_verified: true,
  admin: false,
  disabled: false,
  must_change_password: false,
  has_password: true,
  totp_enabled: false,
  created_at: "2026-12-01T10:00:00Z",
  last_login_at: null,
};

let userRow: typeof USER = USER;

// Stands in the mocked `rest` for the account API's four endpoints; each
// optional handler replaces that endpoint's default success answer.
function mockServer(patchHandler?: (body: unknown) => Promise<unknown>, deleteHandler?: () => Promise<unknown>, reauthHandler?: (body: unknown) => Promise<unknown>, passwordHandler?: (body: unknown) => Promise<unknown>)
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve(userRow);
      }
    if (method === "PATCH" && path === "/api/v2/me")
      {
      return patchHandler ? patchHandler(body) : Promise.resolve(userRow);
      }
    if (method === "PUT" && path === "/api/v2/me/password")
      {
      return passwordHandler ? passwordHandler(body) : Promise.resolve(null);
      }
    if (method === "DELETE" && path === "/api/v2/me")
      {
      return deleteHandler ? deleteHandler() : Promise.resolve(null);
      }
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return reauthHandler ? reauthHandler(body) : Promise.resolve({ auth_time: "2026-12-16T02:45:00Z" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

beforeEach(() =>
  {
  userRow = USER;
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  sessionStorage.clear();
  });

// Both the email card and the password card can carry a "Current password"
// field, so every query is scoped to its section.
function section(container: HTMLElement, name: string): HTMLElement
  {
  const node = container.querySelector(`[data-section="${name}"]`);
  if (!node)
    {
    throw new Error(`missing section ${name}`);
    }
  return node as HTMLElement;
  }

// Renders the page and returns the email card's form fields.
async function openEmailForm()
  {
  const { container } = render(<Account />);
  await screen.findByText("What this account carries.");
  const email = within(section(container, "email"));
  return {
    email,
    newAddress: email.getByLabelText("New email address"),
    password: email.getByLabelText("Current password"),
    };
  }

it("the current address is a facts row above the form", async () =>
  {
  mockServer();
  const { container } = render(<Account />);
  await screen.findByText("What this account carries.");
  const email = section(container, "email");
  const table = email.querySelector("[data-fact-table]") as HTMLElement;
  expect(table.textContent).toContain("Current address");
  expect(table.textContent).toContain("old@example.test");
  expect(email.textContent).not.toContain("Current address:");
  });

it("email change requires current password client-side", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { newAddress, password } = await openEmailForm();
  await user.type(newAddress, "new@example.test");
  // The field stays empty on purpose: without it the server answers 403
  // anyway, so the form asks first and sends nothing.
  await user.click(screen.getByRole("button", { name: "Change email address" }));
  expect(await screen.findByText("Enter your current password.")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "PATCH")).toHaveLength(0);
  expect(password).toBeTruthy();
  });

it("email change success shows the confirm-your-new-address state", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { newAddress, password } = await openEmailForm();
  await user.type(newAddress, "new@example.test");
  await user.type(password, "correct horse battery");
  await user.click(screen.getByRole("button", { name: "Change email address" }));
  // The optimistic state: the confirmation mail went out; the pending
  // change is invisible in me.get, which still answers the old address.
  expect(await screen.findByText("Check your new address to confirm.")).toBeTruthy();
  expect(screen.getByText(/on its way to new@example.test/)).toBeTruthy();
  const patch = rest.mock.calls.find((call) => call[0] === "PATCH");
  expect(patch?.[1]).toBe("/api/v2/me");
  expect(patch?.[2]).toEqual({ email: "new@example.test", current_password: "correct horse battery" });
  // The pending state replaces the email card's form; the facts list has
  // no email row to fall back on (round ui6, item 8).
  expect(screen.queryByText(/Verified/)).toBeNull();
  });

// Review 4, F6: the guidance replaces the server's refusal (which names an
// operation id) with plain words pointing at the sign-in page's reset link.
// The old "Set a password" button is gone: there is no form to point at.
it("email change guidance uses plain words", async () =>
  {
  const user = userEvent.setup();
  userRow = { ...USER, has_password: false };
  mockServer(async () =>
    {
    // The server's real 403 for a passwordless account (handle.rs): it
    // names auth.passwordReset. The UI must never surface that sentence.
    throw new ApiError({ title: "Forbidden", status: 403, detail: "The account has no password. Set one with auth.passwordReset, which proves control of the mailbox, or ask an admin to set one.", code: "forbidden" });
    });
  const { newAddress, password } = await openEmailForm();
  await user.type(newAddress, "new@example.test");
  await user.type(password, "anything");
  await user.click(screen.getByRole("button", { name: "Change email address" }));
  const guidance = await screen.findByText(/does not have a password, so the email address cannot be changed yet/);
  expect(guidance.textContent).toContain("Forgot password?");
  expect(guidance.textContent).toContain("sign-in page");
  // Plain words only: no operation id, no "set a password first" path.
  expect(guidance.textContent).not.toMatch(/\b(?:auth|me|server|api|vehicle|subscription|session)\.[a-zA-Z]/);
  expect(screen.queryByText(/auth\.passwordReset/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Set a password" })).toBeNull();
  });

// Round w7f (review 3, U4): the server's 401 text talks about a username
// the form does not have; the form maps it to copy about the field that
// actually failed.
it("email change wrong password shows field copy", async () =>
  {
  const user = userEvent.setup();
  mockServer(async () =>
    {
    throw new ApiError({ title: "Unauthorized", status: 401, detail: "The username or password is wrong.", code: "invalid_credentials" });
    });
  const { newAddress, password } = await openEmailForm();
  await user.type(newAddress, "new@example.test");
  await user.type(password, "wrong");
  await user.click(screen.getByRole("button", { name: "Change email address" }));
  // The field copy replaces the server's username wording inline.
  expect(await screen.findByText("The current password is wrong.")).toBeTruthy();
  expect(screen.queryByText("The username or password is wrong.")).toBeNull();
  // Still editable, still on the form.
  expect(screen.getByLabelText("New email address")).toBeTruthy();
  expect(password).toBeTruthy();
  });

it("an email_taken conflict stays inline", async () =>
  {
  const user = userEvent.setup();
  mockServer(async () =>
    {
    throw new ApiError({ title: "Conflict", status: 409, detail: "That email address is already registered.", code: "email_taken" });
    });
  const { newAddress, password } = await openEmailForm();
  await user.type(newAddress, "taken@example.test");
  await user.type(password, "correct horse battery");
  await user.click(screen.getByRole("button", { name: "Change email address" }));
  expect(await screen.findByText("That email address is already registered.")).toBeTruthy();
  });

// Review 4, F6: a passwordless account (me.get has_password false) is never
// offered the set-password form; the card says in plain words where a new
// password comes from.
async function openPasswordTab()
  {
  render(<Account />);
  await screen.findByText("What this account carries.");
  await userEvent.click(screen.getByRole("tab", { name: "Password" }));
  return within(section(document.body as HTMLElement, "password"));
  }

it("passwordless account hides the set-password form", async () =>
  {
  userRow = { ...USER, has_password: false };
  mockServer();
  const pw = await openPasswordTab();
  // No fields, no button: nothing to submit, nothing sent.
  expect(pw.queryByLabelText("Current password")).toBeNull();
  expect(pw.queryByLabelText("New password")).toBeNull();
  expect(pw.queryByLabelText("Confirm new password")).toBeNull();
  expect(pw.queryByRole("button", { name: "Set password" })).toBeNull();
  expect(pw.queryByRole("button", { name: "Change password" })).toBeNull();
  expect(rest.mock.calls.filter((call) => call[0] === "PUT")).toHaveLength(0);
  });

it("passwordless guidance points at forgot-password", async () =>
  {
  userRow = { ...USER, has_password: false };
  mockServer();
  const pw = await openPasswordTab();
  const description = pw.getByText(/This account has no password/);
  // The sign-in page's "Forgot password?" link is named and the mailbox
  // confirmation stated — in plain words, with no operation id.
  expect(description.textContent).toContain("Forgot password?");
  expect(description.textContent).toContain("sign-in page");
  expect(description.textContent).toMatch(/mailbox/);
  expect(description.textContent).not.toMatch(/\b(?:auth|me|server|api|vehicle|subscription|session)\.[a-zA-Z]/);
  });

// The reset link needs a mailbox; an account without one cannot use it.
it("a passwordless account without an email is pointed at an administrator", async () =>
  {
  userRow = { ...USER, has_password: false, email: null };
  mockServer();
  const pw = await openPasswordTab();
  expect(pw.getByText(/ask an administrator to set a password/)).toBeTruthy();
  });

// The Password tab is the page's own tab state (the router keeps the four
// /account paths), so its tab click does not leave the account route.
it("the password form has its own tab in the route's order", async () =>
  {
  const go = vi.fn();
  mockServer();
  render(<Account go={go} />);
  await screen.findByText("What this account carries.");
  // The profile facts list has no email row; the email card shows the
  // address once (round ui6, item 8).
  const facts = document.querySelector("[data-fact-table]") as HTMLElement;
  expect(facts.textContent).not.toContain("Email");
  expect(document.querySelectorAll("[data-account-email]")).toHaveLength(1);
  expect((document.querySelector("[data-account-email]") as HTMLElement).textContent).toBe("old@example.test");
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Profile", "Password", "Security", "API keys", "Sessions"]);
  await userEvent.click(screen.getByRole("tab", { name: "Password" }));
  expect(go).toHaveBeenCalledWith({ name: "account", tab: "profile" });
  expect(within(section(document.body as HTMLElement, "password")).getByLabelText("New password")).toBeTruthy();
  });

// Review 4, F6: a grep-style assertion over the rendered strings of the
// three cards (details, email, password), for both account kinds: no
// operation id may reach user-facing copy.
it("no operation ids in user-facing copy", async () =>
  {
  const operationId = /\b(?:auth|me|server|api|vehicle|vehicles|subscription|session)\.[A-Za-z][A-Za-z0-9.]*/;
  for (const row of [USER, { ...USER, has_password: false }])
    {
    userRow = row;
    const { container, unmount } = render(<Account />);
    await screen.findByText("What this account carries.");
    const text = container.textContent ?? "";
    const match = text.match(operationId);
    expect(match, `operation id in the rendered copy (has_password=${row.has_password}): ${match?.[0]}`).toBeNull();
    expect(text).not.toContain("me.password.set");
    expect(text).not.toContain("auth.passwordReset");
    unmount();
    cleanup();
    }
  });

it("the details card shows what me.get returns and nothing invented", async () =>
  {
  mockServer();
  render(<Account />);
  // The username shows in the details card, and now also in the danger
  // zone's confirm line, so the query takes all matches.
  expect((await screen.findAllByText("demo")).length).toBeGreaterThan(0);
  expect(screen.getByText("Set")).toBeTruthy();
  expect(screen.getByText("Off")).toBeTruthy();
  expect(screen.getByText("Member")).toBeTruthy();
  expect(screen.getByText("Not recorded yet")).toBeTruthy();
  // Review 4, F13: no developer narration about the sessions gap — the
  // card states what me.get returns, and the old sentence is gone.
  expect(screen.queryByText(/not part of the account API yet/)).toBeNull();
  expect(screen.queryByText(/Per-session details/)).toBeNull();
  });

// SPEC §9.1 "Removing an account": the danger zone. The username typed by
// hand is the guard; the call itself goes through the re-auth wrapper.
const REAUTH_REQUIRED = new ApiError({ title: "Forbidden", status: 403, detail: "The last credential check is older than 10 minutes.", code: "reauth_required" });

function dangerSection(container: HTMLElement): HTMLElement
  {
  const node = container.querySelector('[data-section="danger"]');
  if (!node)
    {
    throw new Error("missing danger section");
    }
  return node as HTMLElement;
  }

// Renders the page and returns the danger-zone section's input and button.
async function openDanger(onDeleted?: () => void)
  {
  const { container } = render(<Account onDeleted={onDeleted} />);
  await screen.findByText("What this account carries.");
  const danger = within(dangerSection(container));
  const input = danger.getByLabelText("Username");
  const button = danger.getByRole("button", { name: "Delete my account" }) as HTMLButtonElement;
  return { container, danger, input, button };
  }

it("the delete button stays disabled until the username matches", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { input, button } = await openDanger();
  expect(button.disabled).toBe(true);
  await user.type(input, "dem");
  expect(button.disabled).toBe(true);
  await user.type(input, "o");
  expect(button.disabled).toBe(false);
  // Nothing was sent: the guard is the typed username alone.
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  });

it("delete success navigates with the notice and no re-auth prompt", async () =>
  {
  const user = userEvent.setup();
  const deleted = vi.fn();
  mockServer(undefined, () => Promise.resolve(null));
  const { container, danger, input, button } = await openDanger(deleted);
  await user.type(input, "demo");
  await user.click(button);
  await vi.waitFor(() => expect(deleted).toHaveBeenCalledTimes(1));
  expect(sessionStorage.getItem("ovms-notice")).toBe("Your account was deleted.");
  // The credential check was still recent, so no prompt and no reauth.
  expect(container.querySelector("[data-reauth-modal]")).toBeNull();
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/auth/reauth")).toBe(false);
  expect(danger.queryByRole("button", { name: "Delete my account" })).toBeTruthy();
  });

it("delete asks to re-authenticate, then succeeds", async () =>
  {
  const user = userEvent.setup();
  const deleted = vi.fn();
  const deleting = vi.fn()
    .mockRejectedValueOnce(REAUTH_REQUIRED)
    .mockResolvedValueOnce(null);
  mockServer(undefined, deleting);
  const { input, button } = await openDanger(deleted);
  await user.type(input, "demo");
  await user.click(button);
  // The prompt opens; the password re-authenticates and the delete retries.
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  await user.type(screen.getByLabelText("Password"), "correct horse battery");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  await vi.waitFor(() => expect(deleted).toHaveBeenCalledTimes(1));
  expect(deleting).toHaveBeenCalledTimes(2);
  const reauth = rest.mock.calls.find((call) => call[0] === "POST" && call[1] === "/api/v2/auth/reauth");
  expect(reauth?.[2]).toEqual({ password: "correct horse battery" });
  expect(sessionStorage.getItem("ovms-notice")).toBe("Your account was deleted.");
  });

it("last_admin keeps the account and says so", async () =>
  {
  const user = userEvent.setup();
  const deleted = vi.fn();
  mockServer(undefined, () =>
    {
    throw new ApiError({ title: "Conflict", status: 409, detail: "The last enabled admin cannot be removed.", code: "last_admin" });
    });
  const { danger, input, button } = await openDanger(deleted);
  await user.type(input, "demo");
  await user.click(button);
  expect(await screen.findByText("You are the last admin. Make another user an admin first.")).toBeTruthy();
  expect(deleted).not.toHaveBeenCalled();
  expect(danger.queryByText(/Make another user an admin first/)).toBeTruthy();
  });

// --- Round B9: the totp code beside the inline current_password ---------------

// SPEC §9.2 (contract commit 1ada037): me.password.set and an email change
// through me.update need a valid totp code beside the inline
// current_password when the account has TOTP, else 401 totp_required; the
// inline check counts against the login throttle (429).
const TOTP_USER = { ...USER, totp_enabled: true };

// Switches to the Password tab for the given me.get row and returns the
// password section's queries.
async function openPasswordForm(row: typeof USER)
  {
  userRow = row;
  render(<Account />);
  await screen.findByText("What this account carries.");
  await userEvent.click(screen.getByRole("tab", { name: "Password" }));
  return within(section(document.body as HTMLElement, "password"));
  }

it("password change sends totp for a TOTP account", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const pw = await openPasswordForm(TOTP_USER);
  expect(pw.getByLabelText("Authenticator code")).toBeTruthy();
  await user.type(pw.getByLabelText("Current password"), "old-secret-pass");
  await user.type(pw.getByLabelText("New password"), "a fresh long password");
  await user.type(pw.getByLabelText("Confirm password"), "a fresh long password");
  await user.type(pw.getByLabelText("Authenticator code"), "123456");
  await user.click(pw.getByRole("button", { name: "Change password" }));
  const put = await vi.waitFor(() =>
    {
    const call = rest.mock.calls.find((call) => call[0] === "PUT" && call[1] === "/api/v2/me/password");
    if (!call)
      {
      throw new Error("no me.password.set call yet");
      }
    return call;
    });
  expect(put[2]).toEqual({ current_password: "old-secret-pass", new_password: "a fresh long password", totp: "123456" });
  });

it("no totp field for an account without TOTP", async () =>
  {
  const user = userEvent.setup();
  userRow = USER;
  mockServer();
  const pw = await openPasswordForm(USER);
  expect(pw.queryByLabelText("Authenticator code")).toBeNull();
  // Without TOTP the change goes out with the password alone.
  await user.type(pw.getByLabelText("Current password"), "old-secret-pass");
  await user.type(pw.getByLabelText("New password"), "a fresh long password");
  await user.type(pw.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(pw.getByRole("button", { name: "Change password" }));
  const put = await vi.waitFor(() =>
    {
    const call = rest.mock.calls.find((call) => call[0] === "PUT" && call[1] === "/api/v2/me/password");
    if (!call)
      {
      throw new Error("no me.password.set call yet");
      }
    return call;
    });
  expect(put[2]).toEqual({ current_password: "old-secret-pass", new_password: "a fresh long password" });
  });

it("email change sends totp for a TOTP account", async () =>
  {
  const user = userEvent.setup();
  userRow = TOTP_USER;
  mockServer();
  const { container } = render(<Account />);
  await screen.findByText("What this account carries.");
  const email = within(section(container, "email"));
  expect(email.getByLabelText("Authenticator code")).toBeTruthy();
  await user.type(email.getByLabelText("New email address"), "new@example.test");
  await user.type(email.getByLabelText("Current password"), "correct horse battery");
  // A recovery code goes in the same field, like sign-in's.
  await user.click(email.getByRole("button", { name: "Use a recovery code" }));
  expect(email.getByText("Enter one of your recovery codes.")).toBeTruthy();
  await user.type(email.getByLabelText("Authenticator code"), "a1b2-c3d4");
  await user.click(email.getByRole("button", { name: "Change email address" }));
  const patch = await vi.waitFor(() =>
    {
    const call = rest.mock.calls.find((call) => call[0] === "PATCH" && call[1] === "/api/v2/me");
    if (!call)
      {
      throw new Error("no me.update call yet");
      }
    return call;
    });
  expect(patch[2]).toEqual({ email: "new@example.test", current_password: "correct horse battery", totp: "a1b2-c3d4" });
  });

it("totp_required answer shows the code field and keeps the passwords", async () =>
  {
  const user = userEvent.setup();
  // me.get said no TOTP (a stale status), but the server disagrees.
  userRow = USER;
  mockServer(undefined, undefined, undefined, () =>
    {
    throw new ApiError({ title: "Unauthorized", status: 401, detail: "The account has TOTP enabled; send a code.", code: "totp_required" });
    });
  const pw = await openPasswordForm(USER);
  expect(pw.queryByLabelText("Authenticator code")).toBeNull();
  await user.type(pw.getByLabelText("Current password"), "old-secret-pass");
  await user.type(pw.getByLabelText("New password"), "a fresh long password");
  await user.type(pw.getByLabelText("Confirm password"), "a fresh long password");
  await user.click(pw.getByRole("button", { name: "Change password" }));
  expect(await screen.findByText("Enter the code from your authenticator app.")).toBeTruthy();
  // The field opened on the server's answer, and nothing typed was lost.
  expect(pw.getByLabelText("Authenticator code")).toBeTruthy();
  expect((pw.getByLabelText("Current password") as HTMLInputElement).value).toBe("old-secret-pass");
  expect((pw.getByLabelText("New password") as HTMLInputElement).value).toBe("a fresh long password");
  expect((pw.getByLabelText("Confirm password") as HTMLInputElement).value).toBe("a fresh long password");
  });

it("429 on password change shows the wait message", async () =>
  {
  const user = userEvent.setup();
  userRow = TOTP_USER;
  mockServer(undefined, undefined, undefined, () =>
    {
    throw new ApiError({ title: "Too Many Requests", status: 429, detail: "Too many attempts; retry later.", code: "rate_limited" });
    });
  const pw = await openPasswordForm(TOTP_USER);
  await user.type(pw.getByLabelText("Current password"), "old-secret-pass");
  await user.type(pw.getByLabelText("New password"), "a fresh long password");
  await user.type(pw.getByLabelText("Confirm password"), "a fresh long password");
  await user.type(pw.getByLabelText("Authenticator code"), "123456");
  await user.click(pw.getByRole("button", { name: "Change password" }));
  expect(await screen.findByText("Too many tries. Wait a minute and try again.")).toBeTruthy();
  // The form stays, with the typed values.
  expect((pw.getByLabelText("Current password") as HTMLInputElement).value).toBe("old-secret-pass");
  expect(pw.getByRole("button", { name: "Change password" })).toBeTruthy();
  });

it("a mismatched confirmation blocks the change", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const pw = await openPasswordForm(USER);
  await user.type(pw.getByLabelText("New password"), "a fresh long password");
  await user.type(pw.getByLabelText("Confirm password"), "a fresh long passworx");
  expect(pw.getByText("The passwords do not match.")).toBeTruthy();
  expect((pw.getByRole("button", { name: "Change password" }) as HTMLButtonElement).disabled).toBe(true);
  });

it("every account route renders the one page, with the route's tab selected", async () =>
  {
  mockServer();
  const go = vi.fn();
  const { container } = render(<Account tab="security" go={go} />);
  // The page frame, not the old standalone card.
  expect(screen.getByRole("heading", { name: "My Account" })).toBeTruthy();
  const crumbs = screen.getByRole("navigation", { name: "Breadcrumb" });
  expect(crumbs.textContent).toContain("Account");
  expect(crumbs.textContent).toContain("Security");
  expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Profile", "Password", "Security", "API keys", "Sessions"]);
  expect(screen.getByRole("tab", { name: "Security" }).getAttribute("aria-selected")).toBe("true");
  // The security tab is three top-level cards, and the API keys live on their own tab.
  expect(await screen.findByText("Two-factor authentication")).toBeTruthy();
  expect(screen.getByText("Passkeys")).toBeTruthy();
  expect(screen.getByText("Linked identities")).toBeTruthy();
  // The API keys are their own tab, not a card inside the security tab.
  expect(screen.queryByText("No API keys yet.")).toBeNull();
  expect(container.querySelector("[data-card-grid]")).toBeTruthy();
  // Choosing a tab follows the route.
  await userEvent.click(screen.getByRole("tab", { name: "Sessions" }));
  expect(go).toHaveBeenCalledWith({ name: "account", tab: "sessions" });
  });