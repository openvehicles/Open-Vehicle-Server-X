// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { baseOrigin, uiBase } from "./base";

// SPEC §9.2: a `return_to` is a relative path that starts with `/` and
// not `//`. The server applies the same rule to its own `return_to`
// (auth.oidc.start, auth.oidc.callback); the sign-in page applies it to
// the query parameter. A path may carry a query ("/vehicles?sort=name").
export function safeReturnTo(raw: string | null | undefined): string | null
  {
  if (raw === undefined || raw === null || raw === "")
    {
    return null;
    }
  // A backslash reads as a slash in special-scheme URLs, so "/\evil.test"
  // is scheme-relative like "//evil.test" once the browser parses it.
  if (!raw.startsWith("/") || raw.startsWith("//") || raw.startsWith("/\\"))
    {
    return null;
    }
  return raw;
  }

export type ReturnTarget =
  | { kind: "spa"; path: string }
  | { kind: "leave"; url: string };

// The top-level routes the SPA itself knows (router.ts). A `return_to`
// whose first segment is one of them opens in the SPA; anything else is a
// page the server renders (a forum thread, a support ticket such as
// /support/t/12) and leaves the SPA, whatever `ui_path` is.
const UI_ROUTES = new Set(["sign-in", "app-sign-in", "register", "verify-email", "verify-target", "reset", "password", "account", "admin", "vehicles"]);

// Where a `return_to` should go: a UI path for the SPA router, or an
// absolute URL for `location.assign`. `null` — an absent, empty or
// invalid value — falls back to the usual place after sign-in.
export function returnToTarget(raw: string | null | undefined): ReturnTarget | null
  {
  const path = safeReturnTo(raw);
  if (path === null)
    {
    return null;
    }
  const root = uiBase();
  const rest = root !== "/" && (path === root || path.startsWith(root))
    ? `/${path.slice(root.length)}`
    : path;
  const first = rest.split("?")[0]?.split("/").find((part) => part !== "") ?? "";
  if (first === "" || UI_ROUTES.has(first))
    {
    return { kind: "spa", path: rest };
    }
  return { kind: "leave", url: `${baseOrigin()}${path}` };
  }
