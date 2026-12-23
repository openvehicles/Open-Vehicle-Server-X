// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { rest, type Json, type Row } from "../rpc";

// The paged admin list calls (`users.list` and `admin.vehicles.list`,
// contract commit 2cd7b9d, SPEC §8.4 and §15): the server pages with
// `offset` + `limit`, filters with `filter` / `status`, sorts with `sort`
// + `order`, and answers `total` — the rows that match over all pages,
// independent of the page. The admin screens show one page at a time and
// keep the state in the URL query (round ui8).
export type UserFilter = "admin" | "disabled" | "no_email";
export type UserSort = "username" | "email" | "created" | "last_login";
export type VehicleStatus = "online" | "offline" | "disabled";
export type VehicleSort = "id" | "name" | "owner" | "last_seen";
export type SortOrder = "asc" | "desc";

export const USER_FILTERS: readonly UserFilter[] = ["admin", "disabled", "no_email"];
export const USER_SORTS: readonly UserSort[] = ["username", "email", "created", "last_login"];
export const VEHICLE_STATUSES: readonly VehicleStatus[] = ["online", "offline", "disabled"];
export const VEHICLE_SORTS: readonly VehicleSort[] = ["id", "name", "owner", "last_seen"];
export const ORDERS: readonly SortOrder[] = ["asc", "desc"];

// The direction a column starts in when the admin first clicks it:
// newest first for the time columns, alphabetical otherwise.
export function defaultOrderFor(sort: string): SortOrder
  {
  return sort === "created" || sort === "last_login" || sort === "last_seen" ? "desc" : "asc";
  }

// A row of `users.list`. A member a server predates it reads as false.
export type AdminUserRow =
  {
  username: string;
  email: string | null;
  emailVerified: boolean;
  admin: boolean;
  moderator: boolean;
  support: boolean;
  disabled: boolean;
  mustChange: boolean;
  hasPassword: boolean;
  totpEnabled: boolean;
  createdAt: string;
  lastLoginAt: string | null;
  // users.list only: the vehicles the user owns.
  vehicleCount: number;
  };

// A row of `admin.vehicles.list`: the vehicle plus `phone`, `created_at`
// and the live `connection`.
export type AdminVehicleRow =
  {
  id: string;
  name: string | null;
  username: string;
  phone: string | null;
  disabled: boolean;
  createdAt: string;
  connection: Json;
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

// One `users.list` item as an `AdminUserRow`, or null when it is not a user.
export function userOf(item: Json): AdminUserRow | null
  {
  if (!item || typeof item !== "object" || Array.isArray(item) || typeof item.username !== "string")
    {
    return null;
    }
  return {
    username: item.username,
    email: typeof item.email === "string" ? item.email : null,
    emailVerified: item.email_verified === true,
    admin: item.admin === true,
    moderator: item.moderator === true,
    support: item.support === true,
    disabled: item.disabled === true,
    mustChange: item.must_change_password === true,
    hasPassword: item.has_password !== false,
    totpEnabled: item.totp_enabled === true,
    vehicleCount: typeof item.vehicle_count === "number" ? item.vehicle_count : 0,
    createdAt: typeof item.created_at === "string" ? item.created_at : "",
    lastLoginAt: typeof item.last_login_at === "string" ? item.last_login_at : null,
    };
  }

// One `admin.vehicles.list` item as an `AdminVehicleRow`, or null when it is not a vehicle.
export function vehicleOf(item: Json): AdminVehicleRow | null
  {
  if (!item || typeof item !== "object" || Array.isArray(item) || typeof item.id !== "string")
    {
    return null;
    }
  return {
    id: item.id,
    name: typeof item.name === "string" ? item.name : null,
    username: typeof item.username === "string" ? item.username : "",
    phone: typeof item.phone === "string" ? item.phone : null,
    disabled: item.disabled === true,
    createdAt: typeof item.created_at === "string" ? item.created_at : "",
    connection: (item.connection ?? null) as Json,
    };
  }

// The `?query` string of the parameters, dropping the unset and empty ones.
function queryOf(params: Record<string, string | undefined>): string
  {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params))
    {
    if (value !== undefined && value !== "")
      {
      search.set(key, value);
      }
    }
  const query = search.toString();
  return query === "" ? "" : `?${query}`;
  }

// A paging number as a string; 0 counts as unset.
function numberParam(value: number | undefined): string | undefined
  {
  return value === undefined || value === 0 ? undefined : String(value);
  }

// The `items` of a paged answer, keeping only the object rows.
function itemsOf(row: Row): Row[]
  {
  if (!Array.isArray(row.items))
    {
    return [];
    }
  return row.items.filter((item): item is Row => typeof item === "object" && item !== null && !Array.isArray(item));
  }

// The answer's `total`, or null when the server did not send one.
function totalOf(row: Row): number | null
  {
  return typeof row.total === "number" ? row.total : null;
  }

export type UsersPage =
  {
  users: AdminUserRow[];
  total: number | null;
  };

export type UsersParams =
  {
  q?: string;
  filter?: UserFilter;
  sort?: UserSort;
  order?: SortOrder;
  offset?: number;
  limit?: number;
  };

// One page of `users.list`. The server's defaults are `sort=username`,
// `order=asc`; they stay out of the query string.
export async function listUsers(params: UsersParams): Promise<UsersPage>
  {
  const sort = params.sort ?? "username";
  const order = params.order ?? defaultOrderFor(sort);
  const row = rowOf(await rest("GET", `/api/v2/users${queryOf(
    {
    q: params.q,
    filter: params.filter,
    sort: sort === "username" ? undefined : sort,
    order: sort === "username" && order === "asc" ? undefined : order,
    offset: numberParam(params.offset),
    limit: numberParam(params.limit),
    })}`));
  const users: AdminUserRow[] = [];
  for (const item of itemsOf(row))
    {
    const user = userOf(item);
    if (user !== null)
      {
      users.push(user);
      }
    }
  return { users, total: totalOf(row) };
  }
export type VehiclesPage =
  {
  vehicles: AdminVehicleRow[];
  total: number | null;
  };

export type VehiclesParams =
  {
  username?: string;
  q?: string;
  status?: VehicleStatus;
  sort?: VehicleSort;
  order?: SortOrder;
  offset?: number;
  limit?: number;
  };

// One page of `admin.vehicles.list`. The server's defaults are
// `sort=id`, `order=asc`; they stay out of the query string.
export async function listVehicles(params: VehiclesParams): Promise<VehiclesPage>
  {
  const sort = params.sort ?? "id";
  const order = params.order ?? defaultOrderFor(sort);
  const row = rowOf(await rest("GET", `/api/v2/admin/vehicles${queryOf(
    {
    username: params.username,
    q: params.q,
    status: params.status,
    sort: sort === "id" ? undefined : sort,
    order: sort === "id" && order === "asc" ? undefined : order,
    offset: numberParam(params.offset),
    limit: numberParam(params.limit),
    })}`));
  const vehicles: AdminVehicleRow[] = [];
  for (const item of itemsOf(row))
    {
    const vehicle = vehicleOf(item);
    if (vehicle !== null)
      {
      vehicles.push(vehicle);
      }
    }
  return { vehicles, total: totalOf(row) };
  }

const COUNT = new Intl.NumberFormat("en-US");

// Totals and counts carry a thousands separator everywhere ("6,201").
export function formatCount(count: number): string
  {
  return COUNT.format(count);
  }
