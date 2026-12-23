// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { Json, Row } from "../rpc";

// The server-side rendering hand-off (SPEC 26.14 "Embedded data", "Start
// of the SPA"). The server writes the answers an anonymous reader would
// fetch into `<script type="application/json" id="ovms-ssr">`, with the
// request path and query in `path` and one entry per operation in `ops`.
// The SPA reads the block once at start; `takeSsr` then hands each
// operation's result out once, for equal params, while the page still
// sits at the path the block was rendered for.
//
// Rule of this round: the block is the anonymous answer, so a signed-in
// visitor never takes it — the forum API fetches with the visitor's
// credential, which refreshes the per-user parts (`unread`, `can`,
// following). `setSsrVisitorSignedIn` carries the session's answer;
// until it says otherwise the visitor reads as anonymous.

const SSR_ELEMENT_ID = "ovms-ssr";

type SsrEntry =
  {
  params: Row;
  result: Json;
  };

type SsrBlock =
  {
  path: string;
  ops: Record<string, SsrEntry>;
  };

let block: SsrBlock | null = null;
let signedIn = false;

// The session's answer (session.tsx, after the first `me.get`). The
// forum pages render only once the session is ready, so the flag is
// settled before the first forum read.
export function setSsrVisitorSignedIn(value: boolean): void
  {
  signedIn = value;
  }

// A JSON object (not an array or null), the shape check every field read starts with.
function isRow(value: Json | undefined | null): value is Row
  {
  return typeof value === "object" && value !== null && !Array.isArray(value);
  }

// Whether parsed JSON has the block's shape: a path plus per-op entries that carry params.
function isSsrBlock(value: Json): value is SsrBlock
  {
  if (!isRow(value) || typeof value.path !== "string" || !isRow(value.ops))
    {
    return false;
    }
  for (const entry of Object.values(value.ops))
    {
    if (!isRow(entry) || !isRow(entry.params))
      {
      return false;
      }
    }
  return true;
  }

// Reads the block once. The element is removed whatever it held — the
// render below replaces the server markup either way. Bad or wrongly
// shaped JSON is logged and ignored, never thrown: the SPA then simply
// fetches everything as before.
export function readSsrBlock(doc: Document = document): void
  {
  const element = doc.getElementById(SSR_ELEMENT_ID);
  if (element === null)
    {
    return;
    }
  element.remove();
  block = null;
  let parsed: Json;
  try
    {
    parsed = JSON.parse(element.textContent ?? "") as Json;
    }
  catch
    {
    console.warn("ovms: the embedded forum data is not valid JSON; it is ignored.");
    return;
    }
  if (!isSsrBlock(parsed))
    {
    console.warn("ovms: the embedded forum data has the wrong shape; it is ignored.");
    return;
    }
  block = parsed;
  }

// The one-shot answer of an operation the server already rendered, or
// null when the caller must fetch: the visitor is signed in, there was
// no usable block, the page has left the rendered path, the params
// differ, or the answer was already taken.
export function takeSsr(operationId: string, params: Row): Json | null
  {
  if (signedIn || block === null)
    {
    return null;
    }
  if (location.pathname + location.search !== block.path)
    {
    // The SPA left the rendered page: the block can never match again,
    // so it is dropped instead of kept for a stale later return.
    block = null;
    return null;
    }
  const entry = block.ops[operationId];
  if (entry === undefined || !sameParams(entry.params, params))
    {
    return null;
    }
  delete block.ops[operationId];
  return entry.result;
  }

// The params match when both have the same keys with the same string
// values: the block stores what the page sends on the wire, and the
// page's number 2 and the wire's "2" are the same page.
function sameParams(stored: Row, sent: Row): boolean
  {
  const left = normaliseParams(stored);
  const right = normaliseParams(sent);
  return left.length === right.length && left.every((entry, index) => entry === right[index]);
  }

// The params as sorted "key=value" strings, undefined and null dropped.
function normaliseParams(params: Row): string[]
  {
  return Object.keys(params)
    .filter((key) => params[key] !== undefined && params[key] !== null)
    .sort()
    .map((key) => `${key}=${normaliseValue(params[key])}`);
  }

// One param value as the string the comparison sees (objects JSON-encoded).
function normaliseValue(value: Json): string
  {
  if (typeof value === "object")
    {
    return JSON.stringify(value);
    }
  return String(value);
  }
