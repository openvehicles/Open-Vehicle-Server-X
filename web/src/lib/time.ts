// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useSyncExternalStore } from "react";

// `localClock` and `relativePhrase` lived in `pages/uplink.tsx`; they are
// here so `RelativeTime` and any other component can use them. The old
// names are re-exported from `uplink.tsx` so its tests keep passing.

export function localClock(at: string): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  const date = new Date(parsed);
  const hour = String(date.getHours()).padStart(2, "0");
  const minute = String(date.getMinutes()).padStart(2, "0");
  const second = String(date.getSeconds()).padStart(2, "0");
  return `${hour}:${minute}:${second}`;
  }

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// The one absolute format: "17 Dec 2026, 19:30". 24 h, no seconds.
// Used where a relative phrase would hide the date (Member since, Started).
export function absoluteTime(at: string): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  const date = new Date(parsed);
  const day = String(date.getDate()).padStart(2, "0");
  const hour = String(date.getHours()).padStart(2, "0");
  const minute = String(date.getMinutes()).padStart(2, "0");
  return `${day} ${MONTHS[date.getMonth()]} ${date.getFullYear()}, ${hour}:${minute}`;
  }

// The exact local time with seconds, for tooltips: "17 Dec 2026, 19:30:04".
export function exactTime(at: string): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  const date = new Date(parsed);
  const second = String(date.getSeconds()).padStart(2, "0");
  const body = absoluteTime(at);
  return body === "" ? "" : `${body}:${second}`;
  }

// A duration that drops the leading zeros: "1 min 32 s", "3 h 5 min",
// "2 d 4 h". Never "0 d 0 h 1 m 32 s". Zero is "0 s".
export function formatDuration(totalSeconds: number): string
  {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0)
    {
    return "";
    }
  const total = Math.round(totalSeconds);
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const parts: string[] = [];
  if (days > 0)
    {
    parts.push(`${days} d`);
    }
  if (hours > 0)
    {
    parts.push(`${hours} h`);
    }
  if (minutes > 0 && days === 0)
    {
    parts.push(`${minutes} min`);
    }
  if (seconds > 0 && days === 0 && hours === 0)
    {
    parts.push(`${seconds} s`);
    }
  return parts.length === 0 ? "0 s" : parts.join(" ");
  }

// A past event never reads as the future. A clock a little ahead of the
// server (up to a minute) still says "just now"; only a real future
// moment, more than a minute ahead, says "in …".
const SKEW_CLAMP_SECONDS = 60;

// The long-unit variant of the duration body, for sentences ("Offline for
// 208 days"): whole words and a plural, one unit, as coarse as the short
// form. "45 seconds", "5 minutes", "3 hours", "208 days".
function wordsFor(sec: number): string
  {
  if (sec < 60)
    {
    return sec === 1 ? "1 second" : `${sec} seconds`;
    }
  if (sec < 3600)
    {
    const minutes = Math.floor(sec / 60);
    return minutes === 1 ? "1 minute" : `${minutes} minutes`;
    }
  if (sec < 172800)
    {
    const hours = Math.floor(sec / 3600);
    return hours === 1 ? "1 hour" : `${hours} hours`;
    }
  const days = Math.floor(sec / 86400);
  return days === 1 ? "1 day" : `${days} days`;
  }

// "3 h ago" for a past moment, "in 2 min" for a future one, "just now"
// either side of five seconds (and for up to a minute of clock skew).
// `style: "since"` keeps the bare duration
// ("Connected since 11:02:00 (2 min)"). `words` spells the unit out
// ("208 days") for a phrase inside a sentence; the short form stays the
// default everywhere else (round ui7, item 8).
export function relativePhrase(at: string, now: number, style: "since" | "ago", words = false): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  const diff = Math.floor((now - parsed) / 1000);
  if (diff < 0 && -diff <= SKEW_CLAMP_SECONDS)
    {
    return "just now";
    }
  const sec = Math.abs(diff);
  if (sec < 5)
    {
    return "just now";
    }
  let body = "";
  if (words)
    {
    body = wordsFor(sec);
    }
  else if (sec < 60)
    {
    body = `${sec} s`;
    }
  else if (sec < 3600)
    {
    body = `${Math.floor(sec / 60)} min`;
    }
  else if (sec < 172800)
    {
    body = `${Math.floor(sec / 3600)} h`;
    }
  else
    {
    body = `${Math.floor(sec / 86400)} d`;
    }
  if (style === "ago")
    {
    return diff >= 0 ? `${body} ago` : `in ${body}`;
    }
  return body;
  }

// SPEC 26.12 "Times", the one helper of the forum and support pages:
// under 30 days the words ("5 minutes ago", "3 days ago" — never "d");
// from 30 days the date ("7 Dec 2026"), this year's without the year
// ("7 Dec"). An unparsable moment is empty; the caller shows its fallback.
const AGE_LIMIT_MS = 30 * 86_400_000;

export function friendlyAge(at: string, now: number): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  if (Math.abs(now - parsed) >= AGE_LIMIT_MS)
    {
    return "";
    }
  return relativePhrase(at, now, "ago", true);
  }

// The date half of an absolute stamp without the time: "7 Dec" this year,
// "7 Dec 2025" otherwise; unparsable input is "".
export function friendlyDate(at: string, now: number): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "";
    }
  const date = new Date(parsed);
  const day = date.getDate();
  const month = MONTHS[date.getMonth()];
  if (date.getFullYear() === new Date(now).getFullYear())
    {
    return `${day} ${month}`;
    }
  return `${day} ${month} ${date.getFullYear()}`;
  }

// One shared tick, not one timer per cell. The snapshot is the real
// `Date.now()` at the last tick — never quantised, so a moment a few
// seconds old never reads as the future. Recent moments (under a minute)
// need a 1 s tick; everything else shares the 30 s one. Both timers feed
// the same listeners, and the period is chosen from the snapshot, so a
// render never changes the subscription.
const listeners = new Set<() => void>();
let fastTimer: ReturnType<typeof setInterval> | undefined;
let slowTimer: ReturnType<typeof setInterval> | undefined;
let ticks = 0;

// Bump the tick and wake every subscribed component.
function publish(): void
  {
  ticks += 1;
  for (const listener of listeners)
    {
    listener();
    }
  }

// Start the shared timers on the first listener and stop them on the last;
// returns the unsubscribe.
function subscribe(onChange: () => void): () => void
  {
  if (listeners.size === 0)
    {
    fastTimer = setInterval(publish, 1000);
    slowTimer = setInterval(publish, 30000);
    }
  listeners.add(onChange);
  return () =>
    {
    listeners.delete(onChange);
    if (listeners.size === 0)
      {
      if (fastTimer !== undefined)
        {
        clearInterval(fastTimer);
        fastTimer = undefined;
        }
      if (slowTimer !== undefined)
        {
        clearInterval(slowTimer);
        slowTimer = undefined;
        }
      }
    };
  }

// `period` picks which tick the caller follows. The store value always
// changes on a tick (`ticks`), and the time is the real clock.
export function useNow(_period = 30000): number
  {
  const snap = useSyncExternalStore(subscribe, () => ticks, () => 0);
  void snap;
  return Date.now();
  }
