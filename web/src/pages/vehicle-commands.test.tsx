// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins who sees the vehicle command controls: the command toolbar lives on
// the status dashboard's summary strip (round W3/W4), a viewer gets no
// command control anywhere, and the Settings tab with the module password
// card is for the owner and admins (SPEC §25 decision 17).

import { render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { Vehicle } from "./vehicle";

const holder = vi.hoisted(() =>
  ({
  account: { username: "viewer", admin: false, mustChange: false },
  owner: "demo" as string | null,
  }));

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: holder.account,
    client: {},
    go: () =>
      {
      },
    }),
  }));

vi.mock("../use-subscription", () =>
  ({
  useSubscription: (_client: unknown, method: string) =>
    {
    if (method === "vehicle.get")
      {
      return { data: holder.owner === null ? null : { username: holder.owner, id: "DEMO", connection: { online: true } }, status: "live", error: null, httpStatus: 200, changes: [] };
      }
    return { data: { items: [] }, status: "live", error: null, httpStatus: 200, changes: [] };
    },
  }));

it("hides command buttons from a viewer", () =>
  {
  holder.account = { username: "viewer", admin: false, mustChange: false };
  holder.owner = "demo";
  render(<Vehicle id="DEMO" tab="status" />);
  // Round W3/W4: the command toolbar moved to the status dashboard's
  // summary strip; a viewer gets no command control anywhere.
  expect(screen.queryByRole("button", { name: "Lock" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Wake" })).toBeNull();
  expect(screen.queryByText("Module password")).toBeNull();
  expect(screen.queryByRole("tab", { name: "Settings" })).toBeNull();
  });

it("shows the settings tab and the module password card to the owner and to an admin", () =>
  {
  holder.account = { username: "Demo", admin: false, mustChange: false };
  holder.owner = "demo";
  const { unmount } = render(<Vehicle id="DEMO" tab="status" />);
  expect(screen.getByRole("tab", { name: "Settings" })).toBeTruthy();
  unmount();
  holder.account = { username: "viewer", admin: true, mustChange: false };
  holder.owner = "demo";
  render(<Vehicle id="DEMO" tab="settings" />);
  // SPEC §25 decision 17: the module password card is for the owner and
  // admins, on the Settings tab since round W3.
  expect(screen.getByText("Module password")).toBeTruthy();
  });
