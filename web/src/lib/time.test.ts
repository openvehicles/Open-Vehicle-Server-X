// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { expect, it } from "vitest";
import { relativePhrase } from "./time";

// 208 days, 3 hours, 5 minutes and 45 seconds back, all from one clock.
const NOW = Date.parse("2026-12-19T12:00:00Z");
const days208 = new Date(NOW - 208 * 86400_000).toISOString();
const hours3 = new Date(NOW - 3 * 3600_000).toISOString();
const minutes5 = new Date(NOW - 5 * 60_000).toISOString();
const seconds45 = new Date(NOW - 45_000).toISOString();

// Round ui7, item 8: the offline alert spells the unit out ("208 days");
// the short form ("208 d") stays the default everywhere else.
it("relativePhrase spells the units out when words is set", () =>
  {
  expect(relativePhrase(days208, NOW, "since", true)).toBe("208 days");
  expect(relativePhrase(hours3, NOW, "since", true)).toBe("3 hours");
  expect(relativePhrase(minutes5, NOW, "since", true)).toBe("5 minutes");
  expect(relativePhrase(seconds45, NOW, "since", true)).toBe("45 seconds");
  // 24 h and 36 h still read as hours, as the short form does; the day
  // begins at two days (48 h), as in the short form.
  expect(relativePhrase(new Date(NOW - 24 * 3600_000).toISOString(), NOW, "since", true)).toBe("24 hours");
  expect(relativePhrase(new Date(NOW - 36 * 3600_000).toISOString(), NOW, "since", true)).toBe("36 hours");
  expect(relativePhrase(new Date(NOW - 2 * 86400_000).toISOString(), NOW, "since", true)).toBe("2 days");
  });

it("relativePhrase keeps the short form by default and still says ago", () =>
  {
  expect(relativePhrase(days208, NOW, "since")).toBe("208 d");
  expect(relativePhrase(minutes5, NOW, "since")).toBe("5 min");
  expect(relativePhrase(days208, NOW, "ago", true)).toBe("208 days ago");
  expect(relativePhrase(days208, NOW, "ago")).toBe("208 d ago");
  });
