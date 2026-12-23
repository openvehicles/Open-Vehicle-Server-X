// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the account page's Security section: TOTP enrolment
// and its one-time recovery codes (never persisted client-side), the
// disable flow, the passkey registration ceremony and deletion, the linked
// identities list and its last-credential refusal, and the re-auth prompt
// wrapping totp setup, confirm and passkey enrolment.

import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AccountSecurity } from "./account-security";

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

const SECRET = "***";
const URI = "otpauth://totp/OVMS:demo?secret=JBSWY3DPEHPK3PXP&issuer=OVMS";
const CODES = ["a1b2-c3d4", "e5f6-a7b8", "c9d0-e1f2", "a3b4-c5d6", "e7f8-a9b0", "c1d2-e3f4", "a5b6-c7d8", "e9f0-a1b2"];

// Stands in `rest` for the TOTP endpoints, tracking the enabled state the
// way the server would across setup, confirm and disable.
function mockServer(start: { enabled: boolean } = { enabled: false })
  {
  let enabled = start.enabled;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled, recovery_codes_remaining: enabled ? 8 : 0 });
      }
    if (method === "POST" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ secret: SECRET, otpauth_uri: URI, algorithm: "SHA1", digits: 6, period: 30 });
      }
    if (method === "POST" && path === "/api/v2/me/totp/confirm")
      {
      enabled = true;
      return Promise.resolve({ recovery_codes: CODES });
      }
    if (method === "DELETE" && path === "/api/v2/me/totp")
      {
      enabled = false;
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  }

// Serialises every local- and session-storage entry, for the assertions
// that nothing secret was persisted.
function storageDump(): string
  {
  let out = "";
  for (let index = 0; index < localStorage.length; index += 1)
    {
    const key = localStorage.key(index) ?? "";
    out += `${key}=${localStorage.getItem(key) ?? ""};`;
    }
  for (let index = 0; index < sessionStorage.length; index += 1)
    {
    const key = sessionStorage.key(index) ?? "";
    out += `${key}=${sessionStorage.getItem(key) ?? ""};`;
    }
  return out;
  }

beforeEach(() =>
  {
  localStorage.clear();
  sessionStorage.clear();
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("totp enrol shows qr and secret then recovery codes once", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { container } = render(<AccountSecurity />);
  expect(await screen.findByRole("button", { name: "Enable two-factor authentication" })).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Enable two-factor authentication" }));
  expect(await screen.findByText(SECRET)).toBeTruthy();
  expect(container.querySelector("svg")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy secret" })).toBeTruthy();
  expect(screen.getByLabelText("Code from your authenticator app").className).toContain("max-w-md");
  await user.type(screen.getByLabelText("Code from your authenticator app"), "123456");
  await user.click(screen.getByRole("button", { name: "Confirm and enable" }));
  for (const item of CODES)
    {
    expect(await screen.findByText(item)).toBeTruthy();
    }
  expect(screen.queryByText(SECRET)).toBeNull();
  expect(screen.getByRole("button", { name: "Copy all" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Download" })).toBeTruthy();
  // Review U4: finishing needs the explicit confirmation, and leaving the page
  // while the codes are on screen is guarded.
  expect((screen.getByRole("button", { name: "I saved them" }) as HTMLButtonElement).disabled).toBe(true);
  const unload = new Event("beforeunload", { cancelable: true });
  window.dispatchEvent(unload);
  expect(unload.defaultPrevented).toBe(true);
  await user.click(screen.getByRole("checkbox"));
  expect((screen.getByRole("button", { name: "I saved them" }) as HTMLButtonElement).disabled).toBe(false);
  await user.click(screen.getByRole("button", { name: "I saved them" }));
  expect(await screen.findByText(/Two-factor authentication is on/)).toBeTruthy();
  expect(screen.getByText(/8 recovery codes remaining/)).toBeTruthy();
  expect(screen.queryByText(CODES[0] ?? "")).toBeNull();
  const after = new Event("beforeunload", { cancelable: true });
  window.dispatchEvent(after);
  expect(after.defaultPrevented).toBe(false);
  });

it("recovery codes never persisted client-side", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  render(<AccountSecurity />);
  await user.click(await screen.findByRole("button", { name: "Enable two-factor authentication" }));
  expect(await screen.findByText(SECRET)).toBeTruthy();
  expect(storageDump()).not.toContain(SECRET);
  await user.type(screen.getByLabelText("Code from your authenticator app"), "123456");
  await user.click(screen.getByRole("button", { name: "Confirm and enable" }));
  for (const item of CODES)
    {
    expect(await screen.findByText(item)).toBeTruthy();
    expect(storageDump()).not.toContain(item);
    }
  expect(storageDump()).toBe("");
  await user.click(screen.getByRole("checkbox"));
  await user.click(screen.getByRole("button", { name: "I saved them" }));
  await screen.findByText(/Two-factor authentication is on/);
  expect(storageDump()).toBe("");
  });

// SPEC §15/§9.2 (section 30, D7): the setup screen says what two-factor
// covers and what it does not — the web account and HTTP v2 are protected,
// the legacy app logins (MQTT, MP-A 1, per-request v1) are not, and the
// v1 token and cookie logins refuse the bare password of such an account.
it("totp setup screen says what two-factor covers", async () =>
  {
  const user = userEvent.setup();
  mockServer();
  const { container } = render(<AccountSecurity />);
  await user.click(await screen.findByRole("button", { name: "Enable two-factor authentication" }));
  expect(await screen.findByText(SECRET)).toBeTruthy();
  const note = container.querySelector("[data-totp-scope]");
  expect(note).toBeTruthy();
  expect(note?.textContent).toContain("protects the web account and HTTP v2, not legacy app logins");
  expect(note?.textContent).toContain("MQTT");
  expect(note?.textContent).toContain("MP-A 1");
  expect(note?.textContent).toContain("keep accepting the account password");
  expect(note?.textContent).toContain("refuse the bare password");
  });

it("totp disable requires a code", async () =>
  {
  const user = userEvent.setup();
  mockServer({ enabled: true });
  render(<AccountSecurity />);
  expect(await screen.findByText(/Two-factor authentication is on/)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Disable two-factor authentication" }));
  expect(await screen.findByLabelText("Current code or recovery code")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Disable two-factor authentication" }));
  expect(await screen.findByText("Enter a current code or a recovery code.")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  await user.type(screen.getByLabelText("Current code or recovery code"), "123456");
  await user.click(screen.getByRole("button", { name: "Disable two-factor authentication" }));
  await vi.waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/me/totp" && JSON.stringify(call[2]) === JSON.stringify({ code: "123456" }))).toBe(true);
    });
  expect(await screen.findByText(/Two-factor authentication is off/)).toBeTruthy();
  });

// --- Passkeys (SPEC §9.2) ---------------------------------------------------

type PasskeyRow = { id: string; name: string; created_at: string; last_used_at: string | null };

const REGISTER_OPTIONS =
  {
  challenge_id: "ch_1",
  options:
    {
    publicKey:
      {
      rp: { name: "OVMS Server", id: "localhost" },
      user: { id: "dXNlci1oYW5kbGU", name: "demo", displayName: "demo" },
      challenge: "dGVzdC1jaGFsbGVuZ2U",
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      authenticatorSelection: { residentKey: "required", userVerification: "required" },
      attestation: "none",
      },
    },
  };

// Stands in `rest` for the passkey endpoints, tracking the row list across
// list, enrol and delete.
function mockPasskeys(initial: PasskeyRow[])
  {
  let rows = [...initial];
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "GET" && path.startsWith("/api/v2/me/passkeys"))
      {
      return Promise.resolve({ items: rows, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/auth/passkey/options")
      {
      return Promise.resolve(REGISTER_OPTIONS);
      }
    if (method === "POST" && path === "/api/v2/me/passkeys")
      {
      const name = body && typeof body === "object" && "name" in body && typeof (body as { name: unknown }).name === "string"
        ? (body as { name: string }).name
        : "Passkey";
      const created = { id: "pk_new", name, created_at: "2026-12-14T10:00:00Z", last_used_at: null };
      rows = [created];
      return Promise.resolve(created);
      }
    if (method === "DELETE" && path.startsWith("/api/v2/me/passkeys/"))
      {
      rows = [];
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  }

// Builds a small ArrayBuffer for the fake credential's byte fields.
function bufferOf(...bytes: number[]): ArrayBuffer
  {
  return Uint8Array.from(bytes).buffer;
  }

// A minimal but well-formed PublicKeyCredential as the authenticator
// would return it from create().
function attestationCredential(): PublicKeyCredential
  {
  return {
    id: "cred_1",
    rawId: bufferOf(1, 2, 3),
    type: "public-key",
    response:
      {
      attestationObject: bufferOf(4, 5, 6),
      clientDataJSON: bufferOf(7, 8, 9),
      getTransports: () => ["internal"],
      },
    getClientExtensionResults: () => ({}),
  } as unknown as PublicKeyCredential;
  }

// happy-dom has no WebAuthn; stand in for navigator.credentials and restore
// it afterwards.
const credentialsDescriptor = Object.getOwnPropertyDescriptor(globalThis.navigator ?? {}, "credentials");

function stubCredentials(credentials: { create?: unknown; get?: unknown }): void
  {
  Object.defineProperty(globalThis.navigator, "credentials",
    {
    configurable: true,
    value: credentials,
    });
  }

// Puts the saved navigator.credentials descriptor back, whatever it was.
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

afterEach(() =>
  {
  restoreCredentials();
  });

it("passkey list shows label and state", async () =>
  {
  mockPasskeys([
    { id: "pk_1", name: "Laptop", created_at: "2026-12-01T10:00:00Z", last_used_at: null },
    { id: "pk_2", name: "Phone", created_at: "2026-12-02T10:00:00Z", last_used_at: "2026-12-12T08:00:00Z" },
    ]);
  render(<AccountSecurity passkeys />);
  expect(await screen.findByText("Laptop")).toBeTruthy();
  const neverUsed = screen.getByText("Laptop").closest("tr");
  expect(neverUsed?.textContent).toContain("Never");
  const used = screen.getByText("Phone").closest("tr");
  expect(used?.textContent).not.toContain("Never");
  // The exact time of the last use is in the tooltip of the relative
  // phrase.
  const times = used?.querySelectorAll("time") ?? [];
  expect(times[times.length - 1]?.getAttribute("title")).toContain("12 Dec 2026");
  });

it("passkey add runs the ceremony and refreshes", async () =>
  {
  const user = userEvent.setup();
  mockPasskeys([]);
  const create = vi.fn(async (_options: CredentialCreationOptions) => attestationCredential());
  stubCredentials({ create });
  render(<AccountSecurity passkeys />);
  await screen.findByRole("button", { name: "Add passkey" });
  await user.click(screen.getByRole("button", { name: "Add passkey" }));
  await user.type(screen.getByLabelText("Label"), "Laptop");
  await user.click(screen.getByRole("button", { name: "Add passkey" }));
  // The registration ceremony ran against the server's options.
  expect(rest.mock.calls.some((call) => call[0] === "POST" && call[1] === "/api/v2/auth/passkey/options" && JSON.stringify(call[2]) === JSON.stringify({ purpose: "register" }))).toBe(true);
  expect(create).toHaveBeenCalledOnce();
  const created = create.mock.calls[0]?.[0] as { publicKey?: { challenge?: Uint8Array; user?: { id?: Uint8Array } } } | undefined;
  expect(created?.publicKey?.challenge).toBeInstanceOf(Uint8Array);
  expect(created?.publicKey?.user?.id).toBeInstanceOf(Uint8Array);
  await vi.waitFor(() =>
    {
    const calls = rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/me/passkeys");
    expect(calls).toHaveLength(1);
    const body = calls[0]?.[2] as { challenge_id?: string; name?: string; credential?: { id?: string; type?: string; response?: { attestationObject?: string; clientDataJSON?: string } } };
    expect(body?.challenge_id).toBe("ch_1");
    expect(body?.name).toBe("Laptop");
    expect(body?.credential?.type).toBe("public-key");
    expect(body?.credential?.response?.attestationObject).toBeTruthy();
    expect(body?.credential?.response?.clientDataJSON).toBeTruthy();
    });
  // The list refreshed and shows the new passkey; the form closed.
  expect(await screen.findByText("Laptop")).toBeTruthy();
  expect(screen.queryByLabelText("Label")).toBeNull();
  });

it("passkey delete asks and confirms", async () =>
  {
  const user = userEvent.setup();
  mockPasskeys([{ id: "pk_1", name: "Laptop", created_at: "2026-12-01T10:00:00Z", last_used_at: null }]);
  render(<AccountSecurity passkeys />);
  await screen.findByText("Laptop");
  await user.click(screen.getByRole("button", { name: "Delete" }));
  // Asking: the confirmation is visible and nothing was sent yet.
  expect(await screen.findByText("Delete this passkey?")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "DELETE")).toHaveLength(0);
  // Cancel backs out without a request.
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  expect(screen.queryByText("Delete this passkey?")).toBeNull();
  expect(screen.getByText("Laptop")).toBeTruthy();
  // Confirming sends the delete and refreshes the list.
  await user.click(screen.getByRole("button", { name: "Delete" }));
  await user.click(screen.getByRole("button", { name: "Confirm delete" }));
  await vi.waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/me/passkeys/pk_1")).toBe(true);
    });
  expect(await screen.findByText("No passkeys yet.")).toBeTruthy();
  });

it("passkey section notes when the server has passkeys off", async () =>
  {
  mockPasskeys([]);
  render(<AccountSecurity passkeys={false} />);
  expect(await screen.findByText("Passkeys are not available on this server.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Add passkey" })).toBeNull();
  expect(rest.mock.calls.filter((call) => call[1]?.startsWith("/api/v2/me/passkeys"))).toHaveLength(0);
  });

// --- Linked identities (SPEC §9.2, round w4) ---------------------------------

type IdentityRow = { id: string; provider: string; subject: string; created_at: string };

// Stands in `rest` for the identity endpoints; returns the ids actually
// deleted, and can refuse deletes with the server's last_credential 409.
function mockIdentities(initial: IdentityRow[], options: { refuseDelete?: boolean } = {})
  {
  let rows = [...initial];
  const deleted: string[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "GET" && path.startsWith("/api/v2/me/identities"))
      {
      return Promise.resolve({ items: rows, next_cursor: null });
      }
    if (method === "DELETE" && path.startsWith("/api/v2/me/identities/"))
      {
      const id = decodeURIComponent(path.slice("/api/v2/me/identities/".length));
      deleted.push(id);
      if (options.refuseDelete)
        {
        return Promise.reject(new ApiError(
          {
          title: "Conflict",
          status: 409,
          detail: "The identity is the account's only credential.",
          code: "last_credential",
          }));
        }
      rows = rows.filter((row) => row.id !== id);
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  return deleted;
  }

it("identities list renders provider rows", async () =>
  {
  mockIdentities(
    [
    { id: "7", provider: "google", subject: "110248495921238986420", created_at: "2026-12-01T10:00:00Z" },
    { id: "8", provider: "github", subject: "sub-github", created_at: "2026-12-02T10:00:00Z" },
    ]);
  render(<AccountSecurity />);
  expect(await screen.findByText("google")).toBeTruthy();
  const googleRow = screen.getByText("google").closest("tr");
  // The contract's Identity exposes the provider and the stored subject;
  // that is all a row can show.
  expect(googleRow?.textContent).toContain("110248495921238986420");
  expect(screen.getByText("github")).toBeTruthy();
  });

it("identity delete confirms and refreshes", async () =>
  {
  const user = userEvent.setup();
  const deleted = mockIdentities(
    [
    { id: "7", provider: "google", subject: "sub-google", created_at: "2026-12-01T10:00:00Z" },
    { id: "8", provider: "github", subject: "sub-github", created_at: "2026-12-02T10:00:00Z" },
    ]);
  render(<AccountSecurity />);
  await screen.findByText("google");
  const row = screen.getByText("google").closest("tr") as HTMLElement;
  await user.click(within(row).getByRole("button", { name: "Delete" }));
  // Asking: the confirmation is visible and nothing was sent yet.
  expect(await screen.findByRole("dialog", { name: "Delete this identity?" })).toBeTruthy();
  expect(deleted).toHaveLength(0);
  // Confirming sends the delete and refreshes the list.
  await user.click(within(screen.getByRole("dialog", { name: "Delete this identity?" })).getByRole("button", { name: "Confirm delete" }));
  await vi.waitFor(() =>
    {
    expect(deleted).toEqual(["7"]);
    expect(screen.queryByText("google")).toBeNull();
    });
  expect(screen.getByText("github")).toBeTruthy();
  expect(screen.queryByRole("dialog", { name: "Delete this identity?" })).toBeNull();
  });

it("identity last-credential refusal shows inline error", async () =>
  {
  const user = userEvent.setup();
  mockIdentities(
    [{ id: "7", provider: "google", subject: "sub-google", created_at: "2026-12-01T10:00:00Z" }],
    { refuseDelete: true });
  render(<AccountSecurity />);
  await screen.findByText("google");
  await user.click(screen.getByRole("button", { name: "Delete" }));
  await user.click(screen.getByRole("button", { name: "Confirm delete" }));
  // The server's refusal stays inline; the page never crashes.
  expect(await screen.findByText("The identity is the account's only credential.")).toBeTruthy();
  expect(screen.getByText("google")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Confirm delete" })).toBeTruthy();
  });

// --- Round B10: re-auth wraps for totp setup, totp confirm and passkey
// enrolment (SPEC §9.2, decision 16, SB-3). A session older than 10
// minutes answers `403 reauth_required`; the prompt opens and the call is
// retried exactly once after `auth.reauth` succeeds.

const REAUTH_REQUIRED = new ApiError({ title: "Forbidden", status: 403, detail: "The last credential check is older than 10 minutes.", code: "reauth_required" });

function mockReauth(setups: (method: string, path: string, body?: unknown) => Promise<unknown>): void
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "POST" && path === "/api/v2/auth/reauth")
      {
      return Promise.resolve({ auth_time: "2026-12-17T02:45:00Z" });
      }
    // The prompt's probe: an account with a password, no passkeys.
    if (method === "GET" && path === "/api/v2/me")
      {
      return Promise.resolve({ has_password: true });
      }
    return setups(method, path, body);
    });
  }

it("totp setup asks for reauth and retries", async () =>
  {
  const user = userEvent.setup();
  mockReauth((method, path) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "POST" && path === "/api/v2/me/totp")
      {
      const attempts = rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/me/totp");
      if (attempts.length === 1)
        {
        return Promise.reject(REAUTH_REQUIRED);
        }
      return Promise.resolve({ secret: SECRET, otpauth_uri: URI });
      }
    return Promise.resolve({});
    });
  render(<AccountSecurity />);
  await user.click(await screen.findByRole("button", { name: "Enable two-factor authentication" }));
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The retry succeeded: the enrolment view shows the secret.
  expect(await screen.findByText(SECRET)).toBeTruthy();
  const setups = rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/me/totp");
  expect(setups).toHaveLength(2);
  });

it("totp confirm asks for reauth, keeps the code and retries", async () =>
  {
  const user = userEvent.setup();
  const confirms: unknown[] = [];
  mockReauth((method, path, body) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "POST" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ secret: SECRET, otpauth_uri: URI });
      }
    if (method === "POST" && path === "/api/v2/me/totp/confirm")
      {
      confirms.push(body);
      if (confirms.length === 1)
        {
        return Promise.reject(REAUTH_REQUIRED);
        }
      return Promise.resolve({ recovery_codes: CODES });
      }
    return Promise.resolve({});
    });
  render(<AccountSecurity />);
  await user.click(await screen.findByRole("button", { name: "Enable two-factor authentication" }));
  await screen.findByText(SECRET);
  await user.type(screen.getByLabelText("Code from your authenticator app"), "123456");
  await user.click(screen.getByRole("button", { name: "Confirm and enable" }));
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The retry confirmed with the same code the user had typed.
  expect(await screen.findByText(CODES[0] ?? "")).toBeTruthy();
  expect(confirms).toEqual([{ code: "123456" }, { code: "123456" }]);
  });

it("passkey enrolment asks for reauth and fetches fresh options", async () =>
  {
  const user = userEvent.setup();
  let optionsCount = 0;
  const rows: PasskeyRow[] = [];
  const enrols: unknown[] = [];
  mockReauth((method, path, body) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "GET" && path.startsWith("/api/v2/me/passkeys"))
      {
      return Promise.resolve({ items: rows, next_cursor: null });
      }
    if (method === "POST" && path === "/api/v2/auth/passkey/options")
      {
      optionsCount += 1;
      const challenge = optionsCount === 1 ? "Y2hhbGxlbmdlLTE" : "Y2hhbGxlbmdlLTI";
      return Promise.resolve(
        {
        challenge_id: `ch_${optionsCount}`,
        options: { publicKey: { ...REGISTER_OPTIONS.options.publicKey, challenge } },
        });
      }
    if (method === "POST" && path === "/api/v2/me/passkeys")
      {
      enrols.push(body);
      if (enrols.length === 1)
        {
        return Promise.reject(REAUTH_REQUIRED);
        }
      const created = { id: "pk_new", name: "Laptop", created_at: "2026-12-14T10:00:00Z", last_used_at: null };
      rows.push(created);
      return Promise.resolve(created);
      }
    return Promise.resolve({});
    });
  const create = vi.fn(async (_options: CredentialCreationOptions) => attestationCredential());
  stubCredentials({ create });
  render(<AccountSecurity passkeys />);
  await user.click(await screen.findByRole("button", { name: "Add passkey" }));
  await user.type(screen.getByLabelText("Label"), "Laptop");
  await user.click(screen.getByRole("button", { name: "Add passkey" }));
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.type(screen.getByLabelText("Password"), "good");
  await user.click(screen.getByRole("button", { name: "Continue" }));
  // The retried ceremony ran again with a second challenge, and the
  // registration used the fresh options' challenge id, not the first one.
  expect(await screen.findByText("Laptop")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/auth/passkey/options")).toHaveLength(2);
  expect(create).toHaveBeenCalledTimes(2);
  const firstChallenge = (create.mock.calls[0]?.[0] as { publicKey?: { challenge?: Uint8Array } }).publicKey?.challenge;
  const secondChallenge = (create.mock.calls[1]?.[0] as { publicKey?: { challenge?: Uint8Array } }).publicKey?.challenge;
  expect(secondChallenge).toBeTruthy();
  expect(Buffer.from(secondChallenge ?? []).toString()).not.toBe(Buffer.from(firstChallenge ?? []).toString());
  expect(enrols[1]).toMatchObject({ challenge_id: "ch_2", name: "Laptop" });
  });

it("reauth cancelled shows the error and does not retry", async () =>
  {
  const user = userEvent.setup();
  mockReauth((method, path) =>
    {
    if (method === "GET" && path === "/api/v2/me/totp")
      {
      return Promise.resolve({ enabled: false, recovery_codes_remaining: 0 });
      }
    if (method === "POST" && path === "/api/v2/me/totp")
      {
      return Promise.reject(REAUTH_REQUIRED);
      }
    return Promise.resolve({});
    });
  render(<AccountSecurity />);
  await user.click(await screen.findByRole("button", { name: "Enable two-factor authentication" }));
  expect(await screen.findByRole("dialog", { name: "Confirm it is you" })).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  // The refusal is the page's error line; nothing was retried.
  expect(await screen.findByText("The confirmation was cancelled.")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/me/totp")).toHaveLength(1);
  expect(screen.queryByRole("dialog")).toBeNull();
  });