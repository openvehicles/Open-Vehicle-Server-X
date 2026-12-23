// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { Check, Reply } from "lucide-react";
import type { ReactNode } from "react";
import { StatusBadge } from "@/components/status-badge";
import type { TicketStatus } from "./api";

// The status words (SPEC §26.13 "Status words"): the stored statuses stay
// `open`, `answered`, `closed`; `answered` reads to the opener as waiting
// for them and to support engineers and admins as waiting for the user.
// The filters use the same words.
export function statusWord(status: TicketStatus, engineer: boolean): string
  {
  if (status === "open")
    {
    return "Waiting for support";
    }
  if (status === "answered")
    {
    return engineer ? "Waiting for the user" : "Waiting for you";
    }
  return "Closed";
  }

const TONE: Record<TicketStatus, "warn" | "ok" | "offline"> =
  {
  open: "warn",
  answered: "ok",
  closed: "offline",
  };

const ICON: Record<TicketStatus, ReactNode> =
  {
  open: <span className="size-2 rounded-full bg-current" />,
  answered: <Reply />,
  closed: <Check />,
  };

// The status as a badge, in the engineer's or the opener's words.
export function TicketStatusBadge({ status, engineer, small }: { status: TicketStatus; engineer?: boolean; small?: boolean })
  {
  return (
    <StatusBadge tone={TONE[status]} icon={ICON[status]} className={small ? "h-4 gap-1 px-1.5 text-[10px]" : undefined}>
      {statusWord(status, engineer === true)}
    </StatusBadge>
    );
  }
