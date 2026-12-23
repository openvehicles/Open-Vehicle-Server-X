// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef } from "react";
import type { RefObject } from "react";
// Importing the package defines the <altcha-widget> custom element and
// its JSX types (SPEC §9.1: the web UI uses the `altcha` widget 3.9.0,
// npm, MIT, which speaks the ALTCHA v2 challenge format —
// {parameters, signature}, and the payload is the base64 of
// {challenge, solution}; the v1 format and altcha 1.x are not used).
import "altcha";
// The React JSX type of the element ships separately in 3.9.0: this side
// import declares `altcha-widget` for JSX.IntrinsicElements.
import "altcha/types/react";
// The v2 proof of work runs in a web worker. The package's own default
// workers are created from an inlined blob:/data: script, which the CSP
// of §14 (`default-src 'self'`) refuses, so the SHA-256 algorithm is
// re-pointed at the worker file bundled with the app: `?worker&url`
// emits `altcha`'s dist/workers/sha.js as its own same-origin file (a
// plain `?url` would inline the small file as a `data:` URL, which the
// CSP refuses too). SHA-256 is the only algorithm the server's
// challenges use (SPEC §9.1), so it is the only one overridden. The
// specifier is `altcha/workers/sha` without the .js: the package's
// exports map ("./workers/*") appends it itself.
import shaWorkerUrl from "altcha/workers/sha?worker&url";

globalThis.$altcha.algorithms.set("SHA-256", () => new Worker(shaWorkerUrl));

// The widget element as the UI uses it: only `reset` is needed, to start
// a fresh challenge after a refused payload (400 captcha_invalid).
export type CaptchaElement = HTMLElement & { reset?: () => void };

// The widget's chrome (attribution link and logo) is not part of the
// page design. In 3.9.0 those are configuration members, passed as the
// JSON `configuration` attribute.
const WIDGET_CONFIGURATION = JSON.stringify({ hideFooter: true, hideLogo: true });

// The registration CAPTCHA: the widget fetches its v2 challenge from
// `auth.captcha` (the `challenge` attribute, a URL) and reports the
// solved payload (the base64 JSON the server checks) through its
// `verified` event. `ref` receives the widget element so the caller can
// reset it.
export function CaptchaField({ challengeUrl, onPayload, ref }: { challengeUrl: string; onPayload: (payload: string) => void; ref?: RefObject<CaptchaElement | null> })
  {
  const own = useRef<CaptchaElement | null>(null);
  const widget = ref ?? own;
  useEffect(() =>
    {
    const element = widget.current;
    if (!element)
      {
      return;
      }
    const onVerified = (event: Event) =>
      {
      const payload = (event as CustomEvent<{ payload?: unknown }>).detail?.payload;
      if (typeof payload === "string" && payload !== "")
        {
        onPayload(payload);
        }
      };
    element.addEventListener("verified", onVerified);
    return () =>
      {
      element.removeEventListener("verified", onVerified);
      };
    }, [onPayload, widget]);
  return <altcha-widget ref={widget} challenge={challengeUrl} configuration={WIDGET_CONFIGURATION} />;
  }
