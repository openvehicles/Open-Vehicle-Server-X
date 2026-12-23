// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

(function ()
  {
  var stored = null;
  try
    {
    stored = localStorage.getItem("ovms-theme");
    }
  catch (err)
    {
    stored = null;
    }
  var dark = stored !== "light";
  if (dark)
    {
    document.documentElement.classList.add("dark");
    }
  })();
