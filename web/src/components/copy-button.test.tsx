// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { CopyButton } from "./copy-button";

// The copy-button suite pins rule 8: the icon-only idle state, the
// "Copied" / "Copy failed" labels and their two-second reset, and the
// polite live region for screen readers.

// Stand-in for navigator.clipboard; afterEach restores the real (absent)
// clipboard, so the stub never leaks between tests.
function stubClipboard(writeText: () => Promise<void>): void
  {
  Object.defineProperty(navigator, "clipboard",
    {
    value: { writeText },
    configurable: true,
    });
  }

afterEach(() =>
  {
  cleanup();
  vi.useRealTimers();
  Object.defineProperty(navigator, "clipboard", { value: undefined, configurable: true });
  });

it("idle button is icon-only with a Copy aria-label", () =>
  {
  stubClipboard(() => Promise.resolve());
  render(<CopyButton value="CAR1" label="the vehicle id" />);
  const button = screen.getByRole("button", { name: "Copy the vehicle id" });
  expect(button.getAttribute("aria-label")).toBe("Copy the vehicle id");
  expect(button.textContent).not.toContain("Copy");
  });

it("shows Copied for 2 s then resets", async () =>
  {
  vi.useFakeTimers();
  stubClipboard(() => Promise.resolve());
  render(<CopyButton value="CAR1" label="the vehicle id" />);
  const button = screen.getByRole("button", { name: "Copy the vehicle id" });
  await act(async () =>
    {
    fireEvent.click(button);
    });
  expect(button.textContent).toContain("Copied");
  // Still shown just before the two seconds are up, gone right after.
  act(() =>
    {
    vi.advanceTimersByTime(1999);
    });
  expect(button.textContent).toContain("Copied");
  act(() =>
    {
    vi.advanceTimersByTime(1);
    });
  expect(button.textContent).not.toContain("Copied");
  expect(screen.getByRole("button", { name: "Copy the vehicle id" })).toBeTruthy();
  });

it("shows Copy failed when the clipboard refuses", async () =>
  {
  vi.useFakeTimers();
  stubClipboard(() => Promise.reject(new Error("denied")));
  render(<CopyButton value="CAR1" label="the vehicle id" />);
  await act(async () =>
    {
    fireEvent.click(screen.getByRole("button", { name: "Copy the vehicle id" }));
    });
  expect(screen.getByRole("button", { name: "Copy the vehicle id" }).textContent).toContain("Copy failed");
  // The failure text also clears after two seconds.
  act(() =>
    {
    vi.advanceTimersByTime(2000);
    });
  expect(screen.getByRole("button", { name: "Copy the vehicle id" }).textContent).not.toContain("Copy failed");
  });

it("announces the result in a polite live region", async () =>
  {
  vi.useFakeTimers();
  stubClipboard(() => Promise.resolve());
  render(<CopyButton value="CAR1" label="the vehicle id" />);
  await act(async () =>
    {
    fireEvent.click(screen.getByRole("button", { name: "Copy the vehicle id" }));
    });
  const live = document.querySelector('[aria-live="polite"]');
  expect(live?.textContent).toContain("Copied");
  });
