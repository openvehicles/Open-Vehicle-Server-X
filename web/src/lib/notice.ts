// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// A one-shot notice carried across an in-app navigation on sessionStorage:
// a page that ends the session (for example the account's danger zone)
// leaves a sentence here, and the sign-in page shows it once and clears
// it. Storage may be unavailable; the notice is only a courtesy, so every
// access is guarded and degrades to "no notice".
const KEY = "ovms-notice";

// Leave the one-shot notice for the next page to show.
export function setNotice(text: string): void
  {
  try
    {
    sessionStorage.setItem(KEY, text);
    }
  catch
    {
    }
  }

// The pending notice, if storage was writable and one is set.
export function peekNotice(): string | null
  {
  try
    {
    return sessionStorage.getItem(KEY);
    }
  catch
    {
    return null;
    }
  }

// Drop the notice once it has been shown.
export function clearNotice(): void
  {
  try
    {
    sessionStorage.removeItem(KEY);
    }
  catch
    {
    }
  }
