// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { PageTabs } from "./page-tabs";

afterEach(cleanup);

// Round ui6, item 2: the tab list sits on the top edge of one bordered
// panel; the active tab is marked by the accent underline and foreground
// text, not a filled chip.
it("the active trigger is the line variant with the accent underline and foreground text", () =>
  {
  function probe(tab: string)
    {
    return (
      <PageTabs
        value={tab}
        onValueChange={() => undefined}
        tabs=
          {[
          { value: "status", label: "Status" },
          { value: "metrics", label: "Metrics" },
          ]}
      >
        <span>content</span>
      </PageTabs>
      );
    }
  const { container, rerender } = render(probe("status"));
  const status = screen.getByRole("tab", { name: "Status" });
  expect(status.getAttribute("data-active")).not.toBeNull();
  expect(status.className).toContain("data-active:!bg-transparent");
  expect(status.className).toContain("data-active:!text-foreground");
  expect(status.className).toContain("after:bg-primary");
  const list = screen.getByRole("tablist");
  expect(list.getAttribute("data-variant")).toBe("line");
  const metrics = screen.getByRole("tab", { name: "Metrics" });
  expect(metrics.getAttribute("data-active")).toBeNull();
  // Switching the value moves the active marker.
  rerender(probe("metrics"));
  expect(container.querySelector('[value="metrics"]')?.getAttribute("data-active")).not.toBeNull();
  });

it("the tab content is framed by the bordered panel", () =>
  {
  render(
    <PageTabs
      value="status"
      onValueChange={() => undefined}
      tabs=
        {[
        { value: "status", label: "Status" },
        { value: "metrics", label: "Metrics" },
        ]}
    >
      <span data-tab-content>content</span>
    </PageTabs>,
    );
  const panel = document.querySelector("[data-page-tabs-panel]") as HTMLElement;
  expect(panel).toBeTruthy();
  expect(panel.className).toContain("border");
  expect(panel.className).toContain("bg-card");
  expect(panel.className).toContain("rounded-lg");
  const body = document.querySelector("[data-page-tabs-body]") as HTMLElement;
  expect(body.className).toContain("p-4");
  expect(body.contains(document.querySelector("[data-tab-content]") as Node)).toBe(true);
  // The tab list sits on the panel's top edge.
  expect(panel.querySelector("[role='tablist']")).not.toBeNull();
  });

it("hidden tabs are not rendered", () =>
  {
  render(
    <PageTabs
      value="status"
      onValueChange={() => undefined}
      tabs=
        {[
        { value: "status", label: "Status" },
        { value: "shell", label: "Shell", hidden: true },
        ]}
    />,
    );
  expect(screen.queryByRole("tab", { name: "Shell" })).toBeNull();
  expect(screen.getByRole("tab", { name: "Status" })).toBeTruthy();
  });
