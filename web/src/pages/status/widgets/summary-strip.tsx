// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { Activity, KeyRound, Lock, LockOpen, PlugZap, Power, ZapOff } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { useVehicleCommand } from "../../../lib/use-vehicle-command";
import { chargeAction } from "../../../lib/status-model";
import type { MetricBag } from "../../../lib/metrics";

// One command button. Round ui6 (owner item 3): commands are the primary
// (blue) style at the small size, with their icon — they are the things to
// click, not filters. When the car is offline (round ui6, item 4) the
// button is disabled and a tooltip says why; the trigger is a span, because
// a disabled button takes no pointer events of its own. There is no offline
// wake path in the code, so Wake is disabled with the rest.
function CommandButton({ label, icon, offline, onClick }: { label: string; icon: ReactNode; offline?: boolean; onClick: () => void })
  {
  const button = (
    <Button type="button" size="sm" disabled={offline === true} onClick={onClick}>
      {icon}
      {label}
    </Button>
    );
  if (offline !== true)
    {
    return button;
    }
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger render={<span className="inline-flex" title="The car is offline." />}>{button}</TooltipTrigger>
        <TooltipContent>The car is offline.</TooltipContent>
      </Tooltip>
    </TooltipProvider>
    );
  }

// The command row under the status panels. Start and Stop come from
// `chargeAction`: Stop only while the car is charging, Start when the
// cable is in but the charge is not running.
export function SummaryCommands({ id, m, offline }: { id: string; m: MetricBag; offline?: boolean })
  {
  const send = useVehicleCommand(id);
  const charge = chargeAction(m);
  return (
    <div className="flex flex-wrap items-center gap-2" data-command-toolbar>
      <span className="text-sm text-muted-foreground" data-command-label>Commands</span>
      <CommandButton label="Lock" icon={<Lock />} offline={offline} onClick={() => void send("lock")} />
      <CommandButton label="Unlock" icon={<LockOpen />} offline={offline} onClick={() => void send("unlock")} />
      <CommandButton label="Valet" icon={<KeyRound />} offline={offline} onClick={() => void send("valet")} />
      <CommandButton label="Wake" icon={<Power />} offline={offline} onClick={() => void send("wakeup")} />
      <CommandButton label="Stat" icon={<Activity />} offline={offline} onClick={() => void send("stat")} />
      {charge === "start" ? (
        <CommandButton label="Start charge" icon={<PlugZap />} offline={offline} onClick={() => void send("charge start")} />
        ) : null}
      {charge === "stop" ? (
        <CommandButton label="Stop charge" icon={<ZapOff />} offline={offline} onClick={() => void send("charge stop")} />
        ) : null}
    </div>
    );
  }
