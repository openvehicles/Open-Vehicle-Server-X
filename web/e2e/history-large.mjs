// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Stage 3, round w7f (lane W): the History tab over a large seeded history.
// Review 3, U1: the contract lists records oldest-first with a keyset cursor
// and no reverse direction, so a history over the page cap must not show its
// oldest records under a "newest first" heading. This script seeds 26,000
// records (over the 25,000 cap) directly into the sqlite history store while
// the server is stopped, restarts it, and drives the tab in the browser:
// the window walk must ask the contract's `from` parameter, the newest
// seeded record must lead the table, the count line and the notice must say
// what the view holds, and the client-side paging must move.
//
// Seed shape (deterministic for the tab's density estimate):
// - 2,000 "old" records ~100 days back (one per ~1.8 s over an hour);
// - 24,000 "recent" records over the last 2 days (one per 7.2 s).
// The summary's spread therefore puts the estimate of the newest 25,000
// records' start ~96 days back: the old cluster is excluded, the recent
// cluster (24,000 records, 24 pages) is the whole window.
import { createRequire } from "node:module";
import { spawn, spawnSync } from "node:child_process";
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
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w7f-"));
const screens = process.env.OVMS_SCREENS ?? path.join(process.env.HOME ?? "", "Documents", "Hermes-OVMS", "plan", "stage-3", "screens");
process.env.PLAYWRIGHT_BROWSERS_PATH = process.env.PLAYWRIGHT_BROWSERS_PATH ?? path.join(scratch, "ms-playwright");

const require = createRequire(import.meta.url);
const { chromium } = require(path.join(scratch, "node_modules", "playwright"));

const OLD_COUNT = 2000;
const RECENT_COUNT = 24000;
const TOTAL = OLD_COUNT + RECENT_COUNT;
const NEWEST_MARKER = "THE-NEWEST-ONE";
const OLDEST_MARKER = "THE-OLDEST-ONE";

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
async function waitFor(label, probe, ms = 60000)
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
# sqlite: the seeded rows live in <data_dir>/history.db (SPEC section 14).
backend = "sqlite"

[democar]
enabled = true

[limits]
# The vite dev proxy opens a fresh upstream connection per request (its
# agent runs keepAlive: false), so the 24+-page window walk out-rates the
# default 20 new connections per second per address. The walk is what this
# script tests, not the limiter; a real browser talks to the server directly.
per_address_per_second = 1000
`;

const configPath = path.join(dataDir, "ovms.toml");
await writeFile(configPath, config);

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

// The seed SQL: one record_type, sequential record numbers, UTC epoch
// milliseconds, expiry 30 days out so nothing is swept between seeding and
// the browser run. vehicle_key is the canonical (lowercased) vehicle id.
function seedSql(seedNow)
  {
  const expires = seedNow + 30 * 86400 * 1000;
  const lines = ["PRAGMA busy_timeout = 5000;", "BEGIN;"];
  const push = (recordNumber, timestamp, data) =>
    {
    lines.push(`INSERT INTO history_records (vehicle_id, vehicle_key, record_type, record_number, timestamp, lifetime, expires_at, data) VALUES ('DEMO', 'demo', 'v2.H', ${recordNumber}, ${timestamp}, 31536000, ${expires}, '${data}');`);
    };
  const oldBase = seedNow - 100 * 86400 * 1000;
  for (let index = 0; index < OLD_COUNT; index += 1)
    {
    push(index + 1, oldBase + index * 1800, index === 0 ? OLDEST_MARKER : `w7f-old-${index}`);
    }
  const recentBase = seedNow - RECENT_COUNT * 7200;
  for (let index = 0; index < RECENT_COUNT; index += 1)
    {
    push(OLD_COUNT + index + 1, recentBase + index * 7200, index === RECENT_COUNT - 1 ? NEWEST_MARKER : `w7f-rec-${index}`);
    }
  lines.push("COMMIT;");
  return lines.join("\n");
  }

let server = spawn(bin, ["--config", configPath], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
let serverLog = collect(server);
let viteLog = "";
let vite;
let browser;
let page;

try
  {
  await mkdir(screens, { recursive: true });

  // 1. First run: the server creates the schema (migrations) and the key
  // files. Stop it, seed the history store with sqlite3, restart.
  await waitFor("server", async () => (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).status === 200);
  await stop(server);

  const sqlite = spawnSync("sqlite3", ["--version"], { encoding: "utf8" });
  if (sqlite.status !== 0)
    {
    throw new Error("the sqlite3 CLI is not available; the large-history seed cannot run");
    }
  const historyDb = path.join(dataDir, "history.db");
  if (!existsSync(historyDb))
    {
    throw new Error(`history.db was not created under the data dir (${historyDb})`);
    }
  const seed = seedSql(Date.now());
  const seedResult = spawnSync("sqlite3", [historyDb], { input: seed, encoding: "utf8" });
  if (seedResult.status !== 0)
    {
    throw new Error(`seeding history.db failed: ${scrub(seedResult.stderr ?? "").slice(0, 400)}`);
    }
  const countCheck = spawnSync("sqlite3", [historyDb, "SELECT COUNT(*) FROM history_records;"], { encoding: "utf8" });
  report(`the seed writes ${TOTAL} records into the history store`, countCheck.stdout.trim() === String(TOTAL));

  server = spawn(bin, ["--config", configPath], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
  serverLog = collect(server);
  await waitFor("server (after seed)", async () => (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).status === 200);

  vite = spawn("npx", ["vite", "--host", "127.0.0.1", "--port", String(vitePort), "--strictPort"],
    {
    cwd: webDir,
    env: { ...process.env, OVMS_API_ORIGIN: `http://127.0.0.1:${apiPort}` },
    stdio: ["ignore", "pipe", "pipe"],
    });
  viteLog = collect(vite);
  await waitFor("vite", async () => (await fetch(origin)).status === 200);

  const initialPassword = readFileSync(path.join(dataDir, "initial-admin-password"), "utf8").trim();
  secrets.push(initialPassword);

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  page = await ctx.newPage();
  page.setDefaultTimeout(60000);

  // Every history-list GET the tab makes, for the `from` assertion.
  const historyGets = [];
  page.on("request", (request) =>
    {
    if (request.method() !== "GET")
      {
      return;
      }
    const url = new URL(request.url());
    if (url.pathname === "/api/v2/vehicles/DEMO/history")
      {
      historyGets.push(url.search);
      }
    });

  // 2. Sign in as the initial admin; the forced password change comes first.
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

  // 3. Open the DEMO vehicle and the History tab.
  await page.goto(`${origin}/vehicles/DEMO`);
  await page.getByRole("heading", { name: "DEMO" }).waitFor();
  const historyTab = page.getByRole("tab", { name: "History" });
  await historyTab.waitFor();
  await historyTab.click();

  // 4. The newest seeded record leads the table; the notice says what the
  // view holds.
  await page.getByText(NEWEST_MARKER).waitFor();
  const firstRowData = await page.locator("[data-history-row]").first().locator("[data-history-data]").textContent();
  report("the newest seeded record leads the table (U1)", firstRowData?.trim() === NEWEST_MARKER);
  await page.getByText(`Showing the newest ${RECENT_COUNT} of ${TOTAL} records.`).waitFor();
  report("the notice states the newest window honestly", true);
  await page.getByText(`${RECENT_COUNT} records`).waitFor();
  report("the count line matches the loaded window", true);
  // Checked after the walk settles: a fallback walk (no usable anchor) would
  // leave GETs without `from`, and this assertion would fail.
  report(`the window walk anchors every list GET with the from parameter (${historyGets.length} pages)`,
    historyGets.length > 0 && historyGets.every((search) => new URLSearchParams(search).has("from")));

  // 5. Client-side paging: 24,000 rows over 100-row pages.
  await page.getByText("Page 1 of 240").waitFor();
  report("the table pages client-side (100 rows per page)", true);
  const beforePaging = historyGets.length;
  await page.getByRole("button", { name: "Next" }).click();
  await page.getByText("Page 2 of 240").waitFor();
  const secondPageFirst = await page.locator("[data-history-row]").first().locator("[data-history-data]").textContent();
  report("Next moves the DOM page without refetching", secondPageFirst?.trim() !== NEWEST_MARKER && historyGets.length === beforePaging);

  await page.screenshot({ path: path.join(screens, "w7f-history-large.png"), fullPage: true });
  }
catch (error)
  {
  report(scrub(error instanceof Error ? error.message : String(error)), false);
  if (page)
    {
    try
      {
      const bodyText = scrub(await page.locator("body").innerText());
      console.log("--- page state ---");
      console.log(bodyText.split("\n").slice(0, 40).join("\n"));
      }
    catch
      {
      }
    }
  const tail = (text) => scrub(text).split("\n").slice(-40).join("\n");
  console.log("--- server log ---");
  console.log(tail(serverLog()));
  if (vite)
    {
    console.log("--- vite log ---");
    console.log(tail(viteLog()));
    }
  }
finally
  {
  await browser?.close().catch(() => undefined);
  await stop(server);
  vite?.kill("SIGTERM");
  await rm(dataDir, { recursive: true, force: true });
  }

if (failed)
  {
  process.exit(1);
  }