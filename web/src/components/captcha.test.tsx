// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { RefObject } from "react";
import { CaptchaField, type CaptchaElement } from "./captcha";

afterEach(() => cleanup());

// SPEC §9.1, contract `auth.captcha`: the widget fetches its challenge
// from the v2 endpoint and reports the solved v2 payload (the base64 of
// {challenge: {parameters, signature}, solution: {counter, derivedKey}})
// through its `verified` event. The v1 format is not used.
const V2_PAYLOAD = "eyJjaGFsbGVuZ2UiOnsicGFyYW1ldGVycyI6eyJhbGdvcml0aG0iOiJTSEEtMjU2IiwiY29zdCI6MTAwLCJleHBpcmVzQXQiOjQxMDI0NDQ4MDAsImtleUxlbmd0aCI6MzIsImtleVByZWZpeCI6IjAwIiwibm9uY2UiOiIwMDAxMDIwMzA0MDUwNjA3MDgwOTBhMGIwYzBkMGUwZiIsInNhbHQiOiJmMGUxZDJjM2I0YTU5Njg3Nzg2OTVhNGIzYzJkMWUwZiJ9LCJzaWduYXR1cmUiOiIyM2IzZjVkM2UzODhlZmM5YTFiNmU5MDE1MzU4YmUwYzJlNGZiMTE2NDZmOTAxYmRlNmI2YmU1ZTMyNDcwMTgzIn0sInNvbHV0aW9uIjp7ImNvdW50ZXIiOjEwOTksImRlcml2ZWRLZXkiOiIwMDg2NWIwMDJlOWI4MjJiZjliOGY5YWI0ZjYwZGI3ZjY5ZmU3YzVlNjRlODY4OTY0MjljY2NhMzVhYjhiOTc4In19";

it("captcha widget uses v2 challenge and payload", () =>
  {
  const payloadSeen: string[] = [];
  const ref = { current: null } as RefObject<CaptchaElement | null>;
  render(<CaptchaField challengeUrl="/api/v2/auth/captcha" onPayload={(payload) => payloadSeen.push(payload)} ref={ref} />);

  const widget = document.querySelector("altcha-widget");
  const element = widget as HTMLElement & { challenge?: string; configuration?: string };
  expect(element).not.toBeNull();
  // The challenge comes from `auth.captcha`, the v2 endpoint, on the
  // `challenge` member (altcha 3.9.0; `challengeurl` was 1.x). React
  // sets it as a property: the element class defines it.
  expect(element.challenge).toBe("/api/v2/auth/captcha");
  // The widget chrome is off through the `configuration` member.
  expect(JSON.parse(element.configuration ?? "{}")).toEqual({ hideFooter: true, hideLogo: true });
  // The element is exposed for a reset after a refused payload.
  expect(ref.current).toBe(widget);

  // The solved v2 payload rides out unchanged through `verified`.
  widget?.dispatchEvent(new CustomEvent("verified", { detail: { payload: V2_PAYLOAD } }));
  expect(payloadSeen).toEqual([V2_PAYLOAD]);
  // A malformed detail is ignored, never forwarded.
  widget?.dispatchEvent(new CustomEvent("verified", { detail: { payload: 42 } }));
  expect(payloadSeen).toEqual([V2_PAYLOAD]);
  });

it("captcha widget keeps its worker same-origin", () =>
  {
  // The CSP of SPEC §14 (`default-src 'self'`) refuses the package's
  // default blob:/data: workers, so the SHA-256 algorithm must be
  // registered against the worker file bundled with the app.
  const created: string[] = [];
  const original = window.Worker;
  class WorkerStub
    {
    url: string;
    constructor(url: string)
      {
      this.url = url;
      created.push(url);
      }
    }
  window.Worker = WorkerStub as unknown as typeof Worker;
  try
    {
    const factory = globalThis.$altcha.algorithms.get("SHA-256");
    expect(factory).toBeDefined();
    const worker = factory?.() as unknown as WorkerStub;
    expect(created).toEqual([worker.url]);
    // Same-origin bundled file, never a blob: or data: worker.
    expect(worker.url.startsWith("blob:")).toBe(false);
    expect(worker.url.startsWith("data:")).toBe(false);
    }
  finally
    {
    window.Worker = original;
    }
  });
