// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The vehicle page's Shell tab: the module command console. It sends
// commands over `vehicle.commands.create` and follows their monitor
// subscriptions for the output; the log lives in an in-memory store keyed
// by session generation, so it survives tab switches and reconnects while
// never touching web storage.

import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { CopyButton } from "@/components/copy-button";
import { UNKNOWN, settleCommand } from "../command";
import { ApiError, errorDetail, type Json, type Row } from "../rpc";
import { asRow } from "../rows";
import { useSession } from "../session";
import { useSubscription } from "../use-subscription";

const LIMIT = 200;
const SECRET = ["config set", "unlock", "valet", "lock"];

// The quick commands of the pinned bar (round W3): one tap sends the
// command, the way the Status tab's buttons did.
const QUICK: [string, string][] =
  [
  ["stat", "Status"],
  // The module's support summary (owner, 2026-12-19): a long text blob.
  ["module summary", "Module summary"],
  ["charge start", "Start charge"],
  ["charge stop", "Stop charge"],
  ["lock", "Lock"],
  ["unlock", "Unlock"],
  ["valet", "Valet"],
  ["wakeup", "Wake"],
  ];

type Entry =
  {
  key: string;
  text: string;
  state: string;
  output: string;
  result: number | null;
  at: string;
  commandId: string;
  recover: boolean;
  };

type Memory =
  {
  entries: Entry[];
  history: string[];
  listen: (() => void) | null;
  };

const memory = new Map<string, Memory>();
let entrySeq = 0;
let activeGeneration = 0;

// The per-vehicle log store of this session generation, created on demand.
function slot(generation: number, id: string): Memory
  {
  const key = `${generation}:${id}`;
  let found = memory.get(key);
  if (!found)
    {
    found = { entries: [], history: [], listen: null };
    memory.set(key, found);
    }
  return found;
  }

// Nudge every mounted shell of this vehicle to re-read its store.
function publish(generation: number, id: string): void
  {
  slot(generation, id).listen?.();
  }

// Drop the stores of older session generations; a login's log is not carried across.
export function setShellGeneration(next: number): void
  {
  if (next === activeGeneration)
    {
    return;
    }
  activeGeneration = next;
  for (const key of [...memory.keys()])
    {
    if (!key.startsWith(`${next}:`))
      {
      memory.delete(key);
      }
    }
  }

// Clear every shell store; the tests call this between cases.
export function resetShellLogs(): void
  {
  memory.clear();
  }

// A fresh log-entry key.
function nextKey(): string
  {
  entrySeq += 1;
  return `e${entrySeq}`;
  }

// The text shown for a secret command (`SECRET` prefixes): the command with its argument hidden.
export function maskedText(text: string): string | null
  {
  const lower = text.trim().toLowerCase();
  for (const prefix of SECRET)
    {
    if (lower === prefix || lower.startsWith(`${prefix} `))
      {
      return `${prefix} ***`;
      }
    }
  return null;
  }

// The wall-clock time of an entry stamp, `hh:mm:ss`, or "" when unparsable.
function localTime(at: string): string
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

// The string member of a row, or "" when absent or not a string.
function textOf(row: Row | null, name: string): string
  {
  const value = row?.[name];
  return typeof value === "string" ? value : "";
  }

// The command result of a row, keeping the previous value when the row omits it.
function resultOf(row: Row | null, previous: number | null): number | null
  {
  const value = row?.result;
  return typeof value === "number" ? value : previous;
  }

// Overlay a command row onto an entry, leaving members the row omits alone.
function mergeEntry(entry: Entry, row: Row | null): Entry
  {
  if (!row)
    {
    return entry;
    }
  const state = textOf(row, "state");
  const output = row.output;
  const at = textOf(row, "updated_at") || textOf(row, "created_at");
  const commandId = textOf(row, "id");
  return {
    ...entry,
    state: state === "" ? entry.state : state,
    output: typeof output === "string" ? output : entry.output,
    result: resultOf(row, entry.result),
    at: at === "" ? entry.at : at,
    commandId: commandId === "" ? entry.commandId : commandId,
    };
  }

// Whether the vehicle's own `vehicle.get` says the module is online; null when unknown.
function onlineOf(data: Json | null): boolean | null
  {
  const doc = asRow(data);
  if (!doc)
    {
    return null;
    }
  const connection = doc.connection;
  if (!connection || typeof connection !== "object" || Array.isArray(connection))
    {
    return false;
    }
  return connection.online === true;
  }

// True when the log is scrolled to (within 24 px of) its bottom.
function atBottom(el: HTMLElement): boolean
  {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= 24;
  }

// The `pre` classes of command output; errors are tinted.
function preClass(error: boolean): string
  {
  const base = "whitespace-pre-wrap break-words [overflow-wrap:anywhere] font-mono text-sm";
  return error ? `${base} text-status-error` : base;
  }

// The console tab of the vehicle page: send commands, watch the output.
export function ShellTab({ id, presence, locked, onDenied }: { id: string; presence?: boolean | null; locked?: boolean; onDenied?: () => void })
  {
  const session = useSession();
  const generation = session.generation ?? 0;
  const link = session.link ?? "live";
  const client = session.client;
  const own = useSubscription(presence === undefined ? client : null, "vehicle.get", { vehicle_id: id });
  const known = presence !== undefined ? presence : onlineOf(own.data);
  const online = known === true && !locked;
  const [entries, setEntries] = useState<Entry[]>(() => slot(generation, id).entries.slice());
  const [line, setLine] = useState("");
  const cursor = useRef(slot(generation, id).history.length);
  const draft = useRef("");
  const stick = useRef(true);
  const force = useRef(false);
  const logRef = useRef<HTMLDivElement>(null);
  const seen = useRef(`${generation}:${id}`);
  if (seen.current !== `${generation}:${id}`)
    {
    seen.current = `${generation}:${id}`;
    const found = slot(generation, id);
    setEntries(found.entries.slice());
    setLine("");
    draft.current = "";
    cursor.current = found.history.length;
    }

  useEffect(() =>
    {
    const found = slot(generation, id);
    found.listen = () =>
      {
      setEntries(found.entries.slice());
      };
    setEntries(found.entries.slice());
    return () =>
      {
      if (slot(generation, id).listen === found.listen)
        {
        found.listen = null;
        }
      };
    }, [generation, id]);

  useEffect(() =>
    {
    if (link !== "live" || !client)
      {
      return;
      }
    const pending = slot(generation, id).entries.filter((entry) => entry.recover && entry.commandId !== "");
    for (const entry of pending)
      {
      entry.recover = false;
      const commandId = entry.commandId;
      void settleCommand(client, id, commandId).then((settled) =>
        {
        const found = slot(generation, id).entries.find((item) => item.key === entry.key);
        if (!found)
          {
          return;
          }
        if (!settled)
          {
          replace(generation, id, entry.key, { ...found, state: "error", output: UNKNOWN, recover: false });
          return;
          }
        replace(generation, id, entry.key,
          {
          ...found,
          state: settled.state,
          output: settled.output,
          result: settled.result,
          at: settled.at === "" ? found.at : settled.at,
          recover: false,
          });
        });
      }
    }, [link, client, generation, id]);

  useLayoutEffect(() =>
    {
    const el = logRef.current;
    if (!el)
      {
      return;
      }
    if (force.current || stick.current)
      {
      el.scrollTop = el.scrollHeight;
      }
    force.current = false;
    stick.current = atBottom(el);
    }, [entries]);

  // Track whether the user is at the bottom, so new output only autoscrolls when they were.
  function onLogScroll(): void
    {
    const el = logRef.current;
    if (!el)
      {
      return;
      }
    stick.current = atBottom(el);
    }

  // Walk the command history with the arrow keys; ArrowDown past the end restores the draft.
  function onKey(event: KeyboardEvent<HTMLInputElement>)
    {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown")
      {
      return;
      }
    event.preventDefault();
    const past = slot(generation, id).history;
    if (event.key === "ArrowUp")
      {
      if (past.length === 0)
        {
        return;
        }
      if (cursor.current >= past.length)
        {
        draft.current = line;
        }
      const next = cursor.current <= 0 ? 0 : Math.min(cursor.current, past.length) - 1;
      cursor.current = next < 0 ? 0 : next;
      setLine(past[cursor.current] ?? "");
      return;
      }
    if (cursor.current >= past.length - 1)
      {
      cursor.current = past.length;
      setLine(draft.current);
      return;
      }
    cursor.current += 1;
    setLine(past[cursor.current] ?? "");
    }

  // Keep the in-progress draft so history navigation can restore it.
  function onLine(value: string): void
    {
    setLine(value);
    if (cursor.current >= slot(generation, id).history.length)
      {
      draft.current = value;
      }
    }

  // One send path for the input line and the quick chips alike. The line
  // handling (clearing, draft, history) stays with the form; `run` only
  // sends and follows.
  async function run(text: string)
    {
    if (!online || text.trim() === "")
      {
      return;
      }
    const masked = maskedText(text);
    const shown = masked ?? text;
    const found = slot(generation, id);
    if (!masked)
      {
      found.history = [...found.history, text].slice(-LIMIT);
      }
    cursor.current = found.history.length;
    const key = nextKey();
    const entry: Entry =
      {
      key,
      text: shown,
      state: "pending",
      output: "",
      result: null,
      at: new Date().toISOString(),
      commandId: "",
      recover: false,
      };
    found.entries = [...found.entries, entry].slice(-LIMIT);
    force.current = true;
    stick.current = true;
    publish(generation, id);
    if (!client)
      {
      fail(generation, id, key, "The connection is down.");
      return;
      }
    try
      {
      const result = await client.call("vehicle.commands.create",
        {
        vehicle_id: id,
        monitor: true,
        body: { text },
        });
      const row = asRow(result);
      const current = slot(generation, id).entries.find((item) => item.key === key);
      if (!current)
        {
        return;
        }
      const merged = mergeEntry(current, row);
      replace(generation, id, key, merged);
      const monitor = row && typeof row.monitor === "object" && row.monitor && !Array.isArray(row.monitor) ? row.monitor : null;
      const subscription = monitor && typeof monitor.subscription === "string" ? monitor.subscription : "";
      if (subscription === "" || merged.state !== "pending")
        {
        return;
        }
      const stop = client.follow(subscription, (event) =>
        {
        if (event.kind === "closed")
          {
          stop();
          const live = slot(generation, id).entries.find((item) => item.key === key);
          if (live && live.state === "pending")
            {
            replace(generation, id, key, { ...live, recover: live.commandId !== "" });
            if (live.commandId === "")
              {
              fail(generation, id, key, UNKNOWN);
              }
            }
          return;
          }
        if (event.kind === "end")
          {
          const reason = event.reason;
          if (reason === "completed" || reason === "failed" || reason === "expired")
            {
            const live = slot(generation, id).entries.find((item) => item.key === key);
            if (live && live.state === "pending")
              {
              replace(generation, id, key, { ...live, state: reason });
              }
            }
          stop();
          return;
          }
        if (event.kind !== "update")
          {
          return;
          }
        let next = slot(generation, id).entries.find((item) => item.key === key);
        if (!next)
          {
          return;
          }
        for (const change of event.changes)
          {
          if (!("replace" in change))
            {
            continue;
            }
          const patch = change.replace.row ?? change.replace.patch ?? null;
          next = mergeEntry(next, asRow(patch ?? null));
          }
        replace(generation, id, key, next);
        client.ack(subscription, event.version);
        });
      }
    catch (caught)
      {
      if (caught instanceof ApiError && (caught.status === 403 || caught.status === 404))
        {
        onDenied?.();
        }
      fail(generation, id, key, commandError(caught));
      }
    }

  // Send the input line and clear it; the draft is dropped once sent.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    const text = line;
    if (!online || text.trim() === "")
      {
      return;
      }
    setLine("");
    draft.current = "";
    await run(text);
    }

  // Empty this vehicle's log.
  function clearLog()
    {
    const found = slot(generation, id);
    found.entries = [];
    force.current = true;
    stick.current = true;
    publish(generation, id);
    }

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col">
      {/* The log fills the tab; the command bar is pinned under it and
          stays visible while the output scrolls. */}
      <div ref={logRef} role="log" aria-label="Module console" onScroll={onLogScroll} className="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-y-auto rounded-lg border p-3" data-shell-log>
        {entries.length === 0 ? <p className="text-sm text-muted-foreground">No commands yet.</p> : null}
        {entries.map((entry) => <LogEntry key={entry.key} entry={entry} id={id} />)}
        <div />
      </div>
      {locked
        ? null
        : (
          <form className="flex shrink-0 flex-col gap-2 border-t bg-background pb-1 pt-2" data-shell-bar onSubmit={(event) => void submit(event)}>
            <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Quick commands">
              {QUICK.map(([text, label]) => (
                <Button key={text} type="button" size="sm" variant="outline" disabled={!online} onClick={() => void run(text)}>{label}</Button>
                ))}
              <Button type="button" size="sm" variant="ghost" className="ml-auto" disabled={entries.length === 0} onClick={clearLog}>Clear</Button>
            </div>
            <div className="flex gap-2">
              <Input
                aria-label="Command"
                placeholder="Command, e.g. stat"
                value={line}
                disabled={!online}
                autoComplete="off"
                spellCheck={false}
                onChange={(event) => onLine(event.target.value)}
                onKeyDown={onKey}
              />
              <Button type="submit" disabled={!online}>Send</Button>
            </div>
            {known === false ? <p className="text-sm text-muted-foreground">The module is offline.</p> : null}
          </form>
          )}
    </div>
    );
  }

// One console line, memoized. A publish rebuilds the entries array on
// every command send and every settle, so without this the whole log —
// up to LIMIT lines — is re-diffed each time: quadratic in the log
// length, which put the caps test alone at ~19 s against its 20 s
// budget. Unchanged entries keep object identity across publishes, so
// memo skips their re-render; the UI is byte-for-byte the same.
const LogEntry = memo(function LogEntry({ entry, id }: { entry: Entry; id: string })
  {
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex min-w-0 justify-end">
        <pre className={`max-w-[80%] min-w-0 ${preClass(false)} rounded-lg bg-muted px-3 py-2`}>{entry.text}</pre>
      </div>
      <div className="flex min-w-0 max-w-[80%] flex-col gap-1">
        <p className="text-xs text-muted-foreground">
          <span>{id}</span>
          {entry.at === "" ? null : <time className="ml-2" dateTime={entry.at} title={entry.at}>{localTime(entry.at)}</time>}
        </p>
        {entry.state !== "completed" && entry.state !== "error"
          ? (
            <p className="text-xs text-muted-foreground">
              {entry.state}
              {entry.result !== null && entry.state !== "pending" ? ` result ${entry.result}` : ""}
            </p>
            )
          : null}
        {entry.output !== ""
          ? (
            <div className="flex items-start gap-1">
              <pre className={`min-w-0 flex-1 ${preClass(entry.state === "error")}`}>{entry.output}</pre>
              <CopyButton value={entry.output} label="output" />
            </div>
            )
          : entry.state === "completed"
            ? <p className="text-xs text-muted-foreground">done</p>
            : null}
      </div>
    </div>
    );
  });

// Swap one entry in the store and publish.
function replace(generation: number, id: string, key: string, entry: Entry): void
  {
  const found = slot(generation, id);
  found.entries = found.entries.map((item) => item.key === key ? entry : item);
  publish(generation, id);
  }

// Mark an entry failed with the given output text.
function fail(generation: number, id: string, key: string, output: string): void
  {
  const found = slot(generation, id).entries.find((item) => item.key === key);
  if (!found)
    {
    return;
    }
  replace(generation, id, key, { ...found, state: "error", output, at: new Date().toISOString(), recover: false });
  }

// The message shown for a failed command send.
function commandError(caught: unknown): string
  {
  if (caught instanceof ApiError && (caught.status === 403 || caught.status === 404))
    {
    return "You can no longer command this vehicle.";
    }
  if (caught instanceof ApiError)
    {
    return `${caught.status} ${caught.code}: ${errorDetail(caught, caught.message)}`;
    }
  return errorDetail(caught, "The command failed.");
  }
