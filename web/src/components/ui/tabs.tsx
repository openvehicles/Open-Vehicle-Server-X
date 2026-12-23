// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"use client"

// The shadcn/base-ui tabs, vendored for the web console and restyled onto
// the house tokens (SPEC §30 ui rules): the tab primitives that PageTabs
// wraps — root, list (default pill and line variants), trigger and panel.

import { Tabs as TabsPrimitive } from "@base-ui/react/tabs"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

// The tabs root: owns the value and the orientation.
function Tabs({
  className,
  orientation = "horizontal",
  ...props
  }: TabsPrimitive.Root.Props)
  {
  return (
    <TabsPrimitive.Root
      data-slot="tabs"
      data-orientation={orientation}
      className={cn(
        "group/tabs flex gap-2 data-horizontal:flex-col",
        className
      )}
      {...props}
    />
  )
  }

const tabsListVariants = cva(
  "group/tabs-list inline-flex w-fit items-center justify-center rounded-lg p-[3px] text-muted-foreground group-data-horizontal/tabs:h-8 group-data-vertical/tabs:h-fit group-data-vertical/tabs:flex-col data-[variant=line]:rounded-none",
  {
  variants:
    {
    variant:
      {
      default: "bg-muted",
      line: "gap-1 bg-transparent",
      },
    },
  defaultVariants:
    {
    variant: "default",
    },
  }
)

// The list of triggers, in the default pill or the line variant.
function TabsList({
  className,
  variant = "default",
  ...props
  }: TabsPrimitive.List.Props & VariantProps<typeof tabsListVariants>)
  {
  return (
    <TabsPrimitive.List
      data-slot="tabs-list"
      data-variant={variant}
      className={cn(tabsListVariants({ variant }), className)}
      {...props}
    />
  )
  }

// One tab trigger, with the active styling and the accent underline of
// the line variant.
function TabsTrigger({ className, ...props }: TabsPrimitive.Tab.Props)
  {
  return (
    <TabsPrimitive.Tab
      data-slot="tabs-trigger"
      className={cn(
        "relative inline-flex h-[calc(100%-1px)] flex-1 items-center justify-center gap-1.5 rounded-md border border-transparent px-1.5 py-0.5 text-sm font-medium whitespace-nowrap text-foreground/60 transition-all group-data-vertical/tabs:w-full group-data-vertical/tabs:justify-start hover:text-foreground focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-1 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-50 has-data-[icon=inline-end]:pr-1 has-data-[icon=inline-start]:pl-1 aria-disabled:pointer-events-none aria-disabled:opacity-50 dark:text-muted-foreground dark:hover:text-foreground group-data-[variant=default]/tabs-list:data-active:shadow-sm group-data-[variant=line]/tabs-list:data-active:shadow-none [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
        "group-data-[variant=line]/tabs-list:bg-transparent group-data-[variant=line]/tabs-list:data-active:bg-transparent dark:group-data-[variant=line]/tabs-list:data-active:border-transparent dark:group-data-[variant=line]/tabs-list:data-active:bg-transparent",
        // Active tab is the primary blue with white text (design rule 5).
        // `!` wins over the muted text colour above, which is more specific.
        "data-active:border-transparent data-active:!bg-primary data-active:!text-primary-foreground data-active:shadow-none dark:data-active:border-transparent dark:data-active:!bg-primary dark:data-active:!text-primary-foreground",
        "after:absolute after:bg-foreground after:opacity-0 after:transition-opacity group-data-horizontal/tabs:after:inset-x-0 group-data-horizontal/tabs:after:bottom-[-5px] group-data-horizontal/tabs:after:h-0.5 group-data-vertical/tabs:after:inset-y-0 group-data-vertical/tabs:after:-right-1 group-data-vertical/tabs:after:w-0.5 group-data-[variant=line]/tabs-list:data-active:after:opacity-100",
        className
      )}
      {...props}
    />
  )
  }

// The panel of the active tab.
function TabsContent({ className, ...props }: TabsPrimitive.Panel.Props)
  {
  return (
    <TabsPrimitive.Panel
      data-slot="tabs-content"
      className={cn("flex-1 text-sm outline-none", className)}
      {...props}
    />
  )
  }

export { Tabs, TabsList, TabsTrigger, TabsContent, tabsListVariants }
