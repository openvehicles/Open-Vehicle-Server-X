// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The SPA's address router: a UI path (with query) parses to a `Place`,
// every `Place` renders back to a path, and `usePlace` keeps the two in
// step with pushState/popstate. The site, forum and support places are
// specified in SPEC §26; the app places in §15.

import { useCallback, useEffect, useState } from "react";
import { appUrl, uiPathOf } from "./lib/base";
import { isOldSlug, type OldSlug } from "./site/old/pages";

export type Tab = "status" | "metrics" | "shell" | "summaries" | "history" | "apps" | "notifications" | "access" | "settings";

export type AdminSection = "users" | "vehicles" | "server" | "broadcast";

export type AccountTab = "profile" | "security" | "sessions" | "keys";

// The site pages around My OVMS: the landing pages carried over from the
// old Drupal site, the forum and support. Everyone sees them, signed in or
// not; support needs a sign-in (the page itself says so).
export type SitePage = "home" | "aboutus" | "buy" | "users" | "developers" | "privacypolicy" | "certificates";

const SITE_PATHS: Record<SitePage, string> =
  {
  home: "/",
  aboutus: "/aboutus",
  buy: "/buy",
  users: "/users",
  developers: "/developers",
  privacypolicy: "/privacypolicy",
  certificates: "/certificates",
  };

// The forum's pages (SPEC 26.3, 26.12): everyone reads; posting needs a
// sign-in. The lists page (`?page=`, 1-based) and the tab is in the
// address, so Back works: `tab` is "categories" on the index and one of
// Latest | New topics | Unread | Unanswered on the thread lists.
export type ForumTab = "categories" | "latest" | "new" | "unread" | "unanswered";

// The tab of the thread lists (SPEC 26.12 "Views"): the index's tabs and
// the category pages'. `new` is the New topics tab (`sort=new` on the
// wire), the rest map to `view=`.
export type ThreadTab = Exclude<ForumTab, "categories">;

export type ForumView =
  | { view: "index"; tab: ForumTab; page?: number }
  | { view: "category"; slug: string; tab: ThreadTab; page?: number }
  // `from` (SPEC 26.10, split view): the list the reader came from
  // (`latest`, `unanswered`, `following`, `c/{category-slug}`), so a
  // reload and Back rebuild the left pane. Like the support ticket's.
  | { view: "thread"; id: number; slug?: string; post?: number; page?: number; from?: string }
  | { view: "post"; id: number }
  | { view: "new"; category?: string }
  | { view: "search"; q: string; page?: number }
  // `/forum/following` (SPEC 26.6, 26.14): the caller's followed threads
  // (the `view=following` list, unread first) and followed categories,
  // paged like the other forum lists (`?page=`).
  | { view: "following"; page?: number }
  // `/forum/settings` (SPEC 26.6): the caller's discussion mail settings,
  // the category mail choice among them.
  | { view: "settings" }
  // `/forum/admin`, the category tree of SPEC 26.12 "Forum admin";
  // admins only, the page shows "Not found" to everyone else.
  | { view: "admin" }
  // `/forum/mod` (SPEC 26.7, "Moderation built now"): the review queue
  // (`/forum/mod` and `/forum/mod/review`) and the reports
  // (`/forum/mod/reports`, `?page=`). Moderators and admins only.
  | { view: "mod"; tab: "review" | "reports"; page?: number };

// The support pages (SPEC 26.5, 26.10); they need a sign-in. `query` is
// the list's filter query string as typed (status, assignee, opener).
export type SupportView =
  | { view: "list"; query: string }
  | { view: "new" }
  | { view: "ticket"; id: number; from?: string };

export type Place =
  | { name: "site"; page: SitePage }
  // An article of the old site at its old address (SPEC 15.1).
  | { name: "site"; page: "old"; slug: OldSlug }
  | { name: "forum"; at: ForumView }
  | { name: "support"; at: SupportView }
  | { name: "sign-in" }
  // SPEC §33.3: the app sign-in page keeps the app's query (redirect,
  // state, code_challenge) in its place, so a forced password change and a
  // sign-in return land back on the full address.
  | { name: "app-sign-in"; query?: string }
  | { name: "register" }
  | { name: "verify-email" }
  | { name: "verify-target" }
  | { name: "reset" }
  | { name: "reset-confirm" }
  | { name: "password" }
  | { name: "account"; tab: AccountTab }
  | { name: "admin"; section: AdminSection; user?: string; q?: string }
  | { name: "vehicles" }
  // `summary` is the selected module summary of the Summaries tab (SPEC
  // §26.13): the address reads `/vehicles/{id}?tab=summaries&summary={sid}`.
  | { name: "vehicle"; id: string; tab: Tab; summary?: string };

// A decoded path part; a malformed escape stays as it is encoded.
function decodePart(part: string): string
  {
  try
    {
    return decodeURIComponent(part);
    }
  catch
    {
    return part;
    }
  }

// The query on an admin path carries the search text (`?q=`, rule 11).
function queryOf(path: string): string
  {
  const at = path.indexOf("?");
  if (at === -1)
    {
    return "";
    }
  const q = new URLSearchParams(path.slice(at + 1)).get("q");
  return q ?? "";
  }

// The admin place of an /admin path: the section, the selected user and
// the ?q= search.
function adminPlace(path: string, parts: string[]): { name: "admin"; section: AdminSection; user?: string; q?: string }
  {
  const q = queryOf(path);
  const base: { name: "admin"; section: AdminSection; user?: string; q?: string } = { name: "admin", section: "users" };
  if (q !== "")
    {
    base.q = q;
    }
  if (parts[1] === "vehicles")
    {
    return { ...base, section: "vehicles" };
    }
  if (parts[1] === "server")
    {
    return { ...base, section: "server" };
    }
  // SPEC §33.12: the admin broadcast page.
  if (parts[1] === "broadcast")
    {
    return { ...base, section: "broadcast" };
    }
  if (parts[1] === "users" && parts[2])
    {
    return { ...base, user: decodePart(parts[2]) };
    }
  return base;
  }

// The vehicle tab of a path part. The old tab names survive as aliases so
// bookmarks keep working: `notify` is now `notifications` and `vehicle`
// (the settings tab) is now `settings`.
function tabOf(part: string | undefined): Tab
  {
  if (part === "metrics" || part === "apps" || part === "shell" || part === "history" || part === "access" || part === "summaries")
    {
    return part;
    }
  if (part === "notifications" || part === "notify")
    {
    return "notifications";
    }
  if (part === "settings" || part === "vehicle")
    {
    return "settings";
    }
  return "status";
  }

// A UI path (with query) as the Place the app renders; anything unknown
// falls back to the site home.
export function parsePath(path: string): Place
  {
  const bare = path.split("?")[0] ?? path;
  const parts = bare.split("/").filter((part) => part.length > 0);
  if (parts[0] === "password")
    {
    return { name: "password" };
    }
  if (parts[0] === "account" && parts[1] === "security")
    {
    return { name: "account", tab: "security" };
    }
  if (parts[0] === "account" && parts[1] === "sessions")
    {
    return { name: "account", tab: "sessions" };
    }
  if (parts[0] === "account" && parts[1] === "keys")
    {
    return { name: "account", tab: "keys" };
    }
  if (parts[0] === "account")
    {
    return { name: "account", tab: "profile" };
    }
  if (parts[0] === "admin")
    {
    return adminPlace(path, parts);
    }
  if (parts[0] === "vehicles" && parts[1])
    {
    // The Summaries tab rides in the query (SPEC §26.13: the ticket post
    // links to `/vehicles/{id}?tab=summaries&summary={sid}`); the path
    // form `/vehicles/{id}/summaries` reads the same. A path part wins
    // over any `?tab=` value.
    const q = query(path);
    const tab = parts[2] ? tabOf(parts[2]) : q.get("tab") === "summaries" ? "summaries" : "status";
    const at: { name: "vehicle"; id: string; tab: Tab; summary?: string } = { name: "vehicle", id: decodePart(parts[1]), tab };
    const summary = q.get("summary");
    if (tab === "summaries" && summary !== null && summary !== "")
      {
      at.summary = summary;
      }
    return at;
    }
  if (parts[0] === "vehicles")
    {
    return { name: "vehicles" };
    }
  if (parts[0] === "sign-in")
    {
    return { name: "sign-in" };
    }
  if (parts[0] === "app-sign-in")
    {
    const q = rawQuery(path);
    return q === "" ? { name: "app-sign-in" } : { name: "app-sign-in", query: q };
    }
  if (parts[0] === "register")
    {
    return { name: "register" };
    }
  if (parts[0] === "verify-email")
    {
    return { name: "verify-email" };
    }
  if (parts[0] === "verify-target")
    {
    return { name: "verify-target" };
    }
  if (parts[0] === "reset" && parts[1] === "confirm")
    {
    return { name: "reset-confirm" };
    }
  if (parts[0] === "reset")
    {
    return { name: "reset" };
    }
  if (parts[0] === "forum")
    {
    return { name: "forum", at: forumView(parts.slice(1), path) };
    }
  if (parts[0] === "support")
    {
    return { name: "support", at: supportView(parts.slice(1), path) };
    }
  if (parts.length === 0 || parts[0] === "home")
    {
    return { name: "site", page: "home" };
    }
  const site = (Object.keys(SITE_PATHS) as SitePage[]).find((page) => SITE_PATHS[page] === `/${parts[0]}`);
  if (site && parts.length === 1)
    {
    return { name: "site", page: site };
    }
  const old = parts[0];
  if (old !== undefined && parts.length === 1 && isOldSlug(old))
    {
    return { name: "site", page: "old", slug: old };
    }
  return { name: "site", page: "home" };
  }

// A site page: shown inside the site frame, signed in or not (support
// asks for a sign-in itself).
export function isSitePlace(place: Place): boolean
  {
  return place.name === "site" || place.name === "forum" || place.name === "support";
  }

// The query string of a path as URLSearchParams.
function query(path: string): URLSearchParams
  {
  const at = path.indexOf("?");
  return new URLSearchParams(at === -1 ? "" : path.slice(at + 1));
  }

// The raw query string of a path, without the `?`. The app sign-in query
// is round-tripped as it came (SPEC §33.3): re-encoding it could reorder
// or rewrite the app's parameters.
function rawQuery(path: string): string
  {
  const at = path.indexOf("?");
  return at === -1 ? "" : path.slice(at + 1);
  }

// The part as a positive safe integer, or null.
function positive(part: string | undefined): number | null
  {
  if (!part || !/^[0-9]+$/.test(part))
    {
    return null;
    }
  const value = Number(part);
  return value > 0 && Number.isSafeInteger(value) ? value : null;
  }

// A `?page=` of the forum lists (SPEC 26.12): 1-based, junk falls back
// to the first page. Page 1 stays out of the address.
function pageOf(query: URLSearchParams): number | undefined
  {
  const page = positive(query.get("page") ?? undefined);
  return page !== null && page > 1 ? page : undefined;
  }

const FORUM_TABS: readonly ForumTab[] = ["latest", "new", "unread", "unanswered"];

// `?view=` of `/forum` is the index's tab (Categories is the bare
// address); anything else is the Categories index.
function indexTab(query: URLSearchParams): ForumTab
  {
  const tab = query.get("view");
  return FORUM_TABS.includes(tab as ForumTab) ? (tab as ForumTab) : "categories";
  }

const THREAD_TABS: readonly ThreadTab[] = ["latest", "new", "unread", "unanswered"];

// The `?view=` tab of the thread lists, latest as the default.
function threadTab(query: URLSearchParams): ThreadTab
  {
  const tab = query.get("view");
  return THREAD_TABS.includes(tab as ThreadTab) ? (tab as ThreadTab) : "latest";
  }

// The forum view of a /forum path (SPEC 26.3, 26.7, 26.10, 26.12).
function forumView(parts: string[], path: string): ForumView
  {
  if (parts[0] === "admin")
    {
    return { view: "admin" };
    }
  // `/forum/mod` is the review queue, `/forum/mod/reports` the reports
  // (SPEC 26.7, "Moderation built now"). The page is in the address like
  // every forum list.
  if (parts[0] === "mod")
    {
    const tab = parts[1] === "reports" ? "reports" : "review";
    return { view: "mod", tab, page: pageOf(query(path)) };
    }
  const q = query(path);
  if (parts[0] === "c" && parts[1])
    {
    return { view: "category", slug: decodePart(parts[1]), tab: threadTab(q), page: pageOf(q) };
    }
  const id = positive(parts[1]);
  if (parts[0] === "t" && id !== null)
    {
    const view: ForumView = { view: "thread", id };
    if (parts[2])
      {
      view.slug = decodePart(parts[2]);
      }
    const from = q.get("from");
    if (from)
      {
      view.from = from;
      }
    const post = positive(q.get("post") ?? undefined);
    if (post !== null)
      {
      view.post = post;
      }
    else
      {
      const page = pageOf(q);
      if (page !== undefined)
        {
        view.page = page;
        }
      }
    return view;
    }
  if (parts[0] === "p" && id !== null)
    {
    return { view: "post", id };
    }
  if (parts[0] === "new")
    {
    const category = q.get("c") ?? q.get("category");
    return category ? { view: "new", category } : { view: "new" };
    }
  if (parts[0] === "search")
    {
    return { view: "search", q: q.get("q") ?? "", page: pageOf(q) };
    }
  if (parts[0] === "following")
    {
    return { view: "following", page: pageOf(q) };
    }
  if (parts[0] === "settings")
    {
    return { view: "settings" };
    }
  return { view: "index", tab: indexTab(q), page: pageOf(q) };
  }

// The support view of a /support path (SPEC 26.5, 26.10).
function supportView(parts: string[], path: string): SupportView
  {
  const id = positive(parts[1]);
  if (parts[0] === "t" && id !== null)
    {
    const from = query(path).get("from");
    return from ? { view: "ticket", id, from } : { view: "ticket", id };
    }
  if (parts[0] === "new")
    {
    return { view: "new" };
    }
  const at = path.indexOf("?");
  return { view: "list", query: at === -1 ? "" : path.slice(at + 1) };
  }

// A forum view as its address (the inverse of forumView).
function forumPath(at: ForumView): string
  {
  if (at.view === "admin")
    {
    return "/forum/admin";
    }
  if (at.view === "mod")
    {
    if (at.tab === "reports")
      {
      const tail = at.page !== undefined && at.page > 1 ? `?page=${at.page}` : "";
      return `/forum/mod/reports${tail}`;
      }
    // Review: `/forum/mod/review` (SPEC 26.7); the bare `/forum/mod`
    // parses to the same tab but is never generated.
    return "/forum/mod/review";
    }
  if (at.view === "category")
    {
    const params = new URLSearchParams();
    if (at.tab !== "latest")
      {
      params.set("view", at.tab);
      }
    if (at.page !== undefined && at.page > 1)
      {
      params.set("page", String(at.page));
      }
    const tail = params.toString();
    return `/forum/c/${encodeURIComponent(at.slug)}${tail ? `?${tail}` : ""}`;
    }
  if (at.view === "thread")
    {
    const params = new URLSearchParams();
    if (at.post !== undefined)
      {
      params.set("post", String(at.post));
      }
    else if (at.page !== undefined && at.page > 1)
      {
      params.set("page", String(at.page));
      }
    if (at.from !== undefined && at.from !== "")
      {
      params.set("from", at.from);
      }
    const tail = params.toString();
    return `/forum/t/${at.id}${at.slug ? `/${encodeURIComponent(at.slug)}` : ""}${tail ? `?${tail}` : ""}`;
    }
  if (at.view === "post")
    {
    return `/forum/p/${at.id}`;
    }
  if (at.view === "new")
    {
    return at.category ? `/forum/new?c=${encodeURIComponent(at.category)}` : "/forum/new";
    }
  if (at.view === "search")
    {
    const params = new URLSearchParams({ q: at.q });
    if (at.page !== undefined && at.page > 1)
      {
      params.set("page", String(at.page));
      }
    return `/forum/search?${params.toString()}`;
    }
  if (at.view === "following")
    {
    return at.page !== undefined && at.page > 1 ? `/forum/following?page=${at.page}` : "/forum/following";
    }
  if (at.view === "settings")
    {
    return "/forum/settings";
    }
  if (at.tab === "categories")
    {
    return "/forum";
    }
  const params = new URLSearchParams({ view: at.tab });
  if (at.page !== undefined && at.page > 1)
    {
    params.set("page", String(at.page));
    }
  return `/forum?${params.toString()}`;
  }

// A support view as its address (the inverse of supportView).
function supportPath(at: SupportView): string
  {
  if (at.view === "ticket")
    {
    return `/support/t/${at.id}${at.from ? `?from=${encodeURIComponent(at.from)}` : ""}`;
    }
  if (at.view === "new")
    {
    return "/support/new";
    }
  return at.query ? `/support?${at.query}` : "/support";
  }

// Whether a place is reachable without a session.
export function isPublicPlace(name: Place["name"]): boolean
  {
  return name === "sign-in" || name === "app-sign-in" || name === "register" || name === "verify-email" || name === "verify-target" || name === "reset" || name === "reset-confirm";
  }

// Where a sign-in lands: the forced password change first, the deep link
// when it is an app place, the vehicle list otherwise.
export function placeAfterSignIn(asked: Place, mustChange: boolean): Place
  {
  // SPEC §33.3: the app sign-in address stays through the forced password
  // change; the shell shows the password card in front of it.
  if (asked.name === "app-sign-in")
    {
    return asked;
    }
  if (mustChange)
    {
    return { name: "password" };
    }
  if (asked.name === "password" || isPublicPlace(asked.name) || asked.name === "site")
    {
    return { name: "vehicles" };
    }
  return asked;
  }

// The onClick handler of an in-app link: plain left clicks route through
// `go`; modified clicks and the middle button keep the browser default.
export function navClick(go: ((place: Place) => void) | undefined, place: Place)
  {
  if (!go)
    {
    return undefined;
    }
  return (event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; button: number; preventDefault: () => void }) =>
    {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0)
      {
      return;
      }
    event.preventDefault();
    go(place);
    };
  }

export function href(place: Place): string
  {
  // The path under the UI base (lib/base.ts): "/app/account" when the
  // server serves the UI at ui_path "/app/", "/account" at the root.
  return appUrl(placePath(place));
  }

// A place as its UI path (the inverse of parsePath, before the base is applied).
function placePath(place: Place): string
  {
  if (place.name === "site")
    {
    return place.page === "old" ? `/${place.slug}` : SITE_PATHS[place.page];
    }
  if (place.name === "forum")
    {
    return forumPath(place.at);
    }
  if (place.name === "support")
    {
    return supportPath(place.at);
    }
  if (place.name === "sign-in")
    {
    return "/sign-in";
    }
  if (place.name === "app-sign-in")
    {
    return place.query ? `/app-sign-in?${place.query}` : "/app-sign-in";
    }
  if (place.name === "register")
    {
    return "/register";
    }
  if (place.name === "verify-email")
    {
    return "/verify-email";
    }
  if (place.name === "verify-target")
    {
    return "/verify-target";
    }
  if (place.name === "reset")
    {
    return "/reset";
    }
  if (place.name === "reset-confirm")
    {
    return "/reset/confirm";
    }
  if (place.name === "password")
    {
    return "/password";
    }
  if (place.name === "account")
    {
    if (place.tab === "security")
      {
      return "/account/security";
      }
    if (place.tab === "sessions")
      {
      return "/account/sessions";
      }
    if (place.tab === "keys")
      {
      return "/account/keys";
      }
    return "/account";
    }
  if (place.name === "admin")
    {
    let path = "/admin/users";
    if (place.section === "vehicles")
      {
      path = "/admin/vehicles";
      }
    else if (place.section === "server")
      {
      path = "/admin/server";
      }
    else if (place.section === "broadcast")
      {
      path = "/admin/broadcast";
      }
    else if (place.user)
      {
      path += `/${encodeURIComponent(place.user)}`;
      }
    return place.q ? `${path}?q=${encodeURIComponent(place.q)}` : path;
    }
  if (place.name === "vehicles")
    {
    return "/vehicles";
    }
  if (place.tab === "summaries")
    {
    // The Summaries tab's address is the query form the ticket posts link
    // to (SPEC §26.13); the selected summary rides beside it.
    const params = new URLSearchParams({ tab: "summaries" });
    if (place.summary)
      {
      params.set("summary", place.summary);
      }
    return `/vehicles/${encodeURIComponent(place.id)}?${params.toString()}`;
    }
  if (place.tab === "status")
    {
    return `/vehicles/${encodeURIComponent(place.id)}`;
    }
  return `/vehicles/${encodeURIComponent(place.id)}/${place.tab}`;
  }

// The current place and its movers: `go` pushes history, `replace`
// rewrites it; both re-parse on popstate.
export function usePlace(): [Place, (place: Place) => void, (place: Place) => void]
  {
  const [place, setPlace] = useState<Place>(() => parsePath(uiPathOf(location.pathname) + location.search));
  useEffect(() =>
    {
    const onPop = () => setPlace(parsePath(uiPathOf(location.pathname) + location.search));
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
    }, []);
  const go = useCallback((next: Place) =>
    {
    const path = href(next);
    if (path !== location.pathname + location.search)
      {
      history.pushState(null, "", path);
      }
    setPlace(next);
    }, []);
  // The address replaced, not pushed (S2, round x11): the root, `/home`
  // and the unknown paths a build does not carry leave no history entry
  // behind.
  const replace = useCallback((next: Place) =>
    {
    const path = href(next);
    if (path !== location.pathname + location.search)
      {
      history.replaceState(null, "", path);
      }
    setPlace(next);
    }, []);
  return [place, go, replace];
  }
