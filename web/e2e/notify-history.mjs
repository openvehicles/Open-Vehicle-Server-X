// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Stage 3, round w6 (lane W): the vehicle page's Notify and History tabs.
// Sign in as the initial admin (forced password change first), open the DEMO
// vehicle, exercise the Notify tab (list/create/delete an email registration)
// and the History tab (records from the demo car, with a bounded wait), and
// screenshot both. Mirrors totp.mjs's scaffolding.
//
// Base-binary facts this script adapts to (probed live at round w6):
// - vehicle.push.* and vehicle.notify.send answer 501 `unavailable` on the
//   base binary (the server round is pending); the script asserts the graceful
//   inline refusal and runs the full flow automatically when the server
//   implements the operations.
// - The demo car publishes metrics only and produces no history records
//   (verified in code and live); the script waits a bounded time for one and
//   asserts the empty state plus the Refresh control when none arrives.
import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { randomBytes } from "node:crypto";

const here = path.dirname(fileURLToPath(import.meta.url));
const webDir = path.resolve(here, "..");
const repo = path.resolve(webDir, "..");
const scratch = process.env.OVMS_SCRATCH ?? path.join(process.env.HOME ?? "", ".hermes", "profiles", "nb", "cache", "scratch");
const bin = process.env.OVMS_BIN ?? path.join(scratch, "stage3-base-ovms-server-x");
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w6-"));
const screens = process.env.OVMS_SCREENS ?? path.join(process.env.HOME ?? "", "Documents", "Hermes-OVMS", "plan", "stage-3", "screens");
process.env.PLAYWRIGHT_BROWSERS_PATH = process.env.PLAYWRIGHT_BROWSERS_PATH ?? path.join(scratch, "ms-playwright");

const require = createRequire(import.meta.url);
const { chromium } = require(path.join(scratch, "node_modules", "playwright"));

const secrets = [];
let failed = false;

// One PASS/FAIL line; a miss marks the whole run failed.
function report(name, ok)
  {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}`);
  if (!ok)
    {
    failed = true;
    }
  }

// Redact every collected secret from output text.
function scrub(text)
  {
  let out = String(text ?? "");
  for (const secret of secrets)
    {
    if (secret)
      {
      out = out.split(secret).join("[redacted]");
      }
    }
  return out;
  }

// A free loopback port from the kernel, released again for the server to bind.
function freePort()
  {
  return new Promise((resolve, reject) =>
    {
    const server = net.createServer();
    server.listen(0, "127.0.0.1", () =>
      {
      const address = server.address();
      const port = address && typeof address === "object" ? address.port : 0;
      server.close(() => resolve(port));
      });
    server.on("error", reject);
    });
  }

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Poll probe() until it passes or the budget runs out; the label names the wait in the timeout error.
async function waitFor(label, probe, ms = 30000)
  {
  const start = Date.now();
  let last = "";
  while (Date.now() - start < ms)
    {
    try
      {
      if (await probe())
        {
        return;
        }
      }
    catch (error)
      {
      last = error instanceof Error ? error.message : String(error);
      }
    await sleep(200);
    }
  throw new Error(`${label} timed out${last ? `: ${last}` : ""}`);
  }

// The newest Playwright-bundled Chrome for Testing binary, if one is installed.
function findChromium()
  {
  const root = path.join(scratch, "ms-playwright");
  let names = [];
  try
    {
    names = readdirSync(root);
    }
  catch
    {
    return undefined;
    }
  const revisions = names.filter((name) => /^chromium-\d+$/.test(name)).sort().reverse();
  for (const revision of revisions)
    {
    const candidate = path.join(root, revision, "chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing");
    if (existsSync(candidate))
      {
      return candidate;
      }
    }
  return undefined;
  }

// SIGTERM a spawned child, escalating to SIGKILL after 10 s.
async function stop(child)
  {
  if (child.exitCode !== null || child.signalCode !== null)
    {
    return;
    }
  child.kill("SIGTERM");
  await Promise.race(
    [
    new Promise((resolve) => child.once("exit", resolve)),
    sleep(10000).then(() => child.kill("SIGKILL")),
    ]);
  }

const apiPort = await freePort();
const vitePort = await freePort();
const origin = `http://127.0.0.1:${vitePort}`;

const config = `[server]
data_dir = ${JSON.stringify(dataDir)}
public_name = "OVMS Server"

[v2]
listen = ""
tls_listen = ""

[mqtt]
listen = ""
tls_listen = ""

[http]
listen = "127.0.0.1:${apiPort}"
tls_listen = ""
public_url = ${JSON.stringify(origin)}

[mail]
transport = "sink"
from = "OVMS <ovms@example.org>"

[history]
# sqlite so records would be kept if one ever arrived; the demo car publishes
# metrics only (verified in code and live at round w6).
backend = "sqlite"

[democar]
enabled = true
`;

const configPath = path.join(dataDir, "ovms.toml");
await writeFile(configPath, config);

let server = spawn(bin, ["--config", configPath], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
const vite = spawn("npx", ["vite", "--host", "127.0.0.1", "--port", String(vitePort), "--strictPort"],
  {
  cwd: webDir,
  env: { ...process.env, OVMS_API_ORIGIN: `http://127.0.0.1:${apiPort}` },
  stdio: ["ignore", "pipe", "pipe"],
  });

// Capture a child's stdout and stderr; returns a reader for the text so far.
function collect(child)
  {
  let text = "";
  child.stdout?.on("data", (chunk) =>
    {
    text += chunk;
    });
  child.stderr?.on("data", (chunk) =>
    {
    text += chunk;
    });
  return () => text;
  }

let serverLog = collect(server);
const viteLog = collect(vite);
let browser;

try
  {
  await mkdir(screens, { recursive: true });
  await waitFor("server", async () => (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).status === 200);
  await waitFor("vite", async () => (await fetch(origin)).status === 200);

  const initialPassword = readFileSync(path.join(dataDir, "initial-admin-password"), "utf8").trim();
  secrets.push(initialPassword);

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // Count the history-list GETs so the Refresh assertion counts real fetches.
  let historyGets = 0;
  page.on("response", (response) =>
    {
    const url = new URL(response.url());
    if (url.pathname === "/api/v2/vehicles/DEMO/history" && response.request().method() === "GET")
      {
      historyGets += 1;
      }
    });

  // 1. Sign in as the initial admin; the forced password change comes first.
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).fill("admin");
  await page.getByLabel("Password", { exact: true }).fill(initialPassword);
  const [loginResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  report("the initial admin signs in", loginResponse.status() === 200);
  await page.locator("[data-slot=card-title]").filter({ hasText: "Change password" }).waitFor();
  report("the forced password change is routed to the /password page", true);

  const newPassword = randomBytes(12).toString("base64url");
  secrets.push(newPassword);
  await page.getByLabel("Current password", { exact: true }).fill(initialPassword);
  await page.getByLabel("New password", { exact: true }).fill(newPassword);
  await page.getByLabel("Confirm new password", { exact: true }).fill(newPassword);
  const [changeResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().endsWith("/api/v2/me/password") && response.request().method() === "PUT"),
    page.getByRole("button", { name: "Save" }).click(),
    ]);
  report("the forced password change completes", changeResponse.status() === 204);
  await page.getByRole("heading", { name: "Vehicles" }).waitFor();

  // 2. Open the DEMO vehicle directly (vehicles.list shows only the user's
  // own vehicles; the admin reaches DEMO by id).
  await page.goto(`${origin}/vehicles/DEMO`);
  await page.getByRole("heading", { name: "DEMO" }).waitFor();
  const notifyTab = page.getByRole("tab", { name: "Notify" });
  const historyTab = page.getByRole("tab", { name: "History" });
  await notifyTab.waitFor();
  await historyTab.waitFor();
  report("the vehicle page shows the Notify and History tabs", true);

  // 3. The Notify tab: list, create, delete an email registration.
  const pushGet = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles/DEMO/push" && response.request().method() === "GET");
  await notifyTab.click();
  const pushGetResponse = await pushGet;
  const email = `w6-${randomBytes(3).toString("hex")}@example.test`;
  if (pushGetResponse.status() === 501)
    {
    // The server round is pending: the UI must show the refusal inline.
    await page.getByText("This operation is not implemented.").first().waitFor();
    report("the Notify tab shows the server's 501 refusal inline (push server work pending)", true);
    console.log("NOTE vehicle.push.* and vehicle.notify.send answer 501 on the base binary; the full list/create/delete flow runs automatically when the server implements them");
    await page.getByRole("button", { name: "Add email registration" }).click();
    await page.getByLabel("Email address").fill(email);
    const [createResponse] = await Promise.all(
      [
      page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles/DEMO/push" && response.request().method() === "POST"),
      page.getByRole("button", { name: "Add registration" }).click(),
      ]);
    const createInline = await page.getByText("This operation is not implemented.").count();
    report("the add form shows the server's refusal inline too", createResponse.status() === 501 && createInline >= 2);
    }
  else
    {
    report("the Notify tab lists registrations (vehicle.push.list answered 200)", pushGetResponse.status() === 200);
    await page.getByRole("button", { name: "Add email registration" }).click();
    await page.getByLabel("Email address").fill(email);
    const [createResponse] = await Promise.all(
      [
      page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles/DEMO/push" && response.request().method() === "POST"),
      page.getByRole("button", { name: "Add registration" }).click(),
      ]);
    report("vehicle.push.create adds an email registration", createResponse.status() === 201);
    await page.getByText(`mail · ${email}`).waitFor();
    report("the new registration shows in the list", true);
    const row = page.locator("li", { hasText: email });
    await row.getByRole("button", { name: "Delete" }).click();
    await row.getByText("Delete this registration?").waitFor();
    report("the delete control asks for confirmation", true);
    const [deleteResponse] = await Promise.all(
      [
      page.waitForResponse((response) => response.request().method() === "DELETE" && response.url().includes("/api/v2/vehicles/DEMO/push/")),
      row.getByRole("button", { name: "Confirm delete" }).click(),
      ]);
    await page.getByText(`mail · ${email}`).waitFor({ state: "detached" });
    report("vehicle.push.delete removes it after the confirm", deleteResponse.status() === 204);
    }
  await page.screenshot({ path: path.join(screens, "w6-notify.png"), fullPage: true });

  // 4. The History tab: fetch on entry, then a bounded wait for a record.
  const historyGet = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles/DEMO/history" && response.request().method() === "GET");
  await historyTab.click();
  const historyGetResponse = await historyGet;
  report("the History tab fetches vehicle.history.list on entry", historyGetResponse.status() === 200);
  let sawRecord = false;
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline)
    {
    sawRecord = (await page.locator("[data-history-row]").count()) > 0;
    if (sawRecord)
      {
      break;
      }
    await sleep(500);
    }
  if (sawRecord)
    {
    // The raw RFC 3339 timestamps ride in data-history-time; the table is
    // newest first, so the first row is at or after the second.
    const times = await page.locator("[data-history-row] td:first-child").evaluateAll((cells) => cells.map((cell) => cell.getAttribute("data-history-time") ?? ""));
    const newestFirst = times.length < 2 || Date.parse(times[0]) >= Date.parse(times[1]);
    report("the History tab shows demo-car records, newest first", newestFirst);
    }
  else
    {
    await page.getByText("No history records.").waitFor();
    report("the History tab shows the empty state when no records exist", true);
    console.log("NOTE the demo car produced no history record within 20 s; it publishes metrics only (verified in code and live at round w6) — the Refresh control is asserted instead");
    const before = historyGets;
    const refreshGet = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles/DEMO/history" && response.request().method() === "GET");
    await page.getByRole("button", { name: "Refresh" }).click();
    const refreshResponse = await refreshGet;
    report("the History Refresh control refetches (an explicit fetch, not polling)", refreshResponse.status() === 200 && historyGets === before + 1);
    }
  await page.screenshot({ path: path.join(screens, "w6-history.png"), fullPage: true });
  }
catch (error)
  {
  report(scrub(error instanceof Error ? error.message : String(error)), false);
  const tail = (text) => scrub(text).split("\n").slice(-40).join("\n");
  console.log("--- server log ---");
  console.log(tail(serverLog()));
  console.log("--- vite log ---");
  console.log(tail(viteLog()));
  }
finally
  {
  await browser?.close().catch(() => undefined);
  await stop(server);
  vite.kill("SIGTERM");
  await rm(dataDir, { recursive: true, force: true });
  }

if (failed)
  {
  process.exit(1);
  }