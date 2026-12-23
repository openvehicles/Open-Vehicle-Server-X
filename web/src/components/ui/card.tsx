// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The shadcn card, vendored for the web console: the anatomy (header,
// title, description, action, content, footer) that SectionCard wraps and
// every page's cards are built on. Its own spacing is zeroed by
// SectionCard so cards with and without descriptions do not drift apart.

import * as React from "react"
import { cn } from "cn"

// The card root: the rounded, ringed panel with the shared card spacing.
function Card({
  className,
  size = "default",
  ...props
  }: React.ComponentProps<"div"> & { size?: "default" | "sm" })
  {
  return (
    <div
      data-slot="card"
      data-size={size}
      className={cn(
        "group/card flex flex-col gap-(--card-spacing) overflow-hidden rounded-xl bg-card py-(--card-spacing) text-sm text-card-foreground ring-1 ring-card-border [--card-spacing:--spacing(4)] has-data-[slot=card-footer]:pb-0 has-[>img:first-child]:pt-0 data-[size=sm]:[--card-spacing:--spacing(3)] data-[size=sm]:has-data-[slot=card-footer]:pb-0 *:[img:first-child]:rounded-t-xl *:[img:last-child]:rounded-b-xl",
        className
      )}
      {...props}
    />
  )
  }

// The header row: title, description, and the action on the right.
function CardHeader({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-header"
      className={cn(
        "group/card-header @container/card-header grid auto-rows-min items-start gap-1 rounded-t-xl px-(--card-spacing) has-data-[slot=card-action]:grid-cols-[1fr_auto] has-data-[slot=card-description]:grid-rows-[auto_auto] [.border-b]:pb-(--card-spacing)",
        className
      )}
      {...props}
    />
  )
  }

// The card heading.
function CardTitle({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-title"
      className={cn(
        "font-heading text-base leading-snug font-medium group-data-[size=sm]/card:text-sm",
        className
      )}
      {...props}
    />
  )
  }

// The muted line under the title.
function CardDescription({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-description"
      className={cn("text-sm text-muted-foreground", className)}
      {...props}
    />
  )
  }

// The slot at the header's top-right corner.
function CardAction({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-action"
      className={cn(
        "col-start-2 row-span-2 row-start-1 self-start justify-self-end",
        className
      )}
      {...props}
    />
  )
  }

// The body of the card.
function CardContent({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-content"
      className={cn("px-(--card-spacing)", className)}
      {...props}
    />
  )
  }

// The optional footer row at the card's bottom edge.
function CardFooter({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="card-footer"
      className={cn(
        "flex items-center rounded-b-xl border-t bg-muted/50 p-(--card-spacing)",
        className
      )}
      {...props}
    />
  )
  }

export {
  Card,
  CardHeader,
  CardFooter,
  CardTitle,
  CardAction,
  CardDescription,
  CardContent,
}
