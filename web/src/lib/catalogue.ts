// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The public catalogue of vehicle pictures (SPEC §33.14), the same one that
// the OVMS-X app uses. `api.get` `catalogue_url` names its list; the rules
// for choosing a car and for the paint are in the catalogue's README.

import { useEffect, useState } from "react";

export type CatalogueFile = { path: string; sha256: string; width?: number; height?: number };
export type CatalogueView =
  {
  image: CatalogueFile;
  mask: CatalogueFile;
  shade?: CatalogueFile;
  light?: CatalogueFile;
  wheels?: Record<string, CatalogueFile>;
  };
export type Paint = { name: string; hex: string };
export type CatalogueCar =
  {
  id: string;
  name: string;
  types: string[];
  alternative?: boolean;
  paints?: Paint[];
  wheels?: string[];
  views: { side: CatalogueView; top?: CatalogueView; hero?: CatalogueView };
  };
// `url` is where the list came from; the paths of its files are relative to it.
export type Catalogue = { url: string; default: string; vehicles: CatalogueCar[] };

// `Vehicle.appearance` of the contract: null is not chosen.
export type Appearance = { model: string | null; paint: string | null; wheels: string | null };

export const NO_APPEARANCE: Appearance = { model: null, paint: null, wheels: null };

// The colour of a car whose owner has not chosen one, as in the app.
export const DEFAULT_PAINT = "#0e8f4a";

// Offered for a car without factory colours in the catalogue, as in the app.
export const COMMON_PAINTS: Paint[] =
  [
  { name: "Lightning green", hex: "#0e8f4a" },
  { name: "Radiant red", hex: "#b3161f" },
  { name: "Very orange", hex: "#fca407" },
  { name: "Glacier blue", hex: "#6fa3c8" },
  { name: "Electric blue", hex: "#1f5fd0" },
  { name: "Arctic white", hex: "#e9ebea" },
  { name: "Thunder grey", hex: "#5b6068" },
  { name: "Obsidian", hex: "#1b1d21" },
  ];

// The `appearance` of a vehicle document; anything missing is not chosen.
export function readAppearance(value: unknown): Appearance
  {
  const row = value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
  const text = (name: string) => typeof row[name] === "string" ? row[name] as string : null;
  return { model: text("model"), paint: text("paint"), wheels: text("wheels") };
  }

// The `catalogue_url` of an api.get answer, or null when the pictures are off.
export function readCatalogueUrl(body: unknown): string | null
  {
  const url = body !== null && typeof body === "object" ? (body as Record<string, unknown>).catalogue_url : null;
  return typeof url === "string" && url !== "" ? url : null;
  }

// The car that a type code stands for: an exact code first, then the longest
// code that the type starts with, else the catalogue's default car.
export function matchCar(catalogue: Catalogue, type: string | null): CatalogueCar | undefined
  {
  const code = (type ?? "").trim();
  let best: { car: CatalogueCar; length: number } | null = null;
  for (const car of catalogue.vehicles.filter((item) => item.alternative !== true))
    {
    for (const known of car.types)
      {
      const length = known === code ? Infinity : known.length;
      if (code.startsWith(known) && (best === null || length > best.length))
        {
        best = { car, length };
        }
      }
    }
  return best?.car ?? catalogue.vehicles.find((car) => car.id === catalogue.default);
  }

// The owner's car, or the one that matches the type when there is no choice
// or the catalogue no longer has it.
export function carOf(catalogue: Catalogue, model: string | null, type: string | null): CatalogueCar | undefined
  {
  return catalogue.vehicles.find((car) => car.id === model) ?? matchCar(catalogue, type);
  }

// The start of the hash makes the address of a changed file new.
export function fileUrl(catalogue: Catalogue, file: CatalogueFile): string
  {
  return new URL(`${file.path}?v=${file.sha256.slice(0, 8)}`, catalogue.url).href;
  }

const toLinear = (v: number) => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;

// The paint in shadow and in bright light, worked out in OKLCH. The browser
// maps a colour that the screen cannot show.
export function paintShades(paint: string): { shade: string; light: string }
  {
  const [r, g, b] = [1, 3, 5].map((at) => toLinear(parseInt(paint.slice(at, at + 2), 16) / 255)) as [number, number, number];
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const x = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const y = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  const lightness = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const chroma = Math.hypot(x, y);
  const hue = (Math.atan2(y, x) * 180 / Math.PI + 360) % 360;
  // Yellow and orange turn redder in shadow: only darker, they look olive.
  const warm = Math.exp(-(((hue - 85) / 35) ** 2)) * Math.min(1, chroma / 0.1);
  const css = (L: number, c: number, h: number) => `oklch(${L.toFixed(4)} ${c.toFixed(4)} ${h.toFixed(2)})`;
  return {
    shade: css(lightness * 0.42, chroma * 0.72, hue - warm * 28),
    light: css(lightness + (1 - lightness) * 0.7, chroma * (0.45 + 0.25 * warm), hue),
    };
  }

function isCatalogue(value: unknown): value is Omit<Catalogue, "url">
  {
  const list = value !== null && typeof value === "object" ? (value as Catalogue).vehicles : null;
  return Array.isArray(list) && list.every((car) => typeof car?.id === "string" && Array.isArray(car.types) && Boolean(car.views?.side?.image && car.views.side.mask));
  }

// One request for the life of the page. A failed one is forgotten, so the
// next page that wants a picture tries again.
const loads = new Map<string, Promise<Catalogue | null>>();

export function loadCatalogue(url: string): Promise<Catalogue | null>
  {
  const known = loads.get(url);
  if (known)
    {
    return known;
    }
  const load = fetch(url, { credentials: "omit", referrerPolicy: "no-referrer" })
    .then((answer) => answer.ok ? answer.json() as Promise<unknown> : null)
    .then((body) => isCatalogue(body) ? { url, default: body.default, vehicles: body.vehicles } : null)
    .catch(() => null)
    .then((catalogue) =>
      {
      if (catalogue === null)
        {
        loads.delete(url);
        }
      return catalogue;
      });
  loads.set(url, load);
  return load;
  }

// The catalogue at `url`; null while it loads, when it fails and when it is off.
export function useCatalogue(url: string | null | undefined): Catalogue | null
  {
  const [catalogue, setCatalogue] = useState<Catalogue | null>(null);
  useEffect(() =>
    {
    let gone = false;
    if (!url)
      {
      setCatalogue(null);
      return undefined;
      }
    void loadCatalogue(url).then((next) =>
      {
      if (!gone)
        {
        setCatalogue(next);
        }
      });
    return () =>
      {
      gone = true;
      };
    }, [url]);
  return catalogue;
  }
