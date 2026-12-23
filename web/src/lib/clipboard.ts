// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Clipboard writes. The old `copyText` in `pages/vehicle-password.ts`
// swallowed every failure; the Copy button has to know whether the copy
// worked, so the promise now answers true when the text is on the
// clipboard and false when the browser refused (or has no clipboard at
// all). Callers that do not care keep calling it fire-and-forget.
export async function copyText(text: string): Promise<boolean>
  {
  if (!navigator.clipboard?.writeText)
    {
    return false;
    }
  try
    {
    await navigator.clipboard.writeText(text);
    return true;
    }
  catch
    {
    return false;
    }
  }
