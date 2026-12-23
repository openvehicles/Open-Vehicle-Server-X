// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Round w4: OIDC sign-in buttons and the graceful states. The base binary
// has no real provider and the sample config cannot name one without the
// mock-issuer binary (a lane S crate), so the browser assertions stay on
// the UI states: no buttons when the flags report no providers, the sign-in
// page never breaks, and the oidc_error query state renders a friendly
// error. The server-side mock-issuer flow is checks/e2e/oidc_gate.py (lane S).

import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const webDir = path.resolve(here, "..");
const repo = path.resolve(webDir, "..");
const scratch = process.env.OVMS_SCRATCH ?? path.join(process.env.HOME ?? "", ".hermes", "profiles", "nb", "cache", "scratch");
const bin = process.env.OVMS_BIN ?? path.join(scratch, "stage3-base-ovms-server-x");
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w4-"));
const screens = process.env.OVMS_SCREENS ?? path.join(process.env.HOME ?? "", "Documents", "Hermes-OVMS", "plan", "stage-3", "screens");
process.env.PLAYWRIGHT_BROWSERS_PATH = process.env.PLAYWRIGHT_BROWSERS_PATH ?? path.join(scratch, "ms-playwright");

const require = createRequire(import.meta.url);
const { chromium } = require(path.join(scratch, "node_modules", "playwright"));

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

// No [[auth.oidc]] section: the server reports no providers, which is the
// graceful state the UI must render.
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

[democar]
enabled = false
`;

const configPath = path.join(dataDir, "ovms-w4.toml");
await writeFile(configPath, config);

const server = spawn(bin, ["--config", configPath], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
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

const serverLog = collect(server);
const viteLog = collect(vite);
let browser;

try
  {
  await mkdir(screens, { recursive: true });
  await waitFor("server", async () => (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).status === 200);
  await waitFor("vite", async () => (await fetch(origin)).status === 200);

  // 1. The capability flags carry the provider list; with no [[auth.oidc]]
  //    section it is an empty array (OIDC off), never a missing field.
  const discovery = await (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).json();
  const providers = discovery?.auth?.oidc;
  report("the live server reports the OIDC provider list (empty when off)", Array.isArray(providers) && providers.length === 0);

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));

  // 2. The graceful state: no providers means no OIDC buttons, and the
  //    sign-in page itself never breaks.
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).waitFor();
  const buttons = await page.getByRole("link", { name: /Continue with/ }).count();
  report("no OIDC buttons when the server reports no providers", buttons === 0);
  report("the sign-in page is intact (password form, no page errors)",
    (await page.getByRole("button", { name: "Sign in", exact: true }).count()) === 1 && pageErrors.length === 0);
  await page.screenshot({ path: path.join(screens, "w4-signin-no-providers.png"), fullPage: true });

  // 3. The oidc_error query state: a friendly error on the sign-in page,
  //    with the password form still usable.
  await page.goto(`${origin}/sign-in?oidc_error=1`);
  await page.getByText("The OIDC sign-in failed. Please try again, or sign in with your password.").waitFor();
  report("the oidc_error query shows the friendly sign-in error", true);
  report("the password form stays usable with the OIDC error showing",
    (await page.getByLabel("Username", { exact: true }).count()) === 1
    && (await page.getByRole("button", { name: "Sign in", exact: true }).count()) === 1);
  await page.screenshot({ path: path.join(screens, "w4-oidc-error.png"), fullPage: true });

  // 4. The public route / renders the same sign-in page when signed out,
  //    so the error state works there too.
  await page.goto(`${origin}/?oidc_error=1`);
  await page.getByText("The OIDC sign-in failed. Please try again, or sign in with your password.").waitFor();
  report("the oidc_error query shows on the / route as well", true);
  report("the sign-in page never broke across all navigations", pageErrors.length === 0);
  }
catch (error)
  {
  report(error instanceof Error ? error.message : String(error), false);
  const tail = (text) => text.split("\n").slice(-40).join("\n");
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
