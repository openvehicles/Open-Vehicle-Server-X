// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins clientIdentity over real User-Agent strings: the common browsers
// and systems, and the "Web browser" fallback.

import { expect, it } from "vitest";
import { clientIdentity } from "./user-agent";

const SAFARI = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
const CHROME = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const EDGE = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const FIREFOX = "Mozilla/5.0 (X11; Linux x86_64; rv:134.0) Gecko/20100101 Firefox/134.0";
const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
const ANDROID = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

it("reads the browser and the operating system", () =>
  {
  expect(clientIdentity(SAFARI).label).toBe("Safari on macOS");
  expect(clientIdentity(CHROME).label).toBe("Chrome on Windows");
  expect(clientIdentity(EDGE).label).toBe("Edge on Windows");
  expect(clientIdentity(FIREFOX).label).toBe("Firefox on Linux");
  expect(clientIdentity(IPHONE).label).toBe("Safari on iOS");
  expect(clientIdentity(ANDROID).label).toBe("Chrome on Android");
  });

it("an unrecognised agent reads as a web browser", () =>
  {
  expect(clientIdentity("OVMS/3.0 (custom)").label).toBe("Web browser");
  expect(clientIdentity("").label).toBe("Web browser");
  });

it("a known browser without a known system keeps the browser name", () =>
  {
  expect(clientIdentity("Mozilla/5.0 Firefox/134.0").label).toBe("Firefox");
  });
