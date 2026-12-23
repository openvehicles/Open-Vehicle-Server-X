// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { Children, cloneElement, isValidElement } from "react";
import type { ReactElement, ReactNode } from "react";
import { cn } from "cn";

const SPAN = "xl:col-span-2";

// A child spans both columns when it already carries the span class. The
// class may sit on a DOM child or on a component child (SectionCard passes
// className through to its root), so the child's own props are enough.
function alreadySpans(child: ReactNode): boolean
  {
  if (!isValidElement(child))
    {
    return false;
    }
  const props = child.props as { className?: unknown };
  return typeof props.className === "string" && props.className.includes(SPAN);
  }

// Walk the children the way the two-column grid lays them out. A spanning
// child closes the current row, so the column cursor returns to 0. A half
// child takes column 0, then column 1. A half child that lands alone in its
// row — it is in column 0 and the next child spans, or it is the last child —
// is the one that should span instead of sitting at half width.
function loneHalf(items: ReactNode[]): boolean[]
  {
  const lone = items.map(() => false);
  let column = 0;
  for (let index = 0; index < items.length; index += 1)
    {
    if (alreadySpans(items[index]))
      {
      column = 0;
      continue;
      }
    const next = items[index + 1];
    if (column === 0 && (next === undefined || alreadySpans(next)))
      {
      lone[index] = true;
      }
    column = column === 0 ? 1 : 0;
    }
  return lone;
  }

// The one card grid. One column below 1280 px, two from xl up. Cards in a
// row stretch to the same height; a card that needs the full width carries
// `xl:col-span-2` on its own className. A half card left alone in its row
// spans both columns instead of sitting at half width.
export function CardGrid({ children, className }: { children: ReactNode; className?: string })
  {
  // `toArray` drops null, undefined and booleans and flattens fragments, so
  // the count is the cards that actually render.
  const items = Children.toArray(children);
  const lone = loneHalf(items);
  return (
    <div className={cn("grid grid-cols-1 items-stretch gap-4 xl:grid-cols-2", className)} data-card-grid>
      {items.map((child, index) =>
        {
        if (!lone[index])
          {
          return child;
          }
        // The span class has to be on the DOM node that is the grid item.
        // Cloning it onto a component child leaves it on the component's
        // props, and the node the grid lays out keeps its half width. So
        // the class goes on the child's own element when that element is a
        // DOM node, and on a wrapper — which is then the grid item — when
        // the child is a component.
        if (isValidElement(child) && typeof child.type === "string")
          {
          const element = child as ReactElement<{ className?: string }>;
          return cloneElement(element, { key: index, className: cn(element.props.className, SPAN) });
          }
        return (
          <div key={index} className={cn("flex flex-col", SPAN)}>
            {child}
          </div>
          );
        })}
    </div>
    );
  }

// The old name. Every card row is a CardGrid now.
export function PageGrid({ children, className }: { children: ReactNode; className?: string })
  {
  return <CardGrid className={className}>{children}</CardGrid>;
  }
