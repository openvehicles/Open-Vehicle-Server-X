// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { base64UrlEncode } from "../lib/webauthn";
import { ApiError } from "../rpc";
import { useReauth } from "./reauth";

// The reauth suite pins SPEC §9.2: the prompt on `403 reauth_required`
// with a single retry after a correct password, the wrong-password and
// forbidden answers, the no-retry-loop rule, and the passkey and
// two-factor branches of the prompt.

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

// SPEC §9.2: the server's answer when the last credential check is older
// than 10 minutes.
const REAUTH_REQUIRED = new ApiError({ title: "Forbidden", status: 403, detail: "The last credential check is older than 10 minutes.", code: "reauth_required" });

// A harness that runs one protected call through the wrapper and reports
// how it ended: `ok:<value>` or `err:<code or message>`.
function Harness({ call, signOut }: { call: () => Promise<string>; signOut?: () => Promise<void> })
  {
  const { reauth, modal } = useReauth(signOut);
  const [out, setOut] = useState("");
  return (
    <div>
      <button
        type="button"
        onClick={() =>
          void reauth(call)
            .then((value) => setOut(`ok:${value}`))
            .catch((caught: unknown) => setOut(caught instanceof ApiError ? `err:${caught.code}` : `err:${caught instanceof Error ? caught.message : "unknown"}`))
        }
      >
        Run
      </button>
      <p data-out>{out}</p>
      {modal}
    </div>
    );
  }

beforeEach(() =>
  {
  rest.mockReset();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("reauth_required opens the prompt, a correct password retries once", async () =>
  {
  const user = userEvent.setup();
  const call = vi.fn()
    .mockRejectedValueOnce(REAUTH_REQUIRED)
    .mockResolvedValueOnce("done");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-16T02:45:00Z" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  // The prompt opens with the password field.
  const dialog = await screen.findByRole("dialog", { name: "Confirm it is you" });
  expect(dialog).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The retried call answers and the modal is gone.
  expect(await screen.findByText("ok:done")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  // The original call ran once, auth.reauth once, the retry once.
  expect(call).toHaveBeenCalledTimes(2);
  const posted = rest.mock.calls.filter((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/reauth");
  expect(posted).toHaveLength(1);
  expect(posted[0][2]).toEqual({ password: "good" });
  });

it("a wrong password stays open with the error and does not retry", async () =>
  {
  const user = userEvent.setup();
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "The username or password is wrong.", code: "invalid_credentials" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  await user.type(screen.getByLabelText("Password"), "wrong");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByText("The username or password is wrong.")).toBeTruthy();
  // The prompt is still open, the original call was never retried.
  expect(screen.getByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(1);
  });

it("forbidden shows the sign-in-again text and signs out", async () =>
  {
  const user = userEvent.setup();
  const signOut = vi.fn(() => Promise.resolve());
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      // Round A5-1: an OIDC-only account has no password to re-check.
      return Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "An API key or an interactive-only operation.", code: "forbidden" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} signOut={signOut} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  await user.type(screen.getByLabelText("Password"), "whatever");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByText("Sign in again to continue.")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Sign out" }));
  expect(signOut).toHaveBeenCalledTimes(1);
  });

it("no retry loop: a second reauth_required surfaces as an error", async () =>
  {
  const user = userEvent.setup();
  // The protected call answers reauth_required every time.
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-16T02:45:00Z" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The retry's own reauth_required is the error the harness sees; the
  // prompt does not open again and auth.reauth is not called twice.
  expect(await screen.findByText("err:reauth_required")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(call).toHaveBeenCalledTimes(2);
  expect(rest.mock.calls.filter((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/reauth")).toHaveLength(1);
  });

it("a TOTP account gets a code field and re-authenticates with it", async () =>
  {
  const user = userEvent.setup();
  const call = vi.fn()
    .mockRejectedValueOnce(REAUTH_REQUIRED)
    .mockResolvedValueOnce("done");
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      if (body !== undefined && body !== null && typeof body === "object" && "totp" in body)
        {
        return Promise.resolve({ auth_time: "2026-12-16T02:45:00Z" });
        }
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "A two-factor code is required.", code: "totp_required" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The totp_required answer adds the code field; the prompt stays open.
  expect(await screen.findByText("Enter your two-factor code.")).toBeTruthy();
  await user.type(screen.getByLabelText("Two-factor code"), "123456");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByText("ok:done")).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(2);
  });

// happy-dom has no WebAuthn; stand in for navigator.credentials and
// restore it afterwards, the way the account-security tests do.
const credentialsDescriptor = Object.getOwnPropertyDescriptor(globalThis.navigator ?? {}, "credentials");

// Swap in a navigator.credentials stub; the descriptor above puts the
// real one back in afterEach.
function stubCredentials(credentials: { create?: unknown; get?: unknown }): void
  {
  Object.defineProperty(globalThis.navigator, "credentials",
    {
    configurable: true,
    value: credentials,
    });
  }

// Put the original navigator.credentials back (or drop the stub when
// there was none to begin with).
function restoreCredentials(): void
  {
  if (credentialsDescriptor)
    {
    Object.defineProperty(globalThis.navigator, "credentials", credentialsDescriptor);
    }
  else
    {
    delete (globalThis.navigator as { credentials?: unknown }).credentials;
    }
  }

// A small ArrayBuffer, for the rawId and response fields.
function bufferOf(...bytes: number[]): ArrayBuffer
  {
  return Uint8Array.from(bytes).buffer;
  }

// A `PublicKeyCredential` as `navigator.credentials.get()` would return
// it, shaped like the one the webauthn helper tests use.
function assertionCredential(): PublicKeyCredential
  {
  return {
    id: "cred_1",
    rawId: bufferOf(1, 2),
    type: "public-key",
    response:
      {
      authenticatorData: bufferOf(3, 4),
      clientDataJSON: bufferOf(5, 6),
      signature: bufferOf(7, 8),
      },
    getClientExtensionResults: () => ({}),
    } as unknown as PublicKeyCredential;
  }

// The server's answer to `auth.passkey.options` for authentication
// (PasskeyOptions in the contract).
function passkeyOptions(): unknown
  {
  return {
    challenge_id: "ch_1",
    options: { publicKey: { challenge: base64UrlEncode(bufferOf(1, 2, 3)), rpId: "localhost" } },
    };
  }

// The account answers the probe: `me.get` with `has_password` and
// `me.passkeys.list` with the registered passkeys.
function restWithAccount(hasPassword: boolean, passkeys: unknown[]): void
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ username: "demo", has_password: hasPassword });
      }
    if (method === "GET" && path === "/api/v2/me/passkeys")
      {
      return Promise.resolve({ items: passkeys, next_cursor: null });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  }

afterEach(() =>
  {
  restoreCredentials();
  });

it("reauth offers a passkey when the account has one", async () =>
  {
  const user = userEvent.setup();
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  restWithAccount(true, [{ id: "pk_1", name: "Laptop", created_at: "2026-12-01T10:00:00Z", last_used_at: null }]);
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  // The password field is still there, the passkey button next to it.
  expect(screen.getByLabelText("Password")).toBeTruthy();
  expect(await screen.findByRole("button", { name: "Use a passkey" })).toBeTruthy();
  });

it("passkey-only account sees only the passkey", async () =>
  {
  const user = userEvent.setup();
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  restWithAccount(false, [{ id: "pk_1", name: "Laptop", created_at: "2026-12-01T10:00:00Z", last_used_at: null }]);
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await screen.findByRole("dialog", { name: "Confirm it is you" });
  expect(await screen.findByRole("button", { name: "Use a passkey" })).toBeTruthy();
  expect(screen.queryByLabelText("Password")).toBeNull();
  });

it("passkey reauth success retries the call once", async () =>
  {
  const user = userEvent.setup();
  const get = vi.fn(async (_options: CredentialRequestOptions) => assertionCredential());
  stubCredentials({ get });
  const call = vi.fn()
    .mockRejectedValueOnce(REAUTH_REQUIRED)
    .mockResolvedValueOnce("done");
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ username: "demo", has_password: false });
      }
    if (method === "GET" && path === "/api/v2/me/passkeys")
      {
      return Promise.resolve({ items: [{ id: "pk_1", name: "Laptop" }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/auth/passkey/options")
      {
      return Promise.resolve(passkeyOptions());
      }
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-16T02:45:00Z" });
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await user.click(await screen.findByRole("button", { name: "Use a passkey" }));
  // The retried call answers and the modal is gone.
  expect(await screen.findByText("ok:done")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  // The ceremony asked for the authentication options and used them.
  expect(rest.mock.calls.some((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/passkey/options" && JSON.stringify(entry[2]) === JSON.stringify({ purpose: "authenticate" }))).toBe(true);
  expect(get).toHaveBeenCalledOnce();
  // auth.reauth carried the contract's passkey shape exactly once.
  const posted = rest.mock.calls.filter((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/reauth");
  expect(posted).toHaveLength(1);
  const body = posted[0]?.[2] as { challenge_id?: string; credential?: { id?: string; type?: string } };
  expect(body.challenge_id).toBe("ch_1");
  expect(body.credential?.id).toBe("cred_1");
  expect(body.credential?.type).toBe("public-key");
  expect(call).toHaveBeenCalledTimes(2);
  });

it("passkey cancelled shows the error and stays open", async () =>
  {
  const user = userEvent.setup();
  const get = vi.fn(async () =>
    {
    throw Object.assign(new Error("cancelled"), { name: "NotAllowedError" });
    });
  stubCredentials({ get });
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ username: "demo", has_password: false });
      }
    if (method === "GET" && path === "/api/v2/me/passkeys")
      {
      return Promise.resolve({ items: [{ id: "pk_1", name: "Laptop" }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/auth/passkey/options")
      {
      return Promise.resolve(passkeyOptions());
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await user.click(await screen.findByRole("button", { name: "Use a passkey" }));
  expect(await screen.findByText("The passkey request was cancelled, or no passkey is available for this site.")).toBeTruthy();
  // The prompt is still open, the original call was never retried.
  expect(screen.getByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(1);
  expect(rest.mock.calls.some((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/reauth")).toBe(false);
  });

it("passkey_invalid shows the error and does not retry", async () =>
  {
  const user = userEvent.setup();
  const get = vi.fn(async (_options: CredentialRequestOptions) => assertionCredential());
  stubCredentials({ get });
  const call = vi.fn().mockRejectedValue(REAUTH_REQUIRED);
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ username: "demo", has_password: false });
      }
    if (method === "GET" && path === "/api/v2/me/passkeys")
      {
      return Promise.resolve({ items: [{ id: "pk_1", name: "Laptop" }], next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/auth/passkey/options")
      {
      return Promise.resolve(passkeyOptions());
      }
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "The passkey is not valid for this account.", code: "passkey_invalid" }));
      }
    return Promise.reject(new Error(`unexpected ${method} ${path}`));
    });
  render(<Harness call={call} />);
  await user.click(screen.getByRole("button", { name: "Run" }));
  await user.click(await screen.findByRole("button", { name: "Use a passkey" }));
  expect(await screen.findByText("The passkey is not valid for this account.")).toBeTruthy();
  // The prompt is still open, the original call was never retried.
  expect(screen.getByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  expect(call).toHaveBeenCalledTimes(1);
  expect(rest.mock.calls.filter((entry) => entry[0] === "POST" && entry[1] === "/api/v2/auth/reauth")).toHaveLength(1);
  });
