// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The shadcn/base-ui separator, vendored for the web console and restyled
// onto the house tokens (SPEC §30 ui rules): the thin rule between
// sections of a page or a menu.

import { Separator as SeparatorPrimitive } from "@base-ui/react/separator"
import { cn } from "cn"

// The rule itself, horizontal by default.
function Separator({
  className,
  orientation = "horizontal",
  ...props
  }: SeparatorPrimitive.Props)
  {
  return (
    <SeparatorPrimitive
      data-slot="separator"
      orientation={orientation}
      className={cn(
        "shrink-0 bg-border data-horizontal:h-px data-horizontal:w-full data-vertical:w-px data-vertical:self-stretch",
        className
      )}
      {...props}
    />
  )
  }

export { Separator }
