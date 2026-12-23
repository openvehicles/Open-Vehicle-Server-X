// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ApiError, type Json } from "../../rpc";
import { Forum } from "./index";
import { childrenOf, deleteBlockReason, depthOf, descendantIds, slugify } from "./admin";
import type { Category } from "./api";
import type { ForumView, Place } from "../../router";

// The forum admin page (SPEC §26.12 "Forum admin"): the tree, the create/
// edit dialog, delete with its disabled reason, and the reorder and
// re-parent calls. The drag gestures ride @dnd-kit; the tests drive the
// keyboard alternatives (Move up / Move down, the Parent select), which
// make the same API calls.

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
  });

// Renders the Forum app at a forum place as a signed-in user, collecting the places navigated to.
function Harness({ initial, admin }: { initial: ForumView; admin: boolean })
  {
  const navigated: Place[] = [];
  return (
    <Forum
    at={initial}
    signedIn
    admin={admin}
    go={(place) => navigated.push(place)}
    />
    );
  }

// A wire-shaped Category row with overridable fields.
function category(overrides: Record<string, Json> = {}): Category
  {
  const row =
    {
    id: 1,
    parent_id: null,
    slug: "vehicle-support",
    title: "Vehicle Support",
    description: "",
    description_html: "",
    position: 0,
    read_only: false,
    thread_count: 4,
    post_count: 20,
    latest: null,
    following: null,
    ...overrides,
    };
  return row as unknown as Category;
  }

const TREE: Category[] =
  [
  category({ id: 1, parentId: null, slug: "vehicle-support", title: "Vehicle Support", threadCount: 4, position: 0 }),
  category({ id: 2, parentId: 1, slug: "nissan-leaf", title: "Nissan Leaf", threadCount: 2, position: 0 }),
  category({ id: 3, parentId: 1, slug: "renault-twizy", title: "Renault Twizy", threadCount: 2, position: 1 }),
  category({ id: 4, parentId: null, slug: "off-topic", title: "Off Topic", threadCount: 0, position: 1 }),
  ];

// The GET /api/v2/forum/categories answer built from TREE, in wire snake_case.
function treeAnswer(): Json
  {
  return { items: TREE.map((item) =>
    ({
    id: item.id,
    parent_id: item.parentId,
    slug: item.slug,
    title: item.title,
    description: item.description,
    description_html: item.descriptionHtml,
    position: item.position,
    read_only: item.readOnly,
    thread_count: item.threadCount,
    post_count: item.postCount,
    latest: null,
    following: null,
    })) } as unknown as Json;
  }

it("non-admin reads the admin page as not found", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={false} />);
  expect(await screen.findByText("Not found")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "New category" })).toBeNull();
  });

it("the tree shows name, slug, thread count, the read-only badge and the row actions", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: [category({ id: 9, slug: "announcements", title: "Announcements", thread_count: 7, read_only: true })] });
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  expect(await screen.findByText("Announcements")).toBeTruthy();
  expect(screen.getByText(/announcements · 7 threads/)).toBeTruthy();
  expect(document.querySelector("[data-read-only]")).toBeTruthy();
  expect(screen.getByRole("button", { name: `Edit ${"Announcements"}` })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Add child under Announcements" })).toBeTruthy();
  });

it("delete is disabled with the reason while threads or children remain", async () =>
  {
  rest.mockImplementation((_method: string, path: string) =>
    {
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Vehicle Support");
  // Threads first: the parent has 4.
  const withThreads = screen.getByRole("button", { name: "Delete Vehicle Support — 4 threads still in this category" }) as HTMLButtonElement;
  expect(withThreads.disabled).toBe(true);
  // Children: Off Topic has none of either, so its Delete is live.
  const empty = screen.getByRole("button", { name: "Delete Off Topic" }) as HTMLButtonElement;
  expect(empty.disabled).toBe(false);
  // A child row's delete names its own threads.
  const child = screen.getByRole("button", { name: "Delete Nissan Leaf — 2 threads still in this category" }) as HTMLButtonElement;
  expect(child.disabled).toBe(true);
  // Deleting the empty one confirms, calls DELETE and reloads the tree.
  const user = userEvent.setup();
  await user.click(empty);
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("Delete Off Topic?")).toBeTruthy();
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "DELETE" && path === "/api/v2/forum/admin/categories/4")
      {
      return Promise.resolve(null);
      }
    if (path === "/api/v2/forum/categories")
      {
      return Promise.resolve({ items: TREE.filter((item) => item.id !== 4).map((item) =>
        ({
        id: item.id, parent_id: item.parentId, slug: item.slug, title: item.title, description: "", description_html: "", position: item.position, read_only: false, thread_count: item.threadCount, post_count: 0, latest: null, following: null,
        })) });
      }
    return Promise.resolve({});
    });
  await user.click(within(dialog).getByRole("button", { name: "Delete" }));
  await waitFor(() =>
    {
    expect(rest.mock.calls.some((call) => call[0] === "DELETE" && call[1] === "/api/v2/forum/admin/categories/4")).toBe(true);
    });
  });

it("create posts the contract body with a generated slug", async () =>
  {
  const created: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    if (method === "POST" && path === "/api/v2/forum/admin/categories")
      {
      created.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve(category({ id: 5, slug: "new-cat", title: "New Cat" }));
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Vehicle Support");
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "New category" }));
  const dialog = screen.getByRole("dialog");
  await user.type(within(dialog).getByLabelText("Name"), "New Cat");
  // The slug generated itself from the name while untouched.
  expect((within(dialog).getByLabelText("Slug") as HTMLInputElement).value).toBe("new-cat");
  await user.click(within(dialog).getByRole("button", { name: "Create" }));
  await waitFor(() => expect(created[0]).toBeDefined());
  expect(created[0]?.title).toBe("New Cat");
  expect(created[0]?.slug).toBe("new-cat");
  expect(created[0]?.parent_id).toBeNull();
  });

it("editing moves a category with the Parent select and sends the patch", async () =>
  {
  const patches: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    if (method === "PATCH" && path === "/api/v2/forum/admin/categories/4")
      {
      patches.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve(category({ id: 4, parent_id: 1 }));
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Off Topic");
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Edit Off Topic" }));
  const dialog = screen.getByRole("dialog");
  // The parent select offers the tree by name, indented, and never the
  // category itself or its descendants.
  await user.click(within(dialog).getByLabelText("Parent"));
  expect(await screen.findByRole("option", { name: "Vehicle Support" })).toBeTruthy();
  await user.click(screen.getByRole("option", { name: "Vehicle Support" }));
  await user.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(patches[0]).toBeDefined());
  expect(patches[0]?.parent_id).toBe(1);
  });

it("Move up and Move down reorder the sibling list", async () =>
  {
  const reorders: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    if (method === "POST" && path === "/api/v2/forum/admin/categories/reorder")
      {
      reorders.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve(null);
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Vehicle Support");
  const user = userEvent.setup();
  // Renault Twizy is the second child of Vehicle Support; moving it up
  // swaps the two.
  await user.click(screen.getByRole("button", { name: "Move Renault Twizy up" }));
  await waitFor(() => expect(reorders[0]).toBeDefined());
  expect(reorders[0]?.parent_id).toBe(1);
  expect(reorders[0]?.ids).toEqual([3, 2]);
  // Moving the first top-level category up does nothing (no call).
  const before = reorders.length;
  await user.click(screen.getByRole("button", { name: "Move Vehicle Support up" }));
  expect(reorders.length).toBe(before);
  });

it("a 409 or 400 from the dialog shows inline", async () =>
  {
  rest.mockImplementation((method: string, path: string) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    if (method === "POST" && path === "/api/v2/forum/admin/categories")
      {
      throw new ApiError({ title: "Conflict", status: 409, detail: "That slug is already taken.", code: "slug_taken" });
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Vehicle Support");
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "New category" }));
  const dialog = screen.getByRole("dialog");
  await user.type(within(dialog).getByLabelText("Name"), "Vehicle Support");
  await user.click(within(dialog).getByRole("button", { name: "Create" }));
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.getByRole("alert").textContent).toContain("That slug is already taken.");
  });

it("the dialog keeps slug edits and turns read-only on", async () =>
  {
  const created: Record<string, Json>[] = [];
  rest.mockImplementation((method: string, path: string, body?: Json) =>
    {
    if (method === "GET" && path === "/api/v2/forum/categories")
      {
      return Promise.resolve(treeAnswer());
      }
    if (method === "POST" && path === "/api/v2/forum/admin/categories")
      {
      created.push((body ?? {}) as Record<string, Json>);
      return Promise.resolve(category({ id: 6 }));
      }
    return Promise.resolve({});
    });
  render(<Harness initial={{ view: "admin" }} admin={true} />);
  await screen.findByText("Vehicle Support");
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "New category" }));
  const dialog = screen.getByRole("dialog");
  await user.type(within(dialog).getByLabelText("Name"), "My Stuff!");
  // Editing the slug stops the auto-generation.
  const slug = within(dialog).getByLabelText("Slug") as HTMLInputElement;
  await user.clear(slug);
  await user.type(slug, "my-stuff-forever");
  await user.click(within(dialog).getByRole("checkbox", { name: "Read-only (only moderators post here)" }));
  await user.click(within(dialog).getByRole("button", { name: "Create" }));
  await waitFor(() => expect(created[0]).toBeDefined());
  expect(created[0]?.slug).toBe("my-stuff-forever");
  expect(created[0]?.read_only).toBe(true);
  });

// The pure helpers the page and the drag logic share.
it("slugify makes addresses from names", () =>
  {
  expect(slugify("Vehicle Support")).toBe("vehicle-support");
  expect(slugify("Charging & SOC!")).toBe("charging-soc");
  expect(slugify("  --Weird   name--  ")).toBe("weird-name");
  expect(slugify("")).toBe("");
  });

it("tree helpers walk depth, children and descendants", () =>
  {
  expect(depthOf(TREE, 1)).toBe(1);
  expect(depthOf(TREE, 2)).toBe(2);
  expect(childrenOf(TREE, 1).map((item) => item.id)).toEqual([2, 3]);
  expect(childrenOf(TREE, null).map((item) => item.id)).toEqual([1, 4]);
  expect(descendantIds(TREE, 1)).toEqual(new Set([2, 3]));
  expect(descendantIds(TREE, 4)).toEqual(new Set());
  // The delete reason: threads win over children, empty is deletable.
  expect(deleteBlockReason(TREE[0]!, TREE)).toBe("4 threads still in this category");
  expect(deleteBlockReason(TREE[3]!, TREE)).toBeNull();
  });
