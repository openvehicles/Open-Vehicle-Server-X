// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { cn } from "cn";

// Rule 10: an empty state says what is missing and what to do. "Offline"
// and "no data yet" are different states and read differently, so the
// caller writes the words.
// Two empty states, and only these two. Inside a card: one muted line,
// left-aligned at the top of the body. A whole tab with nothing in it
// may use the centred icon block — the same component, `variant="block"`.
export function EmptyState({ icon, title, hint, action, variant = "block", className }: {
  icon?: ReactNode;
  title: ReactNode;
  hint?: ReactNode;
  action?: ReactNode;
  variant?: "line" | "block";
  className?: string;
  })
  {
  if (variant === "line")
    {
    return (
      <p className={cn("text-sm text-muted-foreground", className)} data-empty="line">{title}</p>
      );
    }
  return (
    <div className={cn("flex flex-col items-center justify-center gap-1.5 px-4 py-8 text-center", className)} data-empty="block">
      {icon ? <div className="text-muted-foreground [&_svg]:size-6">{icon}</div> : null}
      <p className="text-sm font-medium">{title}</p>
      {hint ? <p className="max-w-prose text-sm text-muted-foreground">{hint}</p> : null}
      {action ? <div className="mt-1">{action}</div> : null}
    </div>
    );
  }
