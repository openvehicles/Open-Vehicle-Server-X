// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useMemo, useState } from "react";

// The admin lists keep their paging, search, filter and sort state in the
// URL query (`?page=3&q=…&sort=…`), so Back works and a view can be
// shared. `history.pushState` fires no event, so every writer — the
// router's `go` and the pages themselves — announces the new search with
// this event and `useUrlSearch` re-reads the address bar.
const CHANGE = "ovms:urlquery";

export function pushUrlQuery(params: URLSearchParams): void
  {
  const query = params.toString();
  const target = window.location.pathname + (query === "" ? "" : `?${query}`);
  if (target !== window.location.pathname + window.location.search)
    {
    window.history.pushState(null, "", target);
    }
  window.dispatchEvent(new Event(CHANGE));
  }

// The live query string of the address bar. Back and forward arrive as
// `popstate`; the router's own navigation while the page stays mounted
// (the section tabs, a breadcrumb) only rewrites the URL, so every render
// picks the address up too.
export function useUrlSearch(): URLSearchParams
  {
  const [search, setSearch] = useState(() => window.location.search);
  useEffect(() =>
    {
    const sync = () => setSearch(window.location.search);
    window.addEventListener("popstate", sync);
    window.addEventListener(CHANGE, sync);
    return () =>
      {
      window.removeEventListener("popstate", sync);
      window.removeEventListener(CHANGE, sync);
      };
    }, []);
  useEffect(() =>
    {
    setSearch((current) => (current === window.location.search ? current : window.location.search));
    });
  return useMemo(() => new URLSearchParams(search), [search]);
  }
