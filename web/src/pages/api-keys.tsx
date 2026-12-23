// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The API keys section of the security page. The list never carries a
// secret — the contract's ApiKey schema has no member for one — and the
// full `ovk_…` value appears exactly once, right after creation, behind the
// same save-confirmation gate the recovery codes use (review U4 pattern).

import { useEffect, useState } from "react";
import { KeyRound } from "lucide-react";
import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useReauth } from "../components/reauth";
import { errorDetail } from "../rpc";
import { createApiKey, deleteApiKey, listApiKeys, type ApiKeyRow, type CreatedApiKey } from "../session";import { CopyButton } from "@/components/copy-button";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { RelativeTime } from "@/components/relative-time";
import { SectionCard } from "@/components/section-card";

// Round w5: the permissions a key can carry (the contract's enum). `admin`
// and `push` are only offered to an administrator; the server refuses them
// for anyone else, so the form never shows what cannot succeed.
const BASE_PERMISSIONS = ["read", "command", "vehicle", "mqtt", "v2"];
const ADMIN_PERMISSIONS = ["admin", "push"];

// The card of API keys for scripts and apps: list, create (secret shown
// once), and delete.
export function ApiKeys({ admin }: { admin?: boolean })
  {
  const [list, setList] = useState<ApiKeyRow[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [label, setLabel] = useState("");
  const [permissions, setPermissions] = useState<string[]>([]);
  const [createError, setCreateError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [created, setCreated] = useState<CreatedApiKey | null>(null);
  const [savedConfirmed, setSavedConfirmed] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  // SPEC §9.2: creating a key needs a recent re-authentication; the prompt
  // covers it without an extra field in the form.
  const { reauth, modal } = useReauth();

  const offered = admin === true ? [...BASE_PERMISSIONS, ...ADMIN_PERMISSIONS] : [...BASE_PERMISSIONS];

  // Fetches the key list; a failure keeps the retry button visible.
  async function load()
    {
    setListError(null);
    try
      {
      setList(await listApiKeys());
      }
    catch (caught)
      {
      setList(null);
      setListError(errorDetail(caught, "The API keys could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void load();
    }, []);

  // Review U4 pattern: the secret exists only in this component state, so
  // warn before the page goes away while it is still on screen.
  useEffect(() =>
    {
    if (created === null)
      {
      return;
      }
    // Blocks closing the page while the created secret is on screen.
    function guard(event: BeforeUnloadEvent)
      {
      event.preventDefault();
      event.returnValue = "";
      }
    window.addEventListener("beforeunload", guard);
    return () => window.removeEventListener("beforeunload", guard);
    }, [created]);

  // Adds or removes one permission checkbox from the form's selection.
  function togglePermission(permission: string)
    {
    setPermissions((current) =>
      current.includes(permission)
        ? current.filter((item) => item !== permission)
        : [...current, permission]);
    }

  // Creates the key behind the re-auth wrapper; on success the one-time
  // secret view replaces the form.
  async function create(event: FormEvent)
    {
    event.preventDefault();
    if (label.trim() === "")
      {
      setCreateError("Enter a label for the key.");
      return;
      }
    if (permissions.length === 0)
      {
      setCreateError("Choose at least one permission.");
      return;
      }
    setBusy(true);
    setCreateError(null);
    try
      {
      // The credential-ops rule refuses an API-key-authenticated caller
      // here with 403; this page runs on the session cookie, so that would
      // only surface as the server's inline refusal below.
      setCreated(await reauth(() => createApiKey(label.trim(), permissions)));
      setAdding(false);
      setLabel("");
      setPermissions([]);
      setSavedConfirmed(false);
      }
    catch (caught)
      {
      setCreateError(errorDetail(caught, "The key was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The secret view's "I saved it": drops the secret and reloads the list.
  async function finishSaving()
    {
    setCreated(null);
    setSavedConfirmed(false);
    await load();
    }

  // Deletes one key, then refreshes the list.
  async function remove(id: string)
    {
    setBusy(true);
    setListError(null);
    try
      {
      await deleteApiKey(id);
      setDeletingId(null);
      await load();
      }
    catch (caught)
      {
      setListError(errorDetail(caught, "The key was not deleted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  const keyColumns: DataTableColumn<ApiKeyRow>[] =
    [
    { key: "name", header: "Name", sortable: true, sortValue: (item) => item.name, cell: (item) => <span data-api-key-name>{item.name}</span> },
    {
    key: "permissions",
    header: "Permissions",
    cell: (item) => item.format === "legacy"
      ? <span data-api-key-meta>Legacy v1 token · {item.permissions.join(", ")}</span>
      : item.permissions.join(", "),
    },
    { key: "created", header: "Created", cell: (item) => <RelativeTime withDate at={item.createdAt} empty="—" /> },
    { key: "last-used", header: "Last used", cell: (item) => <RelativeTime withDate at={item.lastUsedAt} empty="Never" /> },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (item) => (
      <Button
      type="button"
      size="sm"
      variant="outline"
      className="text-destructive"
      disabled={busy}
      onClick={() =>
        {
        setDeletingId(item.id);
        setListError(null);
        }}
      >
      Delete
      </Button>
      ),
    },
    ];

  return (
    <SectionCard title="API keys" icon={<KeyRound />} description="Programmatic access for scripts and apps. Each secret is shown once, when the key is created, and never again.">
      {created !== null ? (
        <div className="flex flex-col gap-3">
          <p className="text-sm text-muted-foreground">The key “{created.name}” is created. Copy it now: the full value is shown only this once.</p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-api-key-value>{created.key}</code>
            <CopyButton value={created.key} label="key" />
          </div>
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Checkbox checked={savedConfirmed} onCheckedChange={(value) => setSavedConfirmed(value === true)} aria-labelledby="api-key-saved-label" />
              <Label id="api-key-saved-label">I have copied and saved this key.</Label>
            </div>
            <Button type="button" className="self-start" disabled={!savedConfirmed} onClick={() => void finishSaving()}>I saved it</Button>
          </div>
        </div>
      ) : list === null ? (
        listError === null
          ? <p role="status" className="text-sm text-muted-foreground">Loading…</p>
          : (
            <div className="flex flex-col gap-2">
              <p className="text-sm text-status-error">{listError}</p>
              <Button type="button" variant="outline" className="self-start" onClick={() => void load()}>Retry</Button>
            </div>
          )
      ) : (
        <>
          <div className="overflow-x-auto rounded-md border">
            <DataTable
            columns={keyColumns}
            rows={list}
            rowKey={(item) => item.id}
            empty="No API keys yet."
            />
          </div>
          {listError === null ? null : <p className="text-sm text-status-error">{listError}</p>}
          {adding ? (
            <form className="flex flex-col gap-2" onSubmit={(event) => void create(event)}>
              <Label htmlFor="api-key-label">Label</Label>
              <Input id="api-key-label" maxLength={64} value={label} onChange={(event) => setLabel(event.target.value)} />
              <p className="text-sm text-muted-foreground">Permissions the key carries.</p>
              <div className="flex flex-col gap-2">
                {offered.map((permission) => (
                  <div key={permission} className="flex items-center gap-2">
                    <Checkbox
                      id={`api-key-perm-${permission}`}
                      checked={permissions.includes(permission)}
                      onCheckedChange={() => togglePermission(permission)}
                      aria-labelledby={`api-key-perm-label-${permission}`}
                    />
                    <Label id={`api-key-perm-label-${permission}`} htmlFor={`api-key-perm-${permission}`}>{permission}</Label>
                  </div>
                ))}
              </div>
              {createError === null ? null : <p className="text-sm text-status-error">{createError}</p>}
              <div className="flex gap-2">
                <Button type="submit" disabled={busy}>Create key</Button>
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={() =>
                    {
                    setAdding(false);
                    setLabel("");
                    setPermissions([]);
                    setCreateError(null);
                    }}
                >
                  Cancel
                </Button>
              </div>
            </form>
          ) : (
            <Button
              type="button"
              variant="outline"
              className="self-start"
              onClick={() =>
                {
                setAdding(true);
                setCreateError(null);
                }}
            >
              New key
            </Button>
          )}
        </>
      )}
      <ConfirmDialog
      open={deletingId !== null}
      title="Delete this key?"
      body="Apps and scripts using this key stop working at once."
      confirmLabel="Confirm delete"
      destructive
      busy={busy}
      onConfirm={() => void remove(deletingId!)}
      onCancel={() =>
        {
        setDeletingId(null);
        setListError(null);
        }}
      />
      {modal}
    </SectionCard>
    );
  }