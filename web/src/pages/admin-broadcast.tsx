// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Broadcast section of the admin screens (SPEC §33.12): one push
// message to every registered phone. The form card names the type and the
// message, says how many phones it would reach now (with the channels that
// are not configured on their own line), and asks before it sends. The
// progress card then polls every 2 s while the broadcast runs and shows
// the last result after it.

import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { Send as SendIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { SectionCard } from "@/components/section-card";
import { Textarea } from "@/components/ui/textarea";
import { absoluteTime } from "../lib/time";
import { errorDetail, rest, type Json, type Row } from "../rpc";

// The contract's text limit: 1 to 1,000 characters.
const TEXT_MAX = 1000;

// How often the progress card asks for the running broadcast's state.
const POLL_MS = 2000;

// The `phones` member of the broadcast state, counted once per channel and token.
export type PhonesView =
  {
  total: number;
  apns: number;
  fcm: number;
  expo: number;
  notConfigured: number;
  };

// The `last` member: the latest broadcast of this process, or null.
export type LastView =
  {
  type: string;
  total: number;
  sent: number;
  failed: number;
  startedAt: string;
  finishedAt: string | null;
  by: string;
  };

// Reads a numeric member; anything else counts as 0.
function num(row: Row, name: string): number
  {
  const value = row[name];
  return typeof value === "number" ? value : 0;
  }

// Maps the contract's `phones` onto the view type.
function phonesOf(row: Row): PhonesView
  {
  return {
    total: num(row, "total"),
    apns: num(row, "apns"),
    fcm: num(row, "fcm"),
    expo: num(row, "expo"),
    notConfigured: num(row, "not_configured"),
    };
  }

// Maps the contract's `last` onto the view type, or null when there was none.
function lastOf(value: Json | undefined): LastView | null
  {
  if (!value || typeof value !== "object" || Array.isArray(value) || typeof (value as Row).type !== "string")
    {
    return null;
    }
  const row = value as Row;
  const type = row.type;
  return {
    type: typeof type === "string" ? type : "",
    total: num(row, "total"),
    sent: num(row, "sent"),
    failed: num(row, "failed"),
    startedAt: typeof row.started_at === "string" ? row.started_at : "",
    finishedAt: typeof row.finished_at === "string" ? row.finished_at : null,
    by: typeof row.by === "string" ? row.by : "",
    };
  }

// Fetches the broadcast state and maps it.
export async function getBroadcast(): Promise<{ phones: PhonesView; last: LastView | null }>
  {
  const row = await rest("GET", "/api/v2/admin/push/broadcast") as Row;
  const phones = row.phones && typeof row.phones === "object" && !Array.isArray(row.phones) ? phonesOf(row.phones as Row) : phonesOf({});
  return {
    phones,
    last: lastOf(row.last),
    };
  }

// Starts a broadcast; the answer is the state taken at the start.
export async function createBroadcast(type: string, text: string): Promise<{ phones: PhonesView; last: LastView | null }>
  {
  const row = await rest("POST", "/api/v2/admin/push/broadcast", { type, text }) as Row;
  const phones = row.phones && typeof row.phones === "object" && !Array.isArray(row.phones) ? phonesOf(row.phones as Row) : phonesOf({});
  return {
    phones,
    last: lastOf(row.last),
    };
  }

// Formats a contract timestamp; falls back to the raw value.
function formatDate(value: string): string
  {
  const formatted = absoluteTime(value);
  return formatted === "" ? value : formatted;
  }

// The Broadcast tab of the admin screens.
export function AdminBroadcast()
  {
  const [phones, setPhones] = useState<PhonesView | null>(null);
  const [last, setLast] = useState<LastView | null>(null);
  const [kind, setKind] = useState("info");
  const [text, setText] = useState("");
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // The poll timer lives in a ref, so the polling effect can be cancelled
  // when the component goes away.
  const poll = useRef<ReturnType<typeof setInterval> | null>(null);

  const load = useCallback(async () =>
    {
    try
      {
      const state = await getBroadcast();
      setPhones(state.phones);
      setLast(state.last);
      setLoadError(null);
      }
    catch (caught)
      {
      setLoadError(errorDetail(caught, "The broadcast state could not be loaded."));
      }
    }, []);

  useEffect(() =>
    {
    void load();
    return () =>
      {
      if (poll.current !== null)
        {
        clearInterval(poll.current);
        poll.current = null;
        }
      };
    }, [load]);

  // While a broadcast runs, poll every 2 s; the finished state stops it.
  const running = last !== null && last.finishedAt === null;
  useEffect(() =>
    {
    if (!running)
      {
      return;
      }
    poll.current = setInterval(() =>
      {
      void load();
      }, POLL_MS);
    return () =>
      {
      if (poll.current !== null)
        {
        clearInterval(poll.current);
        poll.current = null;
        }
      };
    }, [running, load]);

  const chars = [...text].length;
  const sendable = text.trim() !== "" && chars <= TEXT_MAX && !running;

  async function send()
    {
    setBusy(true);
    setError(null);
    try
      {
      const state = await createBroadcast(kind, text);
      setPhones(state.phones);
      setLast(state.last);
      setConfirming(false);
      setText("");
      }
    catch (caught)
      {
      // The server's own detail shows on the page (a running broadcast,
      // for one), so the dialog closes.
      setConfirming(false);
      setError(errorDetail(caught, "The broadcast was not sent."));
      }
    finally
      {
      setBusy(false);
      }
    }

  function submit(event: FormEvent)
    {
    event.preventDefault();
    if (sendable)
      {
      // The dialog names the number of phones as it is now.
      void load();
      setConfirming(true);
      }
    }

  return (
    <div className="flex flex-col gap-4">
      {error === null && loadError === null ? null : <p role="alert" className="text-sm text-status-error" data-broadcast-error>{error ?? loadError}</p>}
      <SectionCard title="Broadcast" icon={<SendIcon />} description="One push message to every registered phone. It is not stored in any vehicle's history.">
        <form className="flex flex-col gap-4" onSubmit={submit} data-broadcast-form>
          <div className="flex flex-col gap-2">
            <Label htmlFor="broadcast-type">Type</Label>
            <Select value={kind} onValueChange={(value) =>
              {
              if (value === "info" || value === "alert")
                {
                setKind(value);
                }
              }}>
              <SelectTrigger id="broadcast-type" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="info">Info</SelectItem>
                <SelectItem value="alert">Alert</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <div className="flex flex-col gap-2">
            <Label htmlFor="broadcast-text">Message</Label>
            <Textarea
              id="broadcast-text"
              value={text}
              onChange={(event) => setText(event.target.value)}
              rows={4}
              placeholder="What every phone should read."
            />
            <p className="text-sm text-muted-foreground" data-char-count>{chars} / {TEXT_MAX} characters</p>
          </div>
          <div className="flex flex-col gap-1">
            <p className="text-sm" data-reach>
              {phones === null ? "Counting the phones…" : `This reaches ${phones.total} ${phones.total === 1 ? "phone" : "phones"}.`}
            </p>
            {phones !== null && phones.notConfigured > 0 ? (
              <p className="text-sm text-muted-foreground" data-not-configured>
                {phones.notConfigured} {phones.notConfigured === 1 ? "phone uses" : "phones use"} a push service that is not configured on this server and will be skipped.
              </p>
              ) : null}
          </div>
          <div>
            <Button type="submit" disabled={!sendable || busy}>Send broadcast</Button>
          </div>
        </form>
      </SectionCard>
      {last === null ? null : (
        <SectionCard title={running ? "Sending" : "Last broadcast"} icon={<SendIcon />} data-broadcast-progress>
          <dl className="grid grid-cols-[10rem_1fr] gap-y-1 text-sm">
            <dt>Type</dt>
            <dd data-progress-type>{last.type}</dd>
            <dt>Started</dt>
            <dd>{formatDate(last.startedAt)}</dd>
            <dt>Finished</dt>
            <dd data-progress-finished>{last.finishedAt === null ? "still running" : formatDate(last.finishedAt)}</dd>
            <dt>Phones</dt>
            <dd aria-live="polite" data-progress-counts>{last.sent} sent, {last.failed} failed, of {last.total} {last.total === 1 ? "phone" : "phones"}</dd>
            <dt>Sent by</dt>
            <dd>{last.by}</dd>
          </dl>
          {running ? <p role="status" className="text-sm text-muted-foreground" data-progress-running>Progress refreshes every 2 s.</p> : null}
        </SectionCard>
        )}
      <ConfirmDialog
      open={confirming}
      title="Send broadcast"
      body={`Send this ${kind === "alert" ? "alert" : "info"} message to ${phones?.total ?? 0} ${phones?.total === 1 ? "phone" : "phones"}?\n\n${text}`}
      confirmLabel="Send broadcast"
      busy={busy}
      onConfirm={() => void send()}
      onCancel={() =>
        {
        setConfirming(false);
        }}
      />
    </div>
    );
  }
