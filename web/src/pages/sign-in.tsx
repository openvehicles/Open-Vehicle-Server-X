// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The sign-in page of the web console: password and TOTP stages, plus the
// OIDC and passkey entry points, and the return-to handling the server
// redirects to after a successful sign-in.

import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import { Button, buttonVariants } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { webauthnErrorText } from "../lib/webauthn";
import { appUrl } from "../lib/base";
import { safeReturnTo } from "../lib/return-to";
import { clearNotice, peekNotice } from "../lib/notice";
import { useOidcError } from "../lib/oidc-error";
import { TotpCodeField } from "../components/totp-code-field";
import { totpMessage } from "../lib/totp-error";
import { ApiError, errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import type { AuthFlags } from "../session";

// Review U2: the server refuses a `return_to` that starts with `//`, and
// returning to the sign-in route itself would only land here again signed
// in, so `/` is the landing for this page.
// G1 fallback: until the server distinguishes a replayed code, a rejected
// code reads neutral — the user may have just used it.
const TOTP_FALLBACK = "That code was not accepted. If you just used it, wait for the next code.";
// The `return_to` the server redirects to after sign-in: an explicit
// `?return_to=`, else the current path.
function signInReturnUrl(): string
  {
  // SPEC §15: an explicit `?return_to=` (already in the §9.2 form, checked
  // here again) goes to the server as it is; the server validates it too.
  // Otherwise the current path as the browser sees it (the server
  // redirects to `return_to` verbatim, base included) — the sign-in route
  // itself falls back to `/`, so a successful sign-in never loops back.
  const wanted = safeReturnTo(new URLSearchParams(location.search).get("return_to"));
  if (wanted !== null)
    {
    return wanted;
    }
  const path = location.pathname.startsWith("//") ? "/" : location.pathname;
  // SPEC §33.3: the app sign-in page keeps its query through sign-in, so
  // the fallback carries the search string of the current address.
  // A failed provider sign-in left its code in the address; the next try
  // must not carry it along.
  const query = new URLSearchParams(location.search);
  query.delete("oidc_error");
  const search = query.toString();
  const here = search === "" ? path : `${path}?${search}`;
  return path === "/sign-in" || path === "" ? "/" : here;
  }

// The sign-in card: password stage first, the TOTP stage on demand, and
// the OIDC and passkey entry points beneath.
export function SignIn({ onSubmit, auth, go, onPasskey, description = "OVMS Server" }: { description?: string; onSubmit: (username: string, password: string, totp?: string) => Promise<void>; auth?: AuthFlags | null; go?: (place: Place) => void; onPasskey?: () => Promise<void> })
  {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [stage, setStage] = useState<"password" | "totp">("password");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Round w5 / review-2 decision: a failed OIDC callback now redirects back
  // with an `oidc_error` query parameter (contract commit 558715c). The hook
  // maps the code, shows the friendly message and strips the parameter. An
  // older server that answers the problem document on the callback route
  // still shows its raw page — nothing the UI can intercept there.
  const oidcMessage = useOidcError();
  // A one-shot notice left by a page that ended the session (for example
  // the account's danger zone). Read once, cleared once, so a reload or a
  // later visit does not repeat it.
  const [notice] = useState(peekNotice);
  useEffect(() =>
    {
    if (notice === null)
      {
      return;
      }
    clearNotice();
    }, [notice]);

  // Post the sign-in; a `totp_required` 401 switches to the code stage.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (stage === "totp" && code.trim() === "")
      {
      setError("Enter your two-factor code.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      if (stage === "totp")
        {
        await onSubmit(username, password, code.trim());
        }
      else
        {
        await onSubmit(username, password);
        }
      }
    catch (caught)
      {
      if (stage === "password" && caught instanceof ApiError && caught.status === 401 && caught.code === "totp_required")
        {
        setStage("totp");
        setCode("");
        return;
        }
      // In the code stage a 401 is a refused code: the two known codes map
      // to their sentences (G1), anything else reads neutral — the old
      // server text lumps "wrong" and "just used" together.
      setError(stage === "totp" && caught instanceof ApiError && caught.status === 401
        ? totpMessage(caught.code, TOTP_FALLBACK)
        : errorDetail(caught, stage === "totp" ? TOTP_FALLBACK : "Sign-in failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC §9.2: sign in with a passkey. The ceremony and the session update
  // live in the session; a cancelled or unavailable passkey shows here as a
  // friendly inline error, never a crash.
  async function passkeySignIn()
    {
    if (!onPasskey)
      {
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      await onPasskey();
      }
    catch (caught)
      {
      setError(webauthnErrorText(caught, "Passkey sign-in failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Sign in</CardTitle>
        <CardDescription>{description}</CardDescription>
      </CardHeader>
      <CardContent>
        {notice !== null ? <p role="status" className="mb-3 text-sm text-status-ok" data-sign-in-notice>{notice}</p> : null}
        {oidcMessage !== null ? (
          <p className="mb-3 text-sm text-status-error">{oidcMessage}</p>
        ) : null}
        {stage === "password" ? (
          <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
            <Label htmlFor="username">Username</Label>
            <Input id="username" autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={username} onChange={(event) => setUsername(event.target.value)} />
            <Label htmlFor="password">Password</Label>
            <Input id="password" type="password" autoComplete="current-password" value={password} onChange={(event) => setPassword(event.target.value)} />
            {error ? <p className="text-sm text-status-error">{error}</p> : null}
            <Button type="submit" disabled={busy}>Sign in</Button>
          </form>
        ) : (
          <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
            <p className="text-sm text-muted-foreground">This account uses two-factor authentication.</p>
            <TotpCodeField id="totp-code" label="Two-factor code" hintId="totp-hint" code={code} onCodeChange={setCode} autoFocus />
            {error ? <p className="text-sm text-status-error">{error}</p> : null}
            <Button type="submit" disabled={busy}>Sign in</Button>
            {/* Review U6: a way back that also drops the password from state. */}
            <button
              type="button"
              className="self-start text-sm text-link underline-offset-4 hover:underline"
              onClick={() =>
                {
                setStage("password");
                setPassword("");
                setCode("");
                setError(null);
                }}
            >
              Use a different account
            </button>
          </form>
        )}
        {/* SPEC §9.2: one button per configured provider. A plain navigation
            (a real anchor, no fetch) to auth.oidc.start with the current
            route as return_to; the browser leaves the SPA and comes back
            with the session cookie set. Shown only when the flags report
            providers; an empty or unknown list shows nothing. */}
        {stage === "password" && auth?.oidc !== undefined && auth.oidc.length > 0 ? (
          // Owner 2026-12-22: two or more providers sit side by side at equal
          // width instead of stacking; a single provider keeps the full row.
          <div className={`mt-3 flex ${auth.oidc.length > 1 ? "flex-row flex-wrap" : "flex-col"} gap-2 border-t pt-3`}>
            {auth.oidc.map((provider) => (
              <a
                key={provider}
                href={`/api/v2/auth/oidc/${encodeURIComponent(provider)}?return_to=${encodeURIComponent(signInReturnUrl())}`}
                className={buttonVariants({ variant: "outline", className: auth.oidc.length > 1 ? "flex-1" : "w-full" })}
              >
                Continue with {provider}
              </a>
            ))}
          </div>
        ) : null}
        {/* SPEC §9.2: offered only while the server reports passkeys on. */}
        {stage === "password" && auth?.passkeys === true && onPasskey ? (
          <div className="mt-3 flex flex-col gap-2 border-t pt-3">
            <Button type="button" variant="outline" className="w-full" disabled={busy} onClick={() => void passkeySignIn()}>Use a passkey</Button>
          </div>
        ) : null}
      </CardContent>
      {auth?.registration || auth?.passwordReset ? (
        <CardFooter className="flex-wrap gap-x-4 gap-y-1">
          {auth?.registration ? (
            <a href={appUrl("/register")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "register" })}>Create account</a>
          ) : <span />}
          {auth?.passwordReset ? (
            <a href={appUrl("/reset")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "reset" })}>Forgot password?</a>
          ) : <span />}
        </CardFooter>
      ) : null}
    </Card>
  );
  }