// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { FactTable } from "./fact-table";
import { CardGrid } from "./card-grid";
import { PageHeader } from "./page-header";
import { StatStrip } from "./stat-strip";
import { Toolbar } from "./toolbar";
import { SectionLabel } from "./section-label";
import { SectionCard } from "./section-card";
import { EmptyState } from "./empty-state";
import { LiveBanner, liveBannerText } from "./live-banner";

// The layout.test suite pins the page furniture of every vehicle, admin
// and account page: FactTable rows, CardGrid stretching and spanning,
// the StatStrip, PageHeader, Toolbar, SectionCard, SectionLabel, the
// empty states, and the live banner.

afterEach(cleanup);

it("FactTable puts one pair on each row and never wraps the value", () =>
  {
  const { container } = render(
    <FactTable
      items=
        {[
        { label: "Host", value: "ovms.example.org", copy: "ovms.example.org" },
        { label: "Two-factor authentication", value: "Off" },
        { label: "Empty", value: "" },
        ]}
    />,
    );
  const rows = container.querySelectorAll("dl > div");
  expect(rows.length).toBe(2);
  const value = screen.getByText("ovms.example.org");
  expect(value.className).toContain("whitespace-nowrap");
  expect(value.getAttribute("title")).toBe("ovms.example.org");
  // A long label never wraps: nowrap, ellipsis, and the full text in title.
  const label = screen.getByText("Two-factor authentication");
  expect(label.className).toContain("whitespace-nowrap");
  expect(label.className).toContain("text-ellipsis");
  expect(label.getAttribute("title")).toBe("Two-factor authentication");
  // The copy icon sits at the right end of the value cell, in its own slot.
  const copy = screen.getByRole("button", { name: "Copy Host" });
  expect(copy.parentElement?.className).toContain("justify-end");
  expect(rows[0]?.lastElementChild).toBe(copy.parentElement);
  });

it("CardGrid stretches its cards to one height", () =>
  {
  const { container } = render(
    <CardGrid>
      <div className="h-full" data-card>One</div>
      <div className="h-full" data-card>Two</div>
    </CardGrid>,
    );
  const grid = container.querySelector("[data-card-grid]");
  expect(grid?.className).toContain("items-stretch");
  expect(grid?.className).toContain("xl:grid-cols-2");
  for (const card of container.querySelectorAll("[data-card]"))
    {
    expect(card.className).toContain("h-full");
    }
  });

it("CardGrid spans the last card when the count is odd", () =>
  {
  // A stand-in card component, so the span has to reach the DOM node
  // through the wrapper path rather than a plain div.
  function Card({ children }: { children: ReactNode })
    {
    return <section data-card className="h-full">{children}</section>;
    }
  const { container } = render(
    <CardGrid>
      <Card>One</Card>
      <Card>Two</Card>
      <Card>Three</Card>
    </CardGrid>,
    );
  // The span has to be on the grid's own child. A class cloned onto a
  // component child never reaches the DOM node the grid lays out, which is
  // why an odd last card stayed at half width.
  const cells = container.querySelector("[data-card-grid]")?.children ?? [];
  expect(cells).toHaveLength(3);
  expect(cells[0]?.className).not.toContain("xl:col-span-2");
  expect(cells[1]?.className).not.toContain("xl:col-span-2");
  expect(cells[2]?.className).toContain("xl:col-span-2");
  expect(cells[2]?.querySelector("[data-card]")?.textContent).toBe("Three");
  });

// A child already spanning both columns closes its row, so "alone" is a
// position in the row, not an odd count of children.
function spansOf(kinds: Array<"span" | "half">): string[]
  {
  const { container } = render(
    <CardGrid>
      {kinds.map((kind, index) =>
        kind === "span"
          ? <div key={index} className="xl:col-span-2" data-item>{index}</div>
          : <div key={index} data-item>{index}</div>)}
    </CardGrid>,
    );
  const cells = container.querySelector("[data-card-grid]")?.children ?? [];
  const spans = Array.from(cells).map((cell) => cell.className.includes("xl:col-span-2") ? "span" : "half");
  cleanup();
  return spans;
  }

it("CardGrid spans a half card left alone by a spanning neighbour", () =>
  {
  // [span, half, span]: the half sits alone between two full rows.
  expect(spansOf(["span", "half", "span"])).toEqual(["span", "span", "span"]);
  // Nine halves after a span: the ninth is alone, the first eight pair up.
  expect(spansOf(["span", ..."half half half half half half half half half".split(" ") as "half"[]])).toEqual(
    ["span", "half", "half", "half", "half", "half", "half", "half", "half", "span"],
    );
  // An even run of halves pairs up; an odd run leaves the last one alone.
  expect(spansOf(["half", "half"])).toEqual(["half", "half"]);
  expect(spansOf(["half", "half", "half"])).toEqual(["half", "half", "span"]);
  // Nothing to lay out, and a lone spanning child, stay as they are.
  expect(spansOf([])).toEqual([]);
  expect(spansOf(["span"])).toEqual(["span"]);
  });

it("StatStrip gives every tile the same height", () =>
  {
  const { container } = render(
    <StatStrip tiles={[{ key: "mp", label: "MP", value: "1" }, { key: "apps", label: "Apps", value: "0", note: "5 browsers" }]} />,
    );
  const tiles = container.querySelectorAll("[data-tile]");
  expect(tiles.length).toBe(2);
  // The note line is reserved on every tile, so a qualifier adds no height.
  expect(tiles[0]?.className).toContain("h-[4.75rem]");
  expect(tiles[0]?.className).toBe(tiles[1]?.className);
  expect(tiles[0]?.querySelector("[data-tile-note]")?.textContent).toBe("");
  expect(tiles[1]?.querySelector("[data-tile-note]")?.textContent).toBe("5 browsers");
  });

it("a StatStrip note sits under the value and the value stays short", () =>
  {
  const { container } = render(
    <StatStrip tiles={[{ key: "apps", label: "Apps", value: "0", note: "5 browsers" }]} />,
    );
  const tile = container.querySelector("[data-tile=\"apps\"]") as HTMLElement;
  expect(tile.querySelector("[data-tile-note]")?.textContent).toBe("5 browsers");
  expect(tile.querySelector("[data-tile-note]")?.className).toContain("text-muted-foreground");
  expect(tile.textContent).not.toContain("·");
  });

it("PageHeader renders the breadcrumb, the title, the description and the actions", () =>
  {
  render(
    <PageHeader
      title="DEMO"
      description="Records the module stored for this vehicle, newest first."
      breadcrumbs={[<span key="a">Vehicles</span>, <span key="b">DEMO</span>]}
      actions={<button type="button">Connect a module</button>}
    />,
    );
  expect(screen.getByRole("navigation", { name: "Breadcrumb" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "DEMO" })).toBeTruthy();
  expect(screen.getByText("Records the module stored for this vehicle, newest first.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Connect a module" })).toBeTruthy();
  });

it("Toolbar puts the search, the count, the chips and the actions on one row", () =>
  {
  const { container } = render(
    <Toolbar
      search={{ value: "", onChange: () => undefined, placeholder: "Search…", label: "Search records", count: { shown: 2, total: 5 } }}
      chips={[{ key: "all", label: "All", pressed: true, onClick: () => undefined }]}
      actions={<button type="button">Refresh</button>}
    />,
    );
  const bar = container.querySelector("[data-toolbar]");
  expect(bar?.className).toContain("items-center");
  const box = screen.getByLabelText("Search records");
  expect(box.closest("[role='search']")?.className).toContain("w-80");
  expect(screen.getByText("2 of 5 shown")).toBeTruthy();
  expect(screen.getByRole("button", { name: "All" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("button", { name: "Refresh" })).toBeTruthy();
  });

it("SectionCard keeps 12 px under the title and 16 px above the body", () =>
  {
  const plain = render(<SectionCard title="Owner" icon={<span>i</span>}><p>body</p></SectionCard>);
  const described = render(<SectionCard title="Email" description="A confirmation link is sent."><p>body</p></SectionCard>);
  // The card's own spacing is fixed, so a description cannot push the body.
  expect(plain.container.querySelector("[data-slot='card']")?.className).toContain("gap-4");
  expect(described.container.querySelector("[data-slot='card']")?.className).toContain("gap-4");
  // 12 px from the title to the description, and none of the header's own gap.
  const description = described.container.querySelector("[data-slot='card-description']");
  expect(description?.className).toContain("mt-3");
  expect(described.container.querySelector("[data-slot='card-header']")?.className).toContain("gap-0");
  plain.unmount();
  described.unmount();
  });

it("SectionLabel is the one label allowed above a card group", () =>
  {
  const { container } = render(<SectionLabel>Delivery targets</SectionLabel>);
  const label = container.querySelector("[data-section-label]");
  expect(label?.textContent).toBe("Delivery targets");
  expect(label?.className).toContain("uppercase");
  });

it("an empty state inside a card is one muted line, and a tab may use the block", () =>
  {
  const line = render(<EmptyState variant="line" title="None yet." />);
  expect(line.container.querySelector("[data-empty='line']")?.textContent).toBe("None yet.");
  line.unmount();
  const block = render(<EmptyState title="No history records." />);
  expect(block.container.querySelector("[data-empty='block']")).toBeTruthy();
  });

it("the live banner names a closed connection and a refused one", () =>
  {
  expect(liveBannerText(null, null)).toBe("Live updates are not connected. The status shown may be out of date.");
  expect(liveBannerText(403, null)).toBe("The server refused the live connection from this address.");
  expect(liveBannerText(403, "ovms.example.org")).toContain("Open the web UI at ovms.example.org.");
  });

it("the live banner offers a Retry that reconnects", async () =>
  {
  const user = userEvent.setup();
  const retry = vi.fn();
  render(<LiveBanner httpStatus={null} onRetry={retry} />);
  expect(screen.getByText("Live updates are not connected. The status shown may be out of date.")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(retry).toHaveBeenCalledOnce();
  });
