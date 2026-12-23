// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Summaries tab of the vehicle page (SPEC §8.6): the stored module
// summaries of the vehicle, newest first, with the selected one in a
// monospace block. Everyone who may read the vehicle reads them (owner,
// admins, a grantee); only the owner and an admin upload and delete. The
// selected summary rides in the address (`?summary={sid}`) so a support
// ticket's link opens the exact one.

import { useEffect, useRef, useState } from "react";
import type { ChangeEvent, FormEvent } from "react";
import { Download, FileText, Upload } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RelativeTime } from "@/components/relative-time";
import { Badge } from "@/components/ui/badge";
import { Textarea } from "@/components/ui/textarea";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { CopyButton } from "@/components/copy-button";
import { EmptyState } from "@/components/empty-state";
import { errorDetail, rest, type Json, type Row } from "../rpc";
import { absoluteTime } from "../lib/time";

export type SummaryItem =
  {
  id: string;
  created_at: string;
  source: string;
  username: string | null;
  interface: string | null;
  bytes: number;
  firmware: string | null;
  };

// A contract summary row narrowed to the members the tab shows.
function summaryOf(row: Row): SummaryItem
  {
  return {
    id: typeof row.id === "string" ? row.id : String(row.id ?? ""),
    created_at: typeof row.created_at === "string" ? row.created_at : "",
    source: row.source === "mp" || row.source === "mqtt" || row.source === "upload" ? row.source : "upload",
    username: typeof row.username === "string" ? row.username : null,
    interface: typeof row.interface === "string" ? row.interface : null,
    bytes: typeof row.bytes === "number" ? row.bytes : 0,
    firmware: typeof row.firmware === "string" ? row.firmware : null,
    };
  }

// A JSON value that is a plain object; the shape every row check starts from.
function isRow(value: Json): value is Row
  {
  return typeof value === "object" && value !== null && !Array.isArray(value);
  }

// The download's stamp (SPEC §8.6: `module-summary-{vehicle}-{time}.txt`):
// `yyyymmdd-hhmm`, local time.
function stamp(at: string): string
  {
  const parsed = Date.parse(at);
  if (Number.isNaN(parsed))
    {
    return "unknown";
    }
  const date = new Date(parsed);
  const pad = (value: number): string => String(value).padStart(2, "0");
  return `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}`;
  }

// When the summary was taken (owner, 2026-12-20: a timestamp first, the
// "ago" phrase after it).
function TakenAt({ at, className }: { at: string; className?: string })
  {
  if (Number.isNaN(Date.parse(at)))
    {
    return <span className={className}>unknown time</span>;
    }
  return <span data-summary-taken><RelativeTime withDate at={at} className={className} /></span>;
  }

// A summary stored before the server normalised line ends may still end its
// lines with a bare CR (the MP text encoding); show those as line breaks.
function withLineBreaks(text: string): string
  {
  return text.replace(/\r\n?/g, "\n");
  }

export function summaryFileName(vehicleId: string, at: string): string
  {
  // A vehicle id may hold characters a file name must not (SPEC §9.1), so
  // those, and control characters, become `_` (review RC-16).
  const safe = vehicleId.replace(/[/\\:*?"<>|\u0000-\u001f\u007f]/g, "_");
  return `module-summary-${safe}-${stamp(at)}.txt`;
  }

// The list row of one summary: the source badge, the time (relative, the
// exact time on hover), who asked for or uploaded it, and the firmware.
function SummaryRow({ item, active, onSelect }: {
  item: SummaryItem;
  active: boolean;
  onSelect: (sid: string) => void;
  })
  {
  return (
    <li>
      <button
        type="button"
        className="w-full rounded-md border px-3 py-2 text-left transition-colors hover:bg-accent data-[active=true]:border-primary/60 data-[active=true]:bg-accent"
        aria-current={active ? "true" : undefined}
        data-summary-row
        data-active={active ? "true" : undefined}
        onClick={() => onSelect(item.id)}
        >
        <span className="flex items-center gap-2">
          <Badge variant="secondary" className="uppercase" data-summary-source>{item.source}</Badge>
          <TakenAt at={item.created_at} className="text-sm" />
        </span>
        <span className="mt-0.5 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
          <span data-summary-who>{item.username ?? "unknown"}</span>
          {item.firmware !== null ? <span data-summary-firmware>{item.firmware}</span> : null}
        </span>
      </button>
    </li>
    );
  }

// The tab body: the summary list, the selected summary's output, and the upload and delete controls.
export function SummariesTab({ id, canManage, summary, onSelect }: {
  id: string;
  // The owner and an admin upload and delete (SPEC §8.6); a grantee only
  // reads.
  canManage: boolean;
  // The selected summary from the address, or undefined for none.
  summary?: string;
  // The selection goes back into the address (`?summary={sid}`).
  onSelect?: (sid: string) => void;
  })
  {
  const [items, setItems] = useState<SummaryItem[] | null>(null);
  const [error, setError] = useState("");
  const [output, setOutput] = useState<string | null>(null);
  const [outputError, setOutputError] = useState("");
  const [uploadOpen, setUploadOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const [uploadError, setUploadError] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  // The selection is the address's `?summary=`; the tab keeps it in step
  // locally so a click works even while the address round-trips.
  const [chosen, setChosen] = useState<string | null>(summary ?? null);
  useEffect(() =>
    {
    setChosen(summary ?? null);
    }, [summary]);
  const selected = chosen;

  // Pick a summary; the empty id clears the selection.
  function select(sid: string): void
    {
    setChosen(sid === "" ? null : sid);
    onSelect?.(sid);
    }

  useEffect(() =>
    {
    let gone = false;
    setError("");
    rest("GET", `/api/v2/vehicles/${encodeURIComponent(id)}/summaries`)
      .then((body) =>
        {
        if (gone)
          {
          return;
          }
        const row = isRow(body) ? body : {};
        setItems((Array.isArray(row.items) ? row.items : []).filter(isRow).map(summaryOf));
        })
      .catch((caught) =>
        {
        if (!gone)
          {
          setError(errorDetail(caught, "The module summaries could not be loaded."));
          setItems([]);
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [id]);

  // The output of the selected summary; a fresh fetch per selection, and a
  // late answer for an earlier selection is dropped.
  useEffect(() =>
    {
    if (selected === null)
      {
      setOutput(null);
      setOutputError("");
      return;
      }
    let gone = false;
    setOutput(null);
    setOutputError("");
    rest("GET", `/api/v2/vehicles/${encodeURIComponent(id)}/summaries/${encodeURIComponent(selected)}`)
      .then((body) =>
        {
        if (!gone)
          {
          const row = isRow(body) ? body : {};
          setOutput(typeof row.output === "string" ? withLineBreaks(row.output) : "");
          }
        })
      .catch((caught) =>
        {
        if (!gone)
          {
          setOutputError(errorDetail(caught, "The module summary could not be loaded."));
          }
        });
    return () =>
      {
      gone = true;
      };
    }, [id, selected]);

  const shown = items ?? [];
  const active = shown.find((item) => item.id === selected) ?? null;

  // Read the chosen .txt file into the upload draft.
  function pick(event: ChangeEvent<HTMLInputElement>): void
    {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (file === undefined)
      {
      return;
      }
    void file.text().then((text) => setDraft(text));
    }

  // Post the draft as a new summary, then re-read the list and select the new one.
  async function upload(event: FormEvent)
    {
    event.preventDefault();
    if (busy || draft.trim() === "")
      {
      return;
      }
    setBusy(true);
    setUploadError("");
    try
      {
      const created = await rest("POST", `/api/v2/vehicles/${encodeURIComponent(id)}/summaries`, { output: draft });
      setUploadOpen(false);
      setDraft("");
      // The list shows the new one; the storage rule keeps the newest five.
      const body = await rest("GET", `/api/v2/vehicles/${encodeURIComponent(id)}/summaries`);
      if (isRow(body))
        {
        setItems((Array.isArray(body.items) ? body.items : []).filter(isRow).map(summaryOf));
        }
      if (isRow(created) && typeof created.id === "string")
        {
        select(created.id);
        }
      }
    catch (caught)
      {
      setUploadError(errorDetail(caught, "The summary was not uploaded."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Delete the selected summary after the confirm dialog.
  async function remove()
    {
    if (selected === null)
      {
      return;
      }
    setBusy(true);
    setError("");
    try
      {
      await rest("DELETE", `/api/v2/vehicles/${encodeURIComponent(id)}/summaries/${encodeURIComponent(selected)}`);
      setConfirmDelete(false);
      setItems((current) => (current ?? []).filter((item) => item.id !== selected));
      select("");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The module summary was not deleted."));
      setConfirmDelete(false);
      }
    finally
      {
      setBusy(false);
      }
    }

  // Save the selected summary's output under its `module-summary-…` name.
  function download(): void
    {
    if (active === null || output === null)
      {
      return;
      }
    const url = URL.createObjectURL(new Blob([output], { type: "text/plain" }));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = summaryFileName(id, active.created_at);
    anchor.click();
    // The download has not started the moment the click returns, so the
    // object URL stays until the browser has had time to read it (review
    // RC-16).
    window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
    }

  if (items === null && error === "")
    {
    return <p className="text-muted-foreground" data-summaries-loading>Loading…</p>;
    }

  if (shown.length === 0)
    {
    return (
      <div className="flex flex-col gap-4" data-summaries-tab>
        {error === "" ? null : <p className="text-sm text-status-error">{error}</p>}
        <EmptyState
          icon={<FileText />}
          title="No module summaries yet."
          hint={<>Run <code className="rounded bg-muted px-1 py-0.5 text-xs">module summary</code> in the Shell tab, or upload one.</>}
          action={canManage ? <Button type="button" variant="outline" onClick={() => setUploadOpen(true)} data-summary-upload><Upload className="size-4" />Upload a summary</Button> : undefined}
          />
        <UploadDialog
          open={uploadOpen}
          draft={draft}
          busy={busy}
          error={uploadError}
          onDraft={setDraft}
          onPick={pick}
          onOpen={(open) =>
            {
            setUploadOpen(open);
            setUploadError("");
            if (!open)
              {
              setDraft("");
              }
            }}
          onSubmit={upload}
          />
      </div>
      );
    }

  return (
    <div className="flex flex-col gap-4" data-summaries-tab>
      {error === "" ? null : <p className="text-sm text-status-error">{error}</p>}
      <div className="grid items-start gap-4 lg:grid-cols-[minmax(280px,360px)_minmax(0,1fr)]">
        <ul className="flex flex-col gap-1.5" data-summary-list>
          {shown.map((item) => (
            <SummaryRow key={item.id} item={item} active={item.id === selected} onSelect={select} />
            ))}
        </ul>
        <div className="flex min-w-0 flex-col gap-2" data-summary-detail>
          {active === null ? (
            <div className="flex flex-col items-start gap-2 rounded-md border border-dashed p-6" data-summary-empty-detail>
              <p className="text-sm text-muted-foreground">Select a summary from the list.</p>
              {canManage ? (
                <Button type="button" variant="outline" size="sm" onClick={() => setUploadOpen(true)} aria-label="Upload a summary">
                  <Upload className="size-4" />
                  Upload
                </Button>
                ) : null}
            </div>
            ) : (
            <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant="secondary" className="uppercase">{active.source}</Badge>
              <TakenAt at={active.created_at} className="text-sm" />
              <span className="text-xs text-muted-foreground">{active.username ?? "unknown"}</span>
              <span className="ml-auto flex items-center gap-1">
                <CopyButton value={output ?? ""} label="the module summary" />
                <Button type="button" variant="ghost" size="sm" disabled={output === null} onClick={download} data-summary-download>
                  <Download className="size-4" />
                  Download
                </Button>
                {canManage ? (
                  <>
                  <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => setUploadOpen(true)} data-summary-upload aria-label="Upload a summary">
                    <Upload className="size-4" />
                    Upload
                  </Button>
                  <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => setConfirmDelete(true)} data-summary-delete aria-label="Delete this summary">
                    Delete
                  </Button>
                  </>
                  ) : null}
              </span>
            </div>
            {outputError === "" ? null : <p className="text-sm text-status-error">{outputError}</p>}
            <pre className="max-h-[60vh] min-h-24 overflow-auto rounded-md bg-muted p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words" data-summary-output>{output === null ? "Loading…" : output}</pre>
            </>
            )}
        </div>
      </div>
      <UploadDialog
        open={uploadOpen}
        draft={draft}
        busy={busy}
        error={uploadError}
        onDraft={setDraft}
        onPick={pick}
        onOpen={(open) =>
          {
          setUploadOpen(open);
          setUploadError("");
          if (!open)
            {
            setDraft("");
            }
          }}
        onSubmit={upload}
        />
      <ConfirmDialog
        open={confirmDelete}
        title="Delete this module summary?"
        body={active === null ? "" : `Delete the summary captured ${absoluteTime(active.created_at)} from ${id}? The output is gone; it cannot be undone.`}
        confirmLabel="Delete summary"
        destructive
        busy={busy}
        onConfirm={() => void remove()}
        onCancel={() => setConfirmDelete(false)}
        />
    </div>
    );
  }

// The upload dialog (SPEC §8.6): a `.txt` file or pasted text. The
// server's refusal (a text that does not look like a summary, control
// characters, over the 65,000 bytes) is shown from its problem detail.
function UploadDialog({ open, draft, busy, error, onDraft, onPick, onOpen, onSubmit }: {
  open: boolean;
  draft: string;
  busy: boolean;
  error: string;
  onDraft: (next: string) => void;
  onPick: (event: ChangeEvent<HTMLInputElement>) => void;
  onOpen: (open: boolean) => void;
  onSubmit: (event: FormEvent) => void;
  })
  {
  const fileRef = useRef<HTMLInputElement | null>(null);
  return (
    <Dialog open={open} onOpenChange={onOpen}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Upload a module summary</DialogTitle>
          <DialogDescription>Choose the .txt file of a module summary run, or paste its output below.</DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-3" onSubmit={onSubmit}>
          <div className="flex items-center gap-2">
            <Button type="button" variant="outline" size="sm" onClick={() => fileRef.current?.click()}>
              <FileText className="size-4" />
              Choose a .txt file
            </Button>
            <input
              ref={fileRef}
              type="file"
              accept=".txt,text/plain"
              className="sr-only"
              aria-label="Choose a summary .txt file"
              onChange={onPick}
              />
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="summary-output">Summary output</Label>
            <Textarea
              id="summary-output"
              value={draft}
              onChange={(event) => onDraft(event.target.value)}
              rows={10}
              className="font-mono text-xs"
              aria-label="Summary output"
              />
          </div>
          {error === "" ? null : <p className="text-sm text-status-error" role="alert">{error}</p>}
          <DialogFooter>
            <Button type="button" variant="outline" disabled={busy} onClick={() => onOpen(false)}>Cancel</Button>
            <Button type="submit" disabled={busy || draft.trim() === ""}>Upload</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
    );
  }
