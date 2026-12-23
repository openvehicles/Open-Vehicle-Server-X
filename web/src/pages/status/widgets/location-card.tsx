// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Widget 9: the position. A small map when `api.get` `map` names a tile
// server (decision 20), otherwise the coordinates and the links alone.
// `map: null`, or a server that omits the member, draws no map.

import { lazy, Suspense, useEffect, useState } from "react";
import { MapPin, Navigation } from "lucide-react";
import { CopyButton } from "@/components/copy-button";
import { FactTable } from "@/components/fact-table";
import { SectionCard } from "@/components/section-card";
import { StatusBadge } from "@/components/status-badge";
import type { MetricBag } from "../../../lib/metrics";
import { readMap, type MapView } from "../../../lib/map";
import { allStale, distanceMetres, distanceText, textOf, WIDGET_METRICS } from "../../../lib/status-model";
import { rest } from "../../../rpc";

const LINK_CLASS = "text-sm text-link underline-offset-4 hover:underline";

// Leaflet and its CSS load with the map, not with the page.
const LocationMap = lazy(() => import("./location-map").then((mod) =>
  {
  void import("leaflet/dist/leaflet.css");
  return { default: mod.LocationMap };
  }));

// "Yes"/"No" text for a GPS flag; empty when the metric is missing.
function yesNo(value: boolean | null): string
  {
  if (value === null)
    {
    return "";
    }
  return value ? "Yes" : "No";
  }

// The location card: coordinates and GPS facts, external map links, and
// the tile map when the server has one.
export function LocationCard({ m, className }: { m: MetricBag; className?: string })
  {
  const lat = m.num("v.p.latitude");
  const lon = m.num("v.p.longitude");
  const [map, setMap] = useState<MapView | null>(null);
  useEffect(() =>
    {
    let gone = false;
    rest("GET", "/api/v2").then((body) =>
      {
      if (!gone)
        {
        setMap(readMap(body));
        }
      }).catch(() =>
      {
      // No discovery answer: the card stays as it was, without a map.
      });
    return () =>
      {
      gone = true;
      };
    }, []);
  if (lat === null || lon === null)
    {
    return null;
    }
  const stale = allStale(m, WIDGET_METRICS.location);
  const direction = m.num("v.p.direction");
  const gpsStale = m.bool("v.p.gpsstale");
  const osm = `https://www.openstreetmap.org/?mlat=${lat}&mlon=${lon}#map=16/${lat}/${lon}`;
  const google = `https://maps.google.com/?q=${lat},${lon}`;
  const valetLat = m.num("v.p.valet.latitude");
  const valetLon = m.num("v.p.valet.longitude");
  const hasValet = valetLat !== null && valetLon !== null;
  const valetDistance = hasValet ? distanceMetres(lat, lon, valetLat!, valetLon!) : 0;
  return (
    <SectionCard
      title="Location"
      icon={<MapPin />}
      className={className}
      action={stale || gpsStale === true ? <StatusBadge tone="warn">{gpsStale === true ? "GPS stale" : "Stale"}</StatusBadge> : undefined}
      footer=
      {<div className="flex flex-wrap items-center gap-3">
        <CopyButton value={`${lat}, ${lon}`} label="the coordinates" />
        <a className={LINK_CLASS} href={osm} target="_blank" rel="noreferrer">Open in OpenStreetMap</a>
        <a className={LINK_CLASS} href={google} target="_blank" rel="noreferrer">Open in Google Maps</a>
      </div>}
      >
      {map === null ? null : (
        <Suspense fallback={null}>
          <LocationMap lat={lat} lon={lon} tileUrl={map.tileUrl} attribution={map.attribution} />
        </Suspense>
        )}
      <FactTable
        items=
          {[
          { label: "Latitude", value: <span className="tabular-nums">{lat}</span> },
          { label: "Longitude", value: <span className="tabular-nums">{lon}</span> },
          {
            label: "Heading",
            value: direction === null
              ? ""
              : <span className="inline-flex items-center gap-1 tabular-nums"><Navigation className="size-3.5" style={{ transform: `rotate(${direction}deg)` }} />{direction} °</span>,
          },
          { label: "Speed", value: textOf(m, "v.p.speed") },
          { label: "Altitude", value: textOf(m, "v.p.altitude") },
          { label: "GPS lock", value: yesNo(m.bool("v.p.gpslock")) },
          { label: "Satellites", value: m.str("v.p.satcount") },
          { label: "Signal", value: textOf(m, "v.p.gpssq") },
          { label: "Place", value: m.str("v.p.location") },
          ]}
        />
      {hasValet ? (
        <div className="rounded-lg border px-3 py-2">
          <svg viewBox="0 0 120 80" className="h-20" role="img" aria-label="Position relative to the valet point">
            {/* The valet point sits at (60, 40); the car dot is offset by the
              position difference, about 40 m to the pixel. */}
            <line
              x1="60" y1="40"
              x2={60 + clampOffset((lon - valetLon!) * 111320 * Math.cos((lat * Math.PI) / 180))}
              y2={40 - clampOffset((lat - valetLat!) * 111320, 28)}
              className="stroke-status-warn" strokeWidth="1.5" strokeDasharray="3 2"
              />
            <circle cx="60" cy="40" r="4" className="fill-status-ok"><title>Valet point</title></circle>
            <circle
              cx={60 + clampOffset((lon - valetLon!) * 111320 * Math.cos((lat * Math.PI) / 180))}
              cy={40 - clampOffset((lat - valetLat!) * 111320, 28)}
              r="4" className="fill-status-warn"><title>The vehicle</title></circle>
          </svg>
          <p className="text-sm text-muted-foreground">{distanceText(valetDistance)} from the valet point</p>
        </div>
        ) : null}
    </SectionCard>
    );
  }

// Metres to SVG pixels, clamped to keep the dot inside the box.
function clampOffset(metres: number, limit = 45): number
  {
  const pixels = metres / 40;
  return Math.round(Math.max(-limit, Math.min(limit, pixels)));
  }
