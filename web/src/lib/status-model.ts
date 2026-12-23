// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { withUnit, type MetricBag } from "./metrics";
import units from "../metrics/units.json";

// Pure functions from a `MetricBag` to the view models the status widgets
// render (ui-plan §4). Nothing here touches the network, React or the
// DOM, so the whole file is unit tested directly.
//
// Tone matches `MeterTone` in `components/charts/gauge` without importing
// recharts into the model.

export type Tone = "ok" | "warn" | "error" | "offline" | "charging";

export type Zone = { to: number; tone: Tone };

// Shared zone scales for the gauges and meters (§4 widgets 2, 4, 5, 7).
export const SOC_ZONES: Zone[] = [{ to: 15, tone: "error" }, { to: 30, tone: "warn" }, { to: 100, tone: "ok" }];
export const TWELVE_VOLT_ZONES: Zone[] = [{ to: 11.8, tone: "error" }, { to: 12.2, tone: "warn" }, { to: 15, tone: "ok" }];
export const TEMP_MIN = -20;
export const TEMP_MAX = 80;
export const TYRE_MIN = 180;
export const TYRE_MAX = 300;
// A tyre more than this far from the vehicle's mean pressure is flagged.
export const TYRE_TOLERANCE_KPA = 25;

// `metrics/units.json` maps metric name to unit. An exact hit wins;
// otherwise the longest key that is a dotted suffix of the name wins, so
// a custom metric `xcar1.v.b.soc` still gets `%`.
const unitTable = units as Record<string, string>;

export function unitFor(name: string): string
  {
  const exact = unitTable[name];
  if (exact !== undefined)
    {
    return exact;
    }
  let best = "";
  for (const key of Object.keys(unitTable))
    {
    if (key.length > best.length && name.endsWith(`.${key}`))
      {
      best = key;
      }
    }
  return best === "" ? "" : unitTable[best]!;
  }

// The value of a metric with its unit attached ("86.5 %"); an absent
// metric is "" so DefList drops the row. A reported dash stays a dash,
// so a value the module sent as unknown is still shown.
export function textOf(m: MetricBag, name: string): string
  {
  if (!m.has(name))
    {
    return "";
    }
  return withUnit(m.str(name), unitFor(name));
  }

// Range for the summary tile: estimated, falling back to ideal (§4.1).
export function rangeText(m: MetricBag): string
  {
  const est = m.str("v.b.range.est");
  if (est !== "")
    {
    return withUnit(est, "km");
    }
  const ideal = m.str("v.b.range.ideal");
  if (ideal !== "")
    {
    return withUnit(ideal, "km");
    }
  return "";
  }

// The charge button of the summary strip. Stop only while the car is
// actually charging (`isCharging`); Start when it is plugged in but not
// charging — a "done" or "stopped" state with the cable in still gets
// Start, never Stop. Neither when the server does not say.
export function chargeAction(m: MetricBag): "start" | "stop" | null
  {
  if (isCharging(m) === true)
    {
    return "stop";
    }
  if (!m.has("v.c.charging") && !m.has("v.c.state") && !m.has("v.c.pilot"))
    {
    return null;
    }
  if (m.bool("v.c.pilot") === true)
    {
    return "start";
    }
  const state = m.str("v.c.state").toLowerCase();
  if (state !== "" && state !== "stopped" && state !== "stop")
    {
    return "start";
    }
  return null;
  }

// The charge states in which the car is not taking a charge, from the
// firmware's state list (`metrics_standard.h`: charging, topoff, done,
// prepare, timerwait, heating, stopped). `topoff` and `heating` are still
// charging; the rest are not. The module's `v.c.charging` flag can stay
// true after the state has moved on, so the state wins when it is known.
const NOT_CHARGING_STATES = ["done", "stopped", "stop", "timerwait", "powerwait", "prepare"];

// The one answer to "is the car charging", shared by the Charging card's
// badge, the summary tile and the header state word. `true` and `false`
// are a decision; `null` means the vehicle reported neither a charge state
// nor the charging flag.
export function isCharging(m: MetricBag): boolean | null
  {
  const state = m.str("v.c.state").toLowerCase();
  if (state !== "")
    {
    return !NOT_CHARGING_STATES.includes(state);
    }
  const flag = m.bool("v.c.charging");
  if (flag !== null)
    {
    return flag;
    }
  return null;
  }

// The one-word state for the summary tile, from the charge state,
// ignition and speed. "" when none of the inputs exist, so the tile can
// hide instead of guessing "Parked".
export function stateWord(m: MetricBag): string
  {
  if (isCharging(m) === true)
    {
    return "Charging";
    }
  if (m.bool("v.e.on") === true || (m.num("v.p.speed") !== null && m.num("v.p.speed")! > 0))
    {
    return "Driving";
    }
  if (!m.has("v.c.charging") && !m.has("v.c.state") && !m.has("v.e.on") && !m.has("v.p.speed") && !m.has("v.e.locked"))
    {
    return "";
    }
  return m.bool("v.e.locked") === true ? "Locked" : "Parked";
  }

// Minutes to "1 h 20 min". Negative or missing is "".
export function durationText(minutes: number | null): string
  {
  if (minutes === null || !Number.isFinite(minutes) || minutes < 0)
    {
    return "";
    }
  const total = Math.round(minutes);
  const hours = Math.floor(total / 60);
  const mins = total % 60;
  if (hours === 0)
    {
    return `${mins} min`;
    }
  if (mins === 0)
    {
    return `${hours} h`;
    }
  return `${hours} h ${mins} min`;
  }

// Seconds to "45 s" / "2 h 5 min" (drivetime, parktime, uptime).
export function durationFromSeconds(seconds: number | null): string
  {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0)
    {
    return "";
    }
  if (seconds < 60)
    {
    return `${Math.round(seconds)} s`;
    }
  return durationText(seconds / 60);
  }

// Free RAM in bytes to "11.2 MB".
export function formatBytes(bytes: number | null): string
  {
  if (bytes === null || !Number.isFinite(bytes) || bytes < 0)
    {
    return "";
    }
  if (bytes < 1024)
    {
    return `${Math.round(bytes)} B`;
    }
  const kb = bytes / 1024;
  if (kb < 1024)
    {
    return `${Math.round(kb * 10) / 10} kB`;
    }
  const mb = kb / 1024;
  if (mb < 1024)
    {
    return `${Math.round(mb * 10) / 10} MB`;
    }
  return `${Math.round((mb / 1024) * 10) / 10} GB`;
  }

// Doors. `cp` is the charge port.
export type DoorName = "fl" | "fr" | "rl" | "rr" | "hood" | "trunk" | "cp";

export const DOOR_NAMES: DoorName[] = ["fl", "fr", "rl", "rr", "hood", "trunk", "cp"];

export const DOOR_LABELS: Record<DoorName, string> =
  {
  fl: "Front left door",
  fr: "Front right door",
  rl: "Rear left door",
  rr: "Rear right door",
  hood: "Hood",
  trunk: "Trunk",
  cp: "Charge port",
  };

// The doors that report open, by name.
export function openDoors(m: MetricBag): DoorName[]
  {
  return DOOR_NAMES.filter((door) => m.bool(`v.d.${door}`) === true);
  }

// Every door with its open state, so the SVG can draw closed dots too.
export function doorStates(m: MetricBag): { door: DoorName; open: boolean | null }[]
  {
  return DOOR_NAMES.map((door) => ({ door, open: m.bool(`v.d.${door}`) }));
  }

// The small state chips of the doors card. Only present metrics make a
// chip; a boolean reads on/off, a word metric (gear) reads as its value.
export type Chip = { label: string; on: boolean; tone: Tone; value?: string };

export function stateChips(m: MetricBag): Chip[]
  {
  const chips: Chip[] = [];
  const flag = (name: string, label: string, onTone: Tone = "ok") =>
    {
    const value = m.bool(name);
    if (value !== null)
      {
      chips.push({ label, on: value, tone: value ? onTone : "offline" });
      }
    };
  flag("v.e.locked", "Locked");
  flag("v.e.valet", "Valet", "warn");
  flag("v.e.headlights", "Headlights");
  flag("v.e.handbrake", "Handbrake");
  flag("v.e.alarm", "Alarm", "error");
  flag("v.e.on", "Ignition");
  flag("v.e.hvac", "HVAC on");
  const gear = m.str("v.e.gear");
  if (gear !== "")
    {
    chips.push({ label: "Gear", on: true, tone: "ok", value: gear });
    }
  // `v.e.drivemode` is a vehicle-specific profile code. A bare number says
  // nothing on its own, so the row is dropped; a name is shown.
  const drive = m.str("v.e.drivemode");
  if (drive !== "" && !/^\d+(\.\d+)?$/.test(drive))
    {
    chips.push({ label: "Drive mode", on: true, tone: "ok", value: drive });
    }
  return chips;
  }

// Tyres. Pressures in kPa; the tooltip carries psi and bar.
export type TyreCorner = "fl" | "fr" | "rl" | "rr";

export const TYRE_NAMES: TyreCorner[] = ["fl", "fr", "rl", "rr"];

// A corner's pressure in kPa, or null when the vehicle does not report it.
export function tyrePressure(m: MetricBag, corner: TyreCorner): number | null
  {
  return m.num(`v.tp.${corner}.p`);
  }

// kPa to psi, one decimal.
export function psiOf(kpa: number): number
  {
  return Math.round((kpa / 6.895) * 10) / 10;
  }

// kPa to bar, two decimals.
export function barOf(kpa: number): number
  {
  return Math.round((kpa / 1000) * 100) / 100;
  }

// The corners more than `TYRE_TOLERANCE_KPA` from the vehicle's mean.
export function tyreOutliers(m: MetricBag): TyreCorner[]
  {
  const values = TYRE_NAMES.map((corner) => tyrePressure(m, corner));
  const known = values.filter((value) => value !== null) as number[];
  if (known.length < 2)
    {
    return [];
    }
  const mean = known.reduce((sum, value) => sum + value, 0) / known.length;
  return TYRE_NAMES.filter((_corner, index) => values[index] !== null && Math.abs(values[index]! - mean) > TYRE_TOLERANCE_KPA);
  }

// The zones of one tyre's meter around the vehicle's mean: within 25 kPa
// ok, 25-50 warn, beyond 50 error, on both sides. The breakpoints are
// clamped into the meter range and kept ascending.
export function tyreZones(mean: number, min = TYRE_MIN, max = TYRE_MAX): Zone[]
  {
  const clamp = (value: number) => Math.min(max, Math.max(min, value));
  const cuts = [mean - 50, mean - 25, mean + 25, mean + 50].map(clamp);
  const tones: Tone[] = ["error", "warn", "ok", "warn"];
  const zones: Zone[] = [];
  for (let index = 0; index < cuts.length; index += 1)
    {
    const cut = cuts[index]!;
    if (zones.length > 0 && zones[zones.length - 1]!.to >= cut)
      {
      continue;
      }
    zones.push({ to: cut, tone: tones[index]! });
    }
  if (zones.length === 0 || zones[zones.length - 1]!.to < max)
    {
    zones.push({ to: max, tone: "error" });
    }
  return zones;
  }

// Distance in metres between two WGS84 points (haversine).
export function distanceMetres(lat1: number, lon1: number, lat2: number, lon2: number): number
  {
  const radius = 6371000;
  const toRad = (deg: number) => (deg * Math.PI) / 180;
  const dLat = toRad(lat2 - lat1);
  const dLon = toRad(lon2 - lon1);
  const a = Math.sin(dLat / 2) ** 2
    + Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLon / 2) ** 2;
  return 2 * radius * Math.asin(Math.min(1, Math.sqrt(a)));
  }

// Metres to "350 m" or "1.2 km".
export function distanceText(metres: number): string
  {
  if (!Number.isFinite(metres) || metres < 0)
    {
    return "";
    }
  if (metres < 1000)
    {
    return `${Math.round(metres)} m`;
    }
  return `${Math.round((metres / 1000) * 10) / 10} km`;
  }

// Which widgets have their primary metrics (§4 rule). Order is the render
// order after the summary strip. The module card is always listed: its
// primary data is the connection, which every vehicle document carries.
export type WidgetName =
  | "battery"
  | "charging"
  | "twelve-volt"
  | "temperatures"
  | "doors"
  | "tyres"
  | "trip"
  | "location"
  | "module";

export const TEMP_NAMES = ["v.e.temp", "v.e.cabintemp", "v.b.temp", "v.m.temp", "v.i.temp", "v.c.temp"];

export const WIDGET_METRICS: Record<WidgetName, string[]> =
  {
  battery: [
    "v.b.soc", "v.b.range.est", "v.b.range.ideal", "v.b.range.full", "v.b.voltage",
    "v.b.current", "v.b.power", "v.b.soh", "v.b.capacity", "v.b.temp",
    "v.b.c.voltage.min", "v.b.c.voltage.max", "v.b.c.temp.min", "v.b.c.temp.max",
    ],
  charging: [
    "v.c.state", "v.c.substate", "v.c.mode", "v.c.type", "v.c.charging", "v.c.power",
    "v.c.voltage", "v.c.current", "v.c.climit", "v.c.kwh", "v.c.kwh.grid",
    "v.c.duration.full", "v.c.duration.soc", "v.c.duration.range", "v.c.limit.soc",
    "v.c.temp", "v.c.efficiency", "v.c.time",
    ],
  "twelve-volt": ["v.b.12v.voltage", "v.b.12v.voltage.ref", "v.b.12v.current", "v.b.12v.voltage.alert", "v.e.charging12v", "v.e.aux12v"],
  temperatures: [...TEMP_NAMES, "v.e.cabinsetpoint"],
  doors: [
    ...DOOR_NAMES.map((door) => `v.d.${door}`),
    "v.e.locked", "v.e.valet", "v.e.headlights", "v.e.handbrake", "v.e.alarm",
    "v.e.on", "v.e.hvac", "v.e.gear", "v.e.drivemode",
    ],
  tyres: [
    ...TYRE_NAMES.map((corner) => `v.tp.${corner}.p`),
    ...TYRE_NAMES.map((corner) => `v.tp.${corner}.t`),
    "v.t.health", "v.t.alert",
    ],
  trip: [
    "v.p.odometer", "v.p.trip", "v.p.speed", "v.b.consumption", "v.b.energy.used",
    "v.b.energy.recd", "v.e.drivetime", "v.e.parktime", "v.e.serv.range", "v.e.serv.time",
    ],
  location: [
    "v.p.latitude", "v.p.longitude", "v.p.direction", "v.p.altitude", "v.p.gpslock",
    "v.p.satcount", "v.p.gpssq", "v.p.gpsstale", "v.p.location",
    "v.p.valet.latitude", "v.p.valet.longitude",
    ],
  module: ["m.version", "m.hardware", "m.net.sq", "m.net.provider", "m.freeram", "m.monotonic", "s.v2.connected", "s.v3.connected"],
  };

// The widgets the vehicle's metrics can fill, in render order (§4 rule);
// the module card is always last.
export function widgetNames(m: MetricBag): WidgetName[]
  {
  const names: WidgetName[] = [];
  if (m.has("v.b.soc"))
    {
    names.push("battery");
    }
  if (m.has("v.c.state") || m.has("v.c.charging"))
    {
    names.push("charging");
    }
  if (m.has("v.b.12v.voltage"))
    {
    names.push("twelve-volt");
    }
  if (TEMP_NAMES.some((name) => m.has(name)))
    {
    names.push("temperatures");
    }
  if (DOOR_NAMES.some((door) => m.has(`v.d.${door}`)) || stateChips(m).length > 0)
    {
    names.push("doors");
    }
  if (TYRE_NAMES.some((corner) => m.has(`v.tp.${corner}.p`)))
    {
    names.push("tyres");
    }
  if (m.has("v.p.odometer") || m.has("v.p.trip"))
    {
    names.push("trip");
    }
  if (m.has("v.p.latitude") && m.has("v.p.longitude"))
    {
    names.push("location");
    }
  names.push("module");
  return names;
  }

// A widget shows its stale badge when every metric it would show is
// stale: the values are kept but old (H:4532).
export function allStale(m: MetricBag, names: string[]): boolean
  {
  const present = names.filter((name) => m.has(name));
  return present.length > 0 && present.every((name) => m.stale(name));
  }

// The `Connection` object of the vehicle document (H:4484), read
// defensively: every member but `online` is optional, and
// `uplink.disconnected_at` (contract decision 19, G2) is not sent by
// every server yet.
export type ConnectionView =
  {
  online: boolean;
  kind: string;
  connectedAt: string;
  lastMessageAt: string;
  disconnectedAt: string;
  address: string;
  appCount: number | null;
  };

export function readConnection(connection: unknown): ConnectionView
  {
  const doc = objectOf(connection);
  const uplink = objectOf(doc?.uplink);
  return {
    online: doc?.online === true,
    kind: textRead(uplink, "kind"),
    connectedAt: textRead(uplink, "connected_at"),
    lastMessageAt: textRead(uplink, "last_message_at"),
    disconnectedAt: textRead(uplink, "disconnected_at"),
    address: textRead(uplink, "address"),
    appCount: typeof doc?.app_count === "number" ? doc.app_count : null,
    };
  }

// A JSON object, or null when the value is not one.
function objectOf(value: unknown): { [key: string]: unknown } | null
  {
  if (!value || typeof value !== "object" || Array.isArray(value))
    {
    return null;
    }
  return value as { [key: string]: unknown };
  }

// A string member of a row, or "" when it is absent or of another type.
function textRead(row: { [key: string]: unknown } | null, name: string): string
  {
  const value = row?.[name];
  return typeof value === "string" ? value : "";
  }

// The uplink kind as the connection card shows it ("MP", "MQTT", a dash when disconnected).
export function uplinkKindLabel(kind: string): string
  {
  if (kind === "mp")
    {
    return "MP";
    }
  if (kind === "mqtt")
    {
    return "MQTT";
    }
  if (kind === "" || kind === "none")
    {
    return "—";
    }
  return kind;
  }
