// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ComponentProps, ReactNode } from "react";
import { useSession } from "../session";
import { href, navClick, type Place } from "../router";
import { cn } from "cn";

// Rule 7: every username and vehicle id on screen is a link. A plain
// click goes through the router; ctrl-, alt-, shift- and middle-clicks
// keep the browser behaviour (new tab and friends). A user link only
// renders for an admin — a non-admin has no user page to open, so they
// see plain text.
export function EntityLink({ kind, id, children, className, ...rest }: {
  kind: "user" | "vehicle";
  id: string;
  children?: ReactNode;
  className?: string;
  } & Omit<ComponentProps<"a">, "href" | "onClick" | "children" | "className">)
  {
  const { account, go } = useSession();
  const text = children ?? id;
  if (kind === "user" && !account?.admin)
    {
    return <span className={className} {...rest}>{text}</span>;
    }
  const place: Place = kind === "user"
    ? { name: "admin", section: "users", user: id }
    : { name: "vehicle", id, tab: "status" };
  return (
    <a
      href={href(place)}
      onClick={navClick(go, place)}
      className={cn("text-link underline-offset-4 hover:underline", className)}
      {...rest}
    >
      {text}
    </a>
    );
  }
