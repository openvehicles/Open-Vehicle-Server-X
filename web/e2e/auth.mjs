// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Round w3: the w1 auth-page checks, updated to the current binary. The
// stage-1 stubs are gone: with the base config (no [mail], no usable
// public_url) the server answers registration with 403 registration_closed
// and the disabled features with 404 feature_disabled, and the pages render
// their closed states from the live capability flags. The flags-on checks
// run against a stubbed discovery document.
import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const webDir = path.resolve(here, "..");
const repo = path.resolve(webDir, "..");
const scratch = process.env.OVMS_SCRATCH ?? path.join(process.env.HOME ?? "", ".hermes", "profiles", "nb", "cache", "scratch");
const bin = process.env.OVMS_BIN ?? path.join(scratch, "stage3-base-ovms-server-x");
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w3-"));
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

const apiPort = await freePort();
const vitePort = await freePort();
const origin = `http://127.0.0.1:${vitePort}`;
const configPath = path.join(dataDir, "ovms-server-x.toml");
await writeFile(configPath, `
[server]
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
public_url = "${origin}"

[limits]
# The e2e is one bursty local client; the default new-connection rate would
# refuse the test's own connections.
per_address_per_second = 1000

[democar]
enabled = false
`);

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

  // The live flags with this config: registration, password reset and email
  // verification are off (no [mail]); passkeys are off too because the
  // public_url host is an IP address, which WebAuthn refuses as an rp_id.
  const discovery = await (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).json();
  report("the live server reports the auth features off",
    discovery.auth.registration === false && discovery.auth.password_reset === false &&
    discovery.auth.email_verification === false && discovery.auth.passkeys === false);

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // 1. /register renders the closed state while the flags are off.
  await page.goto(`${origin}/register`);
  await page.locator("[data-slot=card-title]").filter({ hasText: "Create account" }).waitFor();
  await page.getByText("Registration is not available on this server.").waitFor();
  report("/register shows the closed state while registration is off", true);
  await page.screenshot({ path: path.join(screens, "w1-register.png"), fullPage: true });

  // 2. /reset renders the closed state while the flags are off.
  await page.goto(`${origin}/reset`);
  await page.locator("[data-slot=card-title]").filter({ hasText: "Reset password" }).waitFor();
  await page.getByText("Password reset is not available on this server.").waitFor();
  report("/reset shows the closed state while reset is off", true);
  await page.screenshot({ path: path.join(screens, "w1-reset.png"), fullPage: true });

  // 3. /verify-email renders when navigated to directly (no token: graceful state)
  await page.goto(`${origin}/verify-email`);
  await page.getByText("This page needs the verification link from your email.").waitFor();
  report("/verify-email renders when navigated to directly", true);

  // 4. /verify-email?token=e2e-token posts the token; the server answers
  // 404 feature_disabled and the page shows it gracefully.
  const [verifyResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/verify-email") && response.request().method() === "POST"),
    page.goto(`${origin}/verify-email?token=e2e-token`),
    ]);
  await page.locator(".text-status-error").first().waitFor();
  report("verify-email posts the token and shows the feature_disabled error gracefully",
    verifyResponse.status() === 404);

  // 5. The live sign-in hides every capability link and the passkey option.
  const discoveryPage = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2" && response.request().method() === "GET");
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).waitFor();
  await discoveryPage;
  await sleep(300);
  report("sign-in hides the capability links and the passkey option while the flags are off",
    (await page.getByRole("link", { name: "Create account", exact: true }).count()) === 0 &&
    (await page.getByRole("link", { name: "Forgot password?", exact: true }).count()) === 0 &&
    (await page.getByRole("button", { name: "Use a passkey", exact: true }).count()) === 0);

  // 6. Stub the discovery document to report them on: the links appear and
  // navigate, the register form renders, and its submit reaches the server
  // (which still answers registration_closed).
  const stubDoc =
    {
    api_version: "2",
    server: { name: "OVMS Server", version: "e2e-stub" },
    ws_path: "/api/v2/ws",
    websocket: { path: "/api/v2/ws", subprotocol: "ovms.jsonrpc.v1", limits: {} },
    auth: { registration: true, password_reset: true, email_verification: true, passkeys: false, oidc: [] },
    };
  await page.route("**/api/v2", async (route) =>
    {
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(stubDoc) });
    });
  await page.goto(`${origin}/register`);
  await page.getByLabel("Username", { exact: true }).waitFor();
  // A short password is rejected client-side, before any POST.
  await page.getByLabel("Username", { exact: true }).fill("e2e-user");
  await page.getByLabel("Email", { exact: true }).fill("demo@example.org");
  await page.getByLabel("Password", { exact: true }).fill("short");
  await page.getByLabel("Confirm password", { exact: true }).fill("short");
  const postsBefore = [];
  page.on("request", (request) =>
    {
    if (request.method() === "POST" && request.url().includes("/api/v2/auth/"))
      {
      postsBefore.push(request.url());
      }
    });
  await page.getByRole("button", { name: "Create account", exact: true }).click();
  await page.getByText("The password must be at least 10 characters.").waitFor();
  report("register rejects a short password client-side", postsBefore.length === 0);

  // A valid form reaches the server; the closed registration is shown.
  await page.getByLabel("Password", { exact: true }).fill("correct-horse-battery");
  await page.getByLabel("Confirm password", { exact: true }).fill("correct-horse-battery");
  const [registerResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/register") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create account", exact: true }).click(),
    ]);
  await page.locator(".text-status-error").first().waitFor();
  const registerBody = await registerResponse.text();
  report(`register submit reaches the server and shows its error gracefully (answered ${registerResponse.status()}: ${registerBody.slice(0, 100)})`,
    registerResponse.status() === 403);

  // The links show and navigate.
  await page.goto(`${origin}/sign-in`);
  await page.getByRole("link", { name: "Create account", exact: true }).waitFor();
  await page.getByRole("link", { name: "Forgot password?", exact: true }).waitFor();
  report("sign-in shows the two capability links when the server reports them on", true);
  await page.screenshot({ path: path.join(screens, "w1-signin-links.png"), fullPage: true });
  await page.getByRole("link", { name: "Create account", exact: true }).click();
  await page.locator("[data-slot=card-title]").filter({ hasText: "Create account" }).waitFor();
  report("Create account link navigates to /register", page.url().endsWith("/register"));
  await page.goBack();
  await page.getByRole("link", { name: "Forgot password?", exact: true }).waitFor();
  await page.getByRole("link", { name: "Forgot password?", exact: true }).click();
  await page.locator("[data-slot=card-title]").filter({ hasText: "Reset password" }).waitFor();
  report("Forgot password? link navigates to /reset", page.url().endsWith("/reset"));

  // 7. With passkeys on in the flags, the sign-in page offers the passkey.
  stubDoc.auth.passkeys = true;
  await page.goto(`${origin}/sign-in`);
  await page.getByRole("button", { name: "Use a passkey", exact: true }).waitFor();
  report("sign-in offers the passkey when the flags report it on", true);
  await page.screenshot({ path: path.join(screens, "w3-signin-passkey-stub.png"), fullPage: true });
  }
catch (error)
  {
  report(error instanceof Error ? error.message : String(error), false);
  const tail = (text) => String(text ?? "").split("\n").slice(-40).join("\n");
  console.log("--- server log ---");
  console.log(tail(serverLog()));
  console.log("--- vite log ---");
  console.log(tail(viteLog()));
  }
finally
  {
  await browser?.close().catch(() => undefined);
  server.kill("SIGTERM");
  vite.kill("SIGTERM");
  await rm(dataDir, { recursive: true, force: true });
  }

if (failed)
  {
  process.exit(1);
  }