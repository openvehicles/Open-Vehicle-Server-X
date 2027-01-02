// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The articles of the old site: every address has its text, the text holds
// no active content, and the server has the same titles.
import { readFileSync } from "node:fs";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { href, parsePath } from "../../router";
import { Certificates } from "../pages/certificates";
import { OldPage } from "../pages/old";
import { OLD_PAGES, type OldSlug } from "./pages";

afterEach(cleanup);

const SLUGS = Object.keys(OLD_PAGES) as OldSlug[];

it.each(SLUGS)("%s shows its text at its old address", (slug) =>
  {
  const place = parsePath(`/${slug}`);
  expect(href(place)).toBe(`/${slug}`);
  const { container } = render(<OldPage slug={slug} />);
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe(OLD_PAGES[slug].title);
  expect(container.textContent?.length).toBeGreaterThan(300);
  expect(container.querySelector("script, iframe, style, img, [onclick], a[href^='javascript']")).toBeNull();
  });

it("the server has the same titles", () =>
  {
  const source = readFileSync("../crates/ovms-http/src/site.rs", "utf8");
  for (const slug of SLUGS)
    {
    expect(source).toContain(`("/${slug}", "${OLD_PAGES[slug].title}")`);
    }
  });

it("the certificates link to the three reports", () =>
  {
  render(<Certificates />);
  const links = screen.getAllByRole("link").map((link) => link.getAttribute("href"));
  expect(links).toEqual(["CE-DoC", "ROHS", "FCC"].map((name) => `https://www.openvehicles.com/downloads/OVMS-33-7600G-${name}.pdf`));
  });
