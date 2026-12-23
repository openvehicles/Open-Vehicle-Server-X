// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

/* discuss.js — the one JavaScript file of the discussion pages (SPEC 26.3).
   The forum and support pages are React (section 15.1), so the only pages
   that still load this file are the server-rendered unsubscribe and
   spammer-confirm pages, and the one live behaviour on them is the theme
   toggle (section 15). The dead preview, upload and split-view pane code
   (its innerHTML included) is gone; review sec6 INJ-8. */
(function ()
  {
  "use strict";
  var doc = document;
  var root = doc.documentElement;

  /* Theme (SPEC 15). */
  function theme()
    {
    var stored = null;
    try
      {
      stored = localStorage.getItem("ovms-theme");
      }
    catch (err)
      {
      }
    if (stored === "dark" || stored === "light")
      {
      return stored;
      }
    return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    }

  root.setAttribute("data-theme", theme());
  var toggle = doc.querySelector("[data-theme-toggle]");
  if (toggle)
    {
    toggle.addEventListener("click", function ()
      {
      var next = theme() === "dark" ? "light" : "dark";
      try
        {
        localStorage.setItem("ovms-theme", next);
        }
      catch (err)
        {
        }
      root.setAttribute("data-theme", next);
      });
    }
  })();
