// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { useState } from "react";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

// The two-factor entry shared by sign-in, the account forms and the
// forced password change (SPEC §9.2): one input that takes a 6-digit
// authenticator code, or a recovery code after the toggle. The parent
// owns the code text; the authenticator/recovery toggle is local state
// that resets when the field mounts again.
export function TotpCodeField({ id, label, hintId, code, onCodeChange, autoFocus }: { id: string; label: string; hintId?: string; code: string; onCodeChange: (code: string) => void; autoFocus?: boolean })
  {
  const [recoveryMode, setRecoveryMode] = useState(false);
  return (
    <>
      <Label htmlFor={id}>{label}</Label>
      <Input id={id} autoComplete="one-time-code" inputMode={recoveryMode ? undefined : "numeric"} autoFocus={autoFocus} value={code} onChange={(event) => onCodeChange(event.target.value)} aria-describedby={hintId} className="w-full max-w-md" />
      {hintId ? (
        <p id={hintId} className="text-sm text-muted-foreground">
          {recoveryMode ? "Enter one of your recovery codes." : "Enter the 6-digit code from your authenticator app."}
        </p>
      ) : null}
      <button
        type="button"
        className="self-start text-sm text-link underline-offset-4 hover:underline"
        onClick={() =>
          {
          setRecoveryMode((value) => !value);
          }}
      >
        {recoveryMode ? "Use your authenticator code" : "Use a recovery code"}
      </button>
    </>
    );
  }
