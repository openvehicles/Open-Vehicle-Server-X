// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// SPEC §15 "Connect a module". The two ways in, side by side: MP for the
// OVMS v2 modules and apps, MQTT for everything that speaks MQTT 3.1.1.
// The host and ports come from `api.get` `connect`; the module password is
// revealed on demand with `vehicle.password.reveal`; an MQTT key is created
// with `me.keys.create`, which needs a recent re-authentication, so the
// create goes through `useReauth`.

import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import { Cable, PlugZap, Unplug } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { CopyButton } from "@/components/copy-button";
import { FactTable } from "@/components/fact-table";
import { CardGrid } from "@/components/card-grid";
import { EmptyState } from "@/components/empty-state";
import { SectionCard } from "@/components/section-card";
import { useReauth } from "@/components/reauth";
import { errorDetail, rest } from "../rpc";
import { revealVehiclePassword } from "./vehicle-password";
import { readConnect, type ConnectView } from "./uplink";
import { appUrl } from "../lib/base";

// One fact and its copy button, for the FactTable value column. The copy
// icon sits at the right end of the row, so the value itself stays plain.
function CopyValue({ value, mono }: { value: string; mono?: boolean })
  {
  return <span className={mono ? "font-mono text-sm" : undefined}>{value}</span>;
  }

// The full connect-a-module page: both cards, the password reveal and the
// MQTT key flow.
export function ConnectModule({ username, vehicleId }: { username: string; vehicleId: string })
  {
  const fallbackHost = typeof window === "undefined" ? "" : window.location.hostname;
  const [connect, setConnect] = useState<ConnectView | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [shown, setShown] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [keyOpen, setKeyOpen] = useState(false);
  const [keyName, setKeyName] = useState(`MQTT ${vehicleId}`);
  const [withRead, setWithRead] = useState(false);
  const [created, setCreated] = useState<string | null>(null);
  const [savedConfirmed, setSavedConfirmed] = useState(false);
  const [keyError, setKeyError] = useState<string | null>(null);
  const { reauth, modal } = useReauth();

  // The discovery answer is read once; without it the cards fall back to
  // the browser host and no ports.
  useEffect(() =>
    {
    let gone = false;
    rest("GET", "/api/v2").then((body) =>
      {
      if (!gone)
        {
        setConnect(readConnect(body));
        setLoaded(true);
        }
      }).catch(() =>
      {
      if (!gone)
        {
        setLoaded(true);
        }
      });
    return () =>
      {
      gone = true;
      };
    }, []);

  // Show the module password, or hide it if it is already on screen.
  async function reveal()
    {
    if (shown !== null)
      {
      setShown(null);
      return;
      }
    setBusy(true);
    try
      {
      setShown(await revealVehiclePassword(vehicleId));
      }
    catch
      {
      // The card stays without the password; the module password card on
      // the Settings tab reports the failure in full.
      }
    finally
      {
      setBusy(false);
      }
    }

  // Create the MQTT key through the re-auth gate and show its secret once.
  async function createKey(event: FormEvent)
    {
    event.preventDefault();
    const name = keyName.trim();
    if (name === "")
      {
      setKeyError("Enter a name for the key.");
      return;
      }
    const permissions = withRead ? ["mqtt", "read"] : ["mqtt"];
    setBusy(true);
    setKeyError(null);
    try
      {
      const row = await reauth(() => rest("POST", "/api/v2/me/keys", { name, permissions }));
      const key = row && typeof row === "object" && !Array.isArray(row) && typeof (row as Record<string, unknown>).key === "string"
        ? String((row as Record<string, unknown>).key)
        : null;
      if (key === null)
        {
        setKeyError("The server did not return the key.");
        return;
        }
      setCreated(key);
      setSavedConfirmed(false);
      }
    catch (caught)
      {
      setKeyError(errorDetail(caught, "The key was not created."));
      }
    finally
      {
      setBusy(false);
      }
    }

  // Close the key panel after the saved confirmation, ready for the next key.
  function finishSaving()
    {
    setCreated(null);
    setSavedConfirmed(false);
    setKeyOpen(false);
    setWithRead(false);
    }

  const host = connect && connect.host !== "" ? connect.host : fallbackHost;
  const mp = connect?.mp ?? { port: 0, tls: 0 };
  const mqtt = connect?.mqtt ?? { port: 0, tls: 0 };
  const mpOff = loaded && connect !== null && mp.port === 0 && mp.tls === 0;
  const mqttOff = loaded && connect !== null && mqtt.port === 0 && mqtt.tls === 0;
  const topicRoot = `ovms/${username}/${vehicleId}/#`;

  return (
    <CardGrid>
      <SectionCard title="MP (OVMS v2 modules and apps)" icon={<Cable />}>
        {mpOff ? (
          <EmptyState title="MP is off on this server." hint="No MP listener is configured, so no module can connect this way." />
          ) : (
          <>
            <p className="text-sm text-muted-foreground">Use this for an OVMS v2 module, or the Android and iOS apps.</p>
            <ol className="list-decimal space-y-1 pl-5 text-sm">
              <li>Open Config, then Server V2, in the module's web UI.</li>
              <li>Enter the server, the vehicle id and the module password.</li>
              <li>Turn TLS on and use the TLS port when one is listed.</li>
              <li>The Android and iOS apps use the same vehicle id and password.</li>
            </ol>
            <FactTable
              items=
              {[
              { label: "Server host", value: host === "" ? "—" : <CopyValue value={host} />, copy: host === "" ? undefined : host, mono: true },
              { label: "Port", value: mp.port > 0 ? <CopyValue value={String(mp.port)} mono /> : null, copy: mp.port > 0 ? String(mp.port) : undefined, hide: mp.port === 0, mono: true },
              { label: "TLS port", value: mp.tls > 0 ? <CopyValue value={String(mp.tls)} mono /> : null, copy: mp.tls > 0 ? String(mp.tls) : undefined, hide: mp.tls === 0, mono: true },
              { label: "Vehicle ID", value: <CopyValue value={vehicleId} mono />, copy: vehicleId, mono: true },
              {
              label: "Module password",
              value: shown === null
                ? (
                  <Button type="button" variant="outline" disabled={busy} data-vehicle-password-show onClick={() => void reveal()}>
                    Show
                  </Button>
                  )
                : (
                  <span className="flex items-center gap-2" data-vehicle-password-panel>
                    <code className="font-mono text-sm" data-vehicle-password-value>{shown}</code>
                    <Button type="button" variant="outline" disabled={busy} onClick={() => void reveal()}>Hide</Button>
                  </span>
                  ),
              copy: shown ?? undefined,
              },
              ]}
            />
            <p className="text-sm text-muted-foreground">Set or regenerate the password on the Settings tab.</p>
          </>
          )}
      </SectionCard>
      <SectionCard
        title="MQTT"
        icon={<PlugZap />}
        footer={mqttOff ? undefined : (
          <>
            <Button
              type="button"
              onClick={() =>
                {
                setKeyName(`MQTT ${vehicleId}`);
                setKeyOpen(true);
                setKeyError(null);
                }}
            >
              Create an API key for MQTT
            </Button>
            <a href={appUrl("/account/security")} className="text-sm text-link underline-offset-4 hover:underline">All the keys are on the API keys page.</a>
          </>
          )}
      >
        {mqttOff ? (
          <EmptyState title="MQTT is off on this server." hint="No MQTT listener is configured, so no client can connect this way." />
          ) : (
          <>
            <p className="text-sm text-muted-foreground">Use this for a module or client that speaks MQTT 3.1.1, or a script.</p>
            <ol className="list-decimal space-y-1 pl-5 text-sm">
              <li>Point the client at the host and port below.</li>
              <li>Sign in with your account password, or an API key with the mqtt permission.</li>
              <li>Subscribe to the topic root below.</li>
            </ol>
            <FactTable
              items=
              {[
              { label: "Host", value: host === "" ? "—" : <CopyValue value={host} />, copy: host === "" ? undefined : host, mono: true },
              { label: "Port", value: mqtt.port > 0 ? <CopyValue value={String(mqtt.port)} mono /> : null, copy: mqtt.port > 0 ? String(mqtt.port) : undefined, hide: mqtt.port === 0, mono: true },
              { label: "TLS port", value: mqtt.tls > 0 ? <CopyValue value={String(mqtt.tls)} mono /> : null, copy: mqtt.tls > 0 ? String(mqtt.tls) : undefined, hide: mqtt.tls === 0, mono: true },
              { label: "Username", value: <CopyValue value={username} />, copy: username, mono: true },
              { label: "Password", value: "Your account password, or an API key" },
              { label: "Topic root", value: <CopyValue value={topicRoot} mono />, copy: topicRoot, mono: true },
              ]}
            />
            {created !== null ? (
              <div className="flex flex-col gap-2 rounded-lg border px-3 py-2" data-api-key-panel>
                <p className="text-sm text-muted-foreground">The key is created. Copy it now: the full value is shown only this once.</p>
                <div className="flex flex-wrap items-center gap-2">
                  <code className="break-all rounded bg-muted px-2 py-1 font-mono text-sm" data-api-key-value>{created}</code>
                  <CopyButton value={created} label="key" />
                </div>
                <div className="flex items-center gap-2">
                  <Checkbox checked={savedConfirmed} onCheckedChange={(value) => setSavedConfirmed(value === true)} aria-labelledby="connect-key-saved-label" />
                  <Label id="connect-key-saved-label">I have copied and saved this key.</Label>
                </div>
                <Button type="button" disabled={!savedConfirmed} onClick={finishSaving}>I saved it</Button>
              </div>
              ) : keyOpen ? (
              <form className="flex flex-col gap-2" data-api-key-form onSubmit={(event) => void createKey(event)}>
                <Label htmlFor="connect-key-name">Key name</Label>
                <Input id="connect-key-name" maxLength={64} value={keyName} onChange={(event) => setKeyName(event.target.value)} className="w-full max-w-md" />
                <div className="flex items-center gap-2">
                  <Checkbox id="connect-key-mqtt" checked disabled />
                  <Label htmlFor="connect-key-mqtt">mqtt permission (fixed)</Label>
                </div>
                <div className="flex items-center gap-2">
                  <Checkbox id="connect-key-read" checked={withRead} onCheckedChange={(value) => setWithRead(value === true)} />
                  <Label htmlFor="connect-key-read">Also allow read</Label>
                </div>
                {keyError === null ? null : <p className="text-sm text-status-error">{keyError}</p>}
                <div className="flex gap-2">
                  <Button type="submit" disabled={busy}>Create key</Button>
                  <Button
                    type="button"
                    variant="outline"
                    disabled={busy}
                    onClick={() =>
                      {
                      setKeyOpen(false);
                      setKeyError(null);
                      }}
                  >
                    Cancel
                  </Button>
                </div>
              </form>
              ) : null}
          </>
          )}
      </SectionCard>
      {modal}
    </CardGrid>
    );
  }

// The collapsed connect card: host, MP port and vehicle id. The full
// steps live in the dialog the page header opens.
export function ConnectSummary({ vehicleId }: { vehicleId: string })
  {
  const fallbackHost = typeof window === "undefined" ? "" : window.location.hostname;
  const [connect, setConnect] = useState<ConnectView | null>(null);
  useEffect(() =>
    {
    let gone = false;
    const pending = rest("GET", "/api/v2");
    Promise.resolve(pending).then((body) =>
      {
      if (!gone)
        {
        setConnect(readConnect(body));
        }
      }).catch(() => undefined);
    return () =>
      {
      gone = true;
      };
    }, []);
  const host = connect && connect.host !== "" ? connect.host : fallbackHost;
  const port = connect?.mp.port ?? 0;
  return (
    <SectionCard title="Connect a module" icon={<Unplug />}>
      <FactTable
        items=
        {[
        { label: "Server host", value: host === "" ? "—" : host },
        { label: "MP port", value: port > 0 ? String(port) : "—" },
        { label: "Vehicle ID", value: vehicleId },
        ]}
      />
    </SectionCard>
    );
  }
