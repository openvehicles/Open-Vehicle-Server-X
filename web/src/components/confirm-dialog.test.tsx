// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ConfirmDialog } from "./confirm-dialog";

// The confirm-dialog suite pins the destructive-confirm behaviour: which
// button runs which callback, the type-to-confirm gate, and the disabled
// buttons while a call is in flight.

afterEach(cleanup);

it("confirm calls onConfirm, cancel calls onCancel", async () =>
  {
  const user = userEvent.setup();
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  render(<ConfirmDialog open title="Delete vehicle?" body="This removes CAR1." confirmLabel="Delete" destructive onConfirm={onConfirm} onCancel={onCancel} />);
  await user.click(screen.getByRole("button", { name: "Delete" }));
  expect(onConfirm).toHaveBeenCalledTimes(1);
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  expect(onCancel).toHaveBeenCalledTimes(1);
  });

it("typeToConfirm gates the confirm button", async () =>
  {
  const user = userEvent.setup();
  const onConfirm = vi.fn();
  render(
    <ConfirmDialog
      open
      title="Delete vehicle?"
      body="This removes CAR1."
      confirmLabel="Delete"
      destructive
      typeToConfirm="CAR1"
      onConfirm={onConfirm}
      onCancel={() => undefined}
    />,
  );
  const confirm = screen.getByRole("button", { name: "Delete" });
  expect(confirm.hasAttribute("disabled")).toBe(true);
  const input = screen.getByLabelText("Type CAR1 to confirm");
  await user.type(input, "CAR2");
  expect(confirm.hasAttribute("disabled")).toBe(true);
  await user.clear(input);
  await user.type(input, "CAR1");
  expect(input).toHaveProperty("value", "CAR1");
  expect(confirm.hasAttribute("disabled")).toBe(false);
  await user.click(confirm);
  expect(onConfirm).toHaveBeenCalledTimes(1);
  });

it("a busy dialog keeps its buttons disabled", () =>
  {
  render(<ConfirmDialog open title="Delete?" body="Bye." busy onConfirm={() => undefined} onCancel={() => undefined} />);
  expect(screen.getByRole("button", { name: "Confirm" }).hasAttribute("disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "Cancel" }).hasAttribute("disabled")).toBe(true);
  });
