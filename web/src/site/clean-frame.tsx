// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The clean page of sign-in, registration, password reset and the browser
// sign-in of the app (SPEC §15.1): the logo, one card and what the caller
// puts under it. It has no menu and no footer, so nothing leads away from
// the form by accident.

import type { ReactNode } from "react";

export function CleanFrame({ children, below = null }: { children: ReactNode; below?: ReactNode })
  {
  return (
    <div className="flex min-h-[100dvh] flex-col items-center justify-center gap-5 p-4" data-clean-frame>
      <div className="flex items-center gap-2.5">
        <img src="ovms-logo.png" alt="" className="size-9 rounded-md" />
        <span className="text-lg font-semibold tracking-tight">Open Vehicles</span>
      </div>
      <main className="w-full max-w-sm">{children}</main>
      {below}
    </div>
    );
  }
