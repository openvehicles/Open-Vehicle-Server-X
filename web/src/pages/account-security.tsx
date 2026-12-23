// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Security section of the account page (SPEC §9.2): two-factor
// enrolment with its one-time recovery codes, passkey management, and the
// external identities linked to the account, all behind the re-auth
// wrapper where the server demands a recent credential check.

import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import { QRCodeSVG } from "qrcode.react";
import { KeyRound, ShieldCheck, Link2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { CardGrid } from "@/components/card-grid";
import { SectionCard } from "@/components/section-card";
import { webauthnErrorText } from "../lib/webauthn";
import { useReauth } from "../components/reauth";
import { totpMessage } from "../lib/totp-error";
import { ApiError, errorDetail } from "../rpc";
import { confirmTotpSetup, deleteIdentity, deletePasskey, disableTotp, enrollPasskey, getTotpStatus, listIdentities, listPasskeys, startTotpSetup, type Identity, type Passkey, type TotpSetup, type TotpStatus } from "../session";
import { ApiKeys } from "./api-keys";
import { CopyButton } from "@/components/copy-button";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataTable, type DataTableColumn } from "@/components/data-table";
import { RelativeTime } from "@/components/relative-time";

type View = "loading" | "error" | "off" | "enrol" | "recovery" | "on";

// The `passkeys` flag comes from the server's auth snapshot: undefined
// while unknown (the section stays hidden), false when the server reports
// passkeys off (a visible reason, no controls), true for the full section.
// `admin` gates the admin/push permission choices of the API keys section;
// the server refuses them for anyone else either way. `apiKeys` is false
// when the page embeds this section under its own API keys tab.
export function AccountSecurity({ passkeys, admin, apiKeys = true }: { passkeys?: boolean; admin?: boolean; apiKeys?: boolean })
  {
  // Offers the recovery codes as a downloaded text file via a temporary
  // object URL.
  function downloadText(name: string, text: string): void
    {
    const url = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = name;
    anchor.click();
    URL.revokeObjectURL(url);
    }

  const [view, setView] = useState<View>("loading");
  const [status, setStatus] = useState<TotpStatus | null>(null);
  const [setup, setSetup] = useState<TotpSetup | null>(null);
  const [recoveryCodes, setRecoveryCodes] = useState<string[] | null>(null);
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [disabling, setDisabling] = useState(false);
  const [saved, setSaved] = useState(false);
  const [passkeyList, setPasskeyList] = useState<Passkey[] | null>(null);
  const [passkeyError, setPasskeyError] = useState<string | null>(null);
  const [addingPasskey, setAddingPasskey] = useState(false);
  const [passkeyLabel, setPasskeyLabel] = useState("");
  const [passkeyBusy, setPasskeyBusy] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  // SPEC §9.2: linked OIDC identities. The section is not gated on a flag:
  // `me.identities.list` is available to every signed-in user, so the list
  // (possibly empty) always renders and errors stay inline.
  const [identityList, setIdentityList] = useState<Identity[] | null>(null);
  const [identityError, setIdentityError] = useState<string | null>(null);
  const [deletingIdentityId, setDeletingIdentityId] = useState<string | null>(null);
  const [identityBusy, setIdentityBusy] = useState(false);
  // SPEC §9.2: removing a passkey or a linked identity needs a recent
  // re-authentication; the prompt covers it without an extra field here.
  const { reauth, modal } = useReauth();

  // Review U4: the codes exist only in this component state, so warn before
  // the page goes away while they are still on screen.
  useEffect(() =>
    {
    if (view !== "recovery" || !recoveryCodes)
      {
      return;
      }
    // Blocks closing the page while the recovery codes are on screen.
    function guard(event: BeforeUnloadEvent)
      {
      event.preventDefault();
      event.returnValue = "";
      }
    window.addEventListener("beforeunload", guard);
    return () => window.removeEventListener("beforeunload", guard);
    }, [view, recoveryCodes]);

  // Fetches the TOTP status and picks the view it implies.
  async function load()
    {
    setView("loading");
    setError(null);
    try
      {
      const next = await getTotpStatus();
      setStatus(next);
      setView(next.enabled ? "on" : "off");
      }
    catch
      {
      setView("error");
      }
    }

  useEffect(() =>
    {
    void load();
    }, []);

  // Starts enrolment: me.totp (POST) behind the re-auth wrapper, then the
  // QR/enrol view with the returned secret.
  async function enable()
    {
    setBusy(true);
    setError(null);
    try
      {
      // SPEC §9.2 (decision 16, SB-3): starting enrolment needs a recent
      // re-authentication. On `reauth_required` the prompt opens and the
      // call is retried once with the fresh options it asks for again.
      setSetup(await reauth(() => startTotpSetup()));
      setCode("");
      setView("enrol");
      }
    catch (caught)
      {
      if (caught instanceof ApiError && caught.status === 409)
        {
        await load();
        return;
        }
      setError(errorDetail(caught, "The enrolment could not be started."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Confirms enrolment with the typed code; on success shows the one-time
  // recovery codes.
  async function confirm(event: FormEvent)
    {
    event.preventDefault();
    if (code.trim() === "")
      {
      setError("Enter the code from your authenticator app.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      // SPEC §9.2 (decision 16, SB-3): confirming needs a recent
      // re-authentication too. The code the user typed stays in the
      // closure, so the retry after the prompt confirms with it.
      const codes = await reauth(() => confirmTotpSetup(code.trim()));
      setSetup(null);
      setRecoveryCodes(codes);
      setSaved(false);
      setView("recovery");
      }
    catch (caught)
      {
      // G1: a replayed code gets its own sentence once the server sends
      // `totp_replayed`; a wrong code stays plain.
      setError(caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid")
        ? totpMessage(caught.code, "The code was not accepted.")
        : errorDetail(caught, "The code was not accepted."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // The recovery view's "I saved them": drops the codes and reloads the
  // status.
  async function finishSaving()
    {
    setRecoveryCodes(null);
    setSaved(false);
    setCode("");
    await load();
    }

  // Disables TOTP with a current or recovery code, then reloads the status.
  async function disable(event: FormEvent)
    {
    event.preventDefault();
    if (code.trim() === "")
      {
      setError("Enter a current code or a recovery code.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      await disableTotp(code.trim());
      setDisabling(false);
      setCode("");
      await load();
      }
    catch (caught)
      {
      setError(caught instanceof ApiError && (caught.code === "totp_replayed" || caught.code === "totp_invalid")
        ? totpMessage(caught.code, "Two-factor authentication was not disabled.")
        : errorDetail(caught, "Two-factor authentication was not disabled."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Fetches the passkey list; a failure keeps the retry button visible.
  async function loadPasskeys()
    {
    setPasskeyError(null);
    try
      {
      setPasskeyList(await listPasskeys());
      }
    catch (caught)
      {
      setPasskeyList(null);
      setPasskeyError(errorDetail(caught, "The passkeys could not be loaded."));
      }
    }

  useEffect(() =>
    {
    if (passkeys === true)
      {
      void loadPasskeys();
      }
    }, [passkeys]);

  // SPEC §9.2: the registration ceremony, then a refresh so the new passkey
  // shows with its label.
  async function addPasskey(event: FormEvent)
    {
    event.preventDefault();
    setPasskeyBusy(true);
    setPasskeyError(null);
    try
      {
      // SPEC §9.2 (decision 16, SB-3): enrolling a passkey needs a recent
      // re-authentication. The retry re-runs the whole ceremony, so it
      // fetches fresh creation options (a new challenge) instead of
      // replaying the one the server may have already burned.
      await reauth(() => enrollPasskey(passkeyLabel.trim()));
      setAddingPasskey(false);
      setPasskeyLabel("");
      await loadPasskeys();
      }
    catch (caught)
      {
      setPasskeyError(webauthnErrorText(caught, "The passkey was not added."));
      }
    finally
      {
      setPasskeyBusy(false);
      }
    }

  // Deletes one passkey behind the re-auth wrapper, then refreshes the list.
  async function removePasskey(id: string)
    {
    setPasskeyBusy(true);
    setPasskeyError(null);
    try
      {
      await reauth(() => deletePasskey(id));
      setDeletingId(null);
      await loadPasskeys();
      }
    catch (caught)
      {
      // The server's refusal (for example last_credential) stays visible;
      // the confirm step stays open so the user can cancel or retry.
      setPasskeyError(errorDetail(caught, "The passkey was not deleted."));
      }
    finally
      {
      setPasskeyBusy(false);
      }
    }

  // Fetches the linked-identity list; a failure keeps the retry button.
  async function loadIdentities()
    {
    setIdentityError(null);
    try
      {
      setIdentityList(await listIdentities());
      }
    catch (caught)
      {
      setIdentityList(null);
      setIdentityError(errorDetail(caught, "The linked identities could not be loaded."));
      }
    }

  useEffect(() =>
    {
    void loadIdentities();
    }, []);

  // SPEC §9.2: unlink one identity, then refresh. The server's refusal
  // (last_credential when it is the account's only credential) stays inline.
  async function removeIdentity(id: string)
    {
    setIdentityBusy(true);
    setIdentityError(null);
    try
      {
      await reauth(() => deleteIdentity(id));
      setDeletingIdentityId(null);
      await loadIdentities();
      }
    catch (caught)
      {
      setIdentityError(errorDetail(caught, "The identity was not unlinked."));
      }
    finally
      {
      setIdentityBusy(false);
      }
    }

  const passkeyColumns: DataTableColumn<Passkey>[] =
    [
    { key: "name", header: "Name", sortable: true, sortValue: (item) => item.name, cell: (item) => <span data-passkey-name>{item.name}</span> },
    { key: "added", header: "Added", cell: (item) => <RelativeTime at={item.createdAt} empty="—" /> },
    { key: "last-used", header: "Last used", cell: (item) => <RelativeTime at={item.lastUsedAt} empty="Never" /> },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (item) => (
      <Button
      type="button"
      size="sm"
      variant="outline"
      disabled={passkeyBusy}
      onClick={() =>
        {
        setDeletingId(item.id);
        setPasskeyError(null);
        }}
      >
      Delete
      </Button>
      ),
    },
    ];

  const identityColumns: DataTableColumn<Identity>[] =
    [
    { key: "provider", header: "Provider", sortable: true, sortValue: (item) => item.provider, cell: (item) => <span data-identity-provider>{item.provider}</span> },
    { key: "subject", header: "Subject", cell: (item) => <span className="break-all">{item.subject}</span> },
    { key: "linked", header: "Linked", cell: (item) => <RelativeTime at={item.createdAt} empty="—" /> },
    {
    key: "actions",
    header: "",
    align: "right",
    cell: (item) => (
      <Button
      type="button"
      size="sm"
      variant="outline"
      disabled={identityBusy}
      onClick={() =>
        {
        setDeletingIdentityId(item.id);
        setIdentityError(null);
        }}
      >
      Delete
      </Button>
      ),
    },
    ];

  return (
    <CardGrid>
      <SectionCard title="Two-factor authentication" icon={<ShieldCheck />} className="xl:col-span-2">
        {view === "loading" ? <p role="status" className="text-sm text-muted-foreground">Loading…</p> : null}
        {view === "error" ? (
          <div className="flex flex-col gap-3">
            <p className="text-sm text-status-error">The two-factor state could not be loaded.</p>
            <Button variant="outline" className="self-start" onClick={() => void load()}>Retry</Button>
          </div>
        ) : null}
        {view === "off" ? (
          <div className="flex flex-col gap-3">
            <p className="text-sm text-muted-foreground">Two-factor authentication is off.</p>
            <Button className="self-start" disabled={busy} onClick={() => void enable()}>Enable two-factor authentication</Button>
            {error ? <p className="text-sm text-status-error">{error}</p> : null}
          </div>
        ) : null}
        {view === "enrol" && setup ? (
          <form className="flex flex-col gap-3" onSubmit={(event) => void confirm(event)}>
            <p className="text-sm text-muted-foreground">Scan the QR code with your authenticator app, or enter the secret by hand.</p>
            {/* SPEC §15/§9.2 (section 30, D7): the setup screen says what
                TOTP covers and what it does not. Legacy app logins keep
                accepting the account password because those apps cannot
                send a code; only the v1 token login and the v1 cookie
                login refuse a TOTP account's bare password. */}
            <p data-totp-scope className="rounded-md bg-muted px-3 py-2 text-sm text-muted-foreground">
              Two-factor authentication protects the web account and HTTP v2, not legacy app logins.
              MQTT, <code>MP-A 1</code> and per-request HTTP v1 keep accepting the account password,
              and an API key with <code>mqtt</code> or <code>v2</code> permission can replace the
              password in such an app. Only the v1 token login (<code>POST /api/token</code>) and the
              v1 cookie login refuse the bare password of a two-factor account.
            </p>
            <div className="self-start rounded-md border bg-white p-3" aria-label="QR code with the two-factor secret">
              <QRCodeSVG value={setup.otpauthUri} size={168} bgColor="#FFFFFF" fgColor="#000000" />
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <code className="rounded bg-muted px-2 py-1 text-sm" data-totp-secret>{setup.secret}</code>
              <CopyButton value={setup.secret} label="secret" />
            </div>
            <Label htmlFor="totp-code">Code from your authenticator app</Label>
            <Input id="totp-code" autoComplete="one-time-code" inputMode="numeric" value={code} onChange={(event) => setCode(event.target.value)} className="w-full max-w-md" />
            {error ? <p className="text-sm text-status-error">{error}</p> : null}
            <div className="flex gap-2">
              <Button type="submit" disabled={busy}>Confirm and enable</Button>
              <Button
                type="button"
                variant="outline"
                disabled={busy}
                onClick={() =>
                  {
                  setSetup(null);
                  setError(null);
                  setView(status?.enabled ? "on" : "off");
                  }}
              >
                Cancel
              </Button>
            </div>
          </form>
        ) : null}
        {view === "recovery" && recoveryCodes ? (
          <div className="flex flex-col gap-3">
            <p className="text-sm text-muted-foreground">Two-factor authentication is on. Save these recovery codes now: each one works once, and they are not shown again.</p>
            <ul className="grid grid-cols-2 gap-1 font-mono text-sm">
              {recoveryCodes.map((item) => <li key={item}>{item}</li>)}
            </ul>
            <div className="flex flex-wrap gap-2">
              <CopyButton value={recoveryCodes.join("\n")} label="all" />
              <Button type="button" variant="outline" onClick={() => downloadText("ovms-recovery-codes.txt", `OVMS recovery codes\n\n${recoveryCodes.join("\n")}\n`)}>Download</Button>
            </div>
            {/* Review U4: finishing is a deliberate, confirmed step. */}
            <div className="flex flex-col gap-2">
              <div className="flex items-center gap-2">
                <Checkbox checked={saved} onCheckedChange={(value) => setSaved(value === true)} aria-labelledby="codes-saved-label" />
                <Label id="codes-saved-label">I have saved these recovery codes.</Label>
              </div>
              <Button type="button" className="self-start" disabled={busy || !saved} onClick={() => void finishSaving()}>I saved them</Button>
            </div>
          </div>
        ) : null}
        {view === "on" ? (
          <div className="flex flex-col gap-3">
            <p className="text-sm text-muted-foreground">
              Two-factor authentication is on.
              {status ? ` ${status.recoveryCodesRemaining} recovery codes remaining.` : ""}
            </p>
            {disabling ? (
              <form className="flex flex-col gap-3" onSubmit={(event) => void disable(event)}>
                <Label htmlFor="disable-code">Current code or recovery code</Label>
                <Input id="disable-code" autoComplete="one-time-code" value={code} onChange={(event) => setCode(event.target.value)} className="w-full max-w-md" />
                {error ? <p className="text-sm text-status-error">{error}</p> : null}
                <div className="flex gap-2">
                  <Button type="submit" disabled={busy}>Disable two-factor authentication</Button>
                  <Button
                    type="button"
                    variant="outline"
                    disabled={busy}
                    onClick={() =>
                      {
                      setDisabling(false);
                      setError(null);
                      setCode("");
                      }}
                  >
                    Cancel
                  </Button>
                </div>
              </form>
            ) : (
              <Button
                variant="outline"
                className="self-start"
                onClick={() =>
                  {
                  setDisabling(true);
                  setError(null);
                  setCode("");
                  }}
              >
                Disable two-factor authentication
              </Button>
            )}
          </div>
        ) : null}
      </SectionCard>
        {passkeys !== undefined ? (
          <SectionCard title="Passkeys" icon={<KeyRound />} description="Sign in with a passkey instead of a password.">
            {passkeys === false ? (
              <p className="text-sm text-muted-foreground">Passkeys are not available on this server.</p>
            ) : passkeyList === null ? (
              passkeyError === null
                ? <p role="status" className="text-sm text-muted-foreground">Loading…</p>
                : (
                  <div className="flex flex-col gap-2">
                    <p className="text-sm text-status-error">{passkeyError}</p>
                    <Button type="button" variant="outline" className="self-start" onClick={() => void loadPasskeys()}>Retry</Button>
                  </div>
                )
            ) : (
              <>
                <div className="overflow-x-auto rounded-md border">
                  <DataTable
                  columns={passkeyColumns}
                  rows={passkeyList}
                  rowKey={(item) => item.id}
                  empty="No passkeys yet."
                  />
                </div>
                {passkeyError === null ? null : <p className="text-sm text-status-error">{passkeyError}</p>}
                {addingPasskey ? (
                  <form className="flex flex-col gap-2" onSubmit={(event) => void addPasskey(event)}>
                    <Label htmlFor="passkey-label">Label</Label>
                    <Input id="passkey-label" maxLength={64} value={passkeyLabel} onChange={(event) => setPasskeyLabel(event.target.value)} className="w-full max-w-md" />
                    <div className="flex gap-2">
                      <Button type="submit" disabled={passkeyBusy}>Add passkey</Button>
                      <Button
                        type="button"
                        variant="outline"
                        disabled={passkeyBusy}
                        onClick={() =>
                          {
                          setAddingPasskey(false);
                          setPasskeyLabel("");
                          setPasskeyError(null);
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
                      setAddingPasskey(true);
                      setPasskeyError(null);
                      }}
                  >
                    Add passkey
                  </Button>
                )}
              </>
            )}
          </SectionCard>
        ) : null}
        {/* SPEC §9.2: the external identities linked to the account. Only
            the provider and the subject are stored, so that is all a row
            shows; the delete follows the app's inline confirm pattern and
            the server's refusal (last_credential) stays inline. */}
        <SectionCard title="Linked identities" icon={<Link2 />} description="External identities linked to this account." className="xl:col-span-2">
          {identityList === null ? (
            identityError === null
              ? <p role="status" className="text-sm text-muted-foreground">Loading…</p>
              : (
                <div className="flex flex-col gap-2">
                  <p className="text-sm text-status-error">{identityError}</p>
                  <Button type="button" variant="outline" className="self-start" onClick={() => void loadIdentities()}>Retry</Button>
                </div>
              )
          ) : (
            <>
              <div className="overflow-x-auto rounded-md border">
                <DataTable
                columns={identityColumns}
                rows={identityList}
                rowKey={(item) => item.id}
                empty="No linked identities yet."
                />
              </div>
              {identityError === null ? null : <p className="text-sm text-status-error">{identityError}</p>}
            </>
          )}
        </SectionCard>
        {/* Round w5: SPEC §8.4/§9.2 — API keys for scripts and apps. The
            section is not gated on a flag; errors stay inline. When the
            account page embeds this card under its own API keys tab, the
            section moves there instead of rendering twice. */}
        {apiKeys ? <ApiKeys admin={admin} /> : null}
      <ConfirmDialog
      open={deletingId !== null}
      title="Delete this passkey?"
      body="The passkey stops working at once; sign-ins already made with it stay."
      confirmLabel="Confirm delete"
      destructive
      busy={passkeyBusy}
      onConfirm={() => void removePasskey(deletingId!)}
      onCancel={() =>
        {
        setDeletingId(null);
        setPasskeyError(null);
        }}
      />
      <ConfirmDialog
      open={deletingIdentityId !== null}
      title="Delete this identity?"
      body="The external identity is unlinked; sign-ins with it stop working."
      confirmLabel="Confirm delete"
      destructive
      busy={identityBusy}
      onConfirm={() => void removeIdentity(deletingIdentityId!)}
      onCancel={() =>
        {
        setDeletingIdentityId(null);
        setIdentityError(null);
        }}
      />
      {modal}
    </CardGrid>
  );
  }