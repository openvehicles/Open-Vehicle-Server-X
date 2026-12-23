// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the behaviour of the vehicle page's Access tab: revoking a grant
// behind a confirmation dialog, the Grant form's problem-code mapping and
// success flow, the "sharing is not available" fallback for old servers,
// and the rows of the access log.

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError } from "../rpc";
import { AccessTab, grantProblemMessage } from "./access-tab";

const rest = vi.hoisted(() => vi.fn());

const holder = vi.hoisted(() =>
  ({
  grants:
    {
    data: null as unknown,
    status: "live" as "idle" | "live" | "closed",
    error: null as string | null,
    httpStatus: null as number | null,
    },
  log:
    {
    data: null as unknown,
    status: "live" as "idle" | "live" | "closed",
    error: null as string | null,
    httpStatus: null as number | null,
    },
  }));

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

vi.mock("../session", () =>
  ({
  useSession: () =>
    ({
    account: { username: "alice", admin: false, mustChange: false, totp: false },
    client: {},
    go: () =>
      {
      },
    }),
  }));

vi.mock("../use-subscription", () =>
  ({
  useSubscription: (_client: unknown, method: string) =>
    method === "vehicle.access.list" ? holder.log : holder.grants,
  }));

// The contract's Grant example, not yet expired.
const GRANT_ID = "0193a5b2-7c4e-7d3a-9f21-4b6c8d0e1a2f";
const GRANT =
  {
  id: GRANT_ID,
  vehicle_id: "DEMO",
  grantee: "helper",
  perms: "read,command",
  created_by: "alice",
  created_at: "2026-12-18T08:30:00Z",
  expires_at: new Date(Date.now() + 60 * 60 * 1000).toISOString(),
  };

beforeEach(() =>
  {
  rest.mockReset();
  rest.mockResolvedValue(null);
  holder.grants = { data: null, status: "live", error: null, httpStatus: null };
  holder.log = { data: null, status: "live", error: null, httpStatus: null };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  });

it("access tab revoke asks for confirmation", async () =>
  {
  holder.grants.data = { items: [GRANT], next_cursor: null };
  render(<AccessTab id="DEMO" />);
  expect(screen.getByText("helper")).toBeTruthy();
  expect(screen.getByText("Read and command")).toBeTruthy();

  // The revoke button opens the confirm; nothing is deleted yet.
  fireEvent.click(screen.getByRole("button", { name: "Revoke access for helper" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("Revoke this grant?")).toBeTruthy();
  expect(rest).not.toHaveBeenCalled();

  // Cancel keeps the grant: nothing is deleted, and the dialog closes.
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(rest).not.toHaveBeenCalled();

  // Confirm revokes.
  fireEvent.click(screen.getByRole("button", { name: "Revoke access for helper" }));
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Revoke" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith("DELETE", `/api/v2/vehicles/DEMO/grants/${GRANT_ID}`),
    );
  });

it("grant form maps problem codes", async () =>
  {
  const user = userEvent.setup();
  rest.mockRejectedValue(new ApiError({ title: "Not found", status: 404, detail: "no user", code: "grantee_unknown" }));
  render(<AccessTab id="DEMO" />);
  await user.type(screen.getByLabelText("Username"), "nobody");
  fireEvent.click(screen.getByRole("button", { name: "Grant access" }));
  const message = await screen.findByRole("alert");
  expect(message.textContent).toBe(grantProblemMessage("grantee_unknown"));

  // Every contract code has a friendly line; unknown codes keep the
  // server's own detail.
  expect(grantProblemMessage("grantee_invalid")).toContain("cannot be given access");
  expect(grantProblemMessage("grant_duration")).toContain("one hour and 30 days");
  expect(grantProblemMessage("grant_limit")).toContain("maximum number");
  expect(grantProblemMessage("rate_limited")).toContain("Wait a while");
  expect(grantProblemMessage("validation")).toBe("");

  // A created grant clears the form and refreshes the subscription.
  rest.mockResolvedValue(GRANT);
  await user.clear(screen.getByLabelText("Username"));
  await user.type(screen.getByLabelText("Username"), "helper");
  fireEvent.click(screen.getByRole("button", { name: "Grant access" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith(
      "POST",
      "/api/v2/vehicles/DEMO/grants",
      { grantee: "helper", perms: "read", expires_at: expect.any(String) },
      ),
    );
  expect(screen.getByRole("status").textContent).toContain("helper can now reach DEMO");
  });

it("access tab unavailable on old server", () =>
  {
  // An old server answers "method not found" for the grant operations: no
  // HTTP status over the WebSocket, only the JSON-RPC error.
  holder.grants = { data: null, status: "closed", error: "Method not found", httpStatus: null };
  const { container } = render(<AccessTab id="DEMO" />);
  expect(screen.getByText("Sharing is not available on this server")).toBeTruthy();
  expect(screen.queryByText("Active grants")).toBeNull();
  expect(container.querySelector("form")).toBeNull();
  cleanup();

  // A REST 404 reads the same way.
  holder.grants = { data: null, status: "closed", error: "Not found", httpStatus: 404 };
  render(<AccessTab id="DEMO" />);
  expect(screen.getByText("Sharing is not available on this server")).toBeTruthy();
  });

it("the access log lists the subscription rows", () =>
  {
  holder.log.data =
    {
    items:
      [
      {
      id: "acc_1",
      vehicle_id: "DEMO",
      actor: "helper",
      actor_kind: "grant",
      kind: "view",
      started_at: "2026-12-18T09:00:00Z",
      last_at: "2026-12-18T09:20:00Z",
      detail: "status, metrics, history",
      },
      {
      id: "acc_2",
      vehicle_id: "DEMO",
      actor: "root",
      actor_kind: "admin",
      kind: "admin",
      started_at: "2026-12-18T10:00:00Z",
      last_at: "2026-12-18T10:00:00Z",
      detail: "vehicle.password.reveal",
      },
      ],
    next_cursor: null,
    };
  render(<AccessTab id="DEMO" />);
  expect(screen.getByText("helper")).toBeTruthy();
  expect(screen.getByText("View")).toBeTruthy();
  expect(screen.getByText("status, metrics, history")).toBeTruthy();
  expect(screen.getByText("root")).toBeTruthy();
  expect(screen.getByText("Admin")).toBeTruthy();
  expect(screen.getByText("vehicle.password.reveal")).toBeTruthy();
  });
