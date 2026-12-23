// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// `/forum/new?c={slug}` (SPEC §26.3, §26.7, §26.12): a category, a
// title, a Markdown body with preview and attachments. Posting needs a
// verified email; the server answers 403 with the reason and the page
// shows it. The category picker is the tree: group names (a category
// with children and no threads of its own) as non-selectable headings,
// the categories indented under them, by name — never the slug. With
// `?c=` the category is preselected.

import { useEffect, useMemo, useState } from "react";
import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { PageHeader } from "@/components/page-header";
import { errorDetail } from "../../rpc";
import { href, type Place } from "../../router";
import { createThread, listCategories, type Category } from "./api";
import { forumPlace, ForumLoading, ForumPage, rateLimitMessage, SignInCard, threadPlace, useNoIndex } from "./common";
import { BodyEditor } from "./editor";

// The new-thread form: the category picker, the title, the body; a
// signed-out visitor gets the sign-in card.
export function NewThreadPage({ category, signedIn, go }: { category?: string; signedIn: boolean; go: (place: Place) => void })
  {
  useNoIndex();
  const [categories, setCategories] = useState<Category[] | null>(null);
  const [slug, setSlug] = useState<string | null>(category ?? null);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [attachments, setAttachments] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() =>
    {
    if (!signedIn)
      {
      return;
      }
    let gone = false;
    listCategories()
      .then((rows) =>
        {
        if (gone)
          {
          return;
          }
        setCategories(rows);
        setSlug((current) => current ?? rows.find((row) => !row.readOnly && !isGroupHeading(rows, row))?.slug ?? rows[0]?.slug ?? null);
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
    }, [signedIn]);

  if (!signedIn)
    {
    return (
      <ForumPage>
        <PageHeader title="New thread" />
        <SignInCard
        returnPath={href(forumPlace(category === undefined ? { view: "new" } : { view: "new", category }))}
        title="Sign in to start a thread"
        hint="Posting needs an account with a verified email."
        />
      </ForumPage>
      );
    }

  // Validate, create the thread and navigate to its page.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (slug === null)
      {
      setError("Pick a category.");
      return;
      }
    if (title.trim().length < 5)
      {
      setError("The title needs at least 5 characters.");
      return;
      }
    if (body.trim() === "")
      {
      setError("Write a body.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      const thread = await createThread({ category: slug, title: title.trim(), body, attachments });
      go(threadPlace(thread));
      }
    catch (caught)
      {
      setError(rateLimitMessage(caught, "The thread was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <ForumPage>
      <div className="mx-auto flex w-full max-w-3xl flex-col gap-4">
        <PageHeader title="New thread" description="Starts a topic in a category. The first post follows the thread." />
        {error === null ? null : <p role="alert" className="text-sm text-status-error" data-form-error>{error}</p>}
        {categories === null && error === null ? (
          <ForumLoading rows={2} />
          ) : (
          <Card>
            <CardHeader>
              <CardTitle>Topic</CardTitle>
              <CardDescription>A title of 5 to 150 characters, and the body in Markdown.</CardDescription>
            </CardHeader>
            <CardContent>
              <form className="flex flex-col gap-3" onSubmit={(event) => void submit(event)}>
                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="forum-new-category">Category</Label>
                  <CategoryPicker
                    id="forum-new-category"
                    categories={categories ?? []}
                    value={slug}
                    onChange={(next) => setSlug(next)}
                  />
                </div>
                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="forum-new-title">Title</Label>
                  <Input
                  id="forum-new-title"
                  maxLength={150}
                  value={title}
                  onChange={(event) => setTitle(event.target.value)}
                  />
                </div>
                <div className="flex flex-col gap-1.5">
                  <Label>Body</Label>
                  <BodyEditor
                  value={body}
                  onChange={(next, files) =>
                    {
                    setBody(next);
                    setAttachments(files);
                    }}
                  />
                </div>
                <Button type="submit" className="self-start" disabled={busy}>
                  {busy ? "Starting…" : "Start the thread"}
                </Button>
              </form>
            </CardContent>
          </Card>
          )}
      </div>
    </ForumPage>
    );
  }

// A group heading (SPEC 26.12 "New thread"): a category that has
// children and no threads of its own.
function isGroupHeading(categories: Category[], category: Category): boolean
  {
  return category.threadCount === 0 && categories.some((row) => row.parentId === category.id);
  }

// The tree of the picker: the roots in position order, each with its
// children indented; a category with children of its own shows them
// indented deeper. Group headings are disabled SelectItems; the labels
// are the names, never the slugs (the trigger maps the value back).
function CategoryPicker({ id, categories, value, onChange }: {
  id: string;
  categories: Category[];
  value: string | null;
  onChange: (slug: string) => void;
  })
  {
  const options = useMemo(() =>
    {
    const known = new Set(categories.map((category) => category.id));
    const byParent = new Map<number | null, Category[]>();
    for (const category of categories)
      {
      const parent = category.parentId !== null && known.has(category.parentId) ? category.parentId : null;
      const list = byParent.get(parent) ?? [];
      list.push(category);
      byParent.set(parent, list);
      }
    for (const list of byParent.values())
      {
      list.sort((left, right) => left.position - right.position);
      }
    const rows: { category: Category; depth: number; heading: boolean }[] = [];
    const walk = (parent: number | null, depth: number) =>
      {
      for (const category of byParent.get(parent) ?? [])
        {
        const heading = isGroupHeading(categories, category);
        rows.push({ category, depth, heading });
        if (heading)
          {
          walk(category.id, depth + 1);
          }
        }
      };
    walk(null, 0);
    return rows;
    }, [categories]);

  // The label map keeps the trigger showing the name (never the slug).
  const items = useMemo(() => Object.fromEntries(options.map(({ category }) =>
    [category.slug, `${category.title}${category.readOnly ? " (read-only)" : ""}`])), [options]);

  return (
    <Select value={value ?? undefined} onValueChange={(next) => onChange(String(next))} items={items}>
      <SelectTrigger id={id} className="w-full" aria-label="Category">
        <SelectValue placeholder="Pick a category" />
      </SelectTrigger>
      <SelectContent data-category-picker>
        {options.map(({ category, depth, heading }) => (
          <SelectItem
          key={category.slug}
          value={category.slug}
          disabled={heading}
          data-heading={heading ? "true" : undefined}
          style={{ paddingLeft: 16 + depth * 16 }}
          >
            {items[category.slug]}
          </SelectItem>
          ))}
      </SelectContent>
    </Select>
    );
  }
