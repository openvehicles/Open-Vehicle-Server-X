// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// TOTP problem codes to sentences. Until the server distinguishes a
// replayed code (contract gap G1) the caller passes its own neutral
// fallback; once `totp_replayed` lands the exact texts come from here.
export function totpMessage(problem: string | null | undefined, fallback: string): string
  {
  if (problem === "totp_replayed")
    {
    return "This code was just used. Wait for the next code.";
    }
  if (problem === "totp_invalid")
    {
    return "That code is not correct.";
    }
  return fallback;
  }
