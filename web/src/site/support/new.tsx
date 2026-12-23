// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The new-ticket page (SPEC §26.5, §26.13): the "Before you open a
// ticket" panel, title, Markdown body, the vehicle picker, the module
// summary option for an online vehicle and the access offer.
// `support.tickets.create` answers the ticket and what became of the
// module summary; the page opens the ticket and says so.

import { useEffect, useRef, useState } from "react";
import type { ChangeEvent, FormEvent } from "react";
import { ChevronDown, ChevronUp, FileText } from "lucide-react";
import { toast } from "sonner";
import { PageHeader } from "@/components/page-header";
import { SectionCard } from "@/components/section-card";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { errorDetail } from "../../rpc";
import type { Place } from "../../router";
import { createTicket, listOwnVehicles, type CreateTicketAnswer, type OwnVehicle, type SupportAccess } from "./api";
import { vehicleLine } from "./format";
import { BodyEditor, type PendingAttachment } from "./editor";
import { HelpMarkdown } from "./help-markdown";
import helpText from "./new-ticket-help.md?raw";

// The help panel's memory (SPEC §26.13 "Guidance"): open on the first
// visit, the choice remembered in the browser.
const HELP_KEY = "ovms-support-new-help";

// Anything but a stored "closed" reads as open (no storage included).
function helpOpenAtFirstVisit(): boolean
  {
  try
    {
    return localStorage.getItem(HELP_KEY) !== "closed";
    }
  catch
    {
    return true;
    }
  }

// Store the panel's open/closed choice; failures are ignored.
function rememberHelp(open: boolean): void
  {
  try
    {
    localStorage.setItem(HELP_KEY, open ? "open" : "closed");
    }
  catch
    {
    // Private browsing without storage: the panel stays as set for the
    // visit and the first visit's default stands next time.
    }
  }

// The collapsible "Before you open a ticket" panel of SPEC §26.13 "Guidance".
export function NewTicketHelpPanel()
  {
  const [open, setOpen] = useState(helpOpenAtFirstVisit);
  const toggle = () =>
    {
    setOpen((current) =>
      {
      rememberHelp(!current);
      return !current;
      });
    };
  return (
    <SectionCard
      title="Before you open a ticket"
      description="Please read this once; it saves a round trip."
      action=
        {
        <Button type="button" variant="ghost" size="sm" aria-expanded={open} aria-controls="new-ticket-help" data-help-toggle onClick={toggle}>
          {open ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
          {open ? "Hide" : "Show"}
        </Button>
        }
      >
      {open ? (
        <div id="new-ticket-help" data-help-panel>
          <HelpMarkdown text={helpText} />
        </div>
        ) : null}
      </SectionCard>
    );
  }

// The access offer's duration choices are the contract's 24 | 48 | 168.
const DURATIONS: { key: string; hours: SupportAccess["hours"]; label: string }[] =
  [
  { key: "24", hours: 24, label: "24 hours" },
  { key: "48", hours: 48, label: "48 hours" },
  { key: "168", hours: 168, label: "7 days" },
  ];

// The new-ticket form: help panel, title and body, the vehicle picker with
// the module summary option, and the access offer.
export function NewTicket({ go }: { go: (place: Place) => void })
  {
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [vehicleId, setVehicleId] = useState("none");
  const [vehicles, setVehicles] = useState<OwnVehicle[] | null>(null);
  const [withSummary, setWithSummary] = useState(true);
  // The pasted or chosen output for an offline vehicle (SPEC §26.13): it
  // rides the create as `module_summary_upload`.
  const [summaryUpload, setSummaryUpload] = useState("");
  // The access offer: "none", "read" or "read,command".
  const [access, setAccess] = useState("none");
  const [duration, setDuration] = useState("24");
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const [busy, setBusy] = useState(false);
  const [fetchingSummary, setFetchingSummary] = useState(false);
  const [error, setError] = useState("");
  const uploadFileRef = useRef<HTMLInputElement | null>(null);

  useEffect(() =>
    {
    let gone = false;
    listOwnVehicles().then((own) =>
      {
      if (gone)
        {
        return;
        }
      setVehicles(own);
      // With one own vehicle it is preselected; the picker stays optional.
      if (own.length === 1)
        {
        setVehicleId(own[0]!.id);
        }
      }).catch(() =>
      {
      if (!gone)
        {
        setVehicles([]);
        }
      });
    return () =>
      {
      gone = true;
      };
    }, []);

  const vehicle = (vehicles ?? []).find((own) => own.id === vehicleId) ?? null;
  const chosen = vehicleId !== "none" && vehicle !== null;

  // The contract's limits: title 5–150 characters, body 1 byte upwards
  // (DiscussTitle, DiscussBody).
  const ready = title.trim().length >= 5 && body.trim() !== "";

  // Build the create payload and open the ticket; a refused summary toasts.
  async function submit(event: FormEvent)
    {
    event.preventDefault();
    if (!ready || busy)
      {
      return;
      }
    setBusy(true);
    setError("");
    const payload: { title: string; body: string; vehicle_id?: string; attachments?: number[]; module_summary?: boolean; module_summary_upload?: string; support_access?: SupportAccess | null } = { title: title.trim(), body };
    if (chosen && vehicle !== null)
      {
      payload.vehicle_id = vehicle.id;
      // The module summary rides only for an online vehicle; the server
      // would wait 20 s on a sleeping one. An offline vehicle carries the
      // uploaded output instead (SPEC §26.13).
      if (vehicle.online && withSummary)
        {
        payload.module_summary = true;
        setFetchingSummary(true);
        }
      else if (!vehicle.online && summaryUpload.trim() !== "")
        {
        payload.module_summary_upload = summaryUpload;
        }
      const chosenDuration = DURATIONS.find((item) => item.key === duration) ?? DURATIONS[0]!;
      payload.support_access = access === "none" ? null : { perms: access as SupportAccess["perms"], hours: chosenDuration.hours };
      }
    if (attachments.length > 0)
      {
      payload.attachments = attachments.map((attachment) => attachment.id);
      }
    try
      {
      const answer: CreateTicketAnswer = await createTicket(payload);
      // The summary the module refused says why (SPEC §26.13).
      if (answer.module_summary === "unavailable")
        {
        toast.error("Module summary not available", { description: answer.module_summary_reason ?? "The module did not answer." });
        }
      go({ name: "support", at: { view: "ticket", id: answer.ticket.id } });
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The ticket could not be opened."));
      setBusy(false);
      }
    finally
      {
      setFetchingSummary(false);
      }
    }

  return (
    <div className="flex flex-col gap-4" data-new-ticket>
      <PageHeader
        title="New ticket"
        description="Describe what does not work. Link one of your vehicles if the problem is with a car; you can give the support engineer time-limited access to it."
        actions={null}
        />
      <NewTicketHelpPanel />
      {error === "" ? null : (
        <Alert variant="destructive">
          <AlertTitle>The ticket could not be opened</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
        )}
      <form className="flex flex-col gap-4" onSubmit={(event) => void submit(event)}>
        <div className="flex flex-col gap-1">
          <Label htmlFor="ticket-title">Title</Label>
          <Input
            id="ticket-title"
            value={title}
            maxLength={150}
            onChange={(event) => setTitle(event.target.value)}
            placeholder="What is wrong? (at least 5 characters)"
            />
        </div>
        <BodyEditor
          value={body}
          onChange={setBody}
          attachments={attachments}
          onAttached={(pending) => setAttachments((prev) => [...prev, pending])}
          onRemoveAttachment={(removed) => setAttachments((prev) => prev.filter((attachment) => attachment.id !== removed))}
          disabled={busy}
          bodyLabel="Ticket body"
          />
        <div className="flex flex-col gap-1">
          <Label htmlFor="ticket-vehicle">Vehicle (optional)</Label>
          <Select value={vehicleId} onValueChange={(next) => setVehicleId(String(next))}>
            <SelectTrigger id="ticket-vehicle" className="w-80">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="none">No vehicle</SelectItem>
              {(vehicles ?? []).map((own) => (
                <SelectItem key={own.id} value={own.id}>
                  <span className="flex items-center gap-2">
                    {/* The online dot of SPEC §26.13: the module uplink is up. */}
                    <span
                      aria-hidden="true"
                      title={own.online ? "Online" : "Offline"}
                      data-online={own.online ? "true" : "false"}
                      className={`inline-block size-2 shrink-0 rounded-full ${own.online ? "bg-status-ok" : "bg-muted-foreground/40"}`}
                      />
                    <span>{vehicleLine(own.id, own.name)}</span>
                  </span>
                </SelectItem>
                ))}
            </SelectContent>
          </Select>
        </div>
        {chosen && vehicle?.online ? (
          <div className="flex items-center gap-2" data-summary-option>
            <Checkbox id="ticket-module-summary" checked={withSummary} onCheckedChange={(value) => setWithSummary(value === true)} />
            <Label htmlFor="ticket-module-summary">Include the module summary</Label>
          </div>
          ) : null}
        {chosen && vehicle !== null && !vehicle.online ? (
          // The offline path of SPEC §26.13: the module cannot be asked, so
          // the caller runs `module summary` themselves and uploads the
          // output; it is stored with the vehicle like any other summary.
          <div className="flex flex-col gap-2" data-summary-offline>
            <p className="text-sm text-muted-foreground">
              Your module is offline. Run <code className="rounded bg-muted px-1 py-0.5 text-xs">module summary</code> in the module&apos;s shell and upload the output here.
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => uploadFileRef.current?.click()} data-summary-upload>
                <FileText className="size-4" />
                Upload module summary
              </Button>
              <input
                ref={uploadFileRef}
                type="file"
                accept=".txt,text/plain"
                className="sr-only"
                aria-label="Choose a summary .txt file"
                onChange={(event: ChangeEvent<HTMLInputElement>) =>
                  {
                  const file = event.target.files?.[0];
                  event.target.value = "";
                  if (file !== undefined)
                    {
                    void file.text().then(setSummaryUpload);
                    }
                  }}
                />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="ticket-summary-upload">Module summary output</Label>
              <Textarea
                id="ticket-summary-upload"
                value={summaryUpload}
                onChange={(event) => setSummaryUpload(event.target.value)}
                rows={6}
                className="font-mono text-xs"
                placeholder="…or paste the output of module summary here"
                />
            </div>
          </div>
          ) : null}
        {chosen ? (
          <fieldset className="flex flex-col gap-2 rounded-md border p-3" data-access-offer>
            <legend className="px-1 text-sm font-medium">Let the support engineer access this vehicle</legend>
            <div className="flex flex-col gap-1.5">
              {([
              { key: "none", label: "No" },
              { key: "read", label: "Read" },
              { key: "read,command", label: "Read and command" },
              ] as const).map((choice) => (
                <span key={choice.key} className="flex items-center gap-2">
                  <input
                    type="radio"
                    id={`ticket-access-${choice.key}`}
                    name="ticket-access"
                    className="size-4 accent-[var(--primary)]"
                    checked={access === choice.key}
                    onChange={() => setAccess(choice.key)}
                    />
                  <Label htmlFor={`ticket-access-${choice.key}`}>{choice.label}</Label>
                </span>
                ))}
            </div>
            {access === "none" ? null : (
              <div className="flex flex-col gap-1">
                <Label htmlFor="ticket-access-duration">Access lasts</Label>
                <Select value={duration} onValueChange={(next) => setDuration(String(next))}>
                  <SelectTrigger id="ticket-access-duration" className="w-48">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {DURATIONS.map((item) => (
                      <SelectItem key={item.key} value={item.key}>{item.label}</SelectItem>
                      ))}
                  </SelectContent>
                </Select>
              </div>
              )}
          </fieldset>
          ) : null}
        <div className="flex items-center gap-2">
          <Button type="submit" disabled={!ready || busy}>
            {busy && fetchingSummary ? "Fetching the module summary…" : "Open ticket"}
          </Button>
          <Button type="button" variant="ghost" disabled={busy} onClick={() => go({ name: "support", at: { view: "list", query: "" } })}>
            Cancel
          </Button>
        </div>
      </form>
    </div>
    );
  }
