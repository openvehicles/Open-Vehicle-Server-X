// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { Card, CardContent } from "@/components/ui/card";
import { PageHeader } from "@/components/page-header";
import { SearchBox } from "@/components/search-box";
import { FriendlyTime } from "@/components/friendly-time";
import { ApiError, errorDetail } from "../../rpc";
import { href, type ForumView, type Place } from "../../router";
import { searchForum, type SearchList } from "./api";
import { forumPlace, hitPlace, AuthorName, EmptyList, ForumError, ForumLoading, ForumPage, ForumPager, useNoIndex } from "./common";

// `/forum/search?q=` (SPEC §26.3, §26.7, §26.12): the server searches
// the titles and bodies of visible posts and answers one row per post
// with a plain text snippet. Rows are in relevance order; paged with
// `?page=` and the site's page control.

export function SearchPage({ at, admin = false, go }: { at: Extract<ForumView, { view: "search" }>; admin?: boolean; go: (place: Place) => void })
  {
  useNoIndex();
  const [draft, setDraft] = useState(at.q);
  const [hits, setHits] = useState<SearchList | null>(null);
  const [tooShort, setTooShort] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const page = at.page ?? 1;
  const q = at.q;

  // The toolbar box navigates: every debounced change replaces the `q`
  // of the address, like the admin pages' search.
  useEffect(() =>
    {
    setDraft(q);
    }, [q]);

  useEffect(() =>
    {
    const text = q.trim();
    if (text.length < 2)
      {
      setTooShort(true);
      setHits(null);
      setError(null);
      return;
      }
    setTooShort(false);
    let gone = false;
    setError(null);
    searchForum(text, page)
      .then((list) =>
        {
        if (!gone)
          {
          setHits(list);
          }
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        if (caught instanceof ApiError && caught.status === 400)
          {
          setTooShort(true);
          setHits(null);
          return;
          }
        setError(errorDetail(caught, "The search failed."));
        });
    return () =>
      {
      gone = true;
      };
    }, [q, page, attempt]);

  // Navigates with the trimmed draft; the effect refetches from the
  // address.
  function onQuery(next: string)
    {
    setDraft(next);
    const text = next.trim();
    go(forumPlace({ view: "search", q: text }));
    }

  return (
    <ForumPage>
      <div className="mx-auto flex w-full max-w-3xl flex-col gap-4">
        <PageHeader title="Search the forums" description="Titles and bodies of the visible posts. Tickets are never searched." />
        <SearchBox
        value={draft}
        onChange={onQuery}
        placeholder="Search the forums…"
        label="Search the forums"
        className="w-full"
        />
        {error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
        {tooShort ? (
          <p className="text-sm text-muted-foreground" data-search-hint>
            Type at least 2 characters.
          </p>
          ) : null}
        {!tooShort && hits === null && error === null ? <ForumLoading /> : null}
        {hits !== null && hits.items.length === 0 && hits.total === 0 ? (
          <EmptyList title={`Nothing matches “${q}”.`} hint="Try fewer or different words." />
          ) : null}
        {hits !== null && hits.items.length === 0 && hits.total > 0 ? (
          <p className="text-sm text-muted-foreground" data-search-past-end>
            No results on this page. The search found {hits.total}.
          </p>
          ) : null}
        {hits !== null && hits.items.length > 0 ? (
          <ul className="flex flex-col gap-3" data-search-results>
            {hits.items.map((hit) => (
              <li key={hit.postId}>
                <Card size="sm">
                  <CardContent className="flex flex-col gap-1">
                    <a href={href(hitPlace(hit))} className="font-medium hover:underline" data-search-hit>
                      {hit.title}
                    </a>
                    <p className="text-sm text-muted-foreground">{hit.snippet}</p>
                    <p className="text-xs text-muted-foreground">
                      <a href={href(forumPlace({ view: "category", slug: hit.category.slug, tab: "latest" }))} className="hover:text-foreground">
                        {hit.category.title}
                      </a>
                      {" · "}
                      <AuthorName name={hit.authorName} author={hit.author} admin={admin} />
                      {" · "}
                      <FriendlyTime at={hit.createdAt} />
                    </p>
                  </CardContent>
                </Card>
              </li>
              ))}
          </ul>
          ) : null}
        {hits !== null && hits.total > 0 ? (
          <ForumPager
          page={hits.page}
          pageSize={hits.pageSize || 50}
          total={hits.total}
          shown={hits.items.length}
          onPage={(next) => go(forumPlace({ view: "search", q, page: next > 1 ? next : undefined }))}
          />
          ) : null}
      </div>
    </ForumPage>
    );
  }
