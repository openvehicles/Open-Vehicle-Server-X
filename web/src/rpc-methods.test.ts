// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The contract guard for the UI: every RPC method string in the web
// source must name an operation the HTTP or WebSocket contract declares.

/// <reference types="node" />
import { readdirSync, readFileSync, statSync } from "fs";
import { dirname, join } from "path";
import { fileURLToPath } from "url";
import { expect, it } from "vitest";

const src = dirname(fileURLToPath(import.meta.url));
const root = join(src, "..", "..");

// Every .ts/.tsx source under web/src, the files the method scan walks.
function files(dir: string, out: string[])
  {
  for (const name of readdirSync(dir))
    {
    if (name.endsWith(".test.ts") || name.endsWith(".test.tsx"))
      {
      continue;
      }
    const path = join(dir, name);
    if (statSync(path).isDirectory())
      {
      files(path, out);
      }
    else if (name.endsWith(".ts") || name.endsWith(".tsx"))
      {
      out.push(path);
      }
    }
  }

// The operationIds (and $ref consts) named in one contract document.
function allowed(text: string): Set<string>
  {
  const names = new Set<string>();
  for (const match of text.matchAll(/operationId:\s*([A-Za-z0-9.]+)/g))
    {
    names.add(match[1]);
    }
  for (const match of text.matchAll(/const:\s*([A-Za-z0-9.]+)/g))
    {
    names.add(match[1]);
    }
  return names;
  }

// The union of the HTTP and WebSocket contracts' operation names.
function contractNames(): Set<string>
  {
  const openapi = readFileSync(join(root, "docs/api/http-v2.openapi.yaml"), "utf8");
  const asyncapi = readFileSync(join(root, "docs/api/ws-v2.asyncapi.yaml"), "utf8");
  const names = allowed(openapi);
  for (const name of allowed(asyncapi))
    {
    names.add(name);
    }
  return names;
  }

it("every RPC method string in the UI is in the HTTP or WebSocket contract", () =>
  {
  const names = contractNames();
  const paths: string[] = [];
  files(src, paths);
  const used = new Set<string>();
  const method = /["']((?:auth|me|server|api|vehicle|vehicles|subscription|session)\.[A-Za-z0-9.]+)["']/g;
  for (const path of paths)
    {
    const text = readFileSync(path, "utf8");
    for (const match of text.matchAll(method))
      {
      used.add(match[1]);
      }
    }
  const missing = [...used].filter((name) => !names.has(name)).sort();
  expect(missing, missing.join(", ")).toEqual([]);
  expect(used.has("vehicle.commands.create")).toBe(true);
  expect(used.has("vehicle.notifications.list")).toBe(true);
  expect(used.has("vehicle.command.get")).toBe(true);
  expect(used.has("me.get")).toBe(true);
  });

it("the passkey operations are covered by the contract the guard checks", () =>
  {
  // The passkey pages reach these operations over REST, the way every other
  // auth.* call is handled; the guard's allowed set comes from the HTTP
  // contract's operationIds, so each name must be there.
  const names = contractNames();
  for (const name of ["me.passkeys.list", "me.passkeys.create", "me.passkeys.delete", "auth.passkey.options", "auth.passkey.verify"])
    {
    expect(names.has(name), name).toBe(true);
    }
  const asyncapi = readFileSync(join(root, "docs/api/ws-v2.asyncapi.yaml"), "utf8");
  // me.passkeys.* is x-websocket: true, so the WS call enum carries it.
  for (const name of ["me.passkeys.list", "me.passkeys.create", "me.passkeys.delete"])
    {
    expect(asyncapi, name).toContain(`- ${name}`);
    }
  // auth.passkey.* is REST only, like every other auth.* operation: it is
  // not in the WS enum and the UI must never call it over the socket.
  expect(asyncapi).not.toContain("auth.passkey.options");
  expect(asyncapi).not.toContain("auth.passkey.verify");
  });
