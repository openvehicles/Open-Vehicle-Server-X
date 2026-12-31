// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The top-level shell: it maps the router's Place to a page — the site
// frame's pages, the clean sign-in/register/reset/verify pages, the forced
// password change, and the signed-in My OVMS area — and owns the document
// title and the OIDC error banner.

import { lazy, Suspense, useEffect, useState } from "react";
import type { ReactNode } from "react";
import { Car, Menu, Shield, UserCircle } from "lucide-react";
import { Button, buttonVariants } from "@/components/ui/button";
import { PasswordChange } from "./pages/password";
import { Account } from "./pages/account";
import { Register } from "./pages/register";
import { ResetRequest } from "./pages/reset";
import { ResetConfirm } from "./pages/reset-confirm";
import { AppCancel, AppSignIn, appRequestValid } from "./pages/app-sign-in";
import { SignIn } from "./pages/sign-in";
import { VerifyEmail } from "./pages/verify-email";
import { VerifyTarget } from "./pages/verify-target";
import { ErrorBoundary } from "./error-boundary";
import { useOidcError } from "./lib/oidc-error";
import { uiPathOf } from "./lib/base";
import { safeReturnTo } from "./lib/return-to";
import { linkBanner } from "./rpc";
import { href, isPublicPlace, navClick, parsePath, type AccountTab, type Place } from "./router";
import { CleanFrame } from "./site/clean-frame";
import { SiteFrame } from "./site/frame";
import { SITE_TITLES, SitePageView } from "./site/pages";
import { Forum } from "./site/forum";
import { Support } from "./site/support";
import { confirmPasswordReset, featureFallback, hasForum, hasSite, registerAccount, requestPasswordReset, useSession, verifyEmail, verifyPushTarget } from "./session";

const Vehicles = lazy(() => import("./pages/vehicles").then((mod) => ({ default: mod.Vehicles })));
const Vehicle = lazy(() => import("./pages/vehicle").then((mod) => ({ default: mod.Vehicle })));
const Admin = lazy(() => import("./pages/admin").then((mod) => ({ default: mod.Admin })));

// SPEC §15 admin screens: the route is gated here. A non-admin who lands on
// /admin directly (bookmark, deep link) sees the app's static not-allowed
// state — the same shape as the vehicle page's "Vehicle not found".
function NotAdmin()
  {
  return (
    <div className="flex flex-col gap-2">
      <h1 className="text-lg font-semibold">Admin</h1>
      <p>Not allowed.</p>
    </div>
  );
  }

// Round w5 / review-2 decision: a failed OIDC callback lands here with an
// `oidc_error` query parameter when a session already exists (the sign-in
// page shows the same message through its own hook instance; the two never
// render at the same time). The parameter is stripped on read.
function OidcNotice()
  {
  const message = useOidcError();
  const [dismissed, setDismissed] = useState(false);
  if (message === null || dismissed)
    {
    return null;
    }
  return (
    <div role="alert" className="flex items-center gap-2 border-b bg-muted px-4 py-2 text-sm">
      <span>{message}</span>
      <Button type="button" variant="ghost" size="sm" className="shrink-0" onClick={() => setDismissed(true)}>Dismiss</Button>
    </div>
  );
  }

// One sidebar entry: a styled anchor that routes in-app for plain clicks
// and closes the mobile menu.
function SidebarLink({ place, label, icon, active, go, onNavigate }: {
  place: Place;
  label: string;
  icon: ReactNode;
  active: boolean;
  go: (place: Place) => void;
  onNavigate: () => void;
  })
  {
  return (
    <a
      href={href(place)}
      className={`${buttonVariants({ variant: "ghost" })} ${active
        ? "relative bg-sidebar-highlight/10 font-semibold text-sidebar-highlight hover:bg-sidebar-highlight/15 hover:text-sidebar-highlight before:absolute before:top-1 before:bottom-1 before:left-0 before:w-0.5 before:rounded-full before:bg-sidebar-highlight"
        : ""} h-9 w-full justify-start`}
      onClick={(event) =>
        {
        navClick(go, place)?.(event);
        onNavigate();
        }}
    >
      <span data-icon="inline-start">{icon}</span>
      {label}
    </a>
    );
  }

// One breadcrumb link.
function crumb(go: (place: Place) => void, place: Place, label: ReactNode): ReactNode
  {
  return (
    <a href={href(place)} onClick={navClick(go, place)} className="hover:text-foreground">
      {label}
    </a>
  );
  }

// The breadcrumb the page frame renders at the top of the content column.
// On a wide screen the top bar is gone; below md it holds only the menu.
export function crumbsFor(place: Place, go: (place: Place) => void): ReactNode[]
  {
  if (place.name === "vehicle")
    {
    return [crumb(go, { name: "vehicles" }, "Vehicles"), <span key="id">{place.id}</span>];
    }
  if (place.name === "admin")
    {
    const sectionLabel = place.section === "vehicles" ? "Vehicles" : place.section === "server" ? "Server" : place.section === "broadcast" ? "Broadcast" : "Users";
    const crumbs = [crumb(go, { name: "admin", section: "users" }, "Admin")];
    if (place.user)
      {
      crumbs.push(place.section === "users" ? crumb(go, { name: "admin", section: "users" }, "Users") : sectionLabel);
      crumbs.push(<span key="user">{place.user}</span>);
      }
    else
      {
      crumbs.push(<span key="section">{sectionLabel}</span>);
      }
    return crumbs;
    }
  if (place.name === "account")
    {
    const tabLabel = place.tab === "security" ? "Security" : place.tab === "sessions" ? "Sessions" : place.tab === "keys" ? "API keys" : "";
    const crumbs = [crumb(go, { name: "account", tab: "profile" }, "My Account")];
    if (tabLabel !== "")
      {
      crumbs.push(<span key="tab">{tabLabel}</span>);
      }
    return crumbs;
    }
  return [];
  }

// The one-line description the admin screens show under their title.
function adminDescription(place: Place): string | undefined
  {
  if (place.name !== "admin" || place.user)
    {
    return undefined;
    }
  if (place.section === "vehicles")
    {
    return "Every vehicle on this server. Opening one shows the owner's tabs.";
    }
  if (place.section === "server")
    {
    return "This server's build, process start, connection counts and registry sizes.";
    }
  if (place.section === "broadcast")
    {
    return "One push message to every phone that is registered for notifications.";
    }
  return "Accounts on this server. Disabling a user revokes their credentials and closes their live sessions.";
  }

// The content title of an app place (the breadcrumb's last entry).
export function titleFor(place: Place): string
  {
  if (place.name === "vehicle")
    {
    return place.id;
    }
  if (place.name === "admin")
    {
    if (place.user)
      {
      return place.user;
      }
    return place.section === "vehicles" ? "Vehicles" : place.section === "server" ? "Server" : place.section === "broadcast" ? "Broadcast" : "Users";
    }
  if (place.name === "account")
    {
    return "My Account";
    }
  return "Vehicles";
  }

// The signed-in My OVMS area inside the site frame: its own sidebar
// (Vehicles, Admin, Account) and a scrolling content pane.
function MyOvms({ place, admin, go, link, banner }: {
  place: Place;
  admin: boolean;
  go: (place: Place) => void;
  link: string;
  banner: ReactNode;
  })
  {
  const [menuOpen, setMenuOpen] = useState(false);
  const vehicles: Place = { name: "vehicles" };
  const account: Place = { name: "account", tab: "profile" };
  const adminPlace: Place = place.name === "admin"
    ? { name: "admin", section: place.section }
    : { name: "admin", section: "users" };
  const onNavigate = () => setMenuOpen(false);
  return (
    <div className="grid min-h-0 flex-1 md:grid-cols-[220px_1fr]">
      <aside className={`flex-col gap-2 border-r bg-sidebar p-3 text-sidebar-foreground ${menuOpen ? "flex" : "hidden md:flex"}`} aria-label="My OVMS">
        <p className="px-2.5 pb-1 pt-1 text-xs font-medium uppercase tracking-wide text-sidebar-foreground/70">My OVMS</p>
        <SidebarLink place={vehicles} label="Vehicles" icon={<Car />} active={place.name === "vehicles" || place.name === "vehicle"} go={go} onNavigate={onNavigate} />
        {admin ? <SidebarLink place={adminPlace} label="Admin" icon={<Shield />} active={place.name === "admin"} go={go} onNavigate={onNavigate} /> : null}
        <SidebarLink place={account} label="My Account" icon={<UserCircle />} active={place.name === "account"} go={go} onNavigate={onNavigate} />
      </aside>
      <div className="flex h-full min-h-0 min-w-0 flex-col">
        <div className="flex h-10 items-center gap-2 border-b px-4 md:hidden">
          <Button type="button" variant="ghost" size="icon-sm" aria-label="My OVMS menu" aria-expanded={menuOpen} onClick={() => setMenuOpen(!menuOpen)}>
            <Menu />
          </Button>
          <span className="text-sm text-muted-foreground">My OVMS</span>
        </div>
        {banner ? <p role="status" className="bg-muted px-4 py-2 text-sm">{banner}</p> : null}
        <OidcNotice />
        <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto p-4" data-stale={link === "live" ? undefined : "true"}>
          <ErrorBoundary resetKey={href(place)}>
            <Suspense fallback={<p className="text-muted-foreground">Loading…</p>}>
              {place.name === "vehicles" ? <Vehicles /> : null}
              {place.name === "vehicle" ? <Vehicle id={place.id} tab={place.tab} summary={place.summary} /> : null}
              {place.name === "account" ? <AccountPage tab={place.tab} go={go} /> : null}
              {place.name === "admin" ? (admin ? <Admin go={go} section={place.section} user={place.user} q={place.q} description={adminDescription(place)} /> : <NotAdmin />) : null}
            </Suspense>
          </ErrorBoundary>
        </main>
      </div>
    </div>
    );
  }

// Cancel on the sign-in pages of the website: back to the forum page that
// asked for the sign-in, else to the home page (the forum index without
// `site`). A build with neither has no page to go to, so no button.
function SiteCancel({ features, go }: { features: readonly string[]; go: (place: Place) => void })
  {
  if (!hasSite(features) && !hasForum(features))
    {
    return null;
    }
  function cancel()
    {
    const back = safeReturnTo(new URLSearchParams(location.search).get("return_to"));
    const asked = back === null ? null : parsePath(uiPathOf(back));
    go(asked?.name === "forum" && hasForum(features) ? asked : hasSite(features) ? { name: "site", page: "home" } : { name: "forum", at: { view: "index", tab: "categories" } });
    }
  return <Button type="button" variant="ghost" onClick={cancel}>Cancel</Button>;
  }

// The site frame's content pane for the SPA-rendered site pages, with its
// own error boundary.
function SitePane({ children }: { children: ReactNode })
  {
  return (
    <main className="flex-1">
      <ErrorBoundary resetKey={location.pathname}>
        <Suspense fallback={<p className="p-6 text-muted-foreground">Loading…</p>}>{children}</Suspense>
      </ErrorBoundary>
    </main>
    );
  }

// The router's view switch, signed-in state and all: every Place to its
// page, per the SPEC §15 and §26 rules.
export function Shell()
  {
  const session = useSession();
  // Review U2: a verification or reset link wins over the app shell even when
  // signed in. The token is latched when the place changes, so the U5 strip
  // cannot flip the route back to the shell mid-flow.
  const [link, setLink] = useState<{ place: Place; token: string | null } | null>(null);
  if (link === null || link.place !== session.place)
    {
    const name = session.place.name;
    setLink({ place: session.place, token: (name === "verify-email" || name === "verify-target" || name === "reset-confirm") ? new URLSearchParams(location.search).get("token") : null });
    }
  const linkPage = (session.place.name === "verify-email" || session.place.name === "verify-target" || session.place.name === "reset-confirm")
    && link !== null && link.place === session.place && link.token !== null;
  const username = session.account ? session.account.username : null;
  const signOut = () => void session.signOut();
  // SPEC §33.3: the app's request, kept while the visitor registers or
  // resets a password, so that "Back to sign in" and Cancel still lead to
  // the app. Any other page ends it.
  const [appPlace, setAppPlace] = useState<Extract<Place, { name: "app-sign-in" }> | null>(null);
  const { place: here, go } = session;
  useEffect(() =>
    {
    if (here.name === "app-sign-in")
      {
      setAppPlace(here);
      }
    else if (here.name === "sign-in" && appPlace !== null)
      {
      go(appPlace);
      }
    else if (here.name !== "register" && here.name !== "reset")
      {
      setAppPlace(null);
      }
    }, [here, appPlace, go]);
  const appQuery = (here.name === "app-sign-in" ? here : appPlace)?.query ?? null;
  const signInPage = <SignIn onSubmit={session.signIn} auth={session.auth} go={session.go} onPasskey={session.signInWithPasskey} description={appQuery === null ? undefined : "Sign in to use the OVMS-X app"} />;
  // SPEC §15.1: sign-in, registration, reset and the forced password change
  // are clean pages without the site's menu and footer.
  const clean = (body: ReactNode, below: ReactNode = null) => <CleanFrame below={below}>{body}</CleanFrame>;
  const cancel = appQuery === null
    ? <SiteCancel features={session.features} go={session.go} />
    : appRequestValid(appQuery) ? <AppCancel query={appQuery} /> : null;
  const frame = (body: ReactNode, app = false) => (
    <SiteFrame place={session.place} go={session.go} username={session.account && !session.account.mustChange ? username : null} onSignOut={signOut} features={session.features} app={app}>
      {body}
    </SiteFrame>
    );
  useEffect(() =>
    {
    const at = session.place;
    document.title = at.name === "site"
      ? (at.page === "home" ? "Open Vehicles" : `${SITE_TITLES[at.page]} · Open Vehicles`)
      : at.name === "forum" ? "Forums · Open Vehicles" : at.name === "support" ? "Support · Open Vehicles" : isPublicPlace(at.name) ? "Sign in · Open Vehicles" : "My OVMS · Open Vehicles";
    }, [session.place]);
  if (!session.ready)
    {
    const loading = <p className="p-6 text-center text-muted-foreground">Loading…</p>;
    return isPublicPlace(session.place.name) ? clean(loading) : frame(loading);
    }
  if (!(session.account && session.account.mustChange))
    {
    const at = session.place;
    // S2 (round x11): a site, forum or support place waits for the built
    // features, and shows nothing while its fallback replaces it, so a
    // build without `site` never flashes the home page.
    if ((at.name === "site" || at.name === "forum" || at.name === "support") && (!session.featuresKnown || featureFallback(at, session.features) !== null))
      {
      return frame(<p className="p-6 text-muted-foreground">Loading…</p>);
      }
    if (at.name === "site")
      {
      return frame(<SitePane><SitePageView page={at.page} /></SitePane>);
      }
    if (at.name === "forum")
      {
      // The forum's reply reasons (SPEC 26.12) need the verified-email
      // fact of `me.get`; the account summary of the session keeps the
      // rest. An unknown (older server) reads as verified. The
      // moderator flag (SPEC 26.7) rides on `me.get` too; an admin is
      // one whatever the flag says.
      const me = session.meData;
      const emailVerified = me !== null && typeof me === "object" && !Array.isArray(me) ? me.email_verified !== false : true;
      const moderator = session.account?.admin === true || (me !== null && typeof me === "object" && !Array.isArray(me) && me.moderator === true);
      return frame(
        <SitePane>
          <Forum
          at={at.at}
          signedIn={Boolean(session.account)}
          admin={session.account?.admin === true}
          moderator={moderator}
          identity={session.account === null ? null : { username: session.account.username, emailVerified }}
          go={session.go}
          />
        </SitePane>);
      }
    if (at.name === "support" && session.account)
      {
      return frame(<SitePane><Support at={at.at} go={session.go} /></SitePane>);
      }
    if (at.name === "support" && !session.unavailable)
      {
      return clean(signInPage, cancel);
      }
    }
  if (!session.account && session.unavailable)
    {
    return clean(<p role="status" className="text-center">Server unavailable, retrying</p>);
    }
  if (!session.account || linkPage)
    {
    const place = session.place;
    let page: ReactNode;
    if (place.name === "register")
      {
      page = <Register onSubmit={registerAccount} go={session.go} auth={session.auth} />;
      }
    else if (place.name === "verify-email")
      {
      page = <VerifyEmail onSubmit={verifyEmail} go={session.go} />;
      }
    else if (place.name === "verify-target")
      {
      page = <VerifyTarget onSubmit={verifyPushTarget} go={session.go} />;
      }
    else if (place.name === "reset")
      {
      page = <ResetRequest onSubmit={requestPasswordReset} go={session.go} auth={session.auth} />;
      }
    else if (place.name === "reset-confirm")
      {
      page = <ResetConfirm onSubmit={confirmPasswordReset} go={session.go} signedIn={Boolean(session.account)} />;
      }
    else if (place.name === "app-sign-in")
      {
      page = appRequestValid(place.query ?? "") ? signInPage : <AppSignIn username="" onSignOut={session.signOut} />;
      }
    else
      {
      page = signInPage;
      }
    return clean(page, session.account ? null : cancel);
    }
  if (session.account.mustChange)
    {
    return clean(<PasswordChange onSubmit={session.changePassword} onSignOut={session.signOut} totp={session.account.totp} />);
    }
  // SPEC §33.3: a signed-in user sees the approval card, even when a web
  // session already exists, so another page cannot collect a code silently.
  if (session.place.name === "app-sign-in")
    {
    return clean(<AppSignIn username={session.account.username} onSignOut={session.signOut} />);
    }
  const place = isPublicPlace(session.place.name) || session.place.name === "password"
    ? { name: "vehicles" as const }
    : session.place;
  return frame(
    <MyOvms place={place} admin={session.account.admin} go={session.go} link={session.link} banner={linkBanner(session.link)} />,
    true,
    );
  }

// The account pages, wired so deleting the account ends the session at once.
function AccountPage({ tab, go }: { tab: AccountTab; go: (place: Place) => void })
  {
  const session = useSession();
  return <Account tab={tab} go={go} onDeleted={() => session.endSession()} />;
  }
