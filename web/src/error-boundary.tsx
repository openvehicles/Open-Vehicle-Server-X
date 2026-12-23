// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The app's React error boundary: a render error shows a plain alert (and,
// with `reload`, a Reload button) instead of a blank page; a changed
// `resetKey` clears a stale error, so navigating away recovers.

import { Component } from "react";
import type { ReactNode } from "react";

type Props =
  {
  children: ReactNode;
  resetKey?: string;
  reload?: boolean;
  };

type State =
  {
  error: Error | null;
  resetKey?: string;
  };

// The render-error catch of the app and of every page pane.
export class ErrorBoundary extends Component<Props, State>
  {
  state: State = { error: null, resetKey: this.props.resetKey };

  // React's error capture: remember the error and render the alert.
  static getDerivedStateFromError(error: Error): Partial<State>
    {
    return { error };
    }

  // A changed resetKey clears a stale error, so navigation recovers without a reload.
  static getDerivedStateFromProps(props: Props, state: State): Partial<State> | null
    {
    if (props.resetKey !== state.resetKey)
      {
      return { error: null, resetKey: props.resetKey };
      }
    return null;
    }

  render()
    {
    if (this.state.error)
      {
      return (
        <div role="alert" className="flex flex-col items-start gap-3 p-6">
          <p className="text-status-error">Something went wrong.</p>
          {this.props.reload
            ? <button type="button" className="text-sm underline" onClick={() => window.location.reload()}>Reload</button>
            : null}
        </div>
      );
      }
    return this.props.children;
    }
  }
