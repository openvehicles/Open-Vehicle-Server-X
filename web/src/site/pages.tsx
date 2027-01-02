// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The static pages of the public website — Home, About Us, Users,
// Developers, Buy, the Privacy Policy, Certificates and the articles of the old site: the lazily loaded page components and their
// document titles, selected by the site part of the router.

import { lazy } from "react";
import type { Place, SitePage } from "../router";
import { OLD_PAGES } from "./old/pages";

const Home = lazy(() => import("./pages/home").then((mod) => ({ default: mod.Home })));
const AboutUs = lazy(() => import("./pages/aboutus").then((mod) => ({ default: mod.AboutUs })));
const Buy = lazy(() => import("./pages/buy").then((mod) => ({ default: mod.Buy })));
const Users = lazy(() => import("./pages/users").then((mod) => ({ default: mod.Users })));
const Developers = lazy(() => import("./pages/developers").then((mod) => ({ default: mod.Developers })));
const PrivacyPolicy = lazy(() => import("./pages/privacypolicy").then((mod) => ({ default: mod.PrivacyPolicy })));
const Certificates = lazy(() => import("./pages/certificates").then((mod) => ({ default: mod.Certificates })));
const OldPage = lazy(() => import("./pages/old").then((mod) => ({ default: mod.OldPage })));

export type SiteAt = Extract<Place, { name: "site" }>;

export const siteTitle = (at: SiteAt): string => at.page === "old" ? OLD_PAGES[at.slug].title : SITE_TITLES[at.page];

const SITE_TITLES: Record<SitePage, string> =
  {
  home: "Open Vehicles",
  aboutus: "About Us",
  buy: "Buy",
  users: "Users",
  developers: "Developers",
  privacypolicy: "Privacy Policy",
  certificates: "Certificates",
  };

// The page component for a site path; anything unrecognised shows Home.
export function SitePageView({ at }: { at: SiteAt })
  {
  const { page } = at;
  if (at.page === "old")
    {
    return <OldPage slug={at.slug} />;
    }
  if (page === "certificates")
    {
    return <Certificates />;
    }
  if (page === "aboutus")
    {
    return <AboutUs />;
    }
  if (page === "buy")
    {
    return <Buy />;
    }
  if (page === "users")
    {
    return <Users />;
    }
  if (page === "developers")
    {
    return <Developers />;
    }
  if (page === "privacypolicy")
    {
    return <PrivacyPolicy />;
    }
  return <Home />;
  }
