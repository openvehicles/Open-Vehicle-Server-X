// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { RelativeTime } from "./relative-time";
import { absoluteTime, exactTime, formatDuration, relativePhrase } from "../lib/time";

// The relative-time suite pins the shared time helpers of rule 9: the
// absolute and duration formats, the relative phrases (ago and since,
// with the one-minute clamp), the rendered `<time>` with its tooltip,
// the shared tick, and the empty text for an absent moment.

afterEach(() =>
  {
  cleanup();
  vi.useRealTimers();
  });

it("the absolute time is one format, and a duration drops its leading zeros", () =>
  {
  expect(absoluteTime("2026-12-17T11:30:04Z")).toMatch(/^\d{2} Dec 2026, \d{2}:30$/);
  expect(absoluteTime("not a time")).toBe("");
  expect(formatDuration(92)).toBe("1 min 32 s");
  expect(formatDuration(3 * 3600 + 5 * 60)).toBe("3 h 5 min");
  expect(formatDuration(2 * 86400 + 4 * 3600)).toBe("2 d 4 h");
  expect(formatDuration(0)).toBe("0 s");
  expect(formatDuration(187200)).toBe("2 d 4 h");
  expect(formatDuration(92)).not.toContain("0 d");
  });

it("phrases: just now, minutes, hours, days ago", () =>
  {
  const now = Date.parse("2026-12-13T10:02:00Z");
  expect(relativePhrase("2026-12-13T10:02:02Z", now, "ago")).toBe("just now");
  expect(relativePhrase("2026-12-13T10:01:00Z", now, "ago")).toBe("1 min ago");
  expect(relativePhrase("2026-12-13T07:02:00Z", now, "ago")).toBe("3 h ago");
  expect(relativePhrase("2026-12-11T10:02:00Z", now, "ago")).toBe("2 d ago");
  expect(relativePhrase("2026-12-13T10:04:00Z", now, "ago")).toBe("in 2 min");
  expect(relativePhrase("2026-12-13T10:02:00Z", now, "since")).toBe("just now");
  expect(relativePhrase("2026-12-13T07:02:00Z", now, "since")).toBe("3 h");
  });

it("renders the phrase and the exact time in the tooltip", async () =>
  {
  // Real timers: the tooltip opens on hover, which needs the browser's
  // own event timing. The moment sits safely inside the "3 h" band.
  const at = new Date(Date.now() - (3 * 60 + 10) * 60 * 1000).toISOString();
  const user = userEvent.setup();
  render(<RelativeTime at={at} />);
  const el = screen.getByText("3 h ago");
  expect(el.tagName).toBe("TIME");
  expect(el.getAttribute("dateTime")).toBe(at);
  expect(el.getAttribute("title")).toBe(exactTime(at));
  await user.hover(el);
  const tooltip = await screen.findByText(exactTime(at));
  expect(tooltip.tagName).not.toBe("TIME");
  });

it("an absent time shows the empty text", () =>
  {
  render(<RelativeTime at={null} empty="Never" />);
  expect(screen.getByText("Never")).toBeTruthy();
  cleanup();
  render(<RelativeTime at={undefined} />);
  expect(screen.getByText("—")).toBeTruthy();
  cleanup();
  render(<RelativeTime at="not a time" empty="Never" />);
  expect(screen.getByText("Never")).toBeTruthy();
  });

it("re-renders on the shared tick", async () =>
  {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-12-13T10:02:00Z"));
  render(<RelativeTime at="2026-12-13T10:01:30Z" />);
  expect(screen.getByText("30 s ago")).toBeTruthy();
  await vi.advanceTimersByTimeAsync(30000);
  expect(screen.getByText("1 min ago")).toBeTruthy();
  });

it("recent time is just now not future", () =>
  {
  // A moment a few seconds old used to read "in 10 s": the shared clock
  // was quantised down to the last 30 s boundary, so "now" sat in the past.
  const at = new Date(Date.now() - 10_000).toISOString();
  render(<RelativeTime at={at} />);
  expect(screen.getByText("10 s ago")).toBeTruthy();
  expect(screen.queryByText(/^in /)).toBeNull();
  });

it("skew up to a minute clamps", () =>
  {
  const now = Date.parse("2026-12-13T10:02:00Z");
  // The server clock a little ahead of ours is still "just now".
  expect(relativePhrase("2026-12-13T10:02:45Z", now, "ago")).toBe("just now");
  expect(relativePhrase("2026-12-13T10:03:00Z", now, "ago")).toBe("just now");
  // A real future moment, past the minute, still says "in".
  expect(relativePhrase("2026-12-13T10:04:00Z", now, "ago")).toBe("in 2 min");
  render(<RelativeTime at="2026-12-13T10:02:40Z" now={now} />);
  expect(screen.getByText("just now")).toBeTruthy();
  });
