// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { afterEach, expect, it, vi } from "vitest";
import { getThread, listCategories, listThreads } from "../site/forum/api";
import { readSsrBlock, setSsrVisitorSignedIn, takeSsr } from "./ssr";

// The server-rendered hand-off (SPEC 26.14 "Embedded data", "Start of
// the SPA"): the block is read once, each operation's answer is handed
// out once for equal params while the page stays on the rendered path,
// and a signed-in visitor fetches instead. `rest` is mocked for the
// forum reads, which must take the block without a fetch when the
// visitor is anonymous.

const rest = vi.hoisted(() => vi.fn());

vi.mock("../rpc", async () =>
  {
  const actual = await vi.importActual<typeof import("../rpc")>("../rpc");
  return {
    ...actual,
    rest,
    };
  });

afterEach(() =>
  {
  rest.mockReset();
  setSsrVisitorSignedIn(false);
  document.getElementById("ovms-ssr")?.remove();
  vi.restoreAllMocks();
  window.history.pushState(null, "", "/");
  });

// Injects the block the server would write and reads it the way
// main.tsx does at start.
function injectSsr(value: unknown): void
  {
  const element = document.createElement("script");
  element.type = "application/json";
  element.id = "ovms-ssr";
  element.textContent = typeof value === "string" ? value : JSON.stringify(value);
  document.body.appendChild(element);
  readSsrBlock();
  }

// The wire answer of forum.threads.list for an anonymous reader: the
// per-user members are null, the author names are real names.
const THREADS_RESULT =
  {
  items:
    [
    {
    id: 12,
    slug: "leaf-winter-tyres",
    title: "Leaf: winter tyres and range — nästan 20 % mindre",
    category: { id: 3, slug: "nissan-leaf", title: "Nissan Leaf" },
    author_name: "Renée Köhler",
    author: "renee",
    created_at: "2026-12-18T08:30:00Z",
    last_post_at: "2026-12-19T21:05:00Z",
    post_count: 4,
    pinned: false,
    locked: false,
    hidden: false,
    unread: null,
    following: null,
    },
    ],
  page: 1,
  page_size: 50,
  total: 1,
  };

const CATEGORIES_RESULT =
  {
  items:
    [
    {
    id: 3,
    parent_id: null,
    slug: "nissan-leaf",
    title: "Nissan Leaf",
    description: "Batterier, laddning och räckvidd.",
    description_html: "<p>Batterier, laddning och räckvidd.</p>",
    position: 0,
    read_only: false,
    thread_count: 41,
    post_count: 307,
    latest: null,
    following: null,
    },
    ],
  };

const THREAD_VIEW_RESULT =
  {
  thread:
    {
    id: 12,
    slug: "leaf-winter-tyres",
    title: "Leaf: winter tyres and range — nästan 20 % mindre",
    category: { id: 3, slug: "nissan-leaf", title: "Nissan Leaf" },
    author_name: "Renée Köhler",
    author: "renee",
    created_at: "2026-12-18T08:30:00Z",
    last_post_at: "2026-12-19T21:05:00Z",
    post_count: 4,
    pinned: false,
    locked: false,
    hidden: false,
    unread: null,
    following: null,
    },
  posts:
    {
    items:
      [
      {
      id: 101,
      thread_id: 12,
      thread_slug: "leaf-winter-tyres",
      kind: "starter",
      author_name: "Renée Köhler",
      author: "renee",
      author_avatar: null,
      html: "<p>Kalda vägar, kalda däck — räckvidden sjunker.</p>",
      created_at: "2026-12-18T08:30:00Z",
      edited_at: null,
      edited_by: null,
      edited_by_other: false,
      hidden: false,
      attachments: [],
      },
      ],
    page: 1,
    page_size: 25,
    total: 4,
    },
  can: { reply: false, reply_blocked: "sign_in", muted_until: null, moderate: false },
  last_read_post_id: null,
  first_unread_post_id: null,
  };

it("ssr data used once for matching op and params", () =>
  {
  window.history.pushState(null, "", "/forum?view=unread&page=2");
  injectSsr(
    {
    path: "/forum?view=unread&page=2",
    ops:
      {
      "forum.threads.list": { params: { view: "unread", page: "2" }, result: THREADS_RESULT },
      },
    });
  // Another operation, and other params, do not match — and do not
  // spend the answer.
  expect(takeSsr("forum.categories.list", {})).toBeNull();
  expect(takeSsr("forum.threads.list", { view: "unread", page: "3" })).toBeNull();
  // The page's number 2 and the wire's "2" are the same page.
  expect(takeSsr("forum.threads.list", { view: "unread", page: 2 })).toEqual(THREADS_RESULT);
  // Once: the same question again must fetch.
  expect(takeSsr("forum.threads.list", { view: "unread", page: 2 })).toBeNull();
  });

it("ssr data ignored after navigation", () =>
  {
  window.history.pushState(null, "", "/forum?view=unread");
  injectSsr(
    {
    path: "/forum?view=unread",
    ops:
      {
      "forum.threads.list": { params: { view: "unread" }, result: THREADS_RESULT },
      },
    });
  window.history.pushState(null, "", "/forum/latest");
  expect(takeSsr("forum.threads.list", { view: "unread" })).toBeNull();
  // Coming back does not resurrect the stale answer either.
  window.history.pushState(null, "", "/forum?view=unread");
  expect(takeSsr("forum.threads.list", { view: "unread" })).toBeNull();
  });

it("ssr element removed after read", () =>
  {
  const element = document.createElement("script");
  element.type = "application/json";
  element.id = "ovms-ssr";
  element.textContent = JSON.stringify({ path: "/", ops: {} });
  document.body.appendChild(element);
  expect(document.getElementById("ovms-ssr")).not.toBeNull();
  readSsrBlock();
  expect(document.getElementById("ovms-ssr")).toBeNull();
  // A later read finds nothing: the block was taken once.
  readSsrBlock();
  expect(takeSsr("forum.categories.list", {})).toBeNull();
  });

it("bad ssr json ignored", () =>
  {
  const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
  injectSsr("{ not json");
  expect(warn).toHaveBeenCalled();
  expect(document.getElementById("ovms-ssr")).toBeNull();
  expect(takeSsr("forum.threads.list", {})).toBeNull();
  // A block of the wrong shape is ignored the same way.
  injectSsr({ hello: "world" });
  expect(warn).toHaveBeenCalledTimes(2);
  expect(takeSsr("forum.threads.list", {})).toBeNull();
  });

it("signed in visitor fetches normally", () =>
  {
  window.history.pushState(null, "", "/forum?view=unread");
  injectSsr(
    {
    path: "/forum?view=unread",
    ops:
      {
      "forum.threads.list": { params: { view: "unread" }, result: THREADS_RESULT },
      },
    });
  setSsrVisitorSignedIn(true);
  // The block is the anonymous answer: a signed-in visitor never takes
  // it, whatever the params.
  expect(takeSsr("forum.threads.list", { view: "unread" })).toBeNull();
  });

it("the forum lists read the ssr answer without a fetch", async () =>
  {
  window.history.pushState(null, "", "/forum?view=unread");
  injectSsr(
    {
    path: "/forum?view=unread",
    ops:
      {
      "forum.categories.list": { params: {}, result: CATEGORIES_RESULT },
      "forum.threads.list": { params: { view: "unread" }, result: THREADS_RESULT },
      },
    });
  const threads = await listThreads({ view: "unread" });
  expect(rest).not.toHaveBeenCalled();
  expect(threads.items[0]?.title).toBe("Leaf: winter tyres and range — nästan 20 % mindre");
  expect(threads.items[0]?.authorName).toBe("Renée Köhler");
  expect(threads.items[0]?.unread).toBeNull();
  const categories = await listCategories();
  expect(rest).not.toHaveBeenCalled();
  expect(categories[0]?.slug).toBe("nissan-leaf");
  expect(categories[0]?.threadCount).toBe(41);
  });

it("the thread page reads the ssr answer without a fetch", async () =>
  {
  window.history.pushState(null, "", "/forum/t/12/leaf-winter-tyres");
  injectSsr(
    {
    path: "/forum/t/12/leaf-winter-tyres",
    ops:
      {
      "forum.thread.get": { params: { thread_id: 12 }, result: THREAD_VIEW_RESULT },
      },
    });
  const view = await getThread(12);
  expect(rest).not.toHaveBeenCalled();
  expect(view.thread.title).toBe("Leaf: winter tyres and range — nästan 20 % mindre");
  expect(view.posts.total).toBe(4);
  // The `can` of the anonymous reader: the signed-in page refetches.
  expect(view.canReply).toBe(false);
  expect(view.replyBlocked).toBe("sign_in");
  });

it("a signed-in forum read fetches with the credential", async () =>
  {
  window.history.pushState(null, "", "/forum?view=unread");
  injectSsr(
    {
    path: "/forum?view=unread",
    ops:
      {
      "forum.threads.list": { params: { view: "unread" }, result: THREADS_RESULT },
      },
    });
  setSsrVisitorSignedIn(true);
  const signedIn = JSON.parse(JSON.stringify(THREADS_RESULT)) as { items: Array<Record<string, unknown>> };
  signedIn.items[0].unread = 2;
  signedIn.items[0].following = true;
  rest.mockResolvedValue(signedIn);
  const threads = await listThreads({ view: "unread" });
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads?view=unread");
  // The fetched answer, not the anonymous block.
  expect(threads.items[0]?.unread).toBe(2);
  expect(threads.items[0]?.following).toBe(true);
  });
