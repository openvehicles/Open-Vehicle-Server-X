// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";

// Every facts layout in the app is a FactTable: one pair per row. A page
// that brings back a multi-pair row, or a hand-made label/value grid, fails
// here.
const ROOT = join(import.meta.dirname, "..");

const BANNED =
  [
  "DefList",
  "PageGrid",
  "grid-cols-[max-content_1fr_max-content_1fr]",
  "grid-cols-[auto_1fr_auto_1fr]",
  "sm:grid-cols-[max-content_1fr]",
  ];

// Every page source under pages/, recursively.
function filesOf(dir: string): string[]
  {
  const found: string[] = [];
  for (const name of readdirSync(dir))
    {
    const path = join(dir, name);
    if (statSync(path).isDirectory())
      {
      found.push(...filesOf(path));
      }
    else if (name.endsWith(".tsx") && !name.endsWith(".test.tsx"))
      {
      found.push(path);
      }
    }
  return found;
  }

it("no page renders a facts layout other than FactTable", () =>
  {
  const offenders: string[] = [];
  for (const path of filesOf(join(ROOT, "pages")))
    {
    const text = readFileSync(path, "utf8");
    for (const banned of BANNED)
      {
      if (text.includes(banned))
        {
        offenders.push(`${path} uses ${banned}`);
        }
      }
    }
  expect(offenders).toEqual([]);
  });

// A card inside a card: a SectionCard (or a raw Card) whose body contains
// another. The components themselves are the only place a card is defined.
function cardBodies(text: string): string[]
  {
  const bodies: string[] = [];
  const open = /<SectionCard\b|<Card[\s>]/g;
  let match = open.exec(text);
  while (match !== null)
    {
    const start = match.index + match[0].length;
    const closeAt = text.indexOf(match[0].startsWith("<SectionCard") ? "</SectionCard>" : "</Card>", start);
    if (closeAt !== -1)
      {
      bodies.push(text.slice(start, closeAt));
      }
    match = open.exec(text);
    }
  return bodies;
  }

it("no page nests a card inside a card", () =>
  {
  const offenders: string[] = [];
  for (const path of filesOf(join(ROOT, "pages")))
    {
    const text = readFileSync(path, "utf8");
    for (const body of cardBodies(text))
      {
      if (/<SectionCard\b|<Card[\s>]/.test(body))
        {
        offenders.push(path);
        break;
        }
      }
    }
  expect(offenders).toEqual([]);
  });

// Text in the content area lives in a card, the page header, the toolbar
// or a SectionLabel. A medium-weight paragraph written straight into a
// page, outside any card, is the thing this round removed.
function looseHeadings(text: string): boolean
  {
  const stripped = text.replace(/<SectionCard\b[\s\S]*?<\/SectionCard>/g, "").replace(/<Card[\s>][\s\S]*?<\/Card>/g, "");
  return /<p className="[^"]*font-medium/.test(stripped);
  }

it("no page puts a heading outside a card, the header, the toolbar or a section label", () =>
  {
  const offenders: string[] = [];
  for (const path of filesOf(join(ROOT, "pages")))
    {
    if (looseHeadings(readFileSync(path, "utf8")))
      {
      offenders.push(path);
      }
    }
  expect(offenders).toEqual([]);
  });
