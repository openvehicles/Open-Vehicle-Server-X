// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the Appearance card: it sends only what changed, follows a choice
// made elsewhere, and is not there without a catalogue.

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppearanceCard } from "./appearance-card";

const rest = vi.hoisted(() => vi.fn());
const session = vi.hoisted(() => ({ catalogueUrl: null as string | null }));

vi.mock("../rpc", async () => ({ ...await vi.importActual<typeof import("../rpc")>("../rpc"), rest }));
vi.mock("../session", () => ({ useSession: () => session }));

const file = (path: string) => ({ path, sha256: "a63dc002ffff", width: 600, height: 300 });
const view = (id: string) => ({ image: file(`${id}/image.png`), mask: file(`${id}/mask.png`), wheels: { black: file(`${id}/black.png`) } });
const LIST =
  {
  version: 1,
  default: "generic",
  vehicles:
    [
    { id: "generic", name: "Generic car", types: [], views: { side: view("generic") } },
    { id: "leaf", name: "Nissan Leaf", types: ["NL"], wheels: ["black"], paints: [{ name: "Blue", hex: "#1f5fd0" }, { name: "White", hex: "#e9ebea" }], views: { side: view("leaf") } },
    ],
  };
const NONE = { model: null, paint: null, wheels: null };

beforeEach(() =>
  {
  rest.mockReset().mockResolvedValue({});
  session.catalogueUrl = "https://catalogue.example/catalogue.json";
  vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(new Response(JSON.stringify(LIST)))));
  });

afterEach(() =>
  {
  cleanup();
  vi.unstubAllGlobals();
  });

it("saves only the member that changed", async () =>
  {
  render(<AppearanceCard id="CAR1" type="NL" appearance={{ ...NONE, wheels: "black" }} />);
  expect((await screen.findByRole("img", { name: "CAR1, Nissan Leaf" })).getAttribute("data-car")).toBe("leaf");
  const save = screen.getByRole("button", { name: "Save appearance" }) as HTMLButtonElement;
  expect(save.disabled).toBe(true);
  await userEvent.click(screen.getByRole("button", { name: "Blue" }));
  await userEvent.click(save);
  expect(rest).toHaveBeenCalledWith("PATCH", "/api/v2/vehicles/CAR1", { appearance: { paint: "#1f5fd0" } }, undefined, "application/merge-patch+json");
  expect(await screen.findByText("The appearance was saved.")).toBeTruthy();
  });

it("follows a choice made in the app, and keeps the edit of another member", async () =>
  {
  const shown = render(<AppearanceCard id="CAR1" type="NL" appearance={NONE} />);
  fireEvent.change(await screen.findByLabelText(/Own colour/), { target: { value: "#123456" } });
  shown.rerender(<AppearanceCard id="CAR1" type="NL" appearance={{ ...NONE, model: "generic" }} />);
  expect(screen.getByRole("img", { name: "CAR1, Generic car" })).toBeTruthy();
  // The saved colour comes back with the live vehicle and is no edit then.
  const save = screen.getByRole("button", { name: "Save appearance" }) as HTMLButtonElement;
  expect(save.disabled).toBe(false);
  shown.rerender(<AppearanceCard id="CAR1" type="NL" appearance={{ ...NONE, model: "generic", paint: "#123456" }} />);
  await waitFor(() => expect(save.disabled).toBe(true));
  });

it("is not there when the server has the pictures off", () =>
  {
  session.catalogueUrl = null;
  const { container } = render(<AppearanceCard id="CAR1" type="NL" appearance={NONE} />);
  expect(container.textContent).toBe("");
  });
