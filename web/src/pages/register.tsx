// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The create-account page of the web console: runs the client-side
// username and password checks, posts the register call, and carries the
// ALTCHA captcha when the server flags it on (SPEC §9.1).

import { useRef, useState } from "react";
import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { CaptchaField, type CaptchaElement } from "../components/captcha";
import { apiUrl, appUrl } from "../lib/base";
import { ApiError, errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import { usernameError } from "./names";
import type { AuthFlags, RegisterResult } from "../session";

// The create-account form; renders the closed-registration and success
// states inline.
export function Register({ onSubmit, go, auth }: { onSubmit: (username: string, email: string, password: string, captcha?: string) => Promise<RegisterResult>; go?: (place: Place) => void; auth?: AuthFlags | null })
  {
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [errors, setErrors] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<RegisterResult | null>(null);
  // SPEC §9.1: the solved ALTCHA payload. The widget appears only when
  // `api.get` reports the server's `captcha` flag on; the register call
  // carries the member only then.
  const [captcha, setCaptcha] = useState<string | null>(null);
  const captchaWidget = useRef<CaptchaElement | null>(null);
  const captchaOn = auth?.captcha === true;

  // Validate locally, then post the register call and map the server's
  // errors onto the form.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    // The contract's `Username` (Drupal 7 `user_validate_name` rule): the
    // same check the server runs, so a bad name never leaves the page.
    const usernameProblem = usernameError(username);
    if (usernameProblem !== null)
      {
      setErrors([usernameProblem]);
      return;
      }
    if (password.length < 10)
      {
      setErrors(["The password must be at least 10 characters."]);
      return;
      }
    // Review U7: the server compares case-insensitively, so match it here.
    if (password.toLowerCase() === username.toLowerCase())
      {
      setErrors(["The password must not be the same as the username."]);
      return;
      }
    if (password !== confirm)
      {
      setErrors(["The two passwords do not match."]);
      return;
      }
    if (captchaOn && captcha === null)
      {
      setErrors(["The check has not finished yet."]);
      return;
      }
    setBusy(true);
    setErrors([]);
    try
      {
      // No captcha member when the flag is off: the payload rides only
      // when the widget was shown (SPEC §9.1).
      const payload = captchaOn && captcha !== null ? captcha : undefined;
      const result = payload === undefined
        ? await onSubmit(username, email, password)
        : await onSubmit(username, email, password, payload);
      setResult(result);
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.code === "captcha_invalid")
        {
        // A refused payload is never retried: a fresh challenge, a fresh
        // tick. The widget refetches on reset (the salt expires in
        // 10 minutes, §9.1).
        setCaptcha(null);
        captchaWidget.current?.reset?.();
        setErrors(["The check did not pass. Please try again."]);
        return;
        }
      if (caught instanceof ApiError && caught.code === "registration_refused")
        {
        setErrors(["Registration is not possible from this address. Contact the site admin."]);
        return;
        }
      if (caught instanceof ApiError && caught.errors.length > 0)
        {
        setErrors(caught.errors.map((item) => item.detail));
        }
      else
        {
        setErrors([errorDetail(caught, "The account was not created.")]);
        }
      }
    finally
      {
      setBusy(false);
      }
    }

  // Review U7: say so up front when the server has registration closed.
  // Unknown flags never show this note.
  if (auth?.registration === false)
    {
    return (
      <Card className="mx-auto w-full max-w-sm">
        <CardHeader>
          <CardTitle>Create account</CardTitle>
          <CardDescription>OVMS Server</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">Registration is not available on this server.</p>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </CardContent>
      </Card>
    );
    }

  if (result)
    {
    return (
      <Card className="mx-auto w-full max-w-sm">
        <CardHeader>
          <CardTitle>{result.emailVerificationRequired ? "Check your email" : "Account created"}</CardTitle>
          <CardDescription>OVMS Server</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          {result.emailVerificationRequired
            ? <p className="text-sm text-muted-foreground">We sent a verification link to {email}. Follow the link to finish creating your account.</p>
            : <p className="text-sm text-muted-foreground">Your account is ready. You can sign in now.</p>}
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </CardContent>
      </Card>
    );
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Create account</CardTitle>
        <CardDescription>OVMS Server</CardDescription>
      </CardHeader>
      <CardContent>
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          <Label htmlFor="username">Username</Label>
          <Input id="username" autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} maxLength={60} value={username} onChange={(event) => setUsername(event.target.value)} />
          <Label htmlFor="email">Email</Label>
          <Input id="email" type="email" autoComplete="email" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={email} onChange={(event) => setEmail(event.target.value)} />
          <Label htmlFor="password">Password</Label>
          {/* The contract caps the password at 1024 characters (RegisterRequest). */}
          <Input id="password" type="password" autoComplete="new-password" maxLength={1024} aria-describedby="password-hint" value={password} onChange={(event) => setPassword(event.target.value)} />
          <p id="password-hint" className="text-sm text-muted-foreground">At least 10 characters, and not the same as the username.</p>
          <Label htmlFor="confirm">Confirm password</Label>
          <Input id="confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirm} onChange={(event) => setConfirm(event.target.value)} />
          {captchaOn ? (
            <CaptchaField ref={captchaWidget} challengeUrl={apiUrl("/api/v2/auth/captcha")} onPayload={setCaptcha} />
          ) : null}
          {errors.length > 0 ? (
            <div className="flex flex-col gap-1">
              {errors.map((detail, index) => <p key={index} className="text-sm text-status-error">{detail}</p>)}
            </div>
          ) : null}
          <Button type="submit" disabled={busy}>Create account</Button>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </form>
      </CardContent>
    </Card>
  );
  }
