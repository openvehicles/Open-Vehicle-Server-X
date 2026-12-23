// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { FriendlyTime } from "./friendly-time";
import { friendlyAge, friendlyDate } from "../lib/time";

// The shared time format of the forum and support pages (SPEC 26.12
// "Times"): relative words under 30 days, the date from 30 days (this
// year's without the year), and the full date-time in the title.

afterEach(cleanup);

// A fixed clock: Wednesday, 16 December 2026, 12:00 local.
const NOW = new Date(2026, 11, 16, 12, 0, 0).getTime();

// An ISO moment `daysAgo` days (plus hours and minutes) before NOW.
function iso(daysAgo: number, hours = 0, minutes = 0): string
  {
  const at = new Date(NOW - ((daysAgo * 24 + hours) * 60 + minutes) * 60_000);
  return at.toISOString();
  }

it("friendlyAge says the words under 30 days", () =>
  {
  expect(friendlyAge(iso(0, 0, 1), NOW)).toBe("1 minute ago");
  expect(friendlyAge(iso(0, 3, 0), NOW)).toBe("3 hours ago");
  expect(friendlyAge(iso(3, 0, 0), NOW)).toBe("3 days ago");
  expect(friendlyAge(iso(29, 0, 0), NOW)).toBe("29 days ago");
  });

it("friendlyAge is empty from 30 days", () =>
  {
  expect(friendlyAge(iso(30, 0, 0), NOW)).toBe("");
  expect(friendlyAge(iso(208, 0, 0), NOW)).toBe("");
  });

it("friendlyDate says the date, this year's without the year", () =>
  {
  expect(friendlyDate(iso(45, 0, 0), NOW)).toBe("1 Nov");
  expect(friendlyDate("2024-12-07T09:30:00Z", NOW)).toBe("7 Dec 2024");
  expect(friendlyDate("", NOW)).toBe("");
  });

it("FriendlyTime renders the phrase with the full date-time in the title", () =>
  {
  const at = iso(3, 2, 0);
  render(<FriendlyTime at={at} now={NOW} />);
  const time = screen.getByText("3 days ago");
  expect(time.tagName).toBe("TIME");
  expect(time.getAttribute("title")).toMatch(/^\d{2} \w{3} \d{4}, \d{2}:\d{2}:\d{2}$/);
  });

it("FriendlyTime renders the date when the moment is 30 days old or more", () =>
  {
  const at = new Date(NOW - 45 * 86_400_000).toISOString();
  render(<FriendlyTime at={at} now={NOW} />);
  const time = screen.getByText(/\d{1,2} \w{3}/);
  expect(time.tagName).toBe("TIME");
  });

it("FriendlyTime shows its empty text for an absent time", () =>
  {
  render(<FriendlyTime at={null} empty="Never" now={NOW} />);
  expect(screen.getByText("Never")).toBeTruthy();
  });
