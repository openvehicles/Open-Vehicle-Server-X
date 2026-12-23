// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { cn } from "cn";
import { Tabs as TabsPrimitive, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

// The shared tab strip of the web console (round ui6, owner item 2):
// one bordered panel with the tabs on its top edge, used by the vehicle,
// admin and account pages.

export type PageTab =
  {
  value: string;
  label: ReactNode;
  icon?: ReactNode;
  hidden?: boolean;
  };

// The one tab strip (round ui6, owner item 2): a line-variant tab list
// attached to the top edge of one bordered, slightly raised panel, and the
// active tab marked by an accent underline and foreground text. The tab's
// content sits inside the panel, so the tabs frame it instead of floating
// above it. The same pattern runs on the vehicle, admin and account pages.
// Tab state lives in the URL, so the caller owns `value` and
// `onValueChange`.
export function PageTabs({ value, onValueChange, tabs, header, children, className, fill }: {
  value: string;
  onValueChange: (value: string) => void;
  tabs: PageTab[];
  header?: ReactNode;
  children?: ReactNode;
  className?: string;
  // The shell tab fills the viewport: the strip stays put and the active
  // panel takes the rest of the column. Other pages scroll normally.
  fill?: boolean;
  })
  {
  return (
    <TabsPrimitive value={value} onValueChange={(next) => onValueChange(String(next))} className={cn("gap-0", fill ? "min-h-0 flex-1" : undefined, className)}>
      {header}
      <div
        className={cn(
        "flex min-w-0 flex-col overflow-hidden rounded-lg border bg-card shadow-xs",
        fill ? "min-h-0 flex-1" : undefined,
        )}
        data-page-tabs-panel
        >
        <TabsList variant="line" className="w-full flex-none justify-start rounded-none border-b bg-transparent px-2">
          {tabs.filter((tab) => !tab.hidden).map((tab) => (
            <TabsTrigger
              key={tab.value}
              value={tab.value}
              className="flex-none rounded-none px-3 after:bg-primary data-active:!bg-transparent data-active:!text-foreground data-active:!shadow-none dark:data-active:!text-foreground"
            >
              {tab.icon ? <span data-icon="inline-start">{tab.icon}</span> : null}
              {tab.label}
            </TabsTrigger>
            ))}
        </TabsList>
        <div className={cn("min-w-0 flex-1 p-4 xl:p-6", fill ? "flex min-h-0 flex-col" : undefined)} data-page-tabs-body>
          {children}
        </div>
      </div>
    </TabsPrimitive>
    );
  }

export { TabsContent };

// The strip alone, for a page header that renders the tab content elsewhere.
export function PageTabStrip({ value, onValueChange, tabs, className }: {
  value: string;
  onValueChange: (value: string) => void;
  tabs: PageTab[];
  className?: string;
  })
  {
  return (
    <TabsPrimitive value={value} onValueChange={(next) => onValueChange(String(next))} className={cn("gap-0", className)}>
      <TabsList variant="line" className="justify-start rounded-none border-b bg-transparent px-2">
        {tabs.filter((tab) => !tab.hidden).map((tab) => (
          <TabsTrigger
            key={tab.value}
            value={tab.value}
            className="flex-none rounded-none px-3 after:bg-primary data-active:!bg-transparent data-active:!text-foreground data-active:!shadow-none dark:data-active:!text-foreground"
          >
            {tab.icon ? <span data-icon="inline-start">{tab.icon}</span> : null}
            {tab.label}
          </TabsTrigger>
          ))}
      </TabsList>
    </TabsPrimitive>
    );
  }
