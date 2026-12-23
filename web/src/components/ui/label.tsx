// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The shadcn form label, vendored for the web console and restyled onto
// the house tokens (SPEC §30 ui rules): the `<label>` every form field
// carries.

import * as React from "react"
import { cn } from "cn"

// The label itself, muted when the field or the form is disabled.
function Label({ className, ...props }: React.ComponentProps<"label">)
  {
  return (
    <label
      data-slot="label"
      className={cn(
        "flex items-center gap-2 text-sm leading-none font-medium select-none group-data-[disabled=true]:pointer-events-none group-data-[disabled=true]:opacity-50 peer-disabled:cursor-not-allowed peer-disabled:opacity-50",
        className
      )}
      {...props}
    />
  )
  }

export { Label }
