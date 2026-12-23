// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { BarMeter } from "./bar-meter";

// The bar meter suite pins the meter semantics: the clamped value and zone
// tone in the `role="meter"` attributes, the fill width across the scale,
// the empty bar for a missing value, and the mean marker's position.

afterEach(cleanup);

it("is a meter with the clamped value and the zone tone", () =>
  {
  const { container } = render(
    <BarMeter value={-20} min={-20} max={80} unit="°C" label="Ambient" zones={[{ to: 0, tone: "warn" }, { to: 80, tone: "ok" }]} />,
  );
  const meter = container.querySelector('[role="meter"]')!;
  expect(meter.getAttribute("aria-valuemin")).toBe("-20");
  expect(meter.getAttribute("aria-valuemax")).toBe("80");
  expect(meter.getAttribute("aria-valuenow")).toBe("-20");
  expect(meter.getAttribute("data-tone")).toBe("warn");
  const fill = meter.firstElementChild as HTMLElement;
  expect(fill.style.width).toBe("0%");
  expect(container.textContent).toContain("-20 °C");
  });

it("the fill width follows the value across the scale", () =>
  {
  const { container } = render(<BarMeter value={50} min={0} max={100} label="SOH" />);
  const fill = container.querySelector('[role="meter"]')!.firstElementChild as HTMLElement;
  expect(fill.style.width).toBe("50%");
  });

it("a missing value renders an empty muted bar", () =>
  {
  const { container } = render(<BarMeter value={null} min={0} max={100} label="SOH" />);
  const meter = container.querySelector('[role="meter"]')!;
  expect(meter.getAttribute("aria-valuenow")).toBeNull();
  expect(meter.firstElementChild).toBeNull();
  });

it("the mean marker sits at its share of the scale", () =>
  {
  const { container } = render(<BarMeter value={250} min={180} max={300} label="Tyre" mean={240} />);
  const marker = container.querySelector('[role="meter"]')!.children[1] as HTMLElement;
  expect(marker.style.left).toBe("calc(50% - 1px)");
  });
