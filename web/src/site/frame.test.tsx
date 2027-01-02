// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { parsePath } from "../router";
import { featureFallback, Session } from "../session";
import { Shell } from "../shell";
import { ApiError } from "../rpc";

// Owner, 2026-12-19: one site frame for www.openvehicles.com. Signed out the
// top bar has the public pages and Sign in; signed in it adds Support and
// My OVMS and swaps Sign in for the user's name and Sign out. The landing
// pages and the forum are shown to everyone. Round x11: the items of a
// feature that is not built stay out of the bar, "Following" is the last
// tab of the forum index, and the root and the unknown paths follow S2.

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    browserSocket: () =>
      ({
      send()
        {
        },
      close()
        {
        },
      readyState: 0,
      onopen: null,
      onmessage: null,
      onclose: null,
      }),
    };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  window.history.pushState(null, "", "/");
  });

// The site pages are lazy chunks (`Home` and `AboutUs`, site/pages.tsx).
// The first import can outlast a query's poll window when the suite runs
// beside the cargo gates, so the modules are loaded here — before any
// test's assertion window — and the tests observe the pages, not the
// module load (the w4 house pattern).
beforeAll(async () =>
  {
  await import("./pages/home");
  await import("./pages/aboutus");
  });

// `rest` for a signed-out visitor, the server built with `features`
// (api.get → features, SPEC §8.4).
function signedOut(features: string[] = ["site", "forum", "support"])
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/me")
      {
      return Promise.reject(new ApiError({ title: "Unauthorized", status: 401, detail: "", code: "unauthorized" }));
      }
    if (path === "/api/v2")
      {
      return Promise.resolve({ auth: {}, features });
      }
    return Promise.resolve({});
    });
  }

// `rest` for a signed-in visitor: `me` answers as alice, `api.get` gives
// `features`, list paths answer empty pages.
function signedIn(features: string[] = ["site", "forum", "support"])
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/me")
      {
      return Promise.resolve({ username: "alice", admin: false, must_change_password: false });
      }
    if (path === "/api/v2")
      {
      return Promise.resolve({ auth: {}, features });
      }
    return Promise.resolve({ items: [], next_cursor: null });
    });
  }

// `signedIn` with the count operation answered: threads, categories.
function signedInCount(threads: number, categories: number)
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/me")
      {
      return Promise.resolve({ username: "alice", admin: false, must_change_password: false });
      }
    if (path === "/api/v2")
      {
      return Promise.resolve({ auth: {}, features: ["site", "forum", "support"] });
      }
    if (path === "/api/v2/forum/following/count")
      {
      return Promise.resolve({ threads, categories });
      }
    return Promise.resolve({ items: [], next_cursor: null });
    });
  }

// The visible labels of the Main navigation's links, in bar order.
function labels(): string[]
  {
  const nav = screen.getAllByRole("navigation", { name: "Main" })[0];
  return within(nav).queryAllByRole("link").map((link) => link.textContent?.trim() ?? "");
  }

it("site paths parse to site pages and unknown paths to home", () =>
  {
  expect(parsePath("/")).toEqual({ name: "site", page: "home" });
  expect(parsePath("/home")).toEqual({ name: "site", page: "home" });
  expect(parsePath("/aboutus")).toEqual({ name: "site", page: "aboutus" });
  expect(parsePath("/privacypolicy")).toEqual({ name: "site", page: "privacypolicy" });
  expect(parsePath("/certificates")).toEqual({ name: "site", page: "certificates" });
  expect(parsePath("/32018")).toEqual({ name: "site", page: "old", slug: "32018" });
  // Not an address of the old site, though every object has the name.
  expect(parsePath("/constructor")).toEqual({ name: "site", page: "home" });
  expect(parsePath("/forum")).toEqual({ name: "forum", at: { view: "index", tab: "categories" } });
  expect(parsePath("/forum?view=latest")).toEqual({ name: "forum", at: { view: "index", tab: "latest" } });
  expect(parsePath("/forum/c/general")).toEqual({ name: "forum", at: { view: "category", slug: "general", tab: "latest" } });
  expect(parsePath("/forum/c/general?view=unread&page=2")).toEqual({ name: "forum", at: { view: "category", slug: "general", tab: "unread", page: 2 } });
  expect(parsePath("/forum/t/12/charging-stops?post=40")).toEqual({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops", post: 40 } });
  expect(parsePath("/forum/t/12?page=3")).toEqual({ name: "forum", at: { view: "thread", id: 12, page: 3 } });
  expect(parsePath("/forum/p/40")).toEqual({ name: "forum", at: { view: "post", id: 40 } });
  expect(parsePath("/forum/new?c=charging")).toEqual({ name: "forum", at: { view: "new", category: "charging" } });
  expect(parsePath("/forum/search?q=soc")).toEqual({ name: "forum", at: { view: "search", q: "soc" } });
  expect(parsePath("/forum/search?q=soc&page=2")).toEqual({ name: "forum", at: { view: "search", q: "soc", page: 2 } });
  expect(parsePath("/support")).toEqual({ name: "support", at: { view: "list", query: "" } });
  expect(parsePath("/support?status=open&assignee=none")).toEqual({ name: "support", at: { view: "list", query: "status=open&assignee=none" } });
  expect(parsePath("/support/new")).toEqual({ name: "support", at: { view: "new" } });
  expect(parsePath("/support/t/7?from=status%3Dopen")).toEqual({ name: "support", at: { view: "ticket", id: 7, from: "status=open" } });
  expect(parsePath("/no-such-page")).toEqual({ name: "site", page: "home" });
  expect(parsePath("/vehicles")).toEqual({ name: "vehicles" });
  });

it("signed out: public items and Sign in, no Support or My OVMS", async () =>
  {
  signedOut();
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  // Round ui7, item 6, amended 2026-12-20: About Us, Users, Developers,
  // Buy, then the community entries — Documentation and Service Status
  // are in the footer now, not the header.
  expect(labels()).toEqual(["About Us", "Users", "Developers", "Buy", "Forums"]);
  expect(screen.queryByRole("button", { name: "Sign out" })).toBeNull();
  });

it("signed in: Support and My OVMS added, name and Sign out instead of Sign in", async () =>
  {
  signedIn();
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("button", { name: "Sign out" })).toBeTruthy();
  // Round x11 (S3): "Following" left the top bar for the forum's tab bar.
  expect(labels()).toEqual(["About Us", "Users", "Developers", "Buy", "Forums", "Support", "My OVMS"]);
  // Round ui7, item 7: the name is the small muted line directly above
  // "Sign out" in one stacked account item, at the right end of the bar.
  const name = screen.getByText("alice", { selector: "[data-signed-in]" });
  const item = name.closest("[data-account]") as HTMLElement;
  expect(item).toBeTruthy();
  // Centred above Sign out (owner, 2026-12-19).
  expect(item.className).toContain("items-center");
  expect(name.className).toContain("text-center");
  const signOut = within(item).getByRole("button", { name: "Sign out" });
  expect(signOut).toBeTruthy();
  expect(name.compareDocumentPosition(signOut) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(screen.queryByRole("link", { name: "Sign in" })).toBeNull();
  });

// ── Round x11 (S1, S2): the nav follows `api.get` `features` ─────────

// The items of a feature that is not built stay out of the bar (SPEC
// §15.1, §26.1). Signed out, with nothing built, only the theme toggle
// and Sign in remain.
it("nav with no features built shows none of the feature items", async () =>
  {
  signedOut([]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  expect(labels()).toEqual([]);
  });

it("nav with forum and support built: Forums, no landing pages", async () =>
  {
  signedOut(["forum", "support"]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  expect(labels()).toEqual(["Forums"]);
  });

it("nav with everything built shows all the public items", async () =>
  {
  signedOut(["site", "forum", "support"]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  expect(labels()).toEqual(["About Us", "Users", "Developers", "Buy", "Forums"]);
  });

// S2 (round x11): the root, `/home` and the unknown paths show the home
// page with `site` built; the address stays.
it("root shows the home page with site built", async () =>
  {
  signedOut(["site", "forum", "support"]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  expect(location.pathname).toBe("/");
  const heading = await screen.findByRole("heading", { level: 1 });
  expect(heading.textContent).toBe("Open Source Electric Vehicle Telemetry");
  });

// Without `site` the root goes to the forum index, and the address is
// replaced, not pushed.
it("root redirects to the forum index without site", async () =>
  {
  signedOut(["forum", "support"]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  await screen.findByText("Forums", { selector: "h1" });
  expect(location.pathname).toBe("/forum");
  });

// With neither `site` nor `forum` the root goes to My OVMS; a visitor who
// is not signed in gets its sign-in page.
it("root redirects to My OVMS without site and forum", async () =>
  {
  signedOut([]);
  render(<Session><Shell /></Session>);
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  expect(location.pathname).toBe("/vehicles");
  });

// The landing paths without `site` are unknown paths: the same S2
// fallback.
it("a landing path without site redirects like an unknown path", async () =>
  {
  signedOut(["forum", "support"]);
  window.history.pushState(null, "", "/aboutus");
  render(<Session><Shell /></Session>);
  expect(await screen.findByRole("link", { name: "Sign in" })).toBeTruthy();
  await screen.findByText("Forums", { selector: "h1" });
  expect(location.pathname).toBe("/forum");
  });

it("support asks a signed-out visitor to sign in, on a clean page with Cancel", async () =>
  {
  signedOut();
  window.history.pushState(null, "", "/support");
  render(<Session><Shell /></Session>);
  expect(await screen.findByLabelText("Username")).toBeTruthy();
  expect(screen.queryByRole("navigation", { name: "Main" })).toBeNull();
  expect(document.querySelector("[data-footer]")).toBeNull();
  // Cancel returns to the website.
  fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
  expect((await screen.findAllByRole("navigation", { name: "Main" })).length).toBeGreaterThan(0);
  expect(screen.queryByLabelText("Username")).toBeNull();
  });

// ── Round w5 (2026-12-20): footer, header nav, Following count ───────

// Owner, 2026-12-20: the copyright's end year is the current year, so it
// rolls over on 1 January without a release.
it("footer copyright year rolls over on 1 January", async () =>
  {
  vi.useFakeTimers({ toFake: ["Date"] });
  try
    {
    vi.setSystemTime(new Date(2027, 0, 1, 0, 0, 5));
    signedOut();
    render(<Session><Shell /></Session>);
    await screen.findByRole("link", { name: "Sign in" });
    const row = document.querySelector("[data-footer]") as HTMLElement;
    expect(row.textContent).toContain("Copyright (c) 2011-2027 Open Vehicles Ltd");
    expect(row.textContent).not.toContain("Limited");
    }
  finally
    {
    vi.useRealTimers();
    }
  });

// Owner, 2026-12-20: one row — the copyright on the left, the links on the
// right; the old prose lines are gone. The privacy policy is a page of this
// site, so it needs a `site` build.
it("footer is one row with copyright and links", async () =>
  {
  signedOut();
  render(<Session><Shell /></Session>);
  await screen.findByRole("link", { name: "Sign in" });
  const row = document.querySelector("[data-footer]") as HTMLElement;
  expect(row).toBeTruthy();
  // One row on wide screens.
  expect(row.className).toContain("sm:flex-row");
  expect(row.className).toContain("sm:justify-between");
  expect(row.textContent).toContain(`Copyright (c) 2011-${new Date().getFullYear()} Open Vehicles Ltd`);
  const links = [...row.querySelectorAll("a")].map((link) => [link.textContent, link.getAttribute("href")]);
  expect(links).toEqual(
    [
    ["GitHub", "https://github.com/openvehicles"],
    ["Developers Mailing List", "http://lists.openvehicles.com/mailman/listinfo/ovmsdev"],
    ["Documentation", "https://docs.openvehicles.com/"],
    ["Service Status", "https://status.openvehicles.com/"],
    ["Privacy Policy", "/privacypolicy"],
    ]);
  // The owner's request drops the two prose lines.
  expect(row.textContent).not.toContain("Open source electric vehicle remote monitoring");
  expect(row.textContent).not.toContain("Source code and hardware design");
  });

it("header has no documentation or service status", async () =>
  {
  signedIn();
  render(<Session><Shell /></Session>);
  await screen.findByRole("button", { name: "Sign out" });
  const nav = screen.getAllByRole("navigation", { name: "Main" })[0] as HTMLElement;
  expect(within(nav).queryByRole("link", { name: "Documentation" })).toBeNull();
  expect(within(nav).queryByRole("link", { name: "Service Status" })).toBeNull();
  // They still live in the footer.
  expect(document.querySelector("[data-footer]")).not.toBeNull();
  });

// The count of SPEC 26.6, 26.14: the sum of the two numbers of
// `forum.following.count`, shown beside the Following tab (S3, round
// x11) — the badge the top bar carried until it moved there. The tab bar
// renders on the forum pages; at `/forum` signed in it is the index's.
it("following count from count op beside the tab", async () =>
  {
  signedInCount(3, 2);
  window.history.pushState(null, "", "/forum");
  render(<Session><Shell /></Session>);
  await screen.findByText("Forums", { selector: "h1" });
  const badge = await screen.findByText("5", { selector: "[data-following-count]" });
  expect(badge.getAttribute("aria-label")).toContain("followed threads and categories");
  const tab = document.querySelector('[data-forum-tab="following"]') as HTMLElement;
  expect(tab).toBeTruthy();
  // The badge is the tab's own: it sits after the tab in the bar.
  expect(tab.compareDocumentPosition(badge) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

// Above 99 the count reads "99+" (SPEC 26.6).
it("following count 99 plus on the tab", async () =>
  {
  signedInCount(60, 55);
  window.history.pushState(null, "", "/forum");
  render(<Session><Shell /></Session>);
  await screen.findByText("Forums", { selector: "h1" });
  expect(await screen.findByText("99+", { selector: "[data-following-count]" })).toBeTruthy();
  });

// Signed out there is no badge — and no Following tab at all — and the
// count operation is never called.
it("following count signed out stays away", async () =>
  {
  signedOut();
  window.history.pushState(null, "", "/forum");
  render(<Session><Shell /></Session>);
  await screen.findByText("Forums", { selector: "h1" });
  expect(document.querySelector("[data-following-count]")).toBeNull();
  expect(document.querySelector('[data-forum-tab="following"]')).toBeNull();
  expect(rest.mock.calls.some((call) => call[1] === "/api/v2/forum/following/count")).toBe(false);
  });

// ── Round x11 (S3): the Following tab ────────────────────────────────

// The Following tab is the last tab of the index bar, after Unread, and
// it is active on `/forum/following`, where the same bar lets the reader
// switch back.
it("following tab is last, after unread, and active on the following page", async () =>
  {
  signedIn();
  window.history.pushState(null, "", "/forum");
  const { container } = render(<Session><Shell /></Session>);
  await screen.findByText("Forums", { selector: "h1" });
  const bar = await screen.findByRole("group", { name: "Thread views" });
  const tabs = [...bar.querySelectorAll("[data-forum-tab]")].map((tab) => tab.getAttribute("data-forum-tab"));
  expect(tabs).toEqual(["categories", "latest", "new", "unread", "unanswered", "following"]);
  const following = bar.querySelector('[data-forum-tab="following"]') as HTMLElement;
  expect(following.getAttribute("aria-pressed")).toBe("false");
  expect(following.getAttribute("href")).toBe("/forum/following");
  // The same bar on the Following page, the tab active.
  (following as HTMLAnchorElement).click();
  await screen.findByText("Following", { selector: "h1" });
  const barThere = container.querySelector('[role="group"][aria-label="Thread views"]') as HTMLElement;
  const active = barThere.querySelector('[data-forum-tab="following"]') as HTMLElement;
  expect(active).toBeTruthy();
  expect(active.getAttribute("aria-pressed")).toBe("true");
  expect(location.pathname).toBe("/forum/following");
  });

// SPEC §15.1, §26.1 (orchestrator, round x11 merge): a place of a feature
// the build does not carry is an unknown path and follows S2.
it("featureFallback treats a forum or support place without its feature as an unknown path", () =>
  {
  const forum = { name: "forum", at: { view: "index", tab: "categories" } } as const;
  const support = parsePath("/support");
  expect(featureFallback(forum, ["site", "forum", "support"])).toBeNull();
  expect(featureFallback(forum, ["site"])).toEqual({ name: "site", page: "home" });
  expect(featureFallback(forum, [])).toEqual({ name: "vehicles" });
  expect(featureFallback(support, ["forum"])).toEqual(forum);
  expect(featureFallback(support, ["support"])).toBeNull();
  expect(featureFallback(parsePath("/aboutus"), ["forum", "support"])).toEqual(forum);
  expect(featureFallback(parsePath("/"), ["site"])).toBeNull();
  expect(featureFallback({ name: "vehicles" }, [])).toBeNull();
  });
