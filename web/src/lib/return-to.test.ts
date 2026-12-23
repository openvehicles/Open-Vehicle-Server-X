// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { afterEach, expect, it } from "vitest";
import { returnToTarget, safeReturnTo } from "./return-to";

afterEach(() =>
  {
  document.head.querySelector("base")?.remove();
  });

it("return_to accepts only same-origin relative paths", () =>
  {
  // happy-dom's base origin; the absolute URL of a "leave" target.
  const origin = new URL(document.baseURI).origin;
  // A UI path opens in the SPA.
  expect(returnToTarget("/vehicles/DEMO/shell")).toEqual({ kind: "spa", path: "/vehicles/DEMO/shell" });
  expect(returnToTarget("/account/security")).toEqual({ kind: "spa", path: "/account/security" });
  expect(returnToTarget("/")).toEqual({ kind: "spa", path: "/" });
  // A server page (forum thread, support ticket) leaves the SPA.
  expect(returnToTarget("/support/t/12")).toEqual({ kind: "leave", url: `${origin}/support/t/12` });
  // A path under the UI base (as the server builds its links) is still
  // the SPA route.
  document.head.insertAdjacentHTML("afterbegin", '<base href="http://localhost:3000/app/">');
  expect(returnToTarget("/app/vehicles/DEMO/shell")).toEqual({ kind: "spa", path: "/vehicles/DEMO/shell" });
  expect(returnToTarget("/support/t/12")).toEqual({ kind: "leave", url: `${origin}/support/t/12` });
  document.head.querySelector("base")?.remove();
  // Anything not a same-origin relative path is refused outright.
  expect(safeReturnTo("//evil.test/steal")).toBeNull();
  expect(safeReturnTo("/\\evil.test")).toBeNull();
  expect(safeReturnTo("https://evil.test/x")).toBeNull();
  expect(safeReturnTo("javascript:alert(1)")).toBeNull();
  expect(safeReturnTo("vehicles")).toBeNull();
  expect(safeReturnTo("")).toBeNull();
  expect(safeReturnTo(null)).toBeNull();
  expect(safeReturnTo(undefined)).toBeNull();
  expect(returnToTarget("//evil.test")).toBeNull();
  expect(returnToTarget("mailto:admin@example.org")).toBeNull();
  });
