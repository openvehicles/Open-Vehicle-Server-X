// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { lazy, Suspense, useRef, useState } from "react";
import { Paperclip } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { errorDetail } from "../../rpc";
import { preview, uploadFile, type Upload } from "./api";
import { PostHtml } from "./common";

// The one body editor of the forum and its forms (SPEC 26.12 "Editor"):
// the Write/Preview pair over the Markdown source — Write is the shared
// Markdown editor (lazy-loaded, so the read-only pages never pay for
// it), Preview is `discuss.preview`, the server's renderer, never a
// client one. The attachment picker of SPEC §26.8 stays: an upload
// answers `{id, markdown}`; the id rides along to the post call, the
// Markdown lands in the text — at the cursor for the editor's image
// command, at the end for the picker below. The editor grows with its
// content (8 lines minimum, CSS); text stays Markdown, so an imported
// post edits losslessly.

const MarkdownEditor = lazy(() => import("@/components/markdown-editor"));

export function BodyEditor({ value, onChange, placeholder, disabled, ariaLabel = "Body" }: {
  value: string;
  onChange: (body: string, attachments: number[]) => void;
  placeholder?: string;
  disabled?: boolean;
  ariaLabel?: string;
  })
  {
  const [tab, setTab] = useState<"write" | "preview">("write");
  const [previewHtml, setPreviewHtml] = useState<string | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [attachments, setAttachments] = useState<number[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  const valueRef = useRef(value);
  valueRef.current = value;
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;
  const fileRef = useRef<HTMLInputElement | null>(null);

  // The editor's change with the current attachment ids along.
  function change(next: string)
    {
    onChange(next, attachmentsRef.current);
    }

  // One upload through files.create (SPEC §26.8): the id joins the
  // pending list, the Markdown goes back to the caller to insert.
  async function upload(file: File): Promise<Upload | null>
    {
    setUploading(true);
    setAttachError(null);
    try
      {
      const uploaded = await uploadFile(file);
      const next = [...attachmentsRef.current, uploaded.id];
      setAttachments(next);
      attachmentsRef.current = next;
      return uploaded;
      }
    catch (caught)
      {
      setAttachError(errorDetail(caught, "The file was not uploaded."));
      return null;
      }
    finally
      {
      setUploading(false);
      if (fileRef.current !== null)
        {
        fileRef.current.value = "";
        }
      }
    }

  // The picker: the Markdown lands at the end of the text.
  async function pick(files: FileList | null)
    {
    const file = files?.[0];
    if (file === undefined)
      {
      return;
      }
    const uploaded = await upload(file);
    if (uploaded === null)
      {
      return;
      }
    change(`${valueRef.current}${valueRef.current === "" ? "" : "\n"}${uploaded.markdown}`);
    }

  // The editor's image command: the Markdown is inserted at the cursor
  // by the command itself, so the upload only returns it.
  async function uploadImage(file: File): Promise<string>
    {
    const uploaded = await upload(file);
    return uploaded === null ? "" : uploaded.markdown;
    }

  // Render the Write tab's source with the server's preview (discuss.preview).
  function openPreview()
    {
    setPreviewError(null);
    preview(valueRef.current).then((html) =>
      {
      setPreviewHtml(html);
      }).catch((caught: unknown) =>
      {
      setPreviewHtml(null);
      setPreviewError(errorDetail(caught, "The preview failed."));
      });
    }

  return (
    <Tabs
    value={tab}
    onValueChange={(next) =>
      {
      const name = String(next);
      setTab(name === "preview" ? "preview" : "write");
      if (name === "preview")
        {
        openPreview();
        }
      }}
    >
      <TabsList>
        <TabsTrigger value="write">Write</TabsTrigger>
        <TabsTrigger value="preview">Preview</TabsTrigger>
      </TabsList>
      <TabsContent value="write">
        <div className="flex flex-col gap-2">
          <Suspense fallback={<Skeleton className="h-48 w-full" data-editor-loading />}>
            <MarkdownEditor
            value={value}
            onChange={change}
            placeholder={placeholder}
            disabled={disabled}
            ariaLabel={ariaLabel}
            onImage={uploadImage}
            />
          </Suspense>
          <div className="flex items-center gap-2">
            <input
            ref={fileRef}
            type="file"
            aria-label="Attach a file"
            className="sr-only"
            disabled={disabled}
            onChange={(event) => void pick(event.target.files)}
            />
            <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled || uploading}
            onClick={() => fileRef.current?.click()}
            >
              <Paperclip aria-hidden />
              {uploading ? "Uploading…" : "Attach a file"}
            </Button>
            {attachError === null ? null : <span role="alert" className="text-sm text-status-error">{attachError}</span>}
          </div>
        </div>
      </TabsContent>
      <TabsContent value="preview">
        {previewError === null ? null : <p role="alert" className="text-sm text-status-error">{previewError}</p>}
        {previewError !== null || previewHtml === null
          ? <p role="status" className="text-sm text-muted-foreground">Previewing…</p>
          : <PostHtml html={previewHtml} />}
      </TabsContent>
    </Tabs>
    );
  }
