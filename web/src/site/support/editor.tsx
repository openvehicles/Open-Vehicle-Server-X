// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { lazy, Suspense, useRef, useState } from "react";
import { Paperclip, X } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { errorDetail } from "../../rpc";
import { previewBody, uploadAttachment } from "./api";
import { formatBytes } from "./format";

// The body editor of a ticket (new ticket and reply): Write/Preview tabs
// over the Markdown source, and attachments. The Write side is the
// shared Markdown editor of SPEC 26.12 (lazy-loaded; the same component
// the forum forms use). The preview is the server's `discuss.preview`
// HTML — the browser never renders Markdown itself (SPEC §26.4). An
// upload is `files.create`; the pending attachments ride with the submit
// as ids.

const MarkdownEditor = lazy(() => import("@/components/markdown-editor"));

export type PendingAttachment = { id: number; name: string; size: number };

// The wrapper around a post's server-rendered `html`: headings, lists,
// code, blockquotes, links, images never wider than the card.
export const POST_HTML_CLASS = "text-sm leading-relaxed break-words [&_a]:text-link [&_a]:underline [&_a]:underline-offset-2 [&_blockquote]:border-l-2 [&_blockquote]:border-border [&_blockquote]:pl-3 [&_code]:rounded [&_code]:bg-muted [&_code]:px-1 [&_code]:py-0.5 [&_code]:text-xs [&_h1]:my-2 [&_h1]:text-lg [&_h1]:font-semibold [&_h2]:my-2 [&_h2]:text-base [&_h2]:font-semibold [&_h3]:my-2 [&_h3]:text-sm [&_h3]:font-semibold [&_img]:h-auto [&_img]:max-w-full [&_img]:rounded [&_ol]:list-decimal [&_ol]:pl-6 [&_p]:my-2 [&_p:first-child]:mt-0 [&_p:last-child]:mb-0 [&_pre]:overflow-x-auto [&_pre]:rounded-md [&_pre]:bg-muted [&_pre]:p-2 [&_pre]:text-xs [&_ul]:list-disc [&_ul]:pl-6";

export function BodyEditor({ value, onChange, attachments, onAttached, onRemoveAttachment, disabled, bodyLabel = "Body" }: {
  value: string;
  onChange: (next: string) => void;
  attachments: PendingAttachment[];
  onAttached: (pending: PendingAttachment) => void;
  onRemoveAttachment: (id: number) => void;
  disabled?: boolean;
  bodyLabel?: string;
  })
  {
  const [tab, setTab] = useState("write");
  const [html, setHtml] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const valueRef = useRef(value);
  valueRef.current = value;

  // Switching to Preview asks the server to render the current draft.
  function onTab(next: string)
    {
    setTab(next);
    if (next === "preview")
      {
      void showPreview();
      }
    }

  // discuss.preview for the current text; the HTML is kept until the next preview.
  async function showPreview()
    {
    setBusy(true);
    setError("");
    try
      {
      setHtml(await previewBody(value));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The preview failed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // One upload through files.create: the pending chip appears and, for
  // the editor's image command, the Markdown goes back to insert at the
  // cursor.
  async function upload(file: File): Promise<string | null>
    {
    setBusy(true);
    setError("");
    try
      {
      const uploaded = await uploadAttachment(file);
      onAttached({ id: uploaded.id, name: file.name, size: file.size });
      return uploaded.markdown;
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The upload failed."));
      return null;
      }
    finally
      {
      setBusy(false);
      if (inputRef.current)
        {
        inputRef.current.value = "";
        }
      }
    }

  // The picker: the Markdown lands at the end of the text.
  async function attach(files: FileList | null)
    {
    for (const file of Array.from(files ?? []))
      {
      const markdown = await upload(file);
      if (markdown !== null)
        {
        onChange(`${valueRef.current}${valueRef.current === "" ? "" : "\n"}${markdown}`);
        }
      }
    }

  // The editor's image command: the Markdown is inserted at the cursor
  // by the command itself.
  async function uploadImage(file: File): Promise<string>
    {
    return (await upload(file)) ?? "";
    }

  return (
    <div className="flex flex-col gap-2" data-body-editor>
      {error === "" ? null : (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
        )}
      <Tabs value={tab} onValueChange={(next) => onTab(String(next))}>
        <TabsList>
          <TabsTrigger value="write">Write</TabsTrigger>
          <TabsTrigger value="preview">Preview</TabsTrigger>
        </TabsList>
        <TabsContent value="write">
          <Suspense fallback={<Skeleton className="h-48 w-full" data-editor-loading />}>
            <MarkdownEditor
            value={value}
            onChange={onChange}
            disabled={disabled}
            ariaLabel={bodyLabel}
            onImage={uploadImage}
            />
          </Suspense>
        </TabsContent>
        <TabsContent value="preview">
          {busy ? <Skeleton className="h-24 w-full" /> : html === null
            ? <p className="text-sm text-muted-foreground">Nothing to preview yet.</p>
            : <div className={POST_HTML_CLASS} data-preview-html dangerouslySetInnerHTML={{ __html: html }} />}
        </TabsContent>
      </Tabs>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" variant="outline" size="sm" disabled={disabled || busy} onClick={() => inputRef.current?.click()}>
          <Paperclip className="size-4" />
          Attach
        </Button>
        <input
          ref={inputRef}
          type="file"
          className="sr-only"
          aria-label="Attach files"
          multiple
          disabled={disabled}
          onChange={(event) => void attach(event.target.files)}
          />
        {attachments.map((attachment) => (
          <span key={attachment.id} className="inline-flex items-center gap-1.5 rounded-md border bg-muted/40 px-2 py-1 text-xs">
            {attachment.name}
            <span className="text-muted-foreground">{formatBytes(attachment.size)}</span>
            <button
              type="button"
              aria-label={`Remove ${attachment.name}`}
              className="text-muted-foreground hover:text-foreground"
              onClick={() => onRemoveAttachment(attachment.id)}
              >
              <X className="size-3" />
            </button>
          </span>
          ))}
      </div>
    </div>
    );
  }
