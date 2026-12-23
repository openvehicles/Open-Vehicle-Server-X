// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef, useState } from "react";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ApiError, errorDetail } from "../rpc";
import { navClick, type Place } from "../router";
import { appUrl } from "../lib/base";

type State = "working" | "confirmed" | "invalid" | "missing" | "error";

// SPEC §11, §15, §25 decision 21: the confirmation link of an email
// notification target lands here. The page calls `push.email.verify` once
// and shows the result. The token leaves the address bar as soon as it is
// read, as the other one-time links do.
export function VerifyTarget({ onSubmit, go }: { onSubmit: (token: string) => Promise<void>; go?: (place: Place) => void })
  {
  const [token] = useState(() => new URLSearchParams(location.search).get("token") ?? "");
  const [state, setState] = useState<State>(token === "" ? "missing" : "working");
  const [detail, setDetail] = useState<string | null>(null);
  const posted = useRef(false);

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
      setState("confirmed");
      }, (caught: unknown) =>
      {
      if (caught instanceof ApiError && caught.code === "link_token_invalid")
        {
        setState("invalid");
        return;
        }
      setDetail(errorDetail(caught, "The address was not confirmed."));
      setState("error");
      });
    }, [onSubmit, token]);

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Confirm email</CardTitle>
        <CardDescription>OVMS Server</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {state === "working" ? <p role="status" className="text-sm text-muted-foreground">Confirming the address…</p> : null}
        {state === "confirmed" ? <p role="status" className="text-sm text-status-ok">Email confirmed. Notifications will now be sent to this address.</p> : null}
        {state === "missing" ? <p className="text-sm text-muted-foreground">This page needs the confirmation link from the email.</p> : null}
        {state === "invalid" ? <p className="text-sm text-status-error">This link is not valid or has expired. Ask the vehicle owner to resend it.</p> : null}
        {state === "error" && detail ? <p className="text-sm text-status-error">{detail}</p> : null}
        {state === "working" ? null : (
          <a href={appUrl("/sign-in")} className="text-sm text-link underline-offset-4 hover:underline" onClick={navClick(go, { name: "sign-in" })}>Sign in</a>
        )}
      </CardContent>
    </Card>
  );
  }
