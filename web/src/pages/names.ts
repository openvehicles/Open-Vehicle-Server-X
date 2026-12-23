// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The contract's name rules (docs/api/http-v2.openapi.yaml, schemas
// `Username` and `VehicleId`, reversed 2026-12-17 for Perl parity). The
// forms check client-side what the server will enforce, so a bad name
// never leaves the page.

// Username: the Drupal 7 `user_validate_name` rule, as the contract's
// ECMAScript pattern. 1 to 60 characters; ASCII letters, digits, space and
// `@ + _ . ' -`; non-ASCII except the ranges the contract excludes; no
// leading, trailing or double space. Drupal names hold spaces, `@` and
// apostrophes (openvehicles.module ships on such a Drupal), so the old
// `A-Za-z0-9._-` rule is gone.
const USERNAME =
  /^(?! )(?!.* $)(?!.*  )[^\u0000-\u001F\u007F-\u00A0\u00AD\u2000-\u200F\u2028-\u202F\u205F-\u206F\uFEFF\uFF01-\uFF60\uFFF9-\uFFFD!"#$%&()*,/:;<=>?\[\\\]^`{|}~]{1,60}$/;

// The username error message, or null when the name is acceptable.
export function usernameError(username: string): string | null
  {
  if (username === "")
    {
    return "Enter a username.";
    }
  if (!USERNAME.test(username))
    {
    return "That username is not allowed. Use 1 to 60 characters of letters, digits, spaces and @ + _ . ' -; a space may not lead, trail or double.";
    }
  return null;
  }

// Vehicle ID: 1 to 32 characters; no whitespace, `,`, `/`, `+`, `#` or
// control character; not the single character `*`. The ID goes into MQTT
// topics and a space-separated protocol line, so it stays strict.
const VEHICLE_ID = /^(?!\*$)[^\s,/+#\u0000-\u001F\u007F-\u009F]{1,32}$/;

// The vehicle ID error message, or null when the ID is acceptable.
export function vehicleIdError(id: string): string | null
  {
  if (id === "")
    {
    return "Enter the vehicle ID.";
    }
  if (!VEHICLE_ID.test(id))
    {
    return "That vehicle ID is not allowed. Use 1 to 32 characters with no space, comma, slash, plus or hash.";
    }
  return null;
  }
