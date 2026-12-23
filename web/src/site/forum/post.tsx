// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { ApiError, errorDetail } from "../../rpc";
import type { Place } from "../../router";
import { getPost } from "./api";
import { forumPlace, ForumError, ForumLoading, ForumPage, NotFoundCard } from "./common";

// The post permalink, `/forum/p/{id}` (SPEC §26.3): resolves the post
// with `forum.post.get` and opens the thread at `?post={id}`, where the
// thread page scrolls to the post and highlights it.

export function PostPage({ id, go }: { id: number; go: (place: Place) => void })
  {
  const [notFound, setNotFound] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() =>
    {
    let gone = false;
    setNotFound(false);
    setError(null);
    getPost(id)
      .then((post) =>
        {
        if (gone)
          {
          return;
          }
        go(forumPlace({ view: "thread", id: post.threadId, slug: post.threadSlug ?? "", post: post.id }));
        })
      .catch((caught: unknown) =>
        {
        if (gone)
          {
          return;
          }
        if (caught instanceof ApiError && caught.status === 404)
          {
          setNotFound(true);
          return;
          }
        setError(errorDetail(caught, "The post could not be loaded."));
        });
    return () =>
      {
      gone = true;
      };
    }, [id, attempt, go]);

  return (
    <ForumPage>
      {notFound ? <NotFoundCard title="Post not found" /> : null}
      {notFound || error === null ? null : <ForumError detail={error} onRetry={() => setAttempt((value) => value + 1)} />}
      {notFound || error !== null ? null : <ForumLoading />}
    </ForumPage>
    );
  }
