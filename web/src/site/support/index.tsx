// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { ArrowLeft } from "lucide-react";
import { href, navClick, type Place, type SupportView } from "../../router";
import { NewTicket } from "./new";
import { TicketListPane } from "./list";
import { TicketPane } from "./ticket";

// Support (SPEC §26.5, §26.10): the ticket list (own tickets, or the queue
// for support engineers), a new ticket, and a ticket. Shown signed in only;
// the shell shows the sign-in form otherwise. At a viewport of 1100 px and
// up the list and the ticket sit side by side (SPEC §26.10); below that
// width one or the other, with a Back link.

const SPLIT_MIN = 1100;

// True from 1100 px up (SPEC §26.10's split point), tracked across resizes.
function useWide(): boolean
  {
  const [wide, setWide] = useState(() => window.innerWidth >= SPLIT_MIN);
  useEffect(() =>
    {
    const onResize = () => setWide(window.innerWidth >= SPLIT_MIN);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
    }, []);
  return wide;
  }

export function Support({ at, go }: { at: SupportView; go: (place: Place) => void })
  {
  const wide = useWide();
  if (at.view === "new")
    {
    return (
      <div className="mx-auto w-full max-w-6xl px-4 py-6">
        <NewTicket go={go} />
      </div>
      );
    }
  if (at.view === "list")
    {
    return (
      <div className="mx-auto w-full max-w-6xl px-4 py-6">
        <TicketListPane query={at.query} go={go} />
      </div>
      );
    }
  if (wide)
    {
    return (
      <div className="mx-auto flex w-full max-w-6xl items-start gap-6 px-4 py-6" data-split-view>
        <div className="w-[380px] shrink-0" data-split-list>
          <TicketListPane query={at.from ?? ""} go={go} activeId={at.id} compact />
        </div>
        <div className="min-w-0 flex-1">
          <TicketPane id={at.id} go={go} />
        </div>
      </div>
      );
    }
  const back: Place = { name: "support", at: { view: "list", query: at.from ?? "" } };
  return (
    <div className="mx-auto w-full max-w-6xl px-4 py-6">
      <a
        href={href(back)}
        onClick={navClick(go, back)}
        className="inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground"
        data-back-link
        >
        <ArrowLeft className="size-4" />
        Back to support
      </a>
      <div className="mt-4">
        <TicketPane id={at.id} go={go} />
      </div>
    </div>
    );
  }
