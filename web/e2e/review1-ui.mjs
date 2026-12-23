// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Review 1 (UI), round w2f: live browser checks for the two findings that
// need a running server — U2 (a signed-in user who opens a verification link
// must see the verify page, not the app shell, and the token must be posted)
// and U5 (the token must leave the URL once it is read). The vitest suite
// covers the rest of the round. review1.mjs belongs to the earlier shell
// review, so this gate lives in its own file.

import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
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
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w2f-"));
const sinkDir = path.join(dataDir, "mail-sink");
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

// The mail sink writes <millis>-<seq>.eml files; read the link of the newest
// one that is newer than a previously seen set.
function emlNames(dir)
  {
  if (!existsSync(dir))
    {
    return [];
    }
  return readdirSync(dir).filter((name) => name.endsWith(".eml"));
  }

// Parse the <millis>-<seq> stamp out of a sink file name.
function emlStamp(name)
  {
  const parts = name.slice(0, -4).split("-");
  return [Number(parts[0]) || 0, Number(parts[1]) || 0];
  }

// The newest sink .eml not already in the seen set, or null.
function newestEml(dir, before)
  {
  const fresh = emlNames(dir).filter((name) => !before.has(name));
  if (fresh.length === 0)
    {
    return null;
    }
  fresh.sort((a, b) =>
    {
    const [am, as] = emlStamp(a);
    const [bm, bs] = emlStamp(b);
    return am - bm || as - bs;
    });
  return readFileSync(path.join(dir, fresh[fresh.length - 1]), "utf8");
  }

// Poll the sink until a new .eml arrives; return its text.
async function waitForEml(dir, before, ms = 20000)
  {
  const start = Date.now();
  for (;; )
    {
    const text = newestEml(dir, before);
    if (text !== null)
      {
      return text;
      }
    if (Date.now() - start > ms)
      {
      throw new Error("the mail sink wrote no new message");
      }
    await sleep(200);
    }
  }

// The first URL in an email body, split into url, path and token.
function emailLink(text)
  {
  const match = text.match(/https?:\/\/\S+/);
  if (!match)
    {
    throw new Error("no link in the email");
    }
  const url = match[0].replace(/[).,>]+$/, "");
  const parsed = new URL(url);
  return { url, route: parsed.pathname, token: parsed.searchParams.get("token") ?? "" };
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

// The TOML for one server run: the mail sink on and public_url at the vite origin.
function serverConfig()
  {
  return `[server]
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
  }

const config = path.join(dataDir, "ovms-w2f.toml");
await writeFile(config, serverConfig());

const server = spawn(bin, ["--config", config], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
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

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // 1. Register the first account through the UI, verify it through the
  // emailed link and sign in. This is the signed-in browser U2 needs.
  const username = `w2fu${randomBytes(3).toString("hex")}`;
  const email = `${username}@example.test`;
  const password = randomBytes(12).toString("base64url");
  secrets.push(password);
  const beforeFirst = new Set(emlNames(sinkDir));
  await page.goto(`${origin}/register`);
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Email", { exact: true }).fill(email);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByLabel("Confirm password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Create account", exact: true }).click();
  await page.getByText("Check your email").waitFor();
  const firstLink = emailLink(await waitForEml(sinkDir, beforeFirst));
  secrets.push(firstLink.token);
  await page.goto(firstLink.url);
  await page.getByText("Your email is verified.").waitFor();
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("heading", { name: "Vehicles" }).waitFor();

  // 2. Register a second account in a throwaway context. Its verification
  // link is the fresh link the signed-in browser opens.
  const ctx2 = await browser.newContext();
  const page2 = await ctx2.newPage();
  page2.setDefaultTimeout(30000);
  const other = `w2fv${randomBytes(3).toString("hex")}`;
  const beforeSecond = new Set(emlNames(sinkDir));
  await page2.goto(`${origin}/register`);
  await page2.getByLabel("Username", { exact: true }).fill(other);
  await page2.getByLabel("Email", { exact: true }).fill(`${other}@example.test`);
  const otherPassword = randomBytes(12).toString("base64url");
  await page2.getByLabel("Password", { exact: true }).fill(otherPassword);
  await page2.getByLabel("Confirm password", { exact: true }).fill(otherPassword);
  await page2.getByRole("button", { name: "Create account", exact: true }).click();
  await page2.getByText("Check your email").waitFor();
  await ctx2.close();
  const secondLink = emailLink(await waitForEml(sinkDir, beforeSecond));
  secrets.push(secondLink.token);

  // 3. U2 + U5: the signed-in browser opens the fresh verification link.
  // The verify page must win over the app shell and the token must be posted.
  const verifyPosts = [];
  page.on("request", (request) =>
    {
    if (request.method() === "POST" && request.url().includes("/api/v2/auth/verify-email"))
      {
      verifyPosts.push(request.url());
      }
    });
  await page.goto(secondLink.url);
  const seenVerify = await page.getByText("Your email is verified.").waitFor({ timeout: 15000 }).then(() => true).catch(() => false);
  report("U2: a signed-in user opening a verification link sees the verify page", seenVerify);
  report("U2: the token is posted from the signed-in browser", verifyPosts.length === 1);
  const url = await page.evaluate(() => ({ pathname: location.pathname, search: location.search }));
  report("U5: the token leaves the URL once read", url.pathname === "/verify-email" && url.search === "");
  await page.screenshot({ path: path.join(screens, "w2f-verify-signedin.png"), fullPage: true });

  // 4. The same route without a token still belongs to the app shell.
  await page.goto(`${origin}/verify-email`);
  const seenShell = await page.getByRole("heading", { name: "Vehicles" }).waitFor({ timeout: 15000 }).then(() => true).catch(() => false);
  report("a signed-in user without a token stays in the app shell", seenShell);
  await page.screenshot({ path: path.join(screens, "w2f-shell-no-token.png"), fullPage: true });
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