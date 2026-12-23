// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// Pins the passkey JSON plumbing (lib/webauthn.ts): the base64url
// round-trip, the ceremony options the browser API needs, the credential
// JSON the server verifies, and the friendly error lines.

import { describe, expect, it } from "vitest";
import { ApiError } from "../rpc";
import {
  assertionJson,
  attestationJson,
  base64UrlDecode,
  base64UrlEncode,
  creationOptions,
  requestOptions,
  webauthnErrorText,
} from "./webauthn";

// A small ArrayBuffer with the given bytes, for the base64url fixtures.
function bufferOf(...bytes: number[]): ArrayBuffer
  {
  return Uint8Array.from(bytes).buffer;
  }

describe("base64url", () =>
  {
  it("round-trips without padding", () =>
    {
    const bytes = Uint8Array.from([0xfb, 0xff, 0x00, 0x01, 0xfe]);
    const encoded = base64UrlEncode(bytes.buffer);
    expect(encoded).not.toContain("=");
    expect(Array.from(base64UrlDecode(encoded))).toEqual(Array.from(bytes));
    });
  });

describe("ceremony options", () =>
  {
  it("request options decode the challenge and the allowed credentials", () =>
    {
    const options = requestOptions(
      {
      publicKey:
        {
        challenge: base64UrlEncode(bufferOf(1, 2, 3)),
        rpId: "localhost",
        allowCredentials: [{ type: "public-key", id: base64UrlEncode(bufferOf(4, 5)) }],
        userVerification: "required",
        },
      });
    expect(options.challenge).toBeInstanceOf(Uint8Array);
    expect(Array.from(options.challenge as Uint8Array)).toEqual([1, 2, 3]);
    expect(options.rpId).toBe("localhost");
    expect(options.userVerification).toBe("required");
    const allow = options.allowCredentials ?? [];
    expect(allow).toHaveLength(1);
    expect(Array.from(allow[0]?.id as Uint8Array)).toEqual([4, 5]);
    });

  it("creation options decode the challenge and the user handle", () =>
    {
    const options = creationOptions(
      {
      publicKey:
        {
        rp: { name: "OVMS Server", id: "localhost" },
        user: { id: base64UrlEncode(bufferOf(9, 8)), name: "demo", displayName: "demo" },
        challenge: base64UrlEncode(bufferOf(7, 6)),
        pubKeyCredParams: [{ type: "public-key", alg: -7 }],
        },
      });
    expect(options.rp.id).toBe("localhost");
    expect(Array.from(options.user.id as Uint8Array)).toEqual([9, 8]);
    expect(Array.from(options.challenge as Uint8Array)).toEqual([7, 6]);
    expect(options.pubKeyCredParams).toEqual([{ type: "public-key", alg: -7 }]);
    });

  it("a missing publicKey is a clear failure", () =>
    {
    expect(() => requestOptions({})).toThrow("The server did not offer WebAuthn options.");
    });
  });

describe("credential JSON", () =>
  {
  it("an assertion carries the base64url response fields", () =>
    {
    const credential =
      {
      id: "cred_1",
      rawId: bufferOf(1, 2),
      type: "public-key",
      response:
        {
        authenticatorData: bufferOf(3, 4),
        clientDataJSON: bufferOf(5, 6),
        signature: bufferOf(7, 8),
        userHandle: bufferOf(9),
        },
      getClientExtensionResults: () => ({}),
      } as unknown as PublicKeyCredential;
    const json = assertionJson(credential) as { response: Record<string, string> };
    expect(json.response.authenticatorData).toBe(base64UrlEncode(bufferOf(3, 4)));
    expect(json.response.signature).toBe(base64UrlEncode(bufferOf(7, 8)));
    expect(json.response.userHandle).toBe(base64UrlEncode(bufferOf(9)));
    });

  it("an attestation carries the attestation object", () =>
    {
    const credential =
      {
      id: "cred_1",
      rawId: bufferOf(1, 2),
      type: "public-key",
      response:
        {
        attestationObject: bufferOf(3, 4),
        clientDataJSON: bufferOf(5, 6),
        getTransports: () => ["internal"],
        },
      } as unknown as PublicKeyCredential;
    const json = attestationJson(credential) as { response: Record<string, unknown> };
    expect(json.response.attestationObject).toBe(base64UrlEncode(bufferOf(3, 4)));
    expect(json.response.transports).toEqual(["internal"]);
    });
  });

describe("webauthnErrorText", () =>
  {
  it("maps a cancelled or unavailable passkey to a friendly line", () =>
    {
    expect(webauthnErrorText(new DOMException("nope", "NotAllowedError"), "fallback"))
      .toBe("The passkey request was cancelled, or no passkey is available for this site.");
    expect(webauthnErrorText(new DOMException("nope", "AbortError"), "fallback"))
      .toBe("The passkey request was cancelled.");
    expect(webauthnErrorText(new DOMException("nope", "NotSupportedError"), "fallback"))
      .toBe("This browser does not support passkeys.");
    });

  it("keeps the server's detail and falls back otherwise", () =>
    {
    expect(webauthnErrorText(new ApiError({ title: "Unauthorized", status: 401, detail: "The passkey assertion is not valid.", code: "passkey_invalid" }), "fallback"))
      .toBe("The passkey assertion is not valid.");
    expect(webauthnErrorText(new Error(""), "fallback")).toBe("fallback");
    });
  });