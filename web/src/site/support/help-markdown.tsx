// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import type { ReactNode } from "react";
import MarkdownPreview from "@uiw/react-markdown-preview";
import { useDarkTheme } from "../../lib/theme";

// The Markdown of the "Before you open a ticket" panel (SPEC §26.13
// "Guidance"): the help text is edited in one file (`new-ticket-help.md`)
// and rendered with the Markdown preview component that ships with
// `@uiw/react-md-editor` (`MDEditor.Markdown`, imported here as
// `@uiw/react-markdown-preview`, already in the dependency tree), so the
// panel renders whatever the text uses and the hand-rolled renderer is
// gone. Every link opens in a new tab, as the brief asks, and the preview
// follows the theme tokens mapped in index.css (`.help-markdown`).
export function HelpMarkdown({ text }: { text: string })
  {
  const dark = useDarkTheme();
  return (
    <div className="text-sm leading-relaxed text-muted-foreground" data-help-markdown>
      <MarkdownPreview
        source={text}
        disableCopy
        wrapperElement={{ "data-color-mode": dark ? "dark" : "light" }}
        className="help-markdown"
        components={
          {
          a: (props) =>
            {
            const { node: _node, ...rest } = props as { node?: unknown; href?: string; children?: ReactNode };
            return <a {...rest} target="_blank" rel="noopener noreferrer" />;
            },
          }
        }
        />
    </div>
    );
  }
