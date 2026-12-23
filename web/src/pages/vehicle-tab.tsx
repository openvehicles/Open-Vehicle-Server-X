// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The "Settings" tab of the vehicle page (SPEC §15; it was "Vehicle" and
// the plan renames it). The owner's edit and remove forms, as the Drupal
// module's edit page (openvehicles.module:298) and remove page
// (openvehicles.module:711) were, now one card per group: Identity, Owner,
// for an admin the vehicle state, and the danger zone. The module password
// card moved here from Status (SPEC §25 decision 17) and arrives as the
// tab's children. Rename and the SIM number go out as a `vehicle.update`
// merge patch; the owner field is admin only (`vehicle.update`
// `username`); delete is `vehicle.delete`, and the confirm says plainly
// that the history goes too.

import { useEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { Children, Fragment } from "react";
import { ShieldOff, Tag, Trash2, UserRound } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { FactTable } from "@/components/fact-table";
import { EntityLink } from "@/components/entity-link";
import { CardGrid } from "@/components/card-grid";
import { SectionCard } from "@/components/section-card";
import { errorDetail, rest } from "../rpc";
import type { Place } from "../router";
import { changeVehicleOwner, type VehicleDocument } from "./vehicle-password";
import { usernameError } from "./names";
import { listAdminUsers } from "./admin-users";

// The contract's `phone` (Vehicle and VehiclePatch): at most 32
// characters, only digits, spaces and `+ - ( )`; empty or `null` clears
// it. The server only stores the number; there are no SMS features.
const PHONE = /^[0-9 +()-]*$/;

// The SIM-number error message, or null when the number is acceptable.
export function phoneError(phone: string): string | null
  {
  if (phone.length > 32)
    {
    return "The number must be at most 32 characters.";
    }
  if (!PHONE.test(phone))
    {
    return "The number may use digits, spaces and + - ( ) only.";
    }
  return null;
  }

// The Settings tab of the vehicle page: identity, owner, vehicle state and
// danger zone for one vehicle.
export function SettingsTab({ id, name, phone, owner, disabled = false, admin, go, onOwnerChanged, children }: {
  id: string;
  name: string;
  phone: string;
  owner: string;
  disabled?: boolean;
  admin: boolean;
  go: (place: Place) => void;
  // The PATCH answer, so the page can show the new owner at once instead of
  // waiting for the next live update.
  onOwnerChanged?: (vehicle: VehicleDocument) => void;
  children?: ReactNode;
  })
  {
  const [nameValue, setNameValue] = useState(name);
  // The value as the server has it, updated after each save; the prop does
  // not move while the tab is open.
  const [savedName, setSavedName] = useState(name);
  const [phoneValue, setPhoneValue] = useState(phone);
  const [savedPhone, setSavedPhone] = useState(phone);
  const [ownerOpen, setOwnerOpen] = useState(false);
  const [ownerValue, setOwnerValue] = useState(owner);
  const [ownerShown, setOwnerShown] = useState(owner);
  const [ownerConfirm, setOwnerConfirm] = useState(false);
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [confirmingDisable, setConfirmingDisable] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Sends one `vehicle.update` merge patch for this vehicle.
  async function patch(body: { name?: string | null; phone?: string; username?: string; disabled?: boolean }): Promise<void>
    {
    // `vehicle.update` is a merge patch (RFC 7396); the ID is immutable.
    await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, body, undefined, "application/merge-patch+json");
    }

  // Saves the changed name and SIM number as one patch, and says what changed.
  async function saveIdentity(event: FormEvent)
    {
    event.preventDefault();
    const nextName = nameValue.trim();
    const nextPhone = phoneValue.trim();
    const nameChanged = nextName !== savedName;
    const phoneChanged = nextPhone !== savedPhone;
    if (!nameChanged && !phoneChanged)
      {
      return;
      }
    const problem = phoneChanged ? phoneError(nextPhone) : null;
    if (problem !== null)
      {
      setError(problem);
      return;
      }
    setBusy(true);
    setError(null);
    setNote(null);
    const body: { name?: string | null; phone?: string } = {};
    if (nameChanged)
      {
      // `null` clears the label, as the contract's VehiclePatch says.
      body.name = nextName === "" ? null : nextName;
      }
    if (phoneChanged)
      {
      body.phone = nextPhone;
      }
    try
      {
      await patch(body);
      if (nameChanged)
        {
        setSavedName(nextName);
        }
      if (phoneChanged)
        {
        setSavedPhone(nextPhone);
        }
      const parts =
        [
        nameChanged ? (nextName === "" ? "The name was cleared." : "The vehicle was renamed.") : "",
        phoneChanged ? (nextPhone === "" ? "The number was cleared." : "The number was saved.") : "",
        ].filter((part) => part !== "");
      setNote(parts.join(" "));
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The details were not saved."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Moves the vehicle to the new owner; a blank or unchanged name just closes the form.
  async function saveOwner()
    {
    const username = ownerValue.trim();
    if (username === "" || username === owner)
      {
      setOwnerOpen(false);
      setOwnerConfirm(false);
      return;
      }
    const problem = usernameError(username);
    if (problem !== null)
      {
      setError(problem);
      return;
      }
    setBusy(true);
    setError(null);
    setNote(null);
    try
      {
      const updated = await changeVehicleOwner(id, username);
      onOwnerChanged?.(updated);
      setOwnerShown(updated.username);
      setOwnerOpen(false);
      setOwnerConfirm(false);
      setSuggestions([]);
      setNote(`The vehicle now belongs to ${updated.username}. You may no longer see it here.`);
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The owner was not changed."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Typing offers the matching usernames (`users.list` with `q`, admin
  // only). The query the effect last sent, so an answer for an earlier
  // query is dropped.
  const asked = useRef("");
  const typed = ownerValue.trim();
  useEffect(() =>
    {
    if (!admin || !ownerOpen || typed === "" || typed === owner)
      {
      asked.current = "";
      setSuggestions([]);
      return;
      }
    asked.current = typed;
    const query = typed;
    const timer = setTimeout(() =>
      {
      listAdminUsers(query).then((result) =>
        {
        if (asked.current !== query)
          {
          return;
          }
        const names = result.users
          .map((user) => user.username)
          .filter((name) => name.toLowerCase() !== owner.toLowerCase())
          .slice(0, 8);
        setSuggestions(names);
        }).catch(() =>
        {
        if (asked.current === query)
          {
          setSuggestions([]);
          }
        });
      }, 150);
    return () =>
      {
      clearTimeout(timer);
      };
    }, [admin, ownerOpen, typed, owner]);

  // Deletes the vehicle and returns to the list; on failure the dialog stays open.
  async function remove()
    {
    setBusy(true);
    setError(null);
    try
      {
      await rest("DELETE", `/api/v2/vehicles/${encodeURIComponent(id)}`);
      go({ name: "vehicles" });
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The vehicle was not deleted."));
      setBusy(false);
      setConfirmingDelete(false);
      }
    }

  // Enables or disables the vehicle with a `vehicle.update` patch.
  async function setEnabled(next: boolean)
    {
    setBusy(true);
    setError(null);
    setNote(null);
    try
      {
      await patch({ disabled: !next });
      setNote(next ? "The vehicle is enabled again." : "The vehicle is disabled. It cannot log in on any interface.");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The vehicle state was not saved."));
      }
    finally
      {
      setBusy(false);
      setConfirmingDisable(false);
      }
    }

  return (
    <CardGrid>
      <SectionCard title="Identity" icon={<Tag />}>
        {note === null ? null : <p role="status" className="text-sm text-status-ok">{note}</p>}
        {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
        <form className="flex flex-col gap-3" onSubmit={(event) => void saveIdentity(event)}>
          <Label htmlFor="vehicle-name">Name</Label>
          <Input id="vehicle-name" maxLength={64} value={nameValue} onChange={(event) => setNameValue(event.target.value)} className="w-full max-w-md" />
          <Label htmlFor="vehicle-phone">Telephone</Label>
          <Input id="vehicle-phone" maxLength={32} value={phoneValue} onChange={(event) => setPhoneValue(event.target.value)} className="w-full max-w-md" />
          <p className="text-sm text-muted-foreground">The SIM number in the module, stored for reference. Empty clears it.</p>
          <Button type="submit" className="self-start" disabled={busy}>Save details</Button>
        </form>
      </SectionCard>
      <SectionCard title="Owner" icon={<UserRound />}>
        <FactTable
          items=
          {[
          { label: "Owner", value: ownerShown === "" ? "—" : <EntityLink kind="user" id={ownerShown} /> },
          ]}
        />
        {admin ? (
          ownerOpen ? (
            <form className="flex flex-col gap-3" data-owner-form onSubmit={(event) =>
              {
              event.preventDefault();
              const username = ownerValue.trim();
              if (username === "" || username === owner)
                {
                setOwnerOpen(false);
                return;
                }
              const problem = usernameError(username);
              if (problem !== null)
                {
                setError(problem);
                return;
                }
              setOwnerConfirm(true);
              }}>
              <Label htmlFor="vehicle-owner">Owner</Label>
              <div className="w-full max-w-md">
                <Input
                  id="vehicle-owner"
                  maxLength={60}
                  value={ownerValue}
                  onChange={(event) =>
                    {
                    setOwnerValue(event.target.value);
                    setOwnerConfirm(false);
                    }}
                  onKeyDown={(event) =>
                    {
                    if (event.key === "ArrowDown" && suggestions.length > 0)
                      {
                      event.preventDefault();
                      setOwnerValue(suggestions[0]!);
                      }
                    }}
                  autoComplete="off"
                  role="combobox"
                  aria-autocomplete="list"
                  aria-expanded={suggestions.length > 0}
                  aria-controls="vehicle-owner-suggestions"
                  className="w-full"
                />
                {suggestions.length === 0 ? null : (
                  <ul id="vehicle-owner-suggestions" role="listbox" className="mt-1 w-full rounded-md border bg-popover p-1">
                    {suggestions.map((name) => (
                      <li key={name} role="option" aria-selected={name === ownerValue}>
                        <button
                          type="button"
                          className="w-full rounded-sm px-2 py-1 text-left text-sm hover:bg-accent"
                          onMouseDown={(event) => event.preventDefault()}
                          onClick={() =>
                            {
                            setOwnerValue(name);
                            setOwnerConfirm(false);
                            }}
                        >
                          {name}
                        </button>
                      </li>
                      ))}
                  </ul>
                  )}
              </div>
              <div className="flex flex-col gap-2">
                {ownerConfirm ? (
                  <div className="flex flex-wrap items-center gap-2" data-owner-confirm>
                    <span className="text-sm text-muted-foreground">Change the owner of {id} to {ownerValue.trim()}? The module is disconnected and reconnects by itself. The car's data stays.</span>
                    <Button type="button" disabled={busy} onClick={() => void saveOwner()}>Change owner</Button>
                    <Button type="button" variant="outline" disabled={busy} onClick={() => setOwnerConfirm(false)}>Cancel</Button>
                  </div>
                  ) : (
                  <div>
                    <Button type="submit" disabled={busy}>Save owner</Button>
                  </div>
                  )}
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={() =>
                    {
                    setOwnerOpen(false);
                    setOwnerConfirm(false);
                    setOwnerValue(owner);
                    setSuggestions([]);
                    }}
                >
                  Cancel
                </Button>
              </div>
            </form>
            )
          : (
            <Button
              type="button"
              variant="outline"
              className="self-start"
              disabled={busy}
              onClick={() =>
                {
                setOwnerValue(owner);
                setOwnerConfirm(false);
                setOwnerOpen(true);
                setError(null);
                }}
            >
              Change owner
            </Button>
            )
          ) : null}
      </SectionCard>
      {Children.map(children, (child, index) => <Fragment key={index}>{child}</Fragment>)}
      {admin ? (
        <SectionCard title="Vehicle state" icon={<ShieldOff />} className="xl:col-span-2">
          <FactTable
            items=
              {[{
              label: "Vehicle enabled",
              value: (
                <span className="flex justify-end">
                  <Switch
                    id="vehicle-enabled"
                    aria-label="Vehicle enabled"
                    checked={!disabled}
                    disabled={busy}
                    onCheckedChange={(value) =>
                      {
                      if (value === false)
                        {
                        setConfirmingDisable(true);
                        return;
                        }
                      void setEnabled(true);
                      }}
                  />
                </span>
                ),
              }]}
          />
          <p className="text-sm text-muted-foreground">A disabled vehicle cannot log in on any interface. Apps already connected stay connected until they drop.</p>
        </SectionCard>
        ) : null}
      <SectionCard title="Danger zone" icon={<Trash2 />} className="border-destructive/40 xl:col-span-2">
        <p className="text-sm text-muted-foreground">Deleting the vehicle removes it, its history and its registrations, and disconnects the module and apps. It cannot be undone.</p>
        <Button type="button" variant="destructive" className="self-start" disabled={busy} onClick={() =>
          {
          setConfirmingDelete(true);
          setError(null);
          setNote(null);
          }}>Delete vehicle</Button>
      </SectionCard>
      <ConfirmDialog
        open={confirmingDelete}
        title={`Delete ${id}?`}
        body="Are you sure? This also deletes the vehicle's history. The module and apps are disconnected. It cannot be undone."
        confirmLabel="Yes, delete it"
        destructive
        busy={busy}
        typeToConfirm={id}
        onConfirm={() => void remove()}
        onCancel={() =>
          {
          setConfirmingDelete(false);
          setError(null);
          }}
      />
      <ConfirmDialog
        open={confirmingDisable}
        title={`Disable ${id}?`}
        body="A disabled vehicle cannot log in on any interface. The module and apps are disconnected until the vehicle is enabled again."
        confirmLabel="Disable vehicle"
        destructive
        busy={busy}
        onConfirm={() => void setEnabled(false)}
        onCancel={() => setConfirmingDisable(false)}
      />
    </CardGrid>
    );
  }
