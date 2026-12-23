// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { Session } from "./session";
import { Shell } from "./shell";

// Round w7: the admin section is gated in the shell — the sidebar link only
// exists for admins, and the route answers a direct /admin visit from a
// non-admin with the app's static not-allowed state (the vehicle page's
// "Vehicle not found" shape).

const rest = vi.hoisted(() => vi.fn());

vi.mock("./rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("./rpc")>("./rpc");
  return {
    ...actual,
    rest,
    browserSocket: () =>
      ({
      send()
        {
        },
      close()
        {
        },
      readyState: 0,
      onopen: null,
      onmessage: null,
      onclose: null,
      }),
    };
  });

// The rest() mock of a signed-in session: me.get answers with the admin
// flag carried, admin lists come back empty.
function mockSignedIn(admin: boolean)
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/me")
      {
      return Promise.resolve({ username: admin ? "root" : "alice", admin, must_change_password: false });
      }
    if (path.startsWith("/api/v2/users"))
      {
      return Promise.resolve({ items: [], next_cursor: null });
      }
    return Promise.resolve({});
    });
  }

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  window.history.pushState(null, "", "/");
  });

// The route pages are lazy chunks (`Vehicles` and `Admin`, shell.tsx).
// The first import can outlast a query's poll window when the suite runs
// beside the cargo gates, so the modules are loaded here — before any
// test's assertion window — and the tests observe the pages, not the
// module load (the w4 house pattern).
beforeAll(async () =>
  {
  await import("./pages/vehicles");
  await import("./pages/admin");
  });

it("admin nav hidden for non-admins", async () =>
  {
  // A non-admin never sees the Admin link.
  window.history.pushState(null, "", "/vehicles");
  mockSignedIn(false);
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "Admin" })).toBeNull();
  cleanup();

  // An admin does.
  mockSignedIn(true);
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  expect(screen.getByRole("link", { name: "Admin" })).toBeTruthy();
  // The top bar names the signed-in user next to Sign out.
  expect(screen.getByText("root", { selector: "[data-signed-in]" })).toBeTruthy();
  });

it("direct /admin URL is gated for non-admins", async () =>
  {
  // The route gate: a non-admin who lands here directly (bookmark, deep
  // link) gets the static not-allowed state, and no admin data is fetched.
  window.history.pushState(null, "", "/admin");
  mockSignedIn(false);
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByText("Not allowed.")).toBeTruthy();
  expect(rest.mock.calls.filter((call) => call[1] === "/api/v2/users")).toHaveLength(0);
  cleanup();

  // An admin lands on the admin screens instead.
  mockSignedIn(true);
  window.history.pushState(null, "", "/admin");
  render(
    <Session>
      <Shell />
    </Session>,
  );
  // The shell breadcrumb is the one title; the page adds no second heading.
  expect(await screen.findByRole("heading", { name: "Users" })).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Admin" })).toBeNull();
  expect(await screen.findByText("No users yet.")).toBeTruthy();
  });

// Round ui6, item 11: the document title is plain text — the horse emoji
// the owner saw never comes back.
it("document.title is plain text with no emoji", async () =>
  {
  window.history.pushState(null, "", "/vehicles");
  mockSignedIn(false);
  render(
    <Session>
      <Shell />
    </Session>,
  );
  expect(await screen.findByRole("heading", { name: "Vehicles" })).toBeTruthy();
  expect(document.title).toBe("My OVMS · Open Vehicles");
  expect(/\p{Extended_Pictographic}/u.test(document.title)).toBe(false);
  });