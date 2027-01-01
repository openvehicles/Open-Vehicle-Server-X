// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The Appearance card of the vehicle Settings tab (SPEC §33.14): the model,
// the paint and the wheels, from the public catalogue. The choices go out as
// the `appearance` of a `vehicle.update` merge patch with only what changed,
// so a choice made in the app at the same time is kept.

import { useEffect, useState } from "react";
import { Check, Palette } from "lucide-react";
import { cn } from "cn";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { CarPicture } from "@/components/car-picture";
import { SectionCard } from "@/components/section-card";
import { carOf, COMMON_PAINTS, DEFAULT_PAINT, matchCar, useCatalogue, type Appearance } from "../lib/catalogue";
import { errorDetail, rest } from "../rpc";
import { useSession } from "../session";

// The select's stand-in for null: the car that matches the reported type.
const AUTOMATIC = "";
const PICTURED = "";

const WHEEL_NAMES: Record<string, string> = { silver: "Silver", black: "Black", covers: "Covers" };
const wheelName = (id: string) => WHEEL_NAMES[id] ?? id;

export function AppearanceCard({ id, appearance, type }: { id: string; appearance: Appearance; type: string | null })
  {
  const { catalogueUrl } = useSession();
  const catalogue = useCatalogue(catalogueUrl);
  // Only what the user changed here. The rest follows the live vehicle.
  const [edits, setEdits] = useState<Partial<Appearance>>({});
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { model, paint, wheels } = appearance;
  useEffect(() =>
    {
    // A saved choice comes back with the live vehicle and is no edit any more.
    const now: Appearance = { model, paint, wheels };
    setEdits((held) => Object.fromEntries(Object.entries(held).filter(([key, value]) => now[key as keyof Appearance] !== value)));
    }, [model, paint, wheels]);
  if (catalogue === null)
    {
    return null;
    }
  const shown: Appearance = { ...appearance, ...edits };
  const changed = Object.fromEntries(Object.entries(edits).filter(([key, value]) => appearance[key as keyof Appearance] !== value));
  const car = carOf(catalogue, shown.model, type);
  const automatic = matchCar(catalogue, type);
  const paints = car?.paints ?? COMMON_PAINTS;
  const colour = shown.paint ?? DEFAULT_PAINT;
  const factory = paints.find((item) => item.hex === colour);
  const cars = [...catalogue.vehicles].sort((a, b) => a.name.localeCompare(b.name));
  const automaticLabel = `Automatic (${automatic?.name ?? "by type"})`;
  const finishes = car?.wheels ?? [];

  function choose(next: Partial<Appearance>): void
    {
    setNote(null);
    setError(null);
    setEdits((held) => ({ ...held, ...next }));
    }

  async function save(): Promise<void>
    {
    setBusy(true);
    setNote(null);
    setError(null);
    try
      {
      await rest("PATCH", `/api/v2/vehicles/${encodeURIComponent(id)}`, { appearance: changed }, undefined, "application/merge-patch+json");
      setNote("The appearance was saved.");
      }
    catch (caught)
      {
      setError(errorDetail(caught, "The appearance was not saved."));
      }
    finally
      {
      setBusy(false);
      }
    }

  return (
    <SectionCard title="Appearance" icon={<Palette />} contentClassName="gap-6 md:flex-row md:items-start">
      <CarPicture catalogue={catalogue} appearance={shown} type={type} view="hero" label={`${id}, ${car?.name ?? "car"}`} className="w-full max-w-md shrink-0 self-center md:w-1/2" />
      <div className="flex min-w-0 flex-1 flex-col gap-3">
        {note === null ? null : <p role="status" className="text-sm text-status-ok">{note}</p>}
        {error === null ? null : <p className="text-sm text-status-error">{error}</p>}
        <Label htmlFor="appearance-model">Model</Label>
        <Select value={shown.model ?? AUTOMATIC} onValueChange={(next) => choose({ model: next === AUTOMATIC ? null : String(next) })}>
          <SelectTrigger id="appearance-model" className="w-full max-w-md">
            <SelectValue>{shown.model === null ? automaticLabel : car?.name}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={AUTOMATIC}>{automaticLabel}</SelectItem>
            {cars.map((item) => <SelectItem key={item.id} value={item.id}>{item.name}</SelectItem>)}
          </SelectContent>
        </Select>
        <span className="text-sm font-medium">Colour</span>
        <div className="flex max-w-md flex-wrap items-center gap-2" role="group" aria-label="Colour">
          {paints.map((item) => (
            <button
              key={item.name}
              type="button"
              title={item.name}
              aria-label={item.name}
              aria-pressed={item === factory}
              onClick={() => choose({ paint: item.hex })}
              className={cn("flex size-8 items-center justify-center rounded-full border outline-none focus-visible:ring-2 focus-visible:ring-ring", item === factory && "ring-2 ring-primary ring-offset-2 ring-offset-card")}
              style={{ backgroundColor: item.hex }}
            >
              {item === factory ? <Check aria-hidden className="size-4 text-white mix-blend-difference" /> : null}
            </button>
            ))}
        </div>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="color"
            value={colour}
            onChange={(event) => choose({ paint: event.target.value.toLowerCase() })}
            className="h-8 w-12 cursor-pointer rounded-lg border border-input bg-transparent p-1"
          />
          Own colour
          <span className="text-muted-foreground">{factory?.name ?? colour}</span>
        </label>
        {finishes.length === 0 ? null : (
          <>
          <Label htmlFor="appearance-wheels">Wheels</Label>
          <Select value={shown.wheels !== null && finishes.includes(shown.wheels) ? shown.wheels : PICTURED} onValueChange={(next) => choose({ wheels: next === PICTURED ? null : String(next) })}>
            <SelectTrigger id="appearance-wheels" className="w-full max-w-md">
              <SelectValue>{shown.wheels !== null && finishes.includes(shown.wheels) ? wheelName(shown.wheels) : "As pictured"}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={PICTURED}>As pictured</SelectItem>
              {finishes.map((item) => <SelectItem key={item} value={item}>{wheelName(item)}</SelectItem>)}
            </SelectContent>
          </Select>
          </>
          )}
        <p className="text-sm text-muted-foreground">Everyone who can see this vehicle sees it like this.</p>
        <Button type="button" className="self-start" disabled={busy || Object.keys(changed).length === 0} onClick={() => void save()}>Save appearance</Button>
      </div>
    </SectionCard>
    );
  }
