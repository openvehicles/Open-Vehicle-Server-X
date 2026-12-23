// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the ErrorBoundary: a render error shows the alert (with Reload when
// asked for), and a changed resetKey clears it on navigation.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ErrorBoundary } from "./error-boundary";

// A child that always throws, the trigger the boundary tests render.
function Boom(): never
  {
  throw new Error("boom");
  }

afterEach(() =>
  {
  cleanup();
  });

it("error boundary catches render error", () =>
  {
  vi.spyOn(console, "error").mockImplementation(() =>
    {
    });
  render(
    <ErrorBoundary>
      <Boom />
    </ErrorBoundary>,
  );
  expect(screen.getByRole("alert").textContent).toContain("Something went wrong.");
  cleanup();
  render(
    <ErrorBoundary reload>
      <Boom />
    </ErrorBoundary>,
  );
  expect(screen.getByRole("button", { name: "Reload" })).toBeTruthy();
  });

it("error boundary resets on navigation", () =>
  {
  vi.spyOn(console, "error").mockImplementation(() =>
    {
    });
  const { rerender } = render(
    <ErrorBoundary resetKey="/vehicles/DEMO">
      <Boom />
    </ErrorBoundary>,
  );
  expect(screen.getByRole("alert").textContent).toContain("Something went wrong.");
  rerender(
    <ErrorBoundary resetKey="/vehicles">
      <p>Vehicles</p>
    </ErrorBoundary>,
  );
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByText("Vehicles")).toBeTruthy();
  });
