// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cn } from "cn";
import { carOf, DEFAULT_PAINT, fileUrl, paintShades, type Appearance, type Catalogue } from "../lib/catalogue";

// The car as its owner chose it (SPEC §33.14): the picture, then the paint,
// its shadows and its highlights, each a shape filled with one colour, and
// the chosen wheels last. `hero` is the sharp picture; a car without one
// shows its side view. Without a catalogue there is no picture.
export function CarPicture({ catalogue, appearance, type, view = "side", label, className }: {
  catalogue: Catalogue | null;
  appearance: Appearance;
  type: string | null;
  view?: "side" | "hero";
  label: string;
  className?: string;
  })
  {
  const car = catalogue === null ? undefined : carOf(catalogue, appearance.model, type);
  if (catalogue === null || !car)
    {
    return null;
    }
  const art = car.views[view] ?? car.views.side;
  const paint = appearance.paint ?? DEFAULT_PAINT;
  const { shade, light } = paintShades(paint);
  const wheels = appearance.wheels === null ? undefined : art.wheels?.[appearance.wheels];
  const layers = [[art.mask, paint], [art.shade, shade], [art.light, light]] as const;
  const fill = "absolute inset-0 size-full";
  return (
    <div
      role="img"
      aria-label={label}
      data-car={car.id}
      className={cn("relative", className)}
      style={{ aspectRatio: `${art.image.width ?? 2} / ${art.image.height ?? 1}` }}
    >
      <img key={art.image.sha256} src={fileUrl(catalogue, art.image)} alt="" className={fill} />
      {layers.map(([file, colour], index) =>
        {
        if (!file)
          {
          return null;
          }
        const mask = `url("${fileUrl(catalogue, file)}") center / 100% 100% no-repeat`;
        return <span key={index} className={fill} style={{ backgroundColor: colour, mask, WebkitMask: mask }} />;
        })}
      {wheels ? <img src={fileUrl(catalogue, wheels)} alt="" className={fill} /> : null}
    </div>
    );
  }
