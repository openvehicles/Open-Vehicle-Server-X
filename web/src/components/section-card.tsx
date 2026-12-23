// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ComponentProps, ReactNode } from "react";
import { cn } from "cn";
import { Card, CardAction, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card";

// One card anatomy. Header: a 16 px icon and the title on the left, at most
// one action on the right, an optional one-line description under the title.
// Then the body. Then an optional footer of actions, left-aligned.
// The gaps are fixed, whatever the card holds: 12 px from the title to the
// description, 16 px from the header to the body. The shadcn card's own
// spacing is zeroed here so a card with a description and one without do
// not drift apart.
export function SectionCard({ title, icon, action, description, footer, children, className, contentClassName, ...rest }: {
  title: ReactNode;
  icon?: ReactNode;
  action?: ReactNode;
  description?: ReactNode;
  footer?: ReactNode;
  children: ReactNode;
  className?: string;
  contentClassName?: string;
  } & Omit<ComponentProps<"div">, "title" | "children" | "className">)
  {
  return (
    <Card className={cn("h-full gap-4 pt-0", className)} {...rest}>
      <CardHeader className="gap-0 bg-card-header pb-0">
        <CardTitle className="flex items-center gap-2 text-base font-semibold text-card-title-foreground">
          {icon ? <span className="text-card-title-foreground [&_svg]:size-4">{icon}</span> : null}
          {title}
        </CardTitle>
        {description ? <CardDescription className="mt-3 text-card-title-foreground/85">{description}</CardDescription> : null}
        {action ? (
          <CardAction className="[&_[data-slot=badge]]:border-card-title-foreground/50 [&_[data-slot=badge]]:bg-transparent [&_[data-slot=badge]]:text-card-title-foreground [&_[data-slot=button]]:border-card-title-foreground/40 [&_[data-slot=button]]:bg-transparent [&_[data-slot=button]]:text-card-title-foreground [&_[data-slot=button]]:hover:bg-card-title-foreground/15 [&_[data-slot=button]]:hover:text-card-title-foreground">{action}</CardAction>
          ) : null}
      </CardHeader>
      <CardContent className={cn("flex flex-col gap-3", contentClassName)}>{children}</CardContent>
      {footer ? <CardFooter className="justify-start gap-2">{footer}</CardFooter> : null}
    </Card>
    );
  }
