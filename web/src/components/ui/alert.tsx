// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The shadcn alert, vendored for the web console and restyled onto the
// house tokens (SPEC §30 ui rules): the inline notice (default and
// destructive) used inside forms and pages.

import * as React from "react"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const alertVariants = cva(
  "group/alert relative grid w-full gap-0.5 rounded-lg border px-2.5 py-2 text-left text-sm has-data-[slot=alert-action]:relative has-data-[slot=alert-action]:pr-18 has-[>svg]:grid-cols-[auto_1fr] has-[>svg]:gap-x-2 *:[svg]:row-span-2 *:[svg]:translate-y-0.5 *:[svg]:text-current *:[svg:not([class*='size-'])]:size-4",
  {
  variants:
    {
    variant:
      {
      default: "bg-card text-card-foreground",
      destructive:
        "bg-card text-destructive *:data-[slot=alert-description]:text-destructive/90 *:[svg]:text-current",
      },
    },
  defaultVariants:
    {
    variant: "default",
    },
  }
)

// The alert body: `role="alert"`, with the default or destructive variant.
function Alert({
  className,
  variant,
  ...props
  }: React.ComponentProps<"div"> & VariantProps<typeof alertVariants>)
  {
  return (
    <div
      data-slot="alert"
      role="alert"
      className={cn(alertVariants({ variant }), className)}
      {...props}
    />
  )
  }

// The bold first line of the alert.
function AlertTitle({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="alert-title"
      className={cn(
        "font-medium group-has-[>svg]/alert:col-start-2 [&_a]:underline [&_a]:underline-offset-3 [&_a]:hover:text-foreground",
        className
      )}
      {...props}
    />
  )
  }

// The muted explanation under the title.
function AlertDescription({
  className,
  ...props
  }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="alert-description"
      className={cn(
        "text-sm text-balance text-muted-foreground md:text-pretty [&_a]:underline [&_a]:underline-offset-3 [&_a]:hover:text-foreground [&_p:not(:last-child)]:mb-4",
        className
      )}
      {...props}
    />
  )
  }

// The action slot at the alert's top-right corner.
function AlertAction({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="alert-action"
      className={cn("absolute top-2 right-2", className)}
      {...props}
    />
  )
  }

export { Alert, AlertTitle, AlertDescription, AlertAction }
