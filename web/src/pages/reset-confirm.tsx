// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The choose-a-new-password page the reset email links to: reads the
// one-time token from the URL, posts the change, and handles spent or
// invalid links.

import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ApiError, errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import { appUrl } from "../lib/base";

// The reset-confirmation form; a missing token shows the needs-link state.
export function ResetConfirm({ onSubmit, go, signedIn }: { onSubmit: (token: string, password: string) => Promise<void>; go: (place: Place) => void; signedIn?: boolean })
  {
  const [token] = useState(() => new URLSearchParams(location.search).get("token") ?? "");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [errors, setErrors] = useState<string[]>([]);
  const [spent, setSpent] = useState(false);
  const [busy, setBusy] = useState(false);

  // Review U5: the one-time token leaves the URL as soon as it is read.
  useEffect(() =>
    {
    if (token !== "")
      {
      history.replaceState(null, "", location.pathname);
      }
    }, [token]);

  // Validate the two passwords, then change it and route per sign-in state.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (password.length < 10)
      {
      setErrors(["The password must be at least 10 characters."]);
      setSpent(false);
      return;
      }
    if (password !== confirm)
      {
      setErrors(["The two passwords do not match."]);
      setSpent(false);
      return;
      }
    setBusy(true);
    setErrors([]);
    setSpent(false);
    try
      {
      await onSubmit(token, password);
      toast.success("Password changed.", { description: "Sign in with your new password." });
      // Review U2: a signed-in user who arrived with a reset link stays in the app.
      go(signedIn ? { name: "account", tab: "profile" } : { name: "sign-in" });
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.code === "link_token_invalid")
        {
        setErrors(["This link is not valid. It may have expired or already been used."]);
        return;
        }
      // Review U1: the server can reject the password and spend the link in the
      // same breath. Show its field errors and offer a fresh link.
      if (caught instanceof ApiError && caught.status === 400 && caught.code === "validation")
        {
        setErrors(caught.errors.length > 0 ? caught.errors.map((item) => item.detail) : [errorDetail(caught, "The password was not changed.")]);
        setSpent(true);
        return;
        }
      setErrors([errorDetail(caught, "The password was not changed.")]);
      }
    finally
      {
      setBusy(false);
      }
    }

  if (token === "")
    {
    return (
      <Card className="mx-auto w-full max-w-sm">
        <CardHeader>
          <CardTitle>Reset password</CardTitle>
          <CardDescription>OVMS Server</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">This page needs the link from your password reset email.</p>
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
        </CardContent>
      </Card>
    );
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Choose a new password</CardTitle>
        <CardDescription>OVMS Server</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
          <Label htmlFor="password">New password</Label>
          {/* The contract caps the password at 1024 characters (PasswordResetConfirmRequest). */}
          <Input id="password" type="password" autoComplete="new-password" maxLength={1024} aria-describedby="password-hint" value={password} onChange={(event) => setPassword(event.target.value)} />
          <p id="password-hint" className="text-sm text-muted-foreground">At least 10 characters.</p>
          <Label htmlFor="confirm">Confirm password</Label>
          <Input id="confirm" type="password" autoComplete="new-password" maxLength={1024} value={confirm} onChange={(event) => setConfirm(event.target.value)} />
          {password !== "" && confirm !== "" && password !== confirm ? <p className="text-sm text-status-error">The passwords do not match.</p> : null}
          {errors.length > 0 ? (
            <div className="flex flex-col gap-1">
              {errors.map((detail, index) => <p key={index} className="text-sm text-status-error">{detail}</p>)}
            </div>
          ) : null}
          {spent ? (
            <div className="flex flex-col gap-1">
              <p className="text-sm text-muted-foreground">This link may have been spent by the failed attempt.</p>
              <a href={appUrl("/reset")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "reset" })}>Request a new link</a>
            </div>
          ) : null}
          <Button type="submit" disabled={busy || password === "" || password !== confirm}>Save</Button>
        </form>
        <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Back to sign in</a>
      </CardContent>
    </Card>
  );
  }