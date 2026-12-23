// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { exactTime, friendlyAge, friendlyDate, useNow } from "../lib/time";

// SPEC 26.12 "Times", shared by the forum and support pages: under 30
// days the words ("5 minutes ago", "3 days ago"), from 30 days the date
// ("7 Dec 2026", this year's without the year), and the full local
// date-time as the `title` (and the tooltip) either way. One component,
// one shared tick (see RelativeTime for the tick store).
export function FriendlyTime({ at, className, empty = "—", now }: {
  at: string | null | undefined;
  className?: string;
  empty?: string;
  // Fixed clock for tests; without it the phrase follows the live tick.
  now?: number;
  })
  {
  const live = useNow(30000);
  const clock = now ?? live;
  if (at === null || at === undefined || Number.isNaN(Date.parse(at)))
    {
    return <span className={className} title={empty}>{empty}</span>;
    }
  const phrase = friendlyAge(at, clock);
  const text = phrase === "" ? friendlyDate(at, clock) : phrase;
  const exact = exactTime(at);
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger
          render={<time dateTime={at} title={exact} className={className} />}
        >
          {text}
        </TooltipTrigger>
        <TooltipContent>{exact}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
    );
  }
