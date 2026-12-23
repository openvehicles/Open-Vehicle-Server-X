// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The browser and operating system behind a WebSocket upgrade's
// `User-Agent`, for the Apps tab (SPEC §15, decision 20). Only the common
// names are recognised; anything else reads as "Web browser" so the column
// never invents a product the header did not name.

export type ClientIdentity =
  {
  browser: string;
  os: string;
  label: string;
  };

// The browser name of a User-Agent string, "" when it is not one of the
// common ones.
function browserOf(agent: string): string
  {
  // Edge and Opera both contain "Chrome", so they are tested first.
  if (/Edg\//.test(agent))
    {
    return "Edge";
    }
  if (/Chrome\//.test(agent) && !/Chromium\//.test(agent))
    {
    return "Chrome";
    }
  if (/Firefox\//.test(agent))
    {
    return "Firefox";
    }
  // Chrome also contains "Safari", so Safari is the last browser test.
  if (/Safari\//.test(agent) && !/Chrome\//.test(agent))
    {
    return "Safari";
    }
  return "";
  }

// The operating system of a User-Agent string, "" when it is not one of
// the common ones.
function osOf(agent: string): string
  {
  // iOS is tested before macOS: an iPhone agent carries "like Mac OS X".
  if (/iPhone|iPad|iPod/.test(agent))
    {
    return "iOS";
    }
  if (/Android/.test(agent))
    {
    return "Android";
    }
  if (/Windows/.test(agent))
    {
    return "Windows";
    }
  if (/Mac OS X|Macintosh/.test(agent))
    {
    return "macOS";
    }
  if (/Linux/.test(agent))
    {
    return "Linux";
    }
  return "";
  }

// "<Browser> on <OS>" when both are known, the one that is known otherwise,
// and "Web browser" when the header names neither.
export function clientIdentity(agent: string): ClientIdentity
  {
  const browser = browserOf(agent);
  const os = osOf(agent);
  let label = "Web browser";
  if (browser !== "" && os !== "")
    {
    label = `${browser} on ${os}`;
    }
  else if (browser !== "")
    {
    label = browser;
    }
  else if (os !== "")
    {
    label = os;
    }
  return { browser, os, label };
  }
