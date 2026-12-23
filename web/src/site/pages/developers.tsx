// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Content carried over from the old www.openvehicles.com page (owner,
// 2026-12-19: text, images and flow kept; restyled with the site's dark
// shadcn/ui look).
import { buttonVariants } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";

const STEPS =
  [
  "The first step is to sign up for the developer's mailing list, and let people here know that you are working on a particular car. Perhaps other owners are also interested and can help.",
  "Next is physical hardware reconnaissance. You need to find out what sort of communications buses your car has, what vehicle modules (ECUs) are connected, what speed the buses run at, where the diagnostic connectors are, and what each pin does. The OBDII connector is pretty standard in modern cars, but is often not the only connector. It is often common to see many different types of communication buses such as CAN, LIN, K-Line, and others. Of particular interest is any communication buses connecting the car to its user visible displays or telematics modules. Google is your friend here. You can also look for service manuals, or talk to your friendly mechanic. The absolute last resort is to get out a multimeter, trace cables and measure signals. For OVMS, you are in particular looking for CAN bus networks.",
  "The next step is to look for documented signals on those communications buses. Network traffic is commonly either polled (the diagnostic tool sends a request for a particular piece of information, and the vehicle module replies with the current value), or active (the information is broadcast repeatedly, usually at a set interval). Most cars use a combination of both. Sometimes these are published as online resources on enthusiast websites, and other times the manufacturer or diagnostic tool supplier has the information. There are standardised formats for this (such as DBC for active networks, and PIDs for polled).",
  "You then need to look for existing diagnostic screens and information. As well as the general user interface of the car (temperature displays, speedometer, etc), there may also be maintenance screens and lower level diagnostics. These are incredibly useful for the work you will be doing.",
  "OK, now it is time to step away from the Internet and go to the actual car. You are going to want to record the traffic on the car communication buses, while doing different activities (such as charging the car, parked idle, driving, reversing, turning, etc). We call these \"CAN bus dumps\". Write down notes next to each dump, describing what you were doing, where, when, and what the key metrics shown in the car were (state of charge, odometer, speed, type of charge, charge rate, etc). The tools I use for this are OVMS (with an appropriate cable to connect it to the car networks) and SavvyCAN (a cross platform application you can run on a laptop) - you can connect the two over WiFi. It is a good idea to have the car reachable by wifi, which allows you to do a lot of work from inside your house (rather than in the driver's seat with the laptop propped up on the steering wheel).",
  "Now is the time to look for specific metrics. You can find the full list in the OVMS documentation, but we suggest you start with basic things like car on/off state, gear selection, speed, State of Charge (SOC), range displays, etc. I always go for SOC as my first target, as it gives instant gratification. At this stage, you will be looking for a particular metric, and you are going to be comparing what signals are on the car's communication buses against what is displayed on the car's diagnostic display. This may not be a 1-to-1 relationship. For example, the odometer may display to the nearest kilometre, but the metric on the car communication bus may be in 1/10ths of a mile. Other metrics are in floating point, or different byte orders. Often the change in a metric is the biggest clue - a SOC would increase during a charge and decrease during a drive, for example. SavvyCAN can help with this. When a door opens, you would expect the appropriate signal on the CAN bus to change appropriately.",
  "Once you've found a few metrics, it is time to add support. You will need some programming knowledge here, and be very familiar with computers. We use the C++ language, which is like C on steroids - vehicle modules are not complex and there are plenty of example vehicles to learn from. Setup your build environment (the developer's guide has the detail for this), clone the OVMS firmware to your own GitHub account, and try to build the standard firmware and flash it to your module. Then, add a stub for your vehicle. Just a piece of code that allows you to select the vehicle but does nothing (you will create components/vehicle_ and modify main/Kconfig to add it as an optional vehicle). Modify your vehicle module to initialise the appropriate CAN bus support, and decode the metrics you know. Flash it to your module, then fire up the App and get the instant gratification of being able to see your battery level (for example). You won't have every metric supported at this time - just get a few working and you'll be encouraged to find more.",
  "Now it is time to contribute. Add, commit, and publish your changes to your own GitHub repository, then use the GitHub tools to send in a pull request (for us to merge your code back). Please don't forget to add some documentation, so others can share in what you have achieved.",
  "From that point on, it is an iterative journey. Discovering and adding more metrics, and then starting to look for things like door lock/unlock functionality, etc. I find this a fascinating journey - the process of discovery is to me even more rewarding than the final vehicle support.",
  ];

const REPOS =
  [
  { label: "OVMS v3 Vehicle Module Firmware", url: "https://github.com/openvehicles/Open-Vehicle-Monitoring-System-3" },
  { label: "OVMS Server Code", url: "https://github.com/openvehicles/Open-Vehicle-Server" },
  { label: "OVMS iOS App", url: "https://github.com/openvehicles/Open-Vehicle-iOS" },
  { label: "OVMS Android App", url: "https://github.com/openvehicles/Open-Vehicle-Android" },
  { label: "OVMS v2 Vehicle Module Firmware (obsolete)", url: "https://github.com/openvehicles/Open-Vehicle-Monitoring-System" },
  ];

const BTN = buttonVariants({ variant: "outline", size: "lg", className: "h-auto min-h-9 whitespace-normal px-4 py-2 text-center" });
const LINK = "font-medium text-link underline underline-offset-4 hover:text-link/80";
const BODY = "max-w-3xl leading-relaxed text-muted-foreground [&_strong]:font-semibold [&_strong]:text-foreground [&_em]:text-foreground";
const H2 = "text-2xl font-semibold tracking-tight";

export function Developers()
  {
  return (
    <div className="mx-auto w-full max-w-4xl px-4 py-12 sm:py-16">
      <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">For Developers and Technicians</h1>
      <div className="mt-6 flex flex-col gap-4">
        <p className={BODY}>OVMS includes a range of CAN tools including multiple logging formats, a configurable OBD2 translator, a DBC decoder, a reverse engineering toolkit and a CANopen client. The module provides SSH access and WebSocket streaming and can stream and inject CAN frames via TCP. Both the module and the web frontend can be customized by plugins. The module has three builtin CAN buses and <a href="https://github.com/mjuhanne/OVMS-SWCAN" className={LINK}>can be extended by a fourth one</a>.</p>
        <p className={BODY}>Opportunities for development include both extensions to the core framework (such as for new notification mechanisms, new protocols, etc), as well as adding support for new types of vehicles or extending the supported functions in existing ones. While core functionality is usually developed in C++ using the Espressif IDF, OVMS also includes a JavaScript engine for powerful scripting.</p>
      </div>
      <img
        src="site/esp32.jpg"
        width={512}
        height={484}
        alt="Block diagram of the ESP32 microcontroller"
        loading="lazy"
        className="mt-8 h-auto w-full max-w-md rounded-xl ring-1 ring-foreground/10"
      />

      <h2 className={H2 + " mt-14"}>Open Source and GitHub</h2>
      <p className={BODY + " mt-4"}>The source code for OVMS is stored on GitHub in a public <em>core project repository</em> called 'Open-Vehicle-Monitoring-System-3'. The <em>GitHub way</em> is for developers to create their own GitHub account and to <em>fork</em> their own copy of that core repository. You can then work on your own copy, periodically <em>pulling</em> (merging in) updates from the core repository to your own copy. When you are ready to contribute back, you create a pull request, and the core project maintainers will merge back your improvements.</p>
      <p className="mt-5"><a href="https://github.com/openvehicles/" className={BTN}>See our vehicle firmware on GitHub</a></p>

      <nav aria-label="On this page" className="mt-12">
        <ul className="flex flex-wrap gap-2">
          <li><a href="#developer-guide" className={buttonVariants({ variant: "outline" })}>Developer Guide</a></li>
          <li><a href="#source-code" className={buttonVariants({ variant: "outline" })}>Source Code</a></li>
          <li><a href="#getting-started" className={buttonVariants({ variant: "outline" })}>Getting Started Vehicle</a></li>
        </ul>
      </nav>

      <section id="developer-guide" className="mt-10 scroll-mt-20">
        <h2 className={H2}>Developer Guide</h2>
        <p className={BODY + " mt-4"}><strong>The OVMS Developer Guide</strong> is a comprehensive document that describes the different development tools available to OVMS developers. Version 3 of the Open Vehicle Monitor System module is based on an Espressif ESP-32 microcontroller module (Wifi and Bluetooth support, dual core ARM processor, RAM and FLASH). The Software Development Kit used is Espressif’s ESP IDF, which is based on the open source GCC compiler plus a large number of support libraries and FreeRTOS based operating system. ESP IDF runs under Windows, Linux and Mac OSX. OVMS also includes a JavaScript engine for on-device scripting.</p>
        <p className="mt-5"><a href="https://docs.google.com/document/d/1q5M9Lb5jzQhJzPMnkMKwy4Es5YK12ACQejX_NWEixr0" className={BTN}>OVMS v3 Developer's Guide</a></p>
      </section>

      <Separator className="my-10" />

      <section id="source-code" className="scroll-mt-20">
        <h2 className={H2}>Source Code</h2>
        <p className={BODY + " mt-4"}><strong>The OVMS source code</strong> is split into several GitHub repositories:</p>
        <ul className="mt-4 list-disc space-y-2 pl-6 marker:text-muted-foreground">
          {REPOS.map((repo) => (
            <li key={repo.url}><a href={repo.url} className={LINK}>{repo.label}</a></li>
          ))}
        </ul>
      </section>

      <Separator className="my-10" />

      <section id="getting-started" className="scroll-mt-20">
        <h2 className={H2}>Getting Started Vehicle</h2>
        <p className={BODY + " mt-4"}>Before we start with <strong>some general suggestions for adding support for a new vehicle</strong>, I would like to say thank you. Your time is valuable and your contributions are appreciated. OVMS is an open source community project, and we rely on our developers to take this project forward. New vehicle support comes from the owners of those vehicles developing that support, along with the help of other experienced developers working on other vehicles or framework components. We work together to extend the project.</p>
        <ol className="mt-6 list-decimal space-y-5 pl-6 marker:font-semibold marker:text-foreground">
          {STEPS.map((step) => (
            <li key={step.slice(0, 40)} className="pl-2 leading-relaxed text-muted-foreground">{step}</li>
          ))}
        </ol>
        <p className={BODY + " mt-6"}>Again, thank you for your contributions, and happy hacking!</p>
        <p className={BODY + " mt-4"}>Mark.</p>
      </section>

      <Separator className="my-10" />

      <section>
        <h2 className={H2}>Connect with us</h2>
        <p className={BODY + " mt-4"}>Connect to other OVMS developers using our mailing list</p>
        <p className="mt-4"><a href="http://lists.openvehicles.com/mailman/listinfo/ovmsdev" className={BTN + " max-w-full break-all"}>http://lists.openvehicles.com/mailman/listinfo/ovmsdev</a></p>
        <p className={BODY + " mt-6"}>You can also find us on social media</p>
        <ul className="mt-4 list-disc space-y-2 pl-6 marker:text-muted-foreground">
          <li><a href="https://twitter.com/openvehicles" className={LINK}>twitter</a></li>
          <li><a href="https://github.com/openvehicles" className={LINK}>github</a></li>
        </ul>
      </section>
    </div>
    );
  }
