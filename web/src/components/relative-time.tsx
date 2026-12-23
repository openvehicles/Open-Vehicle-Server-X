// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { absoluteTime, exactTime, localClock, relativePhrase, useNow } from "../lib/time";

// Under a minute the phrase counts seconds, so it ticks every second;
// coarser phrases share the 30 s clock.
function tickPeriod(at: string | null | undefined, now: number): number
  {
  const parsed = at === null || at === undefined ? Number.NaN : Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return 30000;
    }
  return Math.abs(now - parsed) < 60000 ? 1000 : 30000;
  }

// Rule 9: a relative phrase with the exact local time (with seconds) in
// a tooltip and in the `dateTime` of a `<time>` element. Instances share
// one tick per period. `now` is for tests: pass a fixed clock and the
// phrase does not follow the live tick. An absent time shows the `empty`
// text — "Never", "—", whatever the caller passes — instead.
export function RelativeTime({ at, style = "ago", empty = "—", className, now, words = false, withDate = false }: {
  at: string | null | undefined;
  style?: "ago" | "since";
  empty?: string;
  className?: string;
  now?: number;
  // Whole-word units ("208 days") for a phrase inside a sentence.
  words?: boolean;
  // Owner, 2026-12-20: where there is room, the date and time come first
  // and the phrase follows, muted: "17 Dec 2026, 19:30 · 3 d ago".
  withDate?: boolean;
  })
  {
  const live = useNow(tickPeriod(at, now ?? Date.now()));
  const clock = now ?? live;
  if (at === null || at === undefined || Number.isNaN(Date.parse(at)))
    {
    return <span className={className} title={empty}>{empty}</span>;
    }
  const phrase = relativePhrase(at, clock, style, words);
  const shown = localClock(at);
  const exact = exactTime(at);
  const text = phrase === "" ? shown : phrase;
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger
          render={<time dateTime={at} title={exact} className={className} />}
        >
          {withDate
            ? <>{absoluteTime(at)}{phrase === "" ? null : <span className="text-muted-foreground"> · {phrase}</span>}</>
            : text}
        </TooltipTrigger>
        <TooltipContent>{exact}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
    );
  }
