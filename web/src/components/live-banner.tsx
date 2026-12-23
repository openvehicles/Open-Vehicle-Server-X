// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { WifiOff } from "lucide-react";
import { Button } from "@/components/ui/button";
import { readConnect } from "@/pages/uplink";
import { rest } from "@/rpc";

// SPEC §5: the vehicle page never goes silently offline. When the live
// WebSocket fails or closes, this banner says so and offers a retry.
export function liveBannerText(httpStatus: number | null, publicUrl: string | null): string
  {
  if (httpStatus === 403)
    {
    if (publicUrl !== null && publicUrl !== "")
      {
      return `The server refused the live connection from this address. Open the web UI at ${publicUrl}.`;
      }
    return "The server refused the live connection from this address.";
    }
  return "Live updates are not connected. The status shown may be out of date.";
  }

// The banner itself. On a 403 it looks up the server's public web URL
// (`GET /api/v2`) so the text can point at the right host; every closed
// connection offers a Retry.
export function LiveBanner({ httpStatus, onRetry }: { httpStatus: number | null; onRetry: () => void })
  {
  const [publicUrl, setPublicUrl] = useState<string | null>(null);
  useEffect(() =>
    {
    if (httpStatus !== 403)
      {
      return;
      }
    let gone = false;
    rest("GET", "/api/v2").then((body) =>
      {
      if (!gone)
        {
        setPublicUrl(readConnect(body)?.host ?? null);
        }
      }).catch(() => undefined);
    return () =>
      {
      gone = true;
      };
    }, [httpStatus]);
  return (
    <div role="status" data-live-banner className="flex flex-wrap items-center gap-3 rounded-lg border border-status-warn/40 bg-status-warn-soft px-3 py-2 text-sm">
      <WifiOff className="size-4 shrink-0 text-status-warn" />
      <span className="min-w-0 flex-1">{liveBannerText(httpStatus, publicUrl)}</span>
      <Button type="button" variant="outline" onClick={onRetry}>Retry</Button>
    </div>
    );
  }
