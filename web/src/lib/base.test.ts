// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { afterEach, expect, it } from "vitest";
import { apiUrl, appUrl, uiPathOf } from "./base";

// happy-dom reads `document.baseURI` from a `<base>` element when one is
// present — the same thing the server writes into the index page.
function withBase(href: string): void
  {
  document.head.querySelector("base")?.remove();
  document.head.insertAdjacentHTML("afterbegin", `<base href="${href}">`);
  }

afterEach(() =>
  {
  document.head.querySelector("base")?.remove();
  });

it("appUrl and apiUrl follow the base href", () =>
  {
  withBase("http://ovms.example.org/app/");
  expect(appUrl("/sign-in")).toBe("/app/sign-in");
  expect(appUrl("/vehicles/DEMO/shell")).toBe("/app/vehicles/DEMO/shell");
  expect(uiPathOf("/app/vehicles/DEMO/shell")).toBe("/vehicles/DEMO/shell");
  expect(uiPathOf("/app")).toBe("/");
  // The API stays at the origin; it never moves under the UI base.
  expect(apiUrl("/api/v2/auth/captcha")).toBe("http://ovms.example.org/api/v2/auth/captcha");
  // ui_path = "/" is the default: paths come back as they are.
  withBase("http://ovms.example.org/");
  expect(appUrl("/sign-in")).toBe("/sign-in");
  expect(uiPathOf("/sign-in")).toBe("/sign-in");
  expect(apiUrl("/api/v2/auth/captcha")).toBe("http://ovms.example.org/api/v2/auth/captcha");
  // A base without a trailing slash still builds rooted paths.
  withBase("http://ovms.example.org/app");
  expect(appUrl("/sign-in")).toBe("/app/sign-in");
  });
