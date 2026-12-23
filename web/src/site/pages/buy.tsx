// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Content carried over from the old www.openvehicles.com page (owner,
// 2026-12-19: text, images and flow kept; restyled with the site's dark
// shadcn/ui look).
import { buttonVariants } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";

const BTN = buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" });

export function Buy()
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-12 sm:py-16">
      <h1 className="sr-only">Buy OVMS</h1>
      <img
        src="site/ovms-v3-module.jpg"
        width={1200}
        height={957}
        alt="OVMS v3 vehicle module"
        className="mx-auto h-auto w-full max-w-xl rounded-xl ring-1 ring-foreground/10"
      />
      <h2 className="mt-10 text-3xl font-semibold tracking-tight">Where to buy OVMS vehicle modules?</h2>
      <p className="mt-4 max-w-3xl leading-relaxed text-muted-foreground">The OVMS community project is based on the principles of open source and open hardware. For those that don't want to build their own; Modules, antennas, vehicle cables, and complete kits, are available from our two distributors. Please refer to the user guide for your specific vehicle, to determine what components you require (or choose from the pre-bundled vehicle-specific kits).</p>

      <Separator className="my-10" />

      <div className="grid gap-6 md:grid-cols-2">
        <Card className="items-start gap-3 p-6">
          <h3 className="text-xl font-semibold tracking-tight">Europe</h3>
          <p className="leading-relaxed text-muted-foreground">Open Vehicles hardware is available in Europe from the Open Energy Monitor shop.</p>
          <a href="https://shop.openenergymonitor.com/ovms/" className={BTN}>Open Energy Monitor Shop</a>
        </Card>
        <Card className="items-start gap-3 p-6">
          <h3 className="text-xl font-semibold tracking-tight">North America</h3>
          <p className="leading-relaxed text-muted-foreground">Open Vehicles hardware is available in North America from Medlock and Sons.</p>
          <a href="https://medlockandsons.com/product/ovms-v3/" className={BTN}>Medlock and Sons</a>
        </Card>
      </div>
    </div>
    );
  }
