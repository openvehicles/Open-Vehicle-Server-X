// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The SPA's root component: the error boundary around the session provider
// around the shell, plus the toast host. `main.tsx` mounts it.

import { Toaster } from "@/components/ui/sonner";
import { ErrorBoundary } from "./error-boundary";
import { Session } from "./session";
import { Shell } from "./shell";

// The component tree main.tsx mounts: boundary, session, toasts, shell.
export function App()
  {
  return (
    <ErrorBoundary reload>
      <Session>
        <Toaster />
        <Shell />
      </Session>
    </ErrorBoundary>
  );
  }
