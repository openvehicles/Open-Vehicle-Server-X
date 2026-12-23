# Definitions

Glossary for `ovms-server-x`. Prefer these terms in conversation, `SPEC.md`, docs, UI copy, and new code comments. This file defines words only. `SPEC.md` decides behaviour; if an entry here disagrees with `SPEC.md` on what the server does, `SPEC.md` wins and this file is corrected.

**Status:** agreed (2026-10-15), revised 2026-12-12 to match `SPEC.md` revision "next" 3.

Sources checked: [OVMS Installation](https://docs.openvehicles.com/en/stable/userguide/installation.html), `SPEC.md` (revision "next" 3), and `AGENTS.md`.

When a wire format or JSON field must keep a different spelling for compatibility, that alias is listed. Do not invent a third name.

---

## How to read this

| Column | Meaning |
| :-- | :-- |
| **Preferred** | What we say to each other and write in new prose |
| **Means** | The thing itself |
| **Also seen as** | Historical or on-the-wire names we must still accept |
| **Do not use for** | Easy collisions |

---

## People

| Preferred | Means | Also seen as | Do not use for |
| :-- | :-- | :-- | :-- |
| **User** | A registered login that can register and manage vehicles | account, owner, tenant (older notes) | The vehicle; the module |
| **Username** | The ID used to log in to the web UI (and other user logins) that uniquely identifies the user | `name` in some legacy rows; `owner` in legacy JSON when that field holds the login string | Email; Vehicle ID |
| **User id** | Numeric primary key of the user | `UserId` | Username |
| **Email** | (1) Optional contact address on the user; (2) outbound notification transport and push channel | `[mail]` config section; push type `mail` (stored/wire alias) | — |
| **User password** | The password that protects the Username | account password; password on `MP-A 1` / HTTP v1 / MQTT connect | Vehicle password; module password |
| **Administrator** | User with the administrator flag | admin (adjective); username `admin` (first local user) | Every operator; the process itself |
| **Principal** | Authenticated caller after any credential check succeeds (a signed-in user, or an API key, with its permissions) | — | Username alone |

Prefer **User** over “account”, “owner”, and “tenant” in new prose. A vehicle belongs to a **user**. Say “the vehicle’s user”, not “owner”, unless quoting legacy API fields.

### Email

One word, two closely related uses:

1. **Email (address)** — contact address stored on the user (UI/API field `email`).
2. **Email (channel)** — outbound messages and the push channel that delivers to that address.

Do not say **mail** in new prose, except where the name is fixed elsewhere: the config section is `[mail]` (env `OVMS_MAIL__*`, `SPEC.md` section 12), and the push registration type string `mail` remains a wire/storage alias.

Password reset accepts **username or email**. That combined field is not a third identity type.

---

## Vehicles and modules

| Preferred | Means | Also seen as | Do not use for |
| :-- | :-- | :-- | :-- |
| **Vehicle** | Server-side registered entity (id, name, vehicle password, user). Covers cars, motorcycles, trucks, and other types the firmware supports | car (Perl and older notes) | The physical OVMS box alone |
| **Vehicle ID** | The ID that uniquely identifies the vehicle (stored/compared upper case on v2) | vehicle id, `vehicleid` (wire), `vehicle_id` / `VehicleId` (code) | Username; an app’s MQTT client id |
| **Vehicle name** | Human label shown in lists | — | Vehicle ID |
| **Module** | OVMS hardware + firmware fitted to (or used with) the vehicle | OVMS module, OVMS v3 module | The server process |
| **Vehicle password** | The password that protects the Vehicle ID. Registered on the server and stored encrypted (`SPEC.md` section 9.2). Used for the MP digests of `MP-C`, `MP-A 0` and `MP-B` and for their session key material. It is not an MQTT credential | server password / vehicle password (installation guide), `carpass` (Perl); `module_password` / `module_secret` in older code and in `SPEC.md` rev 3 (misnamed relative to this glossary) | User password; module password |
| **Module password** | The paranoid-mode secret on the vehicle module (v2 MP **paranoid mode**, `E` messages). Known to the module and typically the phone app, **never** to the server. This server does not use it: paranoid mode is dropped and `E` messages are discarded (`SPEC.md` section 2) | paranoid password (classic docs) | Vehicle password; user password |

Installation guide mapping:

> “vehicle password (aka *server password*)” → **vehicle password**  
> Do not prefer “server password” here; it is too easy to confuse with the **user password** for the web UI.

Two different passwords:

| Secret | Protects | Stored on server? | Used for |
| :-- | :-- | :-- | :-- |
| **Vehicle password** | Vehicle ID | Yes, encrypted | MP login digests and crypto with the server |
| **Module password** | Paranoid traffic | No | Paranoid mode only; not used by this server |

When fields are named or renamed, use `vehicle_password` for the server-held secret. Do not add a server-side `module_password` column.

---

## Clients and sessions

| Preferred | Means | Also seen as | Do not use for |
| :-- | :-- | :-- | :-- |
| **App** | Phone, web, or other client session watching or commanding a vehicle | client (MQTT presence), peer (v2 `Z`) | The module |
| **App client** | A concrete product: Android, iOS, OVMS-X, web UI, Home Assistant | — | — |
| **Client id** | MQTT identity string for an app session (presence / command path) | `client/<clientid>/…`, app id in push rows | Vehicle ID (except when an app accidentally reuses one) |
| **Connected (module)** | A module uplink is up for that vehicle, over MP or MQTT. `SPEC.md` section 7.2 says how each interface sees it | car connected (legacy) | App connected |
| **Connected (app)** | An app session is present for that vehicle | peer, `client/…/active` | Module connected |
| **Snapshot complete** | Current metrics have been received after connect/restart | — | Merely “connected” |

---

## Protocols and APIs (easy collisions)

| Preferred | Means | Do not confuse with |
| :-- | :-- | :-- |
| **Protocol v2** / **MP** | Message Protocol: one text line per message, used by modules and apps on TCP or WebSocket | HTTP `/api/v2` |
| **Raw v2** | Protocol v2 on TCP (default port 6867 plaintext; 6870 with TLS) | `/apiv2` |
| **`/apiv2`** | WebSocket upgrade on an MP port that carries protocol v2 as text frames | `/api/v2` |
| **Protocol v3** | MQTT uplink and topic layout used by modules and MQTT apps | HTTP API version 3 (there is none) |
| **Compatibility HTTP API** | Unversioned `/api/...` and `/api/v1/...` | `/api/v2` |
| **`/api/v2`** | Modern REST API (JWT or API key, new resource shapes). `/api/v2/ws` is its JSON-RPC WebSocket | Protocol v2; `/apiv2` |

Login schemes (keep the code names):

| Name | Who | Credential shape |
| :-- | :-- | :-- |
| **`MP-A 0`** | Android, iOS (raw v2) | Client token + HMAC-MD5 digest keyed by **vehicle password** + Vehicle ID |
| **`MP-A 1`** | OVMS-X (`/apiv2`) | **Username** + **user password** (or an API key with `v2` permission) + Vehicle ID |
| **`MP-C 0`** | Module on MP | Token + digest keyed by **vehicle password** + Vehicle ID |
| **`MP-B 0`** | Batch client on MP | Same as `MP-A 0` |
| **MQTT** | Module or app on v3 | **Username** + **user password** (or an API key or legacy token with `mqtt` or `v3` permission); client id = the app’s **client id**. The **vehicle password** is not an MQTT credential |

Paranoid mode (encrypted app↔module content inside an MP session, keyed by the **module password**) is not supported.

---

## MQTT prefix

Topic layout:

```text
ovms/<username>/<Vehicle ID>/…
```

The first segment is the vehicle’s **user** (**username**). Do not call that segment “tenant” or “owner”. Older notes that say `ovms/<owner>/…` or `ovms/<tenant>/…` mean the same username segment.

---

## Credentials and tokens (short list)

| Preferred | Means |
| :-- | :-- |
| **API key** | Long-lived secret (`ovk_<id>_<secret>`) with permissions. A **legacy token** from `POST /api/token` is the same table with `format = legacy`. Managed under `/api/v2/me/keys` (`SPEC.md` section 9.2) |
| **Access token** | Short-lived JWT (EdDSA) signed by this server |
| **Refresh token** | Rotating token (stored hashed) used to obtain new access tokens |
| **Push registration** | Stored row that can receive APNS / FCM / Expo / **email** notifications for a vehicle |

---

## Spelling conventions

| Context | Convention | Example |
| :-- | :-- | :-- |
| Prose | Prefer the glossary word; “Vehicle ID” keeps both capitals | User, Username, Vehicle, Vehicle ID, vehicle password, module password, user password, email |
| UI labels | Match the glossary | “Vehicle ID”, “Username”, “Email”, “Vehicle password” |
| Rust types | `PascalCase` | `VehicleId`, `UserId`, `Principal` |
| New fields / JSON | `snake_case` matching the glossary | `vehicle_password`, `vehicle_id`, `email` |
| Wire MP / some Perl | Keep historical spellings on the wire | `vehicleid`, etc. |

---

## Decisions

| Topic | Decision |
| :-- | :-- |
| Person entity | **User** (not account, owner, or tenant) |
| Login id / field | **Username** — uniquely identifies the user; used to log in to the web UI |
| User secret | **User password** — protects the Username |
| Contact + push transport | **Email** (not mail), except the `[mail]` config section and the `mail` wire alias |
| Vehicle vs car | **Vehicle** (supports more than cars) |
| Vehicle identifier | **Vehicle ID** |
| Vehicle secret on the server | **Vehicle password** — protects the Vehicle ID; used in MP with the server |
| Paranoid-mode secret | **Module password** — on the module; **never on the server**; unused here because paranoid mode is dropped |
| Avoid | **Server password** as a preferred term (confusable with user password / web UI login) |
| MQTT path | `ovms/<username>/<Vehicle ID>/…` |
| Vehicle secret field | `vehicle_password` (server-held). Do not store the **module password** on the server |
| Config transport | `[mail]` (env `OVMS_MAIL__*`). Push registration type string `mail` is a wire/storage alias |

---

## Progress

| Date | Note |
| :-- | :-- |
| 2026-10-15 | First draft from installation guide + project docs/code. |
| 2026-10-15 | Agreed: User / Username; email; Vehicle / Vehicle ID; drop tenant. |
| 2026-10-15 | Revised passwords: **vehicle password** (server-held) vs **module password** (module-only, paranoid, not stored on server). Dropped preferred use of “server password”. |
| 2026-10-15 | Schema/code: `vehicles.vehicle_password` (was `module_secret`); dropped unused `vehicles.user_password`; `users.email` (was `mail`). API/UI prefer `vehicle_password`; `module_password` remains a JSON alias. |
| 2026-10-15 | Schema: `users.enabled` (was unused `status`); dropped `crypt_scheme`; `vehicle_types` + FK; v2 JSON `username` (not `owner`); Notify shows `last_updated`. |
| 2026-10-15 | Schema: `vehicles.enabled` (default on); admin can disable; users see disabled vehicles read-only; disabled vehicles refuse auth. |
| 2026-10-15 | SQLite datetimes: UTC ISO-8601 TEXT (`YYYY-MM-DDTHH:MM:SSZ`) in core and history DBs; `command_audits.at` → `recorded_at`. History naming already matched (`user_id` / `vehicle_id`). |
| 2026-10-15 | `users.hash_scheme` (`argon2id` / `phpass512` / `bcrypt` / `plain`); successful login upgrades legacy hashes to Argon2id. |
| 2026-12-12 | Aligned with `SPEC.md` rev 3. Removed pairing token, device credential, the OAuth issuer, `mqtt.backend` and implementation-status notes (none exist in the spec). Config section is `[mail]`. Module password is the paranoid-mode secret only; paranoid mode is dropped. This file defines words only; `SPEC.md` wins on behaviour. |
