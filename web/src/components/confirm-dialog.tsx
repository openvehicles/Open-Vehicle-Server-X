// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

// Rule 13: a destructive confirm in a dialog, with the target named in
// the body text. `typeToConfirm` makes the confirm button wait until the
// typed text matches (the vehicle delete types the vehicle id).
export function ConfirmDialog({ open, title, body, confirmLabel = "Confirm", destructive = false, busy = false, typeToConfirm, onConfirm, onCancel }: {
  open: boolean;
  title: string;
  body: string;
  confirmLabel?: string;
  destructive?: boolean;
  busy?: boolean;
  typeToConfirm?: string;
  onConfirm: () => void;
  onCancel: () => void;
  })
  {
  const [typed, setTyped] = useState("");
  useEffect(() =>
    {
    if (!open)
      {
      setTyped("");
      }
    }, [open]);
  const ok = typeToConfirm === undefined || typed === typeToConfirm;
  return (
    <Dialog open={open} onOpenChange={(next) =>
      {
      if (!next)
        {
        onCancel();
        }
      }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription className="max-h-[50vh] overflow-y-auto whitespace-pre-line break-words">{body}</DialogDescription>
        </DialogHeader>
        {typeToConfirm === undefined ? null : (
          <Input
            aria-label={`Type ${typeToConfirm} to confirm`}
            placeholder={typeToConfirm}
            value={typed}
            onChange={(event) => setTyped(event.target.value)}
          />
          )}
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={onCancel}>Cancel</Button>
          <Button
            type="button"
            variant={destructive ? "destructive" : "default"}
            disabled={!ok || busy}
            onClick={onConfirm}
          >
            {confirmLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    );
  }
