// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { cn } from "cn";

// The one page frame, at the top of the content column. Breadcrumb, then
// the title row (title, badge, page actions right), then an optional
// one-line description, then the page's tab strip (passed as `tabs` by
// the caller, who owns the tab state).
export function PageHeader({ title, badge, breadcrumbs, description, actions, tabs, className }: {
  title: ReactNode;
  badge?: ReactNode;
  breadcrumbs?: ReactNode[];
  description?: ReactNode;
  actions?: ReactNode;
  tabs?: ReactNode;
  className?: string;
  })
  {
  return (
    <div className={cn("flex flex-col gap-3", className)} data-page-header>
      {breadcrumbs === undefined || breadcrumbs.length === 0 ? null : (
        <nav aria-label="Breadcrumb" className="flex items-center gap-1 text-xs text-muted-foreground">
          {breadcrumbs.map((crumb, index) => (
            <span key={index} className="flex items-center gap-1">
              {index > 0 ? <ChevronRight className="size-3" /> : null}
              {crumb}
            </span>
          ))}
        </nav>
        )}
      <div className="flex flex-wrap items-center gap-2">
        <h1 className="text-xl font-semibold">{title}</h1>
        {badge}
        {actions ? <div className="ml-auto flex shrink-0 items-center gap-2">{actions}</div> : null}
      </div>
      {description ? <p className="text-sm text-muted-foreground" data-page-description>{description}</p> : null}
      {tabs}
    </div>
    );
  }
