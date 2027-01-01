// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The static pages of the public website — Home, About Us, Users,
// Developers, Buy and the Privacy Policy: the lazily loaded page components and their
// document titles, selected by the site part of the router.

import { lazy } from "react";
import type { SitePage } from "../router";

const Home = lazy(() => import("./pages/home").then((mod) => ({ default: mod.Home })));
const AboutUs = lazy(() => import("./pages/aboutus").then((mod) => ({ default: mod.AboutUs })));
const Buy = lazy(() => import("./pages/buy").then((mod) => ({ default: mod.Buy })));
const Users = lazy(() => import("./pages/users").then((mod) => ({ default: mod.Users })));
const Developers = lazy(() => import("./pages/developers").then((mod) => ({ default: mod.Developers })));
const PrivacyPolicy = lazy(() => import("./pages/privacypolicy").then((mod) => ({ default: mod.PrivacyPolicy })));

export const SITE_TITLES: Record<SitePage, string> =
  {
  home: "Open Vehicles",
  aboutus: "About Us",
  buy: "Buy",
  users: "Users",
  developers: "Developers",
  privacypolicy: "Privacy Policy",
  };

// The page component for a site path; anything unrecognised shows Home.
export function SitePageView({ page }: { page: SitePage })
  {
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
