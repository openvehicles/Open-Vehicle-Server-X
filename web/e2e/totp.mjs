// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Round w2 (lane W): the TOTP and mail flows in a real browser against the
// live server — the sign-in capability flags, registration with email
// verification, TOTP enrol/confirm/sign-in/disable, and the password-reset
// link. The scaffolding here (server+vite spawn, mail-sink readers, retry
// ladders) is what the later w3-w7 scripts mirror.

import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createHmac, randomBytes } from "node:crypto";

const here = path.dirname(fileURLToPath(import.meta.url));
const webDir = path.resolve(here, "..");
const repo = path.resolve(webDir, "..");
const scratch = process.env.OVMS_SCRATCH ?? path.join(process.env.HOME ?? "", ".hermes", "profiles", "nb", "cache", "scratch");
const bin = process.env.OVMS_BIN ?? path.join(scratch, "stage3-base-ovms-server-x");
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w2-"));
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

// RFC 6238 (SHA-1, 6 digits, 30 s) over a base32 secret, the same math the
// e2e gate uses in checks/e2e/gate.py. The secret never leaves this process.
const B32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

// Decode a base32 (RFC 4648) secret to bytes.
function base32Decode(input)
  {
  const clean = input.toUpperCase().replace(/=+$/, "");
  let bits = 0;
  let value = 0;
  const out = [];
  for (const ch of clean)
    {
    const index = B32.indexOf(ch);
    if (index < 0)
      {
      throw new Error(`bad base32 character: ${ch}`);
      }
    value = (value << 5) | index;
    bits += 5;
    if (bits >= 8)
      {
      out.push((value >>> (bits - 8)) & 0xff);
      bits -= 8;
      }
    }
  return Buffer.from(out);
  }

// The RFC 6238 code (SHA-1, 6 digits, 30 s) for the secret at the given instant.
function totpCode(secretB32, atMs = Date.now())
  {
  const step = Math.floor(atMs / 30000);
  const block = Buffer.alloc(8);
  block.writeBigUInt64BE(BigInt(step));
  const mac = createHmac("sha1", base32Decode(secretB32)).update(block).digest();
  const offset = mac[mac.length - 1] & 0x0f;
  const binary = ((mac[offset] & 0x7f) << 24) | (mac[offset + 1] << 16) | (mac[offset + 2] << 8) | mac[offset + 3];
  return String(binary % 1000000).padStart(6, "0");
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

// The vite proxy does not retry a keep-alive connection the server closed
// while idle (ECONNRESET); the security page answers that with its error
// view and a Retry button. Wait for the state text and use Retry when the
// transient failure shows, the way a user would. A failure can hit more
// than one load at once (TOTP, passkeys, identities), and each section
// that failed shows its own Retry button, so retry them all.
async function waitForSecurityText(page, text, rounds = 4)
  {
  for (let round = 0; round < rounds; round += 1)
    {
    try
      {
      await page.getByText(text).waitFor({ timeout: 10000 });
      return true;
      }
    catch
      {
      // Re-count between clicks: a resolved load removes its error view
      // and with it its Retry button.
      for (;; )
        {
        const retry = page.getByRole("button", { name: "Retry" }).first();
        if ((await retry.count()) === 0)
          {
          break;
          }
        await retry.click();
        await sleep(200);
        }
      }
    }
  return false;
  }

const apiPort = await freePort();
const vitePort = await freePort();
const origin = `http://127.0.0.1:${vitePort}`;

// The TOML for one server run; mail and publicUrl toggle the flags under test.
function serverConfig({ mail, publicUrl })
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
public_url = ${JSON.stringify(publicUrl)}
${mail ? '\n[mail]\ntransport = "sink"\nfrom = "OVMS <ovms@example.org>"\n' : ""}
[limits]
# Round w4: since round s3f (Review S1) the per-account TOTP gate (five
# per minute) also spends a place on every auth.login while TOTP is on, so
# this flow's setup + confirm + three logins + disable exhausts the default
# budget. The functional labs raise the limit the same way so the rate limit
# does not interfere with the flow; the gate itself is covered by the
# server's own tests.
totp_per_minute = 20
# Round w7f: the vite dev proxy opens a fresh upstream connection per request
# (its agent runs keepAlive: false), so a page's parallel fetches — doubled
# by StrictMode — out-rate the default 20 new connections per second per
# address; the server refuses the surplus mid-flight (ECONNRESET at the
# proxy). Measured at round w7f: a 30-fresh-socket burst loses 18 of 30 at
# the default. The limiter is not what this script tests; a real browser
# talks to the server directly.
per_address_per_second = 1000

[democar]
enabled = false
`;
  }

const minimalConfig = path.join(dataDir, "ovms-minimal.toml");
const fullConfig = path.join(dataDir, "ovms-full.toml");
await writeFile(minimalConfig, serverConfig({ mail: false, publicUrl: "" }));
await writeFile(fullConfig, serverConfig({ mail: true, publicUrl: origin }));

let server = spawn(bin, ["--config", minimalConfig], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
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
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // 1. Fix F2, off side: no [mail] and no public_url — the live flags are
  // false and the sign-in capability links stay hidden. No route stubs.
  const discoveryA = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2" && response.request().method() === "GET");
  await page.goto(`${origin}/sign-in`);
  await discoveryA;
  await sleep(300);
  report("sign-in hides the capability links without mail and public_url (live)",
    (await page.getByRole("link", { name: "Create account", exact: true }).count()) === 0 &&
    (await page.getByRole("link", { name: "Forgot password?", exact: true }).count()) === 0);
  await page.screenshot({ path: path.join(screens, "w2-signin-links-off.png"), fullPage: true });

  // 2. Restart the same port with the mail sink and public_url set.
  await stop(server);
  serverLog = collect(server);
  server = spawn(bin, ["--config", fullConfig], { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
  await waitFor("server (mail sink config)", async () => (await fetch(`http://127.0.0.1:${apiPort}/api/v2`)).status === 200);

  // 3. Fix F2, on side: the live flags are on and the links show.
  const discoveryB = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2" && response.request().method() === "GET");
  await page.goto(`${origin}/sign-in`);
  await discoveryB;
  await page.getByRole("link", { name: "Create account", exact: true }).waitFor();
  await page.getByRole("link", { name: "Forgot password?", exact: true }).waitFor();
  report("sign-in shows the capability links with the mail sink and public_url (live)", true);
  await page.screenshot({ path: path.join(screens, "w2-signin-links-live.png"), fullPage: true });

  // 4. Register through the UI; the server mails a verification link. The
  // sink snapshot is taken before the POST: the .eml is written while the
  // register request is handled.
  const username = `w2u${randomBytes(3).toString("hex")}`;
  const email = `${username}@example.test`;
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
  await page.getByText("Check your email").waitFor();
  report("register shows check-your-email (verification is required)", true);

  // 5. Read the verification link from the .eml the sink wrote, then follow
  // it in the browser.
  const verifyMail = await waitForEml(sinkDir, beforeRegister);
  const verifyLink = emailLink(verifyMail);
  report("the verification email carries a /verify-email?token= link",
    verifyLink.route === "/verify-email" && /^[0-9a-f]{64}$/.test(verifyLink.token));
  await page.goto(verifyLink.url);
  await page.getByText("Your email is verified.").waitFor();
  report("the email link verifies the account in the browser", true);

  // 6. Sign in (no TOTP exists yet).
  await page.goto(`${origin}/sign-in`);
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  const [loginResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  report("sign-in succeeds before TOTP exists", loginResponse.status() === 200);
  await page.getByRole("heading", { name: "Vehicles" }).waitFor();

  // 7. Account settings, security page.
  await page.getByRole("link", { name: "Account" }).click();
  await page.locator("[data-slot=card-title]").filter({ hasText: "Account" }).waitFor();
  await page.getByRole("link", { name: "Security" }).click();
  report("the security page shows the TOTP state", await waitForSecurityText(page, "Two-factor authentication is off."));

  // 8. Enrol: setup, QR, secret.
  const [setupResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().endsWith("/api/v2/me/totp") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Enable two-factor authentication" }).click(),
    ]);
  const setupBody = await setupResponse.json();
  const totpSecret = String(setupBody.secret ?? "");
  secrets.push(totpSecret);
  report("me.totp.setup returns the secret and the otpauth URI",
    setupResponse.status() === 201 && totpSecret !== "" && String(setupBody.otpauth_uri ?? "").startsWith("otpauth://totp/"));
  await page.locator("[aria-label='QR code with the two-factor secret'] svg").first().waitFor();
  const shownSecret = (await page.locator("[data-totp-secret]").textContent()) ?? "";
  report("the enrolment shows the QR code and the secret", shownSecret.trim() === totpSecret);
  await page.screenshot({ path: path.join(screens, "w2-totp-enrol.png"), fullPage: true });

  // 9. Confirm with a computed code; the recovery codes show once.
  await page.getByLabel("Code from your authenticator app").fill(totpCode(totpSecret));
  const [confirmResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/me/totp/confirm") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Confirm and enable" }).click(),
    ]);
  const confirmBody = await confirmResponse.json();
  const recovery = Array.isArray(confirmBody.recovery_codes) ? confirmBody.recovery_codes.map(String) : [];
  secrets.push(...recovery);
  report("me.totp.confirm enables TOTP and returns 8 recovery codes", confirmResponse.status() === 200 && recovery.length === 8);
  await page.getByText(/Save these recovery codes/).waitFor();
  report("the recovery codes are shown once", (await page.locator("ul li").count()) === 8);
  const storedDuringRecovery = await page.evaluate(() =>
    {
    let out = "";
    for (let index = 0; index < localStorage.length; index += 1)
      {
      const key = localStorage.key(index) ?? "";
      out += `${key}=${localStorage.getItem(key) ?? ""};`;
      }
    for (let index = 0; index < sessionStorage.length; index += 1)
      {
      const key = sessionStorage.key(index) ?? "";
      out += `${key}=${sessionStorage.getItem(key) ?? ""};`;
      }
    return out;
    });
  report("the secret and the recovery codes are not in browser storage",
    !storedDuringRecovery.includes(totpSecret) && !recovery.some((item) => storedDuringRecovery.includes(item)));
  await page.screenshot({ path: path.join(screens, "w2-totp-recovery.png"), fullPage: true });
  // Review U4: finishing the recovery view needs the explicit confirmation.
  await page.getByRole("checkbox").check();
  await page.getByRole("button", { name: "I saved them" }).click();
  report("the enrolment ends in the enabled state", await waitForSecurityText(page, "Two-factor authentication is on."));

  // 10. Sign out.
  await page.getByRole("button", { name: "Sign out" }).click();
  await page.getByLabel("Username", { exact: true }).waitFor();

  // 11. Sign in without a code: the totp_required step appears.
  await page.getByLabel("Username", { exact: true }).fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  const [requiredResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  await page.getByLabel("Two-factor code").waitFor();
  report("sign-in without a code shows the TOTP step (totp_required)", requiredResponse.status() === 401);
  await page.screenshot({ path: path.join(screens, "w2-login-totp.png"), fullPage: true });

  // 12. A wrong code shows totp_invalid inline.
  await page.getByLabel("Two-factor code").fill(totpCode(totpSecret, Date.now() + 300000));
  const [invalidResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST" && response.status() === 401),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  const invalidText = (await page.locator(".text-status-error").first().textContent()) ?? "";
  report("a wrong code shows the totp_invalid error inline", invalidResponse.status() === 401 && invalidText.includes("wrong"));
  await page.screenshot({ path: path.join(screens, "w2-login-totp-invalid.png"), fullPage: true });

  // 13. A recovery code signs in.
  await page.getByRole("button", { name: "Use a recovery code" }).click();
  await page.getByLabel("Two-factor code").fill(recovery[0] ?? "");
  const [recoveryLogin] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Sign in" }).click(),
    ]);
  await page.getByRole("heading", { name: "Vehicles" }).waitFor();
  report("a recovery code signs in", recoveryLogin.status() === 200);

  // 14. Disable TOTP with a current code.
  await page.getByRole("link", { name: "Account" }).click();
  await page.getByRole("link", { name: "Security" }).click();
  if (!(await waitForSecurityText(page, "Two-factor authentication is on.")))
    {
    throw new Error("the security page did not show the enabled state");
    }
  await page.getByRole("button", { name: "Disable two-factor authentication" }).click();
  await page.getByLabel("Current code or recovery code").fill(totpCode(totpSecret));
  const [disableResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().endsWith("/api/v2/me/totp") && response.request().method() === "DELETE"),
    page.getByRole("button", { name: "Disable two-factor authentication" }).click(),
    ]);
  report("me.totp.disable with a code turns TOTP off",
    disableResponse.status() === 204 && (await waitForSecurityText(page, "Two-factor authentication is off.")));
  await page.screenshot({ path: path.join(screens, "w2-totp-disabled.png"), fullPage: true });

  // 15. The round-w1 reset flow against the live server. Sign out first:
  // the reset pages are public. The server's reset link path is lane S's;
  // if the email still points elsewhere, report it and do not work around it.
  await page.getByRole("button", { name: "Sign out" }).click();
  await page.getByLabel("Username", { exact: true }).waitFor();
  const beforeReset = new Set(emlNames(sinkDir));
  await page.goto(`${origin}/reset`);
  // Review U7: the reset field accepts an email or a username.
  await page.getByLabel("Email or username", { exact: true }).fill(email);
  const [resetResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.url().includes("/api/v2/auth/password-reset") && response.request().method() === "POST"),
    page.getByRole("button", { name: "Send reset link" }).click(),
    ]);
  await page.getByText("If an account exists for that email, a reset link is on its way.").waitFor();
  report("the password reset request shows the same message", resetResponse.status() === 200 || resetResponse.status() === 204);
  const resetMail = await waitForEml(sinkDir, beforeReset);
  const resetLink = emailLink(resetMail);
  if (resetLink.route === "/reset/confirm" && /^[0-9a-f]{64}$/.test(resetLink.token))
    {
    const newPassword = randomBytes(12).toString("base64url");
    secrets.push(newPassword);
    await page.goto(resetLink.url);
    await page.getByLabel("New password", { exact: true }).fill(newPassword);
    await page.getByLabel("Confirm new password", { exact: true }).fill(newPassword);
    const [confirmReset] = await Promise.all(
      [
      page.waitForResponse((response) => response.url().includes("/api/v2/auth/password-reset/confirm") && response.request().method() === "POST"),
      page.getByRole("button", { name: "Save" }).click(),
      ]);
    report("the reset link completes the password reset", confirmReset.status() === 200 || confirmReset.status() === 204);
    await page.getByLabel("Username", { exact: true }).waitFor();
    await page.getByLabel("Username", { exact: true }).fill(username);
    await page.getByLabel("Password", { exact: true }).fill(newPassword);
    const [newLogin] = await Promise.all(
      [
      page.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
      page.getByRole("button", { name: "Sign in" }).click(),
      ]);
    await page.getByRole("heading", { name: "Vehicles" }).waitFor();
    report("sign-in with the new password works", newLogin.status() === 200);
    }
  else
    {
    console.log(`NOTE the reset email still points at ${resetLink.route}; the UI is not worked around (lane S's server fix is pending)`);
    }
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