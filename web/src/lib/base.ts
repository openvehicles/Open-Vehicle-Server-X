// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The server serves the UI, its assets and its routes under `[http]
// ui_path` and writes a matching `<base href>` into the index page
// (SPEC §12, §15). Everything the UI links to goes through these helpers:
// `appUrl` for a UI route (router paths, anchors, pushState), `apiUrl`
// for an API path — the API always sits at the origin and never moves
// with the UI.

// The origin of the base, or "" when the document has no usable base
// (tests, `about:blank`). An empty origin keeps relative paths, which
// resolve against the document as before.
export function baseOrigin(): string
  {
  try
    {
    const base = new URL(document.baseURI);
    if (base.protocol === "http:" || base.protocol === "https:")
      {
      return base.origin;
      }
    }
  catch
    {
    }
  return "";
  }

// The base path with a trailing slash: "/app/" for a `<base
// href="/app/">` (what the server writes for ui_path "/app/"), "/" for
// the root. A page without a <base> element — development, tests — sits
// at the root, whatever its own path is: document.baseURI alone would
// mistake a deep page URL ("/vehicles/DEMO") for the base.
export function uiBase(): string
  {
  const declared = document.querySelector("head base[href]");
  if (declared === null)
    {
    return "/";
    }
  try
    {
    const path = new URL(declared.getAttribute("href") ?? "/", baseOrigin() || "http://localhost/").pathname;
    return path.endsWith("/") ? path : `${path}/`;
    }
  catch
    {
    return "/";
    }
  }

// A UI path ("/sign-in") as the same-origin path under the base:
// "/app/sign-in" under `<base href="/app/">`, unchanged at the root.
// A path is all an anchor or a pushState needs.
export function appUrl(path: string): string
  {
  const root = uiBase();
  return `${root === "/" ? "" : root.slice(0, -1)}${path}`;
  }

// An API path ("/api/v2/auth/captcha") as a URL: always at the origin,
// never under the UI base.
export function apiUrl(path: string): string
  {
  return `${baseOrigin()}${path}`;
  }

// A location pathname ("/app/vehicles/DEMO") as the UI path the router
// knows ("/vehicles/DEMO"). A pathname outside the base comes back
// unchanged.
export function uiPathOf(pathname: string): string
  {
  const root = uiBase();
  if (root === "/")
    {
    return pathname;
    }
  if (pathname === root || pathname === root.slice(0, -1))
    {
    return "/";
    }
  if (pathname.startsWith(root))
    {
    return `/${pathname.slice(root.length)}`;
    }
  return pathname;
  }
