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
const BODY = "leading-relaxed text-muted-foreground [&_strong]:font-semibold [&_strong]:text-foreground";

export function Users()
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-12 sm:py-16">
      <div className="grid items-start gap-8 md:grid-cols-[minmax(0,490px)_1fr]">
        <img
          src="site/users-hero.jpg"
          width={490}
          height={276}
          alt="Electric smart car with green wheels and trim"
          className="h-auto w-full rounded-xl ring-1 ring-foreground/10"
        />
        <div className="flex flex-col items-start gap-4">
          <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">Thanks for joining the revolution</h1>
          <p className={BODY}>Thank you for joining the electric vehicle revolution. These vehicles are cleaner for the environment, have improved performance, and are simply better than their petrol/diesel equivalents. Your contribution to this revolution is appreciated.</p>
          <p className={BODY}>The Open Vehicles project was founded to form a community to bring open source telemetry to electric vehicles. To allow you to monitor and control your charging sessions, state of the vehicle, and enhance your ownership experience. We hope you like it.</p>
          <p className={BODY}>Want to see the detailed User Guide?</p>
          <a href="https://docs.openvehicles.com/en/latest/" className={BTN}>Check out the Open Vehicle Documentation</a>
        </div>
      </div>

      <div className="mt-14 grid gap-6 md:grid-cols-3">
        <Card className="gap-2 p-6">
          <h2 className="text-xl font-semibold tracking-tight">Vehicle Module</h2>
          <p className={BODY}>The OVMS <strong>vehicle module</strong> is a small and inexpensive hardware module that connects to the vehicle <strong>OBD2</strong> or <strong>DIAGNOSTICS</strong> port. The standard kit includes a 4G modem to provide <strong>GSM</strong> connectivity and <strong>GPS</strong>. The kits have been <strong>ROHS</strong>, <strong>FCC</strong> and <strong>CE certified.</strong></p>
        </Card>
        <Card className="gap-2 p-6">
          <h2 className="text-xl font-semibold tracking-tight">Server</h2>
          <p className={BODY}>The <strong>OVMS servers</strong> help apps communicate to cars, and provide for notifications. We currently run two public servers free to use, or you can use your own. You'll create an account on the server you want to use and register an open vehicle.</p>
        </Card>
        <Card className="gap-2 p-6">
          <h2 className="text-xl font-semibold tracking-tight">Apps</h2>
          <p className={BODY}>The module provides a <strong>built-in Web App</strong> user interface and remote control via native cellphone Apps available for <strong>Android</strong> and <strong>iOS</strong>. It integrates into home/process automation systems via <strong>MQTT</strong> and provides data logging to SD card and to a server.</p>
        </Card>
      </div>

      <Separator className="my-14" />

      <div className="grid items-center gap-8 md:grid-cols-[1fr_1.2fr_1fr]">
        <a href="https://paypal.me/openvehicles" className="mx-auto block w-full max-w-xs">
          <img
            src="site/paypal-me.png"
            width={502}
            height={423}
            alt="Open Vehicles Limited, paypal.me/openvehicles"
            loading="lazy"
            className="h-auto w-full rounded-xl"
          />
        </a>
        <div className="flex flex-col items-center gap-4 text-center">
          <p className="text-lg text-muted-foreground">Ready to get started with Open Vehicles?</p>
          <a href="/buy" className={BTN}>Order your vehicle kit today</a>
        </div>
        <a href="https://paypal.me/openvehicles" className="mx-auto block w-full max-w-[12rem]">
          <img
            src="site/paypal-qrcode.png"
            width={600}
            height={660}
            alt="PayPal QR code for paypal.me/openvehicles"
            loading="lazy"
            className="h-auto w-full rounded-xl"
          />
        </a>
      </div>
    </div>
    );
  }
