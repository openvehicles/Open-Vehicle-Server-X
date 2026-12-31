// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The browser sign-in page of the OVMS-X app (SPEC §33.3). A query the
// server would refuse shows the invalid-request card and no buttons. The
// shell shows a signed-out visitor the sign-in form at this same address,
// with `AppCancel` under it. A signed-in user sees the approval card here.
// Continue and Cancel call `auth.app.authorize`; the page then goes to
// `redirect_to` with `window.location.assign` (the address uses a custom
// scheme), and the approval card also shows it as a link.

import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ApiError, errorDetail, rest } from "../rpc";

// The query the app put on this page (SPEC §33.3).
function pageQuery(query: string): { redirect: string; state: string; challenge: string }
  {
  const params = new URLSearchParams(query);
  return {
    redirect: params.get("redirect") ?? "",
    state: params.get("state") ?? "",
    challenge: params.get("code_challenge") ?? "",
    };
  }

// Whether the page's query is a request the server would accept (SPEC
// §33.3): a `redirect`, a `state` of 1 to 512 characters, and a
// `code_challenge` of 43 base64url characters. Anything else shows the
// invalid-request card, and the app gets no redirect.
function queryValid(query: { redirect: string; state: string; challenge: string }): boolean
  {
  const challenge = query.challenge;
  const challengeOk = challenge.length === 43
    && [...challenge].every((char) =>
      {
      const code = char.charCodeAt(0);
      return (code >= 0x41 && code <= 0x5a) || (code >= 0x61 && code <= 0x7a) || (code >= 0x30 && code <= 0x39) || char === "-" || char === "_";
      });
  return query.redirect !== "" && query.state.length >= 1 && query.state.length <= 512 && challengeOk;
  }

// Whether this query of the page is a request the server would accept.
export function appRequestValid(query: string): boolean
  {
  return queryValid(pageQuery(query));
  }

// `auth.app.authorize`: the address the browser goes to. Throws a sentence
// for the user.
async function authorize(query: string, approve: boolean): Promise<string>
  {
  const { redirect, state, challenge } = pageQuery(query);
  let answer;
  try
    {
    answer = await rest("POST", "/api/v2/auth/app/authorize",
      {
      redirect,
      state,
      code_challenge: challenge,
      approve,
      });
    }
  catch (caught)
    {
    throw new Error(caught instanceof ApiError && caught.code === "app_redirect_invalid"
      ? "This sign-in request is not valid."
      : errorDetail(caught, "The sign-in request failed."));
    }
  const row = answer && typeof answer === "object" && !Array.isArray(answer) ? answer : {};
  if (typeof row.redirect_to !== "string" || row.redirect_to === "")
    {
    throw new Error("The server did not return an address for the app.");
    }
  return row.redirect_to;
  }

// Cancel for a visitor who is not signed in: back to the app, which gets
// `access_denied`. `query` is the app's request; the visitor can be on the
// registration or reset page by now.
export function AppCancel({ query }: { query: string })
  {
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  async function cancel()
    {
    setBusy(true);
    setError(null);
    try
      {
      window.location.assign(await authorize(query, false));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The sign-in request failed."));
      }
    finally
      {
      setBusy(false);
      }
    }
  return (
    <div className="flex flex-col items-center gap-2">
      <Button type="button" variant="ghost" disabled={busy} onClick={() => void cancel()}>Cancel</Button>
      {error !== null ? <p role="alert" className="text-sm text-status-error">{error} Close this page to go back to the app.</p> : null}
    </div>
    );
  }

// The approval card of SPEC §33.3.
export function AppSignIn({ username, onSignOut }: { username: string; onSignOut: () => Promise<void> })
  {
  const [query] = useState(() => location.search);
  const valid = appRequestValid(query);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [returnTo, setReturnTo] = useState<string | null>(null);
  const returnRef = useRef<HTMLAnchorElement | null>(null);

  useEffect(() =>
    {
    // SPEC §33.3: the keyboard focus follows the return link, so the user
    // can go straight back to the app.
    if (returnTo !== null)
      {
      returnRef.current?.focus();
      }
    }, [returnTo]);

  // Continue or Cancel: the server answers `redirect_to`. The click
  // handler assigns it, because the address uses a custom scheme.
  async function decide(approve: boolean)
    {
    setBusy(true);
    setError(null);
    try
      {
      const target = await authorize(query, approve);
      setReturnTo(target);
      window.location.assign(target);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The sign-in request failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC §33.3: sign the web session out. The shell comes back to this
  // address, which then shows the sign-in form.
  async function anotherAccount()
    {
    setBusy(true);
    setError(null);
    try
      {
      await onSignOut();
      }
    catch (caught)
      {
      setError(errorDetail(caught, "Sign-out failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // SPEC §33.3: a query the server would refuse shows the invalid-request
  // card and no buttons; the app gets no redirect from it.
  if (!valid)
    {
    return (
      <p role="alert" className="mx-auto max-w-sm p-6 text-status-error">
        This sign-in request is not valid. Go back to the app and try again.
      </p>
      );
    }

  return (
    <Card className="mx-auto w-full max-w-sm">
      <CardHeader>
        <CardTitle>Sign in to OVMS-X as {username}?</CardTitle>
        <CardDescription>The app will use your account on this server. Continue only if you started this from the app.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {error !== null ? <p role="alert" className="text-sm text-status-error">{error}</p> : null}
        {returnTo !== null ? (
          <a ref={returnRef} href={returnTo} className="text-sm text-link underline-offset-4 hover:underline">Return to the app</a>
        ) : (
          <>
            <Button type="button" disabled={busy} onClick={() => void decide(true)}>Continue</Button>
            <Button type="button" variant="outline" disabled={busy} onClick={() => void decide(false)}>Cancel</Button>
            <button
              type="button"
              className="self-start text-sm text-link underline-offset-4 hover:underline"
              disabled={busy}
              onClick={() => void anotherAccount()}
            >
              Use another account
            </button>
          </>
        )}
      </CardContent>
    </Card>
  );
  }
