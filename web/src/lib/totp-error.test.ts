// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins totpMessage: the known TOTP problem codes map to their sentences,
// everything else keeps the caller's neutral fallback.

import { expect, it } from "vitest";
import { totpMessage } from "./totp-error";

it("totp_replayed asks the user to wait for the next code", () =>
  {
  expect(totpMessage("totp_replayed", "fallback")).toBe("This code was just used. Wait for the next code.");
  });

it("totp_invalid says the code is not correct", () =>
  {
  expect(totpMessage("totp_invalid", "fallback")).toBe("That code is not correct.");
  });

it("any other or absent problem keeps the neutral fallback", () =>
  {
  expect(totpMessage("something_else", "Not accepted.")).toBe("Not accepted.");
  expect(totpMessage(null, "Not accepted.")).toBe("Not accepted.");
  expect(totpMessage(undefined, "Not accepted.")).toBe("Not accepted.");
  });
