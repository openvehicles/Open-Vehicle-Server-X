// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { webauthnErrorText } from "../lib/webauthn";
import { appUrl } from "../lib/base";
import { totpMessage } from "../lib/totp-error";
import { ApiError, errorDetail, rest, type Json } from "../rpc";
import { hasPassword, listPasskeys, passkeyAssertion } from "../session";

// The re-authentication prompt of SPEC §9.2: the `useReauth` hook and the
// modal it renders, shared by every protected operation of the web UI.

// The default sign-out behind the forbidden answer: an account with no
// password of its own (OIDC only) cannot re-authenticate here, so the way
// forward is a real sign-out and a fresh sign-in. A full navigation clears
// every piece of client state, the way a reload does.
async function signOutHere(): Promise<void>
  {
  try
    {
    await rest("POST", "/api/v2/auth/logout");
    }
  catch
    {
    // The session may already be gone; the navigation below is what counts.
    }
  location.assign(appUrl("/sign-in"));
  }

// SPEC §9.2 "recent re-authentication": a protected call may answer
// `403 reauth_required` when the last credential check is older than
// 10 minutes. `reauth(call)` runs the call, opens the confirmation prompt
// on that answer, calls `auth.reauth` with the password or the passkey
// assertion the user chose and retries the call exactly once. A second
// `reauth_required` after the re-auth surfaces as the error it is; the
// prompt never loops.
export function useReauth(signOut: () => void | Promise<void> = signOutHere)
  {
  const [open, setOpen] = useState(false);
  const [forbidden, setForbidden] = useState(false);
  const [needCode, setNeedCode] = useState(false);
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // What the account can confirm with (SPEC §9.2). Null while the probe
  // below is still running; a failed probe keeps the password prompt as
  // it was, and the server's own answers still steer the prompt.
  const [hasPasskey, setHasPasskey] = useState<boolean | null>(null);
  const [hasPw, setHasPw] = useState<boolean | null>(null);
  const waiter = useRef<{ resolve: () => void; reject: (error: unknown) => void } | null>(null);

  // Opens the prompt and returns the promise the retried call waits on.
  function openModal(): Promise<void>
    {
    setPassword("");
    setCode("");
    setNeedCode(false);
    setForbidden(false);
    setError(null);
    setBusy(false);
    setHasPasskey(null);
    setHasPw(null);
    setOpen(true);
    void probeCredentials();
    return new Promise<void>((resolve, reject) =>
      {
      waiter.current = { resolve, reject };
      });
    }

  // What this account can re-authenticate with: `me.get` says whether it
  // has a password, `me.passkeys.list` whether it has a passkey. A
  // passkey-only account sees only the passkey button; the probe never
  // blocks the prompt.
  async function probeCredentials(): Promise<void>
    {
    const [password, passkeys] = await Promise.allSettled([hasPassword(), listPasskeys()]);
    if (password.status === "fulfilled")
      {
      setHasPw(password.value);
      }
    if (passkeys.status === "fulfilled")
      {
      setHasPasskey(passkeys.value.length > 0);
      }
    }

  // Back to the closed, clean state; drops the waiter so a late resolve
  // cannot fire the caller's retry.
  function close(): void
    {
    setOpen(false);
    setPassword("");
    setCode("");
    setNeedCode(false);
    setForbidden(false);
    setError(null);
    setBusy(false);
    setHasPasskey(null);
    setHasPw(null);
    waiter.current = null;
    }

  // Cancel: close, and refuse the caller's promise so the protected call
  // never retries.
  function cancel(): void
    {
    const wait = waiter.current;
    close();
    // The page keeps its own error line; the refusal is the honest thing
    // to surface when the user backs out.
    wait?.reject(new Error("The confirmation was cancelled."));
    }

  // The password (and, when the server asks, TOTP) branch of
  // `auth.reauth`: success closes the prompt, every refusal keeps it open
  // with the server's or the contract's text.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (password === "")
      {
      setError("Enter your password.");
      return;
      }
    if (needCode && code.trim() === "")
      {
      setError("Enter your two-factor code.");
      return;
      }
    setBusy(true);
    setError(null);
    const body: Json = { password };
    if (needCode)
      {
      body.totp = code.trim();
      }
    try
      {
      await rest("POST", "/api/v2/auth/reauth", body);
      const wait = waiter.current;
      close();
      wait?.resolve();
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.code === "forbidden")
        {
        // Round A5-1: an OIDC-only account has no password to re-check.
        setForbidden(true);
        setBusy(false);
        }
      else if (caught instanceof ApiError && caught.code === "totp_required")
        {
        // The account signs in with password and TOTP; the contract asks
        // for the code with the password (ReauthRequest).
        setNeedCode(true);
        setError("Enter your two-factor code.");
        setBusy(false);
        }
      else if (caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid"))
        {
        // G1: a replayed code gets its own sentence once the server sends
        // `totp_replayed`; a wrong code stays plain.
        setError(totpMessage(caught.code, "The code was not accepted."));
        setBusy(false);
        }
      else
        {
        // A wrong password (401) and everything else: the prompt stays
        // open with the server's text.
        setError(errorDetail(caught, "The password was not accepted."));
        setBusy(false);
        }
      }
    }

  // SPEC §9.2: the passkey branch of `auth.reauth`. The assertion comes
  // from the shared sign-in ceremony; the body is the contract's second
  // `ReauthRequest` shape (`challenge_id` and `credential`). Success
  // closes the prompt and the caller retries exactly once, like the
  // password path. A cancelled ceremony or a wrong passkey keeps the
  // prompt open with the text; nothing retries.
  async function submitPasskey(): Promise<void>
    {
    setBusy(true);
    setError(null);
    try
      {
      const { challengeId, credential } = await passkeyAssertion();
      await rest("POST", "/api/v2/auth/reauth", { challenge_id: challengeId, credential });
      const wait = waiter.current;
      close();
      wait?.resolve();
      }
    catch (caught)
      {
      setError(webauthnErrorText(caught, "The passkey was not accepted."));
      setBusy(false);
      }
    }

  // The entry point a page wraps its protected call in: run the call, and
  // on `403 reauth_required` open the prompt and retry exactly once.
  async function reauth<T>(call: () => Promise<T>): Promise<T>
    {
    try
      {
      return await call();
      }
    catch (caught)
      {
      if (!(caught instanceof ApiError) || caught.status !== 403 || caught.code !== "reauth_required")
        {
        throw caught;
        }
      }
    await openModal();
    // Exactly one retry. If the server asks again, that error belongs to
    // the page, not to another round of the prompt.
    return await call();
    }

  const modal: ReactNode = open ? (
    <div className="fixed inset-0 z-50 grid place-items-center bg-black/50 p-4" data-reauth-modal>
      <Card className="w-full max-w-sm" role="dialog" aria-modal="true" aria-labelledby="reauth-title">
        <CardHeader>
          <CardTitle id="reauth-title">Confirm it is you</CardTitle>
          <CardDescription>{hasPw === false && hasPasskey === true ? "This account signs in with a passkey. Confirm with it to continue." : "This change needs a recent sign-in proof. Enter your password to continue."}</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          {forbidden ? (
            <div className="flex flex-col gap-3">
              <p className="text-sm" data-reauth-forbidden>Sign in again to continue.</p>
              <div className="flex gap-2">
                <Button type="button" onClick={() => void signOut()}>Sign out</Button>
                <Button type="button" variant="outline" onClick={cancel}>Cancel</Button>
              </div>
            </div>
          ) : hasPw === false && hasPasskey === true ? (
            <div className="flex flex-col gap-3">
              {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
              <div className="flex gap-2">
                <Button type="button" disabled={busy} onClick={() => void submitPasskey()}>Use a passkey</Button>
                <Button type="button" variant="outline" disabled={busy} onClick={cancel}>Cancel</Button>
              </div>
            </div>
          ) : (
            <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
              <Label htmlFor="reauth-password">Password</Label>
              <Input id="reauth-password" type="password" autoComplete="current-password" autoFocus value={password} onChange={(event) => setPassword(event.target.value)} />
              {needCode ? (
                <>
                  <Label htmlFor="reauth-code">Two-factor code</Label>
                  <Input id="reauth-code" autoComplete="one-time-code" inputMode="numeric" value={code} onChange={(event) => setCode(event.target.value)} />
                </>
              ) : null}
              {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
              <div className="flex gap-2">
                <Button type="submit" disabled={busy}>Continue</Button>
                {hasPasskey === true ? <Button type="button" variant="outline" disabled={busy} onClick={() => void submitPasskey()}>Use a passkey</Button> : null}
                <Button type="button" variant="outline" disabled={busy} onClick={cancel}>Cancel</Button>
              </div>
            </form>
          )}
        </CardContent>
      </Card>
    </div>
    ) : null;

  return { reauth, modal };
  }
