// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { EntityLink } from "./entity-link";

// The entity-link suite pins rule 7: vehicle ids and admin user links
// navigate through the router on a plain click (browser behaviour on
// ctrl-click), a non-admin sees a username as plain text, and extra
// props reach the anchor.

const holder = vi.hoisted(() =>
  ({
  account: { username: "alice", admin: true, mustChange: false } as { username: string; admin: boolean; mustChange: boolean } | null,
  go: vi.fn(),
  }));

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: holder.account,
    client: {},
    go: holder.go,
    }),
  }));

afterEach(() =>
  {
  cleanup();
  holder.go.mockReset();
  });

it("a vehicle link points at the vehicle page and navigates on a plain click", async () =>
  {
  const user = userEvent.setup();
  render(<EntityLink kind="vehicle" id="CAR1" />);
  const link = screen.getByRole("link", { name: "CAR1" });
  expect(link.getAttribute("href")).toBe("/vehicles/CAR1");
  await user.click(link);
  expect(holder.go).toHaveBeenCalledWith({ name: "vehicle", id: "CAR1", tab: "status" });
  });

it("a ctrl-click keeps the browser behaviour", async () =>
  {
  render(<EntityLink kind="vehicle" id="CAR1" />);
  const link = screen.getByRole("link", { name: "CAR1" });
  link.dispatchEvent(new MouseEvent("click", { ctrlKey: true, bubbles: true, cancelable: true }));
  expect(holder.go).not.toHaveBeenCalled();
  expect(link.getAttribute("href")).toBe("/vehicles/CAR1");
  });

it("an admin sees a user link to the user page", async () =>
  {
  const user = userEvent.setup();
  render(<EntityLink kind="user" id="bob" />);
  const link = screen.getByRole("link", { name: "bob" });
  expect(link.getAttribute("href")).toBe("/admin/users/bob");
  await user.click(link);
  expect(holder.go).toHaveBeenCalledWith({ name: "admin", section: "users", user: "bob" });
  });

it("a non-admin sees a username as plain text", () =>
  {
  holder.account = { username: "alice", admin: false, mustChange: false };
  render(<EntityLink kind="user" id="bob" />);
  expect(screen.queryByRole("link")).toBeNull();
  expect(screen.getByText("bob")).toBeTruthy();
  holder.account = { username: "alice", admin: true, mustChange: false };
  });

it("forwards data attributes and className", () =>
  {
  render(<EntityLink kind="vehicle" id="CAR1" data-entity="CAR1" className="font-mono">Demo car</EntityLink>);
  const link = screen.getByRole("link", { name: "Demo car" });
  expect(link.getAttribute("href")).toBe("/vehicles/CAR1");
  expect(link.getAttribute("data-entity")).toBe("CAR1");
  expect(link.className).toContain("font-mono");
  });
