// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { describe, expect, it } from "vitest";
import { usernameError, vehicleIdError } from "./names";

// The contract's `Username` (Drupal 7 `user_validate_name`, reversed
// 2026-12-17 for Perl parity) and `VehicleId` schemas, checked client-side
// by the same helpers the forms use.
describe("names", () =>
  {
  it("username with space and at accepted", () =>
    {
    expect(usernameError("Ann Lee @home+'s car -")).toBe(null);
    expect(usernameError("demo")).toBe(null);
    expect(usernameError("user+tag@example")).toBe(null);
    });

  it("username still rejects what Drupal rejects", () =>
    {
    expect(usernameError("")).toBe("Enter a username.");
    expect(usernameError(" lead")).not.toBe(null);
    expect(usernameError("trail ")).not.toBe(null);
    expect(usernameError("two  spaces")).not.toBe(null);
    expect(usernameError("has,comma")).not.toBe(null);
    expect(usernameError("has:colon")).not.toBe(null);
    expect(usernameError("has/slash")).not.toBe(null);
    expect(usernameError("has\"quote")).not.toBe(null);
    expect(usernameError("a".repeat(61))).not.toBe(null);
    });

  it("vehicle id keeps the strict rule", () =>
    {
    expect(vehicleIdError("CAR-1_2.x")).toBe(null);
    expect(vehicleIdError("")).toBe("Enter the vehicle ID.");
    expect(vehicleIdError("*")).not.toBe(null);
    expect(vehicleIdError("MY CAR")).not.toBe(null);
    expect(vehicleIdError("CAR+1")).not.toBe(null);
    expect(vehicleIdError("CAR#1")).not.toBe(null);
    expect(vehicleIdError("CAR,1")).not.toBe(null);
    expect(vehicleIdError("CAR/1")).not.toBe(null);
    expect(vehicleIdError("a".repeat(33))).not.toBe(null);
    });
  });
