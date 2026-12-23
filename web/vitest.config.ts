// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig(
  {
  plugins:
    [
    react(),
    tailwindcss(),
    ],
  resolve:
    {
    alias:
      {
      "@": new URL("./src", import.meta.url).pathname,
      },
    },
  test:
    {
    environment: "happy-dom",
    include: ["src/**/*.test.ts", "src/**/*.test.tsx"],
    // The Markdown editor (@uiw/react-md-editor, SPEC 26.12) imports its
    // own CSS; outside Vite's pipeline Node cannot load it, so the
    // package runs inline in the test server.
    server:
      {
      deps:
        {
        inline: [/@uiw\//],
        },
      },
    },
  },
);
