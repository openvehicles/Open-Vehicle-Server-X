// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { Badge } from "@/components/ui/badge";
import { cn } from "cn";

// Rule 5: status colours come from the `--status-*` tokens (the values are
// the reference ok / warn / bad / neutral / info sets) and are never the only
// signal — an icon rides along, and the word is the text itself. The badge
// sits on the token's `-soft` background, as soft badges do.
export type StatusTone = "ok" | "warn" | "error" | "offline" | "charging";

const tones: Record<StatusTone, string> =
  {
  ok: "border-transparent bg-status-ok-soft text-status-ok",
  warn: "border-transparent bg-status-warn-soft text-status-warn",
  error: "border-transparent bg-status-error-soft text-status-error",
  offline: "border-transparent bg-status-offline-soft text-status-offline",
  charging: "border-transparent bg-status-charging-soft text-status-charging",
  };

// The soft status badge of rule 5: the tone's `-soft` background and
// text colour, an optional icon beside the word.
export function StatusBadge({ tone, icon, children, className }: {
  tone: StatusTone;
  icon?: ReactNode;
  children: ReactNode;
  className?: string;
  })
  {
  return (
    <Badge variant="outline" className={cn(tones[tone], className)}>
      {icon ? <span data-icon="inline-start">{icon}</span> : null}
      {children}
    </Badge>
    );
  }
