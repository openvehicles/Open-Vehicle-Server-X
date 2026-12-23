// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §25 decision 17: the vehicle password belongs to the owner, who may
// show it again, set it and regenerate it; admins may do the same. The
// card lives on the Settings tab of the vehicle page for the vehicle's
// user and for admins. `vehicle.password.set` needs a recent
// re-authentication (SPEC §9.2), so the Save goes through `useReauth` — a
// stale session gets the confirmation prompt and one retry. Set and
// regenerate disconnect the module's sessions at once; the note says so,
// and the new password is shown once with a Copy button.

import { useState } from "react";
import type { FormEvent } from "react";
import { KeyRound } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { CopyButton } from "@/components/copy-button";
import { SectionCard } from "@/components/section-card";
import { useReauth } from "@/components/reauth";
import { errorDetail } from "../rpc";
import { regenerateVehiclePassword, revealVehiclePassword, setVehiclePassword, vehiclePasswordError } from "./vehicle-password";

// The module password card of the vehicle page's Settings tab.
export function ModulePasswordCard({ id }: { id: string })
  {
  const { reauth, modal } = useReauth();
  const [shown, setShown] = useState<string | null>(null);
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [confirming, setConfirming] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Shows the password with `vehicle.password.reveal`, or hides it again.
  async function reveal()
    {
    if (shown !== null)
      {
      setShown(null);
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      setShown(await revealVehiclePassword(id));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The password could not be read."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Validates and sets the new password through re-authentication, then
  // clears the form and shows the disconnect note.
  async function save(event: FormEvent)
    {
    event.preventDefault();
    const passwordProblem = vehiclePasswordError(newPassword);
    if (passwordProblem !== null)
      {
      setError(passwordProblem);
      return;
      }
    if (newPassword !== confirmPassword)
      {
      setError("The passwords do not match.");
      return;
      }
    setBusy(true);
    setError(null);
    try
      {
      await reauth(() => setVehiclePassword(id, newPassword));
      setNewPassword("");
      setConfirmPassword("");
      setShown(null);
      setNote("The module was disconnected. Enter the new password in the module.");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The password was not changed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Regenerates the password and shows it once, with the disconnect note.
  async function regenerate()
    {
    setBusy(true);
    setError(null);
    try
      {
      const password = await regenerateVehiclePassword(id);
      setShown(password);
      setConfirming(false);
      setNote("The module was disconnected. Enter the new password in the module. You can see it again under Module password.");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The password was not changed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <SectionCard title="Module password" icon={<KeyRound />}>
      <p className="text-sm text-muted-foreground">The password the module uses to log in to this server.</p>
      <div className="flex flex-col gap-1">
        <p className="text-sm text-muted-foreground">Show the password the module has now.</p>
        {shown === null ? (
          <div>
            <Button type="button" variant="outline" disabled={busy} onClick={() => void reveal()}>Show</Button>
          </div>
          ) : (
          <div className="flex flex-col gap-2" data-vehicle-password-panel>
            <div className="flex flex-wrap items-center gap-2">
              <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-vehicle-password-value>{shown}</code>
              <CopyButton value={shown} label="password" />
              <Button type="button" variant="outline" disabled={busy} onClick={() => void reveal()}>Hide</Button>
            </div>
          </div>
          )}
      </div>
      <form className="flex flex-col items-start gap-3" onSubmit={(event) => void save(event)}>
        <p className="text-sm text-muted-foreground">Set a new password. The module is disconnected until it uses it.</p>
        <Label htmlFor="vehicle-new-password">New password</Label>
        <Input id="vehicle-new-password" type="password" autoComplete="new-password" maxLength={255} value={newPassword} onChange={(event) => setNewPassword(event.target.value)} className="w-full max-w-md" />
        <Label htmlFor="vehicle-confirm-password">Confirm password</Label>
        <Input id="vehicle-confirm-password" type="password" autoComplete="new-password" maxLength={255} value={confirmPassword} onChange={(event) => setConfirmPassword(event.target.value)} aria-describedby="vehicle-password-mismatch" className="w-full max-w-md" />
        {confirmPassword !== "" && newPassword !== confirmPassword ? <p id="vehicle-password-mismatch" className="text-sm text-status-error">The passwords do not match.</p> : null}
        <Button type="submit" disabled={busy || newPassword === "" || newPassword !== confirmPassword}>Save</Button>
      </form>
      <div className="flex flex-col items-start gap-1">
        <p className="text-sm text-muted-foreground">Make a new password and show it. The module is disconnected.</p>
      {confirming ? (
        <div className="flex flex-wrap items-center gap-2" data-regenerate-confirm>
          <span className="text-sm text-muted-foreground">Regenerate this password? The module will be disconnected until you enter the new password.</span>
          <Button type="button" variant="destructive" disabled={busy} onClick={() => void regenerate()}>Confirm regenerate</Button>
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={() =>
              {
              setConfirming(false);
              setError(null);
              }}
          >
            Cancel
          </Button>
        </div>
        ) : (
        <div>
          <Button type="button" variant="outline" disabled={busy} onClick={() =>
            {
            setConfirming(true);
            setError(null);
            setNote(null);
            }}>Regenerate</Button>
        </div>
        )}
      </div>
      {note === null ? null : <p className="text-sm text-status-ok" data-disconnect-note>{note}</p>}
      {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
      {modal}
    </SectionCard>
    );
  }
