// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Client-side search for fully loaded lists (admin users, vehicles,
// metrics). The query is split on whitespace; every word must match at
// least one field (AND of words, OR of fields). Matching is
// case-insensitive and ignores diacritics, so "bjorn" finds "Björn".

// Strip combining marks so a plain word matches its accented spelling,
// fold the handful of letters that do not decompose (ø, æ, ß, ...), then
// fold the case.
const NON_DECOMPOSABLE: Record<string, string> =
  {
  "ø": "o",
  "Ø": "o",
  "æ": "ae",
  "Æ": "ae",
  "œ": "oe",
  "Œ": "oe",
  "ß": "ss",
  "đ": "d",
  "Đ": "d",
  "ł": "l",
  "Ł": "l",
  "þ": "th",
  "ð": "d",
  };

// The case- and diacritic-folded form of a string, the form both sides of
// a match are compared in.
function fold(text: string): string
  {
  return text
    .replace(/[øØæÆœŒßđĐłŁþð]/g, (char) => NON_DECOMPOSABLE[char] ?? char)
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLocaleLowerCase();
  }

// Whether every word of the query hits at least one field (AND of words,
// OR of fields).
export function matches(query: string, haystacks: (string | null | undefined)[]): boolean
  {
  const words = fold(query).trim().split(/\s+/).filter((word) => word.length > 0);
  if (words.length === 0)
    {
    return true;
    }
  const fields = haystacks.filter((field): field is string => typeof field === "string").map(fold);
  return words.every((word) => fields.some((field) => field.includes(word)));
  }

// The hook shape the plan names; it is a pure filter, no state of its own.
export function useFilter<T>(items: T[], query: string, fields: (item: T) => (string | null | undefined)[]): T[]
  {
  return items.filter((item) => matches(query, fields(item)));
  }
