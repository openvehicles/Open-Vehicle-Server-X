// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { rest, type Json, type Row } from "../rpc";

// `copyText` moved to `lib/clipboard.ts`; this re-export keeps the old
// imports working.
export { copyText } from "../lib/clipboard";

// The vehicle password rules of the v2 contract (`VehiclePasswordValue`,
// shared by `vehicles.create` and `vehicle.password.set`): 1 to 255
// printable ASCII characters (0x21-0x7E), no spaces. The check runs before
// the form sends, so a bad password never leaves the page.
export function vehiclePasswordError(password: string): string | null
  {
  if (password === "")
    {
    return null;
    }
  if (password.length > 255)
    {
    return "The password must be at most 255 characters.";
    }
  for (const char of password)
    {
    const code = char.charCodeAt(0);
    if (code < 0x21 || code > 0x7e)
      {
      return "The password may use printable characters only, with no spaces.";
      }
    }
  return null;
  }

// `vehicles.create` and `vehicle.password.regenerate` both answer the
// password once, as `vehicle_password`, whoever the owner is.
export function vehiclePasswordOf(row: Json): string | null
  {
  if (!row || typeof row !== "object" || Array.isArray(row))
    {
    return null;
    }
  const password = (row as { vehicle_password?: Json }).vehicle_password;
  return typeof password === "string" && password !== "" ? password : null;
  }

// `vehicle.password.set`: the old password stops working at once, the
// module must log in again. Answers `204`; the caller knows the password.
export async function setVehiclePassword(id: string, password: string): Promise<void>
  {
  await rest("PUT", `/api/v2/vehicles/${encodeURIComponent(id)}/password`, { password });
  }

// `vehicle.password.regenerate`: answers `200` with the new password, shown
// once.
export async function regenerateVehiclePassword(id: string): Promise<string>
  {
  const row = await rest("POST", `/api/v2/vehicles/${encodeURIComponent(id)}/password/regenerate`);
  const password = vehiclePasswordOf(row);
  if (password === null)
    {
    throw new Error("The server did not return the new vehicle password.");
    }
  return password;
  }

// `vehicle.password.reveal`: an audited read, allowed again at any time.
export async function revealVehiclePassword(id: string): Promise<string>
  {
  const row = await rest("POST", `/api/v2/vehicles/${encodeURIComponent(id)}/password/reveal`);
  const password = vehiclePasswordOf(row);
  if (password === null)
    {
    throw new Error("The server did not return the vehicle password.");
    }
  return password;
  }

// The parts of the `vehicle.update` answer the page shows. A missing or
// unexpected answer still carries the owner the caller asked for, so the
// screen moves on.
export type VehicleDocument =
  {
  username: string;
  name: string | null;
  phone: string | null;
  disabled: boolean;
  connection: unknown;
  };

// The answer body as a row, or an empty row when it is not an object.
function rowOf(body: Json): Row
  {
  if (body && typeof body === "object" && !Array.isArray(body))
    {
    return body as Row;
    }
  return {};
  }

// One vehicle answer as the page shows it, falling back to `fallbackOwner`.
export function vehicleDocumentOf(row: Row, fallbackOwner = ""): VehicleDocument
  {
  return {
    username: typeof row.username === "string" ? row.username : fallbackOwner,
    name: typeof row.name === "string" ? row.name : null,
    phone: typeof row.phone === "string" ? row.phone : null,
    disabled: row.disabled === true,
    connection: row.connection ?? null,
    };
  }

// `vehicle.update` is merge patch (RFC 7396); the vehicle ID is immutable,
// so the owner change is a `username` member and nothing else. The answer
// is the updated vehicle, which the page applies at once.
export async function changeVehicleOwner(id: string, username: string): Promise<VehicleDocument>
  {
  const row = rowOf(await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, { username }, undefined, "application/merge-patch+json"));
  return vehicleDocumentOf(row, username);
  }
