// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The browser lane of checks/e2e.sh: a Playwright run over the web console
// that pins what the owner sees — the live SOC tile and the metrics table,
// MQTT and MP notifications, the command toolbar and the shell, offline
// handling, the vehicle move between users, the viewer's read-only view,
// and the reconnect after the gate restarts the server. Prints PASS/FAIL
// lines the gate tallies.

import { createRequire } from "node:module";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";


const root = process.env.OVMS_PLAYWRIGHT_ROOT;
const require = createRequire(root + "/node_modules/playwright/package.json");
const { chromium } = require("playwright");

const base = process.env.OVMS_URL;
const secrets = JSON.parse(readFileSync(process.env.OVMS_SECRETS, "utf8"));
const screens = process.env.E2E_SCREENS;
const metricCount = Number(readFileSync(process.env.OVMS_METRIC_COUNT, "utf8").trim());
mkdirSync(screens, { recursive: true });

// The redesigned UI (rounds W1-W5): the vehicle list is a card grid whose
// ids are links, a vehicle opens on the Status dashboard, and the tabs are
// Status, Metrics, Shell, History, Apps, Notifications, Settings. The
// command toolbar of the dashboard carries the Stat button; the toast of
// the finished command carries the output.
const SOC_TILE = '[data-tile="soc"]';
const NOTES_CARD = '[data-widget="notes"]';

// Mark every toast already on screen, so toastSays only waits for new ones.
async function markToasts(page)
  {
  await page.evaluate(() =>
    {
    document.querySelectorAll("[data-sonner-toast]").forEach((node) => node.setAttribute("data-e2e-old", "1"));
    });
  }

// Wait for a toast raised after the last markToasts call whose text matches
// the pattern and that no longer says the command is pending.
function toastSays(page, pattern)
  {
  // The predicate runs in the page, so the pattern travels as the arg.
  return page.waitForFunction((source) =>
    {
    const match = new RegExp(source);
    const nodes = [...document.querySelectorAll("[data-sonner-toast]")];
    return nodes.some((node) =>
      {
      if (node.getAttribute("data-e2e-old") === "1")
        {
        return false;
        }
      const text = node.textContent ?? "";
      return match.test(text) && !/Waiting for the module/.test(text);
      });
    }, pattern.source);
  }

// The Stat command from the Status dashboard and again from the Shell tab,
// one PASS line each.
async function commandOn(page, name)
  {
  await page.getByRole("tab", { name: "Status" }).click();
  await markToasts(page);
  await page.getByRole("button", { name: "Stat", exact: true }).click();
  await toastSays(page, /SOC/i);
  line("PASS", `${name}-ui-status`);
  await page.getByRole("tab", { name: "Shell" }).click();
  await page.getByLabel("Command", { exact: true }).fill("stat");
  await page.getByRole("button", { name: "Send" }).click();
  await page.getByRole("log", { name: "Module console" }).getByText(/SOC/i).waitFor();
  line("PASS", `${name}-ui-shell`);
  }

async function offlineCommand(page)
  {
  // An offline car keeps its last values under an alert, and its command
  // buttons are disabled (SPEC 7.6, owner 2026-12-19): no command is sent.
  await page.getByRole("tab", { name: "Status" }).click();
  await page.getByText(/^Offline/).first().waitFor();
  const stat = page.getByRole("button", { name: "Stat", exact: true });
  await stat.waitFor();
  if (await stat.isEnabled())
    {
    throw new Error("Stat stayed enabled while the vehicle was offline");
    }
  line("PASS", "cmd-offline-ui-status");
  await page.getByRole("tab", { name: "Shell" }).click();
  await page.getByText("The module is offline.").waitFor();
  if (await page.getByRole("button", { name: "Send" }).isEnabled())
    {
    throw new Error("Send stayed enabled while the module was offline");
    }
  line("PASS", "cmd-offline-ui-shell");
  }

// Print one PASS/FAIL/SKIP line the shell gate tallies.
function line(kind, name, why)
  {
  if (why)
    {
    console.log(`${kind} ${name}: ${why}`);
    }
  else
    {
    console.log(`${kind} ${name}`);
    }
  }

// Find a Chromium executable under the Playwright browser cache, skipping
// helper-process directories, or null past the depth bound.
function findChrome(dir, depth)
  {
  if (depth > 7)
    {
    return null;
    }
  let entries;
  try
    {
    entries = readdirSync(dir, { withFileTypes: true });
    }
  catch
    {
    return null;
    }
  for (const entry of entries)
    {
    const path = join(dir, entry.name);
    if (entry.isDirectory())
      {
      if (entry.name.includes("Helper"))
        {
        continue;
        }
      const found = findChrome(path, depth + 1);
      if (found)
        {
        return found;
        }
      }
    else if (entry.name === "chrome" || entry.name === "Google Chrome for Testing" || entry.name === "chrome-headless-shell")
      {
      return path;
      }
    }
  return null;
  }

const browsers = process.env.PLAYWRIGHT_BROWSERS_PATH;
const executablePath = process.env.OVMS_CHROME || findChrome(browsers, 0);
const browser = await chromium.launch({ headless: true, executablePath: executablePath || undefined });
const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 800 } });
let failed = false;

// Sign in lands on the vehicle list; the sidebar Vehicles link is on every
// signed-in screen and nowhere on the sign-in card.
async function signIn(page, name, secret)
  {
  // "/" is the public home page (SPEC section 15.1); sign in at /sign-in.
  await page.goto(new URL("sign-in?return_to=%2Fvehicles", base).href, { waitUntil: "domcontentloaded" });
  await page.getByLabel("Username").fill(name);
  await page.getByLabel("Password").fill(secret);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("link", { name: "Vehicles", exact: true }).first().waitFor();
  }

// The list card links to the vehicle page, which opens on the Status
// dashboard; the SOC tile carries the live value.
async function openDemo(page)
  {
  await page.getByRole("link", { name: "DEMO", exact: true }).click();
  await page.waitForFunction(() => /\d/.test(document.querySelector('[data-tile="soc"]')?.textContent ?? ""));
  }

// The sidebar link and the breadcrumb share the name on a vehicle page.
function vehiclesLink(page)
  {
  // exact: the site frame's "Open Vehicles home" link also contains the word.
  return page.getByRole("link", { name: "Vehicles", exact: true }).first();
  }

// Open a vehicle page from the list and wait for its Online/Offline badge.
async function openVehicle(page, id, online = true)
  {
  await vehiclesLink(page).click();
  await page.getByRole("link", { name: id, exact: true }).click();
  if (online)
    {
    await page.getByText(/^Online/).first().waitFor();
    }
  else
    {
    await page.getByText("Offline", { exact: true }).first().waitFor();
    }
  }

try
  {
  const admin = await context.newPage();
  admin.setDefaultTimeout(20_000);
  await signIn(admin, "admin", secrets.admin_password);
  await openDemo(admin);
  const first = (await admin.locator(SOC_TILE).innerText()).replace(/\s+/g, " ").trim();
  if (!/\d/.test(first))
    {
    await admin.waitForFunction((seen) =>
      {
      const text = (document.querySelector('[data-tile="soc"]')?.textContent ?? "").replace(/\s+/g, " ").trim();
      return text !== "" && text !== seen;
      }, first, { timeout: 75_000 });
    }
  line("PASS", "ui-soc");
  await admin.screenshot({ path: `${screens}/owner-soc.png` });

  await admin.getByRole("tab", { name: "Metrics" }).click();
  await admin.waitForFunction(() => document.querySelectorAll("table tbody tr").length > 0);
  const rows = await admin.locator("table tbody tr").count();
  if (rows === metricCount && rows > 100)
    {
    line("PASS", "ui-metrics");
    }
  else
    {
    line("FAIL", "ui-metrics", `table has ${rows} rows, REST has ${metricCount}`);
    failed = true;
    }
  await admin.screenshot({ path: `${screens}/owner-metrics.png` });

  const ownerContext = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 800 } });
  const owner = await ownerContext.newPage();
  owner.setDefaultTimeout(20_000);
  await owner.goto(new URL("sign-in?return_to=%2Fvehicles", base).href, { waitUntil: "domcontentloaded" });
  await owner.getByLabel("Username").fill(secrets.alice_user);
  await owner.getByLabel("Password").fill(secrets.alice_password);
  await owner.getByRole("button", { name: "Sign in" }).click();
  await owner.getByRole("link", { name: "DEMCAR" }).click();
  await owner.getByText(/^Online/).first().waitFor();
  await owner.getByRole("tab", { name: "Metrics" }).click();
  const variant = owner.getByRole("row").filter({ hasText: "x.e2e.case" });
  await variant.waitFor();
  const variantText = await variant.innerText();
  if (variantText.includes("variant"))
    {
    line("PASS", "ui-mqtt-case");
    }
  else
    {
    line("FAIL", "ui-mqtt-case", "the case-variant module metric is missing from the owner's table");
    failed = true;
    }
  await openVehicle(owner, "QUIET");
  line("PASS", "ui-mqtt-online");
  writeFileSync(process.env.OVMS_NOTIFY_READY, "1");
  const quietNotes = owner.locator(NOTES_CARD);
  await quietNotes.getByText("e2e-alert").waitFor({ timeout: 60_000 });
  await quietNotes.getByText("e2e-info").waitFor();
  const quietText = await quietNotes.innerText();
  if (quietText.includes("e2e-info") && !quietText.includes("DMC"))
    {
    line("PASS", "ui-notify-mqtt");
    }
  else
    {
    line("FAIL", "ui-notify-mqtt", "the Notifications card missed a live MQTT text or showed a DMC line");
    failed = true;
    }
  await owner.getByRole("tab", { name: "Metrics" }).click();
  const mark = owner.getByRole("row").filter({ hasText: "x.e2e.mqtt" });
  await mark.waitFor();
  const markText = await mark.innerText();
  if (markText.includes("module"))
    {
    line("PASS", "ui-mqtt-metric");
    }
  else
    {
    line("FAIL", "ui-mqtt-metric", "the scripted module metric is missing from the owner's table");
    failed = true;
    }
  await owner.screenshot({ path: `${screens}/mqtt-metrics.png` });
  await commandOn(owner, "cmd-mqtt");
  await openVehicle(owner, "FLOW");
  const flowNotes = owner.locator(NOTES_CARD);
  await flowNotes.getByText("e2e-mp-alert").waitFor({ timeout: 30_000 });
  const flowText = await flowNotes.innerText();
  if (!flowText.includes("DMC"))
    {
    line("PASS", "ui-notify-mp");
    }
  else
    {
    line("FAIL", "ui-notify-mp", "the Notifications card showed the DMC error");
    failed = true;
    }
  await commandOn(owner, "cmd-mp");
  await openVehicle(owner, "TEST", false);
  await owner.getByText("Offline", { exact: true }).first().waitFor();
  await offlineCommand(owner);
  await openVehicle(owner, "QUIET");
  writeFileSync(process.env.OVMS_MQTT_OPENED, "1");
  const dead = process.env.OVMS_MQTT_DEAD;
  const until = Date.now() + 60_000;
  while (!existsSync(dead) && Date.now() < until)
    {
    await new Promise((resolve) => setTimeout(resolve, 200));
    }
  if (!existsSync(dead))
    {
    line("FAIL", "ui-mqtt-offline", "the module socket was not closed");
    failed = true;
    }
  else
    {
    await owner.getByText("Offline", { exact: true }).first().waitFor({ timeout: 20_000 });
    line("PASS", "ui-mqtt-offline");
    await owner.screenshot({ path: `${screens}/mqtt-offline.png` });
    }
  await vehiclesLink(owner).click();
  await owner.getByRole("link", { name: "FLOW" }).waitFor();
  const moved = await admin.request.fetch(`${base}/api/v2/vehicles/FLOW`,
    {
    method: "PATCH",
    headers:
      {
      authorization: `Bearer ${secrets.admin_token}`,
      "content-type": "application/merge-patch+json",
      },
    data: JSON.stringify({ username: "bob" }),
    });
  if (!moved.ok())
    {
    line("FAIL", "ui-vehicle-move", `patch ${moved.status()}`);
    failed = true;
    }
  else
    {
    await owner.getByRole("link", { name: "FLOW" }).waitFor({ state: "hidden", timeout: 5_000 });
    line("PASS", "ui-vehicle-move");
    }
  await ownerContext.close();

  await admin.getByRole("tab", { name: "Status" }).click();
  await markToasts(admin);
  await admin.getByRole("button", { name: "Stat", exact: true }).click();
  await toastSays(admin, /SOC/i);
  line("PASS", "ui-toast");
  await admin.screenshot({ path: `${screens}/owner-toast.png` });

  const shell = admin.getByRole("tab", { name: "Shell" });
  if (await shell.count() === 0)
    {
    line("SKIP", "ui-shell", "tab is absent");
    }
  else
    {
    await shell.click();
    await admin.getByLabel("Command", { exact: true }).fill("stat");
    await admin.getByRole("button", { name: "Send" }).click();
    await admin.getByRole("log", { name: "Module console" }).getByText(/SOC/i).waitFor();
    line("PASS", "ui-shell");
    await admin.screenshot({ path: `${screens}/owner-shell.png` });
    }

  await admin.getByRole("tab", { name: "Status" }).click();
  await admin.locator(SOC_TILE).waitFor();
  writeFileSync(process.env.OVMS_HOLD, "1");
  await admin.getByText("Reconnecting. Data shown is stale.").waitFor({ timeout: 30_000 });
  await admin.getByText("Reconnecting. Data shown is stale.").waitFor({ state: "hidden", timeout: 90_000 });
  await admin.waitForFunction(() => /\d/.test(document.querySelector('[data-tile="soc"]')?.textContent ?? ""), null, { timeout: 20_000 });
  line("PASS", "ui-reconnect");
  await admin.screenshot({ path: `${screens}/owner-reconnect.png` });

  const viewerContext = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 800 } });
  const viewer = await viewerContext.newPage();
  viewer.setDefaultTimeout(20_000);
  await signIn(viewer, "viewer", secrets.viewer_password);
  await openDemo(viewer);
  await viewer.waitForFunction(() => /\d/.test(document.querySelector('[data-tile="soc"]')?.textContent ?? ""));
  const statButtons = await viewer.getByRole("button", { name: "Stat", exact: true }).count();
  const shellTab = await viewer.getByRole("tab", { name: "Shell" }).count();
  if (statButtons === 0 && shellTab === 0)
    {
    line("PASS", "ui-viewer");
    }
  else
    {
    line("FAIL", "ui-viewer", "command controls are visible");
    failed = true;
    }
  await viewer.screenshot({ path: `${screens}/viewer-demo.png` });
  }
catch (error)
  {
  line("FAIL", "ui", error instanceof Error ? error.message : "browser flow failed");
  failed = true;
  }

await browser.close();
if (failed)
  {
  process.exit(1);
  }
