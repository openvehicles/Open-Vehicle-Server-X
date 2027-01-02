// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The privacy policy of openvehicles.com. It replaces the text of the old
// Drupal page at the same address, which the phone apps and the app stores
// link to. The periods are the settings of that server: change them here
// when its configuration or its backups change.
import type { ReactNode } from "react";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";

const LINK = "font-medium text-link underline underline-offset-4 hover:text-link/80";
const MAIL = <a className={LINK} href="mailto:support@openvehicles.com">support@openvehicles.com</a>;

const KEPT: [string, string][] =
  [
  ["Your account, vehicles, settings and the last known state of each vehicle, its position included", "Until you delete the vehicle or the account"],
  ["Selected readings, such as battery level and odometer", "90 days"],
  ["Records and logs that the vehicle sends as history. Trip and GPS logs exist only if you turn them on in the module", "As long as the module asks, at most 1 year"],
  ["Messages between the vehicle and the server, without positions", "24 hours"],
  ["Notifications", "30 days"],
  ["Commands sent to a vehicle, and who looked at a shared vehicle", "90 days"],
  ["The network address you registered from", "90 days"],
  ["Sign-in sessions, with network address and browser or app name", "Until you sign out, or 30 days without use"],
  ["Web server logs, with network address and the page asked for", "About 5 weeks"],
  ["Backups of our databases and settings", "30 days"],
  ];

const SHARED: [string, string][] =
  [
  ["Apple, Google and Expo", "deliver notifications to your phone. They receive the text and the vehicle's id."],
  ["Apple and Google", "confirm who you are, if you choose to sign in with them. We receive your name, email address and an account number, never your password."],
  ["OpenStreetMap", "supplies the map on this site. Your browser asks it for the area around your vehicle."],
  ["GitHub", "hosts our vehicle pictures. Your browser or app asks it for the picture of your car model."],
  ["Gravatar", "supplies forum pictures. Our server asks for them with a code made from the email address; your browser does not contact Gravatar."],
  ["Map and charging services, and Sentry", "are used by the OVMS mobile apps. Apple or Google supplies the map and the address of your vehicle. Open Charge Map, and OpenStreetMap if you choose it, supply charging points near the area shown, which can be where you are. Sentry receives crash reports."],
  ["Akamai", "runs the data centre in Japan where our server is. Backups are also kept in Hong Kong."],
  ];

function Section({ title, children }: { title: string; children: ReactNode })
  {
  return (
    <section className="mt-10">
      <h2 className="text-2xl font-semibold tracking-tight">{title}</h2>
      <div className="mt-4 flex flex-col gap-4 leading-relaxed text-muted-foreground [&_strong]:font-semibold [&_strong]:text-foreground [&_ul]:list-disc [&_ul]:space-y-2 [&_ul]:pl-6">{children}</div>
    </section>
    );
  }

export function PrivacyPolicy()
  {
  return (
    <div className="mx-auto w-full max-w-4xl px-4 py-12 sm:py-16">
      <h1 className="text-3xl font-semibold tracking-tight sm:text-4xl">Privacy Policy</h1>
      <p className="mt-3 text-sm text-muted-foreground">Last changed on 2 January 2027</p>
      <p className="mt-6 leading-relaxed text-muted-foreground">Open Vehicles is a community project. This policy covers the website www.openvehicles.com, the server api.openvehicles.com, and the OVMS mobile apps and vehicle modules produced by Open Vehicles Limited when they use that server. Open Vehicles Limited runs them and is responsible for your data. If your module uses somebody else's server, ask the person who runs it.</p>

      <Section title="In short">
        <ul>
          <li>We store what is needed to show you your vehicle and to warn you about it.</li>
          <li>We do not sell your data, show advertising or track you on other sites.</li>
          <li>The server keeps the last position of your vehicle, and no trail of earlier positions unless your module is set to send one.</li>
          <li>You can delete a vehicle or your whole account yourself, at any time.</li>
        </ul>
      </Section>

      <Section title="What we store">
        <ul>
          <li><strong>Your account:</strong> username, email address, password in a form that cannot be read back, and your sign-in methods.</li>
          <li><strong>Your vehicle:</strong> its id, name and appearance, the vehicle identification number (VIN), the SIM number if you enter it, and what the module reports. That includes the <strong>position</strong>, battery, charging, doors and temperatures.</li>
          <li><strong>Your phone:</strong> the address that notifications are sent to.</li>
          <li><strong>What you write:</strong> forum posts, support requests and attached files. Forum posts are public, with your username. Support requests are seen only by you and our team. The developers' mailing list is separate, and its archive is public.</li>
          <li><strong>Technical records:</strong> network addresses, times, and the browser or app used.</li>
        </ul>
        <p><strong>Kept on your phone only:</strong> OVMS-X can show how far away your vehicle is, if you switch that on. The phone works out the distance itself. We do not receive or store the position of your phone. Pictures of your vehicle that you choose in OVMS-X also stay on the phone.</p>
        <p>We use this to provide the service you asked for, to keep it secure, and to find faults. Without the vehicle data there is nothing to show, so please do not connect a module if you do not want us to hold it.</p>
      </Section>

      <Section title="How long we keep it">
        <Table>
          <TableHeader><TableRow><TableHead>Data</TableHead><TableHead>Kept</TableHead></TableRow></TableHeader>
          <TableBody>
            {KEPT.map(([what, time]) => (
              <TableRow key={what}>
                <TableCell className="whitespace-normal">{what}</TableCell>
                <TableCell className="whitespace-normal">{time}</TableCell>
              </TableRow>
              ))}
          </TableBody>
        </Table>
      </Section>

      <Section title="Who else sees it">
        <p>People you share a vehicle with see it until the time you set. Our administrators and, when you allow it in a request, the support team can see a vehicle to help you. We also use these services:</p>
        <ul>
          {SHARED.map(([who, what]) => <li key={who}><strong>{who}</strong> {what}</li>)}
        </ul>
        <p>In OVMS-X on Android you can let other apps on your phone read the state of your vehicle, such as its battery level and whether it is locked. This is off until you switch it on, and it leaves out the position and the VIN. Widgets and shortcuts that you add show the state of your vehicle outside the app, and some of them on a locked phone.</p>
        <p>These services are in several countries, so your data may leave your own. We hand over data to an authority only when the law requires it.</p>
      </Section>

      <Section title="Cookies">
        <p>This site sets one cookie, which keeps you signed in. Your browser also remembers small choices, such as the dark or light look. There are no advertising or statistics cookies.</p>
      </Section>

      <Section title="Your choices and rights">
        <ul>
          <li><strong>See and correct:</strong> your details are under My OVMS, Account, and on the page of each vehicle.</li>
          <li><strong>Delete a vehicle:</strong> open the vehicle, then Settings, Delete vehicle. Its history goes with it.</li>
          <li><strong>Delete your account:</strong> open My OVMS, Account. Your vehicles, their data and your support requests are deleted. Your forum posts stay, shown as written by "deleted user". Ask us if you want those removed too. Backups expire after 30 days.</li>
          <li><strong>Ask us:</strong> for a copy of your data, to limit or object to its use, or about anything else here. Depending on where you live, such as in the European Union or the United Kingdom, the law gives you these rights, and you can also complain to your data protection authority.</li>
        </ul>
        <p>Write to {MAIL}. We may ask you to show that the account is yours.</p>
      </Section>

      <Section title="Security, children and changes">
        <p>We recommend, and by default use, TLS to protect communications. Without TLS, the OVMS protocol still encrypts its messages, but with an older and weaker method. No system is perfectly secure; if a breach puts you at risk, we will tell you.</p>
        <p>The service is not meant for children, and we do not knowingly store data about them.</p>
        <p>When this policy changes, the new text and its date appear on this page.</p>
      </Section>
    </div>
    );
  }
