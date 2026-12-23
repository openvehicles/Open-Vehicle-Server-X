// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { useState } from "react";
import type { ForumView, Place } from "../../router";
import { href, parsePath } from "../../router";
import { Forum } from "./index";

// Round w2 (stage 6, SPEC §26.6, §26.14): the Following page, the
// category follow toggle with its `seen` call, the index new-thread
// badges and the forum settings page. `rest` is mocked; every call goes
// through it the way the pages make it.

const rest = vi.hoisted(() => vi.fn());

vi.mock("../../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../../rpc")>("../../rpc");
  return {
    ...actual,
    rest,
    };
  });

afterEach(() =>
  {
  cleanup();
  rest.mockReset();
  window.history.pushState(null, "", "/");
  });

// A tiny parent that owns the forum place, so `go` navigates in the test
// the way the site frame does.
function Harness({ initial, signedIn, admin, onNavigate }: {
  initial: ForumView;
  signedIn: boolean;
  admin?: boolean;
  onNavigate?: (place: Place) => void;
  })
  {
  const [at, setAt] = useState<ForumView>(initial);
  const go = (place: Place) =>
    {
    onNavigate?.(place);
    if (place.name === "forum")
      {
      setAt(place.at);
      }
    };
  return <Forum at={at} signedIn={signedIn} admin={admin} go={go} />;
  }

// Render the Forum at a forum place, signed in or out, with the moderator flag.
function renderForum(at: ForumView, signedIn: boolean, onNavigate?: (place: Place) => void, admin = false)
  {
  return render(<Harness initial={at} signedIn={signedIn} admin={admin} onNavigate={onNavigate} />);
  }

// A row of the `view=following` list (SPEC §26.14): `unread` and, in this
// view only, `first_unread_post_id`.
function threadRow(overrides: Record<string, unknown> = {})
  {
  return {
    id: 12,
    slug: "charging-stops-at-80",
    title: "Charging stops at 80 percent",
    category: { id: 3, slug: "charging", title: "Charging" },
    author_name: "Wei Zhang",
    author: "wei",
    created_at: "2026-12-18T08:30:00Z",
    last_post_at: "2026-12-18T09:10:00Z",
    post_count: 2,
    pinned: false,
    locked: false,
    hidden: false,
    unread: null,
    following: true,
    first_unread_post_id: null,
    ...overrides,
    };
  }

// A wire-shaped category row with overridable fields.
function categoryRow(overrides: Record<string, unknown> = {})
  {
  return {
    id: 3,
    parent_id: null,
    slug: "charging",
    title: "Charging",
    description: "Plug types, speeds and SOC.",
    description_html: "<p>Plug types, speeds and SOC.</p>",
    position: 0,
    read_only: false,
    thread_count: 3,
    post_count: 9,
    latest: null,
    following: null,
    ...overrides,
    };
  }

// The GETs the Following page and the settings page make: the
// `view=following` list (and its page 2), the categories, the settings.
function mockFollowing(threads: { items?: unknown; page?: number; total?: number }, categories: unknown[])
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads?view=following")
      {
      return Promise.resolve({ page: 1, page_size: 50, ...threads });
      }
    if (path === "/api/v2/forum/threads?view=following&page=2")
      {
      return Promise.resolve({ items: [], page: 2, page_size: 50, total: threads.total ?? 0 });
      }
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: categories });
      }
    if (path === "/api/v2/forum/settings")
      {
      return Promise.resolve({ forum_mail: true, queue_mail: null, category_mail: "immediate" });
      }
    return Promise.resolve({});
    });
  }

// ── Routes ───────────────────────────────────────────────────────────

it("following and settings routes parse and serialize", () =>
  {
  expect(parsePath("/forum/following")).toEqual({ name: "forum", at: { view: "following", page: undefined } });
  expect(parsePath("/forum/following?page=2")).toEqual({ name: "forum", at: { view: "following", page: 2 } });
  expect(parsePath("/forum/settings")).toEqual({ name: "forum", at: { view: "settings" } });
  expect(href({ name: "forum", at: { view: "following" } })).toBe("/forum/following");
  expect(href({ name: "forum", at: { view: "following", page: 2 } })).toBe("/forum/following?page=2");
  expect(href({ name: "forum", at: { view: "settings" } })).toBe("/forum/settings");
  });

// ── /forum/following ─────────────────────────────────────────────────

// The server orders the `following` view: followed threads with unread
// posts first, then the rest. The page keeps that order as served.
it("following page lists unread first as served", async () =>
  {
  mockFollowing(
    {
    items:
      [
      threadRow({ id: 20, slug: "batterie-reparer", title: "Réparer la batterie du permiteur", unread: 4, first_unread_post_id: 205, last_post_at: "2026-12-19T18:00:00Z" }),
      threadRow({ id: 12, title: "Charging stops at 80 percent", unread: null, last_post_at: "2026-12-18T09:10:00Z" }),
      ],
    total: 2,
    },
    [categoryRow()]);
  const { container } = renderForum({ view: "following" }, true);
  await screen.findByText("Réparer la batterie du permiteur");
  const rows = container.querySelectorAll("[data-thread-row]");
  expect(rows.length).toBe(2);
  expect(rows[0]!.textContent).toContain("Réparer la batterie du permiteur");
  expect(rows[1]!.textContent).toContain("Charging stops at 80 percent");
  // The unread badge rides on the row the server marked unread.
  expect(within(rows[0] as HTMLElement).getByText("4 new")).toBeTruthy();
  expect(within(rows[1] as HTMLElement).queryByText(/new$/)).toBeNull();
  });

// Each row links to the first unread post (SPEC §26.14), so the reader
// lands on what is new; a read row links to the thread itself.
it("following page links first unread post", async () =>
  {
  mockFollowing(
    {
    items:
      [
      threadRow({ id: 20, slug: "batterie-reparer", title: "Réparer la batterie du permiteur", unread: 4, first_unread_post_id: 205 }),
      threadRow({ id: 12, title: "Charging stops at 80 percent", unread: null, first_unread_post_id: null }),
      ],
    total: 2,
    },
    [categoryRow()]);
  renderForum({ view: "following" }, true);
  const unread = await screen.findByRole("link", { name: "Réparer la batterie du permiteur" });
  expect(unread.getAttribute("href")).toBe("/forum/t/20/batterie-reparer?post=205");
  const read = screen.getByRole("link", { name: "Charging stops at 80 percent" });
  expect(read.getAttribute("href")).toBe("/forum/t/12/charging-stops-at-80");
  });

// The search box over the loaded rows: case-insensitive, title and
// category, with the "N of M shown" line.
it("following page search filters the loaded rows", async () =>
  {
  mockFollowing(
    {
    items:
      [
      threadRow({ id: 20, slug: "batterie-reparer", title: "Réparer la batterie du permiteur", category: { id: 5, slug: "citroen-ami", title: "Citroën Ami" }, unread: 2, first_unread_post_id: 205 }),
      threadRow({ id: 12, title: "Charging stops at 80 percent" }),
      ],
    total: 2,
    },
    [categoryRow()]);
  renderForum({ view: "following" }, true);
  await screen.findByText("Réparer la batterie du permiteur");
  // Case-insensitive over the loaded rows (title here).
  await userEvent.type(screen.getByRole("searchbox", { name: "Search your followed threads" }), "CHARGING");
  await waitFor(() => expect(screen.getByText("1 of 2 shown")).toBeTruthy());
  expect(screen.queryByText("Réparer la batterie du permetteur")).toBeNull();
  expect(screen.getByText("Charging stops at 80 percent")).toBeTruthy();
  });

// The Categories card: every followed category with its new-thread
// count (99 reads "99+") and an Unfollow icon button, no confirm.
it("following categories card unfollow", async () =>
  {
  mockFollowing({ items: [threadRow()], total: 1 },
    [
    categoryRow({ following: true, new_thread_count: 5 }),
    categoryRow({ id: 7, slug: "solar", title: "Solar", following: true, new_thread_count: 99 }),
    categoryRow({ id: 9, slug: "general", title: "General", following: false }),
    ]);
  const { container } = renderForum({ view: "following" }, true);
  await screen.findByText("5", { selector: "[data-new-threads]" });
  expect(screen.getByText("99+", { selector: "[data-new-threads]" })).toBeTruthy();
  // A category the caller does not follow is not in the card.
  expect(container.querySelector('[data-following-category="general"]')).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Unfollow Charging" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("DELETE", "/api/v2/forum/categories/3/follow"));
  await waitFor(() => expect(container.querySelector('[data-following-category="charging"]')).toBeNull());
  // Solar stays.
  expect(container.querySelector('[data-following-category="solar"]')).not.toBeNull();
  });

it("following page signed out shows sign in link", async () =>
  {
  renderForum({ view: "following" }, false);
  const link = await screen.findByRole("link", { name: "Sign in" });
  expect(link.getAttribute("href")).toContain("/sign-in?return_to=");
  expect(link.getAttribute("href")).toContain("forum%2Ffollowing");
  });

// ── Category page: follow toggle and seen ────────────────────────────

// The GETs and POSTs of a category page: the category itself, its
// threads (pages 1 and 2) and the follow and seen endpoints.
function mockCategory(following: boolean | null)
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow({ following, new_thread_count: following === true ? 2 : undefined })] });
      }
    if (path === "/api/v2/forum/threads?category=charging")
      {
      return Promise.resolve({ items: [threadRow({ following: null, first_unread_post_id: null })], page: 1, page_size: 50, total: 51 });
      }
    if (path === "/api/v2/forum/threads?category=charging&page=2")
      {
      return Promise.resolve({ items: [threadRow({ id: 30, slug: "second-page", title: "Second page thread", following: null, first_unread_post_id: null })], page: 2, page_size: 50, total: 51 });
      }
    if (method === "POST" && path === "/api/v2/forum/categories/3/follow")
      {
      return Promise.resolve(null);
      }
    if (method === "DELETE" && path === "/api/v2/forum/categories/3/follow")
      {
      return Promise.resolve(null);
      }
    if (method === "POST" && path === "/api/v2/forum/categories/3/seen")
      {
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  }

it("category follow toggle", async () =>
  {
  mockCategory(false);
  renderForum({ view: "category", slug: "charging", tab: "latest" }, true);
  const button = await screen.findByRole("button", { name: "Follow" });
  expect(button.hasAttribute("data-category-follow")).toBe(true);
  await userEvent.click(button);
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/categories/3/follow"));
  // The toggle reads the new state.
  await screen.findByRole("button", { name: "Following" });
  await userEvent.click(screen.getByRole("button", { name: "Following" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("DELETE", "/api/v2/forum/categories/3/follow"));
  await screen.findByRole("button", { name: "Follow" });
  });

// The read-mark rule of §26.6 for categories: `forum.category.seen`
// fires once, after the first page of a followed category has loaded —
// not again on a page change or a rerender.
it("category seen called once when following", async () =>
  {
  mockCategory(true);
  const navigated: Place[] = [];
  renderForum({ view: "category", slug: "charging", tab: "latest" }, true, (place) => navigated.push(place));
  await screen.findByText("Charging stops at 80 percent");
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/categories/3/seen"));
  // The address carries the page, so Back works (SPEC 26.12).
  await userEvent.click(screen.getByRole("button", { name: "Go to page 2" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads?category=charging&page=2"));
  await waitFor(() =>
    expect(navigated.some((place) => place.name === "forum" && place.at.view === "category" && place.at.page === 2)).toBe(true));
  expect(rest.mock.calls.filter((call) => call[0] === "POST" && call[1] === "/api/v2/forum/categories/3/seen").length).toBe(1);
  });

// ── Index badges ─────────────────────────────────────────────────────

// A followed category shows a small badge with `new_thread_count` when
// it is above 0 (SPEC §26.14); 99 reads "99+", 0 shows nothing.
it("index badge shows new thread count", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        items:
          [
          categoryRow({ id: 1, slug: "vehicle-support", title: "Vehicle Support", thread_count: 0, post_count: 0, following: true, new_thread_count: 99 }),
          categoryRow({ id: 2, parent_id: 1, slug: "nissan-leaf", title: "Nissan Leaf", thread_count: 7, post_count: 80, following: true, new_thread_count: 7 }),
          categoryRow({ id: 3, slug: "charging", title: "Charging", thread_count: 3, post_count: 9, following: true, new_thread_count: 0 }),
          categoryRow({ id: 4, slug: "general", title: "General", thread_count: 1, post_count: 2, following: false }),
          ],
        });
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "index", tab: "categories" }, true);
  await screen.findByText("Vehicle Support");
  const badges = [...container.querySelectorAll("[data-new-threads]")].map((badge) => badge.textContent);
  expect(badges).toEqual(["99+", "7"]);
  });

// ── /forum/settings ──────────────────────────────────────────────────

it("settings category mail select saves", async () =>
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (path === "/api/v2/forum/settings")
      {
      if (method === "GET")
        {
        return Promise.resolve({ forum_mail: true, queue_mail: null, category_mail: "immediate" });
        }
      // forum.settings.update: a merge patch (RFC 7396).
      expect(method).toBe("PATCH");
      expect(body).toEqual({ category_mail: "digest" });
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  renderForum({ view: "settings" }, true);
  const trigger = await screen.findByRole("combobox", { name: "New topics in followed categories" });
  expect(trigger.textContent).toContain("Immediate");
  expect(trigger.hasAttribute("data-category-mail")).toBe(true);
  await userEvent.click(trigger);
  await userEvent.click(await screen.findByRole("option", { name: "Daily digest" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith("PATCH", "/api/v2/forum/settings", { category_mail: "digest" }, undefined, "application/merge-patch+json"));
  expect(await screen.findByText("Saved.")).toBeTruthy();
  // The trigger reads the saved value.
  expect(screen.getByRole("combobox", { name: "New topics in followed categories" }).textContent).toContain("Daily digest");
  });

it("settings category mail disabled when forum mail off", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/settings")
      {
      return Promise.resolve({ forum_mail: false, queue_mail: null, category_mail: "off" });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "settings" }, true);
  const trigger = await screen.findByRole("combobox", { name: "New topics in followed categories" });
  expect((trigger as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText("Forum mail is off")).toBeTruthy();
  });
