// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import MDEditor, { commands, type ICommand } from "@uiw/react-md-editor";
import { useRef } from "react";
import { ImagePlus } from "lucide-react";
import { useDarkTheme } from "../lib/theme";

// The one Markdown editor of the forum and support forms (SPEC 26.12
// "Editor"): @uiw/react-md-editor with its own preview off (the Write and
// Preview tabs above it belong to the callers, and Preview is
// `discuss.preview`), the owner's toolbar, and the section 15 tokens in
// dark and light (index.css maps the editor's own colors onto them).
//
// It is the default export so the forms can `React.lazy` it: the
// read-only pages never load the chunk.
//
// The editor grows with its content: index.css overrides the fixed height
// of the `.w-md-editor` root under `.ovms-md-editor` (8 lines minimum).
// Text stays Markdown; nothing here converts it, so an imported post
// edits losslessly.

// The toolbar of SPEC 26.12: heading, bold, italic, strikethrough,
// bulleted list, numbered list, quote, code, link — and the image
// command, which uploads through the caller's `files.create` flow
// (`onImage`) and inserts `![name](attachment:id)` at the cursor. Bold,
// italic and link keep their library shortcuts (ctrl/cmd+B, I, L).
export default function MarkdownEditor({ value, onChange, placeholder, disabled, ariaLabel, onImage }: {
  value: string;
  onChange: (next: string) => void;
  placeholder?: string;
  disabled?: boolean;
  ariaLabel?: string;
  // The image command's upload: the file goes through the caller's
  // `files.create` flow and the answer is the Markdown to insert.
  onImage?: (file: File) => Promise<string>;
  })
  {
  const dark = useDarkTheme();
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const valueRef = useRef(value);
  valueRef.current = value;
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const onImageRef = useRef(onImage);
  onImageRef.current = onImage;

  // The image command: pick a file, upload it through the caller's flow,
  // then put the Markdown where the cursor was. The insert goes through
  // `onChange`, the one path that keeps React and the editor in step.
  const imageCommand: ICommand = onImage === undefined
    ? null as unknown as ICommand
    : (
      {
      name: "image-upload",
      keyCommand: "imageUpload",
      buttonProps: { "aria-label": "Insert image", title: "Insert image" },
      icon: <ImagePlus size={13} />,
      execute: () =>
        {
        const input = document.createElement("input");
        input.type = "file";
        input.accept = "image/*";
        input.onchange = () =>
          {
          const file = input.files?.[0];
          if (file === undefined || onImageRef.current === undefined)
            {
            return;
            }
          void onImageRef.current(file).then((markdown) =>
            {
            const area = wrapperRef.current?.querySelector("textarea");
            const start = area === null || area === undefined ? valueRef.current.length : area.selectionStart ?? valueRef.current.length;
            const end = area === null || area === undefined ? start : area.selectionEnd ?? start;
            const current = valueRef.current;
            const pad = start === 0 || current.slice(0, start).endsWith("\n") || current.slice(0, start).endsWith(" ") ? "" : " ";
            const next = `${current.slice(0, start)}${pad}${markdown}${current.slice(end)}`;
            onChangeRef.current(next);
            if (area !== null && area !== undefined)
              {
              const at = start + pad.length + markdown.length;
              area.focus();
              area.setSelectionRange(at, at);
              }
            });
          };
        input.click();
        },
      });

  return (
    <div className="ovms-md-editor" data-markdown-editor ref={wrapperRef}>
      <MDEditor
      value={value}
      onChange={(next) => onChange(next ?? "")}
      preview="edit"
      visibleDragbar={false}
      highlightEnable={false}
      data-color-mode={dark ? "dark" : "light"}
      commands={onImage === undefined ? toolbarCommands : [...toolbarCommands, imageCommand]}
      aria-label={ariaLabel ?? "Body"}
      textareaProps={{ placeholder, disabled, spellCheck: true }}
      />
    </div>
    );
  }

// The fixed commands of the toolbar; the image command joins when the
// caller can upload.
const toolbarCommands: ICommand[] =
  [
  commands.heading,
  commands.bold,
  commands.italic,
  commands.strikethrough,
  commands.unorderedListCommand,
  commands.orderedListCommand,
  commands.quote,
  commands.codeBlock,
  commands.link,
  ];
