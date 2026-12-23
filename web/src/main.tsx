// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app";
import { readSsrBlock } from "./lib/ssr";
import "./index.css";

// A server-rendered forum page embeds the anonymous answers (SPEC
// 26.14). The block is read before the render, which replaces the
// server markup — createRoot, never hydrateRoot.
readSsrBlock();

const root = document.getElementById("root");
if (root)
  {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
  }
