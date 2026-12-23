// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { cn } from "cn";

// The only text allowed outside a card in the content area: a small-caps
// muted label above a CardGrid, used the same way on every page that
// groups cards.
export function SectionLabel({ children, className }: { children: ReactNode; className?: string })
  {
  return (
    <p className={cn("text-xs font-medium tracking-wide text-muted-foreground uppercase", className)} data-section-label>
      {children}
    </p>
    );
  }
