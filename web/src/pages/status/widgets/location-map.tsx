// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef, useState } from "react";
import type { Map as LeafletMap, Marker } from "leaflet";
import { useDarkTheme } from "../../../lib/theme";

// The location card's map (SPEC §15, decision 20). Leaflet and its CSS live
// in this chunk only, so the main bundle does not carry them. The marker is
// a divIcon: no image path, so nothing is fetched for the pin.
const MARKER_HTML = "<span style=\"display:block;width:16px;height:16px;border-radius:50%;background:var(--primary);border:2px solid #fff;box-shadow:0 0 0 1px var(--primary)\"></span>";

// Round ui7, item 2: the OSM tiles are light artwork, so in dark mode the
// tile pane gets the usual dark-map filter. It goes on the tile pane only —
// markers, the attribution control and the (custom) attribution text are
// theme-aware already and must not invert.
const DARK_TILE_FILTER = "invert(1) hue-rotate(180deg) brightness(0.95) contrast(0.9)";

// Builds the Leaflet map into its host div once per card, moves the marker
// on later coordinates, and keeps the dark tile filter in step with the
// theme.
export function LocationMap({ lat, lon, tileUrl, attribution }: {
  lat: number;
  lon: number;
  tileUrl: string;
  attribution: string;
  })
  {
  const host = useRef<HTMLDivElement>(null);
  const mapRef = useRef<LeafletMap | null>(null);
  const markerRef = useRef<Marker | null>(null);
  const [open, setOpen] = useState(false);
  const [ready, setReady] = useState(false);
  const dark = useDarkTheme();

  useEffect(() =>
    {
    const el = host.current;
    if (!el || mapRef.current)
      {
      return;
      }
    let gone = false;
    void import("leaflet").then((L) =>
      {
      if (gone || mapRef.current)
        {
        return;
        }
      const map = L.map(el, { scrollWheelZoom: false, attributionControl: false, zoomControl: true });
      map.setView([lat, lon], 15);
      // A click arms the wheel, so the page still scrolls until the map is
      // the thing the user is looking at.
      map.on("click", () =>
        {
        map.scrollWheelZoom.enable();
        });
      // OSM's tile policy wants a Referer. The page sends none
      // (Referrer-Policy: same-origin), so the tile request carries one.
      L.tileLayer(tileUrl, { attribution, referrerPolicy: "strict-origin-when-cross-origin" }).addTo(map);
      const icon = L.divIcon({ className: "", html: MARKER_HTML, iconSize: [16, 16], iconAnchor: [8, 8] });
      markerRef.current = L.marker([lat, lon], { icon }).addTo(map);
      mapRef.current = map;
      setReady(true);
      });
    return () =>
      {
      gone = true;
      mapRef.current?.remove();
      mapRef.current = null;
      markerRef.current = null;
      };
    // The map is built once for this card. A later position moves the
    // marker; it does not build the map again.
    }, []);

  useEffect(() =>
    {
    const map = mapRef.current;
    const marker = markerRef.current;
    if (!map || !marker)
      {
      return;
      }
    marker.setLatLng([lat, lon]);
    map.panTo([lat, lon]);
    }, [lat, lon]);

  // The tile filter follows the theme toggle live (round ui7, item 2). It
  // lands on Leaflet's tile pane only; the marker and attribution panes
  // stay untouched. `ready` re-runs this once the async map build is done.
  useEffect(() =>
    {
    if (!ready)
      {
      return;
      }
    const pane = mapRef.current?.getPane("tilePane");
    if (!pane)
      {
      return;
      }
    pane.style.filter = dark ? DARK_TILE_FILTER : "";
    }, [dark, ready]);

  return (
    <div className="relative h-[220px] overflow-hidden rounded-lg" data-location-map>
      <div ref={host} className="size-full" />
      <button
        type="button"
        aria-label="Map attribution"
        aria-expanded={open}
        className="absolute right-1.5 bottom-1.5 z-[500] rounded bg-background/90 px-1.5 text-xs leading-5 shadow"
        onClick={() => setOpen((value) => !value)}
        >ⓘ</button>
      {open ? (
        <p className="absolute right-1.5 bottom-7 z-[500] max-w-64 rounded bg-background/95 px-2 py-1 text-xs shadow" data-map-attribution>{attribution}</p>
        ) : null}
    </div>
    );
  }
