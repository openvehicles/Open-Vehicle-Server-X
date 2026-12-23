// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { Agent as HttpAgent } from "node:http";
import { defineConfig } from "vite";

export default defineConfig((env) =>
  {
  const dev = env.command === "serve";
  return {
    // The server serves the UI under `[http] ui_path` (SPEC §12, §15) and
    // writes a matching <base href> into the index page. Relative asset
    // URLs make the built bundle load under any base ("/" or "/app/")
    // without a rebuild; the router resolves its paths against
    // document.baseURI (lib/base.ts).
    base: "./",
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
    server: dev
      ? {
        proxy:
          {
          "/api":
            {
            target: process.env.OVMS_API_ORIGIN ?? "http://127.0.0.1:6868",
            ws: true,
            // Dev-only: the server closes idle keep-alive connections
            // (header_read_timeout) and this proxy does not retry a reset
            // stream, so a request that lands on a just-closed socket dies
            // (ECONNRESET) or arrives truncated. Connection: close makes the
            // server answer and hang up per request, so no socket is ever
            // reused and the race cannot happen; production serves the UI
            // same-origin and never goes through this proxy. (Stage 3,
            // orchestrator fix.) The header goes only to plain requests:
            // an upgrade request needs its Connection: Upgrade semantics,
            // and a WebSocket upgrade carrying Connection: close never
            // opens (round w6 probe: error + close 1006 before open).
            configure: (proxy) =>
              {
              proxy.on("proxyReq", (proxyReq, request) =>
                {
                if (!request.headers.upgrade)
                  {
                  proxyReq.setHeader("Connection", "close");
                  }
                });
              },
            agent: new HttpAgent({ keepAlive: false }),
            },
          },
        }
      : undefined,
    };
  });
