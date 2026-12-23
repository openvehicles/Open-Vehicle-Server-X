// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// One React hook over an RpcClient subscription: the snapshot and delta
// state of one subject for a page, with the retry and resubscribe policy
// (end reasons, HTTP statuses, version gaps) and per-page hooks for the
// auth endings.

import { useEffect, useRef, useState } from "react";
import
  {
  applyChanges,
  type Change,
  type Json,
  type RpcClient,
  type SubEvent,
  versionFollows,
  }
  from "./rpc";

export type SubState =
  {
  data: Json | null;
  status: "idle" | "live" | "closed";
  error: string | null;
  httpStatus: number | null;
  changes: Change[];
  };

export type SubHooks =
  {
  onEnd?: (reason: string) => boolean;
  onError?: (status: number) => boolean;
  };

// Subscribe for the life of the effect; the state carries the data, the
// status, the error, the HTTP status of a refused create, and the raw
// changes for pages that animate them.
export function useSubscription(client: RpcClient | null, method: string, params: Json, hooks?: SubHooks, attempt = 0): SubState
  {
  const [data, setData] = useState<Json | null>(null);
  const [status, setStatus] = useState<SubState["status"]>("idle");
  const [error, setError] = useState<string | null>(null);
  const [httpStatus, setHttpStatus] = useState<number | null>(null);
  const [changes, setChanges] = useState<Change[]>([]);
  const key = JSON.stringify(params);
  const hooksRef = useRef(hooks);
  hooksRef.current = hooks;
  const previous = useRef("");

  useEffect(() =>
    {
    if (!client)
      {
      return;
      }
    const rpc = client;
    let version = 0;
    let current: Json | null = null;
    let delay = 1000;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let stop = () =>
      {
      };
    let alive = true;
    // A re-subscribe of the same subscription (a new `attempt`) keeps the
    // last snapshot on screen, so a list that re-opens after a create does
    // not flash empty. A different method or different params is a different
    // subject, and the old snapshot must not show under it.
    if (previous.current !== `${method} ${key}`)
      {
      setData(null);
      }
    previous.current = `${method} ${key}`;
    setStatus("idle");
    setError(null);
    setHttpStatus(null);
    setChanges([]);

    // Cancel a pending retry, if one is set.
    function clearTimer(): void
      {
      if (timer)
        {
        clearTimeout(timer);
        timer = null;
        }
      }

    // Schedule the next attempt with the doubled delay.
    function later(run: () => void): void
      {
      clearTimer();
      const wait = delay;
      delay = Math.min(delay * 2, 30_000);
      timer = setTimeout(() =>
        {
        timer = null;
        if (alive)
          {
          run();
          }
        }, wait);
      }

    const listen = (event: SubEvent) =>
      {
      if (!alive)
        {
        return;
        }
      if (event.kind === "closed")
        {
        setStatus("closed");
        return;
        }
      if (event.kind === "end")
        {
        if (hooksRef.current?.onEnd?.(event.reason) === true || event.reason === "deleted")
          {
          setStatus("closed");
          return;
          }
        if (event.reason === "limit" || event.reason === "unavailable")
          {
          later(open);
          return;
          }
        open();
        return;
        }
      if (event.kind === "error")
        {
        setHttpStatus(event.status);
        setError(event.message);
        if (hooksRef.current?.onError?.(event.status) === true)
          {
          setStatus("closed");
          return;
          }
        if (event.status === 401 || event.status === 403 || event.status === 404)
          {
          setStatus("closed");
          return;
          }
        if (event.status === 429 || event.status >= 500)
          {
          later(open);
          return;
          }
        setStatus("closed");
        return;
        }
      if (event.kind === "snapshot")
        {
        delay = 1000;
        version = event.version;
        current = event.data;
        setData(event.data);
        setChanges([]);
        setStatus("live");
        setError(null);
        setHttpStatus(null);
        return;
        }
      if (!versionFollows(version, event.version))
        {
        open();
        return;
        }
      current = applyChanges(current, event.changes);
      version = event.version;
      setChanges(event.changes);
      setData(current);
      setStatus("live");
      rpc.ack(event.subscription, event.version);
      };

    // (Re)open the subscription from scratch: version 0, no snapshot.
    function open()
      {
      clearTimer();
      stop();
      version = 0;
      current = null;
      stop = rpc.subscribe(method, JSON.parse(key) as Json, listen);
      }

    open();
    return () =>
      {
      alive = false;
      clearTimer();
      stop();
      };
    }, [client, method, key, attempt]);

  return { data, status, error, httpStatus, changes };
  }
