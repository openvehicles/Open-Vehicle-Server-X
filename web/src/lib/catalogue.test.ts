// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { expect, it } from "vitest";
import { carOf, fileUrl, matchCar, paintShades, readAppearance, readCatalogueUrl, type Catalogue, type CatalogueCar } from "./catalogue";

const file = (path: string) => ({ path, sha256: "a63dc002ffff", width: 600, height: 300 });
const car = (id: string, types: string[], more: Partial<CatalogueCar> = {}): CatalogueCar => ({ id, name: id, types, views: { side: { image: file(`vehicles/${id}/side.png`), mask: file(`vehicles/${id}/mask.png`) } }, ...more });
const CATALOGUE: Catalogue =
  {
  url: "https://catalogue.example/v/catalogue.json",
  default: "generic",
  vehicles: [car("generic", []), car("leaf-new", ["NL"], { alternative: true }), car("leaf", ["NL"]), car("zoe", ["RZ"]), car("zoe-two", ["RZ2"])],
  };

it("matches the exact code, then the longest start, then the default", () =>
  {
  expect(matchCar(CATALOGUE, "RZ2")?.id).toBe("zoe-two");
  expect(matchCar(CATALOGUE, "RZ2X")?.id).toBe("zoe-two");
  expect(matchCar(CATALOGUE, "RZ1")?.id).toBe("zoe");
  expect(matchCar(CATALOGUE, "NL")?.id).toBe("leaf");
  expect(matchCar(CATALOGUE, null)?.id).toBe("generic");
  });

it("the owner's car wins, and a car that is gone falls back to the type", () =>
  {
  expect(carOf(CATALOGUE, "leaf-new", "RZ")?.id).toBe("leaf-new");
  expect(carOf(CATALOGUE, "no-longer-there", "RZ")?.id).toBe("zoe");
  });

it("file addresses are relative to the list and carry the hash", () =>
  {
  expect(fileUrl(CATALOGUE, file("vehicles/leaf/side.png"))).toBe("https://catalogue.example/v/vehicles/leaf/side.png?v=a63dc002");
  });

it("the shadow is darker and the highlight lighter than the paint", () =>
  {
  const lightness = (colour: string) => Number(/oklch\(([\d.]+)/.exec(colour)?.[1]);
  const { shade, light } = paintShades("#1f5fd0");
  expect(lightness(shade)).toBeLessThan(0.3);
  expect(lightness(light)).toBeGreaterThan(0.8);
  });

it("an older server has no appearance and no catalogue", () =>
  {
  expect(readAppearance(undefined)).toEqual({ model: null, paint: null, wheels: null });
  expect(readCatalogueUrl({})).toBeNull();
  expect(readCatalogueUrl({ catalogue_url: null })).toBeNull();
  });
