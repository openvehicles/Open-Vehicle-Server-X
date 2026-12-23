// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Tests for the location map's dark-mode tile filter: the filter lands on
// Leaflet's tile pane only, applies in dark mode, and follows a live theme
// switch without a reload.

import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { LocationMap } from "./location-map";

vi.mock("../../../rpc", () => ({ rest: () => Promise.resolve({}) }));

const TILE_URL = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
const ATTRIBUTION = "© OpenStreetMap contributors";

// The Leaflet tile pane element, or null before the async map build ends.
function tilePane(): HTMLElement | null
  {
  return document.querySelector(".leaflet-tile-pane");
  }

afterEach(() =>
  {
  cleanup();
  document.documentElement.classList.remove("dark");
  });

// Round ui7, item 2: in light mode the tile pane carries no filter.
it("the tile pane is unfiltered in light mode", async () =>
  {
  document.documentElement.classList.remove("dark");
  render(<LocationMap lat={51.5} lon={-0.12} tileUrl={TILE_URL} attribution={ATTRIBUTION} />);
  await waitFor(() => expect(tilePane()).not.toBeNull());
  expect(tilePane()!.style.filter).toBe("");
  });

// Dark mode applies the usual tile filter on the tile pane only, and a
// live theme switch flips it without a reload.
it("the tile pane is filtered in dark mode and follows the theme switch live", async () =>
  {
  document.documentElement.classList.add("dark");
  const { unmount } = render(<LocationMap lat={51.5} lon={-0.12} tileUrl={TILE_URL} attribution={ATTRIBUTION} />);
  await waitFor(() =>
    {
    expect(tilePane()).not.toBeNull();
    expect(tilePane()!.style.filter).toBe("invert(1) hue-rotate(180deg) brightness(0.95) contrast(0.9)");
    });
  // The filter lands on the tile pane only: the marker pane and the
  // attribution button keep their theme-aware colours.
  const markerPane = document.querySelector(".leaflet-marker-pane") as HTMLElement | null;
  const attribution = document.querySelector("button[aria-label='Map attribution']") as HTMLElement | null;
  expect(markerPane?.style.filter ?? "").toBe("");
  expect(attribution?.style.filter ?? "").toBe("");
  // Live flip back to light: the filter is removed, no reload.
  document.documentElement.classList.remove("dark");
  await waitFor(() => expect(tilePane()!.style.filter).toBe(""));
  document.documentElement.classList.add("dark");
  await waitFor(() => expect(tilePane()!.style.filter).not.toBe(""));
  unmount();
  });
