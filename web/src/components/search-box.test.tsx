// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { SearchBox } from "./search-box";

// The search-box suite pins rule 11: the 150 ms debounce, Esc clearing
// at once, the clear button and the shown count, and an outside value
// change winning while the user is not typing.

afterEach(() =>
  {
  cleanup();
  vi.useRealTimers();
  });

it("debounces onChange by 150 ms", () =>
  {
  vi.useFakeTimers();
  const onChange = vi.fn();
  render(<SearchBox value="" onChange={onChange} placeholder="Search" />);
  const input = screen.getByRole("searchbox", { name: "Search" });
  fireEvent.change(input, { target: { value: "van" } });
  expect(onChange).not.toHaveBeenCalled();
  vi.advanceTimersByTime(149);
  expect(onChange).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  expect(onChange).toHaveBeenCalledTimes(1);
  expect(onChange).toHaveBeenCalledWith("van");
  });

it("Esc clears at once", () =>
  {
  vi.useFakeTimers();
  const onChange = vi.fn();
  render(<SearchBox value="" onChange={onChange} placeholder="Search" />);
  const input = screen.getByRole("searchbox", { name: "Search" });
  fireEvent.change(input, { target: { value: "van" } });
  fireEvent.keyDown(input, { key: "Escape" });
  expect((input as HTMLInputElement).value).toBe("");
  expect(onChange).toHaveBeenCalledWith("");
  });

it("shows the clear button and the shown count", () =>
  {
  const onChange = vi.fn();
  render(<SearchBox value="van" onChange={onChange} count={{ shown: 3, total: 10 }} />);
  expect(screen.getByText("3 of 10 shown")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
  expect((screen.getByRole("searchbox", { name: "Search" }) as HTMLInputElement).value).toBe("");
  expect(onChange).toHaveBeenCalledWith("");
  expect(screen.queryByRole("button", { name: "Clear search" })).toBeNull();
  });

it("follows an outside value change", () =>
  {
  const { rerender } = render(<SearchBox value="" onChange={() => undefined} />);
  const input = screen.getByRole("searchbox", { name: "Search" });
  rerender(<SearchBox value="bob" onChange={() => undefined} />);
  expect((input as HTMLInputElement).value).toBe("bob");
  });
