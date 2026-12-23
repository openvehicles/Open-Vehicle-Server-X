// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The forced password-change card (SPEC §9.2): the form a
// must-change-password account sees before anything else, with the TOTP
// code beside the inline current password and its own sign-out link.

import { useState } from "react";
import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { TotpCodeField } from "../components/totp-code-field";
import { totpMessage } from "../lib/totp-error";
import { ApiError, errorDetail } from "../rpc";
import { appUrl } from "../lib/base";

export function PasswordChange({ onSubmit, onSignOut, totp }: { onSubmit: (current: string, next: string, totp?: string) => Promise<void>; onSignOut: () => Promise<void>; totp?: boolean })
  {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  // SPEC §9.2: an account with TOTP sends a code beside the inline
  // current_password. The session knows the status from me.get; a late
  // totp_required (a stale status) opens the field anyway.
  const [code, setCode] = useState("");
  const [codeRequired, setCodeRequired] = useState(totp === true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Validates and calls onSubmit; maps the throttle, totp_required and
  // TOTP-code answers to the card's inline error.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (next !== confirm)
      {
      setError("The two new passwords do not match.");
      return;
      }
    if (codeRequired && code.trim() === "")
      {
      setError("Enter your two-factor code.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      await onSubmit(current, next, code.trim());
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.status === 429)
        {
        // The inline password check counts against the login throttle.
        setError("Too many tries. Wait a minute and try again.");
        }
      else if (caught instanceof ApiError && caught.status === 401 && caught.code === "totp_required")
        {
        setCodeRequired(true);
        setError("Enter the code from your authenticator app.");
        }
      else if (caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid"))
        {
        setError(totpMessage(caught.code, "That code was not accepted. If you just used it, wait for the next code."));
        }
      else
        {
        setError(errorDetail(caught, "The password was not changed."));
        }
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Change password</CardTitle>
      </CardHeader>
      <CardContent>
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          <p className="text-sm text-muted-foreground">This account must set a new password before anything else.</p>
          <Label htmlFor="current">Current password</Label>
          <Input id="current" type="password" autoComplete="current-password" value={current} onChange={(event) => setCurrent(event.target.value)} />
          {codeRequired ? (
            <TotpCodeField id="totp-code" label="Authenticator code" hintId="totp-hint" code={code} onCodeChange={setCode} />
          ) : null}
          <Label htmlFor="next">New password</Label>
          {/* The contract caps the password at 1024 characters (PasswordSetRequest), the same as register and reset. */}
          <Input id="next" type="password" autoComplete="new-password" maxLength={1024} aria-describedby="password-hint" value={next} onChange={(event) => setNext(event.target.value)} />
          <p id="password-hint" className="text-sm text-muted-foreground">At least 10 characters, and not the same as the username.</p>
          <Label htmlFor="confirm">Confirm password</Label>
          <Input id="confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirm} onChange={(event) => setConfirm(event.target.value)} />
          {next !== "" && confirm !== "" && next !== confirm ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
          {error ? <p className="text-sm text-status-error">{error}</p> : null}
          <Button type="submit" disabled={busy || next === "" || next !== confirm}>Save</Button>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={(event) =>
            {
            event.preventDefault();
            void onSignOut();
            }}
          >
            Sign out
          </a>
        </form>
      </CardContent>
    </Card>
    );
  }
