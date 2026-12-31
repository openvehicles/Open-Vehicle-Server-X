// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The email-verification landing page the verification email links to:
// posts the one-time token once and shows the verified, invalid or error
// result.

import { useEffect, useRef, useState } from "react";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ApiError, errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import { appUrl } from "../lib/base";

type State = "working" | "verified" | "invalid" | "missing" | "error";

// The verification landing card; posts the token once on mount.
export function VerifyEmail({ onSubmit, go }: { onSubmit: (token: string) => Promise<void>; go?: (place: Place) => void })
  {
  const [token] = useState(() => new URLSearchParams(location.search).get("token") ?? "");
  const [state, setState] = useState<State>(token === "" ? "missing" : "working");
  const [detail, setDetail] = useState<string | null>(null);
  const posted = useRef(false);

  // Review U5: the one-time token leaves the URL as soon as it is read.
  useEffect(() =>
    {
    if (token !== "")
      {
      history.replaceState(null, "", location.pathname);
      }
    }, [token]);

  useEffect(() =>
    {
    if (posted.current || token === "")
      {
      return;
      }
    posted.current = true;
    onSubmit(token).then(() =>
      {
      setState("verified");
      }, (caught: unknown) =>
      {
      if (caught instanceof ApiError && caught.code === "link_token_invalid")
        {
        setState("invalid");
        return;
        }
      setDetail(errorDetail(caught, "The email address was not verified."));
      setState("error");
      });
    }, [onSubmit, token]);

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Verify email</CardTitle>
        <CardDescription>OVMS Server</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {state === "working" ? <p role="status" className="text-sm text-muted-foreground">Verifying your email…</p> : null}
        {state === "verified" ? <p role="status" className="text-sm text-status-ok">Your email is verified. You can sign in now.</p> : null}
        {/* SPEC §33.3: the verification mail does not know about the app. */}
        {state === "verified" ? <p className="text-sm text-muted-foreground">If you came from the app, return to it and sign in.</p> : null}
        {state === "missing" ? <p className="text-sm text-muted-foreground">This page needs the verification link from your email.</p> : null}
        {state === "invalid" ? <p className="text-sm text-status-error">This link is not valid. It may have expired or already been used.</p> : null}
        {state === "error" && detail ? <p className="text-sm text-status-error">{detail}</p> : null}
        {state === "working" ? null : (
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Sign in</a>
        )}
      </CardContent>
    </Card>
  );
  }
