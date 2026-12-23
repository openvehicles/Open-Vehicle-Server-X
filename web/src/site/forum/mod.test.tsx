// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { useState } from "react";
import { ApiError } from "../../rpc";
import { href, parsePath, type ForumView, type Place } from "../../router";
import { excerptOf } from "./mod";
import { Forum } from "./index";

// The moderation pages, `/forum/mod` (SPEC §26.7, "Moderation built
// now"): the review queue and the reports, against the contract of the
// moderation block ("Moderation built now", before section 27). `rest`
// is mocked; the parallel server round implements the operations.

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

// The review queue's Edit box mounts the shared Markdown editor through
// a lazy chunk (`BodyEditor`, SPEC 26.12 "Editor"). The first import of
// that chunk can outlast a query's poll window when the suite runs
// beside the cargo gates (the w3 full-suite runs tripped the keyboard
// test exactly there), so the module is loaded here — before any test's
// assertion window — and the tests observe the editor box, not the
// module load.
beforeAll(async () =>
  {
  await import("@/components/markdown-editor");
  });

// A tiny parent that owns the forum place, so `go` navigates in the test
// the way the site frame does.
function Harness({ initial, signedIn, admin, moderator, onNavigate }: {
  initial: ForumView;
  signedIn: boolean;
  admin?: boolean;
  moderator?: boolean;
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
  return <Forum at={at} signedIn={signedIn} admin={admin} moderator={moderator} go={go} />;
  }

// Render the Forum at a moderation place, moderator by default; signed
// in unless both flags are off.
function renderMod(at: ForumView, moderator = true, admin = false, onNavigate?: (place: Place) => void)
  {
  return render(<Harness initial={at} signedIn={moderator || admin} admin={admin} moderator={moderator} onNavigate={onNavigate} />);
  }

// A wire-shaped post with overridable fields.
function postRow(id: number, overrides: Record<string, unknown> = {})
  {
  return {
    id,
    thread_id: 12,
    thread_slug: "charging-stops-at-80",
    kind: "post",
    author_name: "spammer",
    author: "spammer",
    author_avatar: null,
    html: `<p>Post ${id} promising free chargers.</p>`,
    created_at: "2026-12-19T08:30:00Z",
    edited_at: null,
    edited_by: null,
    edited_by_other: false,
    hidden: false,
    attachments: [],
    ...overrides,
    };
  }

// One forum.review.next answer: the post, its thread, the post before
// it, the remaining count and the author facts.
function reviewAnswer(overrides: Record<string, unknown> = {})
  {
  return {
    post: postRow(101),
    thread:
      {
      id: 12,
      slug: "charging-stops-at-80",
      title: "Charging stops at 80 percent",
      category: { id: 3, slug: "charging", title: "Charging" },
      },
    previous: postRow(100, { author_name: "demo", author: "demo", html: "<p>The post before it.</p>" }),
    remaining: 3,
    author: { joined_at: "2026-12-18T10:00:00Z", post_count: 7 },
    ...overrides,
    };
  }

// One open report: the reported post, its thread, reporter and reason.
function reportRow(id: number, overrides: Record<string, unknown> = {})
  {
  return {
    id,
    post: postRow(101, { author_name: "bob", author: "bob" }),
    thread: { id: 12, slug: "charging-stops-at-80", title: "Charging stops at 80 percent" },
    reporter: "carol",
    reason: "Advertising",
    created_at: "2026-12-19T09:00:00Z",
    resolved_by: null,
    resolved_at: null,
    ...overrides,
    };
  }

// ── The gate ─────────────────────────────────────────────────────────

it("moderation pages are not found for non-moderators", async () =>
  {
  const first = renderMod({ view: "mod", tab: "review" }, false);
  expect(await screen.findByText("Not found")).toBeTruthy();
  first.unmount();
  renderMod({ view: "mod", tab: "reports" }, false);
  expect(await screen.findByText("Not found")).toBeTruthy();
  // No moderation call went out (the forum notice's categories read of
  // SPEC 26.14 is not one).
  const moderation = rest.mock.calls.filter((call) =>
    String(call[1]).startsWith("/api/v2/forum/mod")
    || String(call[1]).startsWith("/api/v2/forum/review")
    || String(call[1]).startsWith("/api/v2/forum/reports"));
  expect(moderation).toEqual([]);
  });

it("review queue answers not found when the server refuses the moderator", async () =>
  {
  rest.mockImplementation(() => Promise.reject(new ApiError({ title: "Forbidden", status: 403, detail: "No.", code: "forbidden" })));
  renderMod({ view: "mod", tab: "review" });
  expect(await screen.findByText("Not found")).toBeTruthy();
  });

// ── Review queue ─────────────────────────────────────────────────────

it("review queue shows one post with thread, category and the previous post muted", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      return Promise.resolve(reviewAnswer());
      }
    return Promise.resolve({});
    });
  const { container } = renderMod({ view: "mod", tab: "review" });
  // Thread title, as a link to the thread at the post, and the category.
  const title = await screen.findByRole("link", { name: "Charging stops at 80 percent" });
  expect(title.getAttribute("href")).toContain("/forum/t/12/charging-stops-at-80");
  expect(screen.getByText("Charging", { selector: "[data-review-category]" })).toBeTruthy();
  // The previous post is there and muted.
  const previous = container.querySelector("[data-review-previous]") as HTMLElement;
  expect(previous).toBeTruthy();
  expect(previous.className).toContain("opacity-60");
  expect(within(previous).getByText("The post before it.")).toBeTruthy();
  // The post itself, rendered from the server's HTML.
  expect(screen.getByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" })).toBeTruthy();
  // N left (SPEC §26.7 "No mail": the count next to the report count).
  expect(screen.getByText("3 left", { selector: "[data-review-remaining]" })).toBeTruthy();
  // Search engines look away (SPEC §26.3).
  const meta = document.head.querySelector<HTMLMetaElement>('meta[name="robots"]');
  expect(meta?.content).toBe("noindex");
  });

it("ok and next marks the post and loads the next", async () =>
  {
  let calls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      calls += 1;
      return Promise.resolve(calls === 1 ? reviewAnswer() : reviewAnswer({ post: postRow(102), previous: null, remaining: 2 }));
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  await userEvent.click(screen.getByRole("button", { name: "OK and next" }));
  // The mark, then the next post with `after` = the id just handled.
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/101"));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101"));
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  expect(screen.getByText("2 left", { selector: "[data-review-remaining]" })).toBeTruthy();
  });

it("keyboard j and enter are ok and next, typing is not", async () =>
  {
  let nextCalls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      nextCalls += 1;
      return Promise.resolve(reviewAnswer({ post: postRow(100 + nextCalls, { body: "Markdown body." }), previous: null }));
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  // `j` advances like the button.
  await userEvent.keyboard("j");
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/101"));
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  // Enter advances too.
  await userEvent.keyboard("{Enter}");
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/102"));
  await screen.findByText(/Post 103/, { selector: "[data-review-post] [data-post-html] p" });
  // Typing never advances: in the editor, `j` is text.
  await userEvent.click(screen.getByRole("button", { name: "Edit" }));
  const body = await screen.findByLabelText("Body");
  rest.mockClear();
  await userEvent.type(body, "j");
  expect(rest).not.toHaveBeenCalledWith("POST", "/api/v2/forum/review/103");
  });

it("hide marks the post reviewed and moves on", async () =>
  {
  let nextCalls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      nextCalls += 1;
      return Promise.resolve(reviewAnswer({ post: postRow(100 + nextCalls) }));
      }
    if (path === "/api/v2/forum/posts/101/moderate")
      {
      return Promise.resolve(postRow(101, { hidden: true }));
      }
    return Promise.resolve({});
    });
  const { container } = renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  const actions = container.querySelector("[data-review-actions]") as HTMLElement;
  await userEvent.click(within(actions).getByRole("button", { name: "Hide" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/posts/101/moderate", { action: "hide" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/101"));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101"));
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  });

it("lock thread marks the post reviewed and moves on", async () =>
  {
  let nextCalls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      nextCalls += 1;
      return Promise.resolve(reviewAnswer({ post: postRow(100 + nextCalls) }));
      }
    if (path === "/api/v2/forum/threads/12/moderate")
      {
      return Promise.resolve({ id: 12, slug: "charging-stops-at-80", title: "Charging stops at 80 percent", category: { id: 3, slug: "charging", title: "Charging" }, author_name: "demo", author: "demo", created_at: "2026-12-18T08:30:00Z", last_post_at: "2026-12-19T08:30:00Z", post_count: 2, pinned: false, locked: true, hidden: false, unread: null, following: null });
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  await userEvent.click(screen.getByRole("button", { name: "Lock thread" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/threads/12/moderate", { action: "lock" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/101"));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101"));
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  });

it("edit saves the post without marking it reviewed", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      return Promise.resolve(reviewAnswer({ post: postRow(101, { body: "Old body." }) }));
      }
    if (method === "PATCH" && path === "/api/v2/forum/posts/101")
      {
      return Promise.resolve(postRow(101, { html: "<p>New body.</p>", body: "New body.", edited_at: "2026-12-20T08:00:00Z", edited_by: "mod" }));
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  await userEvent.click(screen.getByRole("button", { name: "Edit" }));
  const body = await screen.findByLabelText("Body");
  await userEvent.clear(body);
  await userEvent.type(body, "New body.");
  await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("PATCH", "/api/v2/forum/posts/101", { body: "New body." }, undefined, "application/merge-patch+json"));
  await screen.findByText(/New body\./, { selector: "[data-review-post] [data-post-html] p" });
  // Edit never marks (SPEC §26.7).
  expect(rest).not.toHaveBeenCalledWith("POST", "/api/v2/forum/review/101");
  expect(rest).not.toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101");
  });

it("mute author offers the four durations and posts the mute", async () =>
  {
  let nextCalls = 0;
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      nextCalls += 1;
      return Promise.resolve(reviewAnswer({ post: postRow(100 + nextCalls) }));
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  await userEvent.click(screen.getByRole("button", { name: "Mute author" }));
  const dialog = await screen.findByRole("dialog");
  const choices = within(dialog).getAllByRole("button").filter((button) => (button as HTMLElement).dataset.muteChoice !== undefined) as HTMLElement[];
  expect(choices.map((choice) => choice.dataset.muteChoice)).toEqual(["1d", "1w", "1mo", "forever"]);
  // A choice is the confirmation: it mutes and moves on.
  await userEvent.click(within(dialog).getByRole("button", { name: "1 week" }));
  await waitFor(() =>
    {
    const mute = rest.mock.calls.find((call) => call[0] === "POST" && String(call[1]).startsWith("/api/v2/forum/users/spammer/mute"));
    expect(mute).toBeDefined();
    const until = Date.parse((mute?.[2] as { until: string }).until);
    const week = Date.now() + 7 * 86_400_000;
    expect(Math.abs(week - until)).toBeLessThan(60_000);
    });
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/review/101"));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101"));
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  // The forever mute is a null `until`.
  await userEvent.click(screen.getByRole("button", { name: "Mute author" }));
  await userEvent.click(await screen.findByRole("button", { name: "Forever" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/users/spammer/mute", { until: null }));
  });

it("delete as spammer shows the preview counts and needs the typed username", async () =>
  {
  let nextCalls = 0;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      nextCalls += 1;
      return Promise.resolve(reviewAnswer({ post: postRow(100 + nextCalls) }));
      }
    if (method === "GET" && path === "/api/v2/forum/users/spammer/spam")
      {
      return Promise.resolve({ threads: 4, posts: 31, tickets: 2 });
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  await userEvent.click(screen.getByRole("button", { name: "Delete as spammer" }));
  const dialog = await screen.findByRole("dialog");
  // The confirmation shows how many posts go (SPEC §26.7).
  await waitFor(() => expect(dialog.querySelector("[data-spam-counts]")).toBeTruthy());
  const counts = dialog.querySelector("[data-spam-counts]") as HTMLElement;
  expect(counts.textContent).toContain("4 threads");
  expect(counts.textContent).toContain("31 posts");
  expect(counts.textContent).toContain("2 tickets");
  // The confirm waits for the typed username.
  const confirm = within(dialog).getByRole("button", { name: "Delete as spammer" });
  expect((confirm as HTMLButtonElement).disabled).toBe(true);
  await userEvent.type(within(dialog).getByLabelText("Type spammer to confirm"), "spam");
  expect((confirm as HTMLButtonElement).disabled).toBe(true);
  await userEvent.type(within(dialog).getByLabelText("Type spammer to confirm"), "mer");
  expect((confirm as HTMLButtonElement).disabled).toBe(false);
  await userEvent.click(confirm);
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/users/spammer/spam", { confirm: true }));
  // The queue moves straight on past the deleted post (the account and
  // the post are gone; no mark is sent).
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/review/next?after=101"));
  expect(rest).not.toHaveBeenCalledWith("POST", "/api/v2/forum/review/101");
  await screen.findByText(/Post 102/, { selector: "[data-review-post] [data-post-html] p" });
  });

it("empty review queue says nothing to review with 0 left", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      return Promise.resolve({ post: null, remaining: 0 });
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" });
  expect(await screen.findByText("Nothing to review.")).toBeTruthy();
  expect(screen.getByText("0 left", { selector: "[data-review-remaining]" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "OK and next" })).toBeNull();
  });

// The author card (SPEC §26.7): the author with the join date for an
// admin, whose `user.get` can read it. A plain moderator sees the card
// without the facts.
it("review author card shows the join date for an admin", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path.startsWith("/api/v2/forum/review/next"))
      {
      return Promise.resolve(reviewAnswer());
      }
    return Promise.resolve({});
    });
  renderMod({ view: "mod", tab: "review" }, true, true);
  await screen.findByText(/Post 101/, { selector: "[data-review-post] [data-post-html] p" });
  const card = (await screen.findByText(/joined/, { selector: "[data-review-author] *" })).closest("[data-review-author]") as HTMLElement;
  expect(card).toBeTruthy();
  // The facts come from the review answer (`author`), for moderators too.
  expect(card.textContent).toContain("7 posts");
  });

// ── Reports ──────────────────────────────────────────────────────────

it("reports list shows rows with resolve and hide post", async () =>
  {
  let hidden = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (path === "/api/v2/forum/reports?status=open")
      {
      return Promise.resolve(
        {
        items: [reportRow(5, { post: postRow(101, { hidden }) }), reportRow(6, { post: postRow(102, { author_name: "carol", author: "carol", html: "<p>Second reported post.</p>" }) })],
        page: 1,
        page_size: 50,
        total: 2,
        });
      }
    if (method === "POST" && path === "/api/v2/forum/reports/5/resolve")
      {
      return Promise.resolve(null);
      }
    if (method === "POST" && path === "/api/v2/forum/posts/102/moderate")
      {
      hidden = true;
      return Promise.resolve(postRow(102, { hidden: true }));
      }
    return Promise.resolve({});
    });
  const { container } = renderMod({ view: "mod", tab: "reports" });
  const rows = await waitFor(() =>
    {
    const found = container.querySelectorAll("[data-report-row]");
    expect(found.length).toBe(2);
    return Array.from(found) as HTMLElement[];
    });
  // The row: excerpt, thread link, reporter, reason, time.
  expect(within(rows[0]!).getByText("Post 101 promising free chargers.")).toBeTruthy();
  expect(within(rows[0]!).getByRole("link", { name: "Charging stops at 80 percent" })).toBeTruthy();
  expect(within(rows[0]!).getByText("carol")).toBeTruthy();
  expect(within(rows[0]!).getByText("Advertising")).toBeTruthy();
  // Resolve clears the row (the list reloads).
  await userEvent.click(within(rows[0]!).getByRole("button", { name: "Resolve" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/reports/5/resolve"));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/reports?status=open"));
  // Hide post hides the reported post.
  await userEvent.click(within(rows[1]!).getByRole("button", { name: "Hide post" }));
  await waitFor(() => expect(rest).toHaveBeenCalledWith("POST", "/api/v2/forum/posts/102/moderate", { action: "hide" }));
  });

it("reports page with the page control in the url", async () =>
  {
  const navigated: Place[] = [];
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/reports?status=open")
      {
      return Promise.resolve({ items: [reportRow(5)], page: 1, page_size: 50, total: 60 });
      }
    if (path === "/api/v2/forum/reports?status=open&page=2")
      {
      return Promise.resolve({ items: [reportRow(9)], page: 2, page_size: 50, total: 60 });
      }
    return Promise.resolve({});
    });
  const { container } = renderMod({ view: "mod", tab: "reports" }, true, false, (place) => navigated.push(place));
  expect(await screen.findByText("Showing 1–1 of 60")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Go to page 2" }));
  await waitFor(() => expect(container.querySelector('[data-report-row="9"]')).toBeTruthy());
  expect(rest).toHaveBeenCalledWith("GET", "/api/v2/forum/reports?status=open&page=2");
  expect(navigated.some((place) => place.name === "forum" && place.at.view === "mod" && place.at.tab === "reports" && place.at.page === 2)).toBe(true);
  });

it("resolving the last report on a later page steps back one page", async () =>
  {
  const navigated: Place[] = [];
  let resolved = false;
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "POST" && path === "/api/v2/forum/reports/9/resolve")
      {
      resolved = true;
      return Promise.resolve(null);
      }
    if (path === "/api/v2/forum/reports?status=open&page=2")
      {
      const items = resolved ? [] : [reportRow(9)];
      return Promise.resolve({ items, page: 2, page_size: 50, total: items.length });
      }
    return Promise.resolve({});
    });
  const { container } = renderMod({ view: "mod", tab: "reports", page: 2 }, true, false, (place) => navigated.push(place));
  const row = await waitFor(() =>
    {
    const found = container.querySelector("[data-report-row]");
    expect(found).toBeTruthy();
    return found as HTMLElement;
    });
  await userEvent.click(within(row).getByRole("button", { name: "Resolve" }));
  await waitFor(() => expect(navigated.some((place) => place.name === "forum" && place.at.view === "mod" && place.at.tab === "reports" && place.at.page === 1)).toBe(true));
  });

// ── Forum header ─────────────────────────────────────────────────────

// A minimal wire-shaped category for the forum header tests.
function categoryRow()
  {
  return {
    id: 1,
    parent_id: null,
    slug: "general",
    title: "General",
    description: "",
    description_html: "",
    position: 0,
    read_only: false,
    thread_count: 1,
    post_count: 2,
    latest: null,
    following: null,
    };
  }

it("forum index shows the moderation button with counts for a moderator", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path === "/api/v2/forum/mod/counts")
      {
      return Promise.resolve({ review: 2, reports: 1 });
      }
    return Promise.resolve({});
    });
  // A moderator sees the button with both counts. The badge labels ride
  // in the accessible name, so the match is on the word Moderation.
  const moderator = renderMod({ view: "index", tab: "categories" }, true);
  const button = await screen.findByRole("button", { name: /Moderation/ });
  expect(button.querySelector("[data-mod-count-review]")?.textContent).toBe("2");
  expect(button.querySelector("[data-mod-count-reports]")?.textContent).toBe("1");
  await userEvent.click(button);
  await screen.findByText("Nothing to review.");
  moderator.unmount();
  // A plain user does not.
  cleanup();
  rest.mockClear();
  renderMod({ view: "index", tab: "categories" }, false);
  await screen.findByRole("link", { name: "General" });
  expect(screen.queryByRole("button", { name: "Moderation" })).toBeNull();
  expect(rest).not.toHaveBeenCalledWith("GET", "/api/v2/forum/mod/counts");
  });

it("moderation counts refresh on window focus", async () =>
  {
  let counts = { review: 2, reports: 1 };
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [categoryRow()] });
      }
    if (path === "/api/v2/forum/mod/counts")
      {
      return Promise.resolve(counts);
      }
    return Promise.resolve({});
    });
  renderMod({ view: "index", tab: "categories" }, true);
  const button = await screen.findByRole("button", { name: /Moderation/ });
  expect(button.querySelector("[data-mod-count-review]")?.textContent).toBe("2");
  counts = { review: 5, reports: 0 };
  window.dispatchEvent(new Event("focus"));
  await waitFor(() => expect(screen.getByRole("button", { name: /Moderation/ }).querySelector("[data-mod-count-review]")?.textContent).toBe("5"));
  });

// ── Routes ───────────────────────────────────────────────────────────

it("mod routes parse and serialize", () =>
  {
  expect(parsePath("/forum/mod")).toEqual({ name: "forum", at: { view: "mod", tab: "review", page: undefined } });
  expect(parsePath("/forum/mod/review")).toEqual({ name: "forum", at: { view: "mod", tab: "review", page: undefined } });
  expect(parsePath("/forum/mod/reports")).toEqual({ name: "forum", at: { view: "mod", tab: "reports", page: undefined } });
  expect(parsePath("/forum/mod/reports?page=3")).toEqual({ name: "forum", at: { view: "mod", tab: "reports", page: 3 } });
  // `/forum/mod` parses to the review tab; the canonical address of the
  // tab is `/forum/mod/review`.
  expect(href({ name: "forum", at: { view: "mod", tab: "review" } })).toBe("/forum/mod/review");
  expect(href({ name: "forum", at: { view: "mod", tab: "reports" } })).toBe("/forum/mod/reports");
  expect(href({ name: "forum", at: { view: "mod", tab: "reports", page: 2 } })).toBe("/forum/mod/reports?page=2");
  });

// The report row's excerpt: the server's HTML flattened to one plain
// line and cut.
it("report excerpt flattens the html and cuts long posts", () =>
  {
  expect(excerptOf("<p>Hello <strong>world</strong>.</p>")).toBe("Hello world.");
  const long = "x".repeat(200);
  expect(excerptOf(`<p>${long}</p>`).length).toBe(140);
  expect(excerptOf(`<p>${long}</p>`).endsWith("…")).toBe(true);
  expect(excerptOf(null)).toBe("");
  });
