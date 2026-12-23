// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The forum admin page, `/forum/admin` (SPEC §26.12 "Forum admin",
// brought forward from stage 6): the category tree with drag to reorder
// and to re-parent, Move up / Move down and a Parent select in Edit for
// keyboard users, and the create/edit dialog. Admins only; the Forum
// entry shows "Not found" to everyone else. Every change is one API call;
// the page refetches the tree afterwards, so the server's reloaded cache
// and the page agree.

import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import type { DragEndEvent } from "@dnd-kit/core";
import { DndContext, KeyboardSensor, PointerSensor, useSensor, useSensors } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { ChevronDown, ChevronRight, ChevronUp, GripVertical, Lock, Pencil, PlusSquare, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { PageHeader } from "@/components/page-header";
import { errorDetail } from "../../rpc";
import { href, navClick, type Place } from "../../router";
import {
  createCategory,
  deleteCategory,
  listCategories,
  reorderCategories,
  updateCategory,
  type Category,
  type CategoryPatch,
  } from "./api";
import { forumPlace, ForumError, ForumLoading, MutedNotice } from "./common";

const MarkdownEditor = lazy(() => import("@/components/markdown-editor"));

// `MAX_DEPTH` is the 4-level limit of section 26.2: a category sits at
// depth 1 to 4 (a child of a depth-4 category would be depth 5).
const MAX_DEPTH = 4;

// The address of a category: the name in lowercase, non-alphanumerics to hyphens, trimmed to 80.
export function slugify(title: string): string
  {
  return title
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 80);
  }

// The tree helpers the page and the tests share: the children of one
// parent in `position` order, a category's depth (1-based), and the ids
// of a category and everything under it.
export function childrenOf(categories: Category[], parentId: number | null): Category[]
  {
  const known = new Set(categories.map((category) => category.id));
  return categories
    .filter((category) => (category.parentId === null || !known.has(category.parentId) ? parentId === null : category.parentId === parentId))
    .sort((left, right) => left.position - right.position);
  }

// The depth of a category in the tree, 1-based (a root sits at depth 1).
export function depthOf(categories: Category[], id: number): number
  {
  const byId = new Map(categories.map((category) => [category.id, category]));
  let depth = 1;
  let current = byId.get(id);
  while (current !== undefined && current.parentId !== null)
    {
    const parent = byId.get(current.parentId);
    if (parent === undefined)
      {
      break;
      }
    depth += 1;
    current = parent;
    }
  return depth;
  }

// The ids of a category and everything under it, however deep.
export function descendantIds(categories: Category[], id: number): Set<number>
  {
  const out = new Set<number>();
  let frontier = [id];
  while (frontier.length > 0)
    {
    const next: number[] = [];
    for (const category of categories)
      {
      if (category.parentId !== null && frontier.includes(category.parentId) && !out.has(category.id))
        {
        out.add(category.id);
        next.push(category.id);
        }
      }
    frontier = next;
    }
  return out;
  }

// The delete reason of a row's disabled button (SPEC §26.12): threads or
// children must move first.
export function deleteBlockReason(category: Category, categories: Category[]): string | null
  {
  if (category.threadCount > 0)
    {
    return `${category.threadCount} ${category.threadCount === 1 ? "thread" : "threads"} still in this category`;
    }
  if (childrenOf(categories, category.id).length > 0)
    {
    return "sub-categories still under this category";
    }
  return null;
  }

// One row of the tree, draggable and droppable.
function SortableRow({ category, depth, hasChildren, expanded, blockReason, onToggle, onEdit, onAddChild, onDelete, onMove }: {
  category: Category;
  depth: number;
  hasChildren: boolean;
  expanded: boolean;
  blockReason: string | null;
  onToggle: () => void;
  onEdit: () => void;
  onAddChild: () => void;
  onDelete: () => void;
  onMove: (direction: -1 | 1) => void;
  })
  {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: category.id });
  return (
    <li
      ref={setNodeRef}
      data-category-row={category.id}
      data-depth={depth}
      style=
        {{
        transform: CSS.Translate.toString(transform),
        transition,
        marginLeft: `${(depth - 1) * 20}px`,
        opacity: isDragging ? 0.5 : undefined,
        }}
      className="flex flex-wrap items-center gap-2 rounded-md border bg-card px-2 py-1.5"
      >
      <button
        type="button"
        className="text-muted-foreground hover:text-foreground"
        aria-label={`${hasChildren ? (expanded ? "Collapse" : "Expand") : "No sub-categories"}: ${category.title}`}
        disabled={!hasChildren}
        onClick={onToggle}
        >
        {hasChildren ? (expanded ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />) : <span className="inline-block size-4" />}
      </button>
      <button
        type="button"
        className="cursor-grab text-muted-foreground hover:text-foreground"
        aria-label={`Drag ${category.title}`}
        data-drag-handle
        {...attributes}
        {...listeners}
        >
        <GripVertical className="size-4" />
      </button>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium">{category.title}</span>
        <span className="block truncate text-xs text-muted-foreground">
          {category.slug} · {category.threadCount} {category.threadCount === 1 ? "thread" : "threads"}
        </span>
      </span>
      {category.readOnly ? (
        <span className="inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] text-muted-foreground" data-read-only>
          <Lock className="size-3" />
          Read-only
        </span>
        ) : null}
      <span className="flex items-center gap-1">
        <Button variant="ghost" size="icon-sm" aria-label={`Move ${category.title} up`} data-move-up onClick={() => onMove(-1)}>
          <ChevronUp className="size-4" />
        </Button>
        <Button variant="ghost" size="icon-sm" aria-label={`Move ${category.title} down`} data-move-down onClick={() => onMove(1)}>
          <ChevronUp className="size-4 rotate-180" />
        </Button>
        <Button variant="ghost" size="sm" aria-label={`Edit ${category.title}`} onClick={onEdit} data-edit>
          <Pencil className="size-3.5" />
          Edit
        </Button>
        <Button variant="ghost" size="sm" aria-label={`Add child under ${category.title}`} onClick={onAddChild} data-add-child>
          <PlusSquare className="size-3.5" />
          Add child
        </Button>
        <Button
          variant="ghost"
          size="sm"
          disabled={blockReason !== null}
          title={blockReason ?? undefined}
          aria-label={blockReason === null ? `Delete ${category.title}` : `Delete ${category.title} — ${blockReason}`}
          onClick={onDelete}
          data-delete
          >
          <Trash2 className="size-3.5" />
          Delete
        </Button>
      </span>
    </li>
    );
  }

// The create/edit dialog: name, slug (auto from the name until edited),
// description (the shared Markdown editor), parent (tree select with
// names), read-only. 409 `slug_taken` and 400 `validation` errors show
// inline.
function CategoryDialog({ initial, categories, mode, busy, onClose, onSave }: {
  initial: Category | null;
  categories: Category[];
  mode: "create" | "edit";
  busy: boolean;
  onClose: () => void;
  onSave: (patch: CategoryPatch) => Promise<void>;
  })
  {
  const [title, setTitle] = useState(initial?.title ?? "");
  const [slugEdited, setSlugEdited] = useState(mode === "edit");
  const [slug, setSlug] = useState(mode === "edit" ? initial?.slug ?? "" : "");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [parentId, setParentId] = useState<string>(initial?.parentId === null || initial === null ? "root" : String(initial.parentId));
  const [readOnly, setReadOnly] = useState(initial?.readOnly ?? false);
  const [error, setError] = useState<string | null>(null);
  const excluded = useRef(new Set<number>(initial === null ? [] : [initial.id, ...descendantIds(categories, initial.id)]));

  const effectiveSlug = slugEdited ? slug : slugify(title);

  const depthIfUnder = (target: number | null): number =>
    {
    if (target === null)
      {
      return 1;
      }
    return depthOf(categories, target) + 1;
    };

  // Validate, then hand the patch to the caller; a rejected save (409
  // `slug_taken`, 400 `validation`) shows inline instead of closing.
  async function save()
    {
    setError(null);
    const parent = parentId === "root" ? null : Number(parentId);
    const depth = depthIfUnder(parent);
    if (title.trim().length < 2)
      {
      setError("Give the category a name of at least 2 characters.");
      return;
      }
    if (depth > MAX_DEPTH)
      {
      setError(`A category can sit at most ${MAX_DEPTH} levels deep.`);
      return;
      }
    try
      {
      await onSave(
        {
        title: title.trim(),
        slug: effectiveSlug,
        description,
        parent_id: parent,
        read_only: readOnly,
        });
      onClose();
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The category was not saved."));
      }
    }

  // The parent choices in tree order, names indented, without the
  // category itself and its descendants (a category cannot move under
  // its own descendant, SPEC §26.12).
  const parentChoices: { id: number | null; label: string }[] = [];
  const walk = (parentId: number | null, indent: string) =>
    {
    for (const category of childrenOf(categories, parentId))
      {
      if (!excluded.current.has(category.id))
        {
        parentChoices.push({ id: category.id, label: `${indent}${category.title}` });
        walk(category.id, `${indent}\u00a0\u00a0`);
        }
      }
    };
  walk(null, "");

  return (
    <Dialog open onOpenChange={(next) =>
      {
      if (!next)
        {
        onClose();
        }
      }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{mode === "create" ? "New category" : `Edit ${initial?.title ?? ""}`}</DialogTitle>
          <DialogDescription>The name shows in the forum; the slug is the address.</DialogDescription>
        </DialogHeader>
        {error === null ? null : <p role="alert" className="text-sm text-status-error" data-dialog-error>{error}</p>}
        <div className="flex flex-col gap-3">
          <div className="flex flex-col gap-1">
            <Label htmlFor="category-title">Name</Label>
            <Input
              id="category-title"
              value={title}
              maxLength={100}
              onChange={(event) => setTitle(event.target.value)}
              />
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="category-slug">Slug</Label>
            <Input
              id="category-slug"
              value={effectiveSlug}
              onChange={(event) =>
                {
                setSlugEdited(true);
                setSlug(event.target.value);
                }}
              />
            {slugEdited ? null : <p className="text-xs text-muted-foreground">Generated from the name; edit it to change.</p>}
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="category-parent">Parent</Label>
            <Select value={parentId} onValueChange={(next) => setParentId(String(next))}>
              <SelectTrigger id="category-parent" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="root">(top level)</SelectItem>
                {parentChoices.map((choice) => (
                  <SelectItem key={choice.id} value={String(choice.id)}>{choice.label}</SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </div>
          <div className="flex flex-col gap-1">
            <Label>Description</Label>
            <Suspense fallback={<Skeleton className="h-24 w-full" />}>
              <MarkdownEditor value={description} onChange={setDescription} ariaLabel="Category description" />
            </Suspense>
          </div>
          <div className="flex items-center gap-2">
            <Checkbox id="category-read-only" checked={readOnly} onCheckedChange={(value) => setReadOnly(value === true)} />
            <Label htmlFor="category-read-only">Read-only (only moderators post here)</Label>
          </div>
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
            Cancel
          </Button>
          <Button type="button" disabled={busy || title.trim().length < 2} onClick={() => void save()}>
            {mode === "create" ? "Create" : "Save"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }

export function ForumAdminPage({ go }: { go?: (place: Place) => void })
  {
  const [categories, setCategories] = useState<Category[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pageError, setPageError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [expanded, setExpanded] = useState<Set<number>>(() => new Set());
  const [dialog, setDialog] = useState<{ mode: "create"; parentId: number | null } | { mode: "edit"; category: Category } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<Category | null>(null);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
    );

  useEffect(() =>
    {
    let gone = false;
    listCategories()
      .then((rows) =>
        {
        if (!gone)
          {
          setCategories(rows);
          setExpanded(new Set(rows.map((category) => category.id)));
          }
        })
      .catch((caught: unknown) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The categories could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, []);

  // Reload the tree after a change, so the page and the server agree.
  async function refetch()
    {
    try
      {
      setCategories(await listCategories());
      setError(null);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The categories could not be reloaded."));
      }
    }

  // One change, then the tree refetch; a failure shows as the page error.
  async function run(action: () => Promise<unknown>)
    {
    setBusy(true);
    setPageError(null);
    try
      {
      await action();
      await refetch();
      }
    catch (caught)
      {
      setPageError(errorDetail(caught, "The change failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Reorder one sibling list: `ids` is exactly the current children of
  // `parent`, in the new order.
  function reorderSibling(parentId: number | null, ids: number[])
    {
    void run(() => reorderCategories(parentId, ids));
    }

  // Swap one category with the sibling next to it in the given direction.
  function moveBySibling(category: Category, direction: -1 | 1)
    {
    if (categories === null || busy)
      {
      return;
      }
    const parent = category.parentId;
    const siblings = childrenOf(categories, parent);
    const at = siblings.findIndex((item) => item.id === category.id);
    const target = at + direction;
    if (at === -1 || target < 0 || target >= siblings.length)
      {
      return;
      }
    const ids = siblings.map((item) => item.id);
    ids.splice(at, 1);
    ids.splice(target, 0, category.id);
    reorderSibling(parent, ids);
    }

  // Move a category under another parent, refusing moves that would
  // break the depth limit or create a cycle (SPEC §26.12).
  function reParent(category: Category, targetId: number)
    {
    if (categories === null || busy)
      {
      return;
      }
    if (targetId === category.id)
      {
      setPageError("A category cannot move under itself.");
      return;
      }
    if (descendantIds(categories, category.id).has(targetId))
      {
      setPageError("A category cannot move under its own descendant.");
      return;
      }
    const newDepth = depthOf(categories, targetId) + 1;
    let deepest = newDepth;
    const walkDepth = (parentId: number, depth: number) =>
      {
      for (const child of childrenOf(categories, parentId))
        {
        deepest = Math.max(deepest, depth);
        walkDepth(child.id, depth + 1);
        }
      };
    walkDepth(category.id, newDepth + 1);
    if (deepest > MAX_DEPTH)
      {
      setPageError(`That move would put part of the tree deeper than ${MAX_DEPTH} levels.`);
      return;
      }
    void run(() => updateCategory(category.id, { parent_id: targetId }));
    }

  // A drop either re-parents (middle of a row) or reorders the siblings
  // (near an edge); the exact rule sits below.
  function onDragEnd(event: DragEndEvent)
    {
    const activeId = Number(event.active.id);
    const overId = event.over !== null ? Number(event.over.id) : null;
    if (categories === null || overId === null || Number.isNaN(overId) || overId === activeId)
      {
      return;
      }
    const active = categories.find((category) => category.id === activeId);
    if (active === undefined)
      {
      return;
      }
    // Land in the middle third of the target row to re-parent onto it;
    // near the top or bottom edge reorders among the siblings.
    const rect = event.over?.rect;
    const dragged = event.active.rect.current.translated;
    const centre = dragged !== null ? dragged.top + dragged.height / 2 : null;
    const ratio = rect !== undefined && rect.height > 0 && centre !== null ? (centre - rect.top) / rect.height : 0.5;
    if (ratio > 1 / 3 && ratio < 2 / 3)
      {
      reParent(active, overId);
      return;
      }
    if (active.parentId !== overId && categories.find((category) => category.id === overId)?.parentId !== active.parentId)
      {
      // An edge drop next to another list moves the category there, as
      // the last child of that row's parent.
      const target = categories.find((category) => category.id === overId);
      if (target !== undefined)
        {
        reParent(active, target.parentId ?? target.id);
        }
      return;
      }
    // A same-list edge drop: one reorder call with the sibling ids in
    // the new order.
    const parentId = active.parentId;
    const siblings = childrenOf(categories, parentId).map((item) => item.id);
    const from = siblings.indexOf(activeId);
    const to = siblings.indexOf(overId);
    if (from === -1 || to === -1)
      {
      return;
      }
    const ids = [...siblings];
    ids.splice(from, 1);
    const anchor = ids.indexOf(overId);
    const after = rect !== undefined && centre !== null && centre > rect.top + rect.height / 2;
    ids.splice(after ? anchor + 1 : anchor, 0, activeId);
    reorderSibling(parentId, ids);
    }

  const rows = useMemo(() =>
    {
    if (categories === null)
      {
      return [];
      }
    const out: { category: Category; depth: number }[] = [];
    const walk = (parentId: number | null, depth: number) =>
      {
      for (const category of childrenOf(categories, parentId))
        {
        out.push({ category, depth });
        if (expanded.has(category.id))
          {
          walk(category.id, depth + 1);
          }
        }
      };
    walk(null, 1);
    return out;
    }, [categories, expanded]);

  if (error !== null && categories === null)
    {
    return (
      <div className="flex flex-col gap-4" data-forum-admin>
        <PageHeader title="Manage forums" description="The category tree of the forum." actions={null} />
        <ForumError detail={error} />
      </div>
      );
    }
  return (
    <div className="flex flex-col gap-4" data-forum-admin>
      <PageHeader
        title="Manage forums"
        description="The category tree of the forum. Drag a row to reorder it among its siblings, or onto another category to move it there."
        actions=
          {
          <Button size="sm" disabled={categories === null} onClick={() => setDialog({ mode: "create", parentId: null })} data-new-category>
            <PlusSquare className="size-4" />
            New category
          </Button>
          }
        />
      {pageError === null ? null : <p role="alert" className="text-sm text-status-error" data-page-error>{pageError}</p>}
      {categories === null ? (
        <ForumLoading rows={4} />
        ) : (
        <DndContext sensors={sensors} onDragEnd={onDragEnd}>
          <SortableContext items={rows.map((row) => row.category.id)} strategy={verticalListSortingStrategy}>
            <Card>
              <CardContent>
                <ul className="flex flex-col gap-1.5" data-category-tree>
                  {rows.map(({ category, depth }) => (
                    <SortableRow
                      key={category.id}
                      category={category}
                      depth={depth}
                      hasChildren={childrenOf(categories, category.id).length > 0}
                      expanded={expanded.has(category.id)}
                      blockReason={deleteBlockReason(category, categories)}
                      onToggle={() =>
                        setExpanded((prev) =>
                          {
                          const next = new Set(prev);
                          if (next.has(category.id))
                            {
                            next.delete(category.id);
                            }
                          else
                            {
                            next.add(category.id);
                            }
                          return next;
                          })
                        }
                      onEdit={() => setDialog({ mode: "edit", category })}
                      onAddChild={() => setDialog({ mode: "create", parentId: category.id })}
                      onDelete={() => setConfirmDelete(category)}
                      onMove={(direction) => moveBySibling(category, direction)}
                      />
                    ))}
                </ul>
                {rows.length === 0 ? <MutedNotice>No categories yet. Create the first one.</MutedNotice> : null}
              </CardContent>
            </Card>
          </SortableContext>
          {dialog === null ? null : (
            <CategoryDialog
            initial={dialog.mode === "edit" ? dialog.category : null}
            categories={categories}
            mode={dialog.mode}
            busy={busy}
            onClose={() => setDialog(null)}
            onSave={async (patch) =>
              {
              if (dialog.mode === "create")
                {
                await createCategory(
                  {
                  title: patch.title ?? "",
                  slug: patch.slug === "" ? undefined : patch.slug,
                  description: patch.description,
                  parent_id: patch.parent_id,
                  read_only: patch.read_only,
                  });
                }
              else
                {
                await updateCategory(dialog.category.id, patch);
                }
              await refetch();
              }}
            />
            )}
          {confirmDelete === null ? null : (
            <Dialog open onOpenChange={(next) =>
              {
              if (!next)
                {
                setConfirmDelete(null);
                }
              }}>
              <DialogContent>
                <DialogHeader>
                  <DialogTitle>Delete {confirmDelete.title}?</DialogTitle>
                  <DialogDescription>A category deletes only when it has no threads and no sub-categories.</DialogDescription>
                </DialogHeader>
                <DialogFooter>
                  <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirmDelete(null)}>
                    Cancel
                  </Button>
                  <Button
                    type="button"
                    variant="destructive"
                    disabled={busy}
                    onClick={() =>
                      {
                      const target = confirmDelete;
                      setConfirmDelete(null);
                      void run(() => deleteCategory(target.id));
                      }}
                    >
                    Delete
                  </Button>
                </DialogFooter>
              </DialogContent>
            </Dialog>
            )}
        </DndContext>
        )}
      {go === undefined ? null : (
        <p className="text-sm text-muted-foreground">
          <a href={href(forumPlace({ view: "index", tab: "categories" }))} onClick={navClick(go, forumPlace({ view: "index", tab: "categories" }))}>
            Back to the forums
          </a>
        </p>
        )}
    </div>
    );
  }
