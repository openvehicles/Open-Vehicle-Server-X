// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Command settlement for the vehicle shell: re-read a command row until it
// settles (or the connection comes back) and shape the answer the toasts
// show. `use-vehicle-command` uses it when a monitor subscription closes
// before the module's answer streamed.

import { asRow } from "./rows";
import { ApiError, type RpcClient, type Row } from "./rpc";

export const UNKNOWN = "state unknown (connection lost)";

// Whether an error is the socket being down, as opposed to a real call failure.
function down(error: unknown): boolean
  {
  return error instanceof Error && (error.message === "The connection is down." || error.message === "The socket closed.");
  }

// The command row, retrying while only the connection is down (8 s budget);
// null when the command is genuinely gone or the window closed.
export async function readCommand(client: RpcClient, vehicleId: string, commandId: string): Promise<Row | null>
  {
  const started = Date.now();
  while (Date.now() - started < 8000)
    {
    try
      {
      const result = await client.call("vehicle.command.get", { vehicle_id: vehicleId, command_id: commandId });
      return asRow(result);
      }
    catch (error)
      {
      if (error instanceof ApiError || !down(error))
        {
        return null;
        }
      await new Promise((resolve) => setTimeout(resolve, 200));
      }
    }
  return null;
  }

export type Settled =
  {
  state: string;
  output: string;
  result: number | null;
  at: string;
  };

// The command's settled answer (state, output, exit result), or null while
// it is still running or unreadable.
export async function settleCommand(client: RpcClient, vehicleId: string, commandId: string): Promise<Settled | null>
  {
  const row = await readCommand(client, vehicleId, commandId);
  if (!row)
    {
    return null;
    }
  const state = typeof row.state === "string" ? row.state : "";
  if (state !== "completed" && state !== "failed" && state !== "expired")
    {
    return null;
    }
  return {
    state,
    output: typeof row.output === "string" ? row.output : "",
    result: typeof row.result === "number" ? row.result : null,
    at: typeof row.updated_at === "string" ? row.updated_at : typeof row.created_at === "string" ? row.created_at : "",
    };
  }
