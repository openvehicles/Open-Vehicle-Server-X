// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { oidcErrorText, useOidcError } from "./oidc-error";

// Round w5: the failed-OIDC-callback landing (review-2 decision, contract
// commit 558715c). The server redirects to return_to (or /) with an
// `oidc_error` query parameter; the UI maps the code it knows and strips
// the parameter so a reload or a shared URL does not repeat the message.

function Probe()
  {
  const message = useOidcError();
  return <p data-testid="oidc-message">{message ?? ""}</p>;
  }

afterEach(() =>
  {
  cleanup();
  window.history.replaceState(null, "", "/");
  });

it("oidc_error query renders a friendly message and is stripped", async () =>
  {
  window.history.replaceState(null, "", "/?oidc_error=oidc_failed");
  render(<Probe />);
  // The generic mapped message, exactly as the sign-in page has always shown.
  const shown = await screen.findByTestId("oidc-message");
  expect(shown.textContent).toContain("The OIDC sign-in failed. Please try again, or sign in with your password.");
  // The parameter leaves the URL; the route stays.
  expect(window.location.pathname).toBe("/");
  expect(window.location.search).toBe("");
  });

it("the known problem codes map to their own messages", () =>
  {
  expect(oidcErrorText("email_not_verified")).toContain("not verified");
  expect(oidcErrorText("registration_closed")).toContain("not accepting new registrations");
  expect(oidcErrorText("oidc_failed")).toBe(oidcErrorText("anything-else"));
  expect(oidcErrorText(null)).toBeNull();
  });

it("an unknown oidc_error code falls back to the generic message", async () =>
  {
  window.history.replaceState(null, "", "/sign-in?oidc_error=access_denied");
  render(<Probe />);
  const shown = await screen.findByTestId("oidc-message");
  expect(shown.textContent).toContain("The OIDC sign-in failed. Please try again, or sign in with your password.");
  expect(window.location.search).toBe("");
  });

it("only the oidc_error member leaves the URL", async () =>
  {
  window.history.replaceState(null, "", "/vehicles?tab=metrics&oidc_error=oidc_failed");
  render(<Probe />);
  expect(await screen.findByTestId("oidc-message")).toBeTruthy();
  expect(new URLSearchParams(window.location.search).get("tab")).toBe("metrics");
  expect(window.location.search).not.toContain("oidc_error");
  });

it("a URL without the parameter renders nothing", async () =>
  {
  window.history.replaceState(null, "", "/vehicles");
  render(<Probe />);
  expect((await screen.findByTestId("oidc-message")).textContent).toBe("");
  });