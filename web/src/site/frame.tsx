// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useState } from "react";
import type { ReactNode } from "react";
import { ExternalLink, LogIn, LogOut, Menu, Moon, Sun, X } from "lucide-react";
import { Button, buttonVariants } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { uiPathOf } from "../lib/base";
import { href, navClick, parsePath, type Place } from "../router";
import { hasForum, hasSite, hasSupport } from "../session";

// The one site frame (owner, 2026-12-19): every page of www.openvehicles.com
// — the landing pages, the forum, support and My OVMS — sits under this top
// bar. Signed out it shows the public items and "Sign in"; signed in it adds
// Support and My OVMS and swaps "Sign in" for the user's name and "Sign out".

export type NavItem =
  | { kind: "place"; label: string; place: Place; signedIn?: boolean; feature?: "site" | "forum" | "support" }
  | { kind: "external"; label: string; url: string };

// The top-bar order is the owner's (round ui7, item 6): the company pages,
// then the community entries, My OVMS last before the account item.
// Documentation and Service Status moved to the footer (owner, 2026-12-20).
// The landing pages show only with `site` built, Forums only with `forum`
// and Support only with `support` (SPEC §15.1, §26.1). "Following" left the
// top bar in round x11 (S3): it is the last tab of the forum index now.
export const NAV: NavItem[] =
  [
  { kind: "place", label: "About Us", place: { name: "site", page: "aboutus" }, feature: "site" },
  { kind: "place", label: "Users", place: { name: "site", page: "users" }, feature: "site" },
  { kind: "place", label: "Developers", place: { name: "site", page: "developers" }, feature: "site" },
  { kind: "place", label: "Buy", place: { name: "site", page: "buy" }, feature: "site" },
  { kind: "place", label: "Forums", place: { name: "forum", at: { view: "index", tab: "categories" } }, feature: "forum" },
  { kind: "place", label: "Support", place: { name: "support", at: { view: "list", query: "" } }, signedIn: true, feature: "support" },
  { kind: "place", label: "My OVMS", place: { name: "vehicles" }, signedIn: true },
  ];

// Whether the build carries the feature the item belongs to. My OVMS and
// the external links carry no feature and are always shown.
function builtItem(item: NavItem, features: readonly string[]): boolean
  {
  if (item.kind === "external" || item.feature === undefined)
    {
    return true;
    }
  if (item.feature === "site")
    {
    return hasSite(features);
    }
  if (item.feature === "forum")
    {
    return hasForum(features);
    }
  return hasSupport(features);
  }

// The nav item a place belongs to: My OVMS covers every app page (vehicles,
// a vehicle, account, admin, password). Every forum page — the views of the
// index and Following included — is "Forums" (S3, round x11).
export function activeLabel(place: Place): string | null
  {
  if (place.name === "site")
    {
    const item = NAV.find((entry) => entry.kind === "place" && entry.place.name === "site" && entry.place.page === place.page);
    return item ? item.label : null;
    }
  if (place.name === "forum")
    {
    return "Forums";
    }
  if (place.name === "support")
    {
    return "Support";
    }
  if (place.name === "vehicles" || place.name === "vehicle" || place.name === "account" || place.name === "admin" || place.name === "password")
    {
    return "My OVMS";
    }
  return null;
  }

// Flips the document between dark and light and remembers the choice.
function themeToggle()
  {
  const dark = document.documentElement.classList.toggle("dark");
  localStorage.setItem("ovms-theme", dark ? "dark" : "light");
  }

// Renders the frame: the sticky top bar with the nav, theme toggle and
// account item around the page content, plus the footer unless `app`.
export function SiteFrame({ place, go, username, onSignOut, features, app = false, children }: {
  place: Place;
  go: (place: Place) => void;
  username: string | null;
  onSignOut: () => void;
  // The built features of the server (`api.get` → `features`): the items
  // of a feature that is not built stay out of the bar (SPEC §15.1, §26.1).
  features: readonly string[];
  // My OVMS fills the window below the bar (its own sidebar and scrolling
  // panes); the site pages scroll as documents and end with the footer.
  app?: boolean;
  children: ReactNode;
  })
  {
  const [open, setOpen] = useState(false);
  const active = activeLabel(place);
  const items = NAV.filter((item) => (item.kind === "external" || !item.signedIn || username !== null) && builtItem(item, features));
  const signIn: Place = { name: "sign-in" };
  const home: Place = { name: "site", page: "home" };
  const link = (item: NavItem, mobile: boolean) =>
    {
    const base = mobile ? "h-10 w-full justify-start" : "h-8 px-2.5";
    if (item.kind === "external")
      {
      return (
        <a key={item.label} href={item.url} target="_blank" rel="noopener" className={cn(buttonVariants({ variant: "ghost", size: "sm" }), base, "text-header-foreground/70 hover:text-header-foreground")}>
          {item.label}
          <ExternalLink className="size-3 opacity-60" aria-hidden="true" />
        </a>
        );
      }
    const current = active === item.label;
    return (
      <a
        key={item.label}
        href={href(item.place)}
        aria-current={current ? "page" : undefined}
        className={cn(buttonVariants({ variant: current ? "secondary" : "ghost", size: "sm" }), base, current ? "font-medium text-sidebar-highlight" : "text-header-foreground/70 hover:text-header-foreground")}
        onClick={(event) =>
          {
          navClick(go, item.place)?.(event);
          setOpen(false);
          }}
      >
        {item.label}
      </a>
      );
    };
  // Round ui7, item 7: the signed-in name is not a loose label next to the
  // button; it sits in small muted text directly above "Sign out", one
  // stacked item at the right end of the bar (and the same in the mobile
  // menu). Signed out the item is "Sign in", as before.
  const account = username !== null
    ? (
      <div className="flex flex-col items-center gap-0.5" data-account>
        <span className="max-w-40 truncate text-center text-xs text-header-foreground/70" data-signed-in>{username}</span>
        <Button variant="outline" size="sm" onClick={() => { setOpen(false); onSignOut(); }}>
          <LogOut />
          Sign out
        </Button>
      </div>
      )
    : (
      <a href={href(signIn)} onClick={(event) => { navClick(go, signIn)?.(event); setOpen(false); }} className={buttonVariants({ variant: "default", size: "sm" })}>
        <LogIn />
        Sign in
      </a>
      );
  // A plain same-origin link inside a page (the landing pages link to each
  // other and to the forum) opens in place, without a page load. Paths the
  // server serves itself (the API, files) and modified clicks are left alone.
  const onLinkClick = (event: React.MouseEvent) =>
    {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
      {
      return;
      }
    const anchor = (event.target as HTMLElement).closest("a");
    if (!anchor || anchor.target || anchor.hasAttribute("download") || anchor.origin !== location.origin)
      {
      return;
      }
    const path = uiPathOf(anchor.pathname);
    if (path.startsWith("/api/") || path.startsWith("/files/") || anchor.hash !== "" && anchor.pathname === location.pathname)
      {
      return;
      }
    event.preventDefault();
    go(parsePath(path + anchor.search));
    window.scrollTo(0, 0);
    };
  return (
    <div onClick={onLinkClick} className={app ? "flex h-[100dvh] flex-col" : "flex min-h-[100dvh] flex-col"}>
      <header className="sticky top-0 z-40 border-b border-header-border bg-header text-header-foreground">
        <div className="mx-auto flex h-14 max-w-7xl items-center gap-3 px-4">
          <a href={href(home)} onClick={navClick(go, home)} className="flex shrink-0 items-center gap-2.5" aria-label="Open Vehicles home">
            <img src="ovms-logo.png" alt="" className="size-8 rounded-md" />
            <span className="text-base font-semibold tracking-tight">Open Vehicles</span>
          </a>
          <nav aria-label="Main" className="ml-auto hidden items-center gap-0.5 lg:flex">
            {items.map((item) => link(item, false))}
          </nav>
          <div className="ml-auto flex items-center gap-1 lg:ml-2">
            <Button variant="ghost" size="icon-sm" aria-label="Theme" onClick={themeToggle} className="text-header-foreground/70 hover:text-header-foreground">
              <Sun className="dark:hidden" />
              <Moon className="hidden dark:block" />
            </Button>
            <div className="hidden lg:block">{account}</div>
            <Button variant="ghost" size="icon-sm" className="lg:hidden" aria-label="Menu" aria-expanded={open} onClick={() => setOpen(!open)}>
              {open ? <X /> : <Menu />}
            </Button>
          </div>
        </div>
        {open
          ? (
            <nav aria-label="Main" className="flex flex-col gap-1 border-t px-4 py-3 lg:hidden">
              {items.map((item) => link(item, true))}
              <div className="pt-2">{account}</div>
            </nav>
            )
          : null}
      </header>
      <div className="flex min-h-0 flex-1 flex-col">{children}</div>
      {app ? null : <footer className="border-t text-sm text-muted-foreground">
        {/* The owner's one-line footer (2026-12-20): the copyright on the
        left, the links on the right; on narrow screens the row
        wraps to two lines, copyright first. The end year is the visitor's
        current year, so it rolls over on 1 January. */}
        <div className="mx-auto flex max-w-7xl flex-col gap-2 px-4 py-4 sm:flex-row sm:items-center sm:justify-between" data-footer>
          <p>Copyright (c) 2011-{new Date().getFullYear()} Open Vehicles Ltd</p>
          <ul className="flex flex-wrap gap-x-4 gap-y-1">
            <li><a className="hover:text-foreground" href="https://github.com/openvehicles">GitHub</a></li>
            <li><a className="hover:text-foreground" href="http://lists.openvehicles.com/mailman/listinfo/ovmsdev">Developers Mailing List</a></li>
            <li><a className="hover:text-foreground" href="https://docs.openvehicles.com/">Documentation</a></li>
            <li><a className="hover:text-foreground" href="https://status.openvehicles.com/">Service Status</a></li>
            {hasSite(features) ? <li><a className="hover:text-foreground" href={href({ name: "site", page: "privacypolicy" })}>Privacy Policy</a></li> : null}
          </ul>
        </div>
      </footer>}
    </div>
    );
  }
