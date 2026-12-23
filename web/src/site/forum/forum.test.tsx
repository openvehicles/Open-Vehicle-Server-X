// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import { ApiError } from "../../rpc";
import type { ForumView, Place } from "../../router";
import { Forum } from "./index";

// The forum pages, against the v2 contract (docs/api/http-v2.openapi.yaml,
// operations `forum.*`, `discuss.preview`, `files.create`) and SPEC 26.12.
// `rest` is mocked; the upload (multipart, not under /api/v2) goes through
// `fetch`, stubbed per test.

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
  vi.unstubAllGlobals();
  window.history.pushState(null, "", "/");
  });

// The reply, edit and new-thread boxes mount the shared Markdown editor
// through a lazy chunk (`BodyEditor`, SPEC 26.12 "Editor": the read-only
// pages never pay for it). The first import of that chunk can outlast a
// query's poll window when the suite runs beside the cargo gates (the w3
// full-suite runs tripped the quote-prefill test exactly there), so the
// module is loaded here — before any test's assertion window — and the
// tests observe the editor box, not the module load.
beforeAll(async () =>
  {
  await import("@/components/markdown-editor");
  });

// A tiny parent that owns the forum place, so `go` navigates in the test
// the way the site frame does, and records where it was asked to go.
function Harness({ initial, signedIn, admin, identity, onNavigate }: {
  initial: ForumView;
  signedIn: boolean;
  admin?: boolean;
  identity?: { username: string; emailVerified: boolean } | null;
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
  return <Forum at={at} signedIn={signedIn} admin={admin} identity={identity ?? null} go={go} />;
  }

// Renders the Forum under the Harness, with the common defaults.
function renderForum(at: ForumView, signedIn: boolean, onNavigate?: (place: Place) => void, admin = false, identity: { username: string; emailVerified: boolean } | null = null)
  {
  return render(<Harness initial={at} signedIn={signedIn} admin={admin} identity={identity} onNavigate={onNavigate} />);
  }

// A thread row of forum.threads.list, in the wire's snake_case shape.
function threadRow(overrides: Record<string, unknown> = {})
  {
  return {
    id: 12,
    slug: "charging-stops-at-80",
    title: "Charging stops at 80 percent",
    category: { id: 3, slug: "charging", title: "Charging" },
    author_name: "demo",
    author: "demo",
    created_at: "2026-12-18T08:30:00Z",
    last_post_at: "2026-12-18T09:10:00Z",
    post_count: 2,
    pinned: false,
    locked: false,
    hidden: false,
    unread: null,
    following: null,
    ...overrides,
    };
  }

// A post row of forum.thread.get, in the wire's snake_case shape.
function postRow(id: number, overrides: Record<string, unknown> = {})
  {
  return {
    id,
    thread_id: 12,
    thread_slug: "charging-stops-at-80",
    kind: "post",
    author_name: "demo",
    author: "demo",
    author_avatar: null,
    html: `<p>Post ${id} about <strong>charging</strong>.</p>`,
    event: null,
    created_at: "2026-12-18T08:30:00Z",
    edited_at: null,
    edited_by: null,
    edited_by_other: false,
    hidden: false,
    attachments: [],
    ...overrides,
    };
  }

// A page of posts in the 26.12 shape: `{items, page, page_size, total}`.
function postPage(items: ReturnType<typeof postRow>[], page = 1, pageSize = 25, total = items.length + (page - 1) * pageSize)
  {
  return { items, page, page_size: pageSize, total };
  }

// A forum.thread.get answer: the thread, a page of its posts and the
// caller's `can`.
function threadView(overrides: Record<string, unknown> = {})
  {
  return {
    thread: threadRow(),
    posts: postPage([postRow(101), postRow(102)]),
    can: { reply: true, moderate: false },
    last_read_post_id: 101,
    first_unread_post_id: 102,
    ...overrides,
    };
  }

// A category row of forum.categories.list, in the wire's snake_case shape.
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

it("forum index shows the category tree with counts, latest and small links", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        items:
          [
          categoryRow({ id: 1, slug: "general", title: "General", description: "Everything else", thread_count: 5, post_count: 40,
            latest: { thread_id: 12, thread_slug: "charging-stops-at-80", title: "Charging stops at 80 percent", author_name: "demo", at: "2026-12-18T09:10:00Z" } }),
          categoryRow({ id: 2, parent_id: 1, slug: "introductions", title: "Introductions", description: "", description_html: "", thread_count: 2, post_count: 6,
            latest: { thread_id: 13, thread_slug: "hello-all", title: "Hello all", author_name: "bob", at: "2026-12-18T09:00:00Z" } }),
          categoryRow({ id: 4, parent_id: 2, slug: "new-members", title: "New members", description: "", description_html: "", thread_count: 1, post_count: 2 }),
          ],
        });
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "index", tab: "categories" }, false);
  expect(await screen.findByRole("link", { name: "General" })).toBeTruthy();
  expect(screen.getByText("Everything else")).toBeTruthy();
  expect(screen.getByText("5 threads · 40 posts")).toBeTruthy();
  // The category's latest is in the group header…
  expect(screen.getAllByText("Charging stops at 80 percent").length).toBeGreaterThanOrEqual(1);
  // …the child row shows its counts and latest…
  expect(screen.getByText("2 threads · 6 posts")).toBeTruthy();
  expect(screen.getByText("Hello all")).toBeTruthy();
  // …and its own children as a line of small links.
  expect(screen.getByRole("link", { name: "New members" })).toBeTruthy();
  // No thread list under the categories any more (SPEC 26.12).
  expect(container.querySelector("[data-thread-list]")).toBeNull();
  });

// A group that holds no threads of its own (a Drupal container) shows no
// counts in its header (SPEC 26.12 "Forum index").
// The `[forum] notice` (SPEC 26.14): a non-empty `notice` of
// forum.categories.list shows as one muted line at the top of every
// forum page; no notice, no line.
it("forum notice shows on forum pages", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        notice: "The forum is being imported; posting may be slow for a while.",
        items: [categoryRow()],
        });
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "index", tab: "categories" }, false);
  expect(await screen.findByRole("note")).toBeTruthy();
  expect(container.querySelector("[data-forum-notice]")!.textContent).toBe("The forum is being imported; posting may be slow for a while.");
  cleanup();

  // No notice in the answer: nothing shows, and the thread page gets
  // the same treatment through its own ForumPage.
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView());
      }
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  expect(document.querySelector("[data-forum-notice]")).toBeNull();
  });

it("group header without counts when the group holds no threads", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        items:
          [
          categoryRow({ id: 1, slug: "vehicle-support", title: "Vehicle Support", thread_count: 0, post_count: 0, latest: null }),
          categoryRow({ id: 2, parent_id: 1, slug: "nissan-leaf", title: "Nissan Leaf", thread_count: 7, post_count: 80 }),
          ],
        });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "index", tab: "categories" }, false);
  expect(await screen.findByText("Vehicle Support")).toBeTruthy();
  expect(screen.getByText("7 threads · 80 posts")).toBeTruthy();
  // The group's own counts are absent; only the child's remain.
  const counts = screen.getAllByText(/threads · .* posts/);
  expect(counts.length).toBe(1);
  });

// The index tabs (SPEC 26.12): Categories | Latest | New topics | Unread
// (signed in) | Unanswered, each with a hint on hover.
it("index tabs switch views and hide unread when signed out", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path.startsWith("/api/v2/forum/threads"))
      {
      return Promise.resolve({ items: [threadRow()], page: 1, page_size: 50, total: 1 });
      }
    return Promise.resolve({});
    });
  const navigated: Place[] = [];
  renderForum({ view: "index", tab: "categories" }, false, (place) => navigated.push(place));
  expect(await screen.findByText("Charging")).toBeTruthy();
  const tabs = screen.queryAllByRole("button").filter((tab) => tab.dataset.forumTab !== undefined);
  expect(tabs.map((tab) => tab.dataset.forumTab)).toEqual(["categories", "latest", "new", "unanswered"]);
  // Each tab carries its one-line hint (shown on hover by the tooltip).
  expect(tabs.map((tab) => tab.dataset.hint)).not.toContain(undefined);
  // Latest is the list; the fetch carries no view for it.
  await userEvent.click(document.querySelector('[data-forum-tab="latest"]')!);
  await screen.findByText("Charging stops at 80 percent");
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads");
  // New topics asks for sort=new.
  await userEvent.click(document.querySelector('[data-forum-tab="new"]')!);
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads?sort=new"));
  // The address carries the tab, so Back works.
  expect(navigated.some((place) => place.name === "forum" && place.at.view === "index" && place.at.tab === "new")).toBe(true);
  });

it("mark all read on the index list calls forum.read.mark_all without a category", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/threads"))
      {
      return Promise.resolve({ items: [threadRow()], page: 1, page_size: 50, total: 1 });
      }
    if (method === "POST" && path === "/api/v2/forum/read/all")
      {
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  renderForum({ view: "index", tab: "latest" }, true);
  await userEvent.click(await screen.findByRole("button", { name: "Mark all read" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/read/all", {}));
  });

it("mark all read on a category page sends the category", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path.startsWith("/api/v2/forum/threads?category=charging"))
      {
      return Promise.resolve({ items: [threadRow()], page: 1, page_size: 50, total: 1 });
      }
    if (method === "POST" && path === "/api/v2/forum/read/all")
      {
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  renderForum({ view: "category", slug: "charging", tab: "latest" }, true);
  await userEvent.click(await screen.findByRole("button", { name: "Mark all read" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/read/all", { category: "charging" }));
  });

it("category lists threads with pinned locked unread badges", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path === "/api/v2/forum/threads?category=charging")
      {
      return Promise.resolve(
        {
        items:
          [
          threadRow({ pinned: true }),
          threadRow({ id: 13, slug: "locked-thread", title: "Locked thread", locked: true }),
          threadRow({ id: 14, slug: "with-unread", title: "With unread", unread: 3 }),
          ],
        page: 1,
        page_size: 50,
        total: 3,
        });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "category", slug: "charging", tab: "latest" }, true);
  expect(await screen.findByText("Charging stops at 80 percent")).toBeTruthy();
  expect(screen.getByText("Locked thread")).toBeTruthy();
  expect(screen.getByText("Pinned")).toBeTruthy();
  expect(screen.getByText("Locked")).toBeTruthy();
  expect(screen.getByText("3 new")).toBeTruthy();
  });

// The page control (SPEC 26.12 "Page control"): ?page= in the URL, the
// site's shared pager, and a page past the end stays empty with the real
// total.
it("thread list pages with the page control and the page in the url", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path === "/api/v2/forum/threads?category=charging")
      {
      return Promise.resolve({ items: [threadRow()], page: 1, page_size: 50, total: 51 });
      }
    if (path === "/api/v2/forum/threads?category=charging&page=2")
      {
      return Promise.resolve({ items: [threadRow({ id: 20, slug: "second-page", title: "Second page thread" })], page: 2, page_size: 50, total: 51 });
      }
    return Promise.resolve({});
    });
  const navigated: Place[] = [];
  renderForum({ view: "category", slug: "charging", tab: "latest" }, false, (place) => navigated.push(place));
  expect(await screen.findByText("Charging stops at 80 percent")).toBeTruthy();
  expect(screen.getByText("Showing 1–1 of 51")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Go to page 2" }));
  expect(await screen.findByText("Second page thread")).toBeTruthy();
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads?category=charging&page=2");
  expect(navigated.some((place) =>
    place.name === "forum" && place.at.view === "category" && place.at.page === 2)).toBe(true);
  });

it("thread renders server html and pages posts with the page control", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ posts: postPage([postRow(101)], 1, 25, 26) }));
      }
    if (method === "GET" && path === "/api/v2/forum/threads/12?page=2")
      {
      return Promise.resolve(threadView({ posts: postPage([postRow(103, { html: "<p>Second page</p>" })], 2, 25, 26), first_unread_post_id: null }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  // The server's HTML, as it is: the strong element survives.
  const strong = await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  expect(strong).toBeTruthy();
  expect(screen.queryByText("Second page")).toBeNull();
  expect(screen.getByText("Showing 1–1 of 26")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Go to page 2" }));
  expect(await screen.findByText("Second page")).toBeTruthy();
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads/12?page=2");
  // The post's number continues over the page (SPEC 26.12): page 2
  // starts at #26.
  expect(screen.getByText("#26")).toBeTruthy();
  });

it("post header shows the local avatar, initials and permalink number", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage(
          [
          // D15: the server sends the local avatar URL; the page renders
          // it as given, never a gravatar.com URL or an email hash.
          postRow(101, { author_avatar: "/avatar/17" }),
          postRow(102, { author_name: "Wei Zhang", author: null }),
          ],
          3,
          25,
          77),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  // The local URL rides in the img, as it was given (D15).
  const avatar = container.querySelector("img") as HTMLImageElement;
  expect(avatar.getAttribute("src")).toBe("/avatar/17");
  expect(avatar.src).toContain("/avatar/17");
  // No account, no URL: the initials circle (SPEC 26.12 Avatar).
  expect(screen.getByText("WZ")).toBeTruthy();
  // The number is (page - 1) * 25 + index + 1.
  expect(screen.getByText("#51")).toBeTruthy();
  expect(screen.getByText("#52")).toBeTruthy();
  });

// The image that does not load falls back to the initials.
it("avatar falls back to initials when the image fails", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage([postRow(101, { author_name: "Demo User", author_avatar: "/avatar/17" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  expect(screen.queryByText("DU")).toBeNull();
  const img = container.querySelector("img") as HTMLImageElement;
  fireEvent.error(img);
  await waitFor(() => expect(screen.getByText("DU")).toBeTruthy());
  });

// E11 (INJ-4): an in-post fragment link (a footnote, prefixed by the
// server) scrolls within the page. With the `<base href>` the browser
// would resolve `#fn-1` against the base and navigate away from the
// thread to `/#fn-1`; the SPA scrolls in place, keeps the hash in the
// address, and does not ask the router to go anywhere.
it("an in-post fragment link scrolls in place instead of navigating to /#…", async () =>
  {
  const navigated: Place[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage([postRow(101, { html: "<p>See the <a href=\"#fn-1\">note</a> below.</p><p id=\"fn-1\">The footnote text.</p>" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false, (place) => navigated.push(place));
  await screen.findByText("note", { selector: "[data-post-html] a" });
  const footnote = container.querySelector("#fn-1") as HTMLElement;
  expect(footnote).toBeTruthy();
  const scroll = vi.fn();
  footnote.scrollIntoView = scroll;
  await userEvent.click(screen.getByText("note", { selector: "[data-post-html] a" }));
  expect(scroll).toHaveBeenCalledTimes(1);
  expect(window.location.hash).toBe("#fn-1");
  expect(navigated).toHaveLength(0);
  });

// E11 (INJ-4): a protocol-relative `//host` link is external — it opens
// in a new tab with `noopener`, like the frame's other external links,
// and never becomes a SPA route.
it("a //host link opens as an external link", async () =>
  {
  const navigated: Place[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage([postRow(101, { html: "<p><a href=\"//evil.example/x\">offsite</a></p>" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false, (place) => navigated.push(place));
  await userEvent.click(await screen.findByText("offsite", { selector: "[data-post-html] a" }));
  expect(open).toHaveBeenCalledTimes(1);
  expect(String(open.mock.calls[0]?.[0])).toContain("evil.example");
  expect(open.mock.calls[0]?.[1]).toBe("_blank");
  expect(open.mock.calls[0]?.[2]).toBe("noopener");
  expect(navigated).toHaveLength(0);
  open.mockRestore();
  });

// E11 (INJ-4): the backslash form `/\host` parses as protocol-relative in
// a browser; it is treated as external on the raw attribute, before any
// URL parsing, so it can never pass for a same-site path.
it("a /\\host link opens as an external link", async () =>
  {
  const navigated: Place[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage([postRow(101, { html: "<p><a href=\"/\\evil.example/x\">offsite</a></p>" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false, (place) => navigated.push(place));
  await userEvent.click(await screen.findByText("offsite", { selector: "[data-post-html] a" }));
  expect(open).toHaveBeenCalledTimes(1);
  expect(String(open.mock.calls[0]?.[0])).toContain("evil.example");
  expect(open.mock.calls[0]?.[1]).toBe("_blank");
  expect(open.mock.calls[0]?.[2]).toBe("noopener");
  expect(navigated).toHaveLength(0);
  open.mockRestore();
  });

// SPEC 26.14: the edited marker reads "edited" with the relative time
// (the exact time sits in its tooltip); the role comes from the
// server's `edited_by_role`, and with `revision_count` above 0 the
// marker opens the revisions dialog.
it("edited posts say edited with the time, or the role of the editor", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage(
          [
          postRow(101, { edited_at: "2026-12-18T10:00:00Z", edited_by: "alice", edited_by_other: true, edited_by_role: "author" }),
          postRow(102, { edited_at: "2026-12-18T10:00:00Z", edited_by: null, edited_by_role: null }),
          ],
          1,
          25,
          2),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  const edited = container.querySelectorAll("[data-edited]");
  expect(edited.length).toBe(2);
  // Both markers carry the relative phrase with the exact time in the
  // `title` of its <time> element.
  for (const marker of edited)
    {
    expect(marker.querySelector("time")?.getAttribute("title")).toContain("2026");
    }
  });

it("admin sees author links, reader sees plain names", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        thread: threadRow({ author: "bob" }),
        posts: postPage([postRow(101, { author: "bob" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container, rerender } = render(<Harness initial={{ view: "thread", id: 12, slug: "charging-stops-at-80" }} signedIn={false} admin />);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  const links = container.querySelectorAll<HTMLAnchorElement>("[data-author-link]");
  expect(links.length).toBeGreaterThanOrEqual(2);
  expect(links[0]!.getAttribute("href")).toBe("/admin/users/bob");
  // Without the admin flag the same names are plain text.
  rerender(<Harness initial={{ view: "thread", id: 12, slug: "charging-stops-at-80" }} signedIn={false} />);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  expect(container.querySelector("[data-author-link]")).toBeNull();
  expect(container.querySelectorAll("[data-author]").length).toBeGreaterThanOrEqual(2);
  });

it("reply on a post prefills the quote line and focuses the box", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        posts: postPage([postRow(101)], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  await userEvent.click(await screen.findByRole("button", { name: "Reply" }));
  const body = await screen.findByLabelText("Body");
  expect((body as HTMLTextAreaElement).value).toBe("> In reply to [demo](/forum/p/101):\n\n");
  // The cursor is in the box (the lazy editor may still be mounting).
  await waitFor(() => expect(document.activeElement).toBe(body));
  });

it("signed out thread shows sign in to reply, no reply box", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: false, moderate: false } }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
  expect(await screen.findByText("Charging stops at 80 percent")).toBeTruthy();
  const link = screen.getByRole("link", { name: "Sign in" });
  expect(link.getAttribute("href")).toContain("/sign-in?return_to=");
  expect(link.getAttribute("href")).toContain("forum%2Ft%2F12");
  expect(screen.queryByLabelText("Body")).toBeNull();
  expect(screen.queryByRole("button", { name: "Post reply" })).toBeNull();
  });

it("reply with preview and attachment inserts markdown and posts", async () =>
  {
  vi.stubGlobal("fetch", vi.fn(async () =>
    ({
    ok: true,
    status: 200,
    text: async () => JSON.stringify({ id: 77, markdown: "![diag.png](attachment:77)" }),
    })));
  const navigated: Place[] = [];
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ first_unread_post_id: null }));
      }
    if (method === "POST" && path === "/api/v2/discuss/preview")
      {
      expect(body).toEqual({ body: "Logs attached" });
      return Promise.resolve({ html: "<p><em>preview</em> html</p>" });
      }
    if (method === "POST" && path === "/api/v2/forum/threads/12/posts")
      {
      return Promise.resolve(postRow(103));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, (place) => navigated.push(place));
  const body = await screen.findByLabelText("Body");
  await userEvent.type(body, "Logs attached");
  // The Preview tab is the server's renderer.
  await userEvent.click(screen.getByRole("tab", { name: "Preview" }));
  expect(await screen.findByText("preview", { selector: "em" })).toBeTruthy();
  // Back to the source; the attachment's markdown lands in the text.
  await userEvent.click(screen.getByRole("tab", { name: "Write" }));
  const file = new File(["log data"], "diag.png", { type: "image/png" });
  await userEvent.upload(screen.getByLabelText("Attach a file"), file);
  await waitFor(() =>
    expect((screen.getByLabelText("Body") as HTMLTextAreaElement).value).toContain("![diag.png](attachment:77)"));
  await userEvent.click(screen.getByRole("button", { name: "Post reply" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/posts",
      { body: expect.stringContaining("attachment:77"), attachments: [77] }));
  // The page opens the new post.
  await waitFor(() =>
    expect(navigated).toContainEqual({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops-at-80", post: 103 } }));
  });

it("new thread creates and navigates", async () =>
  {
  const navigated: Place[] = [];
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (method === "POST" && path === "/api/v2/forum/threads")
      {
      return Promise.resolve(threadRow());
      }
    return Promise.resolve({});
    });
  renderForum({ view: "new" }, true, (place) => navigated.push(place));
  await userEvent.type(await screen.findByLabelText("Title"), "Charging stops at 80 percent");
  await userEvent.type(await screen.findByLabelText("Body"), "It stops at 80 percent every time.");
  await userEvent.click(screen.getByRole("button", { name: "Start the thread" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads",
      { category: "charging", title: "Charging stops at 80 percent", body: "It stops at 80 percent every time." }));
  await waitFor(() =>
    expect(navigated).toContainEqual({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops-at-80" } }));
  });

// The category picker of a new thread (SPEC 26.12 "New thread"): the
// tree, group names as non-selectable headings, indented children, `?c=`
// preselects.
it("new thread category picker shows group headings and indented children", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        items:
          [
          categoryRow({ id: 1, slug: "vehicle-support", title: "Vehicle Support", thread_count: 0, post_count: 0 }),
          categoryRow({ id: 2, parent_id: 1, slug: "nissan-leaf", title: "Nissan Leaf", thread_count: 7, post_count: 80 }),
          categoryRow({ id: 3, slug: "charging", title: "Charging", thread_count: 3, post_count: 9 }),
          ],
        });
      }
    if (method === "POST" && path === "/api/v2/forum/threads")
      {
      return Promise.resolve(threadRow());
      }
    return Promise.resolve({});
    });
  const navigated: Place[] = [];
  renderForum({ view: "new", category: "nissan-leaf" }, true, (place) => navigated.push(place));
  const trigger = await screen.findByRole("combobox", { name: "Category" });
  // `?c=` preselects: the trigger shows the category's name, not the slug.
  expect(trigger.textContent).toContain("Nissan Leaf");
  await userEvent.click(trigger);
  const heading = await screen.findByText("Vehicle Support");
  const option = heading.closest('[role="option"]') ?? heading.closest("[data-heading]");
  expect(option).not.toBeNull();
  // The group heading is not selectable.
  expect(option!.getAttribute("data-heading")).toBe("true");
  expect(option!.getAttribute("aria-disabled")).toBe("true");
  const childOption = screen.getByText("Nissan Leaf", { selector: '[role="option"] *' }).closest('[role="option"]');
  expect(childOption).not.toBeNull();
  expect((childOption as HTMLElement).style.paddingLeft).toBe("32px");
  // And the preselected category posts with its slug.
  await userEvent.type(await screen.findByLabelText("Title"), "Charging stops at 80 percent");
  await userEvent.type(await screen.findByLabelText("Body"), "It stops at 80 percent every time.");
  await userEvent.click(screen.getByRole("button", { name: "Start the thread" }));
  await waitFor(() =>
    expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads",
      expect.objectContaining({ category: "nissan-leaf" })));
  });

it("moderator sees hide lock pin move with confirm", async () =>
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: true, moderate: true }, posts: postPage([postRow(101, { author: "bob", author_name: "bob" })], 1, 25, 1), first_unread_post_id: null }));
      }
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (method === "POST" && path === "/api/v2/forum/threads/12/moderate")
      {
      return Promise.resolve(threadRow());
      }
    if (method === "POST" && path === "/api/v2/forum/posts/101/moderate")
      {
      expect(body).toEqual({ action: "hide" });
      return Promise.resolve(postRow(101, { hidden: true }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  expect(await screen.findByRole("button", { name: "Lock" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Pin" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Move…" })).toBeTruthy();
  // The thread's Hide and the post's Hide: the destructive one confirms.
  const hideButtons = screen.getAllByRole("button", { name: "Hide" });
  expect(hideButtons.length).toBe(2);
  await userEvent.click(hideButtons[0]!);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Hide this thread?")).toBeTruthy();
  await userEvent.click(within(dialog).getByRole("button", { name: "Confirm hide" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/moderate", { action: "hide" }));
  await userEvent.click(screen.getByRole("button", { name: "Lock" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/moderate", { action: "lock" }));
  await userEvent.click(screen.getByRole("button", { name: "Pin" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/moderate", { action: "pin" }));
  // Moving picks the category in a dialog.
  await userEvent.click(screen.getByRole("button", { name: "Move…" }));
  await userEvent.click(await screen.findByRole("button", { name: "Move" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/moderate", { action: "move", category: "charging" }));
  // A post is hidden by a moderator with the same confirm. The thread
  // header's Hide comes first in the DOM; the post's is second.
  await userEvent.click(screen.getAllByRole("button", { name: "Hide" })[1]!);
  const postDialog = await screen.findByRole("dialog");
  await userEvent.click(within(postDialog).getByRole("button", { name: "Confirm hide" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/posts/101/moderate", { action: "hide" }));
  });

// A signed-in reader can report a post (forum.post.report, SPEC 26.12
// "Actions"): the reason goes to the moderators, 204.
it("signed in reader reports a post with a reason", async () =>
  {
  rest.mockImplementation((method: string, path: string, body?: unknown) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ posts: postPage([postRow(101)], 1, 25, 1), first_unread_post_id: null }));
      }
    if (method === "POST" && path === "/api/v2/forum/posts/101/report")
      {
      expect(body).toEqual({ reason: "Spam" });
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  await userEvent.click(await screen.findByRole("button", { name: "Report" }));
  const dialog = await screen.findByRole("dialog");
  await userEvent.type(within(dialog).getByLabelText("Reason"), "Spam");
  await userEvent.click(within(dialog).getByRole("button", { name: "Send report" }));
  expect(await screen.findByText("Reported. The moderators will take a look.")).toBeTruthy();
  });

// The actions row of SPEC 26.12: a reader with no rights sees only the
// quiet Reply and Report; Edit and Hide are absent.
it("post actions row shows reply and report to a plain reader", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView(
        {
        can: { reply: true, moderate: false },
        posts: postPage([postRow(101, { author: "bob" })], 1, 25, 1),
        first_unread_post_id: null,
        }));
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  const row = await screen.findByLabelText("Body");
  expect(row).toBeTruthy();
  const actions = container.querySelector("[data-post-actions]");
  expect(actions).not.toBeNull();
  expect(actions!.className).toContain("justify-end");
  expect(within(actions as HTMLElement).getByRole("button", { name: "Reply" })).toBeTruthy();
  expect(within(actions as HTMLElement).getByRole("button", { name: "Report" })).toBeTruthy();
  expect(within(actions as HTMLElement).queryByRole("button", { name: "Edit" })).toBeNull();
  expect(within(actions as HTMLElement).queryByRole("button", { name: "Hide" })).toBeNull();
  });

it("locked thread says why and hides reply box", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ thread: threadRow({ locked: true }), can: { reply: false, moderate: false }, first_unread_post_id: null }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  expect(await screen.findByText("This thread is locked. New replies are not accepted.")).toBeTruthy();
  expect(screen.queryByLabelText("Body")).toBeNull();
  expect(screen.queryByRole("button", { name: "Post reply" })).toBeNull();
  });

// SPEC 26.12 "Read-only replies": the box says why — verify your email,
// with a link to resend; a read-only category.
it("unverified email reply refusal offers the resend link", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: false, moderate: false }, first_unread_post_id: null }));
      }
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (method === "POST" && path === "/api/v2/auth/resend-verification")
      {
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "demo", emailVerified: false });
  expect(await screen.findByText(/Verify your email address before you can post/)).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Resend the verification email" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/auth/resend-verification", { identifier: "demo" }));
  expect(await screen.findByText("The verification email is on its way.")).toBeTruthy();
  });

it("read only category reply refusal says so", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: false, moderate: false }, first_unread_post_id: null }));
      }
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow({ read_only: true })] });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "demo", emailVerified: true });
  expect(await screen.findByText("This category is read-only. Only moderators can post here.")).toBeTruthy();
  });

it("search shows results", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/search?q=soc")
      {
      return Promise.resolve(
        {
        items:
          [
          {
          thread_id: 12,
          thread_slug: "charging-stops-at-80",
          title: "Charging stops at 80 percent",
          category: { id: 3, slug: "charging", title: "Charging" },
          post_id: 101,
          author_name: "demo",
          author: "demo",
          created_at: "2026-12-18T08:30:00Z",
          snippet: "It stops at 80 percent SOC every time.",
          },
          ],
        page: 1,
        page_size: 50,
        total: 1,
        });
      }
    return Promise.resolve({});
    });
  renderForum({ view: "search", q: "soc" }, false);
  expect(await screen.findByText("It stops at 80 percent SOC every time.")).toBeTruthy();
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/search?q=soc");
  });

it("search pages with the page control and the page in the url", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/search?q=soc")
      {
      return Promise.resolve(
        {
        items:
          [
          {
          thread_id: 12,
          thread_slug: "charging-stops-at-80",
          title: "Charging stops at 80 percent",
          category: { id: 3, slug: "charging", title: "Charging" },
          post_id: 101,
          author_name: "demo",
          author: null,
          created_at: "2026-12-18T08:30:00Z",
          snippet: "It stops at 80 percent SOC every time.",
          },
          ],
        page: 1,
        page_size: 50,
        total: 60,
        });
      }
    return Promise.resolve({});
    });
  const navigated: Place[] = [];
  renderForum({ view: "search", q: "soc" }, false, (place) => navigated.push(place));
  expect(await screen.findByText("Showing 1–1 of 60")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Go to page 2" }));
  expect(navigated.some((place) =>
    place.name === "forum" && place.at.view === "search" && place.at.page === 2)).toBe(true);
  });

it("not found thread card", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/99")
      {
      return Promise.reject(new ApiError({ title: "Not Found", status: 404, detail: "No such thread.", code: "not_found" }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 99 }, false);
  expect(await screen.findByText("Thread not found")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Back to Forums" }).getAttribute("href")).toBe("/forum");
  });

// The caller's own fresh reply is read by definition: no New mark on it,
// and forum.read.mark moves to it at once.
it("own reply is marked read and shows no new mark", async () =>
  {
  let call = 0;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path.startsWith("/api/v2/forum/threads/12"))
      {
      call += 1;
      // First load: the reader is behind. After the reply the server
      // still answers with the fresh post as the first unread one (the
      // read mark races the fetch); the page must not show the New mark
      // on the caller's own post all the same.
      return Promise.resolve(call === 1
        ? threadView({ posts: postPage([postRow(101)], 1, 25, 1), first_unread_post_id: 101 })
        : threadView(
          {
          posts: postPage([postRow(101), postRow(103, { html: "<p>Fresh reply</p>" })], 1, 25, 3),
          first_unread_post_id: 103,
          last_read_post_id: 101,
          }));
      }
    if (method === "POST" && path === "/api/v2/forum/threads/12/posts")
      {
      return Promise.resolve(postRow(103, { html: "<p>Fresh reply</p>" }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  await userEvent.type(await screen.findByLabelText("Body"), "Thanks, that fixed it.");
  await userEvent.click(screen.getByRole("button", { name: "Post reply" }));
  expect(await screen.findByText("Fresh reply")).toBeTruthy();
  expect(screen.queryByText("New", { selector: "[data-new-mark]" })).toBeNull();
  expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/read", { last_post_id: 103 });
  });

// The New mark sits in the post header (SPEC 26.12) at the first unread
// post.
it("unread post carries the New mark in its header", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView());
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true);
  const mark = await screen.findByText("New", { selector: "[data-new-mark]" });
  const header = mark.closest("[data-post-header]");
  expect(header).not.toBeNull();
  expect((header as HTMLElement).querySelector("[data-post-number]")?.textContent).toBe("#2");
  });

// Nothing scrolls sideways at 360 px (SPEC 26.12): the long latest
// titles are cut with an ellipsis — the classes are the check (jsdom has
// no layout).
it("index keeps long titles inside the row at 360 px", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(
        {
        items:
          [
          categoryRow({ id: 1, slug: "general", title: "General",
            latest: { thread_id: 12, thread_slug: "charging-stops-at-80", title: "A very long latest thread title that would overflow the narrowest screens at 360 px", author_name: "bob", at: "2026-12-18T09:10:00Z" } }),
          categoryRow({ id: 2, parent_id: 1, slug: "introductions", title: "Introductions", description: "", description_html: "",
            latest: { thread_id: 13, thread_slug: "hello-all", title: "Another very long latest title for the child row that must wrap or cut, never scroll", author_name: "bob", at: "2026-12-18T09:00:00Z" } }),
          ],
        });
      }
    return Promise.resolve({});
    });
  const { container } = renderForum({ view: "index", tab: "categories" }, false);
  expect(await screen.findByText("General")).toBeTruthy();
  // The group header's latest block is width-capped and cut.
  const latest = container.querySelector("[data-category-latest]");
  expect(latest).not.toBeNull();
  expect(latest!.className).toContain("truncate");
  // The child row's latest too, inside a min-w-0 cell so the row can
  // wrap instead of scrolling.
  const subLatest = container.querySelector("[data-subcategory-latest]");
  expect(subLatest).not.toBeNull();
  expect(subLatest!.className).toContain("min-w-0");
  expect(subLatest!.querySelector(".truncate")).not.toBeNull();
  });

// The 429 rate_limited refusal reads as a bare "Too many posts."; the
// pages say it kindly instead.
it("rate limited new thread shows the friendly message", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (method === "POST" && path === "/api/v2/forum/threads")
      {
      return Promise.reject(new ApiError({ title: "Too Many Requests", status: 429, detail: "Too many posts.", code: "rate_limited" }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "new" }, true);
  await userEvent.type(await screen.findByLabelText("Title"), "Charging stops at 80 percent");
  await userEvent.type(await screen.findByLabelText("Body"), "It stops at 80 percent every time.");
  await userEvent.click(screen.getByRole("button", { name: "Start the thread" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("You have posted a lot in the last hour. Please try again later.");
  expect(alert.textContent).not.toContain("Too many posts.");
  });
// SPEC 26.12 "Reply reason": the server's `can.reply_blocked` and
// `muted_until` drive the refusal box; the page no longer guesses.
it("a muted account sees the mute end from can.reply_blocked", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: false, moderate: false, reply_blocked: "muted", muted_until: "2027-01-05T09:00:00Z" }, first_unread_post_id: null }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "demo", emailVerified: true });
  const notice = await screen.findByText(/Your account is muted until/);
  // The date reads as words, never as the raw ISO stamp.
  expect(notice.textContent).not.toContain("2027-01-05");
  expect(screen.queryByLabelText("Body")).toBeNull();
  });

it("a disabled account says so instead of a reply box", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ can: { reply: false, moderate: false, reply_blocked: "account_disabled", muted_until: null }, first_unread_post_id: null }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "demo", emailVerified: true });
  expect(await screen.findByText("Your account is disabled, so you cannot post.")).toBeTruthy();
  });

it("the server's reply_blocked wins over the page's guesses", async () =>
  {
  // A locked thread whose `can.reply_blocked` says `read_only` (the
  // caller is a moderator of a read-only category, say): the box names
  // the reason the server gave.
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView({ thread: threadRow({ locked: false }), can: { reply: false, moderate: false, reply_blocked: "read_only", muted_until: null }, first_unread_post_id: null }));
      }
    return Promise.resolve({});
    });
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "demo", emailVerified: true });
  expect(await screen.findByText("This category is read-only. Only moderators can post here.")).toBeTruthy();
  });

// ── Stage 6 round w1: edit, delete and edit history (SPEC 26.14) ────

describe("stage 6 w1: edit and delete", () =>
  {
  // An author's own post: the server sends `body` (the editor needs
  // it) and `can`. The page draws the icon buttons from `can` alone.
  function authorPost(id: number, overrides: Record<string, unknown> = {})
    {
    return postRow(id,
      {
      author: "alice",
      author_name: "alice",
      body: "Original text",
      can: { edit: true, delete: true },
      ...overrides,
      });
    }

  // A thread view of an author's own posts, editable and deletable.
  function authorThreadView(posts: ReturnType<typeof postRow>[], threadOverrides: Record<string, unknown> = {}, canOverrides: Record<string, unknown> = {})
    {
    return threadView(
      {
      thread: threadRow({ post_count: posts.length, ...threadOverrides }),
      posts: postPage(posts, 1, 25, posts.length),
      can: { reply: false, moderate: false, ...canOverrides },
      first_unread_post_id: null,
      });
    }

  it("post edit replaces body", async () =>
    {
    rest.mockImplementation((method: string, path: string, body?: unknown) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView([authorPost(101), postRow(102, { author_name: "Wei Zhang", author: null })]));
        }
      if (method === "PATCH" && path === "/api/v2/forum/posts/101")
        {
        expect(body).toEqual({ body: "Rewritten body" });
        return Promise.resolve(postRow(101,
          {
          author: "alice",
          author_name: "alice",
          body: "Rewritten body",
          html: "<p>Rewritten body</p>",
          edited_at: "2026-12-18T10:00:00Z",
          edited_by: "alice",
          edited_by_other: false,
          edited_by_role: "author",
          revision_count: 1,
          can: { edit: true, delete: true },
          }));
        }
      return Promise.resolve({});
      });
    const navigated: Place[] = [];
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, (place) => navigated.push(place), false, { username: "alice", emailVerified: true });
    // Edit is an icon button in the post header, from the server's can.
    await userEvent.click(await screen.findByRole("button", { name: "Edit post" }));
    const editor = await screen.findByLabelText("Body");
    expect((editor as HTMLTextAreaElement).value).toBe("Original text");
    await userEvent.clear(editor);
    await userEvent.type(editor, "Rewritten body");
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
    // The saved post replaces the old one in place and the editor
    // closes again.
    expect(await screen.findByText(/Rewritten body/, { selector: "[data-post-html] p" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Save changes" })).toBeNull();
    expect(rest).toHaveBeenCalledWith("PATCH", "/api/v2/forum/posts/101", { body: "Rewritten body" }, undefined, "application/merge-patch+json");
    expect(navigated).toEqual([]);
    });

  it("post edit window closed message", async () =>
    {
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView([authorPost(101)]));
        }
      if (method === "PATCH" && path === "/api/v2/forum/posts/101")
        {
        return Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "The edit window has closed.", code: "edit_window_closed" }));
        }
      return Promise.resolve({});
      });
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "alice", emailVerified: true });
    await userEvent.click(await screen.findByRole("button", { name: "Edit post" }));
    const editor = await screen.findByLabelText("Body");
    await userEvent.clear(editor);
    await userEvent.type(editor, "Too late");
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
    expect(await screen.findByText("The edit window has closed. Ask a moderator to change this post.")).toBeTruthy();
    });

  // SPEC 26.14: the confirm text comes from the server's
  // `can.delete_thread` — never from a client-side guess about first
  // posts and post counts.
  it("delete confirm uses can delete thread", async () =>
    {
    // `can.delete_thread` true: the whole thread goes.
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView([authorPost(101, { can: { edit: true, delete: true, delete_thread: true } })]));
        }
      return Promise.resolve({});
      });
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "alice", emailVerified: true });
    await userEvent.click(await screen.findByRole("button", { name: "Delete post" }));
    let dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Delete this post?")).toBeTruthy();
    expect(within(dialog).getByText("This deletes the whole thread.")).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    cleanup();

    // The server says nothing about the whole thread (`can` without
    // `delete_thread`) even for the first post of a one-post thread:
    // the page no longer guesses from post counts.
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView([authorPost(101)]));
        }
      return Promise.resolve({});
      });
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "alice", emailVerified: true });
    await userEvent.click(await screen.findByRole("button", { name: "Delete post" }));
    dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("The thread stays; the post is replaced by a note.")).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    cleanup();

    // A reply the caller may delete: it goes, the thread stays.
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView(
          [authorPost(101, { can: { edit: true, delete: true, delete_thread: true } }), authorPost(102, { body: "A reply", html: "<p>A reply</p>" })],
          { post_count: 3 }));
        }
      return Promise.resolve({});
      });
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, false, { username: "alice", emailVerified: true });
    const deleteButtons = await screen.findAllByRole("button", { name: "Delete post" });
    expect(deleteButtons.length).toBe(2);
    await userEvent.click(deleteButtons[1]!);
    dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Readers will no longer see it. A moderator can restore it.")).toBeTruthy();
    });

  it("whole thread delete navigates to category", async () =>
    {
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(authorThreadView([authorPost(101, { can: { edit: true, delete: true, delete_thread: true } })]));
        }
      if (method === "DELETE" && path === "/api/v2/forum/posts/101")
        {
        return Promise.resolve(null);
        }
      return Promise.resolve({});
      });
    const navigated: Place[] = [];
    renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, (place) => navigated.push(place), false, { username: "alice", emailVerified: true });
    await userEvent.click(await screen.findByRole("button", { name: "Delete post" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete post" }));
    await waitFor(() => expect(rest).toHaveBeenCalledWith("DELETE", "/api/v2/forum/posts/101"));
    // The thread is gone for its author: the page goes to the category.
    expect(navigated).toEqual([{ name: "forum", at: { view: "category", slug: "charging", tab: "latest" } }]);
    });

  it("edited marker shows moderator role", async () =>
    {
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(threadView(
          {
          posts: postPage(
            [
            postRow(101, { edited_at: "2026-12-18T10:00:00Z", edited_by: "mod1", edited_by_other: true, edited_by_role: "moderator" }),
            postRow(102, { edited_at: "2026-12-18T10:00:00Z", edited_by: "alice", edited_by_other: false, edited_by_role: "author" }),
            ],
            1,
            25,
            2),
          first_unread_post_id: null,
          }));
        }
      return Promise.resolve({});
      });
    const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
    await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
    const markers = container.querySelectorAll("[data-edited]");
    expect(markers.length).toBe(2);
    expect(markers[0]!.textContent).toContain("edited by a moderator");
    expect(markers[1]!.textContent).toMatch(/^edited/);
    });

  it("revisions dialog lists newest first", async () =>
    {
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(threadView(
          {
          posts: postPage(
            [postRow(101, { edited_at: "2026-12-19T10:00:00Z", edited_by: "alice", edited_by_role: "author", revision_count: 2 })],
            1,
            25,
            1),
          first_unread_post_id: null,
          }));
        }
      if (method === "GET" && path === "/api/v2/forum/posts/101/revisions")
        {
        // The server answers newest first.
        return Promise.resolve(
          {
          items:
            [
            { id: 42, body: "Second version", html: "<p>Second version</p>", editor_name: "mod1", edited_at: "2026-12-19T10:00:00Z" },
            { id: 41, body: "First version", html: "<p>First version</p>", editor_name: "alice", edited_at: "2026-12-18T10:00:00Z" },
            ],
          });
        }
      return Promise.resolve({});
      });
    const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
    await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
    // The marker with a revision count is a button.
    await userEvent.click(container.querySelector<HTMLButtonElement>('[data-edited][aria-label="Show the earlier versions"]')!);
    const dialog = await screen.findByRole("dialog");
    expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/posts/101/revisions");
    const rows = dialog.querySelectorAll("[data-revision-list] li");
    expect(rows.length).toBe(2);
    expect(rows[0]!.textContent).toContain("mod1");
    expect(rows[0]!.textContent).toContain("Second version");
    expect(rows[1]!.textContent).toContain("alice");
    expect(rows[1]!.textContent).toContain("First version");
    });

  it("tombstone renders without body", async () =>
    {
    rest.mockImplementation((method: string, path: string) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(threadView(
          {
          thread: threadRow({ post_count: 2 }),
          posts: postPage(
            [
            postRow(101,
              {
              deleted: true,
              deleted_at: "2026-12-20T19:30:00Z",
              deleted_by_role: "author",
              html: null,
              body: undefined,
              attachments: [],
              }),
            postRow(102, { author_name: "Wei Zhang", author: null }),
            ],
            1,
            25,
            2),
          first_unread_post_id: null,
          }));
        }
      return Promise.resolve({});
      });
    const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, false);
    // One muted line in place of the card body, with the deletion time
    // in the one absolute format.
    const tombstone = await screen.findByText(/Post deleted by its author · \d{2} \w{3} \d{4}, \d{2}:\d{2}/, { selector: "[data-tombstone]" });
    expect(tombstone).toBeTruthy();
    // No body, no attachments, no actions row on the tombstone's card;
    // the following post is untouched.
    const card = container.querySelector('[data-post-id="101"]')!;
    expect(card.querySelector("[data-post-html]")).toBeNull();
    expect(card.querySelector("[data-post-actions]")).toBeNull();
    expect(card.querySelector("[data-attachments]")).toBeNull();
    expect(container.querySelector('[data-post-id="102"] [data-post-html]')).not.toBeNull();
    });

  it("moderator sees deleted post with restore", async () =>
    {
    rest.mockImplementation((method: string, path: string, body?: unknown) =>
      {
      if (method === "GET" && path === "/api/v2/forum/threads/12")
        {
        return Promise.resolve(threadView(
          {
          posts: postPage(
            [
            postRow(101,
              {
              deleted: true,
              deleted_at: "2026-12-20T19:30:00Z",
              deleted_by_role: "moderator",
              }),
            ],
            1,
            25,
            1),
          can: { reply: false, moderate: true },
          first_unread_post_id: null,
          }));
        }
      if (method === "POST" && path === "/api/v2/forum/posts/101/moderate")
        {
        expect(body).toEqual({ action: "restore" });
        return Promise.resolve(postRow(101));
        }
      return Promise.resolve({});
      });
    const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80" }, true, undefined, true);
    // The greyed card keeps its body and gains the Deleted badge and a
    // Restore icon button.
    await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
    expect(screen.getByText("Deleted")).toBeTruthy();
    const card = container.querySelector('[data-post-id="101"]')!;
    expect(card.className).toContain("opacity-60");
    await userEvent.click(screen.getByRole("button", { name: "Restore post" }));
    await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/posts/101/moderate", { action: "restore" }));
    });
  });
