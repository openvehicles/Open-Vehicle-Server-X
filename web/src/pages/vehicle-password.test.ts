// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { describe, expect, it } from "vitest";
import { vehiclePasswordError, vehiclePasswordOf } from "./vehicle-password";

// The contract's `VehiclePasswordValue`: 1 to 255 printable ASCII
// characters (0x21-0x7E), no spaces. The check runs before the form sends.
describe("vehiclePasswordError", () =>
  {
  it("accepts an empty password (the server generates one)", () =>
    {
    expect(vehiclePasswordError("")).toBeNull();
    });

  it("accepts printable ASCII without spaces", () =>
    {
    expect(vehiclePasswordError("module-pass_1!")).toBeNull();
    expect(vehiclePasswordError("!\"#$%&'()*+,-./")).toBeNull();
    });

  it("rejects spaces and other non-printable characters", () =>
    {
    expect(vehiclePasswordError("has space")).toBeTruthy();
    expect(vehiclePasswordError("tab\there")).toBeTruthy();
    expect(vehiclePasswordError("unix\u00a0space")).toBeTruthy();
    });

  it("rejects a password over 255 characters", () =>
    {
    expect(vehiclePasswordError("a".repeat(255))).toBeNull();
    expect(vehiclePasswordError("a".repeat(256))).toBeTruthy();
    });
  });

describe("vehiclePasswordOf", () =>
  {
  it("reads vehicle_password from the create and regenerate answers", () =>
    {
    expect(vehiclePasswordOf({ id: "MYCAR", vehicle_password: "generated-1" })).toBe("generated-1");
    });

  it("answers null when the answer carries no password", () =>
    {
    expect(vehiclePasswordOf({ id: "MYCAR" })).toBeNull();
    expect(vehiclePasswordOf(null)).toBeNull();
    expect(vehiclePasswordOf("nope")).toBeNull();
    });
  });
