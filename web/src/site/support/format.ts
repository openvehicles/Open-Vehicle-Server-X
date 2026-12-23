// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { absoluteTime, formatDuration } from "../../lib/time";
import type { DiscussEvent, TicketActivity } from "./api";

// The sentences of a ticket timeline (SPEC §26.5): event posts render as
// one muted line each, activity rows as one line each. Raw codes
// (`grant.created`) and epoch numbers never reach the page.

// Every place a ticket's vehicle shows reads `{id} — {name}` (SPEC
// §26.13 "Vehicle"); the id alone when there is no name.
export function vehicleLine(id: string, name: string | null): string
  {
  return name === null || name === "" ? id : `${id} — ${name}`;
  }

// The access phrase of a grant's perms string (SPEC §26.13).
export function permsPhrase(perms: string): string
  {
  return perms === "read,command" ? "read and command" : "read";
  }

// The panel's duration choices are 24 hours, 48 hours and 7 days; the
// sentence says the span the same way. Spans up to 3 days read in hours,
// longer whole spans in days.
export function grantDurationPhrase(ms: number): string
  {
  if (!Number.isFinite(ms) || ms <= 0)
    {
    return "";
    }
  const hours = ms / 3_600_000;
  if (Number.isInteger(hours) && hours <= 72)
    {
    return hours === 1 ? "1 hour" : `${hours} hours`;
    }
  const days = ms / 86_400_000;
  if (Number.isInteger(days))
    {
    return days === 1 ? "1 day" : `${days} days`;
    }
  return formatDuration(ms / 1000);
  }

// Who an assignment or grant names. The server's event JSON says `to`
// (crates/ovms-discuss/src/support.rs); older shapes said `assignee` or
// `grantee`, and the brief's fixtures both.
function eventWho(event: DiscussEvent): string
  {
  for (const key of ["to", "assignee", "grantee"])
    {
    const value = event[key];
    if (typeof value === "string" && value !== "" && value !== "nobody")
      {
      return value;
      }
    }
  return "";
  }

// `at` is the post's `created_at`; `first` says the event is the first
// timeline item, so `opened` is the ticket's real opening — anywhere else
// a reply from a closed ticket reopened it (round sui2, finding 2).
export function eventSentence(event: DiscussEvent, at: string, first = false): string
  {
  const by = typeof event.by === "string" && event.by !== "" ? event.by : "support";
  const who = eventWho(event);
  switch (event.kind)
    {
    case "opened":
      return `${by} ${first ? "opened" : "reopened"} the ticket`;
    case "reopened":
      return `${by} reopened the ticket`;
    case "answered":
      return `${by} marked the ticket answered`;
    case "closed":
      return `${by} closed the ticket`;
    case "auto_closed":
      return `${by} closed the ticket automatically`;
    case "assigned":
      // SPEC §26.13 "Assignment": "{by} assigned the ticket to
      // {assignee}", plain, whoever it is.
      return `${by} assigned the ticket to ${who === "" ? "an engineer" : who}`;
    case "unassigned":
      return `${by} unassigned the ticket`;
    case "request_access":
      return `${by} asked the opener for access to the vehicle`;
    case "grant":
    case "grant_created":
      {
      const perms = typeof event.perms === "string" && event.perms !== "" ? event.perms : "read";
      const hours = typeof event.hours === "number" && Number.isFinite(event.hours) ? event.hours : Number.NaN;
      const expires = typeof event.expires_at === "string" ? event.expires_at : "";
      // The server says the span in `hours`; a server that says
      // `expires_at` instead gets the span from the two moments.
      const span = Number.isNaN(hours)
        ? grantDurationPhrase(Date.parse(expires) - Date.parse(at))
        : grantDurationPhrase(hours * 3_600_000);
      const until = !Number.isNaN(hours) || Number.isNaN(Date.parse(expires)) ? "" : `, until ${absoluteTime(expires)}`;
      return `${by} gave ${who} ${permsPhrase(perms)} access${span === "" ? "" : ` for ${span}`}${until}`;
      }
    case "revoke":
    case "revoked":
    case "grant_revoked":
      return who === "" ? `${by} revoked access` : `${by} revoked ${who}'s access`;
    default:
      return `${by} changed the ticket`;
    }
  }

// The `detail` of a grant row is space-separated `key=value` pairs
// ("grantee=bob perms=read expires_at=…", crates/ovms-http/src/handle.rs);
// a `view` row lists the operations read, a `command` row holds the
// command itself, `grant.expired` carries none.
function detailPairs(detail: string): Record<string, string>
  {
  const out: Record<string, string> = {};
  for (const token of detail.split(" "))
    {
    const eq = token.indexOf("=");
    if (eq > 0)
      {
      out[token.slice(0, eq)] = token.slice(eq + 1);
      }
    }
  return out;
  }

// One access-log row as a sentence; the raw `key=value` pairs of a grant row are decoded first.
export function activitySentence(row: TicketActivity): string
  {
  switch (row.kind)
    {
    case "view":
      return `${row.actor} viewed ${row.detail}`;
    case "command":
      return `${row.actor} sent a command: ${row.detail}`;
    case "grant.created":
      {
      const pairs = detailPairs(row.detail);
      const who = pairs.grantee ?? row.actor;
      const perms = typeof pairs.perms === "string" && pairs.perms !== "" ? `${permsPhrase(pairs.perms)} ` : "";
      const until = typeof pairs.expires_at === "string" && !Number.isNaN(Date.parse(pairs.expires_at))
        ? `, until ${absoluteTime(pairs.expires_at)}`
        : "";
      return `${who}'s ${perms}access started${until}`;
      }
    case "grant.revoked":
      return `${row.actor}'s access was revoked`;
    case "grant.expired":
      return `${row.actor}'s access expired`;
    default:
      return `${row.actor} ${row.detail}`;
    }
  }

// An attachment size as B / KB / MB for the link line.
export function formatBytes(size: number): string
  {
  if (!Number.isFinite(size) || size < 0)
    {
    return "";
    }
  if (size < 1024)
    {
    return `${size} B`;
    }
  if (size < 1024 * 1024)
    {
    return `${(size / 1024).toFixed(1)} KB`;
    }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  }
