// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The shadcn/base-ui pagination, vendored for the web console and
// restyled onto the house tokens (SPEC §30 ui rules): the page navigation
// of the server-paged lists.

import * as React from "react"
import { ChevronLeft, ChevronRight, MoreHorizontal } from "lucide-react"
import { Button } from "@/components/ui/button"
import { cn } from "cn"

// Round ui7, item 4: the shadcn/ui Pagination, added for the vehicle
// History tab's server-side paging (and reusable by the admin lists). The
// upstream component renders anchors; this one renders a `Button` when no
// `href` is given, so an in-page page change needs no router.

// The navigation landmark around the page controls.
function Pagination({ className, ...props }: React.ComponentProps<"nav">)
  {
  return (
    <nav
      role="navigation"
      aria-label="pagination"
      data-slot="pagination"
      className={cn("mx-auto flex w-full justify-center", className)}
      {...props}
    />
  )
  }

// The row that holds the page items.
function PaginationContent({ className, ...props }: React.ComponentProps<"ul">)
  {
  return (
    <ul
      data-slot="pagination-content"
      className={cn("flex flex-row items-center gap-1", className)}
      {...props}
    />
  )
  }

// One item of the row.
function PaginationItem({ ...props }: React.ComponentProps<"li">)
  {
  return <li data-slot="pagination-item" {...props} />
  }

type PaginationLinkProps = {
  active?: boolean
  size?: "default" | "icon"
  disabled?: boolean
} & Omit<React.ComponentProps<typeof Button>, "size" | "variant">

// One page link: a Button (outline when it is the current page), or an
// anchor when the caller passes an `href`.
function PaginationLink({
  className,
  active,
  size = "icon",
  disabled = false,
  ...props
  }: PaginationLinkProps)
  {
  return (
    <Button
      aria-current={active ? "page" : undefined}
      data-slot="pagination-link"
      data-active={active}
      variant={active ? "outline" : "ghost"}
      size={size}
      disabled={disabled}
      className={className}
      {...props}
    />
  )
  }

// The "Previous" page link.
function PaginationPrevious({
  className,
  ...props
  }: React.ComponentProps<typeof PaginationLink>)
  {
  return (
    <PaginationLink
      aria-label="Go to previous page"
      size="default"
      className={cn("gap-1 px-2.5 sm:pl-2.5", className)}
      {...props}
    >
      <ChevronLeft data-icon="inline-start" />
      <span className="hidden sm:block">Previous</span>
    </PaginationLink>
  )
  }

// The "Next" page link.
function PaginationNext({
  className,
  ...props
  }: React.ComponentProps<typeof PaginationLink>)
  {
  return (
    <PaginationLink
      aria-label="Go to next page"
      size="default"
      className={cn("gap-1 px-2.5 sm:pr-2.5", className)}
      {...props}
    >
      <span className="hidden sm:block">Next</span>
      <ChevronRight data-icon="inline-end" />
    </PaginationLink>
  )
  }

// The ellipsis that stands for hidden pages.
function PaginationEllipsis({
  className,
  ...props
  }: React.ComponentProps<"span">)
  {
  return (
    <span
      aria-hidden
      data-slot="pagination-ellipsis"
      className={cn("flex size-8 items-center justify-center", className)}
      {...props}
    >
      <MoreHorizontal className="size-4" />
      <span className="sr-only">More pages</span>
    </span>
  )
  }

export {
  Pagination,
  PaginationContent,
  PaginationItem,
  PaginationLink,
  PaginationPrevious,
  PaginationNext,
  PaginationEllipsis,
}
