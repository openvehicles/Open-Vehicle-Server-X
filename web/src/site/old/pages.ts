// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The articles of the old Drupal site that had an address of their own, kept
// because other sites and old mail link to them. The text is in
// `<address>.html` beside this file: our own pages, reduced once to plain
// tags. The server has the same titles in `crates/ovms-http/src/site.rs`.
export const OLD_PAGES =
  {
  "310gettingstarted": { title: "Getting Started with OVMS v3.1", date: "8 April 2018" },
  "32016": { title: "Firmware v3.2.016 released", date: "16 March 2021" },
  "32016_eap": { title: "Firmware v3.2.016 released to Early Access Program", date: "7 March 2021" },
  "32017": { title: "Firmware v3.2.017 released", date: "7 October 2021" },
  "32018": { title: "Firmware v3.2.018 released", date: "7 December 2021" },
  "android322": { title: "Android App v3.2.2 released to Google Play", date: "28 June 2014" },
  "helpmev2": { title: "Support FAQ", date: "23 April 2018" },
  "ovmsv3-preannouncement": { title: "OVMS v3 Pre-Launch Announcement", date: "6 March 2018" },
  "tmcswitch": { title: "OVMS TMC server change of address", date: "8 September 2014" },
  "vuln-tr-20181203a": { title: "Vulnerability Announcement: Tesla Roadster vulnerable to sniffing of security PIN code via CAN bus", date: "3 December 2018" },
  "vuln-tr-20181203b": { title: "Vulnerability Announcement: Tesla Roadster vulnerable to brute-force unlock via CAN bus", date: "3 December 2018" },
  } as const;

export type OldSlug = keyof typeof OLD_PAGES;

export const isOldSlug = (slug: string): slug is OldSlug => Object.hasOwn(OLD_PAGES, slug);
