// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import MarkdownEditor from "./markdown-editor";

// The shared Markdown editor of the forum and support forms (SPEC 26.12
// "Editor"): the owner's toolbar, its own preview off, the aria label on
// its textarea, and the image command that uploads through the caller's
// flow and inserts the Markdown it returns.

afterEach(cleanup);
afterEach(() =>
  {
  vi.restoreAllMocks();
  });

it("markdown editor renders the toolbar of SPEC 26.12", () =>
  {
  render(<MarkdownEditor value="" onChange={() => undefined} ariaLabel="Body" />);
  // Heading, bold, italic, strikethrough, bulleted list, numbered list,
  // quote, code, link. The image command joins only when the caller can
  // upload (the second test).
  for (const name of ["Insert Heading 1 (ctrl + 1)", "Add bold text (ctrl + b)", "Add italic text (ctrl + i)", "Add strikethrough text (ctrl + shift + x)", "Add unordered list (ctrl + shift + u)", "Add ordered list (ctrl + shift + o)", "Insert a quote (ctrl + q)", "Insert Code Block (ctrl + shift +j)", "Add a link (ctrl + l)"])
    {
    expect(screen.getAllByTitle(name).length).toBeGreaterThan(0);
    }
  expect(screen.queryByTitle("Insert image")).toBeNull();
  // Its own preview is off: no preview toggle of the library.
  expect(screen.queryByTitle("Toggle preview")).toBeNull();
  // The textarea carries the caller's label.
  expect(screen.getByLabelText("Body")).toBeTruthy();
  });

it("the image command uploads the picked file and inserts the markdown", async () =>
  {
  const seen: string[] = [];
  render(
    <MarkdownEditor
    value=""
    onChange={(next) => seen.push(next)}
    ariaLabel="Body"
    onImage={() => Promise.resolve("![diag.png](attachment:77)")}
    />
    );
  // A file dialog cannot open in jsdom; the command builds an input of
  // its own, so the test stubs createElement to hand back one that picks
  // a file at once.
  const input = document.createElement("input");
  input.type = "file";
  const picks = new File(["png"], "diag.png", { type: "image/png" });
  Object.defineProperty(input, "click", { value: () => input.onchange!(new Event("change")) });
  Object.defineProperty(input, "files", { value: [picks] });
  const realCreate = document.createElement.bind(document);
  vi.spyOn(document, "createElement").mockImplementation((tag: string) => (tag === "input" ? input : realCreate(tag)));
  screen.getByTitle("Insert image").click();
  await vi.waitFor(() => expect(seen.some((value) => value.includes("![diag.png](attachment:77)"))).toBe(true));
  });
