// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The browser side of the passkey ceremonies (SPEC §9.2). The server hands
// out the WebAuthn options as JSON with base64url strings; the browser API
// needs BufferSource values, and the credential it returns must go back as
// the base64url JSON the server verifies (webauthn-rs shapes). Everything
// here is pure so the pages and the session stay testable.

import { ApiError, errorDetail, type Json } from "../rpc";

type Row = { [key: string]: Json };

// A JSON object (not an array or null).
function isRow(value: Json | undefined | null): value is Row
  {
  return typeof value === "object" && value !== null && !Array.isArray(value);
  }

// An ArrayBuffer as a binary string, what btoa consumes.
function toBinary(buffer: ArrayBuffer): string
  {
  const bytes = new Uint8Array(buffer);
  let out = "";
  for (const byte of bytes)
    {
    out += String.fromCharCode(byte);
    }
  return out;
  }

// base64url without padding, the form the server's deserialiser expects.
export function base64UrlEncode(buffer: ArrayBuffer): string
  {
  return btoa(toBinary(buffer)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
  }

// base64url (with or without padding) back to bytes, for the server's
// challenge and credential ids.
export function base64UrlDecode(text: string): Uint8Array<ArrayBuffer>
  {
  const restored = text.replaceAll("-", "+").replaceAll("_", "/");
  const padded = restored.padEnd(Math.ceil(restored.length / 4) * 4, "=");
  const binary = atob(padded);
  const out = new Uint8Array(new ArrayBuffer(binary.length));
  for (let index = 0; index < binary.length; index += 1)
    {
    out[index] = binary.charCodeAt(index);
    }
  return out;
  }

// The `options` member of `auth.passkey.options`: the `publicKey` object
// inside it, or a clear failure when the server did not send one.
function publicKeyOf(options: Json): Row
  {
  const row = isRow(options) ? options : {};
  const publicKey = row.publicKey;
  if (!isRow(publicKey))
    {
    throw new Error("The server did not offer WebAuthn options.");
    }
  return publicKey;
  }

// A string member of a row, or null when it is absent or of another type.
function stringOf(row: Row, key: string): string | null
  {
  return typeof row[key] === "string" ? row[key] as string : null;
  }

// A transports array as AuthenticatorTransport values, or undefined when
// it is not a usable list.
function transportsOf(value: Json | undefined): AuthenticatorTransport[] | undefined
  {
  if (!Array.isArray(value))
    {
    return undefined;
    }
  const out = value.filter((item): item is string => typeof item === "string") as AuthenticatorTransport[];
  return out.length > 0 ? out : undefined;
  }

// The server's `PublicKeyCredentialRequestOptions` JSON for
// `navigator.credentials.get()`.
export function requestOptions(options: Json): PublicKeyCredentialRequestOptions
  {
  const publicKey = publicKeyOf(options);
  const challenge = stringOf(publicKey, "challenge");
  if (challenge === null)
    {
    throw new Error("The server did not offer a challenge.");
    }
  const out: PublicKeyCredentialRequestOptions = { challenge: base64UrlDecode(challenge) };
  const rpId = stringOf(publicKey, "rpId");
  if (rpId !== null)
    {
    out.rpId = rpId;
    }
  if (typeof publicKey.timeout === "number")
    {
    out.timeout = publicKey.timeout;
    }
  const userVerification = stringOf(publicKey, "userVerification");
  if (userVerification !== null)
    {
    out.userVerification = userVerification as UserVerificationRequirement;
    }
  if (Array.isArray(publicKey.allowCredentials))
    {
    out.allowCredentials = publicKey.allowCredentials.flatMap((entry): PublicKeyCredentialDescriptor[] =>
      {
      if (!isRow(entry))
        {
        return [];
        }
      const id = stringOf(entry, "id");
      if (id === null)
        {
        return [];
        }
      const transports = transportsOf(entry.transports);
      return [{ type: "public-key", id: base64UrlDecode(id), ...(transports ? { transports } : {}) }];
      });
    }
  if (isRow(publicKey.extensions))
    {
    Object.assign(out, { extensions: publicKey.extensions });
    }
  return out;
  }

// The server's `PublicKeyCredentialCreationOptions` JSON for
// `navigator.credentials.create()`.
export function creationOptions(options: Json): PublicKeyCredentialCreationOptions
  {
  const publicKey = publicKeyOf(options);
  const challenge = stringOf(publicKey, "challenge");
  const user = isRow(publicKey.user) ? publicKey.user : null;
  const rp = isRow(publicKey.rp) ? publicKey.rp : null;
  if (challenge === null || user === null || rp === null)
    {
    throw new Error("The server did not offer complete WebAuthn options.");
    }
  const userId = stringOf(user, "id");
  const rpId = stringOf(rp, "id");
  if (userId === null || rpId === null)
    {
    throw new Error("The server did not offer complete WebAuthn options.");
    }
  const out: PublicKeyCredentialCreationOptions = {
    rp: { name: stringOf(rp, "name") ?? "", id: rpId },
    user: {
      id: base64UrlDecode(userId),
      name: stringOf(user, "name") ?? "",
      displayName: stringOf(user, "displayName") ?? "",
      },
    challenge: base64UrlDecode(challenge),
    pubKeyCredParams: Array.isArray(publicKey.pubKeyCredParams)
      ? publicKey.pubKeyCredParams.flatMap((entry): PublicKeyCredentialParameters[] =>
        {
        if (!isRow(entry))
          {
          return [];
          }
        const alg = entry.alg;
        const type = stringOf(entry, "type");
        if (typeof alg !== "number" || type === null)
          {
          return [];
          }
        return [{ type: type as PublicKeyCredentialType, alg }];
        })
      : [{ type: "public-key", alg: -7 }],
    };
  if (typeof publicKey.timeout === "number")
    {
    out.timeout = publicKey.timeout;
    }
  const attestation = stringOf(publicKey, "attestation");
  if (attestation !== null)
    {
    out.attestation = attestation as AttestationConveyancePreference;
    }
  if (Array.isArray(publicKey.excludeCredentials))
    {
    out.excludeCredentials = publicKey.excludeCredentials.flatMap((entry): PublicKeyCredentialDescriptor[] =>
      {
      if (!isRow(entry))
        {
        return [];
        }
      const id = stringOf(entry, "id");
      if (id === null)
        {
        return [];
        }
      const transports = transportsOf(entry.transports);
      return [{ type: "public-key", id: base64UrlDecode(id), ...(transports ? { transports } : {}) }];
      });
    }
  if (isRow(publicKey.authenticatorSelection))
    {
    Object.assign(out, { authenticatorSelection: publicKey.authenticatorSelection });
    }
  if (isRow(publicKey.extensions))
    {
    Object.assign(out, { extensions: publicKey.extensions });
    }
  return out;
  }

// The assertion (`navigator.credentials.get()` result) as the JSON the
// server verifies: `PublicKeyCredential` with a base64url response.
export function assertionJson(credential: PublicKeyCredential): Json
  {
  const response = credential.response as unknown as Row;
  const authenticatorData = response.authenticatorData;
  const clientDataJSON = response.clientDataJSON;
  const signature = response.signature;
  if (!(authenticatorData instanceof ArrayBuffer) || !(clientDataJSON instanceof ArrayBuffer) || !(signature instanceof ArrayBuffer))
    {
    throw new Error("The browser did not return a passkey assertion.");
    }
  const out: Row = {
    id: credential.id,
    rawId: base64UrlEncode(credential.rawId),
    type: credential.type,
    response: {
      authenticatorData: base64UrlEncode(authenticatorData),
      clientDataJSON: base64UrlEncode(clientDataJSON),
      signature: base64UrlEncode(signature),
      },
    };
  const userHandle = response.userHandle;
  if (userHandle instanceof ArrayBuffer)
    {
    (out.response as Row).userHandle = base64UrlEncode(userHandle);
    }
  if (typeof credential.getClientExtensionResults === "function")
    {
    out.clientExtensionResults = JSON.parse(JSON.stringify(credential.getClientExtensionResults())) as Json;
    }
  return out;
  }

// The attestation (`navigator.credentials.create()` result) as the JSON
// the server verifies: `RegisterPublicKeyCredential` with a base64url
// response.
export function attestationJson(credential: PublicKeyCredential): Json
  {
  const response = credential.response as unknown as Row & { getTransports?: () => string[] };
  const attestationObject = response.attestationObject;
  const clientDataJSON = response.clientDataJSON;
  if (!(attestationObject instanceof ArrayBuffer) || !(clientDataJSON instanceof ArrayBuffer))
    {
    throw new Error("The browser did not return a passkey attestation.");
    }
  const out: Row = {
    id: credential.id,
    rawId: base64UrlEncode(credential.rawId),
    type: credential.type,
    response: {
      attestationObject: base64UrlEncode(attestationObject),
      clientDataJSON: base64UrlEncode(clientDataJSON),
      },
    };
  const transports = typeof response.getTransports === "function" ? response.getTransports() : [];
  if (transports.length > 0)
    {
    (out.response as Row).transports = transports;
    }
  if (typeof credential.getClientExtensionResults === "function")
    {
    out.clientExtensionResults = JSON.parse(JSON.stringify(credential.getClientExtensionResults())) as Json;
    }
  return out;
  }

// A friendly line for a failed ceremony. The browser reports a cancelled
// or unavailable passkey as a DOMException; the server reports a bad
// assertion as problem+json. Neither may crash the page.
export function webauthnErrorText(caught: unknown, fallback: string): string
  {
  if (caught instanceof ApiError)
    {
    return errorDetail(caught, fallback);
    }
  const name = typeof caught === "object" && caught !== null && "name" in caught
    ? String((caught as { name: unknown }).name)
    : "";
  if (name === "NotAllowedError")
    {
    return "The passkey request was cancelled, or no passkey is available for this site.";
    }
  if (name === "AbortError")
    {
    return "The passkey request was cancelled.";
    }
  if (name === "NotSupportedError" || name === "SecurityError")
    {
    return "This browser does not support passkeys.";
    }
  return errorDetail(caught, fallback);
  }