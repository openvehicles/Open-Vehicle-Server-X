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

const TILES = ["Established in 2011", "3,000+ Users", "Free Open Source", "Vehicle Telematics"];

const COMMUNITY =
  [
  { label: "3,000+ Users Worldwide", width: "w-[90%]" },
  { label: "160+ Developers", width: "w-3/4" },
  { label: "Global Coverage", width: "w-full" },
  { label: "Android and iOS Support", width: "w-full" },
  ];

const HISTORY =
  [
  {
    when: "September 2011",
    sub: "OVMS Project was Founded",
    text: "The Open Vehicles project is founded by three Tesla Roadster owners, born from the inspiration of a hand-built DIY RCM (Roadster Charge Monitor) system allowing SMS monitoring and control.",
  },
  {
    when: "December 2011",
    sub: "OVMS v1 Lauched",
    text: "The first batch of hand-built OVMS v1 modules, based on the PIC 18F2580 processor and a SIM900 2G modem, is delivered in time for christmas. The first iPhone and Android Apps are released.",
  },
  {
    when: "June 2012",
    sub: "OVMS v2 Launched",
    text: "OVMS v2 is launched with an upgraded processor (PIC 18F2685), modem (SIM908 to add GPS capability), and solid metal box. OVMS is now mass produced in China, in batches of 100.",
  },
  {
    when: "March 2018",
    sub: "OVMS v3 Launched",
    text: "OVMS v3 is launched. Based on a completely new platform using ESP32 microcontroller, SIMCOM SIM5360 3G modem (including GPS), support for 3 CAN buses, wifi, bluetooth, and housed in a custom injection moulded enclosure.",
  },
  {
    when: "December 2021",
    sub: "OVMS v3.3 Launched",
    text: "OVMS v3.3 is launched with an upgraded global modem option (SIM7600G) to add 4G support to the existing 2G and 3G.",
  },
  ];

const LINK = "font-medium text-link underline underline-offset-4 hover:text-link/80";
const BODY = "mt-3 leading-relaxed text-muted-foreground [&_strong]:font-semibold [&_strong]:text-foreground";
const H2 = "text-2xl font-semibold tracking-tight";
const BTN = buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" });

export function AboutUs()
  {
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-12 sm:py-16">
      <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">About Us</h1>

      <ul className="mt-8 grid grid-cols-2 gap-4 lg:grid-cols-4">
        {TILES.map((tile) => (
          <li key={tile} className="rounded-xl bg-card p-5 text-center text-card-foreground ring-1 ring-foreground/10">
            <strong className="font-semibold">{tile}</strong>
          </li>
        ))}
      </ul>

      <div className="mt-12 grid gap-10 lg:grid-cols-[1fr_20rem]">
        <div>
          <nav aria-label="On this page">
            <ul className="flex flex-wrap gap-2">
              <li><a href="#ovms" className={buttonVariants({ variant: "outline" })}>OVMS</a></li>
              <li><a href="#developers" className={buttonVariants({ variant: "outline" })}>Developers</a></li>
              <li><a href="#fleets" className={buttonVariants({ variant: "outline" })}>Fleets</a></li>
              <li><a href="#hardware" className={buttonVariants({ variant: "outline" })}>Hardware</a></li>
            </ul>
          </nav>

          <section id="ovms" className="mt-10 scroll-mt-20">
            <h2 className={H2}>OVMS</h2>
            <p className={BODY}>OVMS is an <strong>all open source</strong> vehicle remote monitoring, diagnosis and control system.</p>
            <p className={BODY}>The system provides <strong>live monitoring</strong> of vehicle metrics like state of charge, temperatures, tyre pressures and diagnostic fault conditions. It will <strong>alert</strong> you about critical conditions and events like a charge abort, battery cell failure or potential theft. Depending on the vehicle integration it allows you to <strong>take control</strong> over the charge process, climate control, tuning parameters of the engine and more. OVMS developers are enthusiasts trying hard to provide as <strong>detailed information</strong> about the internals of a vehicle as possible.</p>
          </section>

          <section id="developers" className="mt-10 scroll-mt-20">
            <h2 className={H2}>Developers</h2>
            <p className={BODY}>For <strong>developers and technicians</strong>, OVMS includes a range of CAN tools including multiple logging formats, a configurable OBD2 translator, a DBC decoder, a reverse engineering toolkit and a CANopen client. The module provides SSH access and WebSocket streaming and can stream and inject CAN frames via TCP. Both the module and the web frontend can be customized by plugins. The module has three builtin CAN buses and <a href="https://github.com/mjuhanne/OVMS-SWCAN" className={LINK}>can be extended by a fourth one</a>.</p>
          </section>

          <section id="fleets" className="mt-10 scroll-mt-20">
            <h2 className={H2}>Fleets</h2>
            <p className={BODY}>OVMS can also be used for <strong>fleet monitoring</strong>. It allows a fleet manager to not only track the vehicle locations but also to monitor the vehicle's vitals, remotely check for fault conditions, offer services like automatic preheating for users and take active control in case of abusive use. As the system is open source and fully scriptable, it can easily integrate custom access and control systems.</p>
          </section>

          <section id="hardware" className="mt-10 scroll-mt-20">
            <h2 className={H2}>Hardware</h2>
            <p className={BODY}>The OVMS <strong>base component</strong> is a small and inexpensive hardware module that connects to the vehicle <strong>OBD2</strong> or <strong>DIAGNOSTICS</strong> port. The standard kit includes a 4G modem to provide <strong>GSM</strong> connectivity and <strong>GPS</strong> and comes with a ready-to-use <a href="https://hologram.io/" className={LINK}>Hologram.io</a> SIM card. The kits have been <strong>ROHS</strong>, <strong>FCCC</strong> and <strong>CE certified</strong>.</p>
            <p className={BODY}>The module provides a <strong>built-in Web App</strong> user interface and remote control via native cellphone Apps available for <strong>Android</strong> and <strong>iOS</strong>. It integrates into home/process automation systems via <strong>MQTT</strong> and provides data logging to SD card and to a server.</p>
          </section>
        </div>

        <aside>
          <Card className="gap-4 p-5">
            <h2 className="text-lg font-semibold tracking-tight">Our Community</h2>
            <ul className="flex flex-col gap-4">
              {COMMUNITY.map((item) => (
                <li key={item.label}>
                  <span className="text-sm font-medium">{item.label}</span>
                  <div className="mt-2 h-2 rounded-full bg-muted" aria-hidden="true">
                    <div className={"h-2 rounded-full bg-primary " + item.width} />
                  </div>
                </li>
              ))}
            </ul>
          </Card>
        </aside>
      </div>

      <Card className="mt-14 gap-5 p-6 sm:p-8">
        <p className="leading-relaxed text-muted-foreground">Thousands of Electric Vehicle users around the world love Open Vehicles. While most new vehicles now include some kind of remote control system, very few allow deep insight, some will not work in all regions and none will give you control over your personal data. OVMS fills that gap, and also enables you to add all these features to existing vehicles of any kind.</p>
        <p className="flex flex-wrap gap-3">
          <a href="/users" className={BTN}>Get started as a USER</a>
          <a href="/developers" className={BTN}>Get started as a DEVELOPER</a>
        </p>
      </Card>

      <Separator className="my-14" />

      <section>
        <h2 className={H2}>Our History</h2>
        <h3 className="mt-2 text-lg text-muted-foreground">A Bird's-eye View of Our History</h3>
        <ol className="mt-8 ml-3 border-l border-border">
          {HISTORY.map((item) => (
            <li key={item.when} className="relative pb-10 pl-8">
              <span aria-hidden="true" className="absolute top-1.5 -left-1.5 size-3 rounded-full bg-primary ring-4 ring-background" />
              <h4 className="text-lg font-semibold tracking-tight">{item.when}</h4>
              <p className="mt-1 font-medium">{item.sub}</p>
              <p className="mt-2 max-w-3xl leading-relaxed text-muted-foreground">{item.text}</p>
            </li>
          ))}
          <li className="relative pl-8">
            <span aria-hidden="true" className="absolute top-1.5 -left-1.5 size-3 rounded-full border-2 border-primary bg-background" />
            <p className="font-medium italic text-muted-foreground">What will the future hold?</p>
          </li>
        </ol>
      </section>
    </div>
    );
  }
