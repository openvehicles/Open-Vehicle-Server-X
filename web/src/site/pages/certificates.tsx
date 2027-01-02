// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The certificates of the OVMS v3.3 module, carried over from the old site.
// The reports are files beside the firmware (`/downloads/`), which the web
// server in front serves, so they are absolute links to openvehicles.com.
import { buttonVariants } from "@/components/ui/button";
import { Card } from "@/components/ui/card";

const BTN = buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" });
const FILES = "https://www.openvehicles.com/downloads/";

const REPORTS: [string, string, string, string][] =
  [
  ["CE", "Declaration of Conformity for the European Union.", "Download CE DoC", "OVMS-33-7600G-CE-DoC.pdf"],
  ["RoHS", "Test report on the restriction of hazardous substances.", "Download RoHS Report", "OVMS-33-7600G-ROHS.pdf"],
  ["FCC", "Grant of the Federal Communications Commission of the United States.", "Download FCC Grant", "OVMS-33-7600G-FCC.pdf"],
  ];

export function Certificates()
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-12 sm:py-16">
      <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">OVMS Certification</h1>
      <p className="mt-4 max-w-3xl leading-relaxed text-muted-foreground">OVMS modules have been tested and certified for global use. The reports can be downloaded from the links below.</p>
      <img src="site/ovms-product-labels.png" width={1151} height={553} alt="Product labels of the OVMS module" className="mt-8 h-auto w-full max-w-2xl rounded-xl bg-white p-4 ring-1 ring-foreground/10" />
      <div className="mt-10 grid gap-6 md:grid-cols-3">
        {REPORTS.map(([name, text, label, file]) => (
          <Card key={name} className="items-start gap-3 p-6">
            <h2 className="text-xl font-semibold tracking-tight">{name}</h2>
            <p className="leading-relaxed text-muted-foreground">{text}</p>
            <a href={FILES + file} className={BTN}>{label}</a>
          </Card>
          ))}
      </div>
    </div>
    );
  }
