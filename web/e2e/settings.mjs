// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Round w5 (lane W): account settings against the live base binary.
// Sign in -> create an API key (secret shown once) -> masked list -> delete;
// email-change happy path against the mail sink (optimistic UI state, and
// me.get still shows the old address); the oidc_error landing, signed in and
// signed out. Mirrors totp.mjs's scaffolding.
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
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w5-"));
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

// The mail sink writes <millis>-<seq>.eml files (as in totp.mjs).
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
  for (;;)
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

// The vite proxy can answer a keep-alive connection the server closed while
// idle (ECONNRESET); sections that fail show their own Retry button (see
// totp.mjs). Retry whatever failed instead of failing the run.
async function retryVisibleErrors(page, rounds = 4)
  {
  for (let round = 0; round < rounds; round += 1)
    {
    const retries = page.getByRole("button", { name: "Retry" });
    if ((await retries.count()) === 0)
      {
      return;
      }
    for (let index = 0; index < await retries.count(); index += 1)
      {
      await retries.nth(index).click();
      await sleep(300);
      }
    await sleep(500);
    }
  }

const apiPort = await freePort();
const vitePort = await freePort();
const origin = `http://127.0.0.1:${vitePort}`;

const serverConfig = `[server]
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

const serverFile = path.join(dataDir, "ovms-settings.toml");
await writeFile(serverFile, serverConfig);

let server = spawn(bin, ["--config", serverFile], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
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

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // 1. Register through the UI; verify through the sink's link; sign in.
  const username = `w5u${randomBytes(3).toString("hex")}`;
  const email = `${username}@example.test`;
  const newPassword = `${username}-new@example.test`;
  const password = randomBytes(12).toString("base64url");
  secrets.push(password);
  const beforeRegister = new Set(emlNames(sinkDir));
  await page.goto(`${origin}/register`);
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Email", { exact: true }).fill(email);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByLabel("Confirm password", { exact: true }).fill(password);
  const [registerResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/register") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create account", exact: true }).click(),
    ]);
  report("register succeeds against the live server", registerResponse.status() === 201);
  const verifyMail = await waitForEml(sinkDir, beforeRegister);
  const verifyLink = emailLink(verifyMail);
  await page.goto(verifyLink.url);
  await page.getByText("Your email is verified.").waitFor();
  report("the verification email verifies the account", verifyLink.route === "/verify-email");
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  const [loginResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  report("sign-in succeeds", loginResponse.status() === 200);
  await page.getByRole("heading", { name: "Vehicles" }).waitFor();

  // 2. Account -> Security -> API keys: create, shown once, masked list.
  await page.getByRole("link", { name: "Account" }).click();
  await page.locator("[data-slot=card-title]").filter({ hasText: "Account" }).first().waitFor();
  await page.getByRole("link", { name: "Security" }).click();
  await page.getByText("API keys", { exact: true }).waitFor();
  await retryVisibleErrors(page);
  await page.getByRole("button", { name: "New key" }).click();
  await page.getByLabel("Label", { exact: true }).fill("w5-e2e key");
  await page.locator("[aria-labelledby='api-key-perm-label-read']").click();
  const keyName = "w5-e2e key";
  const [createResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().endsWith("/api/v2/me/keys") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create key" }).click(),
    ]);
  const createdBody = await createResponse.json();
  const keyValue = String(createdBody.key ?? "");
  secrets.push(keyValue);
  report("me.keys.create answers 201 with the whole value in key",
    createResponse.status() === 201 && /^ovk_.+_.+/.test(keyValue));
  const shownOnce = await page.locator("[data-api-key-value]").textContent();
  report("the secret is shown exactly once, with a copy affordance",
    shownOnce?.trim() === keyValue && (await page.getByRole("button", { name: "Copy key" }).count()) === 1);
  await page.screenshot({ path: path.join(screens, "w5-keys-created.png"), fullPage: true });
  report("finishing the one-time view needs the saved confirmation",
    (await page.getByRole("button", { name: "I saved it" }).isDisabled()) === true);
  await page.locator("[aria-labelledby='api-key-saved-label']").click();
  await page.getByRole("button", { name: "I saved it" }).click();
  await page.locator(`[data-api-key-name]:has-text("${keyName}")`).waitFor();
  const bodyAfterSave = await page.textContent("body");
  report("the refreshed list shows the key without the secret",
    !bodyAfterSave?.includes(keyValue));
  await page.screenshot({ path: path.join(screens, "w5-keys-list.png"), fullPage: true });

  // 3. Delete with the app's confirm pattern.
  const row = page.locator("li", { has: page.locator(`[data-api-key-name]:has-text("${keyName}")`) });
  await row.getByRole("button", { name: "Delete" }).click();
  await page.getByText("Delete this key?").waitFor();
  await row.getByRole("button", { name: "Cancel" }).click();
  report("cancel leaves the key alone", (await row.count()) === 1);
  await row.getByRole("button", { name: "Delete" }).click();
  const [deleteResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.request().method() === "DELETE" && response.url().includes("/api/v2/me/keys/")),
    row.getByRole("button", { name: "Confirm delete" }).click(),
    ]);
  await page.getByText("No API keys yet.").waitFor();
  report("me.keys.delete revokes after confirmation", deleteResponse.status() === 204);

  // 4. Email change: wrong password first, then the happy path.
  await page.getByRole("link", { name: "Account" }).click();
  const emailSection = page.locator("[data-section='email']");
  await emailSection.locator("text=Current address:").waitFor();
  await page.screenshot({ path: path.join(screens, "w5-account.png"), fullPage: true });
  await emailSection.getByLabel("New email address").fill(newPassword);
  await emailSection.getByLabel("Current password").fill("definitely-not-the-password");
  const [wrongResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/me" && response.request().method() === "PATCH"),
    emailSection.getByRole("button", { name: "Change email address" }).click(),
    ]);
  const wrongError = await emailSection.locator(".text-status-error").textContent();
  report("a wrong current password answers 401 and stays inline",
    wrongResponse.status() === 401 && wrongError.includes("wrong"));
  const beforePatch = new Set(emlNames(sinkDir));
  await emailSection.getByLabel("Current password").fill(password);
  const [patchResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/me" && response.request().method() === "PATCH"),
    emailSection.getByRole("button", { name: "Change email address" }).click(),
    ]);
  report("me.update accepts the merge patch with the current password", patchResponse.status() === 200);
  await emailSection.getByText("Check your new address to confirm.").waitFor();
  report("the optimistic confirm-your-new-address state shows the new address",
    (await emailSection.textContent())?.includes(newPassword) ?? false);
  await page.screenshot({ path: path.join(screens, "w5-email-pending.png"), fullPage: true });
  const changeMail = await waitForEml(sinkDir, beforePatch);
  report("the confirmation email lands in the sink", changeMail.includes(newPassword));
  const meAfter = await page.evaluate(async () =>
    {
    const response = await fetch("/api/v2/me", { credentials: "same-origin" });
    return await response.json();
    });
  report("me.get still shows the old address while the change is pending", meAfter.email === email);
  await page.reload();
  await page.locator("[data-section='email']").getByText(`Current address:`).waitFor();
  const detailsEmail = await page.locator("[data-account-email]").textContent();
  report("after a reload the account page still shows the current address",
    (detailsEmail ?? "").startsWith(email));

  // 5. The oidc_error landing while signed in: friendly banner, stripped URL.
  await page.goto(`${origin}/?oidc_error=oidc_failed`);
  const notice = page.getByRole("alert");
  await notice.waitFor();
  report("the signed-in shell shows the mapped OIDC message",
    (await notice.textContent())?.includes("The OIDC sign-in failed.") ?? false);
  const searchAfter = await page.evaluate(() => location.search);
  report("the oidc_error parameter is stripped from the URL", searchAfter === "");
  await page.screenshot({ path: path.join(screens, "w5-oidc-error-signedin.png"), fullPage: true });

  // 6. Signed out: the same landing on the sign-in page, another code.
  await page.getByRole("button", { name: "Sign out" }).click();
  await page.getByLabel("Username", { exact: true }).waitFor();
  await page.goto(`${origin}/sign-in?oidc_error=email_not_verified`);
  await page.getByText(/not verified/).waitFor();
  report("the sign-in page maps email_not_verified to its own message", true);
  const searchOut = await page.evaluate(() => location.search);
  report("the parameter is stripped there too", searchOut === "");
  await page.screenshot({ path: path.join(screens, "w5-oidc-error.png"), fullPage: true });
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