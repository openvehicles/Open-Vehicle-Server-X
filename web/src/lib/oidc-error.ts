// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";

// Round w5 / review-2 decision (contract commit 558715c, SPEC §9.2): a
// failed OIDC callback answers 302 to `return_to` — or to `/` when
// `return_to` is absent — with an `oidc_error` query parameter carrying the
// problem code. The browser therefore lands on a page of this app, never on
// a raw problem document. The UI maps the codes it knows (every name comes
// from the contract's ProblemCode list), shows a friendly inline message,
// and strips the parameter so a reload or a shared URL does not repeat it.
const GENERIC = "The OIDC sign-in failed. Please try again, or sign in with your password.";

const MESSAGES: { [code: string]: string } = {
  oidc_failed: GENERIC,
  email_not_verified: "The provider says the email address is not verified, so this server cannot sign you in with it. Verify the address with the provider, or sign in with your password.",
  registration_closed: "This server is not accepting new registrations, so the OIDC sign-in could not create an account. Sign in with an existing account instead.",
};

// The friendly sentence for an oidc_error code; an unknown code gets the
// generic line, null means there is no error at all.
export function oidcErrorText(code: string | null): string | null
  {
  if (code === null)
    {
    return null;
    }
  return MESSAGES[code] ?? GENERIC;
}

// The code is read once per mount with a pure initializer (safe under
// StrictMode's double render) and stripped in an effect afterwards — the
// pattern reset-confirm uses for its one-time token. Only the `oidc_error`
// member leaves the URL; every other query member stays.
export function useOidcError(): string | null
  {
  const [code] = useState(() => new URLSearchParams(location.search).get("oidc_error"));
  useEffect(() =>
    {
    if (code === null)
      {
      return;
      }
    const params = new URLSearchParams(location.search);
    params.delete("oidc_error");
    const query = params.toString();
    history.replaceState(null, "", `${location.pathname}${query === "" ? "" : `?${query}`}${location.hash}`);
    }, [code]);
  return oidcErrorText(code);
  }