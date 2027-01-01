// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

// The session provider: the signed-in account, the server's capability
// flags and built features, and the app's one JSON-RPC socket. The auth
// flows (sign-in, registration, TOTP, passkeys, identities, API keys,
// sessions, account deletion) hang off here for the pages to call.

import { createContext, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { readCatalogueUrl } from "./lib/catalogue";
import { uiPathOf } from "./lib/base";
import { returnToTarget } from "./lib/return-to";
import { setSsrVisitorSignedIn } from "./lib/ssr";
import { assertionJson, attestationJson, creationOptions, requestOptions } from "./lib/webauthn";
import { setShellGeneration } from "./pages/shell-tab";
import { ApiError, bindPageLifecycle, browserSocket, rest, RpcClient, wsUrl, type Json, type LinkStatus } from "./rpc";
import { href, parsePath, placeAfterSignIn, usePlace, type Place } from "./router";
import { useSubscription } from "./use-subscription";

export type Account =
  {
  username: string;
  admin: boolean;
  mustChange: boolean;
  // me.get's totp_enabled: whether operations that prove the current
  // password inline also need a two-factor code (SPEC §9.2).
  totp: boolean;
  };

export type AuthFlags =
  {
  registration: boolean;
  passwordReset: boolean;
  emailVerification: boolean;
  passkeys: boolean;
  // The configured OIDC provider names (SPEC §9.2): empty when OIDC is off.
  oidc: string[];
  // api.get `auth.mail` (decision 22): true when `[mail]` is set up. Distinct
  // from password reset and email verification, which also need `public_url`.
  mail: boolean;
  // api.get `auth.captcha` (SPEC §9.1): true when the registration CAPTCHA
  // is on, so the register page shows the ALTCHA widget. A server that
  // predates the member omits it; unknown reads as off.
  captcha?: boolean;
  };

export type RegisterResult =
  {
  username: string;
  emailVerificationRequired: boolean;
  };

type SessionValue =
  {
  account: Account | null;
  auth: AuthFlags | null;
  client: RpcClient | null;
  place: Place;
  go: (place: Place) => void;
  // The built feature names of the server (`api.get` → `features`, SPEC
  // §8.4, §26.1); empty while the first `api.get` has not answered.
  features: string[];
  // True once the first `api.get` has answered: until then an empty
  // `features` means unknown, not none.
  featuresKnown: boolean;
  // `api.get` `catalogue_url` (SPEC §33.14): the list of the vehicle
  // pictures. Null when the server has them off, and until it has answered.
  catalogueUrl: string | null;
  // The raw `me.get` answer, for the members the account summary does
  // not carry (the forum's reply reasons read `email_verified`).
  meData: Json | null;
  signIn: (username: string, password: string, totp?: string) => Promise<void>;
  signInWithPasskey: () => Promise<void>;
  changePassword: (current: string, next: string, totp?: string) => Promise<void>;
  signOut: () => Promise<void>;
  // Clears the client session without a server call, for the flows where
  // the server has already closed it (me.delete, deleting the current
  // session): the same navigation sign-out does, minus the logout request.
  endSession: () => void;
  ready: boolean;
  link: LinkStatus;
  unavailable: boolean;
  generation: number;
  };

const SessionContext = createContext<SessionValue | null>(null);

// The account summary of a me.get-style answer, defensively read.
function accountOf(body: Json): Account
  {
  const row = body && typeof body === "object" && !Array.isArray(body) ? body : {};
  return {
    username: typeof row.username === "string" ? row.username : "",
    admin: row.admin === true,
    mustChange: row.must_change_password === true,
    totp: row.totp_enabled === true,
    };
  }

// The `auth` member of api.get as the flags the pages branch on, or null
// when the answer carries none.
function authFlagsOf(body: Json): AuthFlags | null
  {
  const row = body && typeof body === "object" && !Array.isArray(body) ? body : null;
  const auth = row?.auth;
  if (!auth || typeof auth !== "object" || Array.isArray(auth))
    {
    return null;
    }
  // SPEC §9.2: `auth.oidc` is the list of configured provider names, empty
  // when OIDC is off. Anything else (missing, not an array) reads as off.
  const oidc = Array.isArray(auth.oidc)
    ? auth.oidc.filter((item): item is string => typeof item === "string")
    : [];
  return {
    registration: auth.registration === true,
    passwordReset: auth.password_reset === true,
    emailVerification: auth.email_verification === true,
    passkeys: auth.passkeys === true,
    oidc,
    mail: auth.mail === true,
    captcha: auth.captcha === true,
    };
  }

// The built features of the server (`api.get` → `features`, SPEC §8.4,
// §26.1). Anything that is missing, not an array or not made of strings
// reads as no features at all.
function featuresOf(body: Json): string[]
  {
  const row = body && typeof body === "object" && !Array.isArray(body) ? body : null;
  return Array.isArray(row?.features)
    ? (row?.features as unknown[]).filter((item): item is string => typeof item === "string")
    : [];
  }

// The built features, asked one by one (round x11). The frame shows the
// nav items of the features that are built; the root and the unknown
// paths follow S2.
export function hasFeature(features: readonly string[], name: string): boolean
  {
  return features.includes(name);
  }

// Whether the server build carries the feature (api.get `features`, SPEC §8.4).
export function hasSite(features: readonly string[]): boolean
  {
  return hasFeature(features, "site");
  }

// Whether the server build carries the feature (api.get `features`, SPEC §8.4).
export function hasForum(features: readonly string[]): boolean
  {
  return hasFeature(features, "forum");
  }

// Whether the server build carries the feature (api.get `features`, SPEC §8.4).
export function hasSupport(features: readonly string[]): boolean
  {
  return hasFeature(features, "support");
  }

// Whether the app sign-in page is showing now (SPEC §33.3). Its address
// carries the app's request, so the forced password change must not
// rewrite it; the shell shows the password card in front of the page.
export function onAppSignIn(): boolean
  {
  return parsePath(uiPathOf(location.pathname)).name === "app-sign-in";
  }

// S2 (round x11): with `site` built the root, `/home` and the unknown
// paths show the home page; without it they show the forum index when the
// build has `forum`, else My OVMS (a signed-out visitor gets its sign-in
// page). The landing paths without `site` are unknown paths. Null when
// the place stays.
export function featureFallback(place: Place, features: readonly string[]): Place | null
  {
  // SPEC §15.1, §26.1: a place of a feature the build does not carry is an
  // unknown path (the landing pages without `site`, `/forum` without
  // `forum`, `/support` without `support`).
  const missing = (place.name === "site" && !hasSite(features))
    || (place.name === "forum" && !hasForum(features))
    || (place.name === "support" && !hasSupport(features));
  if (!missing)
    {
    return null;
    }
  if (hasSite(features))
    {
    return { name: "site", page: "home" };
    }
  if (hasForum(features))
    {
    return { name: "forum", at: { view: "index", tab: "categories" } };
    }
  return { name: "vehicles" };
  }

// SPEC §15 (and §9.2): after a password, passkey or TOTP sign-in, the
// sign-in page's `?return_to=` wins over the deep link, when it is a
// same-origin relative path. A path of the UI opens in the SPA; a page
// the server renders (a forum thread, /support/t/12) leaves the SPA with
// `location.assign`. Anything invalid falls back to the usual place. A
// forced password change always comes first.
function navigateAfterSignIn(go: (place: Place) => void, asked: Place, mustChange: boolean): void
  {
  const target = returnToTarget(new URLSearchParams(location.search).get("return_to"));
  if (target === null)
    {
    go(placeAfterSignIn(asked, mustChange));
    return;
    }
  if (mustChange)
    {
    // SPEC §33.3: the forced password change comes first. When the return
    // is the app sign-in page, its place carries the app's query, so the
    // address waits through the password change and the card returns to
    // the full address.
    const forced = target.kind === "spa" ? parsePath(target.path) : null;
    go(forced?.name === "app-sign-in" ? forced : { name: "password" });
    return;
    }
  if (target.kind === "leave")
    {
    location.assign(target.url);
    return;
    }
  // SPEC §33.3: the app sign-in page keeps its query through sign-in; the
  // place carries the query, so `go` writes the full address.
  go(placeAfterSignIn(parsePath(target.path), false));
  }

// The provider component: loads the flags and the account, opens the
// socket while connected, and answers sign-in/out and the account
// mutations through the context.
export function Session({ children }: { children: ReactNode })
  {
  const [account, setAccount] = useState<Account | null>(null);
  const [ready, setReady] = useState(false);
  const [client, setClient] = useState<RpcClient | null>(null);
  const [link, setLink] = useState<LinkStatus>("live");
  const [unavailable, setUnavailable] = useState(false);
  const [generation, setGeneration] = useState(0);
  const [auth, setAuth] = useState<AuthFlags | null>(null);
  // The built features of the server (`api.get` → `features`, SPEC §8.4,
  // §26.1): the frame hides the nav items of features that are not built,
  // and the root, `/home` and the unknown paths follow S2 (round x11).
  // Empty while the first `api.get` has not answered.
  const [features, setFeatures] = useState<string[]>([]);
  const [catalogueUrl, setCatalogueUrl] = useState<string | null>(null);
  const [place, go, replace] = usePlace();
  // SPEC §33.3: the address the session started at carries the app's query
  // on the app sign-in page, so it is parsed whole.
  const asked = useRef<Place>(parsePath(uiPathOf(location.pathname) + location.search));
  const seenUser = useRef<string | null>(null);
  const forgetRef = useRef<(dropUser?: boolean) => void>(() =>
    {
    });
  forgetRef.current = (dropUser = true) =>
    {
    asked.current = { name: "sign-in" };
    if (dropUser)
      {
      seenUser.current = null;
      }
    setGeneration((value) => value + 1);
    };

  useEffect(() =>
    {
    setShellGeneration(generation);
    }, [generation]);

  // Review U3: retry the capability flags with a short backoff while they are
  // unknown, and refetch on window focus. A failure never assumes open.
  useEffect(() =>
    {
    let gone = false;
    let known = false;
    let attempts = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    function load()
      {
      rest("GET", "/api/v2").then((body) =>
        {
        if (!gone)
          {
          setAuth(authFlagsOf(body));
          setFeatures(featuresOf(body));
          setCatalogueUrl(readCatalogueUrl(body));
          known = true;
          }
        }).catch(() =>
        {
        if (gone || known)
          {
          return;
          }
        attempts += 1;
        if (attempts <= 3)
          {
          timer = setTimeout(load, 500 * 2 ** (attempts - 1));
          }
        });
      }
    function refetch()
      {
      if (gone)
        {
        return;
        }
      if (timer)
        {
        clearTimeout(timer);
        timer = null;
        }
      attempts = 0;
      load();
      }
    load();
    window.addEventListener("focus", refetch);
    return () =>
      {
      gone = true;
      if (timer)
        {
        clearTimeout(timer);
        }
      window.removeEventListener("focus", refetch);
      };
    }, []);

  useEffect(() =>
    {
    // The place a sign-in returns to: a My OVMS page, a forum page (to
    // write there), a support page, or the app sign-in page with the app's
    // query (SPEC §33.3).
    if (place.name === "vehicle" || place.name === "vehicles" || place.name === "forum" || place.name === "support" || place.name === "app-sign-in")
      {
      asked.current = place;
      }
    }, [place]);

  // S2 (round x11): once the features are known (the first `api.get` has
  // answered), a site place the build does not carry — the root, `/home`,
  // an unknown path or a landing path without `site` — is replaced in the
  // address and shown as the fallback place instead. Until then the place
  // stands: an unknown feature list must not redirect a `site` build away
  // from the root.
  useEffect(() =>
    {
    if (auth === null)
      {
      return;
      }
    const fallback = featureFallback(place, features);
    if (fallback !== null)
      {
      replace(fallback);
      }
    }, [place, auth, features, replace]);

  useEffect(() =>
    {
    let gone = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let delay = 1000;
    function load()
      {
      rest("GET", "/api/v2/me").then((body) =>
        {
        if (gone)
          {
          return;
          }
        setUnavailable(false);
        const next = accountOf(body);
        seenUser.current = next.username;
        setAccount(next);
        // The embedded forum data (SPEC 26.14) is the anonymous answer,
        // so a signed-in visitor's pages fetch with the credential.
        setSsrVisitorSignedIn(true);
        if (next.mustChange)
          {
          // SPEC §33.3: on the app sign-in page the card waits behind the
          // forced password change without rewriting the address, so the
          // app's query survives it.
          if (onAppSignIn())
            {
            return;
            }
          go({ name: "password" });
          }
        }).catch((error: unknown) =>
        {
        if (gone)
          {
          return;
          }
        if (error instanceof ApiError && error.status === 401)
          {
          setUnavailable(false);
          setSsrVisitorSignedIn(false);
          return;
          }
        if (!(error instanceof ApiError) || error.status >= 500)
          {
          setUnavailable(true);
          timer = setTimeout(load, delay);
          delay = Math.min(delay * 2, 30_000);
          return;
          }
        setUnavailable(false);
        }).finally(() =>
        {
        if (!gone)
          {
          setReady(true);
          }
        });
      }
    load();
    return () =>
      {
      gone = true;
      if (timer)
        {
        clearTimeout(timer);
        }
      };
    }, [go]);

  const connected = Boolean(account && !account.mustChange);

  useEffect(() =>
    {
    if (!connected || !account || account.mustChange)
      {
      return;
      }
    const next = new RpcClient(browserSocket, wsUrl());
    next.onLink((status) =>
      {
      setLink(status);
      if (status === "ended")
        {
        forgetRef.current();
        next.close();
        setAccount(null);
        setClient(null);
        go({ name: "sign-in" });
        return;
        }
      if (status === "reconnecting")
        {
        rest("GET", "/api/v2/me").catch((error: unknown) =>
          {
          if (error instanceof ApiError && error.status === 401)
            {
            forgetRef.current();
            next.close();
            setAccount(null);
            setClient(null);
            go({ name: "sign-in" });
            }
          });
        }
      });
    next.connect();
    setClient(next);
    const unbind = bindPageLifecycle(next);
    return () =>
      {
      unbind();
      next.close();
      };
    }, [connected, go]);

  const me = useSubscription(account && !account.mustChange ? client : null, "me.get", {},
    {
    onEnd: () =>
      {
      forgetRef.current();
      setAccount(null);
      setClient(null);
      go({ name: "sign-in" });
      return true;
      },
    onError: (status) =>
      {
      if (status === 401)
        {
        forgetRef.current();
        setAccount(null);
        setClient(null);
        go({ name: "sign-in" });
        return true;
        }
      return false;
      },
    });

  useEffect(() =>
    {
    if (!me.data || typeof me.data !== "object" || Array.isArray(me.data))
      {
      return;
      }
    const next = accountOf(me.data);
    if (next.username === "")
      {
      return;
      }
    if (seenUser.current && seenUser.current !== next.username)
      {
      asked.current = { name: "sign-in" };
      setGeneration((value) => value + 1);
      }
    seenUser.current = next.username;
    setAccount(next);
    if (next.mustChange)
      {
      // SPEC §33.3: on the app sign-in page the card waits behind the
      // forced password change without rewriting the address, so the
      // app's query survives it.
      if (onAppSignIn())
        {
        return;
        }
      go({ name: "password" });
      }
    }, [me.data, go]);

  const value = useMemo<SessionValue>(() =>
    {
    return {
      account,
      auth,
      client,
      place,
      go,
      features,
      featuresKnown: auth !== null,
      catalogueUrl,
      meData: me.data ?? null,
      ready,
      link,
      unavailable,
      generation,
      async signIn(username, password, totp)
        {
        const body: Json = { username, password, session: true };
        if (totp !== undefined && totp !== "")
          {
          body.totp = totp;
          }
        await rest("POST", "/api/v2/auth/login", body);
        const next = accountOf(await rest("GET", "/api/v2/me"));
        seenUser.current = next.username;
        setAccount(next);
        setUnavailable(false);
        navigateAfterSignIn(go, asked.current, next.mustChange);
        },
      // SPEC §9.2: a passkey is a complete sign-in factor. The ceremony is
      // discoverable, so no username is sent; the session flow after a
      // successful verify is exactly `signIn`'s.
      async signInWithPasskey()
        {
        const { challengeId, credential } = await passkeyAssertion();
        await rest("POST", "/api/v2/auth/passkey/verify",
          { challenge_id: challengeId, credential, session: true });
        const next = accountOf(await rest("GET", "/api/v2/me"));
        seenUser.current = next.username;
        setAccount(next);
        setUnavailable(false);
        navigateAfterSignIn(go, asked.current, next.mustChange);
        },
      async changePassword(current, nextPassword, totp)
        {
        const body: Json = { current_password: current, new_password: nextPassword };
        if (totp !== undefined && totp !== "")
          {
          body.totp = totp;
          }
        await rest("PUT", "/api/v2/me/password", body);
        const next = accountOf(await rest("GET", "/api/v2/me"));
        seenUser.current = next.username;
        setAccount(next);
        setUnavailable(false);
        go(placeAfterSignIn(asked.current, next.mustChange));
        },
      async signOut()
        {
        await rest("POST", "/api/v2/auth/logout");
        client?.close();
        forgetRef.current();
        setClient(null);
        setAccount(null);
        go({ name: "site", page: "home" });
        },
      endSession()
        {
        client?.close();
        forgetRef.current();
        setClient(null);
        setAccount(null);
        go({ name: "sign-in" });
        },
      };
    }, [account, auth, client, place, go, features, catalogueUrl, ready, link, unavailable, generation, me.data]);

  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
  }

// SPEC §9.1: create an account; the answer says whether email verification
// is required.
export async function registerAccount(username: string, email: string, password: string, captcha?: string): Promise<RegisterResult>
  {
  const body: Json = { username, email, password };
  // SPEC §9.1: the solved ALTCHA payload. Sent only when the server's
  // `captcha` flag asked for the widget; the member is left out otherwise.
  if (captcha !== undefined)
    {
    body.captcha = captcha;
    }
  const row = await rest("POST", "/api/v2/auth/register", body);
  const out = row && typeof row === "object" && !Array.isArray(row) ? row : {};
  return {
    username: typeof out.username === "string" ? out.username : username,
    emailVerificationRequired: out.email_verification_required === true,
    };
  }

// SPEC §9.1: spend an emailed verification token.
export async function verifyEmail(token: string): Promise<void>
  {
  await rest("POST", "/api/v2/auth/verify-email", { token });
  }

// SPEC §11, §25 decision 21: confirms an email notification target. Public,
// no credential; a bad, used or expired token is 400 link_token_invalid.
export async function verifyPushTarget(token: string): Promise<void>
  {
  await rest("POST", "/api/v2/push/email/verify", { token });
  }

// SPEC §9.1: ask for a reset link for an email address or username.
export async function requestPasswordReset(identifier: string): Promise<void>
  {
  await rest("POST", "/api/v2/auth/password-reset", { identifier });
  }

// SPEC §9.1: spend a reset link's token to set the new password.
export async function confirmPasswordReset(token: string, password: string): Promise<void>
  {
  await rest("POST", "/api/v2/auth/password-reset/confirm", { token, password });
  }

export type TotpStatus =
  {
  enabled: boolean;
  recoveryCodesRemaining: number;
  };

export type TotpSetup =
  {
  secret: string;
  otpauthUri: string;
  };

// A JSON answer as an object row (empty when it is not one).
function rowOf(body: Json): { [key: string]: Json }
  {
  return body && typeof body === "object" && !Array.isArray(body) ? body : {};
}

// SPEC §9.2: the caller's TOTP state (enabled, recovery codes left).
export async function getTotpStatus(): Promise<TotpStatus>
  {
  const row = rowOf(await rest("GET", "/api/v2/me/totp"));
  return {
    enabled: row.enabled === true,
    recoveryCodesRemaining: typeof row.recovery_codes_remaining === "number" ? row.recovery_codes_remaining : 0,
    };
  }

// SPEC §9.2: begin TOTP enrolment; the answer carries the secret and the
// otpauth URI.
export async function startTotpSetup(): Promise<TotpSetup>
  {
  const row = rowOf(await rest("POST", "/api/v2/me/totp"));
  return {
    secret: typeof row.secret === "string" ? row.secret : "",
    otpauthUri: typeof row.otpauth_uri === "string" ? row.otpauth_uri : "",
    };
  }

// SPEC §9.2: confirm enrolment with a code; the recovery codes come back once.
export async function confirmTotpSetup(code: string): Promise<string[]>
  {
  const row = rowOf(await rest("POST", "/api/v2/me/totp/confirm", { code }));
  return Array.isArray(row.recovery_codes)
    ? row.recovery_codes.filter((item): item is string => typeof item === "string")
    : [];
  }

// SPEC §9.2: turn TOTP off, proven by a current code or a recovery code.
export async function disableTotp(code: string): Promise<void>
  {
  await rest("DELETE", "/api/v2/me/totp", { code });
  }

// `me.get`'s `has_password`: whether a password re-check is possible at
// all (SPEC §9.2). A passkey-only or OIDC-only account answers false.
export async function hasPassword(): Promise<boolean>
  {
  const row = rowOf(await rest("GET", "/api/v2/me"));
  return row.has_password === true;
  }

// The discoverable assertion ceremony shared by passkey sign-in and the
// re-authentication prompt (SPEC §9.2): ask for the options, let the
// browser run the gesture, and hand back the challenge id with the
// assertion as the JSON the server verifies. The caller picks the
// endpoint (`auth.passkey.verify` or `auth.reauth`).
export async function passkeyAssertion(): Promise<{ challengeId: string; credential: Json }>
  {
  const options = rowOf(await rest("POST", "/api/v2/auth/passkey/options", { purpose: "authenticate" }));
  const challengeId = typeof options.challenge_id === "string" ? options.challenge_id : "";
  if (challengeId === "")
    {
    throw new Error("The server did not offer a passkey challenge.");
    }
  if (!navigator.credentials?.get)
    {
    throw new Error("This browser does not support passkeys.");
    }
  const credential = await navigator.credentials.get({ publicKey: requestOptions(options.options) }) as PublicKeyCredential | null;
  if (!credential)
    {
    throw new Error("The passkey request was cancelled, or no passkey is available for this site.");
    }
  return { challengeId, credential: assertionJson(credential) };
  }

// SPEC §9.2: a registered passkey as `me.passkeys.list` exposes it.
export type Passkey =
  {
  id: string;
  name: string;
  createdAt: string;
  lastUsedAt: string | null;
  };

// SPEC §9.2: the caller's registered passkeys, paged.
export async function listPasskeys(): Promise<Passkey[]>
  {
  const out: Passkey[] = [];
  let cursor: string | null = null;
  // The list pages like the other lists; a few pages is far more than any
  // account carries, so the loop is bounded.
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "" : `?cursor=${encodeURIComponent(cursor)}`;
    const row = rowOf(await rest("GET", `/api/v2/me/passkeys${suffix}`));
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof item.id === "string")
          {
          out.push({
            id: item.id,
            name: typeof item.name === "string" ? item.name : "",
            createdAt: typeof item.created_at === "string" ? item.created_at : "",
            lastUsedAt: typeof item.last_used_at === "string" ? item.last_used_at : null,
            });
          }
        }
      }
    const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
    if (next === null)
      {
      break;
      }
    cursor = next;
    }
  return out;
  }

// SPEC §9.2: complete a registration ceremony for the signed-in user. The
// label is the contract's optional `name`; an empty label is left out and
// the server names the passkey itself.
export async function enrollPasskey(name: string): Promise<void>
  {
  const options = rowOf(await rest("POST", "/api/v2/auth/passkey/options", { purpose: "register" }));
  const challengeId = typeof options.challenge_id === "string" ? options.challenge_id : "";
  if (challengeId === "")
    {
    throw new Error("The server did not offer a passkey challenge.");
    }
  if (!navigator.credentials?.create)
    {
    throw new Error("This browser does not support passkeys.");
    }
  const credential = await navigator.credentials.create({ publicKey: creationOptions(options.options) }) as PublicKeyCredential | null;
  if (!credential)
    {
    throw new Error("The passkey request was cancelled, or no passkey is available for this site.");
    }
  const body: Json = { challenge_id: challengeId, credential: attestationJson(credential) };
  if (name !== "")
    {
    body.name = name;
    }
  await rest("POST", "/api/v2/me/passkeys", body);
  }

// SPEC §9.2: remove one passkey.
export async function deletePasskey(id: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/me/passkeys/${encodeURIComponent(id)}`);
  }

// SPEC §9.2: an external OIDC identity linked to the account, as
// `me.identities.list` exposes it. Only the provider and the subject
// identifier are stored; the subject is all the UI can show.
export type Identity =
  {
  id: string;
  provider: string;
  subject: string;
  createdAt: string;
  };

// SPEC §9.2: the OIDC identities linked to the account, paged.
export async function listIdentities(): Promise<Identity[]>
  {
  const out: Identity[] = [];
  let cursor: string | null = null;
  // The list pages like the other lists; a few pages is far more than any
  // account carries, so the loop is bounded.
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "" : `?cursor=${encodeURIComponent(cursor)}`;
    const row = rowOf(await rest("GET", `/api/v2/me/identities${suffix}`));
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof item.id === "string")
          {
          out.push({
            id: item.id,
            provider: typeof item.provider === "string" ? item.provider : "",
            subject: typeof item.subject === "string" ? item.subject : "",
            createdAt: typeof item.created_at === "string" ? item.created_at : "",
            });
          }
        }
      }
    const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
    if (next === null)
      {
      break;
      }
    cursor = next;
    }
  return out;
  }

// SPEC §9.2: unlink one OIDC identity.
export async function deleteIdentity(id: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/me/identities/${encodeURIComponent(id)}`);
  }

// Round w5: everything `me.get` returns about the account (the User schema;
// handle.rs user_json is its shape). There is no per-session member in that
// response — the sessions settings item is a known contract gap — so this is
// all the account pages can show.
export type UserInfo =
  {
  username: string;
  email: string | null;
  emailVerified: boolean;
  admin: boolean;
  disabled: boolean;
  mustChange: boolean;
  hasPassword: boolean;
  totpEnabled: boolean;
  createdAt: string;
  lastLoginAt: string | null;
  };

// The full `me.get` User schema, for the account pages.
export async function fetchCurrentUser(): Promise<UserInfo>
  {
  const row = rowOf(await rest("GET", "/api/v2/me"));
  return {
    username: typeof row.username === "string" ? row.username : "",
    email: typeof row.email === "string" ? row.email : null,
    emailVerified: row.email_verified === true,
    admin: row.admin === true,
    disabled: row.disabled === true,
    mustChange: row.must_change_password === true,
    hasPassword: row.has_password === true,
    totpEnabled: row.totp_enabled === true,
    createdAt: typeof row.created_at === "string" ? row.created_at : "",
    lastLoginAt: typeof row.last_login_at === "string" ? row.last_login_at : null,
    };
  }

// SPEC §8.4/§9.2: an API key as `me.keys.list` exposes it. The secret is
// never part of the list schema; only `me.keys.create` carries it, once.
export type ApiKeyRow =
  {
  id: string;
  name: string;
  permissions: string[];
  format: string;
  createdAt: string;
  lastUsedAt: string | null;
  };

export type CreatedApiKey = ApiKeyRow &
  {
  key: string;
  };

// SPEC §8.4/§9.2: the caller's API keys (masked; no secret), paged.
export async function listApiKeys(): Promise<ApiKeyRow[]>
  {
  const out: ApiKeyRow[] = [];
  let cursor: string | null = null;
  // The list pages like the other lists; a few pages is far more than any
  // account carries, so the loop is bounded.
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "" : `?cursor=${encodeURIComponent(cursor)}`;
    const row = rowOf(await rest("GET", `/api/v2/me/keys${suffix}`));
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof item.id === "string")
          {
          out.push({
            id: item.id,
            name: typeof item.name === "string" ? item.name : "",
            permissions: Array.isArray(item.permissions)
              ? item.permissions.filter((entry): entry is string => typeof entry === "string")
              : [],
            format: typeof item.format === "string" ? item.format : "modern",
            createdAt: typeof item.created_at === "string" ? item.created_at : "",
            lastUsedAt: typeof item.last_used_at === "string" ? item.last_used_at : null,
            });
          }
        }
      }
    const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
    if (next === null)
      {
      break;
      }
    cursor = next;
    }
  return out;
  }

// The credential-ops rule refuses API-key callers with 403 here; the web UI
// runs on the session cookie, so that answer only surfaces as the inline
// refusal the server sent.
export async function createApiKey(name: string, permissions: string[]): Promise<CreatedApiKey>
  {
  const row = rowOf(await rest("POST", "/api/v2/me/keys", { name, permissions }));
  return {
    id: typeof row.id === "string" ? row.id : "",
    name: typeof row.name === "string" ? row.name : name,
    permissions: Array.isArray(row.permissions)
      ? row.permissions.filter((entry): entry is string => typeof entry === "string")
      : permissions,
    format: typeof row.format === "string" ? row.format : "modern",
    createdAt: typeof row.created_at === "string" ? row.created_at : "",
    lastUsedAt: typeof row.last_used_at === "string" ? row.last_used_at : null,
    key: typeof row.key === "string" ? row.key : "",
    };
  }

// SPEC §8.4: revoke one API key.
export async function deleteApiKey(id: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/me/keys/${encodeURIComponent(id)}`);
  }

// SPEC §9.2: a sign-in session as `me.sessions.list` exposes it — a web
// cookie session (`kind = "cookie"`) or a refresh-token family
// (`kind = "token"`, an app or client that signed in and keeps a token).
export type SessionRow =
  {
  id: string;
  kind: string;
  createdAt: string;
  lastUsedAt: string | null;
  address: string;
  userAgent: string;
  current: boolean;
  };

// SPEC §9.2: the caller's sign-in sessions, paged.
export async function listSessions(): Promise<SessionRow[]>
  {
  const out: SessionRow[] = [];
  let cursor: string | null = null;
  // The list pages like the other lists; a few pages is far more than any
  // account carries, so the loop is bounded.
  for (let page = 0; page < 20; page += 1)
    {
    const suffix = cursor === null ? "" : `?cursor=${encodeURIComponent(cursor)}`;
    const row = rowOf(await rest("GET", `/api/v2/me/sessions${suffix}`));
    if (Array.isArray(row.items))
      {
      for (const item of row.items)
        {
        if (item && typeof item === "object" && !Array.isArray(item) && typeof item.id === "string")
          {
          out.push({
            id: item.id,
            kind: typeof item.kind === "string" ? item.kind : "",
            createdAt: typeof item.created_at === "string" ? item.created_at : "",
            lastUsedAt: typeof item.last_used_at === "string" ? item.last_used_at : null,
            address: typeof item.address === "string" ? item.address : "",
            userAgent: typeof item.user_agent === "string" ? item.user_agent : "",
            current: item.current === true,
            });
          }
        }
      }
    const next = typeof row.next_cursor === "string" ? row.next_cursor : null;
    if (next === null)
      {
      break;
      }
    cursor = next;
    }
  return out;
  }

// SPEC §9.2: revoking one session. The current one is allowed and is the
// same as auth.logout — the server closes the session, so the caller ends
// the client session locally instead of calling logout again.
export async function deleteSession(id: string): Promise<void>
  {
  await rest("DELETE", `/api/v2/me/sessions/${encodeURIComponent(id)}`);
  }

// SPEC §9.2, §25 decision 21: revoke every session of the caller but the
// current one. The answer never carries Set-Cookie, so this browser stays
// signed in. An older server answers 404 or 501 not_implemented.
export async function deleteOtherSessions(): Promise<void>
  {
  await rest("POST", "/api/v2/me/sessions/sign-out-others");
  }

// SPEC §9.1: delete the caller's own account, with the full cascade — the
// vehicles with their history, the API keys, the sessions, the credentials.
// 204 and the calling session is gone with everything else.
export async function deleteAccount(): Promise<void>
  {
  await rest("DELETE", "/api/v2/me");
  }

// SPEC §9.1 email change (review S5/S6, decision D3-10): a merge patch that
// proves the current password; the new address takes effect only when its
// confirmation link is spent. A 2xx means the confirmation mail went out;
// the pending change is deliberately not visible in `me.get`. An account
// without a password answers 403 and must set one first.
export async function updateEmail(newEmail: string, currentPassword: string, totp?: string): Promise<void>
  {
  const body: Json = { email: newEmail, current_password: currentPassword };
  // SPEC §9.2: an account with TOTP needs a valid code beside the inline
  // current_password, else 401 totp_required.
  if (totp !== undefined && totp !== "")
    {
    body.totp = totp;
    }
  await rest("PATCH", "/api/v2/me",
    body,
    undefined,
    "application/merge-patch+json");
  }

// me.password.set: the new password, plus the current one when the account
// already has one. A passkey-only or OIDC-only account sends no
// current_password; the server accepts the first password without one.
export async function savePassword(current: string | null, next: string, totp?: string): Promise<void>
  {
  const body: Json = { new_password: next };
  if (current !== null)
    {
    body.current_password = current;
    }
  // SPEC §9.2: an account with TOTP needs a valid code beside the inline
  // current_password, else 401 totp_required.
  if (totp !== undefined && totp !== "")
    {
    body.totp = totp;
    }
  await rest("PUT", "/api/v2/me/password", body);
  }

// The session context; a missing provider is a wiring bug, so it throws.
export function useSession(): SessionValue
  {
  const value = useContext(SessionContext);
  if (!value)
    {
    throw new Error("Session is missing.");
    }
  return value;
  }

// The address of the place this page load started at, under the UI base.
export function startPath(): string
  {
  return href(parsePath(uiPathOf(location.pathname)));
  }
