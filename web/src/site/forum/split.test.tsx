// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useState } from "react";
import type { ForumView, Place } from "../../router";
import { href, parsePath } from "../../router";
import { Forum } from "./index";

// Round w5 (stage 6, SPEC §26.10): the forum split view — at 1100 px and
// up a thread page shares one layout with the list it came from, the
// address carrying `from=`; below that the old list-page-then-thread-page
// behaviour. j/k move in the list, Enter opens. `rest` is mocked.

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
  // jsdom's default width is below the split point.
  window.innerWidth = 1024;
  window.history.pushState(null, "", "/");
  });

// A tiny parent that owns the forum place, so `go` navigates in the test.
function Harness({ initial, signedIn, onNavigate }: {
  initial: ForumView;
  signedIn: boolean;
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
  return <Forum at={at} signedIn={signedIn} go={go} />;
  }

// Render the Forum at a forum place, signed in or out.
function renderForum(at: ForumView, signedIn: boolean, onNavigate?: (place: Place) => void)
  {
  return render(<Harness initial={at} signedIn={signedIn} onNavigate={onNavigate} />);
  }

// A wire-shaped thread list row with overridable fields.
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
    following: null,
    first_unread_post_id: null,
    ...overrides,
    };
  }

// A wire-shaped post with overridable fields.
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

// One forum.thread.view answer: the thread, its first page of posts,
// the `can` flags and the read position.
function threadView(overrides: Record<string, unknown> = {})
  {
  return {
    thread: threadRow(),
    posts: { items: [postRow(101), postRow(102)], page: 1, page_size: 25, total: 2 },
    can: { reply: true, moderate: false },
    last_read_post_id: 101,
    first_unread_post_id: null,
    ...overrides,
    };
  }

// The Latest list the split view's left pane reads, and the thread read.
function mockSplit(threads: Record<string, unknown>[] = [])
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/threads/12")
      {
      return Promise.resolve(threadView());
      }
    if (path === "/api/v2/forum/threads/13")
      {
      return Promise.resolve(threadView({ thread: threadRow({ id: 13, slug: "leaf-battery" }), posts: { items: [postRow(201)], page: 1, page_size: 25, total: 1 } }));
      }
    if (path === "/api/v2/forum/threads")
      {
      return Promise.resolve({ items: threads, page: 1, page_size: 50, total: threads.length });
      }
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [] });
      }
    return Promise.resolve({});
    });
  }

const LIST_ROWS =
  [
  threadRow(),
  threadRow({ id: 13, slug: "leaf-battery", title: "Leaf battery questions", last_post_at: "2026-12-19T10:00:00Z" }),
  threadRow({ id: 14, slug: "ami-charging", title: "Charging a Citroën Ami", last_post_at: "2026-12-19T11:00:00Z" }),
  ];

// At 1100 px and up the thread page shares one layout with the list:
// list on the left (about 40 %), thread on the right.
it("split view at 1100 opens thread beside list", async () =>
  {
  window.innerWidth = 1100;
  mockSplit(LIST_ROWS);
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" }, true);
  const split = await waitFor(() =>
    {
    const node = container.querySelector("[data-split-view]");
    expect(node).toBeTruthy();
    return node as HTMLElement;
    });
  // The left pane holds the list the address names; the right pane the
  // thread.
  const rows = [...container.querySelectorAll("[data-split-row]")];
  expect(rows.length).toBe(3);
  expect(rows[0]!.getAttribute("aria-current")).toBe("page");
  expect(within(split).getByRole("heading", { name: "Charging stops at 80 percent" })).toBeTruthy();
  // The list is the narrower pane.
  const listPane = container.querySelector("[data-split-list]") as HTMLElement;
  expect(listPane.className).toContain("w-[40%]");
  // The rows link with the list named.
  expect(rows[1]!.getAttribute("href")).toBe("/forum/t/13/leaf-battery?from=latest");
  });

// The address keeps `from=`, so a reload rebuilds both panes: the left
// pane reads the list the address names, not the thread's category.
it("split view keeps list on reload with from", async () =>
  {
  expect(parsePath("/forum/t/12/charging-stops-at-80?from=latest"))
    .toEqual({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" } });
  expect(href({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" } }))
    .toBe("/forum/t/12/charging-stops-at-80?from=latest");
  expect(parsePath("/forum/t/12/charging-stops-at-80?post=205&from=following"))
    .toEqual({ name: "forum", at: { view: "thread", id: 12, slug: "charging-stops-at-80", post: 205, from: "following" } });
  window.innerWidth = 1200;
  mockSplit(LIST_ROWS);
  renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" }, true);
  await screen.findByRole("heading", { name: "Charging stops at 80 percent" });
  // The left pane fetched the named list, not a category list.
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/threads"));
  expect(rest.mock.calls.some((call) => String(call[1]).startsWith("/api/v2/forum/threads?category="))).toBe(false);
  });

// Below 1100 px there is no split: a thread page as before, and the
// list operation of the left pane is never called.
it("narrow viewport navigates to thread page", async () =>
  {
  window.innerWidth = 1099;
  mockSplit(LIST_ROWS);
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" }, true);
  await screen.findByText(/Post 101/, { selector: "[data-post-html] p" });
  expect(container.querySelector("[data-split-view]")).toBeNull();
  expect(container.querySelector("[data-post-id=\"101\"]")).toBeTruthy();
  expect(rest.mock.calls.some((call) => call[1] === "/api/v2/forum/threads")).toBe(false);
  });

// Keyboard: j moves the selection down the list, k up, Enter opens the
// selected thread in the right pane.
it("j k enter in split list", async () =>
  {
  window.innerWidth = 1200;
  mockSplit(LIST_ROWS);
  const navigated: Place[] = [];
  const { container } = renderForum({ view: "thread", id: 12, slug: "charging-stops-at-80", from: "latest" }, true, (place) => navigated.push(place));
  const pane = await waitFor(() =>
    {
    const node = container.querySelector("[data-split-list-pane]");
    expect(node).toBeTruthy();
    return node as HTMLElement;
    });
  // The selection starts on the open thread's row.
  expect(container.querySelectorAll("[data-cursor]")[0]!.getAttribute("data-split-row")).toBe("12");
  fireEvent.keyDown(pane, { key: "j" });
  expect(container.querySelector("[data-cursor]")!.getAttribute("data-split-row")).toBe("13");
  fireEvent.keyDown(pane, { key: "j" });
  expect(container.querySelector("[data-cursor]")!.getAttribute("data-split-row")).toBe("14");
  // k moves back up.
  fireEvent.keyDown(pane, { key: "k" });
  expect(container.querySelector("[data-cursor]")!.getAttribute("data-split-row")).toBe("13");
  fireEvent.keyDown(pane, { key: "k" });
  fireEvent.keyDown(pane, { key: "k" });
  expect(container.querySelector("[data-cursor]")!.getAttribute("data-split-row")).toBe("12");
  // Enter opens the selected thread: the route changes with the list
  // named, so the left pane keeps its place.
  fireEvent.keyDown(pane, { key: "j" });
  fireEvent.keyDown(pane, { key: "Enter" });
  expect(navigated).toContainEqual({ name: "forum", at: { view: "thread", id: 13, slug: "leaf-battery", from: "latest" } });
  });
