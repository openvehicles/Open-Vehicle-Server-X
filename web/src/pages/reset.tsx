// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The forgot-password page of the web console: asks for an email or
// username, sends the reset link, and honours the server's passwordReset
// flag.

import { useState } from "react";
import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import type { AuthFlags } from "../session";
import { appUrl } from "../lib/base";

// The reset-request form; renders the closed and check-your-email states.
export function ResetRequest({ onSubmit, go, auth }: { onSubmit: (identifier: string) => Promise<void>; go?: (place: Place) => void; auth?: AuthFlags | null })
  {
  const [identifier, setIdentifier] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);

  // Post the reset request and flip to the check-your-email state.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try
      {
      await onSubmit(identifier);
      setSent(true);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The reset link was not sent."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Review U7: say so up front when the server has password reset closed.
  // Unknown flags never show this note.
  if (auth?.passwordReset === false)
    {
    return (
      <Card className="mx-auto w-full max-w-sm">
        <CardHeader>
          <CardTitle>Reset password</CardTitle>
          <CardDescription>OVMS Server</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">Password reset is not available on this server.</p>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </CardContent>
      </Card>
    );
    }

  if (sent)
    {
    return (
      <Card className="mx-auto w-full max-w-sm">
        <CardHeader>
          <CardTitle>Check your email</CardTitle>
          <CardDescription>OVMS Server</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">If an account exists for that email, a reset link is on its way.</p>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </CardContent>
      </Card>
    );
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Reset password</CardTitle>
        <CardDescription>OVMS Server</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          {/* Review U7: the server accepts a username or an email. */}
          <Label htmlFor="identifier">Email or username</Label>
          <Input id="identifier" autoComplete="email" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={identifier} onChange={(event) => setIdentifier(event.target.value)} />
          {error ? <p className="text-sm text-status-error">{error}</p> : null}
          <Button type="submit" disabled={busy}>Send reset link</Button>
        </form>
        <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
      </CardContent>
    </Card>
  );
  }
