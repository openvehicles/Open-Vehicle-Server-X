// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { HelpMarkdown } from "./help-markdown";
import helpText from "./new-ticket-help.md?raw";

afterEach(cleanup);

// The help panel's Markdown now renders through the preview component of
// `@uiw/react-md-editor` (SPEC §26.13 "Guidance"): whatever the one file
// uses renders, every link opens in a new tab, and the look stays the
// panel's (`.help-markdown` in index.css).

it("renders paragraphs and opens every link in a new tab", () =>
  {
  render(<HelpMarkdown text={"First **bold** paragraph.\n\nSecond with [forums](/forum) and <https://example.com>."} />);
  const root = document.querySelector("[data-help-markdown]")!;
  expect(root.querySelectorAll("p").length).toBe(2);
  const links = screen.getAllByRole("link");
  expect(links.length).toBe(2);
  for (const link of links)
    {
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toContain("noopener");
    }
  expect(screen.getByText("bold").tagName).toBe("STRONG");
  });

it("renders code spans as code, not raw backticks", () =>
  {
  render(<HelpMarkdown text={"type `module summary` and copy"} />);
  const root = document.querySelector("[data-help-markdown]")!;
  expect(root.querySelector("code")?.textContent).toBe("module summary");
  expect(root.textContent).not.toContain("`module summary`");
  });

it("renders the bundled help text with its links", () =>
  {
  render(<HelpMarkdown text={helpText} />);
  const body = document.querySelector("[data-help-markdown]")!.textContent ?? "";
  // The owner's words, from the one file the panel is edited in.
  expect(body).toContain("When raising a support ticket, please help us to help you.");
  expect(body).toContain("Flash-from-Web");
  expect(body).toContain("GitHub issue tracker");
  const link = screen.getByRole("link", { name: "forums" });
  expect(link.getAttribute("href")).toBe("/forum");
  expect(link.getAttribute("target")).toBe("_blank");
  expect(screen.getByRole("link", { name: "https://github.com/openvehicles/Open-Vehicle-Monitoring-System-3/issues" })).toBeTruthy();
  });
