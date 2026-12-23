// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Stage 3, round w7 (lane W): the admin screens — users, vehicles (incl.
// add vehicle), per-user keys and server info. Sign in as the initial admin
// (forced password change first), create a user, add two vehicles (one for
// the new user — the owner-only reveal refusal is asserted — and one owned
// by the admin, whose generated password is shown once and dismissed),
// disable the user and watch the user's own live session get revoked (the
// contract revokes live: disable closes sessions, the socket closes 4401),
// re-enable, then reload the server config and watch the info panel refetch.
// A second browser context signs in as the new user and asserts the admin
// section is hidden (nav and direct URL). Mirrors notify-history.mjs's
// scaffolding.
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
const dataDir = await mkdtemp(path.join(tmpdir(), "ovms-w7-"));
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

// No demo car: the admin lists stay clean for the assertions.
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

  const versionOut = spawnSync(bin, ["--version"], { encoding: "utf8" });
  const versionMatch = /5\.0\.\d+-\S+/.exec(`${versionOut.stdout ?? ""}${versionOut.stderr ?? ""}`);
  const expectedVersion = versionMatch ? versionMatch[0] : null;

  const executablePath = findChromium();
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(30000);

  // Count the server-info GETs so the post-reload refetch is a real fetch.
  let serverGets = 0;
  page.on("response", (response) =>
    {
    const url = new URL(response.url());
    if (url.pathname === "/api/v2/server" && response.request().method() === "GET")
      {
      serverGets += 1;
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

  // 2. The admin nav link is visible for the admin and opens /admin.
  const adminLink = page.getByRole("link", { name: "Admin" });
  await adminLink.waitFor();
  await adminLink.click();
  await page.getByRole("heading", { name: "Admin" }).waitFor();
  report("the admin opens the Admin section from the sidebar", page.url().endsWith("/admin"));

  // 3. Users: create a user; the row appears.
  const user = `w7user-${randomBytes(3).toString("hex")}`;
  const userEmail = `w7-${randomBytes(3).toString("hex")}@example.test`;
  const userPassword = randomBytes(12).toString("base64url");
  secrets.push(userPassword);
  await page.getByRole("button", { name: "New user" }).click();
  await page.getByLabel("Username", { exact: true }).fill(user);
  await page.getByLabel("Email", { exact: true }).fill(userEmail);
  await page.getByLabel("Password", { exact: true }).fill(userPassword);
  const [userResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/users" && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create user" }).click(),
    ]);
  report("users.create creates the user", userResponse.status() === 201);
  await page.locator(`[data-user-row="${user}"]`).waitFor();
  report("the new user appears in the list", true);
  await page.screenshot({ path: path.join(screens, "w7-admin-users.png"), fullPage: true });

  // 4. Vehicles: add one for the new user (the owner-only reveal refusal is
  // asserted), then one owned by the admin (the generated password is shown
  // once and dismissed).
  await page.getByRole("tab", { name: "Vehicles" }).click();
  const carOne = `W7CAR1-${randomBytes(3).toString("hex")}`;
  await page.getByRole("button", { name: "Add vehicle" }).click();
  await page.getByLabel("Vehicle ID", { exact: true }).fill(carOne);
  await page.getByLabel("Owner", { exact: true }).fill(user);
  const [carOneResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles" && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create vehicle" }).click(),
    ]);
  report("vehicles.create registers the vehicle for the named owner", carOneResponse.status() === 201);
  await page.locator(`[data-vehicle-row="${carOne}"]`).waitFor();
  const carOneRow = page.locator(`[data-vehicle-row="${carOne}"]`);
  report("the vehicle appears with its owner", (await carOneRow.textContent())?.includes(`Owner ${user}`) === true);
  // Reveal is owner-only, so the admin gets the server's own refusal.
  await page.locator("[data-reveal-note]").waitFor();
  report(
    "the owner-only reveal refusal shows inline",
    (await page.locator("[data-reveal-note]").textContent()) === "Only the vehicle's owner can read the vehicle password.");

  const carTwo = `W7CAR2-${randomBytes(3).toString("hex")}`;
  await page.getByRole("button", { name: "Add vehicle" }).click();
  await page.getByLabel("Vehicle ID", { exact: true }).fill(carTwo);
  const [carTwoResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/vehicles" && response.request().method() === "POST"),
    page.getByRole("button", { name: "Create vehicle" }).click(),
    ]);
  report("vehicles.create registers a vehicle owned by the admin", carTwoResponse.status() === 201);
  // The generated password is shown exactly once, behind the gate.
  await page.locator("[data-vehicle-password-value]").waitFor();
  const generated = (await page.locator("[data-vehicle-password-value]").textContent()) ?? "";
  secrets.push(generated);
  report("the generated vehicle password is shown once", generated.length >= 8);
  await page.getByRole("checkbox", { name: /I have copied and saved this password/ }).click();
  await page.getByRole("button", { name: "I saved it" }).click();
  await page.locator("[data-vehicle-password-value]").waitFor({ state: "detached" });
  report("the password is gone after the dismissal", true);
  await page.locator(`[data-vehicle-row="${carTwo}"]`).waitFor();
  report("both vehicles appear in the admin list", (await page.locator("[data-vehicle-row]").count()) >= 2);
  await page.screenshot({ path: path.join(screens, "w7-admin-vehicles.png"), fullPage: true });

  // 5. A second context signs in as the new user: the admin section is
  // hidden (nav and direct URL), and the user's live session is about to be
  // revoked by the disable below.
  const userCtx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const userPage = await userCtx.newPage();
  userPage.setDefaultTimeout(30000);
  await userPage.goto(`${origin}/sign-in`);
  await userPage.getByLabel("Username", { exact: true }).fill(user);
  await userPage.getByLabel("Password", { exact: true }).fill(userPassword);
  const [userLogin] = await Promise.all(
    [
    userPage.waitForResponse((response) => response.url().includes("/api/v2/auth/login") && response.request().method() === "POST"),
    userPage.getByRole("button", { name: "Sign in" }).click(),
    ]);
  report("the new user signs in", userLogin.status() === 200);
  await userPage.getByRole("heading", { name: "Vehicles" }).waitFor();
  report("the user's nav has no Admin link", (await userPage.getByRole("link", { name: "Admin" }).count()) === 0);
  await userPage.goto(`${origin}/admin`);
  await userPage.getByText("Not allowed.").waitFor();
  report("the user's direct /admin URL is not allowed", true);
  await userPage.screenshot({ path: path.join(screens, "w7-admin-denied.png"), fullPage: true });

  // 6. Disable the user; the contract revokes live, so the user's own page
  // must react (the socket closes 4401 and the app lands on sign-in).
  await page.getByRole("tab", { name: "Users" }).click();
  const userRow = page.locator(`[data-user-row="${user}"]`);
  await userRow.getByRole("button", { name: "Disable" }).click();
  await userRow.getByText("Disable this user?").waitFor();
  const [disableResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.request().method() === "PATCH" && response.url().includes(`/api/v2/users/${user}`)),
    userRow.getByRole("button", { name: "Confirm disable" }).click(),
    ]);
  report("user.update disables the user", disableResponse.status() === 200);
  await userRow.getByText("disabled").waitFor();
  report("the row reports the user disabled", true);
  await userPage.getByRole("button", { name: "Sign in" }).waitFor({ timeout: 20000 });
  report("the disabled user's live session is revoked (lands on sign-in)", true);

  // 7. Re-enable (no confirm: enabling restores the account).
  const [enableResponse] = await Promise.all(
    [
    page.waitForResponse((response) => response.request().method() === "PATCH" && response.url().includes(`/api/v2/users/${user}`)),
    userRow.getByRole("button", { name: "Enable" }).click(),
    ]);
  report("user.update re-enables the user", enableResponse.status() === 200);
  await userRow.getByText("disabled").waitFor({ state: "detached" });
  report("the row reports the user enabled again", true);

  // 8. Server: the info panel renders the contract fields, and the reload
  // asks, reports inline and refetches the panel.
  await page.getByRole("tab", { name: "Server" }).click();
  await page.locator("[data-server-info]").waitFor();
  const versionText = (await page.locator('[data-server-field="Version"]').textContent()) ?? "";
  report(
    "the info panel shows the build version",
    expectedVersion === null ? versionText.startsWith("5.0.") : versionText === expectedVersion);
  report("the info panel shows uptime and connection counts", (await page.locator('[data-server-field="Uptime"]').textContent()) !== "" && (await page.locator('[data-server-field="MP connections"]').count()) === 1);
  const getsBefore = serverGets;
  await page.getByRole("button", { name: "Reload configuration" }).click();
  await page.getByText("Reload the server configuration?").waitFor();
  report("the reload asks before posting", serverGets === getsBefore);
  const [reloadResponse] = await Promise.all(
    [
    page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v2/server/reload" && response.request().method() === "POST"),
    page.getByRole("button", { name: "Confirm reload" }).click(),
    ]);
  report("server.reload succeeds", reloadResponse.status() === 200);
  await page.locator("[data-reload-result]").waitFor();
  report("the reload result reports inline", (await page.locator("[data-reload-applied]").textContent())?.startsWith("Applied:") === true);
  await waitFor("the info panel refetches after the reload", async () => serverGets >= getsBefore + 1, 15000);
  report("the info panel refetches after the reload", true);
  await page.screenshot({ path: path.join(screens, "w7-admin-server.png"), fullPage: true });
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