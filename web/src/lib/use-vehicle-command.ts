// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useCallback, useRef } from "react";
import { toast } from "sonner";
import { UNKNOWN, settleCommand } from "../command";
import { ApiError } from "../rpc";
import { asRow } from "../rows";
import { useSession } from "../session";

// The vehicle command flow that lived in `pages/vehicle.tsx`: send the
// command, follow the monitor subscription when the server hands one
// back, and settle the toast from the finished command row. A 403 or 404
// calls `onDenied`, which the vehicle page uses to drop the command
// buttons for the rest of the visit.
export function useVehicleCommand(id: string, onDenied?: () => void): (text: string) => Promise<void>
  {
  const { client } = useSession();
  const deniedRef = useRef(onDenied);
  deniedRef.current = onDenied;
  return useCallback(async (text: string) =>
    {
    if (!client)
      {
      return;
      }
    try
      {
      const result = await client.call("vehicle.commands.create", { vehicle_id: id, monitor: true, body: { text } });
      const row = asRow(result);
      const commandId = row && typeof row.id === "string" ? row.id : "";
      const output = row && typeof row.output === "string" && row.output !== "" ? row.output : "Sent";
      const toastId = commandId === "" ? `command:${text}` : `command:${commandId}`;
      if (row && typeof row.monitor === "object" && row.monitor && !Array.isArray(row.monitor) && typeof row.monitor.subscription === "string")
        {
        const sub = row.monitor.subscription;
        toast.message(text, { id: toastId, description: "Waiting for the module" });
        const stop = client.follow(sub, (event) =>
          {
          if (event.kind === "closed")
            {
            stop();
            if (commandId === "")
              {
              toast.error(text, { id: toastId, description: UNKNOWN });
              return;
              }
            void settleCommand(client, id, commandId).then((settled) =>
              {
              if (!settled)
                {
                toast.error(text, { id: toastId, description: UNKNOWN });
                return;
                }
              const description = settled.output !== "" ? settled.output : settled.state;
              toast.success(text, { id: toastId, description });
              });
            return;
            }
          if (event.kind === "end")
            {
            stop();
            }
          if (event.kind === "update")
            {
            for (const change of event.changes)
              {
              if ("replace" in change && change.replace.row && typeof change.replace.row.output === "string")
                {
                toast.success(text, { id: toastId, description: change.replace.row.output });
                }
              if ("replace" in change && change.replace.patch && typeof change.replace.patch.output === "string")
                {
                toast.success(text, { id: toastId, description: String(change.replace.patch.output) });
                }
              }
            client.ack(sub, event.version);
            }
          });
        return;
        }
      toast.success(text, { id: toastId, description: output });
      }
    catch (error)
      {
      if (error instanceof ApiError && (error.status === 403 || error.status === 404))
        {
        deniedRef.current?.();
        toast.error("You can no longer command this vehicle.");
        return;
        }
      toast.error(text, { description: error instanceof Error ? error.message : "Command failed" });
      }
    }, [id, client]);
  }
