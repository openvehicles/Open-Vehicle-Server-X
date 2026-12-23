// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { readMetrics } from "../../../lib/metrics";
import type { Row } from "../../../rpc";
import { LocationCard } from "./location-card";

// The card reads `api.get` once for the map. The default is a server that
// has the map off (`map: null`); a test that wants tiles sets its own.
const rest = vi.hoisted(() => vi.fn((): Promise<unknown> => Promise.resolve({ map: null })));

vi.mock("../../../rpc", () => ({ rest }));

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  rest.mockResolvedValue({ map: null });
  });

// The map is a lazy chunk (`location-card.tsx`: Leaflet and its CSS load
// with the map, not with the page) and the tile test observes it through
// a 1000 ms poll window. The first import — Leaflet is a large chunk —
// can outlast that window when the suite runs beside the cargo gates,
// so the module is loaded here, before any test's assertion window (the
// w4 house pattern).
beforeAll(async () =>
  {
  await import("./location-map");
  });

// Builds metric rows from a name/value map, with a fixed `updated`
// timestamp and no stale flag.
function rowsWith(values: Record<string, string | number | boolean>): Row[]
  {
  return Object.entries(values).map(([name, value]) =>
    ({
    name,
    value: String(value),
    updated: "2026-12-17T10:00:00Z",
    stale: false,
    }));
  }

it("links to OpenStreetMap with lat/lon", () =>
  {
  render(<LocationCard m={readMetrics(rowsWith({ "v.p.latitude": 51.5074, "v.p.longitude": -0.1278 }))} />);
  const link = screen.getByRole("link", { name: "Open in OpenStreetMap" });
  expect(link.getAttribute("href")).toBe("https://www.openstreetmap.org/?mlat=51.5074&mlon=-0.1278#map=16/51.5074/-0.1278");
  const google = screen.getByRole("link", { name: "Open in Google Maps" });
  expect(google.getAttribute("href")).toBe("https://maps.google.com/?q=51.5074,-0.1278");
  });

it("no tile or iframe element when the map is off", () =>
  {
  const { container } = render(<LocationCard m={readMetrics(rowsWith({ "v.p.latitude": 51.5, "v.p.longitude": -0.12 }))} />);
  expect(container.querySelector("iframe")).toBeNull();
  expect(container.querySelector("[data-location-map]")).toBeNull();
  });

it("hidden without coordinates", () =>
  {
  const { container } = render(<LocationCard m={readMetrics(rowsWith({ "v.p.latitude": 51.5 }))} />);
  expect(container.innerHTML).toBe("");
  });

it("shows the distance to the valet point when it is reported", () =>
  {
  render(
    <LocationCard m={readMetrics(rowsWith(
      {
      "v.p.latitude": 51.5,
      "v.p.longitude": -0.12,
      "v.p.valet.latitude": 51.5,
      "v.p.valet.longitude": -0.12,
      }))} />,
    );
  expect(screen.getByText(/from the valet point/)).toBeTruthy();
  expect(screen.getByRole("img", { name: "Position relative to the valet point" })).toBeTruthy();
  });

it("a tile URL draws the map, with the attribution collapsed", async () =>
  {
  rest.mockResolvedValue(
    {
    map: { tile_url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png", attribution: "© OpenStreetMap contributors" },
    });
  render(<LocationCard m={readMetrics(rowsWith({ "v.p.latitude": 51.5, "v.p.longitude": -0.12 }))} />);
  const map = await screen.findByLabelText("Map attribution");
  // Collapsed by default: the text is behind the (i), not on the card.
  expect(document.querySelector("[data-map-attribution]")).toBeNull();
  expect(map.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(map);
  const shown = document.querySelector("[data-map-attribution]");
  expect(shown).not.toBeNull();
  expect(shown?.textContent).toContain("OpenStreetMap contributors");
  });
