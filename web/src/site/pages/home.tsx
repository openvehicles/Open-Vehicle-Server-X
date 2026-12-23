// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Content carried over from the old www.openvehicles.com page (owner,
// 2026-12-19: text, images and flow kept; restyled with the site's dark
// shadcn/ui look).
import { buttonVariants } from "@/components/ui/button";
import { Card } from "@/components/ui/card";

const FEATURES =
  [
  {
    title: "Live Monitoring",
    body: (
      <>
        We provide <strong>live monitoring</strong> of vehicle metrics like state of charge, temperatures, tyre pressures and diagnostic fault conditions. We work hard to provide as <strong>detailed information</strong> about the internals of a vehicle as possible.
      </>
      ),
  },
  {
    title: "Alerts",
    body: (
      <>
        We will <strong>alert</strong> you, via PUSH notifications to your smartphone, to critical conditions and events like a charge abort, battery cell failure or potential theft.
      </>
      ),
  },
  {
    title: "Take Control",
    body: (
      <>
        Depending on the vehicle integration we allow you to <strong>take control</strong> over the charge process, climate control, tuning parameters of the engine and more. Scripting capabilities, including interfacing to external charge control systems, take this to a new level.
      </>
      ),
  },
  {
    title: "Web and Phone",
    body: (
      <>
        A <strong>built-in Web App</strong> user interface and remote control via native cellphone Apps available for <strong>Android</strong> and <strong>iOS</strong>. OVMS integrates into home/process automation systems via <strong>MQTT</strong> and provides data logging to SD card and to a server.
      </>
      ),
  },
  {
    title: "Open Source",
    body: (
      <>
        OVMS enables you to add the features you want, working without regional restrictions, and giving you <strong>control over your personal data</strong>.
      </>
      ),
  },
  {
    title: "For Developers",
    body: (
      <>
        Three CAN buses, a range of CAN tools, a configurable OBD2 translator, a DBC decoder, a reverse engineering toolkit and a CANopen client. The module provides SSH access and WebSocket streaming and can stream and inject CAN frames via TCP.
      </>
      ),
  },
  ];

const STATS =
  [
  { href: "/users", value: "2000+", label: "USERS" },
  { href: "/developers", value: "160+", label: "OPEN SOURCE DEVELOPERS" },
  { href: "/buy", value: "16+", label: "VEHICLE TYPES SUPPORTED" },
  { href: "/aboutus", value: "2011", label: "PROJECT FOUNDED" },
  ];

// One landing-page feature: a card with the title and rich text body.
function FeatureCard({ title, children }: { title: string; children: React.ReactNode })
  {
  return (
    <Card className="gap-2 p-5">
      <h2 className="text-lg font-semibold tracking-tight">{title}</h2>
      <p className="leading-relaxed text-muted-foreground [&_strong]:font-semibold [&_strong]:text-foreground">{children}</p>
    </Card>
    );
  }

// The landing page: hero with the module photo and store links, the
// feature cards, and the tiles of OVMS in numbers.
export function Home()
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-12 sm:py-16">
      <p className="text-center text-sm font-medium uppercase tracking-widest text-muted-foreground">Welcome to Open Vehicles</p>
      <section className="mt-6 flex flex-col items-center gap-8 text-center">
        <img
          src="site/ovms-intro.jpg"
          width={960}
          height={647}
          alt="OVMS vehicle module next to the OVMS phone app screens showing charge and tyre pressure data"
          className="h-auto w-full max-w-3xl rounded-xl ring-1 ring-foreground/10"
        />
        <h1 className="text-balance text-3xl font-semibold tracking-tight sm:text-5xl">Open Source Electric Vehicle Telemetry</h1>
        <p className="text-lg text-muted-foreground sm:text-xl">Monitor your Electric Vehicle from your Phone</p>
        <div className="flex flex-wrap items-center justify-center gap-3">
          <a href="https://apps.apple.com/us/app/open-vehicles/id490098531" className={buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" })}>
            <span className="mr-1.5 text-xs font-normal text-muted-foreground">Download on the</span> App Store
          </a>
          <a href="/users" className={buttonVariants({ size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" })}>Get started with OVMS today</a>
          <a href="https://play.google.com/store/apps/details?id=com.openvehicles.OVMS" className={buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" })}>
            <span className="mr-1.5 text-xs font-normal text-muted-foreground">Get it on</span> Google Play
          </a>
        </div>
      </section>

      <section className="mt-16 grid gap-6 md:grid-cols-3">
        {FEATURES.slice(0, 3).map((feature) => (
          <FeatureCard key={feature.title} title={feature.title}>{feature.body}</FeatureCard>
        ))}
        <div className="flex justify-center md:col-span-3">
          <img
            src="site/phone-screenshot.jpg"
            width={480}
            height={800}
            alt="OVMS phone app screenshot"
            loading="lazy"
            className="h-auto w-full max-w-xs rounded-xl ring-1 ring-foreground/10"
          />
        </div>
        {FEATURES.slice(3).map((feature) => (
          <FeatureCard key={feature.title} title={feature.title}>{feature.body}</FeatureCard>
        ))}
      </section>

      <p className="mt-12 text-center">
        <a href="/aboutus" className={buttonVariants({ size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" })}>Click here to Learn More about us</a>
      </p>

      <section aria-label="OVMS in numbers" className="mt-12 grid grid-cols-2 gap-4 lg:grid-cols-4">
        {STATS.map((stat) => (
          <a
            key={stat.href + stat.label}
            href={stat.href}
            className="flex flex-col items-center gap-1 rounded-xl bg-card p-5 text-center text-card-foreground ring-1 ring-foreground/10 transition-colors hover:bg-muted"
          >
            <strong className="text-3xl font-semibold tracking-tight">{stat.value}</strong>
            <span className="text-xs font-medium tracking-wider text-muted-foreground">{stat.label}</span>
          </a>
        ))}
      </section>
    </div>
    );
  }
