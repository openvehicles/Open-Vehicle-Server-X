// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useRef, useState } from "react";
import { Search, X } from "lucide-react";
import { Input } from "@/components/ui/input";
import { cn } from "cn";

// Rule 11: the search box. Controlled from the outside (the parent keeps
// the query, and on admin screens the URL); typing is debounced before it
// reaches `onChange` (150 ms by default, the admin lists send 300 ms).
// Esc and the clear button empty it at once. `count` renders the "N of M
// shown" line.
export function SearchBox({ value, onChange, placeholder, count, label = "Search", title, className, debounceMs = 150 }: {
  value: string;
  onChange: (query: string) => void;
  placeholder?: string;
  count?: { shown: number; total: number };
  label?: string;
  // The fields the box searches, so a short placeholder still says so.
  title?: string;
  className?: string;
  debounceMs?: number;
  })
  {
  const [draft, setDraft] = useState(value);
  const latest = useRef(onChange);
  latest.current = onChange;
  const edited = useRef(false);
  // An outside change (a URL edit, a reset) wins while the user is not
  // typing; the ref keeps the effect from fighting the debounce.
  useEffect(() =>
    {
    if (!edited.current)
      {
      setDraft(value);
      }
    }, [value]);
  const [debouncing, setDebouncing] = useState(false);
  useEffect(() =>
    {
    if (!debouncing)
      {
      return;
      }
    const timer = window.setTimeout(() =>
      {
      setDebouncing(false);
      edited.current = false;
      latest.current(draft);
      }, debounceMs);
    return () => window.clearTimeout(timer);
    }, [debouncing, draft, debounceMs]);
  // A keystroke: update the draft and (re)arm the debounce timer.
  function edit(next: string)
    {
    edited.current = true;
    setDraft(next);
    setDebouncing(true);
    }
  // Esc or the clear button: the box empties at once, no debounce.
  function clear()
    {
    edited.current = false;
    setDraft("");
    setDebouncing(false);
    latest.current("");
    }
  return (
    <div role="search" className={cn("flex flex-wrap items-center gap-2", className)} data-search-box>
      <div className="relative min-w-0 flex-1">
        <Search className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
        <Input
          type="search"
          aria-label={label}
          title={title}
          placeholder={placeholder}
          value={draft}
          onChange={(event) => edit(event.target.value)}
          onKeyDown={(event) =>
            {
            if (event.key === "Escape")
              {
              clear();
              }
            }}
          className="pl-8"
        />
        {draft === "" ? null : (
          <button
            type="button"
            aria-label="Clear search"
            className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
            onClick={clear}
          >
            <X className="size-4" />
          </button>
          )}
      </div>
      {count ? <span className="text-xs text-muted-foreground">{count.shown} of {count.total} shown</span> : null}
    </div>
    );
  }
