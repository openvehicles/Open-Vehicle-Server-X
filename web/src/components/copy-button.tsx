// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef, useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { copyText } from "../lib/clipboard";
import { cn } from "cn";

// Rule 8: an icon-only ghost button that says "Copied" for two seconds
// after a successful copy and "Copy failed" when the browser refused.
// The visible label is never the word "Copy"; the accessible name always
// is, and a polite live region announces the result for screen readers.
export function CopyButton({ value, label, className }: { value: string; label: string; className?: string })
  {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  // Copy through the shared helper, show the outcome for two seconds.
  async function run()
    {
    window.clearTimeout(timer.current);
    const ok = await copyText(value);
    setState(ok ? "copied" : "failed");
    timer.current = window.setTimeout(() => setState("idle"), 2000);
    }
  const name = `Copy ${label}`;
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger
          render={
            <Button
              type="button"
              variant="ghost"
              size={state === "idle" ? "icon-sm" : "sm"}
              className={cn("text-muted-foreground", className)}
              aria-label={name}
              title={name}
              onClick={() => void run()}
            />
          }
        >
          {state === "idle" ? <Copy /> : <Check className="text-status-ok" />}
          {state === "copied" ? <span>Copied</span> : null}
          {state === "failed" ? <span>Copy failed</span> : null}
        </TooltipTrigger>
        <TooltipContent>{name}</TooltipContent>
      </Tooltip>
      <span aria-live="polite" className="sr-only">
        {state === "copied" ? "Copied" : state === "failed" ? "Copy failed" : ""}
      </span>
    </TooltipProvider>
    );
  }
