// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"use client"

// The shadcn/base-ui dialog, vendored for the web console and restyled
// onto the house tokens (SPEC §30 ui rules): the modal the reauth prompt,
// ConfirmDialog and detail popups are built on.

import * as React from "react"
import { Dialog as DialogPrimitive } from "@base-ui/react/dialog"
import { cn } from "cn"

import { Button } from "@/components/ui/button"
import { XIcon } from "lucide-react"

// The dialog root: owns the open state.
function Dialog({ ...props }: DialogPrimitive.Root.Props)
  {
  return <DialogPrimitive.Root data-slot="dialog" {...props} />
  }

// The element that opens the dialog.
function DialogTrigger({ ...props }: DialogPrimitive.Trigger.Props)
  {
  return <DialogPrimitive.Trigger data-slot="dialog-trigger" {...props} />
  }

// Renders the dialog outside the page tree, so stacking contexts cannot clip it.
function DialogPortal({ ...props }: DialogPrimitive.Portal.Props)
  {
  return <DialogPrimitive.Portal data-slot="dialog-portal" {...props} />
  }

// A control that closes the dialog from inside it.
function DialogClose({ ...props }: DialogPrimitive.Close.Props)
  {
  return <DialogPrimitive.Close data-slot="dialog-close" {...props} />
  }

// The dimmed, blurred backdrop under the dialog panel.
function DialogOverlay({
  className,
  ...props
  }: DialogPrimitive.Backdrop.Props)
  {
  return (
    <DialogPrimitive.Backdrop
      data-slot="dialog-overlay"
      className={cn(
        "fixed inset-0 isolate z-50 bg-dialog-overlay duration-100 supports-backdrop-filter:backdrop-blur-xs data-open:animate-in data-open:fade-in-0 data-closed:animate-out data-closed:fade-out-0",
        className
      )}
      {...props}
    />
  )
  }

// The dialog panel: overlay plus popup, with the close button unless it
// is turned off.
function DialogContent({
  className,
  children,
  showCloseButton = true,
  ...props
  }: DialogPrimitive.Popup.Props & {
  showCloseButton?: boolean
  })
  {
  return (
    <DialogPortal>
      <DialogOverlay />
      <DialogPrimitive.Popup
        data-slot="dialog-content"
        className={cn(
          "fixed top-1/2 left-1/2 z-50 grid w-full max-w-[calc(100%-2rem)] -translate-x-1/2 -translate-y-1/2 gap-4 rounded-xl bg-popover p-4 text-sm text-popover-foreground ring-1 ring-foreground/10 duration-100 outline-none sm:max-w-sm data-open:animate-in data-open:fade-in-0 data-open:zoom-in-95 data-closed:animate-out data-closed:fade-out-0 data-closed:zoom-out-95",
          className
        )}
        {...props}
      >
        {children}
        {showCloseButton && (
          <DialogPrimitive.Close
            data-slot="dialog-close"
            render={
              <Button
                variant="ghost"
                className="absolute top-2 right-2"
                size="icon-sm"
              />
            }
          >
            <XIcon
            />
            <span className="sr-only">Close</span>
          </DialogPrimitive.Close>
        )}
      </DialogPrimitive.Popup>
    </DialogPortal>
  )
  }

// The header block: title and description.
function DialogHeader({ className, ...props }: React.ComponentProps<"div">)
  {
  return (
    <div
      data-slot="dialog-header"
      className={cn("flex flex-col gap-2", className)}
      {...props}
    />
  )
  }

// The footer row of actions, attached to the panel's bottom edge, with an
// optional Close button.
function DialogFooter({
  className,
  showCloseButton = false,
  children,
  ...props
  }: React.ComponentProps<"div"> & {
  showCloseButton?: boolean
  })
  {
  return (
    <div
      data-slot="dialog-footer"
      className={cn(
        "-mx-4 -mb-4 flex flex-col-reverse gap-2 rounded-b-xl border-t bg-muted/50 p-4 sm:flex-row sm:justify-end",
        className
      )}
      {...props}
    >
      {children}
      {showCloseButton && (
        <DialogPrimitive.Close render={<Button variant="outline" />}>
          Close
        </DialogPrimitive.Close>
      )}
    </div>
  )
  }

// The accessible dialog heading.
function DialogTitle({ className, ...props }: DialogPrimitive.Title.Props)
  {
  return (
    <DialogPrimitive.Title
      data-slot="dialog-title"
      className={cn(
        "font-heading text-base leading-none font-medium",
        className
      )}
      {...props}
    />
  )
  }

// The muted explanation line under the title.
function DialogDescription({
  className,
  ...props
  }: DialogPrimitive.Description.Props)
  {
  return (
    <DialogPrimitive.Description
      data-slot="dialog-description"
      className={cn(
        "text-sm text-muted-foreground *:[a]:underline *:[a]:underline-offset-3 *:[a]:hover:text-foreground",
        className
      )}
      {...props}
    />
  )
  }

export {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogOverlay,
  DialogPortal,
  DialogTitle,
  DialogTrigger,
}
