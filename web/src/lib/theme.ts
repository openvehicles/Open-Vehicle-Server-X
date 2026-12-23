// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";

// The theme switch (site frame) toggles the `dark` class on <html>; there
// is no media query and no other writer of the class. Reading it back
// through one hook keeps every consumer in step with the toggle, live.

export function isDarkTheme(): boolean
  {
  return document.documentElement.classList.contains("dark");
  }

// Follows the theme switch live: a MutationObserver on the `class`
// attribute of <html> (round ui7, item 2 — the map's tile filter must
// follow the toggle without a reload).
export function useDarkTheme(): boolean
  {
  const [dark, setDark] = useState(isDarkTheme);
  useEffect(() =>
    {
    const observer = new MutationObserver(() => setDark(isDarkTheme()));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () =>
      {
      observer.disconnect();
      };
    }, []);
  return dark;
  }
