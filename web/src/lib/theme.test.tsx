// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useDarkTheme, isDarkTheme } from "./theme";

// A probe component: shows the hook's current answer as text.
function Probe()
  {
  const dark = useDarkTheme();
  return <p data-dark={dark ? "true" : "false"}>{dark ? "dark" : "light"}</p>;
  }

afterEach(() =>
  {
  cleanup();
  document.documentElement.classList.remove("dark");
  });

it("isDarkTheme reads the dark class off the document element", () =>
  {
  expect(isDarkTheme()).toBe(false);
  document.documentElement.classList.add("dark");
  expect(isDarkTheme()).toBe(true);
  document.documentElement.classList.remove("dark");
  expect(isDarkTheme()).toBe(false);
  });

// Round ui7, item 2: the theme toggle flips the class on <html>, and a
// consumer that mounted before the flip follows it live — no reload.
it("useDarkTheme follows the theme switch live", async () =>
  {
  document.documentElement.classList.remove("dark");
  const { getByText } = render(<Probe />);
  expect((getByText(/light|dark/) as HTMLElement).getAttribute("data-dark")).toBe("false");
  document.documentElement.classList.add("dark");
  await vi.waitFor(() => expect(getByText(/light|dark/).getAttribute("data-dark")).toBe("true"));
  document.documentElement.classList.remove("dark");
  await vi.waitFor(() => expect(getByText(/light|dark/).getAttribute("data-dark")).toBe("false"));
  });
